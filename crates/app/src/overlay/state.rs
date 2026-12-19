//! Reactive state controller, pointer/keyboard dispatch, annotation editing,
//! OCR orchestration, and RGBA8 export compositing for a single display's
//! capture overlay.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::annotation::{
    AnnotationHandle, AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool,
    MosaicDrawMode, MosaicStyle, ShapeFillMode, simplify_polyline,
};
use apus_core::capture::{CapturePhase, CaptureSessionState, HANDLE_HIT_RADIUS};
use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize, SafeAreaInsets};
use apus_core::image::{
    PixelFormat, RgbaColor, RgbaImageData, bgra_to_rgba_vec, crop_to_rgba, sample_pixel_with_format,
};
use apus_core::ocr::{NormalizedTextBlock, OcrLayerState};
use apus_core::pin::PinState;
use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
use apus_core::selection::{ResizeHandle, SelectionHit};
use apus_core::window::WindowSnapshot;
use apus_platform::{CapturedFrame, PermissionStatus, save_rgba_as_png_with_profile};
use nsh_core::prelude::{
    Cursor, KeyEvent, Owner, Signal, SignalEquals, blocking, signal, signal_with, spawn, timer,
};

use super::blur_preview::{BlurPreviewState, BlurPreviewTexture, composite_annotations_hybrid};
use crate::bridge::{AppBridge, OverlayMode, timestamp_filename};
use crate::i18n::{fmt_copied_hex, fmt_copied_text, resolve_language, strings};

/// Preset annotation color palette matching Apus's monochrome + high-signal accents.
pub const COLOR_PALETTE: &[RgbaColor] = &[
    RgbaColor::new(239, 68, 68, 255),   // Red (#EF4444)
    RgbaColor::new(245, 158, 11, 255),  // Amber (#F59E0B)
    RgbaColor::new(34, 197, 94, 255),   // Green (#22C55E)
    RgbaColor::new(10, 132, 255, 255),  // System Blue (#0A84FF)
    RgbaColor::new(168, 85, 247, 255),  // Purple (#A855F7)
    RgbaColor::new(24, 24, 27, 255),    // Charcoal (#18181B)
    RgbaColor::new(255, 255, 255, 255), // White (#FFFFFF)
];

/// Display format for the pixel loupe color readout (`Shift` cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorFormat {
    /// Uppercase `#RRGGBB`.
    #[default]
    Hex,
    /// `rgb(R, G, B)`.
    Rgb,
    /// `hsl(H, S%, L%)`.
    Hsl,
}

impl ColorFormat {
    /// Cycles `Hex -> Rgb -> Hsl -> Hex`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    /// Formats `color` according to this readout format.
    #[must_use]
    pub fn format(self, color: RgbaColor) -> String {
        match self {
            Self::Hex => color.to_hex(),
            Self::Rgb => color.to_rgb_string(),
            Self::Hsl => format_hsl(color),
        }
    }

    /// Short uppercase format tag shown in the loupe pill.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
        }
    }
}

/// Formats an [`RgbaColor`] as `hsl(H, S%, L%)`.
#[must_use]
pub fn format_hsl(color: RgbaColor) -> String {
    let r = f64::from(color.r) / 255.0;
    let g = f64::from(color.g) / 255.0;
    let b = f64::from(color.b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = (max + min) * 0.5;

    let (h, s) = if delta < 1e-9 {
        (0.0, 0.0)
    } else {
        let s = delta / (1.0 - (2.0 * l - 1.0).abs()).max(1e-9);
        let h_raw = if (max - r).abs() < 1e-9 {
            ((g - b) / delta).rem_euclid(6.0)
        } else if (max - g).abs() < 1e-9 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        (h_raw * 60.0, s)
    };

    format!(
        "hsl({}, {}%, {}%)",
        h.round() as u32 % 360,
        (s * 100.0).round() as u32,
        (l * 100.0).round() as u32
    )
}

/// Converts a [`CapturedFrame`] into tightly packed straight RGBA8 bytes
/// suitable for `nsh_core::element::ImageSrc::rgba`.
///
/// Reuses `PixelFormat::Rgba8` bytes directly without a swizzle pass, and
/// delegates `PixelFormat::Bgra8` conversion to `apus_core`'s parallel
/// swizzle helper.
#[must_use]
pub fn frame_to_rgba_arc(frame: &CapturedFrame) -> Arc<[u8]> {
    match frame.format {
        PixelFormat::Rgba8 => Arc::clone(&frame.pixels),
        PixelFormat::Bgra8 => Arc::from(bgra_to_rgba_vec(&frame.pixels)),
    }
}

/// Visual severity for a floating overlay toast notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    /// Neutral informational status (e.g. "Recognizing text…").
    Info,
    /// Positive confirmation (e.g. "Copied #EF4444").
    Success,
    /// Recoverable error (e.g. "OCR failed").
    Error,
}

/// Floating toast state displayed over the capture overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastState {
    /// Monotonic identifier used to expire only matching toasts.
    pub id: u64,
    /// User-visible message.
    pub message: String,
    /// Visual tone.
    pub kind: ToastKind,
}

/// Active inline text annotation editor state.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveTextEdit {
    /// Display-local top-left anchor of the text annotation.
    pub position: LogicalPoint,
    /// Current UTF-8 text buffer.
    pub text: String,
    /// Text color.
    pub color: RgbaColor,
    /// Font size in logical points.
    pub font_size: f64,
    /// When `Some(idx)`, committing updates the existing `AnnotationShape::Text`
    /// at `idx` rather than pushing a new annotation.
    pub editing_index: Option<usize>,
}

/// In-progress pointer drag on an existing committed annotation.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EditingAnnotationDrag {
    /// Index in [`AnnotationStack`].
    pub index: usize,
    /// Which part of the annotation is being dragged.
    pub handle: AnnotationHandle,
    /// Last pointer position in display-local logical points.
    pub last_point: LogicalPoint,
    /// Whether an undo snapshot has already been recorded for this drag.
    pub snapshotted: bool,
}

/// Status of the in-selection OCR layer.
#[derive(Debug, Clone)]
pub enum OcrUiState {
    /// OCR is inactive.
    Idle,
    /// Vision OCR is running on a background thread.
    Loading,
    /// Vision OCR succeeded and projected text boxes are active.
    Ready(OcrLayerState),
}

/// Cached OCR result keyed by the exact selection rectangle and committed
/// annotations so toggling OCR off and back on reprojects instantaneously.
#[derive(Debug, Clone)]
struct OcrCacheEntry {
    sel_rect: LogicalRect,
    shapes: Vec<AnnotationShape>,
    layer: OcrLayerState,
}

/// Shared reactive controller for one display's capture overlay window.
#[derive(Clone)]
pub struct OverlayController {
    /// Window-root NSH [`Owner`] so tasks spawned from `dynamic` toolbar
    /// callbacks survive toolbar reruns and cancel cleanly when the overlay closes.
    owner: Owner,
    /// Global app bridge (settings, platform services, cross-window actions).
    pub bridge: AppBridge,
    /// Screenshot vs. Screen Recording region selection mode.
    pub mode: OverlayMode,
    /// Target display metadata (bounds, scale factor, primary flag).
    pub display: DisplayInfo,
    /// Frozen physical pixel dimensions of `rgba_backdrop`.
    pub pixel_size: PhysicalSize,
    /// Frozen straight RGBA8 backdrop pixels (`pixel_size.width * pixel_size.height * 4`).
    pub rgba_backdrop: Arc<[u8]>,
    /// Z-order desktop window snapshot taken before showing the overlay.
    pub windows: Arc<WindowSnapshot>,
    /// Pure-Rust selection & Smart Snap state machine.
    pub session: Signal<CaptureSessionState>,
    /// Whether the pointer is currently inside this display's overlay window.
    pub pointer_inside: Signal<bool>,
    /// Active pixel loupe color format (`Hex`, `Rgb`, `Hsl`).
    pub color_format: Signal<ColorFormat>,
    /// Active inline annotation tool (`Select` when none).
    pub active_tool: Signal<AnnotationTool>,
    /// Current annotation style (color, stroke width, fill mode, mosaic options).
    pub style: Signal<AnnotationStyle>,
    /// Committed annotations with bounded undo/redo history.
    pub annotations: Signal<AnnotationStack>,
    /// Live preview of the annotation currently being drawn by pointer drag.
    pub draft_shape: Signal<Option<AnnotationShape>>,
    /// Index of the currently selected committed annotation (for moving/deleting).
    pub selected_annotation: Signal<Option<usize>>,
    /// Active drag editing a committed annotation's body or endpoint handle.
    pub editing_drag: Signal<Option<EditingAnnotationDrag>>,
    /// Active inline text annotation editor, if open.
    pub text_edit: Signal<Option<ActiveTextEdit>>,
    /// In-selection OCR layer state.
    pub ocr: Signal<OcrUiState>,
    /// Cached OCR layer keyed by selection + annotations.
    cached_ocr: Signal<Option<OcrCacheEntry>>,
    /// Monotonic generation counter invalidating cancelled or superseded OCR runs.
    ocr_seq: Arc<AtomicU64>,
    /// Live GPU/CPU-composited Mosaic & Gaussian Blur preview texture.
    pub blur_preview: Signal<Option<BlurPreviewTexture>>,
    /// Coalescing state for background blur preview updates.
    pub(crate) blur_state: Arc<Mutex<BlurPreviewState>>,
    /// Recording configuration shown when `mode == OverlayMode::Record`.
    pub recording_options: Signal<RecordingOptions>,
    /// Floating status toast notification.
    pub toast: Signal<Option<ToastState>>,
    /// Monotonic counter for toast auto-dismissal.
    toast_seq: Arc<AtomicU64>,
    /// Last timestamp an Accessibility UI-element hit-test ran (throttled to ~25Hz).
    last_ax_probe: Arc<std::sync::Mutex<Option<Instant>>>,
    /// Cached UI-element Smart Snap rectangle from the latest Accessibility probe.
    cached_ax_rect: Signal<Option<LogicalRect>>,
}

