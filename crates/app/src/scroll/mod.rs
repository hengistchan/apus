//! Floating Scroll Capture HUD window that samples incremental frames from
//! the underlying scrolling app and stitches them via `captr_core::scroll`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use captr_core::image::RgbaImageData;
use captr_core::scroll::{ScrollAppendOutcome, ScrollStitcher};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{OverlayWindowMode, PlatformServices, save_rgba_as_png};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Context, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, RenderImage,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, img, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::i18n::strings;
use crate::overlay::canvas::{MAX_GPU_ATLAS_DIM, build_render_image};
use crate::overlay::default_save_path;
use crate::pin::registry::PinWindowRegistry;
use crate::pin::spawn_smart_pin;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, metrics};

const SCROLL_POLL_INTERVAL_MS: u64 = 90;
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(120);
const HUD_WIDTH: f64 = 380.0;
const HUD_MARGIN: f64 = 8.0;
const HUD_GAP: f64 = 10.0;
const HUD_CHROME_PAD: f64 = 8.0;
/// Exact concentric outer radius (`inner_radius + padding = 6 + 8 = 14px`).
const HUD_OUTER_RADIUS: f32 = metrics::CAPSULE_INNER_RADIUS + HUD_CHROME_PAD as f32;
const CARD_GAP: f64 = 6.0;
const PREVIEW_WELL_H: f64 = 200.0;
const CONTROLS_H: f64 = 42.0;
const HUD_HEIGHT: f64 = HUD_CHROME_PAD * 2.0 + PREVIEW_WELL_H + CARD_GAP + CONTROLS_H;

/// Progress pushed from the stitcher thread to the HUD.
struct ScrollProgress {
    size: PhysicalSize,
    frames: usize,
    mismatch: bool,
    /// Fresh downsampled preview. `None` when throttled or nothing new was stitched.
    preview: Option<RgbaImageData>,
}

/// Floating borderless Scroll Capture control HUD.
pub struct ScrollHudView {
    /// Stitcher owned by the background worker and consumed via `into_image()`
    /// on Copy / Save / Pin so the main thread never stitches or clones frames.
    stitcher: Arc<Mutex<Option<ScrollStitcher>>>,
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    surface_theme: SurfaceTheme,
    focus_handle: FocusHandle,
    guide_window: Option<AnyWindowHandle>,
    active: Arc<AtomicBool>,
    /// Cached stitched dimensions & frame count for lock-free UI rendering.
    stitched_size: PhysicalSize,
    frame_count: usize,
    /// `true` while the most recent frame could not be aligned.
    last_mismatch: bool,
    /// Downsampled stitched image shown in the preview well.
    preview: Option<Arc<RenderImage>>,
    preview_size: PhysicalSize,
    /// Previous preview textures waiting for `window.drop_image`.
    retired_previews: Vec<Arc<RenderImage>>,
    /// True while background Copy or Save is writing the stitched image.
    exporting: bool,
    /// Recoverable error shown inline if Copy or Save fails (without losing the stitcher).
    error_message: Option<String>,
}

static ACTIVE_SCROLL_HUD: OnceLock<Mutex<Option<AnyWindowHandle>>> = OnceLock::new();

fn active_scroll_slot() -> &'static Mutex<Option<AnyWindowHandle>> {
    ACTIVE_SCROLL_HUD.get_or_init(|| Mutex::new(None))
}

fn register_active_scroll_hud(handle: AnyWindowHandle) {
    if let Ok(mut guard) = active_scroll_slot().lock() {
        *guard = Some(handle);
    }
}

fn clear_active_scroll_hud() {
    if let Ok(mut guard) = active_scroll_slot().lock() {
        *guard = None;
    }
}

/// Closes any currently active Scroll Capture HUD + guide border so at most
/// one scroll capture session can run at a time.
pub fn cancel_active_scroll_capture(cx: &mut AsyncApp) {
    let prev = active_scroll_slot().lock().ok().and_then(|mut g| g.take());
    if let Some(handle) = prev {
        let _ = handle.update(cx, |root, window, cx| {
            if let Ok(hud) = root.downcast::<ScrollHudView>() {
                hud.update(cx, |view, cx| view.close_guide_and_hud(window, cx));
            } else {
                window.remove_window();
            }
        });
    }
}

