//! Inline frosted-glass capsule toolbar docked beneath the active selection,
//! paired with a detached secondary options sub-pill when a drawing tool is
//! active (zero main-toolbar width jump, zero duplicate icons).
//!
//! Design tokens & craft invariants:
//! - Neutral dark graphite surface (`#18181B` @ 92%) + 1px translucent hairline
//! - Zero saturated gradients or "AI purple/blue" chrome
//! - Exact concentric nested radii: `outer (10px) = inner (6px) + padding (4px)`
//! - Compact desktop hit targets (`30x30px`) with explicit `:active` press feedback
//! - Dynamic primary & secondary capsule width computation (no hardcoded widths)
//! - 150ms fast-out entrance and 120ms fast-out secondary sub-pill / tooltip reveal

mod recording;
mod subbars;
mod widgets;

use captr_core::annotation::{
    AnnotationTool, ToolbarPlacement, compute_toolbar_layout_with_insets,
};
use captr_core::coords::LogicalSize;
use captr_core::settings::ToolbarToolId;
use gpui_kit::{
    AnimationExt, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, div, px, rgba, svg,
};

use super::toolbar_view::{OverlayToolbarView, ToolbarSnapshot};
use crate::i18n::{fmt_copy_count, strings};
use crate::tokens::{
    fast_out_animation, floating_capsule_shadow_for, metrics, motion, reduced_motion_enabled,
};

pub(super) use recording::render_recording_setup_bar;
use subbars::{
    SubbarCtx, estimate_mosaic_subbar_width, estimate_spotlight_subbar_width,
    estimate_style_subbar_width, render_mosaic_subbar, render_spotlight_subbar,
    render_style_subbar,
};
use widgets::{
    BtnChrome, toolbar_divider, toolbar_icon_btn, toolbar_icon_label_btn, toolbar_mosaic_btn,
    toolbar_numbered_btn, toolbar_spotlight_btn, wrap_with_tooltip,
};

const CAPSULE_ITEM_GAP: f64 = 2.0;
const DIVIDER_OUTER_WIDTH: f64 = 7.0; // 1px line + 3px horizontal margin on each side

