//! Isolated GPUI `Entity` for the inline frosted-glass capture toolbar.
//!
//! Owns toolbar hover & delayed tooltip state locally so hovering across buttons
//! or showing/hiding tooltips only redraws this entity — never triggering a full
//! `CaptureOverlayView` canvas, backdrop, loupe, or text-editor rebuild.

use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
};
use captr_core::coords::{LogicalRect, LogicalSize, SafeAreaInsets};
use captr_core::image::RgbaColor;
use captr_core::recording::{RecordingFormat, RecordingOptions};
use captr_core::settings::{ResolvedLanguage, ToolbarConfig};
use gpui_kit::{Context, IntoElement, Render, WeakEntity, Window, div};

use super::toolbar::{render_inline_toolbar, render_recording_setup_bar};
use super::{CaptureOverlayView, OverlayMode};
use crate::tokens::SurfaceTheme;

const TOOLTIP_HOVER_DELAY_MS: u64 = 320;
/// Grace window during which crossing the 2px gap between toolbar buttons skips
/// both the 320ms open delay and the entrance fade animation.
const TOOLTIP_WARM_HANDOFF_MS: u64 = 260;

/// Value snapshot of all external inputs that affect the toolbar's layout or visuals.
#[derive(Clone, PartialEq)]
pub(super) struct ToolbarSnapshot {
    pub mode: OverlayMode,
    pub recording_options: RecordingOptions,
    pub selection: LogicalRect,
    pub display_size: LogicalSize,
    pub safe_area: SafeAreaInsets,
    pub active_tool: AnnotationTool,
    pub selected_shape_tool: Option<AnnotationTool>,
    pub style: AnnotationStyle,
    pub can_undo: bool,
    pub can_redo: bool,
    pub ocr_active: bool,
    pub ocr_has_results: bool,
    pub ocr_selected_count: usize,
    pub toolbar_config: Arc<ToolbarConfig>,
    pub lang: ResolvedLanguage,
    pub theme: SurfaceTheme,
    pub tool_switch_keyboard: bool,
}

/// Independent entity rendering the inline capture toolbar & detached subbar.
pub(super) struct OverlayToolbarView {
    parent: WeakEntity<CaptureOverlayView>,
    snapshot: Option<ToolbarSnapshot>,
    hovered_btn: Option<&'static str>,
    hover_tip_visible: bool,
    hover_tip_instant: bool,
    hover_tip_seq: u64,
    last_tip_active_at: Option<Instant>,
    subbar_was_open: bool,
}

impl OverlayToolbarView {
    #[must_use]
    pub(super) fn new(parent: WeakEntity<CaptureOverlayView>) -> Self {
        Self {
            parent,
            snapshot: None,
            hovered_btn: None,
            hover_tip_visible: false,
            hover_tip_instant: false,
            hover_tip_seq: 0,
            last_tip_active_at: None,
            subbar_was_open: false,
        }
    }

    /// Synchronizes toolbar inputs from outside render (e.g. session clear),
    /// notifying only if the visible state actually changed.
    pub(super) fn sync(&mut self, next: Option<ToolbarSnapshot>, cx: &mut Context<Self>) {
        if self.snapshot == next {
            return;
        }
        if next.is_none() {
            self.clear_tooltip();
            self.last_tip_active_at = None;
            self.subbar_was_open = false;
        }
        self.snapshot = next;
        cx.notify();
    }

    /// Updates the snapshot silently during the parent's `render()` pass without
    /// calling `cx.notify()`, so GPUI paints the updated toolbar in the exact
    /// same frame instead of scheduling a redundant follow-up frame.
    pub(super) fn sync_from_parent_render(&mut self, next: Option<ToolbarSnapshot>) {
        if self.snapshot == next {
            return;
        }
        if next.is_none() {
            self.clear_tooltip();
            self.last_tip_active_at = None;
            self.subbar_was_open = false;
        }
        self.snapshot = next;
    }

    pub(super) fn clear_tooltip(&mut self) {
        if self.hover_tip_visible {
            self.last_tip_active_at = Some(Instant::now());
        }
        self.hovered_btn = None;
        self.hover_tip_visible = false;
        self.hover_tip_instant = false;
        self.hover_tip_seq = self.hover_tip_seq.wrapping_add(1);
    }

