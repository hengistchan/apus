//! Borderless always-on-top Smart Pin floating window view.
//!
//! Features:
//! - Drag anywhere on the pinned image to reposition smoothly.
//! - Scroll wheel / two-finger pinch to zoom (`10%..=1600%`, bounded by `MAX_PIN_DIMENSION`), `Cmd+Scroll` or `[` / `]` to adjust opacity.
//! - Direct offline Apple Vision OCR text selection right on top of the pinned image.

pub mod registry;

use std::sync::Arc;
use std::time::{Duration, Instant};

/// Window after the last pinch/scroll zoom during which native window size
/// changes are treated as our own and not synced back into `PinState`.
const ZOOM_SYNC_GRACE: Duration = Duration::from_millis(250);

use captr_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use captr_core::pin::PinState;
use captr_core::settings::ResolvedLanguage;
use captr_platform::{NativePinPalette, NativePinStrings, OverlayWindowMode, PlatformServices};
use gpui_kit::{
    AnimationExt, App, AppContext, AsyncApp, Bounds, ClickEvent, Context, DisplayId, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, PinchEvent, Render, RenderImage, ScrollEvent,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, canvas as gpui_canvas, div, img, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use self::registry::PinWindowRegistry;
use crate::i18n::{fmt_copied_text, fmt_pin_ocr_ready, fmt_pin_opacity, strings};
use crate::overlay::canvas::paint_ocr_layer;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, fast_out_animation, metrics, motion};

const TOAST_AUTO_DISMISS_MS: u64 = 1_600;
const WINDOW_DRAG_THRESHOLD_PX: f64 = 3.0;

/// Floating borderless Smart Pin view mounted in its own always-on-top window.
pub struct SmartPinView {
    pin_id: u64,
    /// Full-resolution lossless RGBA buffer retained **only** when `render_image`
    /// was downsampled to fit Metal's 4096px atlas limit (e.g. tall scroll captures
    /// or 5K/6K pins). For normal pins (`<= 3840px`), this is `None` and exports
    /// convert `render_image.as_bytes(0)` on demand — cutting CPU RAM by ~45–50%.
    full_res_rgba: Option<Arc<Vec<u8>>>,
    phys_size: PhysicalSize,
    render_image: Arc<RenderImage>,
    /// Pre-downsampled 0.5x Lanczos-3 mip texture used when `scale <= 0.6` so
    /// small Smart Pin windows stay crisp without GPU bilinear shimmer.
    half_render_image: Option<Arc<RenderImage>>,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    raw_handle: Option<RawWindowHandle>,
    state: PinState,
    ocr_layer: Option<Arc<OcrLayerState>>,
    ocr_loading: bool,
    ocr_seq: u64,
    drag_pending_origin: Option<LogicalPoint>,
    last_viewport_size: Option<LogicalSize>,
    /// While a programmatic zoom (pinch / scroll) is resizing the native window
    /// asynchronously, the live viewport lags behind `state`; syncing the scale
    /// back from it would discard queued zoom increments.
    zoom_in_flight_until: Option<Instant>,
    zoom_resize_seq: u64,
    zoom_resize_armed: bool,
    /// Latest window-local cursor anchor captured from scroll/pinch events so
    /// zooming keeps the point under the pointer stationary.
    pending_zoom_anchor: Option<LogicalPoint>,
    hovered: bool,
    menu_open: bool,
    focus_handle: FocusHandle,
    status_toast: Option<String>,
    toast_seq: u64,
    gpu_images_evicted: bool,
}

impl Drop for SmartPinView {
    fn drop(&mut self) {
        self.pin_registry.unregister(self.pin_id);
    }
}

