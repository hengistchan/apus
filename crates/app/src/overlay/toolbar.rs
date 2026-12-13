//! Inline frosted-glass capsule toolbar docked beneath the active selection,
//! paired with a detached secondary options sub-pill when a drawing tool is
//! active (zero main-toolbar width jump, zero duplicate icons).
//!
//! Design tokens & craft invariants:
//! - Neutral dark graphite surface (`#18181B` @ 92%) + 1px translucent hairline
//! - Zero saturated gradients or "AI purple/blue" chrome
//! - Exact concentric nested radii: `outer (10px) = inner (6px) + padding (4px)`
//! - Compact desktop hit targets (`30×30px`) with explicit `:active` press feedback
//! - Dynamic primary & secondary capsule width computation (no hardcoded widths)
//! - 150ms fast-out entrance and 120ms fast-out secondary sub-pill / tooltip reveal

use captr_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode, ToolbarPlacement,
    compute_toolbar_layout_with_insets,
};
use captr_core::coords::{LogicalRect, LogicalSize, SafeAreaInsets};
use captr_core::image::RgbaColor;
use captr_core::recording::{RecordingFormat, RecordingOptions};
use captr_core::settings::{ResolvedLanguage, ToolbarConfig, ToolbarToolId};
use gpui_kit::{
    AnimationExt, App, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton,
    ParentElement, StatefulInteractiveElement, Styled, Window, div, px, rgba, svg,
};

use super::canvas::pack_rgba;
use super::toolbar_view::OverlayToolbarView;
use crate::i18n::{fmt_copy_count, strings};
use crate::tokens::{
    SurfaceTheme, fast_out_animation, floating_capsule_shadow_for, metrics, motion,
    reduced_motion_enabled,
};

const CAPSULE_ITEM_GAP: f64 = 2.0;
const DIVIDER_OUTER_WIDTH: f64 = 7.0; // 1px line + 3px horizontal margin on each side
const SWATCH_BTN_SIZE: f32 = 24.0;
const STROKE_WIDTH_PRESETS: [f64; 3] = [2.0, 3.0, 5.0];
const HIGHLIGHTER_WIDTH_PRESETS: [f64; 3] = [10.0, 16.0, 24.0];
const FONT_SIZE_PRESETS: [f64; 3] = [14.0, 18.0, 26.0];
const SIZE_DOT_DIAMETERS: [f32; 3] = [5.0, 8.0, 11.0];

const PRESET_COLORS: [RgbaColor; 8] = [
    RgbaColor::new(239, 68, 68, 255),   // Red
    RgbaColor::new(245, 158, 11, 255),  // Amber
    RgbaColor::new(234, 179, 8, 255),   // Yellow
    RgbaColor::new(34, 197, 94, 255),   // Emerald
    RgbaColor::new(56, 189, 248, 255),  // Sky
    RgbaColor::new(59, 130, 246, 255),  // Blue
    RgbaColor::new(248, 250, 252, 255), // White
    RgbaColor::new(24, 24, 27, 255),    // Charcoal
];