    pub(super) fn on_toolbar_btn_hover(
        &mut self,
        id: &'static str,
        hovered: bool,
        cx: &mut Context<Self>,
    ) {
        if hovered {
            if self.hovered_btn == Some(id) && self.hover_tip_visible {
                return;
            }
            let warm = self.hover_tip_visible
                || self
                    .last_tip_active_at
                    .is_some_and(|t| t.elapsed() <= Duration::from_millis(TOOLTIP_WARM_HANDOFF_MS));
            self.hovered_btn = Some(id);
            self.hover_tip_seq = self.hover_tip_seq.wrapping_add(1);
            if warm {
                self.hover_tip_visible = true;
                self.hover_tip_instant = true;
                self.last_tip_active_at = Some(Instant::now());
                cx.notify();
                return;
            }
            self.hover_tip_instant = false;
            let seq = self.hover_tip_seq;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(TOOLTIP_HOVER_DELAY_MS))
                    .await;
                let _ = this.update(cx, |tb, cx| {
                    if tb.hover_tip_seq == seq && tb.hovered_btn == Some(id) {
                        tb.hover_tip_visible = true;
                        tb.hover_tip_instant = false;
                        tb.last_tip_active_at = Some(Instant::now());
                        cx.notify();
                    }
                });
            })
            .detach();
        } else if self.hovered_btn == Some(id) {
            self.clear_tooltip();
            cx.notify();
        }
    }

    fn with_parent(
        &self,
        cx: &mut Context<Self>,
        f: impl FnOnce(&mut CaptureOverlayView, &mut Context<CaptureOverlayView>),
    ) {
        let _ = self.parent.update(cx, f);
    }

    pub(super) fn toggle_tool(&mut self, tool: AnnotationTool, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_tool(tool, cx));
    }
    pub(super) fn undo(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.undo(cx));
    }
    pub(super) fn redo(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.redo(cx));
    }
    pub(super) fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_ocr(cx));
    }
    pub(super) fn start_scroll_capture(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.start_scroll_capture(cx));
    }
    pub(super) fn pin_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.pin_selection_and_close(cx));
    }
    pub(super) fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.save_selection_and_close(cx));
    }
    pub(super) fn copy_ocr_text(&mut self, close_after: bool, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.copy_ocr_text(close_after, cx));
    }
    pub(super) fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.copy_selection_and_close(cx));
    }
    pub(super) fn set_color(&mut self, color: RgbaColor, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_color(color, cx));
    }
    pub(super) fn set_stroke_width(&mut self, width: f64, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_stroke_width(width, cx));
    }
    pub(super) fn set_highlighter_width(&mut self, width: f64, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_highlighter_width(width, cx));
    }
    pub(super) fn set_font_size(&mut self, size: f64, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_font_size(size, cx));
    }
    pub(super) fn set_fill_mode(&mut self, mode: ShapeFillMode, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_fill_mode(mode, cx));
    }
    pub(super) fn set_mosaic_style(&mut self, style: MosaicStyle, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_mosaic_style(style, cx));
    }
    pub(super) fn set_mosaic_draw_mode(&mut self, mode: MosaicDrawMode, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_mosaic_draw_mode(mode, cx));
    }
    pub(super) fn set_mosaic_size_tier(&mut self, tier: usize, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_mosaic_size_tier(tier, cx));
    }
    pub(super) fn set_spotlight_dim(&mut self, dim: f64, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_spotlight_dim(dim, cx));
    }
    pub(super) fn set_recording_format(&mut self, format: RecordingFormat, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.set_recording_format(format, cx));
    }
    pub(super) fn toggle_recording_codec(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_codec(cx));
    }
    pub(super) fn toggle_recording_fps(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_fps(cx));
    }
    pub(super) fn toggle_recording_system_audio(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_system_audio(cx));
    }
    pub(super) fn toggle_recording_mic(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_mic(cx));
    }
    pub(super) fn toggle_recording_click_highlight(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_click_highlight(cx));
    }
    pub(super) fn toggle_recording_keystrokes(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.toggle_recording_keystrokes(cx));
    }
    pub(super) fn start_recording_and_close(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.start_recording_and_close(cx));
    }
    pub(super) fn close_session(&mut self, cx: &mut Context<Self>) {
        self.with_parent(cx, |o, cx| o.close_session(cx));
    }
}

impl Render for OverlayToolbarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(snap) = self.snapshot.clone() else {
            self.subbar_was_open = false;
            return div().into_any_element();
        };
        if snap.mode == OverlayMode::Record {
            self.subbar_was_open = false;
            return render_recording_setup_bar(
                snap.selection,
                snap.display_size,
                snap.safe_area,
                snap.recording_options,
                snap.lang,
                snap.theme,
                cx,
            )
            .into_any_element();
        }
        let subbar_tool = if snap.active_tool == AnnotationTool::Select {
            snap.selected_shape_tool.unwrap_or(AnnotationTool::Select)
        } else {
            snap.active_tool
        };
        let has_subbar = !snap.ocr_active
            && matches!(
                subbar_tool,
                AnnotationTool::Rectangle
                    | AnnotationTool::Ellipse
                    | AnnotationTool::Line
                    | AnnotationTool::Arrow
                    | AnnotationTool::Pen
                    | AnnotationTool::Highlighter
                    | AnnotationTool::Mosaic
                    | AnnotationTool::Spotlight
                    | AnnotationTool::Numbered
                    | AnnotationTool::Text
            );
        let skip_subbar_anim = snap.tool_switch_keyboard || self.subbar_was_open;
        self.subbar_was_open = has_subbar;

        let active_tooltip_id = self.hover_tip_visible.then_some(self.hovered_btn).flatten();
        render_inline_toolbar(
            snap.selection,
            snap.display_size,
            snap.safe_area,
            snap.active_tool,
            snap.selected_shape_tool,
            snap.style,
            snap.can_undo,
            snap.can_redo,
            snap.ocr_active,
            snap.ocr_has_results,
            snap.ocr_selected_count,
            active_tooltip_id,
            self.hover_tip_instant,
            skip_subbar_anim,
            &snap.toolbar_config,
            snap.lang,
            snap.theme,
            cx,
        )
        .into_any_element()
    }
}