impl Drop for ScrollHudView {
    fn drop(&mut self) {
        clear_active_scroll_hud();
        self.active.store(false, Ordering::SeqCst);
    }
}

struct ScrollGuideView;

impl Render for ScrollGuideView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgba(0x0A84FFFF))
            .rounded(px(2.0))
    }
}

impl ScrollHudView {
    /// Constructs a new Scroll Capture HUD view (starts live background sampling when `start_sampling` is `true`).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        first_frame: RgbaImageData,
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        global_origin: LogicalPoint,
        services: PlatformServices,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        guide_window: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_sampling(
            first_frame,
            display_id,
            phys_rect,
            scale_factor,
            global_origin,
            services,
            pin_registry,
            settings,
            lang,
            guide_window,
            true,
            window,
            cx,
        )
    }

    /// Constructs a new Scroll Capture HUD view with explicit control over background sampling (useful for deterministic UI integration tests).
    #[allow(clippy::too_many_arguments)]
    pub fn new_with_sampling(
        first_frame: RgbaImageData,
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        global_origin: LogicalPoint,
        services: PlatformServices,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        guide_window: Option<AnyWindowHandle>,
        start_sampling: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let surface_theme = SurfaceTheme::resolve(settings.get().theme);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            let images = weak_close
                .update(cx, |hud, cx| {
                    hud.active.store(false, Ordering::SeqCst);
                    clear_active_scroll_hud();
                    if let Some(guide) = hud.guide_window.take() {
                        let _ = guide.update(cx, |_, win, _| win.remove_window());
                    }
                    hud.take_preview_textures()
                })
                .unwrap_or_default();
            for image in images {
                let _ = window.drop_image(image);
            }
            true
        });

        let initial_size = first_frame.size;
        let max_edge = preview_max_edge(scale_factor);
        let stitcher = ScrollStitcher::new(&first_frame);
        let initial_preview = stitcher.preview(max_edge);
        let preview_size = initial_preview.size;
        let preview = preview_render_image(&initial_preview);
        let view = Self {
            stitcher: Arc::new(Mutex::new(Some(stitcher))),
            display_id,
            phys_rect,
            scale_factor,
            global_origin,
            services,
            pin_registry,
            settings,
            lang,
            surface_theme,
            focus_handle,
            guide_window,
            active: Arc::new(AtomicBool::new(true)),
            stitched_size: initial_size,
            frame_count: 1,
            last_mismatch: false,
            preview,
            preview_size,
            retired_previews: Vec::new(),
            exporting: false,
            error_message: None,
        };
        if start_sampling {
            view.start_sampling_loop(cx);
        }
        view
    }

    /// Returns any inline export failure message (for UI inspection & testing).
    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        self.error_message.as_deref()
    }

    fn start_sampling_loop(&self, cx: &mut Context<Self>) {
        let capturer = Arc::clone(&self.services.capturer);
        let stitcher = Arc::clone(&self.stitcher);
        let active = Arc::clone(&self.active);
        let display_id = self.display_id;
        let phys_rect = self.phys_rect;
        let max_edge = preview_max_edge(self.scale_factor);
        let (status_tx, status_rx) = async_channel::bounded::<ScrollProgress>(2);

        // Background worker: prefers push-based `SCStream` (zero idle polling,
        // ~30fps event-driven, excludes Captr's own HUD/guide windows), falling
        // back to `capture_display_region` if streaming is unavailable. All
        // `ScrollStitcher::append_frame` work runs off the main thread.
        cx.background_executor()
            .spawn(async move {
                let own_pid = Some(std::process::id() as i32);
                let stream = match capturer.start_region_stream(display_id, phys_rect, own_pid) {
                    Ok(stream) => {
                        tracing::info!(
                            target: "captr::scroll",
                            display_id,
                            w = phys_rect.width,
                            h = phys_rect.height,
                            "scroll capture using SCStream push delivery"
                        );
                        Some(stream)
                    }
                    Err(err) => {
                        tracing::warn!(
                            target: "captr::scroll",
                            error = %err,
                            "SCStream unavailable, falling back to region polling"
                        );
                        None
                    }
                };

                let mut last_preview_at: Option<Instant> = None;
                let mut preview_dirty = false;
                while active.load(Ordering::Relaxed) {
                    let frame = if let Some(ref s) = stream {
                        s.recv_timeout(Duration::from_millis(80))
                    } else {
                        std::thread::sleep(Duration::from_millis(SCROLL_POLL_INTERVAL_MS));
                        if !active.load(Ordering::Relaxed) {
                            break;
                        }
                        capturer.capture_display_region(display_id, phys_rect).ok()
                    };

                    if !active.load(Ordering::Relaxed) {
                        break;
                    }

                    let preview_ready =
                        last_preview_at.is_none_or(|t| t.elapsed() >= PREVIEW_MIN_INTERVAL);
                    let update = {
                        let Ok(mut guard) = stitcher.lock() else {
                            break;
                        };
                        let Some(st) = guard.as_mut() else {
                            break;
                        };
                        match frame {
                            Some(frame) => {
                                let outcome = st.append_frame(&frame);
                                let mismatch = outcome == ScrollAppendOutcome::Mismatch;
                                let stitched =
                                    matches!(outcome, ScrollAppendOutcome::Stitched { .. });
                                if stitched {
                                    preview_dirty = true;
                                }
                                let flush_preview = preview_dirty && preview_ready;
                                if !stitched && !mismatch && !flush_preview {
                                    None
                                } else {
                                    let preview = flush_preview.then(|| st.preview(max_edge));
                                    Some(ScrollProgress {
                                        size: st.size(),
                                        frames: st.frame_count(),
                                        mismatch,
                                        preview,
                                    })
                                }
                            }
                            None => {
                                // Flush any trailing throttled stitch once scrolling pauses.
                                if preview_dirty && preview_ready {
                                    Some(ScrollProgress {
                                        size: st.size(),
                                        frames: st.frame_count(),
                                        mismatch: false,
                                        preview: Some(st.preview(max_edge)),
                                    })
                                } else {
                                    None
                                }
                            }
                        }
                    };
                    if let Some(update) = update {
                        let sent_preview = update.preview.is_some();
                        if status_tx.try_send(update).is_ok() && sent_preview {
                            last_preview_at = Some(Instant::now());
                            preview_dirty = false;
                        }
                    }
                }

                if let Some(s) = stream {
                    s.stop();
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok(progress) = status_rx.recv().await {
                let keep_going = weak
                    .update(cx, |hud, cx| {
                        if !hud.active.load(Ordering::Relaxed) {
                            return false;
                        }
                        let mut changed = hud.stitched_size != progress.size
                            || hud.frame_count != progress.frames
                            || hud.last_mismatch != progress.mismatch;
                        hud.stitched_size = progress.size;
                        hud.frame_count = progress.frames;
                        hud.last_mismatch = progress.mismatch;
                        if let Some(preview) = progress.preview.as_ref() {
                            hud.install_preview(preview);
                            changed = true;
                        }
                        if changed {
                            cx.notify();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }

    fn install_preview(&mut self, preview: &RgbaImageData) {
        let Some(image) = preview_render_image(preview) else {
            return;
        };
        if let Some(old) = self.preview.replace(image) {
            self.retired_previews.push(old);
        }
        self.preview_size = preview.size;
    }

    fn take_preview_textures(&mut self) -> Vec<Arc<RenderImage>> {
        let mut images = std::mem::take(&mut self.retired_previews);
        if let Some(image) = self.preview.take() {
            images.push(image);
        }
        images
    }

    fn drop_preview_textures(&mut self, window: &mut Window) {
        for image in self.take_preview_textures() {
            let _ = window.drop_image(image);
        }
    }

    fn flush_retired_previews(&mut self, window: &mut Window) {
        for image in self.retired_previews.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    fn close_guide_and_hud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active.store(false, Ordering::SeqCst);
        self.drop_preview_textures(window);
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        window.remove_window();
    }

    fn copy_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.active.store(false, Ordering::SeqCst);
        self.exporting = true;
        self.error_message = None;
        cx.notify();

        let stitcher = Arc::clone(&self.stitcher);
        let clipboard = Arc::clone(&self.services.clipboard);
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let Some(image) = stitcher
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                        .map(ScrollStitcher::into_image)
                    else {
                        return Ok(());
                    };
                    if let Err(err) = clipboard.write_image_rgba(&image.rgba, image.size) {
                        // Restore the stitched image into `stitcher` so the user can retry or Save!
                        if let Ok(mut guard) = stitcher.lock() {
                            *guard = Some(ScrollStitcher::new(&image));
                        }
                        return Err(err.to_string());
                    }
                    Ok(())
                })
                .await;
            match res {
                Ok(()) => {
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |hud, cx| {
                            hud.exporting = false;
                            hud.close_guide_and_hud(win, cx);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to copy scroll capture to clipboard");
                    let _ = weak.update(cx, |hud, cx| {
                        hud.exporting = false;
                        hud.error_message =
                            Some(format!("{}: {err}", strings(hud.lang).scroll_export_failed));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn save_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.active.store(false, Ordering::SeqCst);
        self.exporting = true;
        self.error_message = None;
        cx.notify();

        let stitcher = Arc::clone(&self.stitcher);
        let path = default_save_path(&self.settings);
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let path_bg = path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    let Some(image) = stitcher
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                        .map(ScrollStitcher::into_image)
                    else {
                        return Ok(());
                    };
                    if let Err(err) = save_rgba_as_png(&image.rgba, image.size, &path_bg) {
                        // Restore the stitched image into `stitcher` so the capture is never lost!
                        if let Ok(mut guard) = stitcher.lock() {
                            *guard = Some(ScrollStitcher::new(&image));
                        }
                        return Err(err.to_string());
                    }
                    Ok(())
                })
                .await;
            match res {
                Ok(()) => {
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |hud, cx| {
                            hud.exporting = false;
                            hud.close_guide_and_hud(win, cx);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        path = %path.display(),
                        "failed to save scroll capture PNG"
                    );
                    let _ = weak.update(cx, |hud, cx| {
                        hud.exporting = false;
                        hud.error_message =
                            Some(format!("{}: {err}", strings(hud.lang).scroll_export_failed));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn pin_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let stitcher = Arc::clone(&self.stitcher);
        let display_id = self.display_id;
        let scale = self.scale_factor.max(1.0);
        let global_origin = self.global_origin;
        let services = self.services.clone();
        let pin_registry = self.pin_registry.clone();
        let settings = self.settings.clone();
        let lang = self.lang;
        self.close_guide_and_hud(window, cx);

        cx.spawn(async move |_, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let image = stitcher
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take())
                        .map(ScrollStitcher::into_image)?;
                    Some(image)
                })
                .await;
            let Some(image) = prepared else {
                return;
            };
            let logical_w = f64::from(image.size.width) / scale;
            let logical_h = f64::from(image.size.height) / scale;
            let fit_scale = if logical_h > 720.0 {
                720.0 / logical_h
            } else {
                1.0
            };
            let bounds = LogicalRect::new(
                global_origin.x,
                global_origin.y,
                (logical_w * fit_scale).max(48.0),
                (logical_h * fit_scale).max(48.0),
            );
            spawn_smart_pin(
                image.rgba,
                image.size,
                None,
                display_id,
                bounds,
                services,
                pin_registry,
                settings,
                lang,
                cx,
            );
        })
        .detach();
    }

    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_guide_and_hud(window, cx);
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = event.keystroke.modifiers.platform;
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_and_close(window, cx),
            "enter" => self.copy_and_close(window, cx),
            "s" if cmd => self.save_and_close(window, cx),
            "p" if !cmd => self.pin_and_close(window, cx),
            _ => {}
        }
    }
}

impl Focusable for ScrollHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ScrollHudView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.flush_retired_previews(window);
        let t = strings(self.lang);
        let theme = self.surface_theme;
        let sz = self.stitched_size;
        let has_err = self.error_message.is_some();
        let status = if let Some(err) = &self.error_message {
            err.clone()
        } else if self.exporting {
            t.rec_saving.to_string()
        } else {
            let mut s = format!("{} × {} px · {}", sz.width, sz.height, self.frame_count);
            if self.last_mismatch {
                s.push_str(" · ");
                s.push_str(t.scroll_too_fast);
            }
            s
        };
        let status_tooltip = self.error_message.clone();
        let preview = self.preview.clone();
        let fitted = fitted_logical_size(
            self.preview_size,
            HUD_WIDTH - HUD_CHROME_PAD * 2.0,
            PREVIEW_WELL_H,
        );

        div()
            .id("captr-scroll-hud")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .w_full()
            .h_full()
            .flex()
            .flex_col()
            .p(px(HUD_CHROME_PAD as f32))
            .gap(px(CARD_GAP as f32))
            .rounded(px(HUD_OUTER_RADIUS))
            .overflow_hidden()
            .bg(rgba(theme.bg))
            .border_1()
            .border_color(rgba(theme.hairline))
            .child({
                let mut well = div()
                    .w_full()
                    .h(px(PREVIEW_WELL_H as f32))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                    .overflow_hidden()
                    .bg(rgba(theme.bg_subtle));
                if let (Some(image), Some((img_w, img_h))) = (preview, fitted) {
                    well = well.child(img(image).w(px(img_w)).h(px(img_h)));
                }
                well
            })
            .child(
                div()
                    .h(px(CONTROLS_H as f32))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .w(px(7.0))
                                    .h(px(7.0))
                                    .rounded_full()
                                    .bg(rgba(0xEF4444FF)),
                            )
                            .child({
                                let mut label = div()
                                    .id("scroll-status-label")
                                    .font_family("Menlo")
                                    .text_xs()
                                    .text_color(if has_err {
                                        rgba(0xF87171FF)
                                    } else {
                                        rgba(theme.ink_primary)
                                    })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .child(status);
                                if let Some(err_tip) = status_tooltip {
                                    label = label.tooltip(move |window, cx| {
                                        Tooltip::new(err_tip.clone()).build(window, cx)
                                    });
                                }
                                label
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(hud_icon_btn(
                                "scroll-pin",
                                "icons/pin.svg",
                                t.tip_pin,
                                theme,
                                cx.listener(|this, _, window, cx| this.pin_and_close(window, cx)),
                            ))
                            .child(hud_icon_btn(
                                "scroll-save",
                                "icons/download.svg",
                                t.tip_save,
                                theme,
                                cx.listener(|this, _, window, cx| this.save_and_close(window, cx)),
                            ))
                            .child(hud_icon_btn(
                                "scroll-cancel",
                                "icons/x.svg",
                                t.sc_exit,
                                theme,
                                cx.listener(|this, _, window, cx| {
                                    this.cancel_and_close(window, cx);
                                }),
                            ))
                            .child(
                                div()
                                    .id("scroll-copy")
                                    .h(px(metrics::CAPSULE_BTN_SIZE))
                                    .px(px(10.0))
                                    .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                                    .bg(rgba(theme.cta_bg))
                                    .hover(move |s| s.bg(rgba(theme.cta_hover_bg)))
                                    .active(move |s| s.bg(rgba(theme.cta_press_bg)))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_xs()
                                    .text_color(rgba(theme.cta_ink))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.copy_and_close(window, cx);
                                    }))
                                    .child(t.tb_copy),
                            ),
                    ),
            )
    }
}

