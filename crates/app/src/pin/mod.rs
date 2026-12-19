//! Floating Smart Pin windows (`WindowKind::Panel`).
//!
//! ## Module Contract
//! - Entrypoint: [`pin_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::pins`] and renders one borderless floating
//!   `WindowKind::Panel` (`WindowLevel::Floating`, `Workspaces::All`,
//!   `frame: WindowFrameStyle::None`, `transparent: true`, `resizable: true`,
//!   aspect-ratio locked) per [`PinEntry`].
//! - Inner view [`pin_content`] is cleanly separated so `nsh-testing` headless
//!   tests can mount and exercise Smart Pin interactions directly.
//! - Supports drag-to-move (`.window_drag`), edge/corner resize, mouse-wheel
//!   opacity (`20%`–`100%`), pinch / keyboard zoom (`Cmd+=`, `Cmd+-`, `Cmd+0`),
//!   hover floating micro-toolbar, offline Vision OCR text selection, and
//!   copy/save/close via [`AppBridge`].

mod toolbar;

use std::sync::Arc;
use std::time::{Duration, Instant};

use apus_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use apus_core::ocr::{NormalizedTextBlock, OcrLayerState};
use apus_core::pin::{MIN_PIN_DIMENSION, PinState};
use apus_core::settings::ResolvedLanguage;
use nsh_core::desktop::{WindowFrame, WindowKind, WindowPosition};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{WindowRef, current_window, window as desktop_window};
use nsh_core::prelude::{
    AnyElement, Bounds, ContextMenuEvent, Cursor, Interactive, IntoElement, MouseEvent, Owner,
    Painter, ParentElement, PinchEvent, PointerEvents, Points, PressEvent, ResizeMode,
    ResponderEvent, Signal, SignalEquals, Styled, TouchClaim, WheelEvent, blocking, bounds, canvas,
    cleanup, dynamic, each, image, on_key, point, px, rgba, set_timeout, signal, signal_with, size,
    spawn, view, when,
};

use self::toolbar::{pin_hover_trigger, pin_micro_toolbar, pin_toast_badge};
use crate::bridge::{AppBridge, PinEntry, timestamp_filename};
use crate::i18n::{fmt_copied_text, fmt_pin_ocr_ready, fmt_pin_opacity, resolve_language, strings};
use crate::theme::metrics;

/// Duration before transient status toasts automatically dismiss.
const TOAST_AUTO_DISMISS_MS: u64 = 1_600;

/// Minimum physical width/height before generating an async 0.5× Lanczos mipmap.
const MIPMAP_MIN_DIM_PX: u32 = 256;

/// Maximum GPU texture edge for displaying a pinned screenshot (`<= Metal 16384px`
/// 2D texture limit). Full-resolution pixels remain on [`PinController`] for
/// lossless Save PNG, Copy Image, and Vision OCR.
const MAX_PIN_GPU_DIM: u32 = 8_192;

/// Debounce delay before emitting settled drag/zoom lifecycle logs.
const LIFECYCLE_SETTLE_MS: u64 = 250;

/// Grace window after programmatic zoom during which live layout size updates
/// are not synced back into [`PinState`].
const ZOOM_SYNC_GRACE: Duration = Duration::from_millis(250);

/// Grace window after a single click during which native `window_drag` is
/// paused so the second click of a double-click reaches `on_press` with
/// `clicks >= 2` instead of triggering macOS title-bar `NSWindow::zoom:`.
const DOUBLE_CLICK_ARM_MS: u64 = 550;

/// Reactive host rendering one floating NSH `WindowKind::Panel` per active Smart Pin.
pub fn pin_host(bridge: AppBridge) -> AnyElement {
    let pins_sig = bridge.pins;
    let bridge_for_list = bridge;

    view()
        .child(each(
            move || pins_sig.get().into_iter().map(|p| p.id).collect::<Vec<_>>(),
            |id| *id,
            move |id_sig, _idx| {
                let pin_id = id_sig.get_untracked();
                let bridge = bridge_for_list.clone();
                let Some(entry) = pins_sig
                    .get_untracked()
                    .into_iter()
                    .find(|p| p.id == pin_id)
                else {
                    return view().into_element();
                };

                let base = entry.state.base_size();
                let current = entry.state.current_size();
                let w = current.width.max(MIN_PIN_DIMENSION) as f32;
                let h = current.height.max(MIN_PIN_DIMENSION) as f32;
                let aspect = if base.height > 0.0 {
                    Some((base.width / base.height) as f32)
                } else if h > 0.0 {
                    Some(w / h)
                } else {
                    None
                };
                let floor_w = MIN_PIN_DIMENSION.min(base.width);
                let floor_h = MIN_PIN_DIMENSION.min(base.height);
                let min_scale = (floor_w / base.width.max(1.0))
                    .max(floor_h / base.height.max(1.0))
                    .min(1.0);
                let min_w = (base.width * min_scale).max(floor_w) as f32;
                let min_h = (base.height * min_scale).max(floor_h) as f32;

                let mut attrs = crate::window_presets::floating_panel(true);
                // Omit `NonactivatingPanel` so macOS delivers trackpad `Magnify`
                // (two-finger pinch) events to the Smart Pin window.
                attrs.activate = Some(true);
                attrs.aspect_ratio = Some(aspect);
                attrs.min_size = Some(Some(size(px(min_w), px(min_h))));

                let bridge_close = bridge.clone();
                desktop_window()
                    .id(format!("apus-pin-{pin_id}"))
                    .kind(WindowKind::Panel)
                    .default_position(WindowPosition::At(point(
                        px(entry.origin.x as f32),
                        px(entry.origin.y as f32),
                    )))
                    .default_size(size(px(w), px(h)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_pin_with_reason(pin_id, "window_closed");
                        }
                    })
                    .content(move || pin_content(entry.clone(), bridge.clone()))
                    .into_element()
            },
        ))
        .into_element()
}

