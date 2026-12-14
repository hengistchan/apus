//! Per-display GPUI capture overlay view and submodules.
//!
//! This module is 100% platform-agnostic: all OS interactions flow through the
//! injected [`PlatformServices`] bundle.
//!
//! Performance & memory invariants:
//! - Holds a **single** full-display BGRA8 `Arc<RenderImage>` buffer per
//!   monitor (zero duplicate 4K/5K RGBA copies); selection export converts
//!   BGRA8 → RGBA8 losslessly on a background thread for the cropped area only.
//! - Paints the 11×11 circular pixel loupe directly on the GPU via `paint_quad`
//!   (zero per-frame CPU rasterization, zero Metal Texture Atlas growth).
//! - Explicitly drops replaced/dismissed `RenderImage`s via `window.drop_image`
//!   and supports zero-cost window pooling via `reset_for_capture` /
//!   `clear_session_resources`.

pub mod canvas;
mod recording_setup;
pub mod registry;
mod text_edit;
mod toast;
mod toolbar;
mod toolbar_view;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::annotation::{
    AnnotationHandle, AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool,
    MosaicDrawMode, MosaicStyle, ShapeFillMode, composite_annotations,
    compute_loupe_layout_with_insets, contrasting_ink, simplify_polyline,
};
use captr_core::capture::{CapturePhase, CaptureSessionState, HANDLE_HIT_RADIUS};
use captr_core::coords::{
    DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect, PhysicalSize,
    SafeAreaInsets,
};
use captr_core::image::{
    PixelFormat, RgbaColor, crop_to_bgra, crop_to_rgba, extract_loupe_grid_with_format,
    sample_pixel_with_format,
};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use captr_core::recording::RecordingOptions;
use captr_core::selection::{ResizeHandle, SelectionHit};
use captr_core::settings::{ResolvedLanguage, ToolbarConfig};
use captr_core::window::WindowSnapshot;
use captr_platform::{PlatformServices, save_rgba_as_png};
use gpui_kit::{
    App, AppContext, Context, CursorStyle, ElementInputHandler, Entity, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Render, RenderImage, Styled, Window, canvas as gpui_canvas, div,
    img, px, rgba,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use self::canvas::{
    build_loupe_render_image, build_render_image_owned_bgra, pack_rgba, paint_annotations,
    paint_dimmed_mask_and_guides, paint_ocr_layer, paint_selected_annotation_overlay,
    paint_spotlight_cutouts,
};
use self::registry::OverlayWindowRegistry;
use self::text_edit::ActiveTextEdit;
use self::toast::OverlayToastView;
use self::toolbar_view::{OverlayToolbarView, ToolbarSnapshot};
use crate::i18n::{fmt_copied_hex, fmt_copied_text, fmt_ocr_ready, resolve_language, strings};
use crate::pin::registry::PinWindowRegistry;
use crate::pin::spawn_smart_pin;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, floating_capsule_shadow_for};

const UI_ELEMENT_PROBE_INTERVAL: Duration = Duration::from_millis(32);
const BLUR_PREVIEW_THROTTLE: Duration = Duration::from_millis(16);
/// Preview jobs slower than this are logged at `warn` (one 60 Hz frame).
const BLUR_PREVIEW_SLOW: Duration = Duration::from_millis(16);

/// Main-thread pointer handlers slower than this are logged at `warn`.
const SLOW_MOUSE_MOVE: Duration = Duration::from_millis(4);

/// Drop guard that logs a `warn` (target `captr::blur`) when a scope runs long.
struct SlowScope {
    name: &'static str,
    limit: Duration,
    started: Instant,
}

impl SlowScope {
    fn new(name: &'static str, limit: Duration) -> Self {
        Self {
            name,
            limit,
            started: Instant::now(),
        }
    }
}

impl Drop for SlowScope {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed();
        if elapsed >= self.limit {
            tracing::warn!(
                target: "captr::blur",
                scope = self.name,
                elapsed_ms = elapsed.as_secs_f64() * 1000.0,
                "slow main-thread handler"
            );
        }
    }
}

/// Counters and timers for diagnosing live Mosaic / Blur preview stalls.
///
/// Enable with `RUST_LOG=captr::blur=debug` (per-job lines + 1s summaries);
/// slow jobs (>16 ms) always log at `warn` under the same target.
struct BlurPreviewStats {
    window_start: Instant,
    last_request_at: Option<Instant>,
    requested: u32,
    throttled: u32,
    spawned: u32,
    applied: u32,
    stale: u32,
    /// Background preview jobs currently running or queued.
    in_flight: Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for BlurPreviewStats {
    fn default() -> Self {
        Self {
            window_start: Instant::now(),
            last_request_at: None,
            requested: 0,
            throttled: 0,
            spawned: 0,
            applied: 0,
            stale: 0,
            in_flight: Arc::default(),
        }
    }
}
const ANNOTATION_HIT_TOLERANCE: f64 = 7.0;

/// Active drag state when moving a selected annotation or one of its endpoints.
#[derive(Debug, Clone, Copy)]
struct AnnotationDrag {
    index: usize,
    handle: AnnotationHandle,
    last_pos: LogicalPoint,
    snapshot_taken: bool,
}

/// Active capture overlay mode: static screenshot or screen recording selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayMode {
    /// Standard screenshot mode with annotations, OCR, Smart Pin, and Scroll Capture.
    #[default]
    Screenshot,
    /// Screen recording selection mode with Smart Snap and the Recording Setup Capsule.
    Record,
}

/// Dirty-rect edge threshold (physical pixels) above which interactive
/// drag-time blur/mosaic previews downsample 2x to cut memory bandwidth and
/// filter work by 75% (mouse-up `force` and export always render full-res).
const BLUR_PREVIEW_HALF_RES_THRESHOLD: u32 = 1_200;

/// Crops `rect` from a tightly packed BGRA8 frame directly into a 2x
/// box-averaged half-resolution BGRA8 buffer (zero full-res intermediate copy).
fn crop_to_bgra_half_res(
    src_bgra: &[u8],
    frame_size: PhysicalSize,
    rect: captr_core::coords::PhysicalRect,
) -> Option<captr_core::image::RgbaImageData> {
    let fw = frame_size.width as usize;
    let fh = frame_size.height as usize;
    if fw == 0 || fh == 0 || src_bgra.len() < fw.saturating_mul(fh).saturating_mul(4) {
        return None;
    }
    let rx = (rect.x as usize).min(fw);
    let ry = (rect.y as usize).min(fh);
    let rw = (rect.width as usize).min(fw.saturating_sub(rx));
    let rh = (rect.height as usize).min(fh.saturating_sub(ry));
    let dst_w = (rw / 2).max(1);
    let dst_h = (rh / 2).max(1);
    let src_row_bytes = fw * 4;
    let mut out = vec![0_u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let sy0 = (ry + dy * 2).min(fh - 1);
        let sy1 = (sy0 + 1).min(fh - 1);
        let row0 = &src_bgra[sy0 * src_row_bytes..(sy0 + 1) * src_row_bytes];
        let row1 = &src_bgra[sy1 * src_row_bytes..(sy1 + 1) * src_row_bytes];
        let dst_row = &mut out[dy * dst_w * 4..(dy + 1) * dst_w * 4];

        for dx in 0..dst_w {
            let sx0 = (rx + dx * 2).min(fw - 1) * 4;
            let sx1 = (rx + dx * 2 + 1).min(fw - 1) * 4;
            let o = dx * 4;
            for c in 0..4 {
                let sum = u32::from(row0[sx0 + c])
                    + u32::from(row0[sx1 + c])
                    + u32::from(row1[sx0 + c])
                    + u32::from(row1[sx1 + c])
                    + 2;
                dst_row[o + c] = (sum >> 2) as u8;
            }
        }
    }

    Some(captr_core::image::RgbaImageData {
        size: PhysicalSize::new(dst_w as u32, dst_h as u32),
        rgba: out,
    })
}

/// Composites annotations using Core Image GPU acceleration (`CIGaussianBlur` /
/// `CIPixellate`) for contiguous blur/mosaic runs and `captr-core` CPU for
/// vector/spotlight shapes, preserving exact Z-order and falling back to CPU
/// automatically on non-GPU platforms.
fn composite_annotations_hybrid(
    image: &mut captr_core::image::RgbaImageData,
    format: PixelFormat,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    if annotations.is_empty() {
        return;
    }
    let is_pixel_filter = |s: &AnnotationShape| {
        matches!(
            s,
            AnnotationShape::Mosaic { .. }
                | AnnotationShape::MosaicBrush { .. }
                | AnnotationShape::BlurRect { .. }
                | AnnotationShape::BlurBrush { .. }
        )
    };
    if !annotations.iter().any(is_pixel_filter) {
        composite_annotations(image, selection_origin, scale_factor, annotations);
        return;
    }

    let mut idx = 0;
    while idx < annotations.len() {
        let start = idx;
        let run_is_filter = is_pixel_filter(&annotations[idx]);
        while idx < annotations.len() && is_pixel_filter(&annotations[idx]) == run_is_filter {
            idx += 1;
        }
        let slice = &annotations[start..idx];
        if run_is_filter {
            if !captr_platform::composite_blur_mosaic_gpu(
                image,
                format,
                selection_origin,
                scale_factor,
                slice,
            ) {
                composite_annotations(image, selection_origin, scale_factor, slice);
            }
        } else {
            composite_annotations(image, selection_origin, scale_factor, slice);
        }
    }
}

