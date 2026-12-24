//! Pointer, keyboard, Smart Snap UI-element probe, and draft annotation
//! interaction handlers for [`OverlayController`].

use std::time::{Duration, Instant};

use apus_core::annotation::{
    AnnotationHandle, AnnotationShape, AnnotationTool, MosaicDrawMode, MosaicStyle,
    constrain_shape_end, simplify_polyline,
};
use apus_core::capture::CapturePhase;
use apus_core::coords::{LogicalPoint, LogicalRect};
use apus_core::selection::ResizeHandle;
use apus_platform::PermissionStatus;
use nsh_core::prelude::{Cursor, KeyEvent, blocking};

use super::state::{ActiveTextEdit, EditingAnnotationDrag, OcrUiState, OverlayController};
use crate::bridge::OverlayMode;

impl OverlayController {
    /// Updates the tracked `Shift` modifier state and re-constrains any active
    /// draft annotation immediately.
    pub fn set_shift_held(&self, shift: bool) {
        let prev = self.shift_held.get_untracked();
        if prev != shift {
            self.shift_held.set(shift);
        }
        if prev != shift && self.draft_shape.get_untracked().is_some() {
            let last_pt = self.draft_last_point.lock().ok().and_then(|g| *g);
            if let Some(pt) = last_pt {
                self.update_draft_shape(pt);
                self.refresh_blur_preview(false);
            }
        }
    }

    /// Handles pointer movement along with the live `Shift` modifier state.
    pub fn on_pointer_move_with_modifiers(&self, pt: LogicalPoint, shift: bool) {
        if self.shift_held.get_untracked() != shift {
            self.shift_held.set(shift);
        }
        self.on_pointer_move(pt);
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
        } else if !self.barcodes.get_untracked().is_empty() {
            let inside_sel = self
                .session
                .get_untracked()
                .selection()
                .is_some_and(|sel| sel.rect().contains_point(pt));
            if !inside_sel {
                self.cancel_ocr();
            }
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
                    self.reset_nudge_coalesce();
                    self.selected_annotation.set(Some(idx));
                    self.editing_drag.set(Some(EditingAnnotationDrag {
                        index: idx,
                        handle,
                        last_point: pt,
                        snapshotted: false,
                    }));
                    return;
                }
                self.reset_nudge_coalesce();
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
        if !self.barcodes.get_untracked().is_empty() {
            self.cancel_ocr();
        }
        self.reset_nudge_coalesce();
        self.selected_annotation.set(None);
        self.session.update(|s| s.on_pointer_down(pt));
        if self.session.get_untracked().phase() != CapturePhase::HoverSnap {
            self.bridge.set_locked_display(Some(self.display.id));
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
            self.clear_draft_last_point();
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
            self.bridge.set_locked_display(Some(self.display.id));
        } else if next_phase == CapturePhase::HoverSnap
            && self.bridge.locked_display_signal().get_untracked() == Some(self.display.id)
        {
            self.bridge.set_locked_display(None);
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
        if self.draft_shape.get_untracked().is_none() {
            self.set_shift_held(false);
        }
    }

    /// Handles raw modifier-key transitions not covered by NSH `on_key` bindings
    /// (tracking `Shift` for shape constraints and cycling the pixel loupe color
    /// format when no selection is locked).
    pub fn on_key_down(&self, event: &KeyEvent) {
        if self.text_edit.get_untracked().is_some() || self.is_locked_elsewhere() {
            return;
        }
        let is_shift_key = event.key.as_ref() == "Shift";
        self.set_shift_held(event.modifiers.shift || is_shift_key);
        if is_shift_key && !event.repeat && self.session.get_untracked().selection().is_none() {
            self.cycle_color_format();
        }
    }

    /// Handles raw modifier-key release transitions (releasing `Shift` while
    /// drawing restores unconstrained geometry immediately).
    ///
    /// Always clears `shift_held` when `Shift` is released, even if inline text
    /// editing is active or another display holds the interaction lock.
    pub fn on_key_up(&self, event: &KeyEvent) {
        let is_shift_release = event.key.as_ref() == "Shift" || !event.modifiers.shift;
        if is_shift_release {
            self.set_shift_held(false);
            return;
        }
        if self.text_edit.get_untracked().is_some() || self.is_locked_elsewhere() {
            return;
        }
        self.set_shift_held(event.modifiers.shift);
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
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle)
            || !self.barcodes.get_untracked().is_empty()
        {
            self.cancel_ocr();
            return;
        }
        if self.active_tool.get_untracked() != AnnotationTool::Select {
            self.active_tool.set(AnnotationTool::Select);
            self.draft_shape.set(None);
            self.clear_draft_last_point();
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
        if let Ok(mut guard) = self.draft_last_point.lock() {
            *guard = Some(pt);
        }
        let shift = self.shift_held.get_untracked();
        self.draft_shape.update(|slot| {
            let Some(shape) = slot else {
                return;
            };
            match shape {
                AnnotationShape::Rectangle { rect, .. } => {
                    let origin = LogicalPoint::new(rect.x, rect.y);
                    let end = if shift {
                        constrain_shape_end(AnnotationTool::Rectangle, origin, pt)
                    } else {
                        pt
                    };
                    // Preserve original press anchor when dragging left/up by storing
                    // signed width/height during draft, normalized on finalize.
                    rect.width = end.x - origin.x;
                    rect.height = end.y - origin.y;
                }
                AnnotationShape::Ellipse { rect, .. } => {
                    let origin = LogicalPoint::new(rect.x, rect.y);
                    let end = if shift {
                        constrain_shape_end(AnnotationTool::Ellipse, origin, pt)
                    } else {
                        pt
                    };
                    rect.width = end.x - origin.x;
                    rect.height = end.y - origin.y;
                }
                AnnotationShape::Mosaic { rect, .. } | AnnotationShape::BlurRect { rect, .. } => {
                    let origin = LogicalPoint::new(rect.x, rect.y);
                    let end = if shift {
                        constrain_shape_end(AnnotationTool::Mosaic, origin, pt)
                    } else {
                        pt
                    };
                    rect.width = end.x - origin.x;
                    rect.height = end.y - origin.y;
                }
                AnnotationShape::Spotlight { rect, .. } => {
                    let origin = LogicalPoint::new(rect.x, rect.y);
                    let end = if shift {
                        constrain_shape_end(AnnotationTool::Spotlight, origin, pt)
                    } else {
                        pt
                    };
                    rect.width = end.x - origin.x;
                    rect.height = end.y - origin.y;
                }
                AnnotationShape::Line { start, end, .. } => {
                    *end = if shift {
                        constrain_shape_end(AnnotationTool::Line, *start, pt)
                    } else {
                        pt
                    };
                }
                AnnotationShape::Arrow { start, end, .. } => {
                    *end = if shift {
                        constrain_shape_end(AnnotationTool::Arrow, *start, pt)
                    } else {
                        pt
                    };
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
        let settings = self.bridge.settings_signal().get_untracked();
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