/// Shared reactive controller for a single Smart Pin panel instance.
///
/// Cheap to clone (`Copy` signals + `Arc` pixel buffer + [`AppBridge`] + [`WindowRef`]).
#[derive(Clone)]
pub(crate) struct PinController {
    /// Window-root NSH [`Owner`] so tasks and toast timers started from the
    /// `dynamic` micro-toolbar survive toolbar reruns and cancel on pin close.
    owner: Owner,
    pub(crate) pin_id: u64,
    pub(crate) rgba: Arc<[u8]>,
    pub(crate) pixel_size: PhysicalSize,
    pub(crate) scale_factor: f64,
    pub(crate) bridge: AppBridge,
    pub(crate) window_ref: WindowRef,
    pub(crate) pin_state: Signal<PinState>,
    pub(crate) live_size: Signal<LogicalSize>,
    pub(crate) hovered: Signal<bool>,
    pub(crate) menu_pinned: Signal<bool>,
    pub(crate) toolbar_page: Signal<u8>,
    pub(crate) double_click_armed: Signal<bool>,
    pub(crate) double_click_seq: Signal<u64>,
    pub(crate) ocr_layer: Signal<Option<Arc<OcrLayerState>>>,
    pub(crate) ocr_loading: Signal<bool>,
    pub(crate) ocr_seq: Signal<u64>,
    pub(crate) toast: Signal<Option<String>>,
    pub(crate) toast_seq: Signal<u64>,
    pub(crate) half_image_src: Signal<Option<ImageSrc>>,
    pub(crate) half_mipmap_requested: Signal<bool>,
    pub(crate) zoom_in_flight_until: Signal<Option<Instant>>,
    pub(crate) last_zoom_bounds: Signal<Option<LogicalRect>>,
    pub(crate) zoom_log_seq: Signal<u64>,
    pub(crate) last_origin: Signal<Option<LogicalPoint>>,
    pub(crate) drag_log_seq: Signal<u64>,
}

impl PinController {
    fn new(entry: &PinEntry, bridge: AppBridge, window_ref: WindowRef) -> Self {
        let initial_size = entry.state.current_size();
        Self {
            owner: Owner::current(),
            pin_id: entry.id,
            rgba: Arc::clone(&entry.rgba),
            pixel_size: entry.pixel_size,
            scale_factor: entry.scale_factor,
            bridge,
            window_ref,
            pin_state: signal(entry.state),
            live_size: signal(initial_size),
            hovered: signal(false),
            menu_pinned: signal(false),
            toolbar_page: signal(0),
            double_click_armed: signal(false),
            double_click_seq: signal(0),
            ocr_layer: signal_with(None, SignalEquals::Never),
            ocr_loading: signal(false),
            ocr_seq: signal(0),
            toast: signal(None),
            toast_seq: signal(0),
            half_image_src: signal_with(None, SignalEquals::Never),
            half_mipmap_requested: signal(false),
            zoom_in_flight_until: signal(None),
            last_zoom_bounds: signal(None),
            zoom_log_seq: signal(0),
            last_origin: signal(Some(entry.origin)),
            drag_log_seq: signal(0),
        }
    }

    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    fn lang(&self) -> ResolvedLanguage {
        resolve_language(self.bridge.settings.get_untracked().language)
    }

    /// Displays a transient status toast that auto-dismisses after [`TOAST_AUTO_DISMISS_MS`].
    pub(crate) fn show_toast(&self, message: impl Into<String>) {
        let next_seq = self.toast_seq.get_untracked().wrapping_add(1);
        self.toast_seq.set(next_seq);
        self.toast.set(Some(message.into()));

        let toast_sig = self.toast;
        let seq_sig = self.toast_seq;
        self.owner.run(|| {
            drop(set_timeout(
                Duration::from_millis(TOAST_AUTO_DISMISS_MS),
                move || {
                    if seq_sig.get_untracked() == next_seq {
                        toast_sig.set(None);
                    }
                },
            ));
        });
    }

    /// Displays a persistent toast until cleared or replaced (used while OCR is running).
    fn show_persistent_toast(&self, message: impl Into<String>) {
        let next_seq = self.toast_seq.get_untracked().wrapping_add(1);
        self.toast_seq.set(next_seq);
        self.toast.set(Some(message.into()));
    }

    /// Clears any active status toast immediately.
    fn clear_toast(&self) {
        let next_seq = self.toast_seq.get_untracked().wrapping_add(1);
        self.toast_seq.set(next_seq);
        self.toast.set(None);
    }

    /// Adjusts pin opacity by `delta` (`20%`–`100%`) and displays the live opacity toast.
    pub(crate) fn adjust_opacity(&self, delta: f64) {
        let mut next = self.pin_state.get_untracked();
        next.adjust_opacity(delta);
        self.pin_state.set(next);
        self.show_toast(fmt_pin_opacity(self.lang(), next.opacity_percent()));
    }

    /// Applies a zoom mutation to [`PinState`], reprojects OCR boxes, resizes the
    /// floating panel around `anchor` (or center), and displays the zoom toast.
    pub(crate) fn apply_zoom(
        &self,
        zoom_fn: impl FnOnce(&mut PinState) -> LogicalSize,
        anchor: Option<LogicalPoint>,
    ) {
        let mut next = self.pin_state.get_untracked();
        let new_size = zoom_fn(&mut next);
        self.pin_state.set(next);
        self.live_size.set(new_size);
        let zoom_in_flight = self
            .zoom_in_flight_until
            .get_untracked()
            .is_some_and(|until| Instant::now() < until);
        self.zoom_in_flight_until
            .set(Some(Instant::now() + ZOOM_SYNC_GRACE));

        self.reproject_ocr(new_size);
        if next.scale() <= 0.75 {
            self.ensure_half_mipmap(next.base_size());
        }

        let base_bounds = if zoom_in_flight {
            self.last_zoom_bounds.get_untracked()
        } else {
            None
        }
        .or_else(|| {
            self.window_ref.state().map(|win_state| {
                let b = win_state.bounds;
                LogicalRect::new(
                    f64::from(b.origin.x.0),
                    f64::from(b.origin.y.0),
                    f64::from(b.size.width.0),
                    f64::from(b.size.height.0),
                )
            })
        });

        if let Some(prev) = base_bounds {
            let target = match anchor {
                Some(pt) => next.anchored_bounds_from(prev, pt),
                None => next.centered_bounds_from(prev),
            };
            self.last_zoom_bounds.set(Some(target));
            self.window_ref.set_bounds(WindowFrame {
                x: Some(px(target.x as f32)),
                y: Some(px(target.y as f32)),
                width: Some(px(target.width as f32)),
                height: Some(px(target.height as f32)),
                animated: Some(false),
            });
        } else {
            self.last_zoom_bounds.set(None);
            self.window_ref.set_bounds(WindowFrame {
                x: None,
                y: None,
                width: Some(px(new_size.width as f32)),
                height: Some(px(new_size.height as f32)),
                animated: Some(false),
            });
        }

        self.show_toast(format!("{}%", next.scale_percent()));
        self.schedule_zoom_log(next.scale_percent());
    }