/// Renders the compact frosted-glass capsule toolbar docked flush-right beneath
/// `snap.selection`, plus an optional detached secondary options pill directly
/// below (or above when near the bottom display edge).
pub(super) fn render_inline_toolbar(
    snap: &ToolbarSnapshot,
    active_tooltip_id: Option<&'static str>,
    tooltip_instant: bool,
    skip_subbar_anim: bool,
    cx: &mut Context<OverlayToolbarView>,
) -> impl IntoElement {
    let theme = snap.theme;
    let active_tool = snap.active_tool;
    let ocr_active = snap.ocr_active;
    let ocr_has_results = snap.ocr_has_results;
    let t = strings(snap.lang);

    let subbar_tool = if active_tool == AnnotationTool::Select {
        snap.selected_shape_tool.unwrap_or(AnnotationTool::Select)
    } else {
        active_tool
    };
    let show_style_subbar = !ocr_active
        && matches!(
            subbar_tool,
            AnnotationTool::Rectangle
                | AnnotationTool::Ellipse
                | AnnotationTool::Line
                | AnnotationTool::Arrow
                | AnnotationTool::Pen
                | AnnotationTool::Highlighter
                | AnnotationTool::Numbered
                | AnnotationTool::Text
        );
    let show_fill_modes = matches!(
        subbar_tool,
        AnnotationTool::Rectangle | AnnotationTool::Ellipse
    );
    let show_mosaic_subbar = !ocr_active && active_tool == AnnotationTool::Mosaic;
    let show_spotlight_subbar = !ocr_active && subbar_tool == AnnotationTool::Spotlight;
    let has_subbar = show_style_subbar || show_mosaic_subbar || show_spotlight_subbar;

    let copy_label = if ocr_active && ocr_has_results {
        if snap.ocr_selected_count > 0 {
            fmt_copy_count(snap.lang, snap.ocr_selected_count)
        } else {
            t.tb_copy_text.to_string()
        }
    } else {
        t.tb_copy.to_string()
    };

    let toolbar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let primary_w = estimate_primary_toolbar_width(
        snap.toolbar_config.visible_tools.len(),
        t.tb_ocr,
        &copy_label,
    );
    let secondary_w = if show_mosaic_subbar {
        estimate_mosaic_subbar_width(
            t.tb_mosaic_pixel,
            t.tb_mosaic_blur,
            t.tb_mosaic_area,
            t.tb_mosaic_brush,
        )
    } else if show_spotlight_subbar {
        estimate_spotlight_subbar_width()
    } else {
        estimate_style_subbar_width(show_fill_modes)
    };
    let primary_size = LogicalSize::new(primary_w, toolbar_h);
    let secondary_size = LogicalSize::new(secondary_w, toolbar_h);
    let layout = compute_toolbar_layout_with_insets(
        snap.selection,
        snap.display_size,
        primary_size,
        secondary_size,
        snap.safe_area,
    );
    let subbar_below = layout.placement == ToolbarPlacement::BelowSelection;
    let primary_tip_below = layout.primary.y < 36.0;
    let secondary_tip_below = layout.secondary.y < 36.0 || !subbar_below;

    let primary_chrome = |id: &'static str, text: &'static str| -> BtnChrome {
        BtnChrome::new(
            (active_tooltip_id == Some(id)).then_some(text),
            primary_tip_below,
            tooltip_instant,
            theme,
        )
    };

    let copy_btn = wrap_with_tooltip(
        div()
            .id("action-copy")
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(9.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(rgba(theme.cta_bg))
            .hover(|s| s.bg(rgba(theme.cta_hover_bg)))
            .active(|s| s.bg(rgba(theme.cta_press_bg)))
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_color(rgba(theme.cta_ink))
            .text_xs()
            .on_hover(cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-copy", *hovered, cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                if ocr_active && ocr_has_results {
                    this.copy_ocr_text(false, cx);
                } else {
                    this.copy_selection_and_close(cx);
                }
            }))
            .child(
                svg()
                    .path("icons/copy.svg")
                    .size(px(13.0))
                    .text_color(rgba(theme.cta_ink)),
            )
            .child(copy_label),
        primary_chrome("action-copy", t.tip_copy),
    );

    let mut main_capsule = div()
        .id("captr-inline-toolbar")
        .flex()
        .items_center()
        .gap(px(CAPSULE_ITEM_GAP as f32))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        });

    for &tool_id in &snap.toolbar_config.visible_tools {
        main_capsule = main_capsule.child(match tool_id {
            ToolbarToolId::Rectangle => toolbar_icon_btn(
                "tool-rect",
                "icons/square.svg",
                active_tool == AnnotationTool::Rectangle,
                true,
                primary_chrome("tool-rect", t.tip_rect),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-rect", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Rectangle, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Ellipse => toolbar_icon_btn(
                "tool-ellipse",
                "icons/circle.svg",
                active_tool == AnnotationTool::Ellipse,
                true,
                primary_chrome("tool-ellipse", t.tip_ellipse),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-ellipse", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Ellipse, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Line => toolbar_icon_btn(
                "tool-line",
                "icons/slash.svg",
                active_tool == AnnotationTool::Line,
                true,
                primary_chrome("tool-line", t.tip_line),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-line", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Line, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Arrow => toolbar_icon_btn(
                "tool-arrow",
                "icons/arrow-up-right.svg",
                active_tool == AnnotationTool::Arrow,
                true,
                primary_chrome("tool-arrow", t.tip_arrow),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-arrow", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Arrow, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Pen => toolbar_icon_btn(
                "tool-pen",
                "icons/pencil.svg",
                active_tool == AnnotationTool::Pen,
                true,
                primary_chrome("tool-pen", t.tip_pen),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-pen", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Pen, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Highlighter => toolbar_icon_btn(
                "tool-highlighter",
                "icons/highlighter.svg",
                active_tool == AnnotationTool::Highlighter,
                true,
                primary_chrome("tool-highlighter", t.tip_highlighter),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-highlighter", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Highlighter, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Mosaic => toolbar_mosaic_btn(
                active_tool == AnnotationTool::Mosaic,
                primary_chrome("tool-mosaic", t.tip_mosaic),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-mosaic", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Mosaic, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Spotlight => toolbar_spotlight_btn(
                active_tool == AnnotationTool::Spotlight,
                primary_chrome("tool-spotlight", t.tip_spotlight),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-spotlight", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Spotlight, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Numbered => toolbar_numbered_btn(
                active_tool == AnnotationTool::Numbered,
                primary_chrome("tool-numbered", t.tip_numbered),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-numbered", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Numbered, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Text => toolbar_icon_btn(
                "tool-text",
                "icons/type.svg",
                active_tool == AnnotationTool::Text,
                true,
                primary_chrome("tool-text", t.tip_text),
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-text", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Text, cx)),
            )
            .into_any_element(),
        });
    }

    if !snap.toolbar_config.visible_tools.is_empty() {
        main_capsule = main_capsule.child(toolbar_divider(theme));
    }

    let main_capsule = main_capsule
        .child(toolbar_icon_btn(
            "action-undo",
            "icons/undo-2.svg",
            false,
            snap.can_undo,
            primary_chrome("action-undo", t.tip_undo),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-undo", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.undo(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-redo",
            "icons/redo-2.svg",
            false,
            snap.can_redo,
            primary_chrome("action-redo", t.tip_redo),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-redo", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.redo(cx)),
        ))
        .child(toolbar_divider(theme))
        .child(toolbar_icon_label_btn(
            "action-ocr",
            "icons/scan-text.svg",
            t.tb_ocr,
            ocr_active,
            primary_chrome("action-ocr", t.tip_ocr),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-ocr", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.toggle_ocr(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-scroll",
            "icons/chevrons-down.svg",
            false,
            true,
            primary_chrome("action-scroll", t.tip_scroll),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-scroll", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.start_scroll_capture(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-pin",
            "icons/pin.svg",
            false,
            true,
            primary_chrome("action-pin", t.tip_pin),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-pin", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.pin_selection_and_close(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-save",
            "icons/download.svg",
            false,
            true,
            primary_chrome("action-save", t.tip_save),
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-save", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.save_selection_and_close(cx)),
        ))
        .child(copy_btn);

    let stack_top = if has_subbar && !subbar_below {
        layout.secondary.y
    } else {
        layout.primary.y
    };
    let container_x = if has_subbar {
        layout.primary.x.min(layout.secondary.x)
    } else {
        layout.primary.x
    };
    let primary_offset_x = (layout.primary.x - container_x).max(0.0) as f32;
    let secondary_offset_x = (layout.secondary.x - container_x).max(0.0) as f32;
    let mut stack = div()
        .absolute()
        .left(px(container_x as f32))
        .top(px(stack_top as f32))
        .flex()
        .flex_col()
        .items_start()
        .gap(px(6.0));

    let subbar_ctx = SubbarCtx {
        style: snap.style,
        active_tooltip_id,
        tip_below: secondary_tip_below,
        tip_instant: tooltip_instant,
        skip_subbar_anim,
        lang: snap.lang,
        theme,
    };
    let subbar_el = if show_style_subbar {
        Some(render_style_subbar(
            subbar_tool,
            show_fill_modes,
            subbar_ctx,
            cx,
        ))
    } else if show_mosaic_subbar {
        Some(render_mosaic_subbar(subbar_ctx, cx))
    } else if show_spotlight_subbar {
        Some(render_spotlight_subbar(subbar_ctx, cx))
    } else {
        None
    };

    let reduced = reduced_motion_enabled();
    let animated_main = main_capsule.ml(px(primary_offset_x)).with_animation(
        "captr-toolbar-enter",
        fast_out_animation(motion::TOOLBAR_ENTER_MS),
        move |el, delta| {
            if reduced {
                el
            } else {
                // Opacity-only entrance: avoids per-frame flex `margin-top` layout shifts.
                el.opacity(0.15 + 0.85 * delta)
            }
        },
    );

    if subbar_below {
        stack = stack.child(animated_main);
        if let Some(sub) = subbar_el {
            stack = stack.child(div().ml(px(secondary_offset_x)).child(sub));
        }
    } else {
        if let Some(sub) = subbar_el {
            stack = stack.child(div().ml(px(secondary_offset_x)).child(sub));
        }
        stack = stack.child(animated_main);
    }

    stack
}

