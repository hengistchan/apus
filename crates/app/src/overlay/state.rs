//! Reactive state controller, pointer/keyboard dispatch, annotation editing,
//! OCR orchestration, and RGBA8 export compositing for a single display's
//! capture overlay.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::annotation::{
    AnnotationHandle, AnnotationShape, AnnotationStack, AnnotationStyle, AnnotationTool,
    MosaicDrawMode, MosaicStyle, ShapeFillMode, nudge_shape,
};
use apus_core::capture::{CapturePhase, CaptureSessionState, HANDLE_HIT_RADIUS};
use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize, SafeAreaInsets};
use apus_core::image::{PixelFormat, RgbaColor, sample_pixel_with_format};
use apus_core::ocr::{DetectedBarcode, OcrLayerState};
use apus_core::recording::RecordingOptions;
use apus_core::selection::SelectionHit;
use apus_core::window::WindowSnapshot;
use apus_platform::CapturedFrame;
use nsh_core::prelude::{Cursor, Owner, Signal, SignalEquals, signal, signal_with, spawn, timer};

use super::blur_preview::{BlurPreviewLayer, BlurPreviewState, BlurPreviewTexture};
use crate::bridge::{AppBridge, OverlayMode};
use crate::i18n::fmt_copied_hex;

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

pub use super::color::{ColorFormat, format_hsl, frame_to_rgba_arc};
pub use super::pointer::{finalize_draft_shape, normalize_signed_rect, resize_handle_cursor};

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
pub(super) struct OcrCacheEntry {
    pub(super) sel_rect: LogicalRect,
    pub(super) shapes: Vec<AnnotationShape>,
    pub(super) layer: OcrLayerState,
    pub(super) barcodes: Vec<DetectedBarcode>,
}