impl OverlayController {
    /// Creates a new controller for a single captured display frame.
    #[must_use]
    pub fn new(
        bridge: AppBridge,
        mode: OverlayMode,
        frame: &CapturedFrame,
        windows: Arc<WindowSnapshot>,
    ) -> Self {
        let display = frame.display;
        let pixel_size = frame.size;
        let rgba_backdrop = frame_to_rgba_arc(frame);
        let settings = bridge.settings.get_untracked();
        let mut style = settings.annotation_style;
        // Default blur/mosaic mode to rectangular box selection (`Area`) rather
        // than freehand brush (`Brush`) when opening a capture session.
        style.mosaic_draw_mode = MosaicDrawMode::Area;

        Self {
            owner: Owner::current(),
            bridge,
            mode,
            display,
            pixel_size,
            rgba_backdrop,
            windows,
            session: signal_with(CaptureSessionState::new(display), SignalEquals::Never),
            pointer_inside: signal(false),
            color_format: signal(ColorFormat::Hex),
            active_tool: signal(AnnotationTool::Select),
            style: signal(style),
            annotations: signal_with(AnnotationStack::new(), SignalEquals::Never),
            draft_shape: signal(None),
            selected_annotation: signal(None),
            editing_drag: signal(None),
            text_edit: signal(None),
            ocr: signal_with(OcrUiState::Idle, SignalEquals::Never),
            cached_ocr: signal_with(None, SignalEquals::Never),
            ocr_seq: Arc::new(AtomicU64::new(0)),
            blur_preview: signal(None),
            blur_state: Arc::new(Mutex::new(BlurPreviewState::default())),
            recording_options: signal(RecordingOptions::default()),
            toast: signal(None),
            toast_seq: Arc::new(AtomicU64::new(1)),
            last_ax_probe: Arc::new(std::sync::Mutex::new(None)),
            cached_ax_rect: signal(None),
        }
    }

    /// Spawns an overlay-scoped async task under the window-root [`Owner`].
    pub(crate) fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    /// Shows a floating toast message that auto-dismisses after `duration_ms`
    /// (unless `duration_ms == 0`, which keeps it visible until replaced).
    pub fn show_toast(&self, message: impl Into<String>, kind: ToastKind, duration_ms: u64) {
        let id = self.toast_seq.fetch_add(1, Ordering::Relaxed);
        self.toast.set(Some(ToastState {
            id,
            message: message.into(),
            kind,
        }));
        if duration_ms > 0 {
            let toast_sig = self.toast;
            self.spawn_in_window(async move {
                timer(Duration::from_millis(duration_ms)).await;
                toast_sig.update(|slot| {
                    if slot.as_ref().is_some_and(|t| t.id == id) {
                        *slot = None;
                    }
                });
            });
        }
    }

    /// Clears any visible toast.
    pub fn clear_toast(&self) {
        self.toast.set(None);
    }

    /// Samples the frozen backdrop color under the current cursor position.
    #[must_use]
    pub fn cursor_color(&self) -> Option<RgbaColor> {
        let phys = self.session.get_untracked().cursor_physical();
        sample_pixel_with_format(
            &self.rgba_backdrop,
            self.pixel_size,
            PixelFormat::Rgba8,
            phys,
        )
    }

    /// Cycles the loupe color format (`HEX -> RGB -> HSL`) and flashes a subtle toast.
    pub fn cycle_color_format(&self) {
        let next = self.color_format.get_untracked().next();
        self.color_format.set(next);
    }

    /// Returns `true` when another display currently owns the multi-display
    /// selection/annotation lock.
    #[must_use]
    pub fn is_locked_elsewhere(&self) -> bool {
        self.bridge
            .locked_display
            .get_untracked()
            .is_some_and(|id| id != self.display.id)
    }

    /// Copies the sampled color under the cursor in the active format to the clipboard.
    pub fn copy_cursor_color(&self) {
        let Some(color) = self.cursor_color() else {
            return;
        };
        let formatted = self.color_format.get_untracked().format(color);
        self.bridge.copy_text(formatted.clone());
        let lang = resolve_language(self.bridge.settings.get_untracked().language);
        self.show_toast(fmt_copied_hex(lang, &formatted), ToastKind::Success, 1600);
    }

