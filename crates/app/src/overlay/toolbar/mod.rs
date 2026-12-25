//! Inline frosted-glass capture toolbar, detached secondary options strip,
//! OCR action bar, and Screen Recording setup bar.
//!
//! Positioned via `apus_core::annotation::compute_toolbar_layout_with_insets`
//! with display safe-area insets and dynamic capsule width estimation so the
//! secondary options strip always expands away from the selection and never
//! causes the primary bar to jump.

mod components;
mod record_bar;
mod subbars;
mod width;

use apus_core::annotation::{AnnotationShape, AnnotationTool, compute_toolbar_layout_with_insets};
use apus_core::capture::CapturePhase;
use apus_core::coords::LogicalSize;
use apus_core::settings::ResolvedLanguage;
use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, Styled, computed, dynamic, px, rgba, text, view,
};

use self::components::{
    ButtonState, capsule_container, cta_button, divider, icon_button, icon_label_button_reactive,
    tool_button_reactive,
};
use self::record_bar::render_recording_setup_bar;
use self::subbars::build_secondary_options_bar;
use self::width::{
    estimate_mosaic_subbar_width, estimate_ocr_subbar_width, estimate_primary_toolbar_width,
    estimate_spotlight_subbar_width, estimate_style_subbar_width,
};
use super::icons::annotation_tool_icon;
use super::state::{OcrUiState, OverlayController};
use crate::bridge::OverlayMode;
use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_CLOSE, ICON_COPY, ICON_DOWNLOAD, ICON_PIN, ICON_REDO, ICON_SCAN_TEXT, ICON_SCROLL,
    ICON_UNDO, stroke_icon,
};
use crate::theme::metrics;

/// Stable `test_id` identifier for each annotation tool button.
#[must_use]
const fn tool_test_id(tool: AnnotationTool) -> &'static str {
    match tool {
        AnnotationTool::Select => "tool-select",
        AnnotationTool::Rectangle => "tool-rect",
        AnnotationTool::Ellipse => "tool-ellipse",
        AnnotationTool::Line => "tool-line",
        AnnotationTool::Arrow => "tool-arrow",
        AnnotationTool::Pen => "tool-pen",
        AnnotationTool::Highlighter => "tool-highlighter",
        AnnotationTool::Mosaic => "tool-mosaic",
        AnnotationTool::Spotlight => "tool-spotlight",
        AnnotationTool::Numbered => "tool-numbered",
        AnnotationTool::Text => "tool-text",
    }
}

/// Localized label for the OCR "Select All" / "Deselect All" toggle button.
#[must_use]
const fn ocr_select_toggle_label(lang: ResolvedLanguage, all_selected: bool) -> &'static str {
    let t = strings(lang);
    if all_selected {
        t.ocr_deselect_short
    } else {
        t.ocr_select_all_short
    }
}

/// Localized tooltip for the OCR "Select All" / "Deselect All" toggle button.
#[must_use]
const fn ocr_select_toggle_tip(lang: ResolvedLanguage, all_selected: bool) -> &'static str {
    let t = strings(lang);
    if all_selected {
        t.ocr_deselect_all_tip
    } else {
        t.ocr_select_all_tip
    }
}

/// Localized tooltip for closing the overlay.
#[must_use]
const fn close_overlay_tip(lang: ResolvedLanguage) -> &'static str {
    strings(lang).close_overlay_tip
}

/// Localized tooltip for exiting OCR mode.
#[must_use]
const fn exit_ocr_tip(lang: ResolvedLanguage) -> &'static str {
    strings(lang).exit_ocr_tip
}

