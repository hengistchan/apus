//! Reactive state controller for a single floating Smart Pin panel instance.

use std::sync::Arc;
use std::time::{Duration, Instant};

use apus_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use apus_core::ocr::{DetectedBarcode, NormalizedTextBlock, OcrLayerState};
use apus_core::pin::{PinState, home_display_for_pin, pin_left_home, retain_zoomed_pin_on_home};
use apus_core::settings::{ImageExportFormat, ResolvedLanguage};
use apus_platform::BarcodeDetection;
use nsh_core::desktop::{WindowAttributes, WindowFrame, WindowPointerEvents};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::WindowRef;
use nsh_core::prelude::{
    Owner, Signal, SignalEquals, blocking, px, set_timeout, signal, signal_with, size, spawn,
};

use super::{
    DOUBLE_CLICK_ARM_MS, LIFECYCLE_SETTLE_MS, MAX_PIN_GPU_DIM, MIPMAP_MIN_DIM_PX,
    TOAST_AUTO_DISMISS_MS, ZOOM_SYNC_GRACE,
};
use crate::bridge::{AppBridge, PinEntry};
use crate::i18n::{fmt_copied_text, fmt_pin_ocr_ready, fmt_pin_opacity, strings};

/// Returns the trimmed canonical `https://` payload when `barcode` is safe and
/// supported by `apus_platform::open_url_in_browser`, or `None` otherwise.
pub(super) fn openable_barcode_url(barcode: &DetectedBarcode) -> Option<String> {
    let trimmed = barcode.payload.trim();
    apus_core::ocr::is_safe_https_url(trimmed).then(|| trimmed.to_string())
}

fn save_dialog_filter(format: ImageExportFormat) -> (&'static str, &'static [&'static str]) {
    match format {
        ImageExportFormat::Png => ("PNG Image", &["png"]),
        ImageExportFormat::Jpeg => ("JPEG Image", &["jpg", "jpeg"]),
        ImageExportFormat::Webp => ("WebP Image", &["webp"]),
    }
}

fn resolve_save_format_for_path(
    path: &std::path::Path,
    default_format: ImageExportFormat,
) -> ImageExportFormat {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => ImageExportFormat::Jpeg,
        Some("webp") => ImageExportFormat::Webp,
        Some("png") => ImageExportFormat::Png,
        _ => default_format,
    }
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
    pub(crate) barcodes: Signal<Vec<DetectedBarcode>>,
    /// Whether this pin passes pointer events through its image to windows
    /// below using NSH's live `WindowPointerEvents::BoxNone` attribute.
    ///
    /// Only the compact unlock pill stays `PointerEvents::Auto` so users can
    /// never trap themselves behind a click-through pin.
    pub(crate) click_through: Signal<bool>,
    pub(crate) toast: Signal<Option<String>>,
    pub(crate) toast_seq: Signal<u64>,
    pub(crate) half_image_src: Signal<Option<ImageSrc>>,
    pub(crate) half_mipmap_requested: Signal<bool>,
    pub(crate) zoom_in_flight_until: Signal<Option<Instant>>,
    pub(crate) last_zoom_bounds: Signal<Option<LogicalRect>>,
    pub(crate) zoom_log_seq: Signal<u64>,
    pub(crate) last_origin: Signal<Option<LogicalPoint>>,
    pub(crate) home_display: Signal<Option<LogicalRect>>,
    pub(crate) drag_log_seq: Signal<u64>,
}