    /// Activates or toggles off an annotation tool.
    pub fn select_tool(&self, tool: AnnotationTool) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        // Exit OCR when switching tools (including `v` back to Select).
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle) {
            self.cancel_ocr();
        }
        let current = self.active_tool.get_untracked();
        if tool == AnnotationTool::Select || current == tool {
            self.active_tool.set(AnnotationTool::Select);
        } else {
            self.active_tool.set(tool);
        }
        self.draft_shape.set(None);
        self.selected_annotation.set(None);
        self.editing_drag.set(None);
    }

    fn persist_annotation_style(&self) {
        let style = self.style.get_untracked();
        let _ = self
            .bridge
            .update_settings_without_shortcut_resync(|cfg| cfg.annotation_style = style);
    }

    /// Updates the active annotation color (and updates the selected annotation if one is selected).
    pub fn set_color(&self, color: RgbaColor) {
        self.style.update(|s| s.color = color);
        self.persist_annotation_style();
        if let Some(idx) = self.selected_annotation.get_untracked() {
            self.annotations.update(|stack| {
                stack.snapshot_for_edit();
                if let Some(shape) = stack.get_mut(idx) {
                    shape.set_color(color);
                }
            });
        }
        if self.text_edit.get_untracked().is_some() {
            self.text_edit.update(|slot| {
                if let Some(edit) = slot {
                    edit.color = color;
                }
            });
        }
    }

    /// Updates the stroke width / brush size / font size preset (`0` = S, `1` = M, `2` = L).
    pub fn set_size_preset(&self, preset: u8) {
        let (stroke, hl, font, block, brush) = match preset {
            0 => (2.0, 10.0, 14.0, 10_u32, 11.0),
            1 => (3.0, 16.0, 18.0, 14_u32, 16.0),
            _ => (5.0, 24.0, 26.0, 20_u32, 24.0),
        };
        self.style.update(|s| {
            s.stroke_width = stroke;
            s.highlighter_width = hl;
            s.font_size = font;
            s.mosaic_block_size = block;
            s.brush_radius = brush;
        });
        self.persist_annotation_style();
        let mut updated_blur = false;
        if let Some(idx) = self.selected_annotation.get_untracked() {
            self.annotations.update(|stack| {
                stack.snapshot_for_edit();
                if let Some(shape) = stack.get_mut(idx) {
                    let _ = shape.set_stroke_width(stroke);
                    let _ = shape.set_highlighter_width(hl);
                    let _ = shape.set_font_size(font);
                    match shape {
                        AnnotationShape::Mosaic { block_size, .. } => {
                            *block_size = block;
                            updated_blur = true;
                        }
                        AnnotationShape::BlurRect { blur_radius, .. } => {
                            *blur_radius = block;
                            updated_blur = true;
                        }
                        AnnotationShape::MosaicBrush {
                            block_size, radius, ..
                        } => {
                            *block_size = block;
                            *radius = brush;
                            updated_blur = true;
                        }
                        AnnotationShape::BlurBrush { radius, .. } => {
                            *radius = brush;
                            updated_blur = true;
                        }
                        _ => {}
                    }
                }
            });
        }
        if updated_blur {
            self.refresh_blur_preview(true);
        }
        if self.text_edit.get_untracked().is_some() {
            self.text_edit.update(|slot| {
                if let Some(edit) = slot {
                    edit.font_size = font;
                }
            });
        }
    }

    /// Updates closed-shape fill mode (`Rectangle`, `Ellipse`) and applies it
    /// to any currently selected committed shape.
    pub fn set_fill_mode(&self, mode: ShapeFillMode) {
        self.style.update(|s| s.fill_mode = mode);
        self.persist_annotation_style();
        if let Some(idx) = self.selected_annotation.get_untracked() {
            self.annotations.update(|stack| {
                stack.snapshot_for_edit();
                if let Some(shape) = stack.get_mut(idx) {
                    let _ = shape.set_fill_mode(mode);
                }
            });
        }
    }

    /// Returns a clone of the currently selected committed annotation, if any.
    #[must_use]
    pub fn selected_shape(&self) -> Option<AnnotationShape> {
        let idx = self.selected_annotation.get()?;
        let stack = self.annotations.get();
        stack.get(idx).cloned()
    }

    /// Returns the [`AnnotationTool`] corresponding to the currently selected
    /// committed annotation, if any.
    #[must_use]
    pub fn selected_shape_tool(&self) -> Option<AnnotationTool> {
        let idx = self.selected_annotation.get()?;
        let stack = self.annotations.get();
        stack.get(idx).map(AnnotationShape::tool_kind)
    }

    /// Returns display-appropriate safe-area insets (macOS menu bar / notch at
    /// the top and Dock margin at the bottom on the primary display).
    #[must_use]
    pub const fn safe_area_insets(&self) -> SafeAreaInsets {
        if self.display.is_primary {
            SafeAreaInsets {
                top: 38.0,
                bottom: 12.0,
                left: 0.0,
                right: 0.0,
            }
        } else {
            SafeAreaInsets::top_only(28.0)
        }
    }

    /// Computes the reactive [`Cursor`] appropriate for the current pointer
    /// position, capture phase, active tool, OCR state, and hovered handles.
    #[must_use]
    pub fn active_cursor(&self) -> Cursor {
        if self
            .bridge
            .locked_display
            .get()
            .is_some_and(|id| id != self.display.id)
        {
            return Cursor::Default;
        }
        if self.text_edit.get().is_some() {
            return Cursor::Text;
        }

        let session = self.session.get();
        let cursor = session.cursor();

        if let OcrUiState::Ready(ref layer) = self.ocr.get() {
            if layer.hovered_index().is_some() {
                return Cursor::Text;
            }
            if session
                .selection()
                .is_some_and(|sel| sel.rect().contains_point(cursor))
            {
                return Cursor::Text;
            }
            return Cursor::Crosshair;
        }

        if let Some(drag) = self.editing_drag.get() {
            return match drag.handle {
                AnnotationHandle::Body => Cursor::Grabbing,
                AnnotationHandle::Start | AnnotationHandle::End => Cursor::Crosshair,
            };
        }

        match session.phase() {
            CapturePhase::HoverSnap | CapturePhase::DraggingNew { .. } => Cursor::Crosshair,
            CapturePhase::MovingSelection { .. } => Cursor::Grabbing,
            CapturePhase::ResizingSelection { handle } => resize_handle_cursor(handle),
            CapturePhase::Selected => {
                let active_tool = self.active_tool.get();
                if active_tool == AnnotationTool::Text {
                    return Cursor::Text;
                }
                if active_tool != AnnotationTool::Select {
                    return Cursor::Crosshair;
                }
                let stack = self.annotations.get();
                if let Some((_, handle)) = stack.hit_test(cursor, 6.0) {
                    return match handle {
                        AnnotationHandle::Body => Cursor::Grab,
                        AnnotationHandle::Start | AnnotationHandle::End => Cursor::Pointer,
                    };
                }
                if let Some(sel) = session.selection() {
                    match sel.hit_test(cursor, HANDLE_HIT_RADIUS) {
                        SelectionHit::Handle(handle) => resize_handle_cursor(handle),
                        SelectionHit::Interior => Cursor::Move,
                        SelectionHit::Outside => Cursor::Crosshair,
                    }
                } else {
                    Cursor::Crosshair
                }
            }
        }
    }

    /// Updates mosaic effect style (`Pixelate` vs `GaussianBlur`).
    pub fn set_mosaic_style(&self, mosaic_style: MosaicStyle) {
        self.style.update(|s| s.mosaic_style = mosaic_style);
        self.persist_annotation_style();
    }

    /// Updates mosaic draw mode (`Area` vs `Brush`).
    pub fn set_mosaic_draw_mode(&self, draw_mode: MosaicDrawMode) {
        self.style.update(|s| s.mosaic_draw_mode = draw_mode);
        self.persist_annotation_style();
    }

    /// Updates spotlight background dim opacity (`0.35`, `0.55`, `0.75`).
    pub fn set_spotlight_dim(&self, dim: f64) {
        self.style.update(|s| s.spotlight_dim = dim);
        self.persist_annotation_style();
        self.annotations.update(|stack| {
            stack.set_all_spotlight_dim(dim);
        });
    }

    /// Undoes the last annotation action.
    pub fn undo(&self) {
        self.selected_annotation.set(None);
        self.draft_shape.set(None);
        self.annotations.update(|stack| {
            stack.undo();
        });
        self.refresh_blur_preview(true);
    }

    /// Redoes the last undone annotation action.
    pub fn redo(&self) {
        self.selected_annotation.set(None);
        self.draft_shape.set(None);
        self.annotations.update(|stack| {
            stack.redo();
        });
        self.refresh_blur_preview(true);
    }

    /// Deletes the currently selected committed annotation, if any.
    pub fn delete_selected_annotation(&self) -> bool {
        let Some(idx) = self.selected_annotation.get_untracked() else {
            return false;
        };
        self.selected_annotation.set(None);
        let mut removed = false;
        self.annotations.update(|stack| {
            removed = stack.remove(idx).is_some();
        });
        if removed {
            self.refresh_blur_preview(true);
        }
        removed
    }

    /// Commits the active inline text editor into the annotation stack.
    pub fn commit_text_edit(&self) {
        let Some(edit) = self.text_edit.get_untracked() else {
            return;
        };
        self.text_edit.set(None);
        let trimmed = edit.text.trim_end();
        if trimmed.is_empty() {
            if let Some(idx) = edit.editing_index {
                self.annotations.update(|stack| {
                    let _ = stack.remove(idx);
                });
            }
            return;
        }
        let shape = AnnotationShape::Text {
            position: edit.position,
            text: trimmed.to_string(),
            color: edit.color,
            font_size: edit.font_size,
        };
        if let Some(idx) = edit.editing_index {
            self.annotations.update(|stack| {
                stack.snapshot_for_edit();
                if let Some(slot) = stack.get_mut(idx) {
                    *slot = shape;
                }
            });
        } else {
            self.annotations.update(|stack| {
                stack.push(shape);
            });
        }
    }

    /// Cancels the active inline text editor without committing changes.
    pub fn cancel_text_edit(&self) {
        self.text_edit.set(None);
    }

    /// Updates the active inline text editor's text buffer.
    pub fn set_text_edit_value(&self, value: String) {
        self.text_edit.update(|slot| {
            if let Some(edit) = slot {
                edit.text = value;
            }
        });
    }

    /// Handles pointer movement in display-local logical coordinates.
    pub fn on_pointer_move(&self, pt: LogicalPoint) {
        if self.is_locked_elsewhere() {
            if self.pointer_inside.get_untracked() {
                self.pointer_inside.set(false);
            }
            return;
        }
        self.pointer_inside.set(true);

        // 1. Active OCR layer drag or hover.
        if let OcrUiState::Ready(_) = self.ocr.get_untracked() {
            let mut changed = false;
            self.ocr.update(|state| {
                if let OcrUiState::Ready(layer) = state {
                    changed = layer.on_pointer_move(pt);
                }
            });
            self.session.update(|s| {
                // Keep cursor updated even while in OCR mode.
                s.on_pointer_move(pt, &self.windows, Some(std::process::id() as i32), None);
            });
            let _ = changed;
            return;
        }

        // 2. Dragging an existing committed annotation or endpoint handle.
        if let Some(mut drag) = self.editing_drag.get_untracked() {
            let dx = pt.x - drag.last_point.x;
            let dy = pt.y - drag.last_point.y;
            self.annotations.update(|stack| {
                if !drag.snapshotted {
                    stack.snapshot_for_edit();
                    drag.snapshotted = true;
                }
                if let Some(shape) = stack.get_mut(drag.index) {
                    match drag.handle {
                        AnnotationHandle::Body => shape.translate(dx, dy),
                        AnnotationHandle::Start | AnnotationHandle::End => {
                            let _ = shape.set_endpoint(drag.handle, pt);
                        }
                    }
                }
            });
            drag.last_point = pt;
            self.editing_drag.set(Some(drag));
            self.refresh_blur_preview(false);
            return;
        }

        // 3. Drawing a new annotation draft.
        if self.draft_shape.get_untracked().is_some() {
            self.update_draft_shape(pt);
            self.refresh_blur_preview(false);
            return;
        }

        // 4. Selection / Smart Snap state machine.
        let phase = self.session.get_untracked().phase();
        let ax_override = if phase == CapturePhase::HoverSnap {
            self.maybe_probe_ui_element(pt);
            self.cached_ax_rect.get_untracked()
        } else {
            None
        };
        let self_pid = Some(std::process::id() as i32);
        self.session.update(|s| {
            s.on_pointer_move(pt, &self.windows, self_pid, ax_override);
        });
    }

    /// Handles primary mouse press in display-local logical coordinates.
    pub fn on_pointer_down(&self, pt: LogicalPoint) {
        if self.is_locked_elsewhere() {
            return;
        }
        self.pointer_inside.set(true);

        // Commit any open text editor when clicking outside it.
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
            return;
        }

        // 1. OCR layer interaction when active inside selection.
        if let OcrUiState::Ready(_) = self.ocr.get_untracked() {
            if let Some(sel) = self.session.get_untracked().selection()
                && sel.rect().contains_point(pt)
            {
                self.ocr.update(|state| {
                    if let OcrUiState::Ready(layer) = state {
                        layer.on_pointer_down(pt);
                    }
                });
                return;
            }
            self.cancel_ocr();
        } else if matches!(self.ocr.get_untracked(), OcrUiState::Loading) {
            self.cancel_ocr();
        }

        let phase = self.session.get_untracked().phase();
        let tool = self.active_tool.get_untracked();

        // 2. When a selection exists and an annotation tool is active (in Screenshot mode),
        //    start drawing or editing annotations inside the selection.
        if self.mode == OverlayMode::Screenshot
            && phase == CapturePhase::Selected
            && let Some(sel) = self.session.get_untracked().selection()
        {
            if tool == AnnotationTool::Select {
                // Allow clicking an existing annotation to select/move it.
                let hit = self.annotations.get_untracked().hit_test(pt, 6.0);
                if let Some((idx, handle)) = hit {
                    self.selected_annotation.set(Some(idx));
                    self.editing_drag.set(Some(EditingAnnotationDrag {
                        index: idx,
                        handle,
                        last_point: pt,
                        snapshotted: false,
                    }));
                    return;
                }
                self.selected_annotation.set(None);
            } else if sel.rect().contains_point(pt) {
                if tool == AnnotationTool::Text {
                    // Check if clicking an existing Text annotation to re-edit it.
                    let existing = self.annotations.get_untracked().hit_test(pt, 6.0);
                    if let Some((idx, _)) = existing
                        && let Some(AnnotationShape::Text {
                            position,
                            text,
                            color,
                            font_size,
                        }) = self.annotations.get_untracked().get(idx).cloned()
                    {
                        self.text_edit.set(Some(ActiveTextEdit {
                            position,
                            text,
                            color,
                            font_size,
                            editing_index: Some(idx),
                        }));
                        return;
                    }
                    let style = self.style.get_untracked();
                    self.text_edit.set(Some(ActiveTextEdit {
                        position: pt,
                        text: String::new(),
                        color: style.color,
                        font_size: style.font_size,
                        editing_index: None,
                    }));
                    return;
                }
                self.start_draft_shape(tool, pt);
                return;
            }
        }

        // 3. Default: selection / Smart Snap press.
        self.selected_annotation.set(None);
        self.session.update(|s| s.on_pointer_down(pt));
        if self.session.get_untracked().phase() != CapturePhase::HoverSnap {
            self.bridge.locked_display.set(Some(self.display.id));
        }
    }

    /// Handles primary mouse release in display-local logical coordinates.
    pub fn on_pointer_up(&self, pt: LogicalPoint) {
        if self.is_locked_elsewhere() {
            return;
        }
        if self.text_edit.get_untracked().is_some() {
            return;
        }
        // 1. OCR layer pointer up.
        if let OcrUiState::Ready(_) = self.ocr.get_untracked() {
            let mut consumed = false;
            self.ocr.update(|state| {
                if let OcrUiState::Ready(layer) = state {
                    consumed = layer.on_pointer_up(pt);
                }
            });
            if consumed {
                return;
            }
        }

        // 2. Finish dragging an existing annotation.
        if self.editing_drag.get_untracked().is_some() {
            self.editing_drag.set(None);
            self.refresh_blur_preview(true);
            return;
        }

        // 3. Commit in-progress draft annotation.
        if let Some(draft) = self.draft_shape.get_untracked() {
            self.draft_shape.set(None);
            if let Some(finalized) = finalize_draft_shape(draft) {
                self.annotations.update(|stack| stack.push(finalized));
            }
            self.refresh_blur_preview(true);
            return;
        }

        // 4. Selection / Smart Snap release.
        self.session.update(|s| s.on_pointer_up(pt));
        let next_phase = self.session.get_untracked().phase();
        if next_phase == CapturePhase::Selected {
            self.bridge.locked_display.set(Some(self.display.id));
        } else if next_phase == CapturePhase::HoverSnap
            && self.bridge.locked_display.get_untracked() == Some(self.display.id)
        {
            self.bridge.locked_display.set(None);
        }
        self.refresh_blur_preview(true);
    }

    /// Cancels the capture overlay on right-click while still hovering in `HoverSnap`.
    pub fn on_right_click(&self) {
        if self.is_locked_elsewhere() {
            return;
        }
        if self.session.get_untracked().phase() == CapturePhase::HoverSnap {
            self.bridge.close_overlay();
        }
    }

    /// Re-opens inline text editing when double-clicking an existing `Text`
    /// annotation in Select mode.
    pub fn on_double_click(&self, pt: LogicalPoint) {
        if self.is_locked_elsewhere()
            || self.mode != OverlayMode::Screenshot
            || self.session.get_untracked().phase() != CapturePhase::Selected
            || self.active_tool.get_untracked() != AnnotationTool::Select
            || !matches!(self.ocr.get_untracked(), OcrUiState::Idle)
            || self.text_edit.get_untracked().is_some()
        {
            return;
        }
        let hit = self.annotations.get_untracked().hit_test(pt, 6.0);
        if let Some((idx, _)) = hit
            && let Some(AnnotationShape::Text {
                position,
                text,
                color,
                font_size,
            }) = self.annotations.get_untracked().get(idx).cloned()
        {
            self.selected_annotation.set(None);
            self.editing_drag.set(None);
            self.draft_shape.set(None);
            self.style.update(|s| {
                s.color = color;
                s.font_size = font_size;
            });
            self.text_edit.set(Some(ActiveTextEdit {
                position,
                text,
                color,
                font_size,
                editing_index: Some(idx),
            }));
        }
    }

    /// Handles pointer leaving this display window.
    pub fn on_mouse_leave(&self) {
        self.pointer_inside.set(false);
    }

    /// Handles raw modifier-key transitions not covered by NSH `on_key` bindings
    /// (specifically bare `Shift` cycling the pixel loupe color format).
    pub fn on_key_down(&self, event: &KeyEvent) {
        if self.text_edit.get_untracked().is_some() || self.is_locked_elsewhere() {
            return;
        }
        if event.key.as_ref() == "Shift"
            && !event.repeat
            && self.session.get_untracked().selection().is_none()
        {
            self.cycle_color_format();
        }
    }

    /// Handles `Enter` / `Return` across Record, OCR, and Screenshot modes.
    pub fn handle_enter(&self) {
        if self.is_locked_elsewhere() {
            return;
        }
        if self.mode == OverlayMode::Record {
            self.start_recording();
        } else if matches!(self.ocr.get_untracked(), OcrUiState::Ready(_)) {
            self.copy_ocr_text_with_close(true);
        } else {
            self.copy_to_clipboard();
        }
    }

    /// Handles `Cmd+C` across OCR, Screenshot selection, and Hover color-pick modes.
    pub fn handle_cmd_c(&self) {
        if self.is_locked_elsewhere() {
            return;
        }
        if matches!(self.ocr.get_untracked(), OcrUiState::Ready(_)) {
            self.copy_ocr_text_with_close(false);
        } else if self.session.get_untracked().selection().is_some() {
            self.copy_to_clipboard();
        } else {
            self.copy_cursor_color();
        }
    }

    /// Handles `Cmd+A` in OCR mode to select all recognized text boxes.
    pub fn handle_cmd_a(&self) {
        if self.is_locked_elsewhere() {
            return;
        }
        if matches!(self.ocr.get_untracked(), OcrUiState::Ready(_)) {
            self.ocr.update(|state| {
                if let OcrUiState::Ready(layer) = state {
                    layer.select_all();
                }
            });
        }
    }

    /// Dispatches a single-key shortcut (`v`, `g`, `c`, `p`, `o`, tool keys).
    pub fn handle_single_key_shortcut(&self, key: &str) {
        if self.is_locked_elsewhere() {
            return;
        }
        let has_sel = self.session.get_untracked().selection().is_some();
        match key.to_ascii_lowercase().as_str() {
            "c" if !has_sel => self.copy_cursor_color(),
            "v" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Select);
            }
            "g" if has_sel && self.mode == OverlayMode::Screenshot => self.start_scroll(),
            "p" if has_sel && self.mode == OverlayMode::Screenshot => self.spawn_pin(),
            "o" if has_sel && self.mode == OverlayMode::Screenshot => self.trigger_ocr(),
            "r" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Rectangle);
            }
            "e" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Ellipse);
            }
            "l" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Line);
            }
            "a" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Arrow);
            }
            "d" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Pen);
            }
            "h" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Highlighter);
            }
            "m" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Mosaic);
            }
            "n" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Numbered);
            }
            "t" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Text);
            }
            "s" if has_sel && self.mode == OverlayMode::Screenshot => {
                self.select_tool(AnnotationTool::Spotlight);
            }
            _ => {}
        }
    }

    /// Layered Escape behavior:
    /// 1. Cancel active text edit
    /// 2. Exit OCR layer
    /// 3. Deactivate active annotation tool (return to Select)
    /// 4. Close the overlay session
    pub fn handle_escape(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.cancel_text_edit();
            return;
        }
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle) {
            self.cancel_ocr();
            return;
        }
        if self.active_tool.get_untracked() != AnnotationTool::Select {
            self.active_tool.set(AnnotationTool::Select);
            self.draft_shape.set(None);
            return;
        }
        self.bridge.close_overlay();
    }

    fn start_draft_shape(&self, tool: AnnotationTool, pt: LogicalPoint) {
        let style = self.style.get_untracked();
        let next_num = self.annotations.get_untracked().next_number();
        let draft = match tool {
            AnnotationTool::Rectangle => AnnotationShape::Rectangle {
                rect: LogicalRect::new(pt.x, pt.y, 0.0, 0.0),
                color: style.color,
                stroke_width: style.stroke_width,
                fill_mode: style.fill_mode,
            },
            AnnotationTool::Ellipse => AnnotationShape::Ellipse {
                rect: LogicalRect::new(pt.x, pt.y, 0.0, 0.0),
                color: style.color,
                stroke_width: style.stroke_width,
                fill_mode: style.fill_mode,
            },
            AnnotationTool::Line => AnnotationShape::Line {
                start: pt,
                end: pt,
                color: style.color,
                stroke_width: style.stroke_width,
            },
            AnnotationTool::Arrow => AnnotationShape::Arrow {
                start: pt,
                end: pt,
                color: style.color,
                stroke_width: style.stroke_width,
            },
            AnnotationTool::Pen => AnnotationShape::Freehand {
                points: vec![pt],
                color: style.color,
                stroke_width: style.stroke_width,
            },
            AnnotationTool::Highlighter => AnnotationShape::Highlighter {
                points: vec![pt],
                color: style.color,
                stroke_width: style.highlighter_width,
            },
            AnnotationTool::Numbered => AnnotationShape::Numbered {
                center: pt,
                target: None,
                number: next_num,
                color: style.color,
                radius: if style.stroke_width < 2.5 {
                    11.0
                } else if style.stroke_width < 4.5 {
                    13.0
                } else {
                    16.0
                },
            },
            AnnotationTool::Mosaic => match (style.mosaic_style, style.mosaic_draw_mode) {
                (MosaicStyle::Pixelate, MosaicDrawMode::Area) => AnnotationShape::Mosaic {
                    rect: LogicalRect::new(pt.x, pt.y, 0.0, 0.0),
                    block_size: style.mosaic_block_size,
                },
                (MosaicStyle::Pixelate, MosaicDrawMode::Brush) => AnnotationShape::MosaicBrush {
                    points: vec![pt],
                    block_size: style.mosaic_block_size,
                    radius: style.brush_radius,
                },
                (MosaicStyle::GaussianBlur, MosaicDrawMode::Area) => AnnotationShape::BlurRect {
                    rect: LogicalRect::new(pt.x, pt.y, 0.0, 0.0),
                    blur_radius: style.mosaic_block_size,
                },
                (MosaicStyle::GaussianBlur, MosaicDrawMode::Brush) => AnnotationShape::BlurBrush {
                    points: vec![pt],
                    radius: style.brush_radius,
                },
            },
            AnnotationTool::Spotlight => AnnotationShape::Spotlight {
                rect: LogicalRect::new(pt.x, pt.y, 0.0, 0.0),
                dim_opacity: style.spotlight_dim,
            },
            AnnotationTool::Select | AnnotationTool::Text => return,
        };
        self.draft_shape.set(Some(draft));
    }

    fn update_draft_shape(&self, pt: LogicalPoint) {
        self.draft_shape.update(|slot| {
            let Some(shape) = slot else {
                return;
            };
            match shape {
                AnnotationShape::Rectangle { rect, .. }
                | AnnotationShape::Ellipse { rect, .. }
                | AnnotationShape::Mosaic { rect, .. }
                | AnnotationShape::BlurRect { rect, .. }
                | AnnotationShape::Spotlight { rect, .. } => {
                    let origin = LogicalPoint::new(rect.x, rect.y);
                    // Preserve original press anchor when dragging left/up by storing
                    // signed width/height during draft, normalized on finalize.
                    rect.width = pt.x - origin.x;
                    rect.height = pt.y - origin.y;
                }
                AnnotationShape::Line { end, .. } | AnnotationShape::Arrow { end, .. } => {
                    *end = pt;
                }
                AnnotationShape::Freehand { points, .. }
                | AnnotationShape::Highlighter { points, .. }
                | AnnotationShape::MosaicBrush { points, .. }
                | AnnotationShape::BlurBrush { points, .. } => {
                    let should_push = points.last().is_none_or(|last| {
                        let dx = pt.x - last.x;
                        let dy = pt.y - last.y;
                        dx * dx + dy * dy >= 4.0
                    });
                    if should_push {
                        points.push(pt);
                    }
                }
                AnnotationShape::Numbered { center, target, .. } => {
                    let dx = pt.x - center.x;
                    let dy = pt.y - center.y;
                    if dx * dx + dy * dy >= 196.0 {
                        *target = Some(pt);
                    } else {
                        *target = None;
                    }
                }
                AnnotationShape::Text { .. } => {}
            }
        });
    }

    /// Probes `services.ui_elements` (opt-in Accessibility Smart Snap) throttled
    /// to ~25Hz off-thread when enabled in settings and permitted.
    fn maybe_probe_ui_element(&self, local_pt: LogicalPoint) {
        let settings = self.bridge.settings.get_untracked();
        if !settings.ui_element_snap {
            self.cached_ax_rect.set(None);
            return;
        }
        let Some(services) = self.bridge.services.clone() else {
            return;
        };
        if services.permissions.accessibility_status() != PermissionStatus::Granted {
            self.cached_ax_rect.set(None);
            return;
        }
        let should_probe = match self.last_ax_probe.lock() {
            Ok(mut guard) => {
                let now = Instant::now();
                if guard.is_none_or(|prev| now.duration_since(prev) >= Duration::from_millis(40)) {
                    *guard = Some(now);
                    true
                } else {
                    false
                }
            }
            Err(_) => false,
        };
        if !should_probe {
            return;
        }

        let display = self.display;
        let global_pt =
            LogicalPoint::new(display.bounds.x + local_pt.x, display.bounds.y + local_pt.y);
        let self_pid = Some(std::process::id() as i32);
        let target_pid = self
            .windows
            .hit_test(local_pt, &display, self_pid)
            .map(|w| w.owner_pid);
        let cached_sig = self.cached_ax_rect;

        self.spawn_in_window(async move {
            let res =
                blocking(move || services.ui_elements.hit_test_element(global_pt, target_pid))
                    .await;
            if let Ok(Ok(Some(global_rect))) = res {
                let local_rect = LogicalRect::new(
                    global_rect.x - display.bounds.x,
                    global_rect.y - display.bounds.y,
                    global_rect.width,
                    global_rect.height,
                );
                cached_sig.set(Some(local_rect));
            } else {
                cached_sig.set(None);
            }
        });
    }

    /// Crops the selected region at physical Retina resolution and composites
    /// all committed annotations (vector, mosaic, blur, and native text).
    #[must_use]
    pub fn build_exported_rgba(&self) -> Option<RgbaImageData> {
        let session = self.session.get_untracked();
        let sel = session.selection()?;
        let phys_rect = session.selection_physical_rect()?;
        let mut cropped = crop_to_rgba(
            &self.rgba_backdrop,
            self.pixel_size,
            PixelFormat::Rgba8,
            phys_rect,
        )?;
        let shapes = self.annotations.get_untracked().shared_items();
        if !shapes.is_empty() {
            let origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
            composite_annotations_hybrid(
                &mut cropped,
                PixelFormat::Rgba8,
                origin,
                self.display.scale_factor,
                &shapes,
            );
            if let Some(services) = &self.bridge.services {
                let _ = services.text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    origin,
                    self.display.scale_factor,
                    &shapes,
                );
            }
        }
        Some(cropped)
    }

    /// Copies the composited selection image to the clipboard and closes the overlay.
    pub fn copy_to_clipboard(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let scale = self.display.scale_factor;
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let res = blocking(move || {
                bridge_task.copy_rgba_image_with_scale(
                    img.size.width,
                    img.size.height,
                    &img.rgba,
                    scale,
                )
            })
            .await;
            if let Ok(Err(err)) = res {
                tracing::error!(error = %err, "failed to copy screenshot to clipboard");
            }
        });
    }

    /// Auto-saves the composited selection directly to the configured save
    /// directory (`Cmd+S` / Save button) and closes the overlay.
    pub fn save_png(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let _ = self.bridge.save_rgba_auto_png_with_scale(
            "Apus",
            img.size,
            self.display.scale_factor,
            Arc::from(img.rgba),
        );
        self.bridge.close_overlay();
    }

    /// Prompts for a PNG destination via the Save As dialog (`Shift+Cmd+S`)
    /// and writes the composited selection off-thread.
    pub fn save_png_as(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let scale = self.display.scale_factor;
        let default_name = timestamp_filename("Apus", "png");
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let chosen: Option<PathBuf> = match bridge_task
                .prompt_save_file(&default_name, "PNG Image", &["png"])
                .await
            {
                Ok(Some(path)) => Some(path),
                Ok(None) => None,
                Err(_) => Some(
                    bridge_task
                        .shared_settings
                        .save_directory()
                        .join(&default_name),
                ),
            };
            if let Some(path) = chosen {
                let color_profile = bridge_task.shared_settings.snapshot().color_profile;
                let res = blocking(move || {
                    save_rgba_as_png_with_profile(&img.rgba, img.size, scale, color_profile, &path)
                })
                .await;
                if let Ok(Err(err)) = res {
                    tracing::error!(error = %err, "failed to save PNG screenshot");
                }
            }
        });
    }

    /// Pins the composited selection as a floating Smart Pin window and closes the overlay.
    pub fn spawn_pin(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(sel) = self.session.get_untracked().selection() else {
            return;
        };
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let global_origin = LogicalPoint::new(
            self.display.bounds.x + sel.rect().x,
            self.display.bounds.y + sel.rect().y,
        );
        let pin_state = PinState::new(apus_core::coords::LogicalSize::new(
            sel.rect().width,
            sel.rect().height,
        ));
        let rgba: Arc<[u8]> = Arc::from(img.rgba);
        let scale = self.display.scale_factor;
        self.bridge.close_overlay();
        let _ = self
            .bridge
            .open_pin_with_scale(rgba, img.size, global_origin, pin_state, scale);
    }

    /// Transitions the active selection into Scroll Capture mode, seeding the
    /// stitcher at t=0 with the cropped RGBA8 selection frame.
    pub fn start_scroll(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let session = self.session.get_untracked();
        let Some(sel) = session.selection() else {
            return;
        };
        let seed_frame = session.selection_physical_rect().and_then(|phys_rect| {
            crop_to_rgba(
                &self.rgba_backdrop,
                self.pixel_size,
                PixelFormat::Rgba8,
                phys_rect,
            )
        });
        let _ = self
            .bridge
            .start_scroll_with_seed(self.display, sel.rect(), seed_frame);
    }

    /// Transitions the active selection into Screen Recording mode.
    pub fn start_recording(&self) {
        let Some(sel) = self.session.get_untracked().selection() else {
            return;
        };
        let options = self.recording_options.get_untracked();
        self.bridge.locked_display.set(None);
        let _ = self
            .bridge
            .start_recording_with_options(self.display, sel.rect(), options);
    }

    /// Cancels any active or in-flight OCR session and invalidates pending callbacks.
    pub fn cancel_ocr(&self) {
        self.ocr_seq.fetch_add(1, Ordering::AcqRel);
        if matches!(self.ocr.get_untracked(), OcrUiState::Loading) {
            self.clear_toast();
        }
        self.ocr.set(OcrUiState::Idle);
    }

    /// Runs offline Apple Vision OCR on the selected region off-thread and
    /// activates the interactive in-selection OCR text layer.
    pub fn trigger_ocr(&self) {
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle) {
            self.cancel_ocr();
            return;
        }
        let session = self.session.get_untracked();
        let Some(sel) = session.selection() else {
            return;
        };
        let Some(phys_rect) = session.selection_physical_rect() else {
            return;
        };
        let Some(services) = self.bridge.services.clone() else {
            return;
        };

        let sel_rect = sel.rect();
        let shapes = self.annotations.get_untracked().shared_items();

        // Reuse cached OCR results instantaneously when selection and annotations
        // are unchanged since the last recognition.
        if let Some(cached) = self.cached_ocr.get_untracked()
            && cached.sel_rect == sel_rect
            && cached.shapes.as_slice() == shapes.as_slice()
        {
            let mut layer = cached.layer;
            layer.clear_selection();
            self.active_tool.set(AnnotationTool::Select);
            self.clear_toast();
            self.ocr.set(OcrUiState::Ready(layer));
            return;
        }

        let my_seq = self.ocr_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let lang = resolve_language(self.bridge.settings.get_untracked().language);
        let s = strings(lang);
        self.active_tool.set(AnnotationTool::Select);
        self.ocr.set(OcrUiState::Loading);
        self.show_toast(s.toast_recognizing, ToastKind::Info, 0);

        let ocr_sig = self.ocr;
        let cache_sig = self.cached_ocr;
        let ctrl = self.clone();
        let backdrop = Arc::clone(&self.rgba_backdrop);
        let pixel_size = self.pixel_size;
        let scale_factor = self.display.scale_factor;
        let shapes_for_cache = shapes.to_vec();

        self.spawn_in_window(async move {
            let started = Instant::now();
            let result = blocking(move || {
                let Some(mut cropped) =
                    crop_to_rgba(&backdrop, pixel_size, PixelFormat::Rgba8, phys_rect)
                else {
                    return Ok(Vec::new());
                };
                if !shapes.is_empty() {
                    let origin = LogicalPoint::new(sel_rect.x, sel_rect.y);
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        origin,
                        scale_factor,
                        &shapes,
                    );
                    let _ = services.text_rasterizer.composite_text_annotations(
                        &mut cropped,
                        origin,
                        scale_factor,
                        &shapes,
                    );
                }
                services.ocr.recognize_rgba(&cropped.rgba, cropped.size)
            })
            .await;

            if ctrl.ocr_seq.load(Ordering::Acquire) != my_seq
                || !matches!(ocr_sig.get_untracked(), OcrUiState::Loading)
            {
                return;
            }
            match result {
                Ok(Ok(blocks)) => {
                    let normalized: Vec<NormalizedTextBlock> = blocks
                        .into_iter()
                        .map(|b| NormalizedTextBlock {
                            text: b.text,
                            normalized_bounds: b.normalized_bounds,
                            confidence: b.confidence,
                        })
                        .collect();
                    let layer = OcrLayerState::from_blocks(&normalized, sel_rect);
                    let elapsed_ms = started.elapsed().as_millis();
                    if layer.is_empty() {
                        ocr_sig.set(OcrUiState::Idle);
                        ctrl.show_toast(s.toast_no_text, ToastKind::Info, 1800);
                    } else {
                        tracing::info!(
                            blocks = layer.len(),
                            elapsed_ms,
                            "in-selection Vision OCR complete"
                        );
                        cache_sig.set(Some(OcrCacheEntry {
                            sel_rect,
                            shapes: shapes_for_cache,
                            layer: layer.clone(),
                        }));
                        ctrl.clear_toast();
                        ocr_sig.set(OcrUiState::Ready(layer));
                    }
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "OCR recognition failed");
                    ocr_sig.set(OcrUiState::Idle);
                    ctrl.show_toast(s.toast_ocr_failed, ToastKind::Error, 2200);
                }
                Err(err) => {
                    tracing::error!(error = %err, "OCR background task failed");
                    ocr_sig.set(OcrUiState::Idle);
                    ctrl.show_toast(s.toast_ocr_failed, ToastKind::Error, 2200);
                }
            }
        });
    }

    /// Copies the selected (or all) recognized OCR text to the clipboard.
    ///
    /// When all OCR boxes are selected before copying, clears the selection
    /// afterwards so the user doesn't remain stuck in select-all state.
    pub fn copy_ocr_text(&self) {
        self.copy_ocr_text_with_close(false);
    }

    /// Copies the selected (or all) recognized OCR text to the clipboard,
    /// optionally closing the overlay (`Enter`/`Return`).
    pub fn copy_ocr_text_with_close(&self, close_after: bool) {
        if let OcrUiState::Ready(layer) = self.ocr.get_untracked() {
            let text = layer.copy_text();
            if !text.is_empty() {
                let all_selected = !layer.is_empty() && layer.selected_count() == layer.len();
                let count = if layer.has_selection() {
                    layer.selected_count()
                } else {
                    layer.len()
                };
                self.bridge.copy_text(text);
                if all_selected {
                    let mut updated = layer;
                    updated.clear_selection();
                    self.ocr.set(OcrUiState::Ready(updated));
                }
                if close_after {
                    self.bridge.close_overlay();
                } else {
                    let lang = resolve_language(self.bridge.settings.get_untracked().language);
                    self.show_toast(fmt_copied_text(lang, count), ToastKind::Success, 1600);
                }
            }
        }
    }

    /// Recording setup toggles.
    pub fn set_recording_format(&self, format: RecordingFormat) {
        self.recording_options.update(|opt| opt.set_format(format));
    }

    /// Toggles H.264 / HEVC codec for MP4 recordings.
    pub fn toggle_recording_codec(&self) {
        self.recording_options.update(|opt| {
            opt.codec = match opt.codec {
                VideoCodec::H264 => VideoCodec::Hevc,
                VideoCodec::Hevc => VideoCodec::H264,
            };
        });
    }

    /// Toggles frame rate (`30/60` for MP4, `10/15` for GIF).
    pub fn toggle_recording_fps(&self) {
        self.recording_options.update(|opt| {
            opt.fps = match opt.format {
                RecordingFormat::Mp4 => {
                    if opt.fps >= 60 {
                        30
                    } else {
                        60
                    }
                }
                RecordingFormat::Gif => {
                    if opt.fps >= 15 {
                        10
                    } else {
                        15
                    }
                }
            };
        });
    }

    /// Toggles system audio capture.
    pub fn toggle_recording_system_audio(&self) {
        self.recording_options.update(|opt| {
            opt.audio.capture_system_audio = !opt.audio.capture_system_audio;
        });
    }

    /// Toggles microphone capture, requesting macOS Microphone permission if needed.
    pub fn toggle_recording_mic(&self) {
        if self
            .recording_options
            .get_untracked()
            .audio
            .capture_microphone
        {
            self.recording_options.update(|opt| {
                opt.audio.capture_microphone = false;
            });
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.microphone_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.audio.capture_microphone = true;
                });
            } else {
                tracing::info!(
                    "microphone permission not granted; closing overlay to request access"
                );
                self.bridge.close_overlay();
                self.bridge.spawn_detached(async move {
                    let _ = blocking(move || services.permissions.request_microphone()).await;
                });
            }
        }
    }

    /// Toggles click ripple highlight overlay during recording.
    pub fn toggle_recording_click_highlight(&self) {
        self.recording_options.update(|opt| {
            opt.show_click_highlight = !opt.show_click_highlight;
        });
    }

    /// Toggles keystroke HUD during recording, requesting Accessibility permission if needed.
    pub fn toggle_recording_keystrokes(&self) {
        if self.recording_options.get_untracked().show_keystrokes {
            self.recording_options.update(|opt| {
                opt.show_keystrokes = false;
            });
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.accessibility_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.show_keystrokes = true;
                });
            } else {
                tracing::info!(
                    "accessibility permission not granted; closing overlay to request access"
                );
                self.bridge.close_overlay();
                self.bridge.spawn_detached(async move {
                    let _ = blocking(move || services.permissions.request_accessibility()).await;
                });
            }
        }
    }
}