fn estimate_label_width(label: &str) -> f64 {
    label
        .chars()
        .map(|ch| if ch.is_ascii() { 7.0 } else { 12.0 })
        .sum()
}

fn estimate_icon_label_btn_width(label: &str) -> f64 {
    18.0 + 14.0 + 5.0 + estimate_label_width(label)
}

fn estimate_text_btn_width(label: &str) -> f64 {
    18.0 + estimate_label_width(label)
}

fn estimate_capsule_width(item_widths: &[f64]) -> f64 {
    let outer_chrome = f64::from(metrics::CAPSULE_PAD * 2.0 + 2.0);
    let gaps = CAPSULE_ITEM_GAP * item_widths.len().saturating_sub(1) as f64;
    let items: f64 = item_widths.iter().sum();
    (outer_chrome + gaps + items).ceil()
}

fn estimate_primary_toolbar_width(
    visible_tool_count: usize,
    ocr_label: &str,
    copy_label: &str,
) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut items = Vec::with_capacity(visible_tool_count + 9);
    items.resize(visible_tool_count, icon);
    if visible_tool_count > 0 {
        items.push(DIVIDER_OUTER_WIDTH);
    }
    items.extend([
        icon, // undo
        icon, // redo
        DIVIDER_OUTER_WIDTH,
        estimate_icon_label_btn_width(ocr_label),
        icon, // scroll
        icon, // pin
        icon, // save
        estimate_icon_label_btn_width(copy_label),
    ]);
    estimate_capsule_width(&items)
}