    fn schedule_zoom_log(&self, scale_pct: u32) {
        let next_seq = self.zoom_log_seq.get_untracked().wrapping_add(1);
        self.zoom_log_seq.set(next_seq);
        let seq_sig = self.zoom_log_seq;
        let pin_id = self.pin_id;
        self.owner.run(|| {
            drop(set_timeout(
                Duration::from_millis(LIFECYCLE_SETTLE_MS),
                move || {
                    if seq_sig.get_untracked() == next_seq {
                        tracing::info!(
                            target: "apus::pin",
                            pin_id,
                            scale_pct,
                            "pin_zoom_settled"
                        );
                    }
                },
            ));
        });
    }

    fn sync_bounds_change(&self, bounds: LogicalRect) {
        self.sync_from_layout(bounds.width, bounds.height);
        let new_origin = LogicalPoint::new(bounds.x, bounds.y);
        let moved = self.last_origin.get_untracked().is_some_and(|prev| {
            (prev.x - new_origin.x).abs() > 0.5 || (prev.y - new_origin.y).abs() > 0.5
        });
        if moved {
            self.last_origin.set(Some(new_origin));
            let next_seq = self.drag_log_seq.get_untracked().wrapping_add(1);
            self.drag_log_seq.set(next_seq);
            let seq_sig = self.drag_log_seq;
            let pin_id = self.pin_id;
            self.owner.run(|| {
                drop(set_timeout(
                    Duration::from_millis(LIFECYCLE_SETTLE_MS),
                    move || {
                        if seq_sig.get_untracked() == next_seq {
                            tracing::info!(
                                target: "apus::pin",
                                pin_id,
                                x = new_origin.x,
                                y = new_origin.y,
                                w = bounds.width,
                                h = bounds.height,
                                "pin_drag_settled"
                            );
                        }
                    },
                ));
            });
        }
    }

    /// Generates an async 0.5× Lanczos-3 mipmap lazily once zoomed <= 75%.
    fn ensure_half_mipmap(&self, base_size: LogicalSize) {
        if self.half_mipmap_requested.get_untracked() {
            return;
        }
        self.half_mipmap_requested.set(true);
        self.spawn_half_mipmap(base_size);
    }