/// Interactive capture overlay view mounted inside a single display's borderless window.
pub struct CaptureOverlayView {
    mode: OverlayMode,
    recording_options: RecordingOptions,
    display: DisplayInfo,
    frame_size: PhysicalSize,
    /// Single full-display lossless BGRA8 pixel buffer shared between Metal
    /// rendering, pixel sampling, loupe extraction, and selection export.
    /// Set to `None` while the window is hidden in the reusable overlay pool.
    render_image: Option<Arc<RenderImage>>,
    /// Optional GPU-bounded backdrop (`<= 3840px` per edge) used only on 5K/6K
    /// displays so GPUI's Metal Texture Atlas never overflows while `render_image`
    /// keeps 100% lossless full-resolution BGRA8 pixels for export/loupe/OCR.
    display_backdrop: Option<Arc<RenderImage>>,
    window_snapshot: Arc<WindowSnapshot>,
    services: PlatformServices,
    own_pid: i32,
    session: CaptureSessionState,
    active_tool: AnnotationTool,
    style: AnnotationStyle,
    annotations: AnnotationStack,
    /// Immutable snapshot of committed + draft vector shapes (`Arrow` /
    /// `Rectangle`) rebuilt only when annotations change (zero per-frame clones).
    /// Cached non-mosaic committed vector shapes (`Arc` pointer-shared with
    /// `AnnotationStack`, zero deep clones when dragging a live draft stroke).
    cached_vector_shapes: Arc<[Arc<AnnotationShape>]>,
    draft_origin: Option<LogicalPoint>,
    draft_brush_points: Vec<LogicalPoint>,
    draft_shape: Option<AnnotationShape>,
    selected_annotation: Option<usize>,
    annotation_drag: Option<AnnotationDrag>,
    hovered_annotation_hit: Option<(usize, AnnotationHandle)>,
    active_text_edit: Option<ActiveTextEdit>,
    raw_handle: Option<RawWindowHandle>,
    text_input_mode_active: bool,
    blur_preview: Option<(LogicalRect, Arc<RenderImage>)>,
    blur_preview_seq: u64,
    last_blur_preview_at: Option<Instant>,
    blur_preview_running: bool,
    blur_preview_pending: bool,
    blur_preview_pending_force: bool,
    /// Diagnostics for live Mosaic / Blur preview (see `captr::blur` log target).
    blur_stats: BlurPreviewStats,
    /// Cached circular loupe texture keyed by `cursor_physical` so identical
    /// pixel positions reuse the texture, and replaced textures are explicitly
    /// evicted via `window.drop_image` (zero Metal Texture Atlas growth).
    cached_loupe: Option<(PhysicalPoint, Arc<RenderImage>)>,
    /// Replaced textures queued for explicit `window.drop_image` eviction on
    /// the next paint/clear pass so Metal Texture Atlas memory stays bounded.
    retired_images: Vec<Arc<RenderImage>>,
    ocr_active: bool,
    ocr_loading: bool,
    ocr_seq: u64,
    ocr_layer: Option<Arc<OcrLayerState>>,
    focus_handle: FocusHandle,
    registry: OverlayWindowRegistry,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    /// Per-session cached language & UI-element snap flag (avoids `RwLock`
    /// acquisition and `AppSettings` cloning on 120Hz mouse moves / renders).
    session_lang: ResolvedLanguage,
    surface_theme: SurfaceTheme,
    toolbar_config: Arc<ToolbarConfig>,
    safe_area_top: f64,
    ui_element_snap_enabled: bool,
    last_ui_probe: Option<Instant>,
    last_ui_probe_window_id: Option<u32>,
    last_ui_probe_pos: Option<LogicalPoint>,
    cached_ui_rect: Option<LogicalRect>,
    ui_probe_in_flight: bool,
    ui_probe_seq: u64,
    pointer_seen: bool,
    hovered_selection_hit: SelectionHit,
    last_draft_cursor: Option<LogicalPoint>,
    /// True when the most recent tool switch was initiated via single-key shortcut
    /// (`V`/`A`/`R`/...), suppressing subbar entrance animation (`emil-design-eng`).
    last_tool_switch_keyboard: bool,
    /// Isolated entity for the floating inline toolbar & delayed tooltips.
    toolbar_view: Entity<OverlayToolbarView>,
    /// Isolated entity for the floating status toast.
    toast_view: Entity<OverlayToastView>,
    /// True while a macOS Microphone authorization sheet is awaiting user input.
    mic_permission_pending: bool,
}

impl CaptureOverlayView {
    /// Constructs a new per-display overlay view from a pre-built lossless
    /// BGRA8 [`RenderImage`] (prepared off the main thread).
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        display: DisplayInfo,
        frame_size: PhysicalSize,
        render_image: Arc<RenderImage>,
        window_snapshot: Arc<WindowSnapshot>,
        services: PlatformServices,
        registry: OverlayWindowRegistry,
        pin_registry: PinWindowRegistry,
        settings: SharedSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = CaptureSessionState::new(display);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let raw_handle = HasWindowHandle::window_handle(window)
            .ok()
            .map(|h| h.as_raw());
        let cfg = settings.get();

        let surface_theme = SurfaceTheme::resolve(cfg.theme);
        let safe_area_top = raw_handle.map_or(0.0, |h| services.overlay.window_safe_area_top(h));
        let parent_weak = cx.entity().downgrade();
        let toolbar_view = cx.new(|_| OverlayToolbarView::new(parent_weak));
        let toast_view = cx.new(|_| OverlayToastView::new(surface_theme, safe_area_top as f32));