/// Renders the compact frosted-glass capsule toolbar docked flush-right beneath
/// `selection`, plus an optional detached secondary options pill directly below
/// (or above when near the bottom display edge).
#[allow(clippy::too_many_arguments)]
pub fn render_inline_toolbar(
    selection: LogicalRect,
    display_size: LogicalSize,
    safe_area: SafeAreaInsets,
    active_tool: AnnotationTool,
    selected_shape_tool: Option<AnnotationTool>,
    style: AnnotationStyle,
    can_undo: bool,
    can_redo: bool,
    ocr_active: bool,
    ocr_has_results: bool,
    ocr_selected_count: usize,
    active_tooltip_id: Option<&'static str>,
    tooltip_instant: bool,
    skip_subbar_anim: bool,
    toolbar_config: &ToolbarConfig,
    lang: ResolvedLanguage,
    theme: SurfaceTheme,
    cx: &mut Context<OverlayToolbarView>,
) -> impl IntoElement {
    let t = strings(lang);
    let subbar_tool = if active_tool == AnnotationTool::Select {
        selected_shape_tool.unwrap_or(AnnotationTool::Select)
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
        if ocr_selected_count > 0 {
            fmt_copy_count(lang, ocr_selected_count)
        } else {
            t.tb_copy_text.to_string()
        }
    } else {
        t.tb_copy.to_string()
    };

    let toolbar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let primary_w =
        estimate_primary_toolbar_width(toolbar_config.visible_tools.len(), t.tb_ocr, &copy_label);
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
        selection,
        display_size,
        primary_size,
        secondary_size,
        safe_area,
    );
    let subbar_below = layout.placement == ToolbarPlacement::BelowSelection;
    let primary_tip_below = layout.primary.y < 36.0;
    let secondary_tip_below = layout.secondary.y < 36.0 || !subbar_below;

    let active_tip = |id: &'static str, text: &'static str| -> Option<&'static str> {
        (active_tooltip_id == Some(id)).then_some(text)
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
        active_tip("action-copy", t.tip_copy),
        primary_tip_below,
        tooltip_instant,
        theme,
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

    for &tool_id in &toolbar_config.visible_tools {
        main_capsule = main_capsule.child(match tool_id {
            ToolbarToolId::Rectangle => toolbar_icon_btn(
                "tool-rect",
                "icons/square.svg",
                active_tool == AnnotationTool::Rectangle,
                true,
                active_tip("tool-rect", t.tip_rect),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-ellipse", t.tip_ellipse),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-line", t.tip_line),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-arrow", t.tip_arrow),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-pen", t.tip_pen),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-highlighter", t.tip_highlighter),
                primary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-highlighter", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Highlighter, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Mosaic => toolbar_mosaic_btn(
                active_tool == AnnotationTool::Mosaic,
                active_tip("tool-mosaic", t.tip_mosaic),
                primary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-mosaic", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Mosaic, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Spotlight => toolbar_spotlight_btn(
                active_tool == AnnotationTool::Spotlight,
                active_tip("tool-spotlight", t.tip_spotlight),
                primary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-spotlight", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Spotlight, cx)),
            )
            .into_any_element(),
            ToolbarToolId::Numbered => toolbar_numbered_btn(
                active_tool == AnnotationTool::Numbered,
                active_tip("tool-numbered", t.tip_numbered),
                primary_tip_below,
                tooltip_instant,
                theme,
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
                active_tip("tool-text", t.tip_text),
                primary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(|this, hovered, _, cx| {
                    this.on_toolbar_btn_hover("tool-text", *hovered, cx);
                }),
                cx.listener(|this, _, _, cx| this.toggle_tool(AnnotationTool::Text, cx)),
            )
            .into_any_element(),
        });
    }

    if !toolbar_config.visible_tools.is_empty() {
        main_capsule = main_capsule.child(toolbar_divider(theme));
    }

    let main_capsule = main_capsule
        .child(toolbar_icon_btn(
            "action-undo",
            "icons/undo-2.svg",
            false,
            can_undo,
            active_tip("action-undo", t.tip_undo),
            primary_tip_below,
            tooltip_instant,
            theme,
            cx.listener(|this, hovered, _, cx| {
                this.on_toolbar_btn_hover("action-undo", *hovered, cx);
            }),
            cx.listener(|this, _, _, cx| this.undo(cx)),
        ))
        .child(toolbar_icon_btn(
            "action-redo",
            "icons/redo-2.svg",
            false,
            can_redo,
            active_tip("action-redo", t.tip_redo),
            primary_tip_below,
            tooltip_instant,
            theme,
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
            active_tip("action-ocr", t.tip_ocr),
            primary_tip_below,
            tooltip_instant,
            theme,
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
            active_tip("action-scroll", t.tip_scroll),
            primary_tip_below,
            tooltip_instant,
            theme,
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
            active_tip("action-pin", t.tip_pin),
            primary_tip_below,
            tooltip_instant,
            theme,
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
            active_tip("action-save", t.tip_save),
            primary_tip_below,
            tooltip_instant,
            theme,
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

    let size_tips = [t.tip_size_small, t.tip_size_medium, t.tip_size_large];
    let size_ids = ["size-dot-s", "size-dot-m", "size-dot-l"];

    let subbar_el = if show_style_subbar {
        let is_highlighter = subbar_tool == AnnotationTool::Highlighter;
        let is_text = subbar_tool == AnnotationTool::Text;
        let active_tier = if is_highlighter {
            highlighter_width_tier(style.highlighter_width)
        } else if is_text {
            font_size_tier(style.font_size)
        } else {
            stroke_width_tier(style.stroke_width)
        };
        let mut pill = subbar_shell("captr-style-subbar", theme);
        for (idx, preset) in PRESET_COLORS.iter().copied().enumerate() {
            let active = style.color == preset;
            let swatch_border = if theme.is_dark {
                if preset.r < 48 && preset.g < 48 && preset.b < 48 {
                    rgba(0xFFFFFF4D)
                } else {
                    rgba(0xFFFFFF29)
                }
            } else {
                rgba(0x00000026)
            };
            pill = pill.child(
                div()
                    .id(("color-swatch", idx))
                    .w(px(SWATCH_BTN_SIZE))
                    .h(px(SWATCH_BTN_SIZE))
                    .rounded(px(SWATCH_BTN_SIZE * 0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_1()
                    .border_color(if active {
                        rgba(theme.ink_strong)
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(|s| s.bg(rgba(theme.hover_bg)))
                    .active(|s| s.bg(rgba(theme.press_bg)))
                    .on_click(cx.listener(move |this, _, _, cx| this.set_color(preset, cx)))
                    .child(
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .rounded(px(7.0))
                            .bg(rgba(pack_rgba(preset)))
                            .border_1()
                            .border_color(swatch_border),
                    ),
            );
        }
        pill = pill.child(toolbar_divider(theme));
        for tier in 0..3 {
            let btn_id = size_ids[tier];
            let width = if is_highlighter {
                HIGHLIGHTER_WIDTH_PRESETS[tier]
            } else if is_text {
                FONT_SIZE_PRESETS[tier]
            } else {
                STROKE_WIDTH_PRESETS[tier]
            };
            pill = pill.child(size_dot_btn(
                btn_id,
                SIZE_DOT_DIAMETERS[tier],
                active_tier == tier,
                active_tip(btn_id, size_tips[tier]),
                secondary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(move |this, hovered, _, cx| {
                    this.on_toolbar_btn_hover(btn_id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| {
                    if is_highlighter {
                        this.set_highlighter_width(width, cx);
                    } else if is_text {
                        this.set_font_size(width, cx);
                    } else {
                        this.set_stroke_width(width, cx);
                    }
                }),
            ));
        }
        if show_fill_modes {
            let fill_specs = [
                ("fill-none", ShapeFillMode::None, t.tip_fill_none),
                (
                    "fill-translucent",
                    ShapeFillMode::Translucent,
                    t.tip_fill_translucent,
                ),
                ("fill-solid", ShapeFillMode::Solid, t.tip_fill_solid),
            ];
            pill = pill.child(toolbar_divider(theme));
            for (btn_id, mode, tip_label) in fill_specs {
                pill = pill.child(fill_mode_btn(
                    btn_id,
                    mode,
                    style.fill_mode == mode,
                    active_tip(btn_id, tip_label),
                    secondary_tip_below,
                    tooltip_instant,
                    theme,
                    cx.listener(move |this, hovered, _, cx| {
                        this.on_toolbar_btn_hover(btn_id, *hovered, cx);
                    }),
                    cx.listener(move |this, _, _, cx| this.set_fill_mode(mode, cx)),
                ));
            }
        }
        let no_sub_anim = skip_subbar_anim || reduced_motion_enabled();
        Some(pill.with_animation(
            "captr-style-subbar-anim",
            fast_out_animation(motion::SUBBAR_ENTER_MS),
            move |el, delta| {
                if no_sub_anim {
                    el
                } else {
                    el.opacity(0.15 + 0.85 * delta)
                }
            },
        ))
    } else if show_mosaic_subbar {
        let active_tier = mosaic_size_tier(style);
        let mut pill = subbar_shell("captr-mosaic-subbar", theme)
            // Effect: Pixelate vs Gaussian Blur
            .child(toolbar_text_btn(
                "mosaic-effect-pixel",
                t.tb_mosaic_pixel,
                style.mosaic_style == MosaicStyle::Pixelate,
                true,
                theme,
                cx.listener(|this, _, _, cx| this.set_mosaic_style(MosaicStyle::Pixelate, cx)),
            ))
            .child(toolbar_icon_label_btn(
                "mosaic-effect-blur",
                "icons/droplet.svg",
                t.tb_mosaic_blur,
                style.mosaic_style == MosaicStyle::GaussianBlur,
                None,
                secondary_tip_below,
                tooltip_instant,
                theme,
                |_, _, _| {},
                cx.listener(|this, _, _, cx| this.set_mosaic_style(MosaicStyle::GaussianBlur, cx)),
            ))
            .child(toolbar_divider(theme))
            // Draw shape: Area (rectangle) vs Brush (freehand)
            .child(toolbar_icon_label_btn(
                "mosaic-mode-area",
                "icons/square-dashed.svg",
                t.tb_mosaic_area,
                style.mosaic_draw_mode == MosaicDrawMode::Area,
                None,
                secondary_tip_below,
                tooltip_instant,
                theme,
                |_, _, _| {},
                cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Area, cx)),
            ))
            .child(toolbar_icon_label_btn(
                "mosaic-mode-brush",
                "icons/paintbrush.svg",
                t.tb_mosaic_brush,
                style.mosaic_draw_mode == MosaicDrawMode::Brush,
                None,
                secondary_tip_below,
                tooltip_instant,
                theme,
                |_, _, _| {},
                cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Brush, cx)),
            ))
            .child(toolbar_divider(theme));
        for (tier, &diameter) in SIZE_DOT_DIAMETERS.iter().enumerate() {
            let btn_id = size_ids[tier];
            pill = pill.child(size_dot_btn(
                btn_id,
                diameter,
                active_tier == tier,
                active_tip(btn_id, size_tips[tier]),
                secondary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(move |this, hovered, _, cx| {
                    this.on_toolbar_btn_hover(btn_id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| this.set_mosaic_size_tier(tier, cx)),
            ));
        }
        let no_sub_anim = skip_subbar_anim || reduced_motion_enabled();
        Some(pill.with_animation(
            "captr-mosaic-subbar-anim",
            fast_out_animation(motion::SUBBAR_ENTER_MS),
            move |el, delta| {
                if no_sub_anim {
                    el
                } else {
                    el.opacity(0.15 + 0.85 * delta)
                }
            },
        ))
    } else if show_spotlight_subbar {
        let mut pill = subbar_shell("captr-spotlight-subbar", theme);
        let presets: [(&'static str, &'static str, f64, &'static str); 3] = [
            ("spot-dim-light", "35%", 0.35, t.tip_dim_light),
            ("spot-dim-medium", "55%", 0.55, t.tip_dim_medium),
            ("spot-dim-dark", "75%", 0.75, t.tip_dim_dark),
        ];
        for (btn_id, label, dim, tip) in presets {
            let active = (style.spotlight_dim - dim).abs() < 0.08;
            pill = pill.child(toolbar_spotlight_dim_btn(
                btn_id,
                label,
                active,
                active_tip(btn_id, tip),
                secondary_tip_below,
                tooltip_instant,
                theme,
                cx.listener(move |this, hovered, _, cx| {
                    this.on_toolbar_btn_hover(btn_id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| this.set_spotlight_dim(dim, cx)),
            ));
        }
        let no_sub_anim = skip_subbar_anim || reduced_motion_enabled();
        Some(pill.with_animation(
            "captr-spotlight-subbar-anim",
            fast_out_animation(motion::SUBBAR_ENTER_MS),
            move |el, delta| {
                if no_sub_anim {
                    el
                } else {
                    el.opacity(0.15 + 0.85 * delta)
                }
            },
        ))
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

/// Renders the compact frosted-glass Recording Setup Capsule docked beneath
/// `selection` when the overlay is in `OverlayMode::Record`.
pub fn render_recording_setup_bar(
    selection: LogicalRect,
    display_size: LogicalSize,
    safe_area: SafeAreaInsets,
    options: RecordingOptions,
    lang: ResolvedLanguage,
    theme: SurfaceTheme,
    cx: &mut Context<OverlayToolbarView>,
) -> impl IntoElement {
    let t = strings(lang);
    let audio = options.effective_audio();
    let supports_audio = options.format.supports_audio();
    let bar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let est_w = if supports_audio { 670.0 } else { 440.0 };
    let layout = compute_toolbar_layout_with_insets(
        selection,
        display_size,
        LogicalSize::new(est_w, bar_h),
        LogicalSize::new(est_w, 0.0),
        safe_area,
    );

    type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
    let pill_btn = |id: &'static str, label: String, active: bool, on_click: ClickHandler| {
        let bg = if active { theme.active_bg } else { 0x00000000 };
        let ink = if active {
            theme.ink_primary
        } else {
            theme.ink_muted
        };
        div()
            .id(id)
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(9.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(rgba(bg))
            .hover(move |s| {
                s.bg(rgba(if active {
                    theme.active_bg
                } else {
                    theme.hover_bg
                }))
            })
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(rgba(ink))
            .whitespace_nowrap()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |e, w, cx| on_click(e, w, cx))
            .child(label)
    };

    let mut capsule = div()
        .id("captr-record-setup-bar")
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .h(px(bar_h as f32))
        .px(px(metrics::CAPSULE_PAD))
        .flex()
        .items_center()
        .gap(px(4.0))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .child(pill_btn(
            "rec-fmt-mp4",
            "MP4".to_string(),
            options.format == RecordingFormat::Mp4,
            Box::new(cx.listener(|this, _, _, cx| {
                this.set_recording_format(RecordingFormat::Mp4, cx);
            })),
        ))
        .child(pill_btn(
            "rec-fmt-gif",
            "GIF".to_string(),
            options.format == RecordingFormat::Gif,
            Box::new(cx.listener(|this, _, _, cx| {
                this.set_recording_format(RecordingFormat::Gif, cx);
            })),
        ))
        .child(
            div()
                .w(px(1.0))
                .h(px(16.0))
                .mx(px(2.0))
                .bg(rgba(theme.divider)),
        )
        .child(pill_btn(
            "rec-fps",
            format!("{}fps", options.fps),
            false,
            Box::new(cx.listener(|this, _, _, cx| {
                this.toggle_recording_fps(cx);
            })),
        ));

    if supports_audio {
        capsule = capsule
            .child(pill_btn(
                "rec-codec",
                options.codec.label().to_string(),
                options.codec == captr_core::recording::VideoCodec::Hevc,
                Box::new(cx.listener(|this, _, _, cx| {
                    this.toggle_recording_codec(cx);
                })),
            ))
            .child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(2.0))
                    .bg(rgba(theme.divider)),
            )
            .child(pill_btn(
                "rec-sys-audio",
                t.rec_sys_audio.to_string(),
                audio.capture_system_audio,
                Box::new(cx.listener(|this, _, _, cx| {
                    this.toggle_recording_system_audio(cx);
                })),
            ))
            .child(pill_btn(
                "rec-mic",
                t.rec_mic.to_string(),
                audio.capture_microphone,
                Box::new(cx.listener(|this, _, _, cx| {
                    this.toggle_recording_mic(cx);
                })),
            ));
    }

    capsule = capsule
        .child(
            div()
                .w(px(1.0))
                .h(px(16.0))
                .mx(px(2.0))
                .bg(rgba(theme.divider)),
        )
        .child(pill_btn(
            "rec-clicks",
            t.rec_click_highlight.to_string(),
            options.show_click_highlight,
            Box::new(cx.listener(|this, _, _, cx| {
                this.toggle_recording_click_highlight(cx);
            })),
        ))
        .child(pill_btn(
            "rec-keys",
            t.rec_keystrokes.to_string(),
            options.show_keystrokes,
            Box::new(cx.listener(|this, _, _, cx| {
                this.toggle_recording_keystrokes(cx);
            })),
        ))
        .child(
            div()
                .w(px(1.0))
                .h(px(16.0))
                .mx(px(2.0))
                .bg(rgba(theme.divider)),
        )
        .child(
            div()
                .id("rec-setup-cancel")
                .w(px(metrics::CAPSULE_BTN_SIZE))
                .h(px(metrics::CAPSULE_BTN_SIZE))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .hover(move |s| s.bg(rgba(theme.hover_bg)))
                .active(move |s| s.bg(rgba(theme.press_bg)))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.close_session(cx)))
                .child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(14.0))
                        .text_color(rgba(theme.ink_primary)),
                ),
        )
        .child(
            div()
                .id("rec-setup-start")
                .h(px(metrics::CAPSULE_BTN_SIZE))
                .px(px(11.0))
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .bg(rgba(0xDC2626FF))
                .hover(|s| s.bg(rgba(0xEF4444FF)))
                .active(|s| s.bg(rgba(0xB91C1CFF)))
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_xs()
                .text_color(rgba(0xFFFFFFFF))
                .whitespace_nowrap()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| this.start_recording_and_close(cx)))
                .child(
                    div()
                        .w(px(7.0))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(rgba(0xFFFFFFFF)),
                )
                .child(t.rec_start),
        );

    let mut wrapper = div().absolute().top(px(layout.primary.y as f32));
    if selection.max_x() >= est_w + 8.0 {
        let right_inset = (display_size.width - selection.max_x()).max(8.0);
        wrapper = wrapper.right(px(right_inset as f32));
    } else {
        wrapper = wrapper.left(px(8.0));
    }
    wrapper.child(capsule)
}

fn stroke_width_tier(stroke_width: f64) -> usize {
    if stroke_width < 2.5 {
        0
    } else if stroke_width < 4.5 {
        1
    } else {
        2
    }
}

fn highlighter_width_tier(width: f64) -> usize {
    if width < 13.0 {
        0
    } else if width < 20.0 {
        1
    } else {
        2
    }
}

fn font_size_tier(size: f64) -> usize {
    if size < 16.0 {
        0
    } else if size < 22.0 {
        1
    } else {
        2
    }
}

fn mosaic_size_tier(style: AnnotationStyle) -> usize {
    match style.mosaic_draw_mode {
        MosaicDrawMode::Area => {
            if style.mosaic_block_size < 12 {
                0
            } else if style.mosaic_block_size < 18 {
                1
            } else {
                2
            }
        }
        MosaicDrawMode::Brush => {
            if style.brush_radius < 14.0 {
                0
            } else if style.brush_radius < 22.0 {
                1
            } else {
                2
            }
        }
    }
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

fn estimate_style_subbar_width(show_fill_modes: bool) -> f64 {
    let swatch = f64::from(SWATCH_BTN_SIZE);
    let btn = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut widths = Vec::with_capacity(PRESET_COLORS.len() + 8);
    widths.resize(PRESET_COLORS.len(), swatch);
    widths.push(DIVIDER_OUTER_WIDTH);
    widths.extend([btn, btn, btn]);
    if show_fill_modes {
        widths.push(DIVIDER_OUTER_WIDTH);
        widths.extend([btn, btn, btn]);
    }
    estimate_capsule_width(&widths)
}

fn estimate_mosaic_subbar_width(
    pixel_label: &str,
    blur_label: &str,
    area_label: &str,
    brush_label: &str,
) -> f64 {
    let dot = f64::from(metrics::CAPSULE_BTN_SIZE);
    estimate_capsule_width(&[
        estimate_text_btn_width(pixel_label),
        estimate_icon_label_btn_width(blur_label),
        DIVIDER_OUTER_WIDTH,
        estimate_icon_label_btn_width(area_label),
        estimate_icon_label_btn_width(brush_label),
        DIVIDER_OUTER_WIDTH,
        dot,
        dot,
        dot,
    ])
}

fn estimate_spotlight_subbar_width() -> f64 {
    estimate_capsule_width(&[
        estimate_text_btn_width("35%"),
        estimate_text_btn_width("55%"),
        estimate_text_btn_width("75%"),
    ])
}

fn subbar_shell(id: &'static str, theme: SurfaceTheme) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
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
        })
}