    /// Generates an async 0.5× Lanczos-3 mipmap off-thread for crisp downscaled
    /// Smart Pin rendering when zoomed to `<= 60%`.
    fn spawn_half_mipmap(&self, base_size: LogicalSize) {
        let expected_len = (self.pixel_size.width as usize)
            .saturating_mul(self.pixel_size.height as usize)
            .saturating_mul(4);
        if self.pixel_size.width < MIPMAP_MIN_DIM_PX
            || self.pixel_size.height < MIPMAP_MIN_DIM_PX
            || self.rgba.len() != expected_len
        {
            return;
        }
        let rgba_bg = Arc::clone(&self.rgba);
        let src_size = self.pixel_size;
        let half_max = (MAX_PIN_GPU_DIM / 2).max(1);
        let raw_w = (src_size.width / 2).max(1);
        let raw_h = (src_size.height / 2).max(1);
        let scale = (f64::from(half_max) / f64::from(raw_w.max(raw_h))).min(1.0);
        let dst = PhysicalSize::new(
            ((f64::from(raw_w) * scale).round() as u32).clamp(1, half_max),
            ((f64::from(raw_h) * scale).round() as u32).clamp(1, half_max),
        );
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let down = blocking(move || {
                apus_core::image::downsample_rgba_lanczos3(&rgba_bg, src_size, dst)
            })
            .await
            .ok()
            .flatten();
            if let Some(down) = down {
                let mipmap_mb = down.rgba.len() as f64 / (1024.0 * 1024.0);
                let mip_src = ImageSrc::rgba(
                    down.size.width,
                    down.size.height,
                    Arc::<[u8]>::from(down.rgba),
                )
                .size(size(
                    px(base_size.width as f32),
                    px(base_size.height as f32),
                ));
                ctrl.half_image_src.set(Some(mip_src));
                let mem = apus_platform::process_memory_snapshot();
                tracing::info!(
                    target: "apus::mem",
                    pin_id = ctrl.pin_id,
                    mipmap_mb = format_args!("{mipmap_mb:.1}"),
                    phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                    resident_mb = format_args!("{:.1}", mem.resident_mb),
                    "pin_mipmap_ready"
                );
            }
        });
    }

    /// Resets scale to `100%` and opacity to `100%`, resizing back to base size.
    pub(crate) fn reset_transform(&self) {
        self.toolbar_page.set(0);
        self.apply_zoom(PinState::reset_transform, None);
    }

    /// Shows or hides the pinned micro-toolbar, resetting paging on close.
    pub(crate) fn set_menu_pinned(&self, pinned: bool) {
        self.menu_pinned.set(pinned);
        if !pinned {
            self.toolbar_page.set(0);
        }
    }

    /// Advances the compact narrow-pin toolbar page modulo `page_count`.
    pub(crate) fn cycle_toolbar_page(&self, page_count: u8) {
        let count = page_count.max(1);
        self.toolbar_page
            .set(self.toolbar_page.get_untracked().wrapping_add(1) % count);
    }

    /// Briefly disables native `window_drag` after a single click so a follow-up
    /// double-click is delivered to `on_press` instead of `NSWindow::zoom:`.
    pub(crate) fn arm_double_click_window(&self) {
        let next_seq = self.double_click_seq.get_untracked().wrapping_add(1);
        self.double_click_seq.set(next_seq);
        self.double_click_armed.set(true);

        let armed_sig = self.double_click_armed;
        let seq_sig = self.double_click_seq;
        self.owner.run(|| {
            drop(set_timeout(
                Duration::from_millis(DOUBLE_CLICK_ARM_MS),
                move || {
                    if seq_sig.get_untracked() == next_seq {
                        armed_sig.set(false);
                    }
                },
            ));
        });
    }

    fn disarm_double_click_window(&self) {
        self.double_click_seq
            .set(self.double_click_seq.get_untracked().wrapping_add(1));
        self.double_click_armed.set(false);
    }

    /// Synchronizes [`PinState`] scale and OCR projection after an external
    /// edge/corner drag resize.
    fn sync_from_layout(&self, width: f64, height: f64) {
        if width <= 1.0 || height <= 1.0 {
            return;
        }
        let live = LogicalSize::new(width, height);
        let prev = self.live_size.get_untracked();
        let changed =
            (prev.width - live.width).abs() > 0.5 || (prev.height - live.height).abs() > 0.5;
        if !changed {
            return;
        }
        self.live_size.set(live);

        let zoom_in_flight = self
            .zoom_in_flight_until
            .get_untracked()
            .is_some_and(|until| Instant::now() < until);
        if !zoom_in_flight {
            let mut next = self.pin_state.get_untracked();
            next.sync_scale_from_size(live);
            self.pin_state.set(next);
            if next.scale() <= 0.75 {
                self.ensure_half_mipmap(next.base_size());
            }
            self.reproject_ocr(live);
        }
    }

    fn reproject_ocr(&self, target_size: LogicalSize) {
        if let Some(existing) = self.ocr_layer.get_untracked() {
            let mut updated = (*existing).clone();
            updated.reproject(LogicalRect::new(
                0.0,
                0.0,
                target_size.width,
                target_size.height,
            ));
            self.ocr_layer.set(Some(Arc::new(updated)));
        }
    }

    /// Toggles the offline Apple Vision OCR text-selection overlay.
    pub(crate) fn toggle_ocr(&self) {
        let mut state = self.pin_state.get_untracked();
        if state.is_ocr_active() {
            state.set_ocr_active(false);
            self.pin_state.set(state);
            self.ocr_loading.set(false);
            self.ocr_seq
                .set(self.ocr_seq.get_untracked().wrapping_add(1));
            if let Some(existing) = self.ocr_layer.get_untracked() {
                let mut cleared = (*existing).clone();
                cleared.clear_selection();
                self.ocr_layer.set(Some(Arc::new(cleared)));
            }
            self.clear_toast();
            return;
        }

        // Reuse cached OCR results when already recognized for this pin.
        if let Some(existing) = self.ocr_layer.get_untracked() {
            let cur = self.live_size.get_untracked();
            let mut reprojected = (*existing).clone();
            reprojected.reproject(LogicalRect::new(0.0, 0.0, cur.width, cur.height));
            let count = reprojected.len();
            self.ocr_layer.set(Some(Arc::new(reprojected)));
            state.set_ocr_active(true);
            self.pin_state.set(state);
            self.show_toast(fmt_pin_ocr_ready(self.lang(), count));
            return;
        }

        if self.ocr_loading.get_untracked() {
            return;
        }

        let Some(services) = self.bridge.services.clone() else {
            self.show_toast(strings(self.lang()).toast_ocr_failed);
            return;
        };

        let next_seq = self.ocr_seq.get_untracked().wrapping_add(1);
        self.ocr_seq.set(next_seq);
        self.ocr_loading.set(true);
        state.set_ocr_active(true);
        self.pin_state.set(state);
        self.show_persistent_toast(strings(self.lang()).pin_ocr_loading);

        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.pixel_size;
        let ocr_engine = Arc::clone(&services.ocr);
        let ctrl = self.clone();

        self.spawn_in_window(async move {
            let started = Instant::now();
            let result = blocking(move || ocr_engine.recognize_rgba(&rgba, phys_size)).await;

            if ctrl.ocr_seq.get_untracked() != next_seq
                || !ctrl.pin_state.get_untracked().is_ocr_active()
            {
                return;
            }
            ctrl.ocr_loading.set(false);
            let lang = ctrl.lang();
            let t = strings(lang);

            match result {
                Ok(Ok(blocks)) if blocks.is_empty() => {
                    let mut s = ctrl.pin_state.get_untracked();
                    s.set_ocr_active(false);
                    ctrl.pin_state.set(s);
                    ctrl.show_toast(t.pin_no_text);
                }
                Ok(Ok(blocks)) => {
                    let normalized: Vec<NormalizedTextBlock> = blocks
                        .into_iter()
                        .map(|b| NormalizedTextBlock {
                            text: b.text,
                            normalized_bounds: b.normalized_bounds,
                            confidence: b.confidence,
                        })
                        .collect();
                    let cur = ctrl.live_size.get_untracked();
                    let layer = OcrLayerState::from_blocks(
                        &normalized,
                        LogicalRect::new(0.0, 0.0, cur.width, cur.height),
                    );
                    let count = layer.len();
                    ctrl.ocr_layer.set(Some(Arc::new(layer)));
                    tracing::info!(
                        blocks = count,
                        elapsed_ms = started.elapsed().as_millis(),
                        "Smart Pin Vision OCR complete"
                    );
                    ctrl.show_toast(fmt_pin_ocr_ready(lang, count));
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "Smart Pin Vision OCR failed");
                    let mut s = ctrl.pin_state.get_untracked();
                    s.set_ocr_active(false);
                    ctrl.pin_state.set(s);
                    ctrl.show_toast(t.toast_ocr_failed);
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "Smart Pin OCR background task failed");
                    let mut s = ctrl.pin_state.get_untracked();
                    s.set_ocr_active(false);
                    ctrl.pin_state.set(s);
                    ctrl.show_toast(t.toast_ocr_failed);
                }
            }
        });
    }

    /// Copies selected OCR text if OCR is active and at least one box is selected;
    /// otherwise copies the full RGBA image to the system clipboard.
    pub(crate) fn copy_action(&self) {
        if self.pin_state.get_untracked().is_ocr_active()
            && let Some(layer) = self.ocr_layer.get_untracked()
            && layer.has_selection()
        {
            let selected_text = layer.merged_selected_text();
            if !selected_text.is_empty() {
                let selected_count = layer.selected_count();
                let all_selected = !layer.is_empty() && selected_count == layer.len();
                self.bridge.copy_text(selected_text);
                if all_selected {
                    let mut cleared = (*layer).clone();
                    cleared.clear_selection();
                    self.ocr_layer.set(Some(Arc::new(cleared)));
                }
                self.show_toast(fmt_copied_text(self.lang(), selected_count));
                return;
            }
        }

        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.pixel_size;
        let scale = self.native_scale_factor();
        let bridge = self.bridge.clone();
        self.show_toast(strings(self.lang()).pin_copied_image);

        self.spawn_in_window(async move {
            let res = blocking(move || {
                bridge.copy_rgba_image_with_scale(phys_size.width, phys_size.height, &rgba, scale)
            })
            .await;
            if let Ok(Err(err)) = res {
                tracing::error!(error = %err, "failed to copy Smart Pin image to clipboard");
            }
        });
    }

    fn native_scale_factor(&self) -> f64 {
        if self.scale_factor.is_finite() && self.scale_factor > 0.0 {
            self.scale_factor.max(1.0)
        } else {
            1.0
        }
    }

    /// Saves the pinned RGBA buffer directly to the configured save directory
    /// off-thread (`Cmd+S` / Save button) and shows a confirmation toast.
    pub(crate) fn save_png_action(&self) {
        let scale = self.native_scale_factor();
        let path = self.bridge.save_rgba_auto_png_with_scale(
            "Apus-Pin",
            self.pixel_size,
            scale,
            Arc::clone(&self.rgba),
        );
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| timestamp_filename("Apus-Pin", "png"));
        self.show_toast(display_name);
    }

    /// Prompts for a PNG destination via NSH's native Save Dialog (`Shift+Cmd+S`)
    /// and writes the pinned RGBA buffer off-thread.
    pub(crate) fn save_png_as_action(&self) {
        let default_name = timestamp_filename("Apus-Pin", "png");
        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.pixel_size;
        let scale = self.native_scale_factor();
        let ctrl = self.clone();

        self.spawn_in_window(async move {
            let target_path = match ctrl
                .bridge
                .prompt_save_file(&default_name, "PNG Image", &["png"])
                .await
            {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(_) => ctrl
                    .bridge
                    .shared_settings
                    .save_directory()
                    .join(&default_name),
            };

            let display_name = target_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(default_name);

            let color_profile = ctrl.bridge.shared_settings.snapshot().color_profile;
            let write_res = blocking(move || {
                apus_platform::save_rgba_as_png_with_profile(
                    &rgba,
                    phys_size,
                    scale,
                    color_profile,
                    &target_path,
                )
            })
            .await;

            match write_res {
                Ok(Ok(())) => ctrl.show_toast(display_name),
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to save Smart Pin PNG");
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "Smart Pin PNG save task failed");
                }
            }
        });
    }

    /// Selects every recognized OCR box when the OCR overlay is active.
    fn select_all_ocr(&self) {
        if !self.pin_state.get_untracked().is_ocr_active() {
            return;
        }
        if let Some(existing) = self.ocr_layer.get_untracked() {
            let mut updated = (*existing).clone();
            updated.select_all();
            self.ocr_layer.set(Some(Arc::new(updated)));
        }
    }

    /// Dismisses this Smart Pin panel via [`AppBridge::close_pin_with_reason`].
    pub(crate) fn close_with_reason(&self, reason: &'static str) {
        self.bridge.close_pin_with_reason(self.pin_id, reason);
    }

    /// Handles Escape key with layered dismissal: pinned menu -> OCR -> close pin.
    fn handle_escape(&self) {
        if self.menu_pinned.get_untracked() {
            self.set_menu_pinned(false);
        } else if self.pin_state.get_untracked().is_ocr_active() {
            self.toggle_ocr();
        } else {
            self.close_with_reason("esc_key");
        }
    }
}