        Self {
            mode: OverlayMode::Screenshot,
            recording_options: RecordingOptions::default(),
            display,
            frame_size,
            render_image: Some(render_image),
            display_backdrop: None,
            window_snapshot,
            services,
            own_pid: std::process::id() as i32,
            session,
            active_tool: AnnotationTool::Select,
            style: cfg.annotation_style,
            annotations: AnnotationStack::new(),
            cached_vector_shapes: Arc::from([]),
            draft_origin: None,
            draft_brush_points: Vec::new(),
            draft_shape: None,
            selected_annotation: None,
            annotation_drag: None,
            hovered_annotation_hit: None,
            active_text_edit: None,
            raw_handle,
            text_input_mode_active: false,
            blur_preview: None,
            blur_preview_seq: 0,
            last_blur_preview_at: None,
            blur_preview_running: false,
            blur_preview_pending: false,
            blur_preview_pending_force: false,
            blur_stats: BlurPreviewStats::default(),
            cached_loupe: None,
            retired_images: Vec::new(),
            ocr_active: false,
            ocr_loading: false,
            ocr_seq: 0,
            ocr_layer: None,
            focus_handle,
            registry,
            pin_registry,
            settings,
            session_lang: resolve_language(cfg.language),
            surface_theme,
            toolbar_config: Arc::new(cfg.toolbar),
            safe_area_top,
            ui_element_snap_enabled: cfg.ui_element_snap,
            last_ui_probe: None,
            last_ui_probe_window_id: None,
            last_ui_probe_pos: None,
            cached_ui_rect: None,
            ui_probe_in_flight: false,
            ui_probe_seq: 0,
            pointer_seen: false,
            hovered_selection_hit: SelectionHit::Outside,
            last_draft_cursor: None,
            last_tool_switch_keyboard: false,
            toolbar_view,
            toast_view,
            mic_permission_pending: false,
        }
    }

    /// Assigns an off-thread pre-bounded GPU backdrop (`<= 3840px`) for 5K/6K displays.
    pub fn set_display_backdrop(&mut self, backdrop: Option<Arc<RenderImage>>) {
        self.display_backdrop = backdrop;
    }

    /// Switches the overlay between [`OverlayMode::Screenshot`] and [`OverlayMode::Record`].
    pub fn set_mode(&mut self, mode: OverlayMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            if mode == OverlayMode::Record {
                self.recording_options = RecordingOptions::default();
            }
            cx.notify();
        }
    }

    /// Re-initializes a pooled overlay view for a fresh capture session without
    /// recreating the native `NSWindow` or Metal swapchain.
    #[allow(clippy::too_many_arguments)]
    pub fn reset_for_capture(
        &mut self,
        display: DisplayInfo,
        frame_size: PhysicalSize,
        render_image: Arc<RenderImage>,
        display_backdrop: Option<Arc<RenderImage>>,
        window_snapshot: Arc<WindowSnapshot>,
        mode: OverlayMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_session_resources_inner(window, false, cx);

        let cfg = self.settings.get();
        self.mode = mode;
        self.recording_options = RecordingOptions::default();
        self.surface_theme = SurfaceTheme::resolve(cfg.theme);
        self.toolbar_config = Arc::new(cfg.toolbar.clone());
        self.display = display;
        self.frame_size = frame_size;
        self.display_backdrop = display_backdrop;
        self.render_image = Some(render_image);
        self.window_snapshot = window_snapshot;
        self.session = CaptureSessionState::new(display);
        self.style = cfg.annotation_style;
        self.session_lang = resolve_language(cfg.language);
        self.ui_element_snap_enabled = cfg.ui_element_snap;
        self.safe_area_top = self
            .raw_handle
            .map_or(0.0, |h| self.services.overlay.window_safe_area_top(h));
        self.toast_view.update(cx, |t, cx| {
            t.set_theme(self.surface_theme, self.safe_area_top as f32, cx);
        });
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    /// Releases all per-session GPU textures and memory buffers when the
    /// overlay is hidden into the reusable window pool (0% idle GPU/RAM).
    pub fn clear_session_resources(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_session_resources_inner(window, true, cx);
    }

    fn clear_session_resources_inner(
        &mut self,
        window: &mut Window,
        notify: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(old) = self.render_image.take() {
            let _ = window.drop_image(old);
        }
        if let Some(old_disp) = self.display_backdrop.take() {
            let _ = window.drop_image(old_disp);
        }
        if let Some((_, old_blur)) = self.blur_preview.take() {
            let _ = window.drop_image(old_blur);
        }
        if let Some((_, old_loupe)) = self.cached_loupe.take() {
            let _ = window.drop_image(old_loupe);
        }
        self.flush_retired_images(window);

        self.window_snapshot = Arc::default();
        self.active_tool = AnnotationTool::Select;
        self.annotations = AnnotationStack::new();
        self.cached_vector_shapes = Arc::from([]);
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        self.selected_annotation = None;
        self.annotation_drag = None;
        self.hovered_annotation_hit = None;
        self.active_text_edit = None;
        self.exit_text_input_mode(false);
        self.blur_preview_seq = self.blur_preview_seq.wrapping_add(1);
        self.last_blur_preview_at = None;
        self.blur_preview_running = false;
        self.blur_preview_pending = false;
        self.blur_preview_pending_force = false;
        self.ocr_active = false;
        self.ocr_loading = false;
        self.mic_permission_pending = false;
        self.ocr_seq = self.ocr_seq.wrapping_add(1);
        self.ocr_layer = None;
        self.last_ui_probe = None;
        self.last_ui_probe_window_id = None;
        self.last_ui_probe_pos = None;
        self.cached_ui_rect = None;
        self.ui_probe_in_flight = false;
        self.ui_probe_seq = self.ui_probe_seq.wrapping_add(1);
        self.pointer_seen = false;
        self.hovered_selection_hit = SelectionHit::Outside;
        self.last_draft_cursor = None;
        self.last_tool_switch_keyboard = false;
        self.toolbar_view.update(cx, |tb, cx| tb.sync(None, cx));
        self.toast_view.update(cx, |t, cx| t.clear(cx));
        if notify {
            cx.notify();
        }
    }

    fn flush_retired_images(&mut self, window: &mut Window) {
        for image in self.retired_images.drain(..) {
            let _ = window.drop_image(image);
        }
    }

    fn retire_blur_preview(&mut self) {
        self.blur_preview_seq = self.blur_preview_seq.wrapping_add(1);
        self.blur_preview_pending = false;
        self.blur_preview_pending_force = false;
        if let Some((_, old_img)) = self.blur_preview.take() {
            self.retired_images.push(old_img);
        }
    }

    fn frame_bgra_bytes(&self) -> Option<&[u8]> {
        self.render_image.as_ref().and_then(|img| img.as_bytes(0))
    }

    fn refresh_vector_shapes_cache(&mut self) {
        let editing_index = self.active_text_edit.as_ref().and_then(|e| e.editing_index);
        let shapes: Vec<Arc<AnnotationShape>> = self
            .annotations
            .items()
            .iter()
            .enumerate()
            .filter(|(idx, s)| !Self::is_mosaic_or_blur(s) && editing_index != Some(*idx))
            .map(|(_, s)| Arc::clone(s))
            .collect();
        self.cached_vector_shapes = Arc::from(shapes);
    }

    fn enter_text_input_mode(&mut self, cx: &mut Context<Self>) {
        if !self.text_input_mode_active {
            if let Some(raw) = self.raw_handle {
                let _ = self.services.overlay.set_text_input_mode(raw, true);
            }
            let _ = self.services.overlay.set_capture_escape_enabled(false);
            self.text_input_mode_active = true;
        }
        cx.activate(true);
    }

    fn exit_text_input_mode(&mut self, restore_escape_hotkey: bool) {
        if self.text_input_mode_active {
            if let Some(raw) = self.raw_handle {
                let _ = self.services.overlay.set_text_input_mode(raw, false);
            }
            if restore_escape_hotkey {
                let _ = self.services.overlay.set_capture_escape_enabled(true);
            }
            self.text_input_mode_active = false;
        }
    }

    fn commit_active_text_edit(&mut self) -> bool {
        let Some(edit) = self.active_text_edit.take() else {
            return false;
        };
        self.exit_text_input_mode(true);
        if let Some(idx) = edit.editing_index {
            if edit.text.trim().is_empty() {
                self.annotations.remove(idx);
            } else {
                self.annotations.snapshot_for_edit();
                if let Some(slot) = self.annotations.get_mut(idx) {
                    *slot = AnnotationShape::Text {
                        position: edit.position,
                        text: edit.text,
                        color: self.style.color,
                        font_size: self.style.font_size,
                    };
                }
            }
            self.ocr_layer = None;
            self.refresh_vector_shapes_cache();
        } else if !edit.text.trim().is_empty() {
            self.annotations.push(AnnotationShape::Text {
                position: edit.position,
                text: edit.text,
                color: self.style.color,
                font_size: self.style.font_size,
            });
            self.ocr_layer = None;
            self.refresh_vector_shapes_cache();
        }
        true
    }

    /// Toggles an inline annotation tool on or off (returns to `Select` when clicked again).
    pub fn toggle_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        self.toggle_tool_inner(tool, false, cx);
    }

    fn toggle_tool_via_keyboard(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        self.toggle_tool_inner(tool, true, cx);
    }

    fn toggle_tool_inner(
        &mut self,
        tool: AnnotationTool,
        via_keyboard: bool,
        cx: &mut Context<Self>,
    ) {
        self.commit_active_text_edit();
        self.selected_annotation = None;
        self.annotation_drag = None;
        self.hovered_annotation_hit = None;
        self.last_tool_switch_keyboard = via_keyboard;
        if self.active_tool == tool {
            self.active_tool = AnnotationTool::Select;
        } else {
            self.active_tool = tool;
            self.ocr_active = false;
        }
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        self.refresh_vector_shapes_cache();
        cx.notify();
    }

    fn persist_annotation_style(&self) {
        let style = self.style;
        let _ = self.settings.update(|cfg| {
            cfg.annotation_style = style;
        });
    }

    fn clear_toolbar_tooltip(&mut self, cx: &mut Context<Self>) {
        self.toolbar_view.update(cx, |tb, _| tb.clear_tooltip());
    }

    pub(super) fn set_mosaic_style(&mut self, mosaic_style: MosaicStyle, cx: &mut Context<Self>) {
        self.style.mosaic_style = mosaic_style;
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_mosaic_draw_mode(
        &mut self,
        draw_mode: MosaicDrawMode,
        cx: &mut Context<Self>,
    ) {
        self.style.mosaic_draw_mode = draw_mode;
        self.draft_origin = None;
        self.draft_brush_points.clear();
        self.draft_shape = None;
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_mosaic_size_tier(&mut self, tier: usize, cx: &mut Context<Self>) {
        match self.style.mosaic_draw_mode {
            MosaicDrawMode::Area => {
                self.style.mosaic_block_size = match tier {
                    0 => 10,
                    1 => 14,
                    _ => 20,
                };
            }
            MosaicDrawMode::Brush => {
                self.style.brush_radius = match tier {
                    0 => 11.0,
                    1 => 16.0,
                    _ => 24.0,
                };
            }
        }
        self.persist_annotation_style();
        cx.notify();
    }

    /// Computes the tightest dirty `(logical, physical)` sub-rectangle covering all
    /// Mosaic/Blur `shapes` within `sel_rect` / `sel_phys`, padded for blur kernels
    /// and snapped to any `MosaicBrush` grid so preview pixels match final export.
    fn blur_preview_dirty_rect(
        sel_rect: LogicalRect,
        sel_phys: PhysicalRect,
        scale_factor: f64,
        shapes: &[AnnotationShape],
    ) -> Option<(LogicalRect, PhysicalRect)> {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut grid_align_phys = 1_i32;

        for shape in shapes {
            if let Some(bb) = shape.bounding_box() {
                min_x = min_x.min(bb.x);
                min_y = min_y.min(bb.y);
                max_x = max_x.max(bb.max_x());
                max_y = max_y.max(bb.max_y());
            }
            if let AnnotationShape::MosaicBrush { block_size, .. } = shape {
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                grid_align_phys = grid_align_phys.max(phys_block);
            }
        }
        if !min_x.is_finite() {
            return None;
        }

        // Pad generously for 3-pass Gaussian blur (`max_blur = 28` -> 3*28 = 84px)
        // and brush stroke radius.
        let pad_logical = (90.0 / scale_factor.max(1.0)).max(24.0);
        let lx1 = (min_x - pad_logical).max(sel_rect.x);
        let ly1 = (min_y - pad_logical).max(sel_rect.y);
        let lx2 = (max_x + pad_logical).min(sel_rect.max_x());
        let ly2 = (max_y + pad_logical).min(sel_rect.max_y());
        if lx2 <= lx1 || ly2 <= ly1 {
            return None;
        }

        let sel_x_end = sel_phys.x + sel_phys.width as i32;
        let sel_y_end = sel_phys.y + sel_phys.height as i32;
        let mut dx1 = (((lx1 - sel_rect.x) * scale_factor).floor() as i32).max(0);
        let mut dy1 = (((ly1 - sel_rect.y) * scale_factor).floor() as i32).max(0);
        if grid_align_phys > 1 {
            dx1 = (dx1 / grid_align_phys) * grid_align_phys;
            dy1 = (dy1 / grid_align_phys) * grid_align_phys;
        }
        let px1 = (sel_phys.x + dx1).clamp(sel_phys.x, sel_x_end);
        let py1 = (sel_phys.y + dy1).clamp(sel_phys.y, sel_y_end);
        let px2 =
            (sel_phys.x + ((lx2 - sel_rect.x) * scale_factor).ceil() as i32).clamp(px1, sel_x_end);
        let py2 =
            (sel_phys.y + ((ly2 - sel_rect.y) * scale_factor).ceil() as i32).clamp(py1, sel_y_end);
        if px2 <= px1 || py2 <= py1 {
            return None;
        }

        let dirty_phys = PhysicalRect::new(px1, py1, (px2 - px1) as u32, (py2 - py1) as u32);
        let dirty_logical = LogicalRect::new(
            sel_rect.x + f64::from(px1 - sel_phys.x) / scale_factor,
            sel_rect.y + f64::from(py1 - sel_phys.y) / scale_factor,
            f64::from(dirty_phys.width) / scale_factor,
            f64::from(dirty_phys.height) / scale_factor,
        );
        Some((dirty_logical, dirty_phys))
    }

    fn is_mosaic_or_blur(shape: &AnnotationShape) -> bool {
        matches!(
            shape,
            AnnotationShape::Mosaic { .. }
                | AnnotationShape::MosaicBrush { .. }
                | AnnotationShape::BlurRect { .. }
                | AnnotationShape::BlurBrush { .. }
        )
    }

    /// Rebuilds the lossless RGBA-composited selection preview for Pixelate /
    /// Gaussian Blur annotations off the main thread so live editing stays
    /// 120fps and matches exported PNGs pixel-for-pixel.
    fn rebuild_blur_preview(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            self.retire_blur_preview();
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            self.retire_blur_preview();
            return;
        };
        let Some(source_image) = self.render_image.clone() else {
            self.retire_blur_preview();
            return;
        };

        let mut shapes: Vec<AnnotationShape> = self
            .annotations
            .iter()
            .filter(|s| Self::is_mosaic_or_blur(s))
            .cloned()
            .collect();
        if let Some(draft) = &self.draft_shape
            && Self::is_mosaic_or_blur(draft)
        {
            shapes.push(draft.clone());
        }

        if shapes.is_empty() {
            self.retire_blur_preview();
            return;
        }

        let frame_size = self.frame_size;
        let sel_rect = sel.rect();
        let scale_factor = self.display.scale_factor;
        let Some((dirty_rect, dirty_phys)) =
            Self::blur_preview_dirty_rect(sel_rect, phys_rect, scale_factor, &shapes)
        else {
            self.blur_preview_running = false;
            self.retire_blur_preview();
            return;
        };

        let now = Instant::now();
        let since_last_request_ms = self
            .blur_stats
            .last_request_at
            .map(|prev| now.duration_since(prev).as_secs_f64() * 1000.0);
        self.blur_stats.last_request_at = Some(now);
        self.blur_stats.requested += 1;
        if self.blur_preview_running {
            // Coalesce while a job is in flight; `force` upgrades the pending
            // request so mouse-up always gets an up-to-date frame.
            self.blur_preview_pending = true;
            self.blur_preview_pending_force |= force;
            self.blur_stats.throttled += 1;
            return;
        }
        if !force
            && self
                .last_blur_preview_at
                .is_some_and(|prev| now.duration_since(prev) < BLUR_PREVIEW_THROTTLE)
        {
            self.blur_stats.throttled += 1;
            return;
        }
        self.blur_preview_running = true;
        self.blur_preview_pending = false;
        self.blur_preview_pending_force = false;
        self.last_blur_preview_at = Some(now);
        self.blur_stats.spawned += 1;
        let in_flight_now = self
            .blur_stats
            .in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let in_flight = Arc::clone(&self.blur_stats.in_flight);
        let shape_count = shapes.len();
        let draft_points = self.draft_brush_points.len();
        let phys_w = dirty_phys.width;
        let phys_h = dirty_phys.height;
        if tracing::enabled!(target: "captr::blur", tracing::Level::DEBUG) {
            tracing::debug!(
                target: "captr::blur",
                seq = self.blur_preview_seq.wrapping_add(1),
                force,
                shapes = shape_count,
                draft_points,
                sel_phys = %format!("{phys_w}x{phys_h}"),
                in_flight = in_flight_now,
                since_last_request_ms = since_last_request_ms.unwrap_or(0.0),
                "blur preview job queued"
            );
        }
        if now.duration_since(self.blur_stats.window_start) >= Duration::from_secs(1) {
            let st = &self.blur_stats;
            tracing::debug!(
                target: "captr::blur",
                requested = st.requested,
                throttled = st.throttled,
                spawned = st.spawned,
                applied = st.applied,
                stale = st.stale,
                in_flight = in_flight_now,
                "blur preview 1s summary"
            );
            let in_flight_keep = Arc::clone(&self.blur_stats.in_flight);
            self.blur_stats = BlurPreviewStats {
                in_flight: in_flight_keep,
                ..BlurPreviewStats::default()
            };
        }
        self.blur_preview_seq = self.blur_preview_seq.wrapping_add(1);
        let seq = self.blur_preview_seq;

        let queued_at = Instant::now();
        cx.spawn(async move |this, cx| {
            let built = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    let queue_ms = started.duration_since(queued_at).as_secs_f64() * 1000.0;
                    let bgra = source_image.as_bytes(0)?;
                    // During interactive drag (`!force`) on large dirty rects
                    // (> 1200px), downsample 2x directly while cropping to cut
                    // pixel bandwidth & filter work by 75%. Mouse-up (`force`)
                    // and final Copy/Save/Pin always render at full resolution.
                    let use_half_res = !force
                        && dirty_phys.width.max(dirty_phys.height)
                            > BLUR_PREVIEW_HALF_RES_THRESHOLD;
                    let (mut cropped, effective_scale) = if use_half_res {
                        (
                            crop_to_bgra_half_res(bgra, frame_size, dirty_phys)?,
                            scale_factor * 0.5,
                        )
                    } else {
                        (
                            crop_to_bgra(bgra, frame_size, PixelFormat::Bgra8, dirty_phys)?,
                            scale_factor,
                        )
                    };
                    let crop_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let composite_started = Instant::now();
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Bgra8,
                        LogicalPoint::new(dirty_rect.x, dirty_rect.y),
                        effective_scale,
                        &shapes,
                    );
                    let composite_ms = composite_started.elapsed().as_secs_f64() * 1000.0;
                    let image_started = Instant::now();
                    let image = build_render_image_owned_bgra(cropped.rgba, cropped.size);
                    let image_ms = image_started.elapsed().as_secs_f64() * 1000.0;
                    let total = started.elapsed();
                    if total >= BLUR_PREVIEW_SLOW {
                        tracing::warn!(
                            target: "captr::blur",
                            seq,
                            queue_ms,
                            crop_ms,
                            composite_ms,
                            image_ms,
                            total_ms = total.as_secs_f64() * 1000.0,
                            shapes = shape_count,
                            draft_points,
                            sel_phys = %format!("{phys_w}x{phys_h}"),
                            "slow blur preview job"
                        );
                    } else {
                        tracing::debug!(
                            target: "captr::blur",
                            seq,
                            queue_ms,
                            crop_ms,
                            composite_ms,
                            image_ms,
                            total_ms = total.as_secs_f64() * 1000.0,
                            "blur preview job done"
                        );
                    }
                    Some(image)
                })
                .await;
            in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);

            let _ = this.update(cx, |overlay, cx| {
                overlay.blur_preview_running = false;
                let apply_latency_ms = queued_at.elapsed().as_secs_f64() * 1000.0;
                if overlay.blur_preview_seq != seq {
                    overlay.blur_stats.stale += 1;
                    tracing::debug!(
                        target: "captr::blur",
                        seq,
                        latest_seq = overlay.blur_preview_seq,
                        apply_latency_ms,
                        "discarded stale blur preview"
                    );
                    // `built` was never painted into Metal's sprite atlas;
                    // drop it directly rather than retaining it in `retired_images`.
                    drop(built);
                } else {
                    if let Some((_, old_img)) = overlay.blur_preview.take() {
                        overlay.retired_images.push(old_img);
                    }
                    if let Some(next_img) = built {
                        overlay.blur_preview = Some((dirty_rect, next_img));
                    }
                    overlay.blur_stats.applied += 1;
                    tracing::debug!(
                        target: "captr::blur",
                        seq,
                        apply_latency_ms,
                        retired_images = overlay.retired_images.len(),
                        "applied blur preview"
                    );
                    cx.notify();
                }

                if overlay.blur_preview_pending {
                    let pending_force = overlay.blur_preview_pending_force;
                    overlay.blur_preview_pending = false;
                    overlay.blur_preview_pending_force = false;
                    overlay.rebuild_blur_preview(pending_force, cx);
                }
            });
        })
        .detach();
    }

    fn mutate_selected_annotation(
        &mut self,
        f: impl FnOnce(&mut AnnotationShape) -> bool,
        cx: &mut Context<Self>,
    ) {
        if self.active_tool != AnnotationTool::Select {
            return;
        }
        let Some(idx) = self.selected_annotation else {
            return;
        };
        let Some(mut updated) = self.annotations.get(idx).cloned() else {
            return;
        };
        if !f(&mut updated) {
            return;
        }
        let is_mosaic = Self::is_mosaic_or_blur(&updated);
        self.annotations.snapshot_for_edit();
        if let Some(slot) = self.annotations.get_mut(idx) {
            *slot = updated;
        }
        self.ocr_layer = None;
        self.refresh_vector_shapes_cache();
        if is_mosaic {
            self.rebuild_blur_preview(true, cx);
        }
    }

    pub(super) fn set_color(&mut self, color: RgbaColor, cx: &mut Context<Self>) {
        self.style.color = color;
        self.mutate_selected_annotation(|s| s.set_color(color), cx);
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_stroke_width(&mut self, width: f64, cx: &mut Context<Self>) {
        self.style.stroke_width = width;
        self.mutate_selected_annotation(|s| s.set_stroke_width(width), cx);
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_highlighter_width(&mut self, width: f64, cx: &mut Context<Self>) {
        self.style.highlighter_width = width;
        self.mutate_selected_annotation(|s| s.set_highlighter_width(width), cx);
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_font_size(&mut self, font_size: f64, cx: &mut Context<Self>) {
        self.style.font_size = font_size;
        self.mutate_selected_annotation(|s| s.set_font_size(font_size), cx);
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_fill_mode(&mut self, mode: ShapeFillMode, cx: &mut Context<Self>) {
        self.style.fill_mode = mode;
        self.mutate_selected_annotation(|s| s.set_fill_mode(mode), cx);
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn set_spotlight_dim(&mut self, dim: f64, cx: &mut Context<Self>) {
        self.style.spotlight_dim = dim.clamp(0.15, 0.85);
        if self
            .annotations
            .set_all_spotlight_dim(self.style.spotlight_dim)
        {
            self.refresh_vector_shapes_cache();
        }
        self.persist_annotation_style();
        cx.notify();
    }

    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.undo() {
            self.selected_annotation = None;
            self.annotation_drag = None;
            self.hovered_annotation_hit = None;
            self.ocr_layer = None;
            self.refresh_vector_shapes_cache();
            self.rebuild_blur_preview(true, cx);
            cx.notify();
        }
    }

    pub(super) fn redo(&mut self, cx: &mut Context<Self>) {
        if self.annotations.redo() {
            self.selected_annotation = None;
            self.annotation_drag = None;
            self.hovered_annotation_hit = None;
            self.ocr_layer = None;
            self.refresh_vector_shapes_cache();
            self.rebuild_blur_preview(true, cx);
            cx.notify();
        }
    }

    /// Toggles in-selection offline Apple Vision OCR text recognition.
    pub fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        if self.ocr_active {
            self.ocr_active = false;
            self.ocr_loading = false;
            self.ocr_seq = self.ocr_seq.wrapping_add(1);
            if let Some(layer) = &mut self.ocr_layer {
                Arc::make_mut(layer).clear_selection();
            }
            self.clear_toast(cx);
            cx.notify();
            return;
        }

        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.render_image.clone() else {
            return;
        };

        self.active_tool = AnnotationTool::Select;
        self.selected_annotation = None;
        self.annotation_drag = None;
        self.hovered_annotation_hit = None;
        self.draft_origin = None;
        self.draft_shape = None;
        self.refresh_vector_shapes_cache();

        if let Some(layer) = &mut self.ocr_layer {
            let layer_mut = Arc::make_mut(layer);
            layer_mut.reproject(sel.rect());
            let count = layer_mut.len();
            self.ocr_active = true;
            self.show_toast(fmt_ocr_ready(self.session_lang, count), cx);
            return;
        }

        if self.ocr_loading {
            return;
        }

        self.ocr_active = true;
        self.ocr_loading = true;
        self.ocr_seq = self.ocr_seq.wrapping_add(1);
        let ocr_seq = self.ocr_seq;
        self.show_persistent_toast(strings(self.session_lang).toast_recognizing, cx);

        let frame_size = self.frame_size;
        let annotations = self.annotations.shared_items();
        let selection_rect = sel.rect();
        let selection_origin = LogicalPoint::new(selection_rect.x, selection_rect.y);
        let scale_factor = self.display.scale_factor;
        let ocr_engine = Arc::clone(&self.services.ocr);

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(bgra) = source_image.as_bytes(0) else {
                        return Ok(Vec::new());
                    };
                    let Some(mut cropped) =
                        crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                    else {
                        return Ok(Vec::new());
                    };
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    ocr_engine.recognize_rgba(&cropped.rgba, cropped.size)
                })
                .await;

            let _ = this.update(cx, |overlay, cx| {
                if overlay.ocr_seq != ocr_seq || !overlay.ocr_active {
                    return;
                }
                overlay.ocr_loading = false;
                let lang = overlay.session_lang;
                let t = strings(lang);
                match result {
                    Ok(blocks) if blocks.is_empty() => {
                        overlay.ocr_active = false;
                        overlay.show_toast(t.toast_no_text, cx);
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
                        let container = overlay
                            .session
                            .selection()
                            .map_or(selection_rect, |s| s.rect());
                        let layer = OcrLayerState::from_blocks(&normalized, container);
                        let count = layer.len();
                        overlay.ocr_layer = Some(Arc::new(layer));
                        tracing::info!(
                            blocks = count,
                            elapsed_ms = started.elapsed().as_millis(),
                            "in-selection Vision OCR complete"
                        );
                        overlay.show_toast(fmt_ocr_ready(lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "in-selection Vision OCR failed");
                        overlay.ocr_active = false;
                        overlay.show_toast(t.toast_ocr_failed, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn copy_ocr_text(&mut self, close_after: bool, cx: &mut Context<Self>) {
        let Some(layer) = &self.ocr_layer else {
            return;
        };
        let text = layer.copy_text();
        if text.is_empty() {
            return;
        }
        if let Err(err) = self.services.clipboard.write_text(&text) {
            tracing::error!(error = %err, "failed to copy OCR text to clipboard");
            return;
        }
        let count = if layer.has_selection() {
            layer.selected_count()
        } else {
            layer.len()
        };
        tracing::info!(
            blocks = count,
            chars = text.len(),
            "copied OCR text to clipboard"
        );
        if close_after {
            self.close_session(cx);
        } else {
            self.show_toast(fmt_copied_text(self.session_lang, count), cx);
        }
    }

    /// Composites the active selection and spawns a borderless always-on-top
    /// Smart Pin floating window at the exact screen position of the selection.
    pub fn pin_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.shared_items();
        let sel_rect = sel.rect();
        let selection_origin = LogicalPoint::new(sel_rect.x, sel_rect.y);
        let scale_factor = self.display.scale_factor;
        let display_id = self.display.id;
        let global_bounds = LogicalRect::new(
            self.display.bounds.x + sel_rect.x,
            self.display.bounds.y + sel_rect.y,
            sel_rect.width,
            sel_rect.height,
        );
        let services = self.services.clone();
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);
        let pin_registry = self.pin_registry.clone();
        let settings = self.settings.clone();
        let lang = self.session_lang;

        self.close_session(cx);

        cx.spawn(async move |_, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let bgra = source_image.as_bytes(0)?;
                    let mut cropped =
                        crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)?;
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    let _ = text_rasterizer.composite_text_annotations(
                        &mut cropped,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    Some((cropped.rgba, cropped.size))
                })
                .await;

            if let Some((rgba, phys_size)) = prepared {
                spawn_smart_pin(
                    rgba,
                    phys_size,
                    None,
                    display_id,
                    global_bounds,
                    services,
                    pin_registry,
                    settings,
                    lang,
                    cx,
                );
            }
        })
        .detach();
    }

    fn show_persistent_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let msg = message.into();
        self.toast_view
            .update(cx, |t, cx| t.show_persistent(msg, cx));
    }

    pub(super) fn show_toast(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        let msg = message.into();
        self.toast_view.update(cx, |t, cx| t.show(msg, cx));
    }

    fn clear_toast(&mut self, cx: &mut Context<Self>) {
        self.toast_view.update(cx, |t, cx| t.clear(cx));
    }

    fn numbered_badge_radius(&self) -> f64 {
        if self.style.stroke_width < 2.5 {
            11.0
        } else if self.style.stroke_width < 4.5 {
            13.0
        } else {
            16.0
        }
    }

    fn build_brush_shape(&self, points: Vec<LogicalPoint>) -> Option<AnnotationShape> {
        match self.active_tool {
            AnnotationTool::Pen => Some(AnnotationShape::Freehand {
                points,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Highlighter => Some(AnnotationShape::Highlighter {
                points,
                color: self.style.color,
                stroke_width: self.style.highlighter_width,
            }),
            AnnotationTool::Mosaic => Some(match self.style.mosaic_style {
                MosaicStyle::Pixelate => AnnotationShape::MosaicBrush {
                    points,
                    block_size: self.style.mosaic_block_size,
                    radius: self.style.brush_radius,
                },
                MosaicStyle::GaussianBlur => AnnotationShape::BlurBrush {
                    points,
                    radius: self.style.brush_radius,
                },
            }),
            _ => None,
        }
    }

    fn build_draft(&self, start: LogicalPoint, end: LogicalPoint) -> Option<AnnotationShape> {
        match self.active_tool {
            AnnotationTool::Select
            | AnnotationTool::Pen
            | AnnotationTool::Highlighter
            | AnnotationTool::Text => None,
            AnnotationTool::Spotlight => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Spotlight {
                    rect,
                    dim_opacity: self.style.spotlight_dim,
                })
            }
            AnnotationTool::Arrow => Some(AnnotationShape::Arrow {
                start,
                end,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Line => Some(AnnotationShape::Line {
                start,
                end,
                color: self.style.color,
                stroke_width: self.style.stroke_width,
            }),
            AnnotationTool::Rectangle => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Rectangle {
                    rect,
                    color: self.style.color,
                    stroke_width: self.style.stroke_width,
                    fill_mode: self.style.fill_mode,
                })
            }
            AnnotationTool::Ellipse => {
                let rect = LogicalRect::from_points(start, end);
                (!rect.is_empty()).then_some(AnnotationShape::Ellipse {
                    rect,
                    color: self.style.color,
                    stroke_width: self.style.stroke_width,
                    fill_mode: self.style.fill_mode,
                })
            }
            AnnotationTool::Numbered => {
                let radius = self.numbered_badge_radius();
                let dist = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
                let target = (dist >= radius + 6.0).then_some(end);
                Some(AnnotationShape::Numbered {
                    center: start,
                    target,
                    number: self.annotations.next_number(),
                    color: self.style.color,
                    radius,
                })
            }
            AnnotationTool::Mosaic => {
                let rect = LogicalRect::from_points(start, end);
                if rect.is_empty() {
                    None
                } else {
                    match self.style.mosaic_style {
                        MosaicStyle::Pixelate => Some(AnnotationShape::Mosaic {
                            rect,
                            block_size: self.style.mosaic_block_size,
                        }),
                        MosaicStyle::GaussianBlur => Some(AnnotationShape::BlurRect {
                            rect,
                            blur_radius: self.style.mosaic_block_size,
                        }),
                    }
                }
            }
        }
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _slow_guard = SlowScope::new("on_mouse_move", SLOW_MOUSE_MOVE);
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        let display_id = self.display.id;
        let newly_active = !self.pointer_seen || !self.registry.is_active_display(display_id);
        self.pointer_seen = true;
        if newly_active {
            let registry = self.registry.clone();
            cx.defer(move |cx| {
                registry.set_active_display(display_id, cx);
            });
        }

        if self.ocr_active
            && let Some(layer) = &mut self.ocr_layer
        {
            if Arc::make_mut(layer).on_pointer_move(pos) {
                cx.notify();
            }
            return;
        }

        if let Some(mut drag) = self.annotation_drag {
            let dx = pos.x - drag.last_pos.x;
            let dy = pos.y - drag.last_pos.y;
            if dx.abs() > 0.01 || dy.abs() > 0.01 {
                if !drag.snapshot_taken {
                    self.annotations.snapshot_for_edit();
                    drag.snapshot_taken = true;
                }
                drag.last_pos = pos;
                let mut is_mosaic = false;
                if let Some(shape) = self.annotations.get_mut(drag.index) {
                    match drag.handle {
                        AnnotationHandle::Body => shape.translate(dx, dy),
                        AnnotationHandle::Start | AnnotationHandle::End => {
                            shape.set_endpoint(drag.handle, pos);
                        }
                    }
                    is_mosaic = Self::is_mosaic_or_blur(shape);
                }
                self.annotation_drag = Some(drag);
                if is_mosaic {
                    self.rebuild_blur_preview(false, cx);
                } else {
                    self.refresh_vector_shapes_cache();
                }
                cx.notify();
            }
            return;
        }

        if !self.draft_brush_points.is_empty() {
            if let Some(last) = self.draft_brush_points.last() {
                let dist = ((pos.x - last.x).powi(2) + (pos.y - last.y).powi(2)).sqrt();
                let min_step = if self.active_tool == AnnotationTool::Mosaic {
                    3.0
                } else {
                    2.0
                };
                if dist >= min_step {
                    self.draft_brush_points.push(pos);
                    self.draft_shape = self.build_brush_shape(self.draft_brush_points.clone());
                    if self.active_tool == AnnotationTool::Mosaic {
                        self.rebuild_blur_preview(false, cx);
                    }
                    cx.notify();
                }
            }
            return;
        }

        if let Some(origin) = self.draft_origin {
            if let Some(prev) = self.last_draft_cursor
                && (pos.x - prev.x).abs() < 0.5
                && (pos.y - prev.y).abs() < 0.5
            {
                return;
            }
            self.last_draft_cursor = Some(pos);
            self.draft_shape = self.build_draft(origin, pos);
            if self.active_tool == AnnotationTool::Mosaic {
                self.rebuild_blur_preview(false, cx);
            }
            cx.notify();
            return;
        }

        // If another display owns a locked selection, stay quietly dimmed.
        if self
            .registry
            .locked_display()
            .is_some_and(|locked| locked != display_id)
        {
            return;
        }

        // Fast path: when selection is locked and user is merely moving the
        // pointer without dragging, only repaint when the hovered annotation or
        // selection region changes to update the cursor.
        if self.session.phase() == CapturePhase::Selected {
            let (next_ann_hit, next_hit) =
                if self.active_tool == AnnotationTool::Select && !self.ocr_active {
                    let ann_hit = self.annotations.hit_test(pos, ANNOTATION_HIT_TOLERANCE);
                    let sel_hit = self
                        .session
                        .selection()
                        .map_or(SelectionHit::Outside, |sel| {
                            sel.hit_test(pos, HANDLE_HIT_RADIUS)
                        });
                    (ann_hit, sel_hit)
                } else {
                    (None, SelectionHit::Outside)
                };
            if next_hit != self.hovered_selection_hit || next_ann_hit != self.hovered_annotation_hit
            {
                self.hovered_selection_hit = next_hit;
                self.hovered_annotation_hit = next_ann_hit;
                cx.notify();
            }
            return;
        }

        let prev_phys = self.session.cursor_physical();
        let prev_snap = self.session.hovered_snap();
        let prev_sel = self.session.selection();

        let ui_element_rect =
            if self.session.phase() == CapturePhase::HoverSnap && self.ui_element_snap_enabled {
                // Resolve the target window from the pre-overlay Z-ordered snapshot
                // so AXUIElement queries the target app directly instead of striking
                // Captr's own full-screen overlay window. Skip AX probing for Captr's
                // own PID (Preferences / Smart Pin) so the window-level snap is used.
                let hit = self.window_snapshot.hit_test(pos, &self.display, None);
                let hit_window_id = hit.as_ref().map(|target| target.window_id);
                let target_pid = hit
                    .map(|target| target.owner_pid)
                    .filter(|&pid| pid != self.own_pid);

                // Invalidate stale cached UI rect and any in-flight probe immediately
                // when crossing into a different window or empty desktop.
                if hit_window_id != self.last_ui_probe_window_id {
                    self.last_ui_probe_window_id = hit_window_id;
                    self.cached_ui_rect = None;
                    self.last_ui_probe = None;
                    self.last_ui_probe_pos = None;
                    self.ui_probe_seq = self.ui_probe_seq.wrapping_add(1);
                }

                if target_pid.is_none() {
                    self.cached_ui_rect = None;
                    None
                } else {
                    let moved_enough = self.last_ui_probe_pos.is_none_or(|prev| {
                        (pos.x - prev.x).abs() >= 2.0 || (pos.y - prev.y).abs() >= 2.0
                    });
                    let now = Instant::now();
                    let should_probe = !self.ui_probe_in_flight
                        && moved_enough
                        && self.last_ui_probe.is_none_or(|prev| {
                            now.duration_since(prev) >= UI_ELEMENT_PROBE_INTERVAL
                        });
                    if should_probe {
                        self.last_ui_probe = Some(now);
                        self.last_ui_probe_pos = Some(pos);
                        self.ui_probe_in_flight = true;
                        self.ui_probe_seq = self.ui_probe_seq.wrapping_add(1);
                        let seq = self.ui_probe_seq;
                        let ui_elements = Arc::clone(&self.services.ui_elements);
                        let disp_x = self.display.bounds.x;
                        let disp_y = self.display.bounds.y;
                        let global_pt = LogicalPoint::new(disp_x + pos.x, disp_y + pos.y);
                        // Run AXUIElement Mach IPC off the main thread so 120Hz cursor
                        // tracking and loupe updates never stall behind slow Electron/browser apps.
                        cx.spawn(async move |weak, cx| {
                            let local_rect = cx
                                .background_executor()
                                .spawn(async move {
                                    ui_elements
                                        .hit_test_element(global_pt, target_pid)
                                        .ok()
                                        .flatten()
                                        .map(|rect| {
                                            LogicalRect::new(
                                                rect.x - disp_x,
                                                rect.y - disp_y,
                                                rect.width,
                                                rect.height,
                                            )
                                        })
                                })
                                .await;
                            let _ = weak.update(cx, |view, cx| {
                                view.ui_probe_in_flight = false;
                                if view.ui_probe_seq != seq
                                    || view.session.phase() != CapturePhase::HoverSnap
                                {
                                    return;
                                }
                                if view.cached_ui_rect != local_rect {
                                    view.cached_ui_rect = local_rect;
                                    let prev_snap = view.session.hovered_snap();
                                    let cursor = view.session.cursor();
                                    view.session.on_pointer_move(
                                        cursor,
                                        &view.window_snapshot,
                                        None,
                                        local_rect,
                                    );
                                    if view.session.hovered_snap() != prev_snap {
                                        cx.notify();
                                    }
                                }
                            });
                        })
                        .detach();
                    }
                    self.cached_ui_rect
                }
            } else {
                None
            };

        // Overlays are hidden before `snapshot_windows` and reside at layer 1000
        // (excluded by `MacWindowDetector`), so `None` lets users snap Captr's
        // own Preferences and Smart Pin windows too.
        self.session
            .on_pointer_move(pos, &self.window_snapshot, None, ui_element_rect);

        if newly_active
            || self.session.cursor_physical() != prev_phys
            || self.session.hovered_snap() != prev_snap
            || self.session.selection() != prev_sel
        {
            cx.notify();
        }
    }

    /// Cancels the capture on right-click only while still hovering.
    ///
    /// `DraggingNew` keeps the left button down, and a locked selection is
    /// already past framing (text, annotations, move, resize). Those phases
    /// ignore the click. `Esc` keeps its own step-by-step exit.
    fn on_right_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.session.phase() != CapturePhase::HoverSnap
            || self.registry.locked_display().is_some()
        {
            return;
        }
        cx.stop_propagation();
        self.close_session(cx);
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
        self.clear_toast(cx);
        self.clear_toolbar_tooltip(cx);
        self.focus_handle.focus(window, cx);
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if self.session.phase() == CapturePhase::Selected
            && self.ocr_active
            && self
                .session
                .selection()
                .is_some_and(|sel| sel.rect().contains_point(pos))
            && let Some(layer) = &mut self.ocr_layer
        {
            Arc::make_mut(layer).on_pointer_down(pos);
            cx.notify();
            return;
        }

        if self.session.phase() == CapturePhase::Selected
            && self.active_tool != AnnotationTool::Select
        {
            if self.active_tool == AnnotationTool::Text {
                self.commit_active_text_edit();
                self.active_text_edit = Some(ActiveTextEdit::new(pos));
                self.enter_text_input_mode(cx);
                cx.notify();
                return;
            }
            let is_freehand = matches!(
                self.active_tool,
                AnnotationTool::Pen | AnnotationTool::Highlighter
            ) || (self.active_tool == AnnotationTool::Mosaic
                && self.style.mosaic_draw_mode == MosaicDrawMode::Brush);
            if is_freehand {
                self.draft_brush_points.clear();
                self.draft_brush_points.push(pos);
                self.draft_shape = self.build_brush_shape(self.draft_brush_points.clone());
                if self.active_tool == AnnotationTool::Mosaic {
                    self.rebuild_blur_preview(true, cx);
                } else {
                    self.refresh_vector_shapes_cache();
                }
            } else {
                self.draft_origin = Some(pos);
                self.draft_shape = if self.active_tool == AnnotationTool::Numbered {
                    self.build_draft(pos, pos)
                } else {
                    None
                };
                if self.draft_shape.is_some() {
                    self.refresh_vector_shapes_cache();
                }
            }
            cx.notify();
            return;
        }

        if self.session.phase() == CapturePhase::Selected
            && self.active_tool == AnnotationTool::Select
            && !self.ocr_active
        {
            if self.active_text_edit.is_some() {
                self.commit_active_text_edit();
                cx.notify();
                return;
            }
            if let Some((idx, handle)) = self.annotations.hit_test(pos, ANNOTATION_HIT_TOLERANCE) {
                if event.click_count >= 2
                    && let Some(AnnotationShape::Text {
                        position,
                        text,
                        color,
                        font_size,
                    }) = self.annotations.get(idx).cloned()
                {
                    self.style.color = color;
                    self.style.font_size = font_size;
                    self.selected_annotation = None;
                    self.annotation_drag = None;
                    self.hovered_annotation_hit = None;
                    self.active_text_edit =
                        Some(ActiveTextEdit::edit_existing(idx, position, text));
                    self.refresh_vector_shapes_cache();
                    self.enter_text_input_mode(cx);
                    cx.notify();
                    return;
                }
                self.selected_annotation = Some(idx);
                self.annotation_drag = Some(AnnotationDrag {
                    index: idx,
                    handle,
                    last_pos: pos,
                    snapshot_taken: false,
                });
                cx.notify();
                return;
            }
            self.selected_annotation = None;
            self.annotation_drag = None;
        }

        self.ocr_layer = None;
        self.ocr_active = false;
        self.retire_blur_preview();
        self.session.on_pointer_down(pos);
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.button != MouseButton::Left {
            return;
        }
        let pos = LogicalPoint::new(
            f64::from(f32::from(event.position.x)),
            f64::from(f32::from(event.position.y)),
        );

        if self.ocr_active
            && let Some(layer) = &mut self.ocr_layer
            && Arc::make_mut(layer).on_pointer_up(pos)
        {
            cx.notify();
            return;
        }

        if let Some(drag) = self.annotation_drag.take() {
            if drag.snapshot_taken {
                self.ocr_layer = None;
                if self
                    .annotations
                    .get(drag.index)
                    .is_some_and(Self::is_mosaic_or_blur)
                {
                    self.rebuild_blur_preview(true, cx);
                }
            }
            cx.notify();
            return;
        }

        if !self.draft_brush_points.is_empty() {
            let raw_points = std::mem::take(&mut self.draft_brush_points);
            let points = simplify_polyline(&raw_points, 0.75);
            if let Some(shape) = self.build_brush_shape(points) {
                self.annotations.push(shape);
                self.ocr_layer = None;
            }
            self.draft_shape = None;
            self.refresh_vector_shapes_cache();
            if self.active_tool == AnnotationTool::Mosaic {
                self.rebuild_blur_preview(true, cx);
            }
            cx.notify();
            return;
        }

        if let Some(origin) = self.draft_origin.take() {
            if let Some(shape) = self.build_draft(origin, pos) {
                self.annotations.push(shape);
                self.ocr_layer = None;
            }
            self.draft_shape = None;
            self.refresh_vector_shapes_cache();
            self.rebuild_blur_preview(true, cx);
            cx.notify();
            return;
        }

        self.session.on_pointer_up(pos);
        if self.session.phase() == CapturePhase::Selected {
            let display_id = self.display.id;
            let registry = self.registry.clone();
            cx.defer(move |cx| {
                registry.set_locked_display(display_id, cx);
            });
            self.rebuild_blur_preview(true, cx);
        }
        cx.notify();
    }

    /// Handles `Esc` when a sub-mode (OCR or an annotation tool) is active.
    ///
    /// Returns `true` if `Esc` exited a sub-mode, or `false` when the capture
    /// overlay session itself should be dismissed.
    pub fn handle_escape_submode(&mut self, cx: &mut Context<Self>) -> bool {
        if self.commit_active_text_edit() {
            cx.notify();
            return true;
        }
        if self.selected_annotation.take().is_some() {
            self.annotation_drag = None;
            cx.notify();
            return true;
        }
        if self.ocr_active {
            self.toggle_ocr(cx);
            return true;
        }
        if self.active_tool != AnnotationTool::Select {
            self.active_tool = AnnotationTool::Select;
            self.draft_origin = None;
            self.draft_shape = None;
            self.refresh_vector_shapes_cache();
            cx.notify();
            return true;
        }
        false
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        let ctrl = event.keystroke.modifiers.control;
        let shift = event.keystroke.modifiers.shift;

        if self.active_text_edit.is_some() {
            // While an IME is actively composing marked text, let the OS IME
            // handle Space / Enter / Backspace / Esc / digits / arrows directly.
            if self
                .active_text_edit
                .as_ref()
                .is_some_and(|edit| edit.marked_range.is_some())
            {
                return;
            }
            match key {
                "escape" => {
                    cx.stop_propagation();
                    self.commit_active_text_edit();
                    cx.notify();
                }
                "enter" if shift => {
                    cx.stop_propagation();
                    if let Some(edit) = &mut self.active_text_edit {
                        edit.insert_text("\n");
                    }
                    cx.notify();
                }
                "enter" => {
                    cx.stop_propagation();
                    self.commit_active_text_edit();
                    cx.notify();
                }
                "backspace" => {
                    cx.stop_propagation();
                    if let Some(edit) = &mut self.active_text_edit {
                        edit.delete_backward();
                    }
                    cx.notify();
                }
                "left" if !cmd && !ctrl => {
                    cx.stop_propagation();
                    if let Some(edit) = &mut self.active_text_edit {
                        let next = edit.prev_char_boundary(edit.selected_range.start);
                        edit.selected_range = next..next;
                    }
                    cx.notify();
                }
                "right" if !cmd && !ctrl => {
                    cx.stop_propagation();
                    if let Some(edit) = &mut self.active_text_edit {
                        let next = edit.next_char_boundary(edit.selected_range.end);
                        edit.selected_range = next..next;
                    }
                    cx.notify();
                }
                "v" if cmd => {
                    cx.stop_propagation();
                    if let Some(pasted) = cx.read_from_clipboard().and_then(|item| item.text())
                        && let Some(edit) = &mut self.active_text_edit
                    {
                        edit.insert_text(&pasted);
                        cx.notify();
                    }
                }
                _ => {
                    // Leave printable keys and Space unhandled here so GPUI
                    // forwards them to macOS `interpretKeyEvents:` ->
                    // `EntityInputHandler` for native IME switching and input.
                }
            }
            return;
        }

        match key {
            "escape" => {
                if !self.handle_escape_submode(cx) {
                    self.close_session(cx);
                }
            }
            "enter" if self.mode == OverlayMode::Record => {
                self.start_recording_and_close(cx);
            }
            _ if self.mode == OverlayMode::Record => {}
            "backspace" | "delete" if self.selected_annotation.is_some() => {
                if let Some(idx) = self.selected_annotation.take() {
                    self.annotation_drag = None;
                    self.hovered_annotation_hit = None;
                    if let Some(removed) = self.annotations.remove(idx) {
                        self.ocr_layer = None;
                        self.refresh_vector_shapes_cache();
                        if Self::is_mosaic_or_blur(&removed) {
                            self.rebuild_blur_preview(true, cx);
                        }
                        cx.notify();
                    }
                }
            }
            "z" if cmd && shift => self.redo(cx),
            "z" if cmd => self.undo(cx),
            "a" if cmd && self.ocr_active => {
                if let Some(layer) = &mut self.ocr_layer {
                    Arc::make_mut(layer).select_all();
                    cx.notify();
                }
            }
            "v" if !cmd && self.session.phase() == CapturePhase::Selected => {
                if self.active_tool != AnnotationTool::Select || self.ocr_active {
                    self.active_tool = AnnotationTool::Select;
                    self.last_tool_switch_keyboard = true;
                    self.ocr_active = false;
                    self.draft_origin = None;
                    self.draft_brush_points.clear();
                    self.draft_shape = None;
                    self.refresh_vector_shapes_cache();
                    cx.notify();
                }
            }
            "a" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Arrow, cx);
            }
            "r" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Rectangle, cx);
            }
            "e" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Ellipse, cx);
            }
            "l" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Line, cx);
            }
            "d" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Pen, cx);
            }
            "h" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Highlighter, cx);
            }
            "m" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Mosaic, cx);
            }
            "s" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Spotlight, cx);
            }
            "g" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.start_scroll_capture(cx);
            }
            "n" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Numbered, cx);
            }
            "t" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.toggle_tool_via_keyboard(AnnotationTool::Text, cx);
            }
            "o" if !cmd && self.session.phase() == CapturePhase::Selected => self.toggle_ocr(cx),
            "p" if !cmd && self.session.phase() == CapturePhase::Selected => {
                self.pin_selection_and_close(cx);
            }
            "enter" => {
                if self.ocr_active && self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty()) {
                    self.copy_ocr_text(true, cx);
                } else {
                    self.copy_selection_and_close(cx);
                }
            }
            "c" if cmd => {
                if self.ocr_active && self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty()) {
                    self.copy_ocr_text(false, cx);
                } else {
                    self.copy_selection_and_close(cx);
                }
            }
            "s" if cmd => self.save_selection_and_close(cx),
            "c" if !cmd => self.copy_hovered_color(cx),
            _ => {}
        }
    }

    fn copy_hovered_color(&mut self, cx: &mut Context<Self>) {
        let phys = self.session.cursor_physical();
        let Some(bgra) = self.frame_bgra_bytes() else {
            return;
        };
        let Some(color) = sample_pixel_with_format(bgra, self.frame_size, PixelFormat::Bgra8, phys)
        else {
            return;
        };
        let hex = color.to_hex();
        if let Err(err) = self.services.clipboard.write_text(&hex) {
            tracing::error!(error = %err, "failed to copy hex color to clipboard");
            return;
        }
        tracing::info!(hex = %hex, "copied pixel hex color to clipboard");
        self.show_toast(fmt_copied_hex(self.session_lang, &hex), cx);
    }

    pub(super) fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.shared_items();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.display.scale_factor;
        let clipboard = Arc::clone(&self.services.clipboard);
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);

        // Dismiss all overlay windows immediately (<2ms perceived latency) and
        // finish crop + composite + PNG clipboard write on a background thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(bgra) = source_image.as_bytes(0) else {
                    return;
                };
                let Some(mut cropped) =
                    crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                else {
                    tracing::warn!("selected region was empty after clamping");
                    return;
                };
                composite_annotations_hybrid(
                    &mut cropped,
                    PixelFormat::Rgba8,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let _ = text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let crop_ms = started.elapsed().as_millis();

                if let Err(err) = clipboard.write_image_rgba(&cropped.rgba, cropped.size) {
                    tracing::error!(error = %err, "failed to copy cropped screenshot to clipboard");
                    return;
                }
                tracing::info!(
                    width = cropped.size.width,
                    height = cropped.size.height,
                    annotations = annotations.len(),
                    crop_ms,
                    total_ms = started.elapsed().as_millis(),
                    "copied composited Retina screenshot to clipboard"
                );
            })
            .detach();
    }

    pub(super) fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.shared_items();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.display.scale_factor;
        let path = default_save_path(&self.settings);
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);

        // Dismiss all overlay windows immediately and write PNG off the main thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(bgra) = source_image.as_bytes(0) else {
                    return;
                };
                let Some(mut cropped) =
                    crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                else {
                    return;
                };
                composite_annotations_hybrid(
                    &mut cropped,
                    PixelFormat::Rgba8,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let _ = text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                if let Err(err) = save_rgba_as_png(&cropped.rgba, cropped.size, &path) {
                    tracing::error!(error = %err, path = %path.display(), "failed to save PNG");
                    return;
                }
                tracing::info!(
                    path = %path.display(),
                    total_ms = started.elapsed().as_millis(),
                    "saved composited screenshot PNG"
                );
            })
            .detach();
    }

    fn close_session(&self, cx: &mut Context<Self>) {
        let registry = self.registry.clone();
        let overlay_ext = Arc::clone(&self.services.overlay);
        cx.defer(move |cx| {
            registry.close_all(overlay_ext.as_ref(), cx);
        });
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Evict any replaced blur-preview textures from Metal's sprite atlas.
        self.flush_retired_images(window);

        let Some(backdrop_image) = self.render_image.clone() else {
            // Window is currently parked off-screen in the reusable overlay pool.
            return div().id("captr-overlay-root").size_full();
        };

        let viewport = window.viewport_size();
        let viewport_w = f64::from(f32::from(viewport.width));
        let viewport_h = f64::from(f32::from(viewport.height));
        let display_w = if viewport_w > 1.0 {
            viewport_w.min(self.display.bounds.width) as f32
        } else {
            self.display.bounds.width as f32
        };
        let display_h = if viewport_h > 1.0 {
            viewport_h.min(self.display.bounds.height) as f32
        } else {
            self.display.bounds.height as f32
        };
        let display_size = LogicalSize::new(f64::from(display_w), f64::from(display_h));

        let display_id = self.display.id;
        let another_display_locked = self
            .registry
            .locked_display()
            .is_some_and(|locked| locked != display_id);
        let is_active_hover = !another_display_locked
            && self.pointer_seen
            && self.registry.is_active_display(display_id);

        let is_selected = self.session.phase() == CapturePhase::Selected
            || matches!(
                self.session.phase(),
                CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. }
            );
        let highlight =
            if is_selected || matches!(self.session.phase(), CapturePhase::DraggingNew { .. }) {
                self.session.active_highlight_rect()
            } else if is_active_hover {
                self.session.hovered_snap()
            } else {
                None
            };
        let show_handles =
            is_selected && self.active_tool == AnnotationTool::Select && !self.ocr_active;

        // Only render the circular pixel loupe on the single monitor currently
        // under the cursor (never on idle secondary displays).
        let surface_theme = self.surface_theme;
        let show_loupe = !another_display_locked
            && ((self.session.phase() == CapturePhase::HoverSnap && is_active_hover)
                || matches!(self.session.phase(), CapturePhase::DraggingNew { .. }));
        let cursor = self.session.cursor();
        let cursor_phys = self.session.cursor_physical();
        let bgra = backdrop_image.as_bytes(0).unwrap_or(&[]);
        let hovered_color = if show_loupe {
            sample_pixel_with_format(bgra, self.frame_size, PixelFormat::Bgra8, cursor_phys)
                .unwrap_or_default()
        } else {
            RgbaColor::default()
        };
        let loupe_img = if show_loupe {
            let cached_hit = self
                .cached_loupe
                .as_ref()
                .filter(|(pt, _)| *pt == cursor_phys)
                .map(|(_, img)| Arc::clone(img));
            if let Some(hit) = cached_hit {
                Some(hit)
            } else {
                let grid = extract_loupe_grid_with_format(
                    bgra,
                    self.frame_size,
                    PixelFormat::Bgra8,
                    cursor_phys,
                    5,
                );
                if grid.is_empty() {
                    None
                } else {
                    let next = build_loupe_render_image(&grid);
                    if let Some((_, old)) =
                        self.cached_loupe.replace((cursor_phys, Arc::clone(&next)))
                    {
                        let _ = window.drop_image(old);
                    }
                    Some(next)
                }
            }
        } else {
            if let Some((_, old)) = self.cached_loupe.take() {
                let _ = window.drop_image(old);
            }
            None
        };

        let all_shapes = Arc::clone(&self.cached_vector_shapes);
        let draft_for_canvas = self
            .draft_shape
            .as_ref()
            .filter(|d| !Self::is_mosaic_or_blur(d))
            .cloned();
        let selected_shape_for_canvas = self
            .selected_annotation
            .and_then(|idx| self.annotations.items().get(idx))
            .cloned();
        let ocr_for_canvas = if self.ocr_active {
            self.ocr_layer.clone()
        } else {
            None
        };

        let active_spotlight_dim = (self.active_tool == AnnotationTool::Spotlight
            && !self.ocr_active)
            .then_some(self.style.spotlight_dim);
        let overlay_canvas = gpui_canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if is_selected && let Some(sel_rect) = highlight {
                    paint_spotlight_cutouts(
                        bounds,
                        sel_rect,
                        &all_shapes,
                        draft_for_canvas.as_ref(),
                        active_spotlight_dim,
                        window,
                    );
                }
                if !all_shapes.is_empty() || draft_for_canvas.is_some() {
                    paint_annotations(bounds, &all_shapes, draft_for_canvas.as_ref(), window);
                }
                paint_dimmed_mask_and_guides(bounds, highlight, is_selected, show_handles, window);
                if let Some(selected_shape) = &selected_shape_for_canvas {
                    paint_selected_annotation_overlay(bounds, selected_shape, window);
                }
                if let Some(ocr) = &ocr_for_canvas {
                    paint_ocr_layer(bounds, ocr, window);
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full();

        let cursor_style = resolve_overlay_cursor(
            self.ocr_active,
            self.session.phase(),
            self.active_tool,
            self.hovered_selection_hit,
            self.annotation_drag.map(|d| d.handle),
            self.hovered_annotation_hit.map(|(_, h)| h),
        );
        let mut root = div()
            .id("captr-overlay-root")
            .track_focus(&self.focus_handle)
            .relative()
            .w(px(display_w))
            .h(px(display_h))
            .overflow_hidden()
            .cursor(cursor_style);
        let paint_backdrop = self.display_backdrop.clone().unwrap_or(backdrop_image);
        root = root
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                img(paint_backdrop)
                    .absolute()
                    .inset_0()
                    .w(px(display_w))
                    .h(px(display_h)),
            );

        if let Some((blur_rect, blur_img)) = &self.blur_preview {
            root = root.child(
                img(blur_img.clone())
                    .absolute()
                    .left(px(blur_rect.x as f32))
                    .top(px(blur_rect.y as f32))
                    .w(px(blur_rect.width as f32))
                    .h(px(blur_rect.height as f32)),
            );
        }

        root = root.child(overlay_canvas);

        // Crisp system-font labels for Numbered step badges and Text annotations.
        for shape in self
            .cached_vector_shapes
            .iter()
            .map(Arc::as_ref)
            .chain(self.draft_shape.as_ref())
        {
            match shape {
                AnnotationShape::Numbered {
                    center,
                    number,
                    color,
                    radius,
                    ..
                } => {
                    let d = (*radius * 2.0) as f32;
                    let font_px = if *number >= 100 {
                        (*radius * 0.86) as f32
                    } else if *number >= 10 {
                        (*radius * 1.04) as f32
                    } else {
                        (*radius * 1.18) as f32
                    };
                    let ink = contrasting_ink(*color);
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(center.x as f32 - *radius as f32))
                            .top(px(center.y as f32 - *radius as f32))
                            .w(px(d))
                            .h(px(d))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(rgba(pack_rgba(ink)))
                            .text_size(px(font_px))
                            .child(number.to_string()),
                    );
                }
                AnnotationShape::Text {
                    position,
                    text,
                    color,
                    font_size,
                } => {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(position.x as f32))
                            .top(px(position.y as f32))
                            .text_color(rgba(pack_rgba(*color)))
                            .text_size(px(*font_size as f32))
                            .whitespace_nowrap()
                            .child(text.clone()),
                    );
                }
                _ => {}
            }
        }

        // Active inline text editing box with GPUI IME input handler, marked-text
        // underline, visible caret, and placeholder.
        if let Some(edit) = &self.active_text_edit {
            let t = strings(self.session_lang);
            let is_empty = edit.text.is_empty();
            let text_col = if is_empty {
                rgba(surface_theme.ink_muted)
            } else {
                rgba(pack_rgba(self.style.color))
            };
            let ime_focus = self.focus_handle.clone();
            let ime_entity = cx.entity();
            let ime_bridge = gpui_canvas(
                |_, _, _| (),
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &ime_focus,
                        ElementInputHandler::new(bounds, ime_entity.clone()),
                        cx,
                    );
                },
            )
            .absolute()
            .inset_0()
            .size_full();

            let mut text_box = div()
                .absolute()
                .left(px(edit.position.x as f32 - 4.0))
                .top(px(edit.position.y as f32 - 3.0))
                .px(px(4.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .bg(rgba(surface_theme.bg))
                .border_1()
                .border_color(rgba(0x38BDF8CC))
                .text_color(text_col)
                .text_size(px(self.style.font_size as f32))
                .whitespace_nowrap()
                .child(ime_bridge);

            if is_empty {
                text_box = text_box.child(t.text_placeholder.to_string());
            } else if let Some(marked) = &edit.marked_range {
                let m_start = marked.start.min(edit.text.len());
                let m_end = marked.end.min(edit.text.len()).max(m_start);
                let prefix = edit.text[..m_start].to_string();
                let composing = edit.text[m_start..m_end].to_string();
                let suffix = edit.text[m_end..].to_string();
                let mut row = div().flex().items_center();
                if !prefix.is_empty() {
                    row = row.child(prefix);
                }
                if !composing.is_empty() {
                    row = row.child(
                        div()
                            .border_b_1()
                            .border_color(rgba(0x38BDF8E6))
                            .child(composing),
                    );
                }
                if !suffix.is_empty() {
                    row = row.child(suffix);
                }
                text_box = text_box.child(row);
            } else {
                let caret = edit.selected_range.end.min(edit.text.len());
                let display_text = format!("{}|{}", &edit.text[..caret], &edit.text[caret..]);
                text_box = text_box.child(display_text);
            }

            root = root.child(text_box);
        }

        let safe_top = self.safe_area_top;
        let safe_area = SafeAreaInsets::top_only(safe_top);

        // Pixel dimension ruler badge with breathing room above top-left handle.
        if let Some(rect) = highlight
            && !rect.is_empty()
        {
            let phys_w = (rect.width * self.display.scale_factor).round() as u32;
            let phys_h = (rect.height * self.display.scale_factor).round() as u32;
            let min_badge_y = (safe_top + 8.0).max(8.0) as f32;
            let badge_y = if rect.y as f32 >= min_badge_y + 28.0 {
                rect.y as f32 - 32.0
            } else {
                (rect.y as f32 + 10.0).max(min_badge_y)
            };
            let badge_x = (rect.x as f32).clamp(8.0, (display_w - 130.0).max(8.0));

            root = root.child(
                div()
                    .absolute()
                    .left(px(badge_x))
                    .top(px(badge_y))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(rgba(surface_theme.bg))
                    .border_1()
                    .border_color(rgba(surface_theme.hairline))
                    .text_color(rgba(surface_theme.ink_primary))
                    .text_xs()
                    .child(format!("{phys_w} × {phys_h} px")),
            );
        }

        // Circular Retina-sharp pixel loupe (LUT-rasterized + texture-evicted)
        // + monospace HEX/coordinate pill while hovering or dragging.
        if let Some(loupe_img) = loupe_img {
            const LOUPE_SIZE: f32 = 110.0;
            const PILL_GAP: f32 = 5.0;
            const WIDGET_W: f64 = 148.0;
            const WIDGET_H: f64 = 110.0 + 5.0 + 24.0;

            let loupe_layout = compute_loupe_layout_with_insets(
                cursor,
                display_size,
                LogicalSize::new(WIDGET_W, WIDGET_H),
                safe_area,
            );

            root = root.child(
                div()
                    .absolute()
                    .left(px(loupe_layout.rect.x as f32))
                    .top(px(loupe_layout.rect.y as f32))
                    .w(px(WIDGET_W as f32))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(PILL_GAP))
                    .child(
                        div()
                            .w(px(LOUPE_SIZE))
                            .h(px(LOUPE_SIZE))
                            .rounded_full()
                            .overflow_hidden()
                            .border_2()
                            .border_color(rgba(0xFFFFFFEB))
                            .shadow(floating_capsule_shadow_for(surface_theme.is_dark))
                            .child(
                                img(loupe_img)
                                    .w(px(LOUPE_SIZE - 4.0))
                                    .h(px(LOUPE_SIZE - 4.0))
                                    .rounded_full(),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(rgba(surface_theme.bg))
                            .border_1()
                            .border_color(rgba(surface_theme.hairline))
                            .shadow(floating_capsule_shadow_for(surface_theme.is_dark))
                            .font_family("Menlo")
                            .text_color(rgba(surface_theme.ink_primary))
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .w(px(9.0))
                                    .h(px(9.0))
                                    .rounded(px(2.0))
                                    .bg(rgba(pack_rgba(hovered_color)))
                                    .border_1()
                                    .border_color(rgba(0xFFFFFF2E)),
                            )
                            .child(format!(
                                "{} ({}, {})",
                                hovered_color.to_hex(),
                                cursor_phys.x,
                                cursor_phys.y
                            )),
                    ),
            );
        }

        // Synchronize isolated inline toolbar entity (skips redraw when unchanged).
        let toolbar_snapshot = if self.session.phase() == CapturePhase::Selected
            && let Some(sel) = self.session.selection()
        {
            let ocr_has_results = self.ocr_layer.as_ref().is_some_and(|l| !l.is_empty());
            let ocr_selected_count = self.ocr_layer.as_ref().map_or(0, |l| l.selected_count());
            let selected_shape = self
                .selected_annotation
                .and_then(|idx| self.annotations.get(idx));
            let selected_shape_tool = selected_shape.map(AnnotationShape::tool_kind);
            let toolbar_style = if self.active_tool == AnnotationTool::Select {
                selected_shape.map_or(self.style, |s| s.overlay_style(self.style))
            } else {
                self.style
            };
            Some(ToolbarSnapshot {
                mode: self.mode,
                recording_options: self.recording_options,
                selection: sel.rect(),
                display_size,
                safe_area,
                active_tool: self.active_tool,
                selected_shape_tool,
                style: toolbar_style,
                can_undo: self.annotations.can_undo(),
                can_redo: self.annotations.can_redo(),
                ocr_active: self.ocr_active,
                ocr_has_results,
                ocr_selected_count,
                toolbar_config: Arc::clone(&self.toolbar_config),
                lang: self.session_lang,
                theme: surface_theme,
                tool_switch_keyboard: self.last_tool_switch_keyboard,
            })
        } else {
            None
        };
        // Update toolbar snapshot silently during parent render (no `cx.notify()`)
        // so GPUI paints the fresh toolbar in this exact frame with zero extra passes.
        self.toolbar_view
            .update(cx, |tb, _| tb.sync_from_parent_render(toolbar_snapshot));
        root = root.child(self.toolbar_view.clone());
        root = root.child(self.toast_view.clone());

        root
    }
}