/// Shared reactive controller for one display's capture overlay window.
#[derive(Clone)]
pub struct OverlayController {
    /// Window-root NSH [`Owner`] so tasks spawned from `dynamic` toolbar
    /// callbacks survive toolbar reruns and cancel cleanly when the overlay closes.
    pub(super) owner: Owner,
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
    pub(super) session: Signal<CaptureSessionState>,
    /// Whether the pointer is currently inside this display's overlay window.
    pub(super) pointer_inside: Signal<bool>,
    /// Active pixel loupe color format (`Hex`, `Rgb`, `Hsl`).
    pub(super) color_format: Signal<ColorFormat>,
    /// Active inline annotation tool (`Select` when none).
    pub(super) active_tool: Signal<AnnotationTool>,
    /// Current annotation style (color, stroke width, fill mode, mosaic options).
    pub(super) style: Signal<AnnotationStyle>,
    /// Committed annotations with bounded undo/redo history.
    pub(super) annotations: Signal<AnnotationStack>,
    /// Live preview of the annotation currently being drawn by pointer drag.
    pub(super) draft_shape: Signal<Option<AnnotationShape>>,
    /// Index of the currently selected committed annotation (for moving/deleting).
    pub(super) selected_annotation: Signal<Option<usize>>,
    /// Active drag editing a committed annotation's body or endpoint handle.
    pub(super) editing_drag: Signal<Option<EditingAnnotationDrag>>,
    /// Active inline text annotation editor, if open.
    pub(super) text_edit: Signal<Option<ActiveTextEdit>>,
    /// In-selection OCR layer state.
    pub(super) ocr: Signal<OcrUiState>,
    /// Detected QR codes / barcodes from the latest Vision scan.
    pub(super) barcodes: Signal<Vec<DetectedBarcode>>,
    /// Cached OCR layer keyed by selection + annotations.
    pub(super) cached_ocr: Signal<Option<OcrCacheEntry>>,
    /// Monotonic generation counter invalidating cancelled or superseded OCR runs.
    pub(super) ocr_seq: Arc<AtomicU64>,
    /// Whether the `Shift` modifier is currently held (used for constrained shapes).
    pub(super) shift_held: Signal<bool>,
    /// Last raw pointer position recorded while dragging a draft annotation.
    pub(super) draft_last_point: Arc<Mutex<Option<LogicalPoint>>>,
    /// Cached persistent layers for disjoint committed Mosaic / Blur clusters.
    pub(super) blur_committed_layers: Signal<Vec<BlurPreviewLayer>>,
    /// Live GPU/CPU-composited Mosaic & Gaussian Blur preview texture for the active draft cluster.
    pub(super) blur_preview: Signal<Option<BlurPreviewTexture>>,
    /// Coalescing state for background blur preview updates.
    pub(super) blur_state: Arc<Mutex<BlurPreviewState>>,
    /// Recording configuration shown when `mode == OverlayMode::Record`.
    pub(super) recording_options: Signal<RecordingOptions>,
    /// Floating status toast notification.
    pub(super) toast: Signal<Option<ToastState>>,
    /// Monotonic counter for toast auto-dismissal.
    toast_seq: Arc<AtomicU64>,
    /// Last nudge target annotation index and timestamp used to coalesce rapid
    /// arrow-key undo snapshots within `NUDGE_COALESCE_WINDOW`.
    pub(super) last_nudge: Arc<Mutex<Option<(usize, Instant)>>>,
    /// Last timestamp an Accessibility UI-element hit-test ran (throttled to ~25Hz).
    pub(super) last_ax_probe: Arc<std::sync::Mutex<Option<Instant>>>,
    /// Cached UI-element Smart Snap rectangle from the latest Accessibility probe.
    pub(super) cached_ax_rect: Signal<Option<LogicalRect>>,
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
        let settings = bridge.settings_signal().get_untracked();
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
            barcodes: signal(Vec::new()),
            cached_ocr: signal_with(None, SignalEquals::Never),
            ocr_seq: Arc::new(AtomicU64::new(0)),
            shift_held: signal(false),
            draft_last_point: Arc::new(Mutex::new(None)),
            blur_committed_layers: signal(Vec::new()),
            blur_preview: signal(None),
            blur_state: Arc::new(Mutex::new(BlurPreviewState::default())),
            recording_options: signal(settings.recording_options),
            toast: signal(None),
            toast_seq: Arc::new(AtomicU64::new(1)),
            last_nudge: Arc::new(Mutex::new(None)),
            last_ax_probe: Arc::new(std::sync::Mutex::new(None)),
            cached_ax_rect: signal(None),
        }
    }

    /// Spawns an overlay-scoped async task under the window-root [`Owner`].
    pub(crate) fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        if !self.owner.is_live() {
            return;
        }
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
            .locked_display_signal()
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
        let lang = self.bridge.current_language();
        self.show_toast(fmt_copied_hex(lang, &formatted), ToastKind::Success, 1600);
    }

    /// Clears any cached draft pointer coordinate.
    pub(super) fn clear_draft_last_point(&self) {
        if let Ok(mut guard) = self.draft_last_point.lock() {
            *guard = None;
        }
    }

    /// Breaks arrow-key nudge undo coalescing so the next nudge starts a fresh
    /// undo snapshot.
    pub(super) fn reset_nudge_coalesce(&self) {
        if let Ok(mut guard) = self.last_nudge.lock() {
            *guard = None;
        }
    }

    /// Persists the current [`RecordingOptions`] back into app settings.
    pub(super) fn persist_recording_options(&self) {
        let options = self.recording_options.get_untracked();
        let _ = self
            .bridge
            .update_settings_without_shortcut_resync(|cfg| cfg.recording_options = options);
    }

    /// Activates or toggles off an annotation tool.
    pub fn select_tool(&self, tool: AnnotationTool) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        // Exit OCR when switching tools (including `v` back to Select).
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle)
            || !self.barcodes.get_untracked().is_empty()
        {
            self.cancel_ocr();
        }
        let current = self.active_tool.get_untracked();
        if tool == AnnotationTool::Select || current == tool {
            self.active_tool.set(AnnotationTool::Select);
        } else {
            self.active_tool.set(tool);
        }
        self.draft_shape.set(None);
        self.clear_draft_last_point();
        self.reset_nudge_coalesce();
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
            self.reset_nudge_coalesce();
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
            self.reset_nudge_coalesce();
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
            self.reset_nudge_coalesce();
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
            .locked_display_signal()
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
        self.clear_draft_last_point();
        self.reset_nudge_coalesce();
        self.annotations.update(|stack| {
            stack.undo();
        });
        self.refresh_blur_preview(true);
    }

    /// Redoes the last undone annotation action.
    pub fn redo(&self) {
        self.selected_annotation.set(None);
        self.draft_shape.set(None);
        self.clear_draft_last_point();
        self.reset_nudge_coalesce();
        self.annotations.update(|stack| {
            stack.redo();
        });
        self.refresh_blur_preview(true);
    }

    /// Moves or resizes the locked selection when no annotation is selected.
    pub fn nudge_or_resize_selection(&self, dx: f64, dy: f64, resize: bool) -> bool {
        if self.is_locked_elsewhere() || self.text_edit.get_untracked().is_some() {
            return false;
        }
        if self.selected_annotation.get_untracked().is_some() {
            return false;
        }
        let mut moved = false;
        self.session.update(|session| {
            moved = if resize {
                session.resize_selection_by(dx, dy)
            } else {
                session.nudge_selection(dx, dy)
            };
        });
        moved
    }

    /// Nudges the currently selected committed annotation by `(dx, dy)` logical
    /// points, coalescing undo snapshots for rapid nudges on the same
    /// annotation index within `400ms`.
    pub fn nudge_selected_annotation(&self, dx: f64, dy: f64) -> bool {
        const NUDGE_COALESCE_WINDOW: Duration = Duration::from_millis(400);

        if self.is_locked_elsewhere() || self.text_edit.get_untracked().is_some() {
            return false;
        }
        let Some(idx) = self.selected_annotation.get_untracked() else {
            return false;
        };
        let now = Instant::now();
        let should_snapshot = match self.last_nudge.lock() {
            Ok(mut guard) => {
                let coalesce = guard.is_some_and(|(prev_idx, prev_at)| {
                    prev_idx == idx && now.duration_since(prev_at) < NUDGE_COALESCE_WINDOW
                });
                *guard = Some((idx, now));
                !coalesce
            }
            Err(_) => true,
        };
        let mut nudged = false;
        let mut touched_blur = false;
        self.annotations.update(|stack| {
            if stack.get(idx).is_none() {
                return;
            }
            if should_snapshot {
                stack.snapshot_for_edit();
            }
            if let Some(shape) = stack.get_mut(idx) {
                nudge_shape(shape, dx, dy);
                nudged = true;
                touched_blur = matches!(
                    shape,
                    AnnotationShape::Mosaic { .. }
                        | AnnotationShape::BlurRect { .. }
                        | AnnotationShape::MosaicBrush { .. }
                        | AnnotationShape::BlurBrush { .. }
                );
            }
        });
        if touched_blur {
            self.refresh_blur_preview(true);
        }
        nudged
    }

    /// Deletes the currently selected committed annotation, if any.
    pub fn delete_selected_annotation(&self) -> bool {
        let Some(idx) = self.selected_annotation.get_untracked() else {
            return false;
        };
        self.selected_annotation.set(None);
        self.reset_nudge_coalesce();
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
            self.reset_nudge_coalesce();
            self.annotations.update(|stack| {
                stack.snapshot_for_edit();
                if let Some(slot) = stack.get_mut(idx) {
                    *slot = shape;
                }
            });
        } else {
            self.reset_nudge_coalesce();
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
}

#[cfg(test)]
mod tests {
    use apus_core::ocr::NormalizedTextBlock;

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
                assert_eq!(bridge.locked_display_signal().get_untracked(), Some(1));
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