fn hud_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    tip: &'static str,
    theme: SurfaceTheme,
    on_click: impl Fn(&gpui_kit::ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_click(on_click)
        .child(
            svg()
                .path(icon_path)
                .size(px(14.0))
                .text_color(rgba(theme.ink_primary)),
        )
}

/// Computes a HUD position outside `sel_rect` on `display_bounds`.
///
/// `sel_rect` is in display-local coordinates. Preference order is below the
/// selection, above it, then to the right, then to the left. The card is
/// clamped inside the display if none of those spots are free.
#[must_use]
pub fn compute_scroll_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let sel = LogicalRect::new(
        display_bounds.x + sel_rect.x,
        display_bounds.y + sel_rect.y,
        sel_rect.width,
        sel_rect.height,
    );
    let min_x = display_bounds.x + HUD_MARGIN;
    let min_y = display_bounds.y + HUD_MARGIN;
    let max_x = (display_bounds.max_x() - HUD_WIDTH - HUD_MARGIN).max(min_x);
    let max_y = (display_bounds.max_y() - HUD_HEIGHT - HUD_MARGIN).max(min_y);
    let x_center = (sel.x + (sel.width - HUD_WIDTH) * 0.5).clamp(min_x, max_x);
    let y_center = (sel.y + (sel.height - HUD_HEIGHT) * 0.5).clamp(min_y, max_y);
    let candidates = [
        LogicalPoint::new(x_center, sel.max_y() + HUD_GAP),
        LogicalPoint::new(x_center, sel.y - HUD_HEIGHT - HUD_GAP),
        LogicalPoint::new(sel.max_x() + HUD_GAP, y_center),
        LogicalPoint::new(sel.x - HUD_WIDTH - HUD_GAP, y_center),
    ];
    let origin = candidates
        .into_iter()
        .find(|origin| hud_fits(*origin, min_x, min_y, max_x, max_y, sel))
        .unwrap_or_else(|| {
            LogicalPoint::new(x_center, (sel.max_y() + HUD_GAP).clamp(min_y, max_y))
        });
    LogicalRect::new(origin.x, origin.y, HUD_WIDTH, HUD_HEIGHT)
}