impl PinController {
    pub(crate) fn new(entry: &PinEntry, bridge: AppBridge, window_ref: WindowRef) -> Self {
        let initial_size = entry.state.current_size();
        let initial_rect = LogicalRect::new(
            entry.origin.x,
            entry.origin.y,
            initial_size.width,
            initial_size.height,
        );
        let initial_home = home_display_for_pin(initial_rect, &bridge.pin_display_bounds());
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
            barcodes: signal(Vec::new()),
            click_through: signal(false),
            toast: signal(None),
            toast_seq: signal(0),
            half_image_src: signal_with(None, SignalEquals::Never),
            half_mipmap_requested: signal(false),
            zoom_in_flight_until: signal(None),
            last_zoom_bounds: signal(None),
            zoom_log_seq: signal(0),
            last_origin: signal(Some(entry.origin)),
            home_display: signal(initial_home),
            drag_log_seq: signal(0),
        }
    }

    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        if !self.owner.is_live() {
            return;
        }
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    fn set_timeout_in_window(&self, delay: Duration, f: impl FnOnce() + 'static) {
        if !self.owner.is_live() {
            return;
        }
        let owner = self.owner;
        owner.run(|| {
            drop(set_timeout(delay, move || {
                if owner.is_live() {
                    f();
                }
            }));
        });
    }

    fn lang(&self) -> ResolvedLanguage {
        self.bridge.current_language()
    }

    /// Displays a transient status toast that auto-dismisses after [`TOAST_AUTO_DISMISS_MS`].
    pub(crate) fn show_toast(&self, message: impl Into<String>) {
        if !self.owner.is_live() {
            return;
        }
        let next_seq = self.toast_seq.get_untracked().wrapping_add(1);
        self.toast_seq.set(next_seq);
        self.toast.set(Some(message.into()));

        let toast_sig = self.toast;
        let seq_sig = self.toast_seq;
        self.set_timeout_in_window(Duration::from_millis(TOAST_AUTO_DISMISS_MS), move || {
            if seq_sig.get_untracked() == next_seq {
                toast_sig.set(None);
            }
        });
    }

    /// Displays a persistent toast until cleared or replaced (used while OCR is running).
    fn show_persistent_toast(&self, message: impl Into<String>) {
        let next_seq = self.toast_seq.get_untracked().wrapping_add(1);
        self.toast_seq.set(next_seq);
        self.toast.set(Some(message.into()));
    }

    /// Clears any active status toast immediately.
    pub(super) fn clear_toast(&self) {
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
        })
        .or_else(|| {
            self.last_origin.get_untracked().map(|origin| {
                let size = self.live_size.get_untracked();
                LogicalRect::new(origin.x, origin.y, size.width, size.height)
            })
        });

        if let Some(prev) = base_bounds {
            let target = match anchor {
                Some(pt) => next.anchored_bounds_from(prev, pt),
                None => next.centered_bounds_from(prev),
            };
            let displays = self.bridge.pin_display_bounds();
            let home = self
                .home_display
                .get_untracked()
                .filter(|saved| {
                    displays.iter().any(|d| {
                        (d.x - saved.x).abs() <= 1.0
                            && (d.y - saved.y).abs() <= 1.0
                            && (d.width - saved.width).abs() <= 1.0
                            && (d.height - saved.height).abs() <= 1.0
                    })
                })
                .or_else(|| home_display_for_pin(prev, &displays));
            if home.is_some() {
                self.home_display.set(home);
            }
            let target = match home {
                Some(home_rect) => retain_zoomed_pin_on_home(home_rect, target, &displays),
                None => target,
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
        if !self.owner.is_live() {
            return;
        }
        let next_seq = self.zoom_log_seq.get_untracked().wrapping_add(1);
        self.zoom_log_seq.set(next_seq);
        let seq_sig = self.zoom_log_seq;
        let pin_id = self.pin_id;
        self.set_timeout_in_window(Duration::from_millis(LIFECYCLE_SETTLE_MS), move || {
            if seq_sig.get_untracked() == next_seq {
                tracing::info!(
                    target: "apus::pin",
                    pin_id,
                    scale_pct,
                    "pin_zoom_settled"
                );
            }
        });
    }

    pub(super) fn sync_bounds_change(&self, bounds: LogicalRect) {
        if !self.owner.is_live() {
            return;
        }
        let zoom_in_flight = self
            .zoom_in_flight_until
            .get_untracked()
            .is_some_and(|until| Instant::now() < until);
        let displays = self.bridge.pin_display_bounds();
        if zoom_in_flight
            && let Some(intended) = self.last_zoom_bounds.get_untracked()
            && let Some(home) = self
                .home_display
                .get_untracked()
                .or_else(|| home_display_for_pin(intended, &displays))
            && pin_left_home(home, bounds, &displays)
        {
            self.window_ref.set_bounds(WindowFrame {
                x: Some(px(intended.x as f32)),
                y: Some(px(intended.y as f32)),
                width: Some(px(intended.width as f32)),
                height: Some(px(intended.height as f32)),
                animated: Some(false),
            });
            return;
        }
        self.sync_from_layout(bounds.width, bounds.height);
        let new_origin = LogicalPoint::new(bounds.x, bounds.y);
        let moved = self.last_origin.get_untracked().is_some_and(|prev| {
            (prev.x - new_origin.x).abs() > 0.5 || (prev.y - new_origin.y).abs() > 0.5
        });
        if moved {
            self.last_origin.set(Some(new_origin));
            if !zoom_in_flight && let Some(next_home) = home_display_for_pin(bounds, &displays) {
                self.home_display.set(Some(next_home));
            }
            let next_seq = self.drag_log_seq.get_untracked().wrapping_add(1);
            self.drag_log_seq.set(next_seq);
            let seq_sig = self.drag_log_seq;
            let pin_id = self.pin_id;
            self.set_timeout_in_window(Duration::from_millis(LIFECYCLE_SETTLE_MS), move || {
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
        if !self.owner.is_live() {
            return;
        }
        let next_seq = self.double_click_seq.get_untracked().wrapping_add(1);
        self.double_click_seq.set(next_seq);
        self.double_click_armed.set(true);

        let armed_sig = self.double_click_armed;
        let seq_sig = self.double_click_seq;
        self.set_timeout_in_window(Duration::from_millis(DOUBLE_CLICK_ARM_MS), move || {
            if seq_sig.get_untracked() == next_seq {
                armed_sig.set(false);
            }
        });
    }

    pub(super) fn disarm_double_click_window(&self) {
        self.double_click_seq
            .set(self.double_click_seq.get_untracked().wrapping_add(1));
        self.double_click_armed.set(false);
    }

    /// Synchronizes [`PinState`] scale and OCR projection after an external
    /// edge/corner drag resize.
    pub(super) fn sync_from_layout(&self, width: f64, height: f64) {
        if !self.owner.is_live() || width <= 1.0 || height <= 1.0 {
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
            let result = blocking(move || {
                let text = ocr_engine.recognize_rgba(&rgba, phys_size);
                let barcodes = ocr_engine.detect_barcodes_rgba(&rgba, phys_size);
                (text, barcodes)
            })
            .await;

            if !ctrl.owner.is_live()
                || ctrl.ocr_seq.get_untracked() != next_seq
                || !ctrl.pin_state.get_untracked().is_ocr_active()
            {
                return;
            }
            ctrl.ocr_loading.set(false);
            let lang = ctrl.lang();
            let t = strings(lang);

            match result {
                Ok((text_res, barcode_res)) => {
                    let detected_barcodes = match barcode_res {
                        Ok(raw) => map_barcode_detections(raw),
                        Err(err) => {
                            tracing::warn!(error = %err, "Smart Pin Vision barcode detection failed");
                            Vec::new()
                        }
                    };
                    let has_barcodes = !detected_barcodes.is_empty();
                    if has_barcodes {
                        tracing::info!(
                            count = detected_barcodes.len(),
                            elapsed_ms = started.elapsed().as_millis(),
                            "Smart Pin Vision barcodes detected"
                        );
                        ctrl.barcodes.set(detected_barcodes);
                    }

                    match text_res {
                        Ok(blocks) if blocks.is_empty() => {
                            let mut s = ctrl.pin_state.get_untracked();
                            s.set_ocr_active(false);
                            ctrl.pin_state.set(s);
                            if has_barcodes {
                                ctrl.clear_toast();
                            } else {
                                ctrl.show_toast(t.pin_no_text);
                            }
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
                        Err(err) => {
                            tracing::error!(error = %err, "Smart Pin Vision OCR failed");
                            let mut s = ctrl.pin_state.get_untracked();
                            s.set_ocr_active(false);
                            ctrl.pin_state.set(s);
                            if has_barcodes {
                                ctrl.clear_toast();
                            } else {
                                ctrl.show_toast(t.toast_ocr_failed);
                            }
                        }
                    }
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

    /// Copies a detected barcode/QR payload to the clipboard and shows a toast.
    pub(crate) fn copy_barcode(&self, payload: String) {
        self.bridge.copy_text(payload);
        self.show_toast(strings(self.lang()).pin_qr_copied);
    }

    /// Opens a detected barcode URL in the default browser off-thread.
    ///
    /// Trims whitespace and verifies canonical `https://` URL syntax matching
    /// `apus_platform::open_url_in_browser`.
    pub(crate) fn open_barcode_url(&self, url: String) {
        let probe = DetectedBarcode {
            payload: url,
            kind: String::new(),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 0.0, 0.0),
        };
        let Some(trimmed_url) = openable_barcode_url(&probe) else {
            self.show_toast(strings(self.lang()).pin_qr_open_failed);
            return;
        };
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let res = blocking(move || apus_platform::open_url_in_browser(&trimmed_url)).await;
            if !ctrl.owner.is_live() {
                return;
            }
            if !matches!(res, Ok(Ok(()))) {
                ctrl.show_toast(strings(ctrl.lang()).pin_qr_open_failed);
            }
        });
    }

    /// Hides any active barcode/QR action pill on this pin.
    pub(crate) fn dismiss_barcodes(&self) {
        self.barcodes.set(Vec::new());
    }

    /// Toggles safe click-through mode using NSH's live
    /// [`WindowPointerEvents::BoxNone`] attribute.
    pub(crate) fn toggle_click_through(&self) {
        let next = !self.click_through.get_untracked();
        self.set_click_through(next);
    }

    /// Enables or disables click-through mode on this floating Smart Pin panel.
    ///
    /// Uses `WindowPointerEvents::BoxNone` rather than `WindowPointerEvents::None`
    /// so pointer events pass through the pinned image to windows below while the
    /// compact unlock pill (`PointerEvents::Auto`) stays clickable and prevents
    /// trapping the user when keyboard focus moves to another app.
    pub(crate) fn set_click_through(&self, enabled: bool) {
        if !self.owner.is_live() {
            return;
        }
        self.click_through.set(enabled);
        let mut attrs = WindowAttributes::default();
        if enabled {
            self.set_menu_pinned(false);
            let mut s = self.pin_state.get_untracked();
            if s.is_ocr_active() {
                s.set_ocr_active(false);
                self.pin_state.set(s);
            }
            attrs.pointer_events = Some(WindowPointerEvents::BoxNone);
            attrs.movable = Some(false);
            self.window_ref.set(attrs);
            self.show_toast(strings(self.lang()).pin_click_through_on);
        } else {
            attrs.pointer_events = Some(WindowPointerEvents::Auto);
            attrs.movable = Some(true);
            self.window_ref.set(attrs);
            self.show_toast(strings(self.lang()).pin_click_through_off);
        }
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
    /// off-thread (`Cmd+S` / Save button), honoring `save_format`,
    /// `jpeg_quality`, `filename_template`, `RecentCaptureList`, and
    /// save notifications.
    pub(crate) fn save_png_action(&self) {
        let scale = self.native_scale_factor();
        let format = self.bridge.shared_settings.snapshot().save_format;
        let path = self.bridge.save_rgba_auto_image(
            "Apus-Pin",
            self.pixel_size,
            scale,
            Arc::clone(&self.rgba),
        );
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                self.bridge
                    .format_capture_filename("Apus-Pin", format.extension())
            });
        self.show_toast(display_name);
    }

    /// Prompts for a save destination via NSH's native Save Dialog (`Shift+Cmd+S`),
    /// honoring `save_format`, `jpeg_quality`, and `filename_template` defaults,
    /// and writes the pinned RGBA buffer off-thread.
    pub(crate) fn save_png_as_action(&self) {
        let settings = self.bridge.shared_settings.snapshot();
        let default_format = settings.save_format;
        let color_profile = settings.color_profile;
        let jpeg_quality = settings.jpeg_quality;
        let (filter_name, extensions) = save_dialog_filter(default_format);
        let default_name = self
            .bridge
            .format_capture_filename("Apus-Pin", default_format.extension());
        let rgba = Arc::clone(&self.rgba);
        let phys_size = self.pixel_size;
        let scale = self.native_scale_factor();
        let ctrl = self.clone();

        self.spawn_in_window(async move {
            let target = match ctrl
                .bridge
                .prompt_save_file(&default_name, filter_name, extensions)
                .await
            {
                Ok(Some(path)) => crate::bridge::SaveTarget::Chosen(path),
                Ok(None) => return,
                Err(_) => crate::bridge::SaveTarget::Unique {
                    dir: ctrl.bridge.shared_settings.save_directory(),
                    filename: default_name.clone(),
                },
            };

            let (export_format, display_name) = match &target {
                crate::bridge::SaveTarget::Chosen(path) => (
                    resolve_save_format_for_path(path, default_format),
                    path.file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(default_name),
                ),
                crate::bridge::SaveTarget::Unique { filename, .. }
                | crate::bridge::SaveTarget::Reserved { filename, .. } => (
                    resolve_save_format_for_path(std::path::Path::new(filename), default_format),
                    filename.clone(),
                ),
            };

            let write_res = blocking(move || {
                crate::bridge::save_rgba_to_target(
                    &rgba,
                    phys_size,
                    scale,
                    export_format,
                    jpeg_quality,
                    color_profile,
                    target,
                )
            })
            .await;

            if !ctrl.owner.is_live() {
                return;
            }
            match write_res {
                Ok(Ok((saved_path, fell_back_to_png))) => {
                    let saved_name = saved_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or(display_name);
                    if fell_back_to_png {
                        ctrl.show_toast(format!(
                            "{} ({saved_name})",
                            strings(ctrl.lang()).notify_webp_saved_as_png
                        ));
                    } else {
                        ctrl.show_toast(saved_name);
                    }
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, format = export_format.id(), "failed to save Smart Pin image");
                    ctrl.show_toast(strings(ctrl.lang()).scroll_export_failed);
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "Smart Pin image save task failed");
                    ctrl.show_toast(strings(ctrl.lang()).scroll_export_failed);
                }
            }
        });
    }

    /// Selects every recognized OCR box when the OCR overlay is active.
    pub(super) fn select_all_ocr(&self) {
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

    /// Handles Escape key with layered dismissal: click-through -> pinned menu -> OCR -> close pin.
    pub(super) fn handle_escape(&self) {
        if self.click_through.get_untracked() {
            self.set_click_through(false);
        } else if self.menu_pinned.get_untracked() {
            self.set_menu_pinned(false);
        } else if self.pin_state.get_untracked().is_ocr_active() {
            self.toggle_ocr();
        } else {
            self.close_with_reason("esc_key");
        }
    }
}

/// Maps platform [`BarcodeDetection`] DTOs to pure-domain [`DetectedBarcode`] values,
/// discarding blank payloads.
pub(super) fn map_barcode_detections(detections: Vec<BarcodeDetection>) -> Vec<DetectedBarcode> {
    detections
        .into_iter()
        .filter(|b| !b.payload.trim().is_empty())
        .map(|b| DetectedBarcode {
            payload: b.payload,
            kind: b.kind,
            normalized_bounds: b.normalized_bounds,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_barcode_detections_filters_blank_and_preserves_url_check() {
        let raw = vec![
            BarcodeDetection {
                payload: "   ".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 0.1, 0.1),
            },
            BarcodeDetection {
                payload: "https://example.com/apus".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.2, 0.3, 0.4, 0.4),
            },
            BarcodeDetection {
                payload: "javascript:alert(1)".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
            },
        ];

        let mapped = map_barcode_detections(raw);
        assert_eq!(mapped.len(), 2);
        assert!(mapped[0].is_url());
        assert_eq!(mapped[0].kind, "QR");
        assert!(!mapped[1].is_url());
    }

    #[test]
    fn openable_barcode_url_trims_and_matches_https_only_policy() {
        let make = |payload: &str| DetectedBarcode {
            payload: payload.to_string(),
            kind: "QR".to_string(),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 0.2, 0.2),
        };
        assert_eq!(
            openable_barcode_url(&make("  https://example.com/path  ")).as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(openable_barcode_url(&make("http://example.com")), None);
        assert_eq!(openable_barcode_url(&make("HTTPS://example.com")), None);
        assert_eq!(openable_barcode_url(&make("javascript:alert(1)")), None);
    }

    #[test]
    fn resolve_save_format_respects_extension_and_default() {
        assert_eq!(
            resolve_save_format_for_path(std::path::Path::new("pin.jpg"), ImageExportFormat::Png),
            ImageExportFormat::Jpeg
        );
        assert_eq!(
            resolve_save_format_for_path(std::path::Path::new("pin.WEBP"), ImageExportFormat::Png),
            ImageExportFormat::Webp
        );
        assert_eq!(
            resolve_save_format_for_path(std::path::Path::new("pin.png"), ImageExportFormat::Jpeg),
            ImageExportFormat::Png
        );
        assert_eq!(
            resolve_save_format_for_path(std::path::Path::new("pin"), ImageExportFormat::Webp),
            ImageExportFormat::Webp
        );
    }
}