fn wrap_with_tooltip(
    el: gpui_kit::Stateful<gpui_kit::Div>,
    tip_text: Option<&'static str>,
    tip_below: bool,
    instant: bool,
    theme: SurfaceTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let Some(label) = tip_text else {
        return el;
    };
    let mut anchor = div().absolute().left_0().right_0().flex().justify_center();
    anchor = if tip_below {
        anchor.top(px(metrics::CAPSULE_BTN_SIZE + 8.0))
    } else {
        anchor.bottom(px(metrics::CAPSULE_BTN_SIZE + 8.0))
    };
    let no_anim = instant || reduced_motion_enabled();
    el.relative().child(
        anchor.child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgba(theme.bg))
                .border_1()
                .border_color(rgba(theme.hairline))
                .shadow(floating_capsule_shadow_for(theme.is_dark))
                .text_color(rgba(theme.ink_primary))
                .text_size(px(11.0))
                .whitespace_nowrap()
                .child(label)
                .with_animation(
                    "captr-toolbar-tip-anim",
                    fast_out_animation(motion::SUBBAR_ENTER_MS),
                    move |tip, delta| {
                        if no_anim {
                            tip
                        } else {
                            tip.opacity(0.15 + 0.85 * delta)
                        }
                    },
                ),
        ),
    )
}