fn hud_fits(
    origin: LogicalPoint,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    sel: LogicalRect,
) -> bool {
    if origin.x < min_x || origin.y < min_y || origin.x > max_x || origin.y > max_y {
        return false;
    }
    let hud = LogicalRect::new(origin.x, origin.y, HUD_WIDTH, HUD_HEIGHT);
    !rects_overlap(hud, sel)
}

fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
    a.x < b.max_x() && b.x < a.max_x() && a.y < b.max_y() && b.y < a.max_y()
}

/// Longest physical edge for a retina-sharp preview that still fits the well
/// and GPUI's texture atlas.
fn preview_max_edge(scale_factor: f64) -> u32 {
    let logical = (HUD_WIDTH - HUD_CHROME_PAD * 2.0).max(PREVIEW_WELL_H);
    let edge = (logical * scale_factor.max(1.0)).round() as u32;
    edge.clamp(64, MAX_GPU_ATLAS_DIM)
}

fn preview_render_image(preview: &RgbaImageData) -> Option<Arc<RenderImage>> {
    if preview.size.width == 0 || preview.size.height == 0 || preview.rgba.is_empty() {
        return None;
    }
    Some(build_render_image(&preview.rgba, preview.size))
}

/// Aspect-fit `phys` inside a logical well. Returns logical points.
fn fitted_logical_size(phys: PhysicalSize, well_w: f64, well_h: f64) -> Option<(f32, f32)> {
    if phys.width == 0 || phys.height == 0 || well_w <= 0.0 || well_h <= 0.0 {
        return None;
    }
    let scale = (well_w / f64::from(phys.width)).min(well_h / f64::from(phys.height));
    let w = (f64::from(phys.width) * scale).clamp(1.0, well_w);
    let h = (f64::from(phys.height) * scale).clamp(1.0, well_h);
    Some((w as f32, h as f32))
}