impl SmartPinView {
    /// Creates a new [`SmartPinView`] from a composited RGBA buffer and its
    /// pre-built BGRA [`RenderImage`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pin_id: u64,
        rgba: Arc<Vec<u8>>,
        phys_size: PhysicalSize,
        render_image: Arc<RenderImage>,
        base_size: LogicalSize,
        services: PlatformServices,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        raw_handle: Option<RawWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = weak_self.update(cx, |pin, _| pin.evict_gpu_images(window));
            true
        });

        if phys_size.width >= 256 && phys_size.height >= 256 {
            let rgba_bg = Arc::clone(&rgba);
            let max_mip = crate::overlay::canvas::MAX_GPU_ATLAS_DIM / 2;
            let raw_w = (phys_size.width / 2).max(1);
            let raw_h = (phys_size.height / 2).max(1);
            let mip_scale = (f64::from(max_mip) / f64::from(raw_w.max(raw_h))).min(1.0);
            let dst = PhysicalSize::new(
                ((f64::from(raw_w) * mip_scale).round() as u32).clamp(1, max_mip),
                ((f64::from(raw_h) * mip_scale).round() as u32).clamp(1, max_mip),
            );
            cx.spawn(async move |this, cx| {
                let mip = cx
                    .background_executor()
                    .spawn(async move {
                        let down =
                            captr_core::image::downsample_rgba_lanczos3(&rgba_bg, phys_size, dst)?;
                        Some(crate::overlay::canvas::build_render_image(
                            &down.rgba, down.size,
                        ))
                    })
                    .await;
                if let Some(mip_img) = mip {
                    let _ = this.update(cx, |pin, cx| {
                        if pin.gpu_images_evicted {
                            return;
                        }
                        pin.half_render_image = Some(mip_img);
                        if pin.state.scale() <= 0.6 {
                            cx.notify();
                        }
                    });
                }
            })
            .detach();
        }

        let max_dim = crate::overlay::canvas::MAX_GPU_ATLAS_DIM;
        let full_res_rgba = if phys_size.width > max_dim || phys_size.height > max_dim {
            Some(rgba)
        } else {
            None
        };

        Self {
            pin_id,
            full_res_rgba,
            phys_size,
            render_image,
            half_render_image: None,
            services,
            pin_registry,
            settings,
            lang,
            raw_handle,
            state: PinState::new(base_size),
            ocr_layer: None,
            ocr_loading: false,
            ocr_seq: 0,
            drag_pending_origin: None,
            last_viewport_size: None,
            zoom_in_flight_until: None,
            zoom_resize_seq: 0,
            zoom_resize_armed: false,
            pending_zoom_anchor: None,
            hovered: false,
            menu_open: false,
            focus_handle,
            status_toast: None,
            toast_seq: 0,
            gpu_images_evicted: false,
        }
    }

    /// Explicitly evicts both full-resolution and half-resolution Smart Pin
    /// textures from GPUI's Metal Texture Atlas before the window closes.
    pub fn evict_gpu_images(&mut self, window: &mut Window) {
        if self.gpu_images_evicted {
            return;
        }
        self.gpu_images_evicted = true;
        let _ = window.drop_image(Arc::clone(&self.render_image));
        if let Some(half) = self.half_render_image.take() {
            let _ = window.drop_image(half);
        }
    }

    fn export_rgba_source(&self) -> (Option<Arc<Vec<u8>>>, Arc<RenderImage>) {
        (self.full_res_rgba.clone(), Arc::clone(&self.render_image))
    }

    fn resolve_export_rgba(full_res: Option<Arc<Vec<u8>>>, render_image: &RenderImage) -> Vec<u8> {
        if let Some(rgba) = full_res {
            return (*rgba).clone();
        }
        // `render_image` stores BGRA8; `rgba_to_bgra` swaps R<->B symmetrically.
        captr_core::image::rgba_to_bgra(render_image.as_bytes(0).unwrap_or(&[]))
    }

    /// Returns the pure-Rust [`PinState`] for inspection and testing.
    #[must_use]
    pub const fn state(&self) -> &PinState {
        &self.state
    }

    fn show_persistent_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.status_toast = Some(message.into());
        cx.notify();
    }

    fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.set_toast_internal(message, true, cx);
    }

    fn set_toast_deferred(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.set_toast_internal(message, false, cx);
    }

    fn set_toast_internal(
        &mut self,
        message: impl Into<String>,
        notify_now: bool,
        cx: &mut Context<Self>,
    ) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        let seq = self.toast_seq;
        self.status_toast = Some(message.into());
        if notify_now {
            cx.notify();
        }

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_AUTO_DISMISS_MS))
                .await;
            let _ = this.update(cx, |pin, cx| {
                if pin.toast_seq == seq && pin.status_toast.is_some() {
                    pin.status_toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn clear_toast(&mut self) {
        self.toast_seq = self.toast_seq.wrapping_add(1);
        self.status_toast = None;
    }

    fn apply_native_pin_config(
        &self,
        bounds: Option<LogicalRect>,
        make_key: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(raw) = self.raw_handle else {
            return;
        };
        let overlay = Arc::clone(&self.services.overlay);
        let opacity = self.state.opacity();

        // Apply native `NSWindow` frame/alpha changes outside any
        // GPUI `App` RefCell borrow so AppKit resize callbacks never collide.
        cx.spawn(async move |_, _cx| {
            if let Err(err) = overlay.configure_window(
                raw,
                OverlayWindowMode::SmartPin {
                    bounds,
                    opacity,
                    make_key,
                },
            ) {
                tracing::error!(error = %err, "failed to update native Smart Pin window");
            }
        })
        .detach();
    }

    fn apply_zoom(
        &mut self,
        zoom_fn: impl FnOnce(&mut PinState) -> LogicalSize,
        anchor: Option<LogicalPoint>,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let prev_size = self.state.current_size();
        let new_size = zoom_fn(&mut self.state);
        self.zoom_in_flight_until = Some(Instant::now() + ZOOM_SYNC_GRACE);
        self.zoom_resize_seq = self.zoom_resize_seq.wrapping_add(1);
        self.pending_zoom_anchor = anchor;
        if let Some(layer) = &mut self.ocr_layer {
            Arc::make_mut(layer).reproject(LogicalRect::new(
                0.0,
                0.0,
                new_size.width,
                new_size.height,
            ));
        }
        let size_changed = (new_size.width - prev_size.width).abs() >= 0.5
            || (new_size.height - prev_size.height).abs() >= 0.5;
        if self.raw_handle.is_some() && size_changed {
            // Defer `cx.notify()` so `resize_pin_window`'s `bounds_changed`
            // triggers a single render at the new size (showing the updated
            // zoom toast) instead of rendering twice per VSync tick.
            self.set_toast_deferred(format!("{}%", self.state.scale_percent()), cx);
            self.schedule_zoom_resize(window, cx);
        } else {
            self.show_toast(format!("{}%", self.state.scale_percent()), cx);
        }
    }

    fn schedule_zoom_resize(&mut self, window: Option<&Window>, cx: &mut Context<Self>) {
        if self.raw_handle.is_none() {
            return;
        }
        if let Some(win) = window {
            // Coalesce to the display's VSync (`CVDisplayLink`) so rapid 120Hz
            // trackpad events align cleanly instead of beating against a timer.
            if self.zoom_resize_armed {
                return;
            }
            self.zoom_resize_armed = true;
            let view = cx.entity().downgrade();
            win.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |pin, cx| {
                    pin.zoom_resize_armed = false;
                    pin.dispatch_zoom_resize(cx);
                });
            });
        } else {
            self.dispatch_zoom_resize(cx);
        }
    }

    fn dispatch_zoom_resize(&mut self, cx: &mut Context<Self>) {
        let Some(raw) = self.raw_handle else {
            return;
        };
        let seq = self.zoom_resize_seq;
        let overlay = Arc::clone(&self.services.overlay);
        let state_copy = self.state;
        let anchor = self.pending_zoom_anchor;
        cx.spawn(async move |this, cx| {
            let is_latest = this
                .read_with(cx, |pin, _| pin.zoom_resize_seq == seq)
                .unwrap_or(false);
            if !is_latest {
                return;
            }
            let t0 = Instant::now();
            if let Ok(Some(prev)) = overlay.window_bounds(raw) {
                let bounds_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let target_bounds = match anchor {
                    Some(pt) => state_copy.anchored_bounds_from(prev, pt),
                    None => state_copy.centered_bounds_from(prev),
                };
                let size_unchanged = (target_bounds.width - prev.width).abs() < 0.5
                    && (target_bounds.height - prev.height).abs() < 0.5;
                if !size_unchanged {
                    let t1 = Instant::now();
                    let _ = overlay.resize_pin_window(raw, target_bounds);
                    let resize_ms = t1.elapsed().as_secs_f64() * 1000.0;
                    tracing::debug!(
                        target: "captr::pin",
                        seq,
                        bounds_ms,
                        resize_ms,
                        scale_pct = state_copy.scale_percent(),
                        "zoom resize applied"
                    );
                }
            }
            // Restore native drop shadow once zooming settles (180ms idle).
            cx.background_executor()
                .timer(Duration::from_millis(180))
                .await;
            let settled = this
                .read_with(cx, |pin, _| pin.zoom_resize_seq == seq)
                .unwrap_or(false);
            if settled {
                let _ = overlay.restore_pin_shadow(raw);
                let pin_id = this.read_with(cx, |pin, _| pin.pin_id).unwrap_or(0);
                tracing::info!(
                    target: "captr::pin",
                    pin_id,
                    scale_pct = state_copy.scale_percent(),
                    "pin_zoom_settled"
                );
            }
        })
        .detach();
    }

    fn adjust_opacity(&mut self, delta: f64, cx: &mut Context<Self>) {
        self.state.adjust_opacity(delta);
        self.show_toast(fmt_pin_opacity(self.lang, self.state.opacity_percent()), cx);
        self.apply_native_pin_config(None, false, cx);
    }

    /// Toggles the in-pin Apple Vision OCR text-selection layer.
    pub fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        if self.state.is_ocr_active() {
            self.state.set_ocr_active(false);
            self.ocr_loading = false;
            self.ocr_seq = self.ocr_seq.wrapping_add(1);
            if let Some(layer) = &mut self.ocr_layer {
                Arc::make_mut(layer).clear_selection();
            }
            self.clear_toast();
            cx.notify();
            return;
        }

        // Reuse cached OCR results if already recognized for this pin.
        if let Some(layer) = &mut self.ocr_layer {
            let cur = self.state.current_size();
            let layer_mut = Arc::make_mut(layer);
            layer_mut.reproject(LogicalRect::new(0.0, 0.0, cur.width, cur.height));
            let count = layer_mut.len();
            self.state.set_ocr_active(true);
            self.show_toast(fmt_pin_ocr_ready(self.lang, count), cx);
            return;
        }

        if self.ocr_loading {
            return;
        }

        self.ocr_loading = true;
        self.ocr_seq = self.ocr_seq.wrapping_add(1);
        let ocr_seq = self.ocr_seq;
        self.state.set_ocr_active(true);
        self.show_persistent_toast(strings(self.lang).pin_ocr_loading, cx);

        let (full_res, render_img) = self.export_rgba_source();
        let phys_size = self.phys_size;
        let ocr_engine = Arc::clone(&self.services.ocr);

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let rgba = Self::resolve_export_rgba(full_res, &render_img);
                    ocr_engine.recognize_rgba(&rgba, phys_size)
                })
                .await;

            let _ = this.update(cx, |pin, cx| {
                if pin.ocr_seq != ocr_seq || !pin.state.is_ocr_active() {
                    return;
                }
                pin.ocr_loading = false;
                let t = strings(pin.lang);
                match result {
                    Ok(blocks) if blocks.is_empty() => {
                        pin.state.set_ocr_active(false);
                        pin.show_toast(t.pin_no_text, cx);
                    }
                    Ok(blocks) => {
                        let normalized: Vec<NormalizedTextBlock> = blocks
                            .into_iter()
                            .map(|b| NormalizedTextBlock {
                                text: b.text,
                                normalized_bounds: b.normalized_bounds,
                                confidence: b.confidence,
                            })
                            .collect();
                        let cur = pin.state.current_size();
                        let layer = OcrLayerState::from_blocks(
                            &normalized,
                            LogicalRect::new(0.0, 0.0, cur.width, cur.height),
                        );
                        let count = layer.len();
                        pin.ocr_layer = Some(Arc::new(layer));
                        tracing::info!(
                            blocks = count,
                            elapsed_ms = started.elapsed().as_millis(),
                            "Smart Pin Vision OCR complete"
                        );
                        pin.show_toast(fmt_pin_ocr_ready(pin.lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "Smart Pin Vision OCR failed");
                        pin.state.set_ocr_active(false);
                        pin.show_toast(t.toast_ocr_failed, cx);
                    }
                }
            });
        })
        .detach();
    }

    fn copy_action(&mut self, cx: &mut Context<Self>) {
        if self.state.is_ocr_active()
            && let Some(layer) = &self.ocr_layer
            && !layer.is_empty()
        {
            let text = layer.copy_text();
            if !text.is_empty() {
                match self.services.clipboard.write_text(&text) {
                    Ok(()) => {
                        let count = if layer.has_selection() {
                            layer.selected_count()
                        } else {
                            layer.len()
                        };
                        self.show_toast(fmt_copied_text(self.lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to copy OCR text from Smart Pin");
                    }
                }
                return;
            }
        }

        let (full_res, render_img) = self.export_rgba_source();
        let phys_size = self.phys_size;
        let clipboard = Arc::clone(&self.services.clipboard);
        self.show_toast(strings(self.lang).pin_copied_image, cx);

        cx.background_executor()
            .spawn(async move {
                let rgba = Self::resolve_export_rgba(full_res, &render_img);
                if let Err(err) = clipboard.write_image_rgba(&rgba, phys_size) {
                    tracing::error!(error = %err, "failed to copy Smart Pin image to clipboard");
                }
            })
            .detach();
    }

    fn save_action(&mut self, cx: &mut Context<Self>) {
        let (full_res, render_img) = self.export_rgba_source();
        let phys_size = self.phys_size;
        let save_dir = self.settings.save_directory();
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = save_dir.join(format!("Captr-Pin-{ts}.png"));
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Captr-Pin.png".to_owned());

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let rgba = Self::resolve_export_rgba(full_res, &render_img);
                    captr_platform::save_rgba_as_png(&rgba, phys_size, &path)
                })
                .await;
            let _ = this.update(cx, |pin, cx| match res {
                Ok(()) => pin.show_toast(display_name, cx),
                Err(err) => {
                    tracing::error!(error = %err, "failed to save Smart Pin PNG");
                }
            });
        })
        .detach();
    }

    fn close_pin(&self, reason: &'static str, cx: &mut Context<Self>) {
        let pin_id = self.pin_id;
        tracing::info!(
            target: "captr::pin",
            pin_id,
            reason,
            "pin_closed"
        );
        let registry = self.pin_registry.clone();
        let overlay = Arc::clone(&self.services.overlay);
        cx.defer(move |cx| {
            registry.close_pin(pin_id, overlay.as_ref(), cx);
        });
    }

    fn on_right_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.focus_handle.focus(window, cx);
        self.menu_open = !self.menu_open;
        cx.notify();
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button != MouseButton::Left {
            return;
        }
        self.focus_handle.focus(window, cx);
        self.clear_toast();
        if self.menu_open {
            self.menu_open = false;
            cx.notify();
        }

        if self.state.is_ocr_active()
            && let Some(layer) = &mut self.ocr_layer
        {
            let pos = LogicalPoint::new(
                f64::from(f32::from(event.position.x)),
                f64::from(f32::from(event.position.y)),
            );
            Arc::make_mut(layer).on_pointer_down(pos);
            cx.notify();
            return;
        }

        if event.click_count >= 2 {
            self.drag_pending_origin = None;
            self.close_pin("double_click", cx);
            return;
        }

        // Defer `window.start_window_move()` until the pointer actually drags
        // past `WINDOW_DRAG_THRESHOLD_PX` so simple clicks / double-clicks
        // never trigger AppKit's "Window move completed without beginning".
        self.drag_pending_origin = Some(LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        ));
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if let Some(origin) = self.drag_pending_origin {
            if event.pressed_button != Some(MouseButton::Left) {
                self.drag_pending_origin = None;
            } else {
                let dist = ((pos.x - origin.x).powi(2) + (pos.y - origin.y).powi(2)).sqrt();
                if dist >= WINDOW_DRAG_THRESHOLD_PX {
                    self.drag_pending_origin = None;
                    window.start_window_move();
                }
            }
            return;
        }

        if !self.state.is_ocr_active() {
            return;
        }
        let Some(layer) = &mut self.ocr_layer else {
            return;
        };
        if Arc::make_mut(layer).on_pointer_move(pos) {
            cx.notify();
        }
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        self.drag_pending_origin = None;
        if !self.state.is_ocr_active() {
            return;
        }
        let Some(layer) = &mut self.ocr_layer else {
            return;
        };
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );
        if Arc::make_mut(layer).on_pointer_up(pos) {
            cx.notify();
        }
    }

    fn on_scroll(&mut self, event: &ScrollEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta_y = f64::from(f32::from(event.delta.pixel_delta(px(20.0)).y));
        if delta_y.abs() < 1e-4 {
            return;
        }
        if event.modifiers.platform || event.modifiers.alt {
            let opacity_delta = (delta_y * 0.002).clamp(-0.15, 0.15);
            self.adjust_opacity(opacity_delta, cx);
        } else {
            let anchor = LogicalPoint::new(
                f64::from(f32::from(event.position.x)),
                f64::from(f32::from(event.position.y)),
            );
            self.apply_zoom(
                |pin| pin.zoom_by_scroll(delta_y),
                Some(anchor),
                Some(window),
                cx,
            );
        }
    }

    fn on_pinch(&mut self, event: &PinchEvent, window: &mut Window, cx: &mut Context<Self>) {
        let delta = f64::from(event.delta);
        tracing::debug!(
            target: "captr::pin",
            delta,
            phase = ?event.phase,
            "smart pin pinch event"
        );
        if delta.abs() < 1e-4 {
            return;
        }
        let anchor = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );
        self.apply_zoom(
            |pin| pin.zoom_by_pinch(delta),
            Some(anchor),
            Some(window),
            cx,
        );
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;

        match key {
            "escape" => {
                if self.menu_open {
                    self.menu_open = false;
                    cx.notify();
                } else if self.state.is_ocr_active() {
                    self.toggle_ocr(cx);
                } else {
                    self.close_pin("esc_key", cx);
                }
            }
            "w" if cmd => self.close_pin("cmd_w", cx),
            "c" if cmd => self.copy_action(cx),
            "s" if cmd => self.save_action(cx),
            "a" if cmd && self.state.is_ocr_active() => {
                if let Some(layer) = &mut self.ocr_layer {
                    Arc::make_mut(layer).select_all();
                    cx.notify();
                }
            }
            "o" => self.toggle_ocr(cx),
            "0" => {
                self.apply_zoom(PinState::reset_transform, None, None, cx);
                self.apply_native_pin_config(None, false, cx);
            }
            "[" => self.adjust_opacity(-0.1, cx),
            "]" => self.adjust_opacity(0.1, cx),
            "-" => self.apply_zoom(|pin| pin.zoom_by_factor(0.85), None, None, cx),
            "=" | "+" => self.apply_zoom(|pin| pin.zoom_by_factor(1.15), None, None, cx),
            _ => {}
        }
    }
}