/// Normalizes a draft [`AnnotationShape`] (handling negative drag widths/heights
/// and RDP polyline simplification) and drops degenerate zero-size drafts.
#[must_use]
pub fn finalize_draft_shape(shape: AnnotationShape) -> Option<AnnotationShape> {
    match shape {
        AnnotationShape::Rectangle {
            rect,
            color,
            stroke_width,
            fill_mode,
        } => {
            let norm = normalize_signed_rect(rect);
            (norm.width >= 3.0 && norm.height >= 3.0).then_some(AnnotationShape::Rectangle {
                rect: norm,
                color,
                stroke_width,
                fill_mode,
            })
        }
        AnnotationShape::Ellipse {
            rect,
            color,
            stroke_width,
            fill_mode,
        } => {
            let norm = normalize_signed_rect(rect);
            (norm.width >= 3.0 && norm.height >= 3.0).then_some(AnnotationShape::Ellipse {
                rect: norm,
                color,
                stroke_width,
                fill_mode,
            })
        }
        AnnotationShape::Mosaic { rect, block_size } => {
            let norm = normalize_signed_rect(rect);
            (norm.width >= 4.0 && norm.height >= 4.0).then_some(AnnotationShape::Mosaic {
                rect: norm,
                block_size,
            })
        }
        AnnotationShape::BlurRect { rect, blur_radius } => {
            let norm = normalize_signed_rect(rect);
            (norm.width >= 4.0 && norm.height >= 4.0).then_some(AnnotationShape::BlurRect {
                rect: norm,
                blur_radius,
            })
        }
        AnnotationShape::Spotlight { rect, dim_opacity } => {
            let norm = normalize_signed_rect(rect);
            (norm.width >= 6.0 && norm.height >= 6.0).then_some(AnnotationShape::Spotlight {
                rect: norm,
                dim_opacity,
            })
        }
        AnnotationShape::Line {
            start,
            end,
            color,
            stroke_width,
        } => {
            let len = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
            (len >= 3.0).then_some(AnnotationShape::Line {
                start,
                end,
                color,
                stroke_width,
            })
        }
        AnnotationShape::Arrow {
            start,
            end,
            color,
            stroke_width,
        } => {
            let len = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
            (len >= 4.0).then_some(AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            })
        }
        AnnotationShape::Freehand {
            points,
            color,
            stroke_width,
        } => (points.len() >= 2).then(|| AnnotationShape::Freehand {
            points: simplify_polyline(&points, 0.75),
            color,
            stroke_width,
        }),
        AnnotationShape::Highlighter {
            points,
            color,
            stroke_width,
        } => (points.len() >= 2).then(|| AnnotationShape::Highlighter {
            points: simplify_polyline(&points, 0.75),
            color,
            stroke_width,
        }),
        AnnotationShape::MosaicBrush {
            points,
            block_size,
            radius,
        } => (!points.is_empty()).then(|| AnnotationShape::MosaicBrush {
            points: simplify_polyline(&points, 1.0),
            block_size,
            radius,
        }),
        AnnotationShape::BlurBrush { points, radius } => {
            (!points.is_empty()).then(|| AnnotationShape::BlurBrush {
                points: simplify_polyline(&points, 1.0),
                radius,
            })
        }
        other => Some(other),
    }
}