/// Spawns the floating borderless Scroll Capture HUD window.
#[allow(clippy::too_many_arguments)]
pub fn spawn_scroll_hud(
    first_frame: RgbaImageData,
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    hud_bounds: LogicalRect,
    services: PlatformServices,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let scale = scale_factor.max(1.0);
    cancel_active_scroll_capture(cx);
    let guide_bounds = LogicalRect::new(
        global_origin.x - 2.0,
        global_origin.y - 2.0,
        f64::from(phys_rect.width) / scale + 4.0,
        f64::from(phys_rect.height) / scale + 4.0,
    );
    let guide_options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(guide_bounds.x as f32), px(guide_bounds.y as f32)),
            size(
                px(guide_bounds.width as f32),
                px(guide_bounds.height as f32),
            ),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };
    let mut guide_raw: Option<RawWindowHandle> = None;
    let guide_window: Option<AnyWindowHandle> = cx
        .open_window(guide_options, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                guide_raw = Some(handle.as_raw());
            }
            cx.new(|_| ScrollGuideView)
        })
        .ok()
        .map(Into::into);
    // Configure native NSWindow OUTSIDE `cx.open_window` so synchronous AppKit
    // resize/display callbacks never collide with GPUI's `App` RefCell borrow.
    if let Some(raw) = guide_raw {
        let _ = services.overlay.configure_window(
            raw,
            OverlayWindowMode::ScrollGuide {
                bounds: guide_bounds,
            },
        );
    }

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(hud_bounds.x as f32), px(hud_bounds.y as f32)),
            size(px(hud_bounds.width as f32), px(hud_bounds.height as f32)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: true,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        ..Default::default()
    };

    let overlay_ext = Arc::clone(&services.overlay);
    let mut hud_raw: Option<RawWindowHandle> = None;
    if let Ok(hud_handle) = cx.open_window(options, |window, cx| {
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            hud_raw = Some(handle.as_raw());
        }
        cx.new(|cx| {
            ScrollHudView::new(
                first_frame,
                display_id,
                phys_rect,
                scale_factor,
                global_origin,
                services,
                pin_registry,
                settings,
                lang,
                guide_window,
                window,
                cx,
            )
        })
    }) {
        register_active_scroll_hud(hud_handle.into());
    }
    if let Some(raw) = hud_raw {
        let _ = overlay_ext.configure_window(
            raw,
            OverlayWindowMode::SmartPin {
                bounds: Some(hud_bounds),
                opacity: 1.0,
                make_key: true,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display() -> LogicalRect {
        LogicalRect::new(0.0, 0.0, 1440.0, 900.0)
    }

    #[test]
    fn hud_prefers_below_the_selection_when_it_fits() {
        let display = LogicalRect::new(100.0, 40.0, 1440.0, 900.0);
        let sel = LogicalRect::new(100.0, 80.0, 500.0, 200.0);
        let hud = compute_scroll_hud_bounds(display, sel);
        let sel_global =
            LogicalRect::new(display.x + sel.x, display.y + sel.y, sel.width, sel.height);
        assert_eq!(hud.width, HUD_WIDTH);
        assert_eq!(hud.height, HUD_HEIGHT);
        assert!(hud.y >= sel_global.max_y());
        assert!(hud.x >= display.x);
        assert!(hud.max_y() <= display.max_y());
        assert!(!rects_overlap(hud, sel_global));
    }

    #[test]
    fn hud_moves_above_when_the_bottom_edge_is_blocked() {
        let sel = LogicalRect::new(100.0, 700.0, 400.0, 180.0);
        let hud = compute_scroll_hud_bounds(display(), sel);
        let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
        assert!(hud.max_y() <= sel_global.y);
        assert!(!rects_overlap(hud, sel_global));
    }

    #[test]
    fn hud_moves_beside_a_full_height_selection() {
        let sel = LogicalRect::new(400.0, 10.0, 400.0, 860.0);
        let hud = compute_scroll_hud_bounds(display(), sel);
        let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
        assert!(hud.x >= sel_global.max_x());
        assert!(!rects_overlap(hud, sel_global));
        assert!(hud.x >= HUD_MARGIN);
        assert!(hud.max_x() <= display().max_x() - HUD_MARGIN + 0.5);
    }

    #[test]
    fn fitted_preview_keeps_aspect_inside_the_well() {
        let well_w = HUD_WIDTH - HUD_CHROME_PAD * 2.0;
        let (w, h) =
            fitted_logical_size(PhysicalSize::new(100, 800), well_w, PREVIEW_WELL_H).expect("size");
        assert!(f64::from(h) <= PREVIEW_WELL_H + 0.1);
        assert!(f64::from(w) <= well_w + 0.1);
        let aspect = f64::from(w) / f64::from(h);
        assert!((aspect - 100.0 / 800.0).abs() < 0.02);
    }
}
