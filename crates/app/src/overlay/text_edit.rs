//! Inline text annotation state and macOS IME (`EntityInputHandler`) support
//! for [`CaptureOverlayView`].

use std::ops::Range;

use captr_core::coords::LogicalPoint;
use gpui_kit::{
    Bounds, Context, EntityInputHandler, Pixels, Point, UTF16Selection, Window, point, px, size,
};

use super::CaptureOverlayView;

/// In-progress inline text annotation being typed directly on the overlay,
/// with full UTF-16 caret/selection and IME marked-text tracking.
pub(super) struct ActiveTextEdit {
    pub(super) position: LogicalPoint,
    pub(super) text: String,
    /// UTF-8 byte range of the current caret or selection in `text`.
    pub(super) selected_range: Range<usize>,
    /// UTF-8 byte range of active IME pre-edit (marked) text, if any.
    pub(super) marked_range: Option<Range<usize>>,
    /// Index in `AnnotationStack` when re-editing an existing committed `Text` shape.
    pub(super) editing_index: Option<usize>,
}

impl ActiveTextEdit {
    pub(super) fn new(position: LogicalPoint) -> Self {
        Self {
            position,
            text: String::new(),
            selected_range: 0..0,
            marked_range: None,
            editing_index: None,
        }
    }

    pub(super) fn edit_existing(index: usize, position: LogicalPoint, text: String) -> Self {
        let end = text.len();
        Self {
            position,
            text,
            selected_range: end..end,
            marked_range: None,
            editing_index: Some(index),
        }
    }

    pub(super) fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.text.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    pub(super) fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.text.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    pub(super) fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        let start = self.offset_from_utf16(range_utf16.start);
        let end = self.offset_from_utf16(range_utf16.end);
        start.min(end)..start.max(end)
    }

    pub(super) fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    pub(super) fn prev_char_boundary(&self, offset: usize) -> usize {
        let clamped = offset.min(self.text.len());
        self.text[..clamped]
            .char_indices()
            .next_back()
            .map_or(0, |(idx, _)| idx)
    }

    pub(super) fn next_char_boundary(&self, offset: usize) -> usize {
        let clamped = offset.min(self.text.len());
        self.text[clamped..]
            .chars()
            .next()
            .map_or(self.text.len(), |ch| clamped + ch.len_utf8())
    }

    pub(super) fn insert_text(&mut self, text: &str) {
        let range = self
            .marked_range
            .take()
            .unwrap_or_else(|| self.selected_range.clone());
        let start = range.start.min(self.text.len());
        let end = range.end.min(self.text.len()).max(start);
        self.text.replace_range(start..end, text);
        let cursor = start + text.len();
        self.selected_range = cursor..cursor;
    }

    pub(super) fn delete_backward(&mut self) {
        if !self.selected_range.is_empty() {
            let start = self.selected_range.start.min(self.text.len());
            let end = self.selected_range.end.min(self.text.len()).max(start);
            self.text.replace_range(start..end, "");
            self.selected_range = start..start;
            return;
        }
        let end = self.selected_range.end.min(self.text.len());
        let start = self.prev_char_boundary(end);
        if start < end {
            self.text.replace_range(start..end, "");
            self.selected_range = start..start;
        }
    }
}

impl EntityInputHandler for CaptureOverlayView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let edit = self.text_edit.active.as_ref()?;
        let range = edit.range_from_utf16(&range_utf16);
        actual_range.replace(edit.range_to_utf16(&range));
        Some(edit.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let edit = self.text_edit.active.as_ref()?;
        Some(UTF16Selection {
            range: edit.range_to_utf16(&edit.selected_range),
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        let edit = self.text_edit.active.as_ref()?;
        edit.marked_range
            .as_ref()
            .map(|range| edit.range_to_utf16(range))
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(edit) = &mut self.text_edit.active {
            edit.marked_range = None;
            cx.notify();
        }
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = &mut self.text_edit.active else {
            return;
        };
        let range = range_utf16
            .as_ref()
            .map(|r| edit.range_from_utf16(r))
            .or_else(|| edit.marked_range.clone())
            .unwrap_or_else(|| edit.selected_range.clone());
        let start = range.start.min(edit.text.len());
        let end = range.end.min(edit.text.len()).max(start);
        edit.text.replace_range(start..end, new_text);
        let cursor = start + new_text.len();
        edit.selected_range = cursor..cursor;
        edit.marked_range = None;
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(edit) = &mut self.text_edit.active else {
            return;
        };
        let range = range_utf16
            .as_ref()
            .map(|r| edit.range_from_utf16(r))
            .or_else(|| edit.marked_range.clone())
            .unwrap_or_else(|| edit.selected_range.clone());
        let start = range.start.min(edit.text.len());
        let end = range.end.min(edit.text.len()).max(start);
        edit.text.replace_range(start..end, new_text);
        if new_text.is_empty() {
            edit.marked_range = None;
        } else {
            edit.marked_range = Some(start..start + new_text.len());
        }
        let insertion_start_utf16 = edit.offset_to_utf16(start);
        let inserted_len_utf16 = new_text.encode_utf16().count();
        edit.selected_range = new_selected_range_utf16
            .map(|sel| {
                edit.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| {
                let cursor = start + new_text.len();
                cursor..cursor
            });
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // Anchor the macOS IME candidate window right beneath the active text box.
        let caret_x = (bounds.right() - px(4.0)).max(bounds.left());
        Some(Bounds::new(
            point(caret_x, bounds.top()),
            size(px(2.0), bounds.size.height.max(px(18.0))),
        ))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let edit = self.text_edit.active.as_ref()?;
        Some(edit.offset_to_utf16(edit.selected_range.end))
    }
}