impl Focusable for SmartPinView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SmartPinView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let render_t0 = Instant::now();
        let viewport = window.viewport_size();
        let viewport_w = f64::from(f32::from(viewport.width));
        let viewport_h = f64::from(f32::from(viewport.height));
        let cur_size = if viewport_w > 1.0 && viewport_h > 1.0 {
            let live = LogicalSize::new(viewport_w, viewport_h);
            let viewport_changed = self.last_viewport_size.is_some_and(|prev| {
                (prev.width - live.width).abs() > 0.5 || (prev.height - live.height).abs() > 0.5
            });
            self.last_viewport_size = Some(live);
            let zoom_in_flight = self
                .zoom_in_flight_until
                .is_some_and(|until| Instant::now() < until);
            if viewport_changed && !zoom_in_flight {
                self.state.sync_scale_from_size(live);
                if let Some(layer) = &mut self.ocr_layer {
                    Arc::make_mut(layer).reproject(LogicalRect::new(
                        0.0,
                        0.0,
                        live.width,
                        live.height,
                    ));
                }
            }
            live
        } else {
            self.state.current_size()
        };
        let theme = SurfaceTheme::resolve(self.settings.get().theme);
        let w = cur_size.width as f32;
        let h = cur_size.height as f32;
        let ocr_active = self.state.is_ocr_active();
        let ocr_snapshot = if ocr_active {
            self.ocr_layer.as_ref().map(Arc::clone)
        } else {
            None
        };
        let active_image = if self.state.scale() <= 0.6
            && let Some(half) = &self.half_render_image
        {
            Arc::clone(half)
        } else {
            Arc::clone(&self.render_image)
        };

        let mut root = div()
            .id(("captr-smart-pin", self.pin_id as usize))
            .track_focus(&self.focus_handle)
            .relative()
            .w(px(w))
            .h(px(h))
            .rounded(px(metrics::PIN_WINDOW_RADIUS))
            .overflow_hidden();
        if ocr_active {
            root = root.cursor_text();
        }
        root = root
            .on_hover(cx.listener(|this, hovered, _, cx| {
                let mut changed = false;
                if this.hovered != *hovered {
                    this.hovered = *hovered;
                    changed = true;
                }
                if !*hovered && this.menu_open {
                    this.menu_open = false;
                    changed = true;
                }
                if changed {
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_scroll(cx.listener(Self::on_scroll))
            .on_pinch(cx.listener(Self::on_pinch))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                img(active_image)
                    .absolute()
                    .inset_0()
                    .w(px(w))
                    .h(px(h))
                    .rounded(px(metrics::PIN_WINDOW_RADIUS)),
            )
            // Paint the 1px hairline border ON TOP of the edge-to-edge rounded image
            // so `border_1()` never insets the image or exposes a dark 1px gap.
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .rounded(px(metrics::PIN_WINDOW_RADIUS))
                    .border_1()
                    .border_color(rgba(theme.pin_border)),
            );

        if let Some(ocr) = ocr_snapshot {
            let ocr_canvas = gpui_canvas(
                |_, _, _| (),
                move |bounds, _, window, _| {
                    paint_ocr_layer(bounds, &ocr, window);
                },
            )
            .absolute()
            .inset_0()
            .size_full();
            root = root.child(ocr_canvas);
        }

        if self.menu_open {
            let is_transformed =
                self.state.scale_percent() != 100 || self.state.opacity_percent() != 100;
            let mut bar = div()
                .id("pin-micro-toolbar")
                .flex()
                .items_center()
                .gap(px(2.0))
                .p(px(metrics::PIN_BAR_PAD))
                .rounded(px(metrics::PIN_BAR_OUTER_RADIUS))
                .bg(rgba(theme.bg))
                .border_1()
                .border_color(rgba(theme.hairline))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(pin_icon_btn(
                    "pin-ocr",
                    "icons/scan-text.svg",
                    ocr_active,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.menu_open = false;
                        this.toggle_ocr(cx);
                    }),
                ))
                .child(pin_icon_btn(
                    "pin-copy",
                    "icons/copy.svg",
                    false,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.menu_open = false;
                        this.copy_action(cx);
                    }),
                ));

            if is_transformed {
                bar = bar.child(pin_icon_btn(
                    "pin-reset",
                    "icons/rotate-ccw.svg",
                    false,
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.menu_open = false;
                        this.apply_zoom(PinState::reset_transform, None, None, cx);
                        this.apply_native_pin_config(None, false, cx);
                    }),
                ));
            }

            let bar = bar.child(pin_icon_btn(
                "pin-close",
                "icons/x.svg",
                false,
                theme,
                cx.listener(|this, _, _, cx| this.close_pin("close_button", cx)),
            ));

            let reduced = crate::tokens::reduced_motion_enabled();
            root = root.child(div().absolute().top(px(6.0)).right(px(6.0)).child(
                bar.with_animation(
                    "captr-pin-menu-enter",
                    fast_out_animation(motion::PIN_MENU_ENTER_MS),
                    move |el, delta| {
                        if reduced {
                            el
                        } else {
                            el.opacity(0.2 + 0.8 * delta).mt(px((1.0 - delta) * 2.0))
                        }
                    },
                ),
            ));
        } else if self.hovered {
            // Keep the pinned image unobstructed on hover: show only a tiny,
            // low-profile trigger dot (right-click anywhere also opens actions).
            let trigger = div()
                .id("pin-menu-trigger")
                .w(px(metrics::PIN_TRIGGER_SIZE))
                .h(px(metrics::PIN_TRIGGER_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(metrics::PIN_TRIGGER_SIZE * 0.5))
                .bg(rgba(theme.bg_subtle))
                .hover(move |s| s.bg(rgba(theme.bg)))
                .active(move |s| s.bg(rgba(theme.press_bg)))
                .border_1()
                .border_color(rgba(theme.hairline))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    this.menu_open = true;
                    cx.notify();
                }))
                .child(
                    svg()
                        .path("icons/ellipsis.svg")
                        .size(px(13.0))
                        .text_color(rgba(theme.ink_primary)),
                );

            let reduced = crate::tokens::reduced_motion_enabled();
            root = root.child(div().absolute().top(px(6.0)).right(px(6.0)).child(
                trigger.with_animation(
                    "captr-pin-trigger-enter",
                    fast_out_animation(motion::PIN_MENU_ENTER_MS),
                    move |el, delta| {
                        if reduced {
                            el
                        } else {
                            el.opacity(0.2 + 0.8 * delta)
                        }
                    },
                ),
            ));
        }

        if let Some(toast) = &self.status_toast {
            root = root.child(
                div()
                    .absolute()
                    .bottom(px(8.0))
                    .left(px(8.0))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
                    .bg(rgba(theme.bg))
                    .border_1()
                    .border_color(rgba(theme.hairline))
                    .text_color(rgba(theme.ink_primary))
                    .text_xs()
                    .child(toast.clone()),
            );
        }

        let render_ms = render_t0.elapsed().as_secs_f64() * 1000.0;
        if render_ms >= 4.0 {
            tracing::warn!(target: "captr::pin", render_ms, w, h, "slow SmartPinView::render");
        } else {
            tracing::debug!(target: "captr::pin", render_ms, w, h, "SmartPinView::render");
        }
        root
    }
}