/// Renders the inner interactive content of a single Smart Pin floating panel.
///
/// Separated from [`pin_host`] so `nsh-testing` headless tests can mount and
/// verify Smart Pin rendering, opacity, zoom, OCR, and toolbar controls directly.
pub fn pin_content(entry: PinEntry, bridge: AppBridge) -> AnyElement {
    let window_ref = current_window();
    window_ref.focus();
    bridge.register_pin_window(entry.id, window_ref.clone());

    let bridge_cleanup = bridge.clone();
    let pin_id_cleanup = entry.id;
    cleanup(move || {
        bridge_cleanup.unregister_pin_window(pin_id_cleanup);
    });

    let ctrl = PinController::new(&entry, bridge, window_ref.clone());

    // Sync external window resize/move events into PinState, OCR projection, and lifecycle logs.
    let ctrl_bounds = ctrl.clone();
    window_ref.on_bounds_change(move |b| {
        ctrl_bounds.sync_bounds_change(LogicalRect::new(
            f64::from(b.origin.x.0),
            f64::from(b.origin.y.0),
            f64::from(b.size.width.0),
            f64::from(b.size.height.0),
        ));
    });

    // Register window-scoped keyboard shortcuts (cleaned up automatically when
    // this panel closes).
    register_pin_shortcuts(&ctrl);

    let base_size = entry.state.base_size();

    let image_src = build_gpu_pin_src(&entry.rgba, entry.pixel_size, base_size);

    let pin_state_sig = ctrl.pin_state;
    let half_image_sig = ctrl.half_image_src;
    let hovered_sig = ctrl.hovered;
    let menu_pinned_sig = ctrl.menu_pinned;
    let double_click_armed_sig = ctrl.double_click_armed;
    let ocr_layer_sig = ctrl.ocr_layer;
    let toast_sig = ctrl.toast;
    let bridge_theme = ctrl.bridge.clone();
    let bridge_toast = ctrl.bridge.clone();

    let ctrl_enter = ctrl.clone();
    let ctrl_leave = ctrl.clone();
    let ctrl_wheel = ctrl.clone();
    let ctrl_pinch = ctrl.clone();
    let ctrl_press = ctrl.clone();
    let ctrl_context = ctrl.clone();
    let ctrl_layout = ctrl.clone();
    let ctrl_toolbar = ctrl.clone();
    let ctrl_ocr_down = ctrl.clone();
    let ctrl_ocr_move = ctrl.clone();
    let ctrl_ocr_up = ctrl;

    // Pinned image + 1px hairline border layer (modulated by PinState opacity).
    let mut image_layer = view()
        .absolute()
        .inset_0()
        .size_full()
        .rounded(px(metrics::PIN_WINDOW_RADIUS))
        .overflow_hidden()
        .opacity(move || pin_state_sig.get().opacity() as f32);

    if let Some(src) = image_src {
        image_layer = image_layer.child(
            image(move || {
                if pin_state_sig.get().scale() <= 0.6
                    && let Some(half) = half_image_sig.get()
                {
                    half
                } else {
                    src.clone()
                }
            })
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ResizeMode::Contain)
            .rounded(px(metrics::PIN_WINDOW_RADIUS)),
        );
    }

    // Paint the 1px hairline border ON TOP of the edge-to-edge rounded image
    // so it never insets the image or exposes a 1px gap.
    image_layer = image_layer.child(
        view()
            .absolute()
            .inset_0()
            .size_full()
            .pointer_events(PointerEvents::None)
            .rounded(px(metrics::PIN_WINDOW_RADIUS))
            .border_1()
            .border_color(move || rgba(bridge_theme.surface_theme().pin_border)),
    );

    // Interactive OCR text-box overlay (rendered and pointer-active only when OCR is enabled).
    let ocr_overlay = when(
        move || pin_state_sig.get().is_ocr_active() && ocr_layer_sig.get().is_some(),
        move || {
            let down = ctrl_ocr_down.clone();
            let hover = ctrl_ocr_move.clone();
            let drag = ctrl_ocr_move.clone();
            let up = ctrl_ocr_up.clone();
            let term = ctrl_ocr_up.clone();
            view()
                .test_id("pin-ocr-overlay")
                .absolute()
                .inset_0()
                .size_full()
                .window_drag(false)
                .cursor(Cursor::Text)
                .claim_touches(TouchClaim::on_start())
                .on_mouse_move(move |e: &MouseEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
                    if let Some(existing) = hover.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_move(pos) {
                            hover.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_grant(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = down.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        updated.on_pointer_down(pos);
                        down.ocr_layer.set(Some(Arc::new(updated)));
                    }
                })
                .on_responder_move(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = drag.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_move(pos) {
                            drag.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_release(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = up.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_up(pos) {
                            up.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_terminate(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = term.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_up(pos) {
                            term.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .child(
                    canvas(move || {
                        ocr_layer_sig
                            .get()
                            .map_or_else(Painter::new, |layer| paint_ocr_overlay(&layer))
                    })
                    .absolute()
                    .inset_0()
                    .size_full()
                    .pointer_events(PointerEvents::None),
                )
        },
    );

    // Unobtrusive 26×26px `⋯` hover trigger pill; expands into the full
    // 5-button micro-toolbar on click or right-click so the image stays clear.
    let hover_toolbar = dynamic(move || {
        if menu_pinned_sig.get() {
            pin_micro_toolbar(ctrl_toolbar.clone())
        } else if hovered_sig.get() {
            pin_hover_trigger(ctrl_toolbar.clone())
        } else {
            view().into_element()
        }
    });

    // Subtle transient status toast badge (bottom-left).
    let toast_overlay = dynamic(move || {
        if let Some(message) = toast_sig.get() {
            pin_toast_badge(message, bridge_toast.surface_theme())
        } else {
            view().into_element()
        }
    });

    let pin_test_id = format!("apus-smart-pin-{}", entry.id);
    view()
        .test_id(&pin_test_id)
        .relative()
        .size_full()
        .rounded(px(metrics::PIN_WINDOW_RADIUS))
        .overflow_hidden()
        .focusable(true)
        .window_drag(move || !pin_state_sig.get().is_ocr_active() && !double_click_armed_sig.get())
        .cursor(move || {
            if pin_state_sig.get().is_ocr_active() {
                Cursor::Text
            } else {
                Cursor::Default
            }
        })
        .on_layout(move |b: &Bounds<Points>| {
            ctrl_layout.sync_from_layout(f64::from(b.size.width.0), f64::from(b.size.height.0));
        })
        .on_mouse_enter(move |_: &MouseEvent| {
            ctrl_enter.hovered.set(true);
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ctrl_leave.hovered.set(false);
        })
        .on_wheel(move |e: &WheelEvent| {
            let delta_y = f64::from(e.delta.points(px(20.0)).y.0);
            if delta_y.abs() < 1e-4 {
                return;
            }
            if e.modifiers.cmd || e.modifiers.ctrl || e.modifiers.alt {
                // `Cmd/Ctrl/Alt + Scroll` adjusts opacity (`20%`–`100%`).
                let opacity_delta = (-delta_y * 0.0025).clamp(-0.15, 0.15);
                ctrl_wheel.adjust_opacity(opacity_delta);
            } else {
                // Plain two-finger scroll zooms around the cursor anchor.
                let anchor =
                    LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
                ctrl_wheel.apply_zoom(|pin| pin.zoom_by_scroll(-delta_y), Some(anchor));
            }
        })
        .on_pinch(move |e: &PinchEvent| {
            let delta = f64::from(e.delta.0);
            if delta.abs() < 1e-4 {
                return;
            }
            let anchor = LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
            ctrl_pinch.apply_zoom(|pin| pin.zoom_by_pinch(delta), Some(anchor));
        })
        .on_press(move |e: &PressEvent| {
            ctrl_press.clear_toast();
            if ctrl_press.menu_pinned.get_untracked() {
                ctrl_press.set_menu_pinned(false);
            }
            if !ctrl_press.pin_state.get_untracked().is_ocr_active() {
                if e.clicks >= 2 {
                    ctrl_press.disarm_double_click_window();
                    ctrl_press.close_with_reason("double_click");
                } else if e.clicks == 1 {
                    ctrl_press.arm_double_click_window();
                }
            }
        })
        .on_context_menu(move |_: &ContextMenuEvent| {
            let next = !ctrl_context.menu_pinned.get_untracked();
            ctrl_context.set_menu_pinned(next);
        })
        .child(image_layer)
        .child(ocr_overlay)
        .child(hover_toolbar)
        .child(toast_overlay)
        .into_element()
}

/// Registers all window-scoped keyboard shortcuts for a Smart Pin panel.
fn register_pin_shortcuts(ctrl: &PinController) {
    let c = ctrl.clone();
    on_key("escape", move |_| c.handle_escape());

    let c = ctrl.clone();
    on_key("mod+w", move |_| c.close_with_reason("cmd_w"));

    let c = ctrl.clone();
    on_key("mod+c", move |_| c.copy_action());

    let c = ctrl.clone();
    on_key("mod+s", move |_| c.save_png_action());

    let c = ctrl.clone();
    on_key("mod+shift+s", move |_| c.save_png_as_action());

    let c = ctrl.clone();
    on_key("mod+a", move |_| c.select_all_ocr());

    let c = ctrl.clone();
    on_key("mod+=", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(1.15), None);
    });

    let c = ctrl.clone();
    on_key("mod+-", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(0.85), None);
    });

    let c = ctrl.clone();
    on_key("mod+0", move |_| c.reset_transform());

    let c = ctrl.clone();
    on_key("=", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(1.15), None);
    });

    let c = ctrl.clone();
    on_key("-", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(0.85), None);
    });

    let c = ctrl.clone();
    on_key("0", move |_| c.reset_transform());

    let c = ctrl.clone();
    on_key("[", move |_| c.adjust_opacity(-0.1));

    let c = ctrl.clone();
    on_key("]", move |_| c.adjust_opacity(0.1));

    let c = ctrl.clone();
    on_key("o", move |_| c.toggle_ocr());
}