/// Renders the inline capture toolbar (and secondary options strip, OCR bar,
/// or Recording Setup bar) whenever a selection is locked in (`CapturePhase::Selected`).
pub fn overlay_toolbar(ctrl: OverlayController) -> AnyElement {
    let session_sig = ctrl.session;
    let tool_sig = ctrl.active_tool;
    let style_sig = ctrl.style;
    let ann_sig = ctrl.annotations;
    let ocr_sig = ctrl.ocr;
    let barcodes_sig = ctrl.barcodes;
    let rec_sig = ctrl.recording_options;
    let settings_sig = ctrl.bridge.settings_signal();

    // Decouple high-frequency pointer moves (which update `session_sig` with
    // `SignalEquals::Never`) from rebuilding the toolbar subtree: the toolbar
    // only needs to rebuild when entering/leaving `Selected` or when the
    // selection rectangle itself changes.
    let selected_rect = computed(move || {
        let session = session_sig.get();
        if session.phase() != CapturePhase::Selected {
            return None;
        }
        session.selection().map(|sel| sel.rect())
    });

    dynamic(move || {
        let Some(sel_rect) = selected_rect.get() else {
            return view().into_element();
        };

        let settings = settings_sig.get();
        let theme = ctrl.bridge.surface_theme();
        let lang = resolve_language(settings.language);
        let s = strings(lang);
        let display_size = LogicalSize::new(ctrl.display.bounds.width, ctrl.display.bounds.height);
        let safe_area = ctrl.safe_area_insets();

        if ctrl.mode == OverlayMode::Record {
            return render_recording_setup_bar(
                &ctrl,
                sel_rect,
                display_size,
                safe_area,
                rec_sig.get(),
                theme,
                s,
            );
        }

        let active_tool = tool_sig.get();
        let style = style_sig.get();
        let stack = ann_sig.get();
        let selected_shape = ctrl.selected_shape();
        let selected_shape_tool = selected_shape.as_ref().map(AnnotationShape::tool_kind);

        // When in Select mode with a committed annotation selected, display
        // that annotation's style options in the secondary subbar.
        let subbar_tool = if active_tool == AnnotationTool::Select {
            selected_shape_tool.unwrap_or(AnnotationTool::Select)
        } else {
            active_tool
        };
        let subbar_style = if active_tool == AnnotationTool::Select {
            selected_shape
                .as_ref()
                .map_or(style, |shape| shape.overlay_style(style))
        } else {
            style
        };
        let show_fill_modes = matches!(
            subbar_tool,
            AnnotationTool::Rectangle | AnnotationTool::Ellipse
        );

        let visible_tools = &settings.toolbar.visible_tools;
        let toolbar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
        let max_w = (display_size.width - 16.0).max(200.0);
        let primary_w =
            estimate_primary_toolbar_width(visible_tools.len(), s.tb_ocr, s.tb_copy).min(max_w);

        // Keep `ocr_sig` and `barcodes_sig` out of this primary toolbar closure
        // so clicking OCR updates the active button style and secondary OCR bar
        // in place without tearing down and flashing the frosted-glass capsule.
        let ocr_active = computed(move || {
            !matches!(ocr_sig.get(), OcrUiState::Idle) || !barcodes_sig.get().is_empty()
        });
        let ocr_ready = computed(move || matches!(ocr_sig.get(), OcrUiState::Ready(_)));
        let ocr_count_label = computed(move || match ocr_sig.get() {
            OcrUiState::Ready(ref layer) if layer.has_selection() => {
                format!("{}/{}", layer.selected_count(), layer.len())
            }
            OcrUiState::Ready(ref layer) => format!("{}", layer.len()),
            _ => String::new(),
        });
        let ocr_all_selected = computed(
            move || matches!(ocr_sig.get(), OcrUiState::Ready(ref layer) if !layer.is_empty() && layer.selected_count() == layer.len()),
        );
        let primary_layout = computed(move || {
            let ocr_state = ocr_sig.get();
            let secondary_w = if let OcrUiState::Ready(ref layer) = ocr_state {
                let count_label = if layer.has_selection() {
                    format!("{}/{}", layer.selected_count(), layer.len())
                } else {
                    format!("{}", layer.len())
                };
                let all_selected = !layer.is_empty() && layer.selected_count() == layer.len();
                estimate_ocr_subbar_width(
                    &count_label,
                    ocr_select_toggle_label(lang, all_selected),
                    s.tb_copy_text,
                )
                .min(max_w)
            } else {
                match subbar_tool {
                    AnnotationTool::Mosaic => estimate_mosaic_subbar_width(
                        s.tb_mosaic_pixel,
                        s.tb_mosaic_blur,
                        s.tb_mosaic_area,
                        s.tb_mosaic_brush,
                    )
                    .min(max_w),
                    AnnotationTool::Spotlight => estimate_spotlight_subbar_width().min(max_w),
                    AnnotationTool::Select => 0.0,
                    _ => estimate_style_subbar_width(show_fill_modes).min(max_w),
                }
            };
            let secondary_h = if secondary_w > 0.0 { toolbar_h } else { 0.0 };
            compute_toolbar_layout_with_insets(
                sel_rect,
                display_size,
                LogicalSize::new(primary_w, toolbar_h),
                LogicalSize::new(secondary_w, secondary_h),
                safe_area,
            )
        });

        let mut primary = capsule_container(theme);

        // 1. Annotation tool buttons in user-configured order.
        for &tool_id in visible_tools {
            let tool = tool_id.to_annotation_tool();
            let is_active = active_tool == tool;
            let ink = if is_active {
                theme.ink_strong
            } else {
                theme.ink_primary
            };
            let tip = match tool {
                AnnotationTool::Rectangle => s.tip_rect,
                AnnotationTool::Ellipse => s.tip_ellipse,
                AnnotationTool::Line => s.tip_line,
                AnnotationTool::Arrow => s.tip_arrow,
                AnnotationTool::Pen => s.tip_pen,
                AnnotationTool::Highlighter => s.tip_highlighter,
                AnnotationTool::Mosaic => s.tip_mosaic,
                AnnotationTool::Spotlight => s.tip_spotlight,
                AnnotationTool::Numbered => s.tip_numbered,
                AnnotationTool::Text => s.tip_text,
                AnnotationTool::Select => "",
            };
            let c = ctrl.clone();
            primary = primary.child(icon_button(
                tool_test_id(tool),
                annotation_tool_icon(tool, ink, theme.icon_faint, 15),
                15.0,
                tip,
                ButtonState::active(is_active),
                theme,
                move || c.select_tool(tool),
            ));
        }

        if !visible_tools.is_empty() {
            primary = primary.child(divider(theme));
        }

        // 2. Undo / Redo.
        let can_undo = stack.can_undo();
        let can_redo = stack.can_redo();
        let c_undo = ctrl.clone();
        primary = primary.child(icon_button(
            "action-undo",
            stroke_icon(
                ICON_UNDO,
                if can_undo {
                    theme.ink_primary
                } else {
                    theme.ink_disabled
                },
                15,
            ),
            15.0,
            s.tip_undo,
            ButtonState::disabled(!can_undo),
            theme,
            move || c_undo.undo(),
        ));
        let c_redo = ctrl.clone();
        primary = primary.child(icon_button(
            "action-redo",
            stroke_icon(
                ICON_REDO,
                if can_redo {
                    theme.ink_primary
                } else {
                    theme.ink_disabled
                },
                15,
            ),
            15.0,
            s.tip_redo,
            ButtonState::disabled(!can_redo),
            theme,
            move || c_redo.redo(),
        ));

        primary = primary.child(divider(theme));

        // 3. OCR, Scroll, Pin, Save, Copy CTA, Close.
        let c_ocr = ctrl.clone();
        primary = primary.child(icon_label_button_reactive(
            "action-ocr",
            (
                stroke_icon(ICON_SCAN_TEXT, theme.ink_primary, 14),
                stroke_icon(ICON_SCAN_TEXT, theme.ink_strong, 14),
            ),
            s.tb_ocr,
            s.tip_ocr,
            ocr_active,
            theme,
            move || c_ocr.trigger_ocr(),
        ));
        let c_scroll = ctrl.clone();
        primary = primary.child(icon_button(
            "action-scroll",
            stroke_icon(ICON_SCROLL, theme.ink_primary, 15),
            15.0,
            s.tip_scroll,
            ButtonState::NORMAL,
            theme,
            move || c_scroll.start_scroll(),
        ));
        let c_pin = ctrl.clone();
        primary = primary.child(icon_button(
            "action-pin",
            stroke_icon(ICON_PIN, theme.ink_primary, 15),
            15.0,
            s.tip_pin,
            ButtonState::NORMAL,
            theme,
            move || c_pin.spawn_pin(),
        ));
        let c_save = ctrl.clone();
        primary = primary.child(icon_button(
            "action-save",
            stroke_icon(ICON_DOWNLOAD, theme.ink_primary, 15),
            15.0,
            s.tip_save,
            ButtonState::NORMAL,
            theme,
            move || c_save.save_png(),
        ));
        let c_copy = ctrl.clone();
        primary = primary.child(cta_button(
            "action-copy",
            Some(stroke_icon(ICON_COPY, theme.cta_ink, 13)),
            s.tb_copy,
            s.tip_copy,
            theme,
            None,
            move || {
                c_copy.copy_to_clipboard();
            },
        ));
        let c_close = ctrl.clone();
        primary = primary.child(icon_button(
            "action-close",
            stroke_icon(ICON_CLOSE, theme.ink_primary, 14),
            14.0,
            close_overlay_tip(lang),
            ButtonState::NORMAL,
            theme,
            move || c_close.bridge.close_overlay(),
        ));

        let ctrl_sec = ctrl.clone();
        let secondary_slot = dynamic(move || {
            // Only branch on `ocr_ready` (not `ocr_sig`) so selecting or
            // deselecting OCR text blocks updates the badge and toggle button
            // in place without tearing down and flashing the OCR glass capsule.
            if ocr_ready.get() {
                let mut ocr_bar = capsule_container(theme);
                ocr_bar = ocr_bar.child(
                    view().px(px(6.0)).child(
                        text(move || ocr_count_label.get())
                            .text_size(px(11.0))
                            .text_color(rgba(theme.ink_muted)),
                    ),
                );
                let c_all = ctrl_sec.clone();
                ocr_bar = ocr_bar.child(tool_button_reactive(
                    "action-ocr-select-toggle",
                    move || ocr_select_toggle_label(lang, ocr_all_selected.get()),
                    move || ocr_select_toggle_tip(lang, ocr_all_selected.get()),
                    ocr_all_selected,
                    theme,
                    move || {
                        c_all.ocr.update(|st| {
                            if let OcrUiState::Ready(l) = st {
                                if !l.is_empty() && l.selected_count() == l.len() {
                                    l.clear_selection();
                                } else {
                                    l.select_all();
                                }
                            }
                        });
                    },
                ));
                let c_copy_txt = ctrl_sec.clone();
                ocr_bar = ocr_bar.child(cta_button(
                    "action-ocr-copy",
                    Some(stroke_icon(ICON_COPY, theme.cta_ink, 13)),
                    s.tb_copy_text,
                    s.tb_copy_text,
                    theme,
                    None,
                    move || c_copy_txt.copy_ocr_text(),
                ));
                let c_exit = ctrl_sec.clone();
                ocr_bar = ocr_bar.child(icon_button(
                    "action-ocr-exit",
                    stroke_icon(ICON_CLOSE, theme.ink_primary, 14),
                    14.0,
                    exit_ocr_tip(lang),
                    ButtonState::NORMAL,
                    theme,
                    move || {
                        c_exit.cancel_ocr();
                    },
                ));

                view()
                    .absolute()
                    .left(move || px(primary_layout.get().secondary.x as f32))
                    .top(move || px(primary_layout.get().secondary.y as f32))
                    .z_index(49)
                    .child(ocr_bar)
                    .into_element()
            } else if subbar_tool != AnnotationTool::Select {
                let secondary =
                    build_secondary_options_bar(&ctrl_sec, subbar_tool, subbar_style, theme, s);
                view()
                    .absolute()
                    .left(move || px(primary_layout.get().secondary.x as f32))
                    .top(move || px(primary_layout.get().secondary.y as f32))
                    .z_index(49)
                    .child(secondary)
                    .into_element()
            } else {
                view().into_element()
            }
        });

        view()
            .child(
                view()
                    .absolute()
                    .left(move || px(primary_layout.get().primary.x as f32))
                    .top(move || px(primary_layout.get().primary.y as f32))
                    .z_index(50)
                    .child(primary),
            )
            .child(secondary_slot)
            .into_element()
    })
}