fn resolve_overlay_cursor(
    ocr_active: bool,
    phase: CapturePhase,
    active_tool: AnnotationTool,
    hovered_hit: SelectionHit,
    dragging_annotation_handle: Option<AnnotationHandle>,
    hovered_annotation_handle: Option<AnnotationHandle>,
) -> CursorStyle {
    if ocr_active {
        return CursorStyle::IBeam;
    }
    if let Some(handle) = dragging_annotation_handle {
        return match handle {
            AnnotationHandle::Body => CursorStyle::ClosedHand,
            AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::Crosshair,
        };
    }
    match phase {
        CapturePhase::HoverSnap | CapturePhase::DraggingNew { .. } => CursorStyle::Crosshair,
        CapturePhase::MovingSelection { .. } => CursorStyle::ClosedHand,
        CapturePhase::ResizingSelection { handle } => resize_handle_cursor(handle),
        CapturePhase::Selected => {
            if active_tool == AnnotationTool::Text {
                CursorStyle::IBeam
            } else if active_tool != AnnotationTool::Select {
                CursorStyle::Crosshair
            } else if let Some(handle) = hovered_annotation_handle {
                match handle {
                    AnnotationHandle::Body => CursorStyle::OpenHand,
                    AnnotationHandle::Start | AnnotationHandle::End => CursorStyle::PointingHand,
                }
            } else {
                match hovered_hit {
                    SelectionHit::Handle(handle) => resize_handle_cursor(handle),
                    SelectionHit::Interior => CursorStyle::OpenHand,
                    SelectionHit::Outside => CursorStyle::Arrow,
                }
            }
        }
    }
}

fn resize_handle_cursor(handle: ResizeHandle) -> CursorStyle {
    match handle {
        ResizeHandle::Top | ResizeHandle::Bottom => CursorStyle::ResizeUpDown,
        ResizeHandle::Left | ResizeHandle::Right => CursorStyle::ResizeLeftRight,
        ResizeHandle::TopLeft | ResizeHandle::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeHandle::TopRight | ResizeHandle::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

pub(crate) fn default_save_path(settings: &SharedSettings) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let filename = format!("Captr-{ts}.png");
    settings.save_directory().join(filename)
}