fn pin_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    theme: SurfaceTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(metrics::PIN_BAR_BTN_SIZE))
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(if active {
            rgba(theme.active_bg)
        } else {
            rgba(0x00000000)
        })
        .border_1()
        .border_color(if active {
            rgba(theme.hairline_active)
        } else {
            rgba(0x00000000)
        })
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(14.0)).text_color(if active {
            rgba(theme.ink_strong)
        } else {
            rgba(theme.ink_primary)
        }))
}

fn surface_to_native_pin_palette(theme: SurfaceTheme) -> NativePinPalette {
    NativePinPalette {
        bg: theme.bg,
        bg_subtle: theme.bg_subtle,
        hairline: theme.hairline,
        hairline_active: theme.hairline_active,
        ink_primary: theme.ink_primary,
        ink_strong: theme.ink_strong,
        hover_bg: theme.hover_bg,
        press_bg: theme.press_bg,
        active_bg: theme.active_bg,
        pin_border: theme.pin_border,
    }
}

/// Spawns a new borderless always-on-top Smart Pin window positioned at
/// `global_bounds` on `display_id`.
#[allow(clippy::too_many_arguments)]
pub fn spawn_smart_pin(
    rgba: Vec<u8>,
    phys_size: PhysicalSize,
    render_image: Option<Arc<RenderImage>>,
    display_id: u32,
    global_bounds: LogicalRect,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let base_size = LogicalSize::new(global_bounds.width, global_bounds.height);
    let pin_id = pin_registry.allocate_id();
    let rgba = Arc::new(rgba);

    // Prefer pure native `NSPanel` + `CALayer` Smart Pin on macOS so each pin
    // consumes only ~4–6 MiB instead of a full GPUI Metal window (~20 MiB).
    let save_directory = settings.save_directory();
    let theme_pref = settings.get().theme;
    let t = strings(lang);
    let native_config = captr_platform::NativePinConfig {
        pin_id,
        rgba: Arc::clone(&rgba),
        phys_size,
        global_bounds,
        lang,
        theme: theme_pref,
        dark_palette: surface_to_native_pin_palette(SurfaceTheme::dark()),
        light_palette: surface_to_native_pin_palette(SurfaceTheme::light()),
        strings: NativePinStrings {
            ocr_loading: t.pin_ocr_loading,
            no_text: t.pin_no_text,
            ocr_failed: t.toast_ocr_failed,
            copied_image: t.pin_copied_image,
        },
        save_directory,
        clipboard: Arc::clone(&services.clipboard),
        ocr: Arc::clone(&services.ocr),
        on_close: pin_registry.native_unregister_callback(),
    };
    // Invoke outside `cx.update` so AppKit window ordering never collides with GPUI's `App` borrow.
    let display_scale = (f64::from(phys_size.width) / base_size.width.max(1.0)).max(1.0);
    let displays = captr_platform::display_layout_snapshot();
    let placement = captr_core::pin::classify_pin_display_placement(global_bounds, &displays);

    let native_res = captr_platform::spawn_native_pin_window(native_config);
    match native_res {
        Ok(handle) => {
            pin_registry.register_native(pin_id, handle);
            let _ = captr_platform::set_recover_pins_menu_enabled(true);
            tracing::info!(
                target: "captr::pin",
                pin_id,
                x = global_bounds.x,
                y = global_bounds.y,
                w = global_bounds.width,
                h = global_bounds.height,
                display_id,
                scale = display_scale,
                native = true,
                cross_display = placement.cross_display,
                edge_snapped = placement.edge_snapped,
                display_count = placement.display_count,
                "pin_created"
            );
            return;
        }
        Err(captr_platform::PlatformError::Unimplemented(_)) => {}
        Err(err) => {
            tracing::warn!(
                target: "captr::pin",
                pin_id,
                error = %err,
                "native Smart Pin unavailable; falling back to GPUI SmartPinView"
            );
        }
    }

    let render_image = render_image.unwrap_or_else(|| {
        crate::overlay::canvas::build_render_image_bounded(
            &rgba,
            phys_size,
            crate::overlay::canvas::MAX_GPU_ATLAS_DIM,
        )
    });
    let mut raw_handle = None;

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(base_size.width as f32), px(base_size.height as f32)),
        ))),
        display_id: Some(DisplayId::new(u64::from(display_id))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::Floating,
        is_movable: true,
        is_resizable: true,
        is_minimizable: false,
        inactive_frame_interval: None,
        low_power_frame_interval: None,
        thermal_frame_interval: None,
        window_background: WindowBackgroundAppearance::Transparent,
        use_display_p3: false,
        ..WindowOptions::default()
    };

    let reg = pin_registry.clone();
    let svc = services.clone();
    let cfg = settings;
    let mut weak_view = None;
    let opened = cx.update(|cx| {
        cx.open_window(options, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                raw_handle = Some(handle.as_raw());
            }
            let view = cx.new(|cx| {
                SmartPinView::new(
                    pin_id,
                    rgba,
                    phys_size,
                    render_image,
                    base_size,
                    svc,
                    reg.clone(),
                    cfg,
                    lang,
                    raw_handle,
                    window,
                    cx,
                )
            });
            weak_view = Some(view.downgrade());
            view
        })
    });

    match opened {
        Ok(window_handle) => {
            if let Some(weak) = weak_view {
                pin_registry.register(pin_id, window_handle.into(), weak, raw_handle);
            }
            let _ = captr_platform::set_recover_pins_menu_enabled(true);
            tracing::info!(
                target: "captr::pin",
                pin_id,
                x = global_bounds.x,
                y = global_bounds.y,
                w = global_bounds.width,
                h = global_bounds.height,
                display_id,
                scale = display_scale,
                native = false,
                cross_display = placement.cross_display,
                edge_snapped = placement.edge_snapped,
                display_count = placement.display_count,
                "pin_created"
            );
        }
        Err(err) => {
            tracing::error!(error = %err, "failed to open Smart Pin window");
            return;
        }
    }

    // Configure native NSWindow frame, floating level, shadow, and first responder
    // OUTSIDE `cx.update` so synchronous AppKit resize/move callbacks never collide
    // with GPUI's `App` RefCell borrow.
    if let Some(raw) = raw_handle
        && let Err(err) = services.overlay.configure_window(
            raw,
            OverlayWindowMode::SmartPin {
                bounds: Some(global_bounds),
                opacity: 1.0,
                make_key: true,
            },
        )
    {
        tracing::error!(error = %err, "failed to configure native Smart Pin window");
    }
}