#[allow(clippy::too_many_arguments)]
fn size_dot_btn(
    id: &'static str,
    dot_diameter: f32,
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let dot_color = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(dot_diameter))
                .h(px(dot_diameter))
                .rounded_full()
                .bg(dot_color),
        );

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

#[allow(clippy::too_many_arguments)]
fn fill_mode_btn(
    id: &'static str,
    mode: ShapeFillMode,
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let ink = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let fill_bg = match mode {
        ShapeFillMode::None => rgba(0x00000000),
        ShapeFillMode::Translucent => rgba(theme.icon_faint),
        ShapeFillMode::Solid => ink,
    };

    let el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(2.5))
                .bg(fill_bg)
                .border_1()
                .border_color(ink),
        );

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

fn toolbar_numbered_btn(
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id("tool-numbered")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .border_1()
                .border_color(fg)
                .flex()
                .items_center()
                .justify_center()
                .text_color(fg)
                .text_size(px(10.0))
                .child("1"),
        );

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

fn toolbar_mosaic_btn(
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let solid = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let faint = rgba(theme.icon_faint);

    // Classic 3×3 checkerboard mosaic icon (14×14px: three 4px cells + two 1px gaps).
    let mut grid = div().w(px(14.0)).h(px(14.0)).flex().flex_col().gap(px(1.0));
    for row in 0..3 {
        let mut r = div().flex().gap(px(1.0));
        for col in 0..3 {
            let color = if (row + col) % 2 == 0 { solid } else { faint };
            r = r.child(div().w(px(4.0)).h(px(4.0)).rounded(px(0.75)).bg(color));
        }
        grid = grid.child(r);
    }

    let el = div()
        .id("tool-mosaic")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(grid);

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

fn toolbar_spotlight_btn(
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let ink = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let frame = div()
        .w(px(15.0))
        .h(px(15.0))
        .rounded(px(3.5))
        .border_1()
        .border_color(ink)
        .bg(rgba(theme.icon_faint))
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(7.0)).h(px(7.0)).rounded(px(2.0)).bg(ink));

    let el = div()
        .id("tool-spotlight")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(frame);

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

#[allow(clippy::too_many_arguments)]
fn toolbar_spotlight_dim_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(label);

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

#[allow(clippy::too_many_arguments)]
fn toolbar_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    enabled: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(theme.ink_disabled)
    } else if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let mut el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .on_hover(on_hover)
        .child(svg().path(icon_path).size(px(15.0)).text_color(fg));

    if enabled {
        el = el
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .on_click(on_click);
    }
    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

#[allow(clippy::too_many_arguments)]
fn toolbar_icon_label_btn(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    tip_text: Option<&'static str>,
    tip_below: bool,
    tip_instant: bool,
    theme: SurfaceTheme,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .text_color(fg)
        .text_xs()
        .on_hover(on_hover)
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(14.0)).text_color(fg))
        .child(label);

    wrap_with_tooltip(el, tip_text, tip_below, tip_instant, theme)
}

fn toolbar_text_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    enabled: bool,
    theme: SurfaceTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(theme.ink_disabled)
    } else if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let mut el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(label);

    if enabled {
        el = el
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .on_click(on_click);
    }
    el
}

fn toolbar_divider(theme: SurfaceTheme) -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(theme.divider))
}