/// Maps a selection [`ResizeHandle`] to its corresponding NSH directional
/// resize [`Cursor`].
#[must_use]
pub const fn resize_handle_cursor(handle: ResizeHandle) -> Cursor {
    match handle {
        ResizeHandle::Top | ResizeHandle::Bottom => Cursor::NsResize,
        ResizeHandle::Left | ResizeHandle::Right => Cursor::EwResize,
        ResizeHandle::TopLeft | ResizeHandle::BottomRight => Cursor::NwseResize,
        ResizeHandle::TopRight | ResizeHandle::BottomLeft => Cursor::NeswResize,
    }
}

/// Normalizes a rectangle whose `width` or `height` may be negative during a
/// live drag.
#[must_use]
pub fn normalize_signed_rect(rect: LogicalRect) -> LogicalRect {
    let x = if rect.width < 0.0 {
        rect.x + rect.width
    } else {
        rect.x
    };
    let y = if rect.height < 0.0 {
        rect.y + rect.height
    } else {
        rect.y
    };
    LogicalRect::new(x, y, rect.width.abs(), rect.height.abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::coords::LogicalRect;

    #[test]
    fn bgra_swizzle_produces_exact_rgba_bytes() {
        let display = DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 2.0, 1.0),
            scale_factor: 1.0,
            is_primary: true,
        };
        // Two pixels in BGRA8: (B=10, G=20, R=30, A=255), (B=100, G=150, R=200, A=128)
        let frame = CapturedFrame::from_bgra(
            display,
            PhysicalSize::new(2, 1),
            vec![10, 20, 30, 255, 100, 150, 200, 128],
        );
        let rgba = frame_to_rgba_arc(&frame);
        assert_eq!(&*rgba, &[30, 20, 10, 255, 200, 150, 100, 128]);
    }

    #[test]
    fn color_format_cycles_and_formats_hsl() {
        let red = RgbaColor::new(255, 0, 0, 255);
        assert_eq!(ColorFormat::Hex.format(red), "#FF0000");
        assert_eq!(ColorFormat::Rgb.format(red), "rgb(255, 0, 0)");
        assert_eq!(ColorFormat::Hsl.format(red), "hsl(0, 100%, 50%)");
        assert_eq!(ColorFormat::Hex.next(), ColorFormat::Rgb);
        assert_eq!(ColorFormat::Rgb.next(), ColorFormat::Hsl);
        assert_eq!(ColorFormat::Hsl.next(), ColorFormat::Hex);
    }

    #[test]
    fn finalize_draft_normalizes_negative_drag_rect() {
        let draft = AnnotationShape::Rectangle {
            rect: LogicalRect::new(100.0, 100.0, -40.0, -25.0),
            color: RgbaColor::new(255, 0, 0, 255),
            stroke_width: 2.0,
            fill_mode: ShapeFillMode::None,
        };
        let finalized = finalize_draft_shape(draft).expect("non-empty rect");
        assert_eq!(
            finalized,
            AnnotationShape::Rectangle {
                rect: LogicalRect::new(60.0, 75.0, 40.0, 25.0),
                color: RgbaColor::new(255, 0, 0, 255),
                stroke_width: 2.0,
                fill_mode: ShapeFillMode::None,
            }
        );
    }

    #[test]
    fn new_overlay_defaults_mosaic_draw_mode_to_area_and_copy_clears_select_all()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::settings::AppSettings;
        use apus_core::window::WindowSnapshot;
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, ParentElement, Scope, Styled, px, text,
            view,
        };
        use nsh_engine::EngineConfig;
        use nsh_testing::Headless;

        struct OcrCopyHarness;

        impl Component for OcrCopyHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let mut settings = AppSettings::default();
                settings.annotation_style.mosaic_style = MosaicStyle::GaussianBlur;
                settings.annotation_style.mosaic_draw_mode = MosaicDrawMode::Brush;

                let display = DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 400.0, 300.0),
                    scale_factor: 1.0,
                    is_primary: true,
                };
                let frame = CapturedFrame::from_bgra(
                    display,
                    PhysicalSize::new(400, 300),
                    vec![255_u8; 400 * 300 * 4],
                );

                let bridge = AppBridge::headless(settings);
                let ctrl = OverlayController::new(
                    bridge,
                    OverlayMode::Screenshot,
                    &frame,
                    Arc::new(WindowSnapshot::default()),
                );

                assert_eq!(
                    ctrl.style.get_untracked().mosaic_draw_mode,
                    MosaicDrawMode::Area
                );
                assert_eq!(
                    ctrl.style.get_untracked().mosaic_style,
                    MosaicStyle::GaussianBlur
                );

                let blocks = vec![
                    NormalizedTextBlock {
                        text: "Line 1".to_string(),
                        normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.2),
                        confidence: 0.99,
                    },
                    NormalizedTextBlock {
                        text: "Line 2".to_string(),
                        normalized_bounds: LogicalRect::new(0.1, 0.4, 0.4, 0.2),
                        confidence: 0.98,
                    },
                ];
                let mut layer =
                    OcrLayerState::from_blocks(&blocks, LogicalRect::new(0.0, 0.0, 200.0, 100.0));
                layer.select_all();
                assert_eq!(layer.selected_count(), 2);
                ctrl.ocr.set(OcrUiState::Ready(layer));

                ctrl.copy_ocr_text();
                match ctrl.ocr.get_untracked() {
                    OcrUiState::Ready(after) => assert_eq!(after.selected_count(), 0),
                    other => panic!("expected OCR Ready state, got {other:?}"),
                }
                view()
                    .test_id("ocr-copy-harness-ok")
                    .w(px(64.0))
                    .h(px(24.0))
                    .child(text("ok"))
            }
        }

        let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
            OcrCopyHarness,
        >()))?;
        app.wait_for("id:ocr-copy-harness-ok")?;
        Ok(())
    }

    #[test]
    fn rgba8_frame_skips_bgra_swizzle_and_preserves_bytes() {
        let display = DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 2.0, 1.0),
            scale_factor: 1.0,
            is_primary: true,
        };
        let frame = CapturedFrame::from_rgba(
            display,
            PhysicalSize::new(2, 1),
            vec![30, 20, 10, 255, 200, 150, 100, 128],
        );
        let rgba = frame_to_rgba_arc(&frame);
        assert_eq!(&*rgba, &[30, 20, 10, 255, 200, 150, 100, 128]);
    }

    #[test]
    fn multi_display_lock_and_size_presets_work_headless() -> Result<(), Box<dyn std::error::Error>>
    {
        use apus_core::settings::AppSettings;
        use apus_core::window::WindowInfo;
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, ParentElement, Scope, Styled, px, text,
            view,
        };
        use nsh_engine::EngineConfig;
        use nsh_testing::Headless;

        struct MultiDisplayHarness;

        impl Component for MultiDisplayHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let d1 = DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 800.0, 600.0),
                    scale_factor: 2.0,
                    is_primary: true,
                };
                let d2 = DisplayInfo {
                    id: 2,
                    bounds: LogicalRect::new(800.0, 0.0, 800.0, 600.0),
                    scale_factor: 1.0,
                    is_primary: false,
                };
                let f1 = CapturedFrame::from_rgba(
                    d1,
                    PhysicalSize::new(1600, 1200),
                    vec![255_u8; 1600 * 1200 * 4],
                );
                let f2 = CapturedFrame::from_rgba(
                    d2,
                    PhysicalSize::new(800, 600),
                    vec![255_u8; 800 * 600 * 4],
                );
                let windows = Arc::new(WindowSnapshot::new(vec![
                    WindowInfo {
                        id: 1,
                        owner_pid: 42,
                        owner_name: "Finder".to_string(),
                        title: "D1".to_string(),
                        bounds: LogicalRect::new(40.0, 40.0, 200.0, 150.0),
                        layer: 0,
                        is_on_screen: true,
                    },
                    WindowInfo {
                        id: 2,
                        owner_pid: 43,
                        owner_name: "Terminal".to_string(),
                        title: "D2".to_string(),
                        bounds: LogicalRect::new(850.0, 40.0, 200.0, 150.0),
                        layer: 0,
                        is_on_screen: true,
                    },
                ]));

                let bridge = AppBridge::headless(AppSettings::default());
                let c1 = OverlayController::new(
                    bridge.clone(),
                    OverlayMode::Screenshot,
                    &f1,
                    Arc::clone(&windows),
                );
                let c2 =
                    OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &f2, windows);

                // Select on display 1 -> locks display 1 and suppresses display 2 hover/cursor.
                c1.on_pointer_move(LogicalPoint::new(100.0, 100.0));
                c1.on_pointer_down(LogicalPoint::new(100.0, 100.0));
                c1.on_pointer_up(LogicalPoint::new(100.0, 100.0));
                assert_eq!(bridge.locked_display.get_untracked(), Some(1));
                assert!(c2.is_locked_elsewhere());

                c2.on_pointer_move(LogicalPoint::new(100.0, 100.0));
                assert!(!c2.pointer_inside.get_untracked());
                assert_eq!(c2.active_cursor(), Cursor::Default);
                assert_eq!(c2.session.get_untracked().hovered_snap(), None);
                assert_eq!(c2.session.get_untracked().phase(), CapturePhase::HoverSnap);

                // Size presets align with 10/14/20 Mosaic & 11/16/24 Brush tiers.
                c1.set_size_preset(0);
                assert_eq!(c1.style.get_untracked().mosaic_block_size, 10);
                assert_eq!(c1.style.get_untracked().brush_radius, 11.0);
                c1.set_size_preset(1);
                assert_eq!(c1.style.get_untracked().mosaic_block_size, 14);
                assert_eq!(c1.style.get_untracked().brush_radius, 16.0);
                c1.set_size_preset(2);
                assert_eq!(c1.style.get_untracked().mosaic_block_size, 20);
                assert_eq!(c1.style.get_untracked().brush_radius, 24.0);

                view()
                    .test_id("multi-display-ok")
                    .w(px(64.0))
                    .h(px(24.0))
                    .child(text("ok"))
            }
        }

        let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
            MultiDisplayHarness,
        >()))?;
        app.wait_for("id:multi-display-ok")?;
        Ok(())
    }
}