/// Paints OCR text bounding boxes and the active marquee selection rectangle
/// onto an NSH [`Painter`].
#[must_use]
pub(crate) fn paint_ocr_overlay(ocr: &OcrLayerState) -> Painter {
    let mut p = Painter::new();
    let hovered_idx = ocr.hovered_index();

    for (idx, item) in ocr.boxes().iter().enumerate() {
        let selected = ocr.is_selected(idx);
        let hovered = hovered_idx == Some(idx);
        let (fill, border) = if selected {
            (0x38BD_F866_u32, 0x38BD_F8FF_u32)
        } else if hovered {
            (0x38BD_F833_u32, 0x7DD3_FCFF_u32)
        } else {
            (0xFACC_152E_u32, 0xFACC_1599_u32)
        };
        let rect = bounds(
            point(px(item.bounds.x as f32), px(item.bounds.y as f32)),
            size(
                px(item.bounds.width.max(2.0) as f32),
                px(item.bounds.height.max(2.0) as f32),
            ),
        );
        p = p
            .begin_path()
            .round_rect(rect, px(3.0))
            .fill_color(rgba(fill))
            .fill()
            .stroke_color(rgba(border))
            .line_width(1.0_f32)
            .stroke();
    }

    if let Some(marquee) = ocr.marquee()
        && !marquee.is_empty()
    {
        let rect = bounds(
            point(px(marquee.x as f32), px(marquee.y as f32)),
            size(px(marquee.width as f32), px(marquee.height as f32)),
        );
        p = p
            .begin_path()
            .round_rect(rect, px(2.0))
            .fill_color(rgba(0x38BD_F826_u32))
            .fill()
            .stroke_color(rgba(0x38BD_F8CC_u32))
            .line_width(1.0_f32)
            .stroke();
    }

    p
}

fn build_gpu_pin_src(
    rgba: &Arc<[u8]>,
    pixel_size: PhysicalSize,
    base_size: LogicalSize,
) -> Option<ImageSrc> {
    let expected_len = (pixel_size.width as usize)
        .checked_mul(pixel_size.height as usize)?
        .checked_mul(4)?;
    if pixel_size.width == 0 || pixel_size.height == 0 || rgba.len() != expected_len {
        return None;
    }

    let longest = pixel_size.width.max(pixel_size.height);
    if longest <= MAX_PIN_GPU_DIM {
        return Some(
            ImageSrc::rgba(pixel_size.width, pixel_size.height, Arc::clone(rgba)).size(size(
                px(base_size.width as f32),
                px(base_size.height as f32),
            )),
        );
    }

    let scale = f64::from(MAX_PIN_GPU_DIM) / f64::from(longest);
    let dst = PhysicalSize::new(
        ((f64::from(pixel_size.width) * scale).round() as u32).clamp(1, MAX_PIN_GPU_DIM),
        ((f64::from(pixel_size.height) * scale).round() as u32).clamp(1, MAX_PIN_GPU_DIM),
    );
    let down = apus_core::image::downsample_rgba_lanczos3(rgba, pixel_size, dst)?;
    Some(
        ImageSrc::rgba(
            down.size.width,
            down.size.height,
            Arc::<[u8]>::from(down.rgba),
        )
        .size(size(
            px(base_size.width as f32),
            px(base_size.height as f32),
        )),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::settings::{AppSettings, LanguagePreference};
    use nsh_core::prelude::{Component, NoEvent, Scope};
    use nsh_engine::EngineConfig;

    fn sample_pin_entry(id: u64) -> PinEntry {
        let w = 4_u32;
        let h = 4_u32;
        let rgba: Arc<[u8]> = vec![0xFF_u8; (w * h * 4) as usize].into();
        PinEntry {
            id,
            rgba,
            pixel_size: PhysicalSize::new(w, h),
            origin: LogicalPoint::new(100.0, 120.0),
            scale_factor: 1.0,
            state: PinState::new(LogicalSize::new(240.0, 160.0)),
        }
    }

    struct HeadlessPinFixture;

    impl Component for HeadlessPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let entry = sample_pin_entry(42);
            pin_content(entry, bridge)
        }
    }

    #[test]
    fn headless_pin_content_mounts_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessPinFixture,
            >()))?;
        app.wait_for("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        Ok(())
    }

    #[test]
    fn headless_pin_handles_empty_rgba_without_panicking() -> Result<(), Box<dyn std::error::Error>>
    {
        struct EmptyPinFixture;
        impl Component for EmptyPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 99,
                    rgba: Arc::from([]),
                    pixel_size: PhysicalSize::new(0, 0),
                    origin: LogicalPoint::new(0.0, 0.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(100.0, 80.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                EmptyPinFixture,
            >()))?;
        app.wait_for("id:apus-smart-pin-99")?;
        Ok(())
    }

    #[test]
    fn ocr_painter_handles_selected_hovered_and_marquee() {
        let blocks = vec![
            NormalizedTextBlock {
                text: "Hello".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.3, 0.2),
                confidence: 0.99,
            },
            NormalizedTextBlock {
                text: "World".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.1, 0.3, 0.2),
                confidence: 0.98,
            },
        ];
        let mut layer =
            OcrLayerState::from_blocks(&blocks, LogicalRect::new(0.0, 0.0, 200.0, 100.0));
        layer.toggle_box(0);
        layer.update_marquee(LogicalRect::new(10.0, 10.0, 80.0, 40.0));

        let drawing = paint_ocr_overlay(&layer).finish();
        assert!(!drawing.ops.is_empty());
    }

    #[test]
    fn headless_pin_reset_badge_only_shows_when_transformed()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<HeadlessPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;
        // Open the micro-toolbar via right-click (context menu).
        app.right_click("id:apus-smart-pin-42")?;
        app.wait_for("id:pin-micro-toolbar")?;
        assert!(!app.screen().matches("id:pin-opacity-indicator")?);

        // Zoom in with '=' -> Reset 100% badge appears.
        app.press_key("=")?;
        app.wait_for("id:pin-opacity-indicator")?;
        assert!(app.screen().matches("Reset 100%")?);

        // Press Reset 100% -> badge disappears cleanly.
        app.press("id:pin-opacity-indicator")?;
        app.wait_for("100%")?;
        assert!(!app.screen().matches("id:pin-opacity-indicator")?);
        Ok(())
    }

    #[test]
    fn headless_narrow_tall_pin_wraps_micro_toolbar_without_clipping()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NarrowTallPinFixture;
        impl Component for NarrowTallPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 77,
                    rgba: Arc::from(vec![200_u8; 72 * 720 * 4]),
                    pixel_size: PhysicalSize::new(72, 720),
                    origin: LogicalPoint::new(100.0, 40.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(72.0, 720.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTallPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(72.0), px(720.0));
        cfg.environment.window = size(px(72.0), px(720.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-77")?;
        app.right_click("id:apus-smart-pin-77")?;
        app.wait_for("id:pin-micro-toolbar")?;

        for id in [
            "id:pin-btn-ocr",
            "id:pin-btn-copy",
            "id:pin-btn-save",
            "id:pin-btn-close",
        ] {
            app.wait_for(id)?;
            assert!(app.screen().matches(id)?, "expected {id} to remain visible");
        }
        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(
            bar_layout.bounds.size.width <= Points(36.0),
            "narrow tall pin toolbar should use slim vertical column, got width {}",
            bar_layout.bounds.size.width.0
        );
        Ok(())
    }

    fn dismissible_pin_view(ocr_active: bool) -> AnyElement {
        let bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        let mut entry = sample_pin_entry(42);
        entry.state.set_ocr_active(ocr_active);
        bridge.pins.set(vec![entry]);

        let bridge_for_dynamic = bridge.clone();
        view()
            .size_full()
            .child(dynamic(move || {
                if let Some(current) = bridge_for_dynamic.pins.get().into_iter().next() {
                    pin_content(current, bridge_for_dynamic.clone())
                } else {
                    view()
                        .test_id("pin-dismissed")
                        .size_full()
                        .child(nsh_core::prelude::text("dismissed"))
                        .into_element()
                }
            }))
            .into_element()
    }

    #[test]
    fn headless_pin_double_click_dismisses_and_ocr_blocks_dismiss()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NormalPinFixture;
        impl Component for NormalPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                dismissible_pin_view(false)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NormalPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;

        // First click keeps the pin open (and arms double-click suppression of window_drag).
        app.press("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        assert!(!app.screen().matches("id:pin-dismissed")?);

        // Second quick click dismisses the Smart Pin via double_click.
        app.press("id:apus-smart-pin-42")?;
        app.wait_for("id:pin-dismissed")?;
        assert!(!app.screen().matches("id:apus-smart-pin-42")?);
        Ok(())
    }

    #[test]
    fn headless_pin_ocr_active_does_not_dismiss_on_double_click()
    -> Result<(), Box<dyn std::error::Error>> {
        struct OcrPinFixture;
        impl Component for OcrPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                dismissible_pin_view(true)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<OcrPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;

        app.press("id:apus-smart-pin-42")?;
        app.press("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        assert!(!app.screen().matches("id:pin-dismissed")?);
        Ok(())
    }

    #[test]
    fn headless_pin_narrow_transformed_toolbar_stays_single_row()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NarrowTransformedFixture;
        impl Component for NarrowTransformedFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let mut state = PinState::new(LogicalSize::new(180.0, 100.0));
                state.adjust_opacity(-0.2);
                let entry = PinEntry {
                    id: 88,
                    rgba: Arc::from(vec![200_u8; 180 * 100 * 4]),
                    pixel_size: PhysicalSize::new(180, 100),
                    origin: LogicalPoint::new(100.0, 100.0),
                    scale_factor: 1.0,
                    state,
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTransformedFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(180.0), px(100.0));
        cfg.environment.window = size(px(180.0), px(100.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-88")?;
        app.right_click("id:apus-smart-pin-88")?;
        app.wait_for("id:pin-micro-toolbar")?;

        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(
            bar_layout.bounds.size.height <= Points(40.0),
            "narrow transformed pin toolbar must stay single-row, got height {}",
            bar_layout.bounds.size.height.0
        );
        assert!(
            !app.screen().matches("Reset 100%")?,
            "narrow transformed pin must use icon reset instead of wrapping text badge"
        );
        for id in [
            "id:pin-btn-ocr",
            "id:pin-btn-copy",
            "id:pin-btn-save",
            "id:pin-opacity-indicator",
            "id:pin-btn-close",
        ] {
            app.wait_for(id)?;
            assert!(app.screen().matches(id)?, "expected {id} to be visible");
        }
        Ok(())
    }

    #[test]
    fn headless_pin_ultra_narrow_short_toolbar_pages_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        struct TinyPinFixture;
        impl Component for TinyPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 91,
                    rgba: Arc::from(vec![200_u8; 96 * 64 * 4]),
                    pixel_size: PhysicalSize::new(96, 64),
                    origin: LogicalPoint::new(100.0, 100.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(96.0, 64.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<TinyPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(96.0), px(64.0));
        cfg.environment.window = size(px(96.0), px(64.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-91")?;
        app.right_click("id:apus-smart-pin-91")?;
        app.wait_for("id:pin-micro-toolbar")?;

        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(bar_layout.bounds.size.height <= Points(36.0));
        assert!(app.screen().matches("id:pin-btn-copy")?);
        assert!(app.screen().matches("id:pin-btn-more")?);
        assert!(app.screen().matches("id:pin-btn-close")?);

        // Paging reveals secondary actions on the same crisp single row.
        app.press("id:pin-btn-more")?;
        app.wait_for("id:pin-btn-ocr")?;
        assert!(app.screen().matches("id:pin-btn-save")?);
        Ok(())
    }
}
