//! Detached secondary options sub-pills (style/color/size/fill, mosaic/blur,
//! and spotlight dimness) rendered adjacent to the primary capture toolbar.

use captr_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
};
use captr_core::image::RgbaColor;
use captr_core::settings::ResolvedLanguage;
use gpui_kit::{
    AnimationExt, AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    StatefulInteractiveElement, Styled, div, px, rgba,
};

use super::super::canvas::pack_rgba;
use super::super::toolbar_view::OverlayToolbarView;
use super::widgets::{
    BtnChrome, fill_mode_btn, size_dot_btn, subbar_shell, toolbar_divider, toolbar_icon_label_btn,
    toolbar_spotlight_dim_btn, toolbar_text_btn,
};
use super::{
    DIVIDER_OUTER_WIDTH, estimate_capsule_width, estimate_icon_label_btn_width,
    estimate_text_btn_width,
};
use crate::i18n::strings;
use crate::tokens::{SurfaceTheme, fast_out_animation, metrics, motion, reduced_motion_enabled};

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

const SIZE_IDS: [&str; 3] = ["size-dot-s", "size-dot-m", "size-dot-l"];

/// Shared inputs for rendering a detached secondary toolbar pill.
#[derive(Clone, Copy)]
pub(super) struct SubbarCtx {
    pub style: AnnotationStyle,
    pub active_tooltip_id: Option<&'static str>,
    pub tip_below: bool,
    pub tip_instant: bool,
    pub skip_subbar_anim: bool,
    pub lang: ResolvedLanguage,
    pub theme: SurfaceTheme,
}

impl SubbarCtx {
    fn chrome(&self, id: &'static str, tip: &'static str) -> BtnChrome {
        BtnChrome::new(
            (self.active_tooltip_id == Some(id)).then_some(tip),
            self.tip_below,
            self.tip_instant,
            self.theme,
        )
    }

    fn chrome_no_tip(&self) -> BtnChrome {
        BtnChrome::new(None, self.tip_below, self.tip_instant, self.theme)
    }
}

pub(super) fn render_style_subbar(
    subbar_tool: AnnotationTool,
    show_fill_modes: bool,
    ctx: SubbarCtx,
    cx: &mut Context<OverlayToolbarView>,
) -> AnyElement {
    let t = strings(ctx.lang);
    let style = ctx.style;
    let theme = ctx.theme;
    let size_tips = [t.tip_size_small, t.tip_size_medium, t.tip_size_large];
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
        let btn_id = SIZE_IDS[tier];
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
            ctx.chrome(btn_id, size_tips[tier]),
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
                ctx.chrome(btn_id, tip_label),
                cx.listener(move |this, hovered, _, cx| {
                    this.on_toolbar_btn_hover(btn_id, *hovered, cx);
                }),
                cx.listener(move |this, _, _, cx| this.set_fill_mode(mode, cx)),
            ));
        }
    }

    let no_sub_anim = ctx.skip_subbar_anim || reduced_motion_enabled();
    pill.with_animation(
        "captr-style-subbar-anim",
        fast_out_animation(motion::SUBBAR_ENTER_MS),
        move |el, delta| {
            if no_sub_anim {
                el
            } else {
                el.opacity(0.15 + 0.85 * delta)
            }
        },
    )
    .into_any_element()
}

pub(super) fn render_mosaic_subbar(
    ctx: SubbarCtx,
    cx: &mut Context<OverlayToolbarView>,
) -> AnyElement {
    let t = strings(ctx.lang);
    let style = ctx.style;
    let theme = ctx.theme;
    let size_tips = [t.tip_size_small, t.tip_size_medium, t.tip_size_large];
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
            ctx.chrome_no_tip(),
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
            ctx.chrome_no_tip(),
            |_, _, _| {},
            cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Area, cx)),
        ))
        .child(toolbar_icon_label_btn(
            "mosaic-mode-brush",
            "icons/paintbrush.svg",
            t.tb_mosaic_brush,
            style.mosaic_draw_mode == MosaicDrawMode::Brush,
            ctx.chrome_no_tip(),
            |_, _, _| {},
            cx.listener(|this, _, _, cx| this.set_mosaic_draw_mode(MosaicDrawMode::Brush, cx)),
        ))
        .child(toolbar_divider(theme));

    for (tier, &diameter) in SIZE_DOT_DIAMETERS.iter().enumerate() {
        let btn_id = SIZE_IDS[tier];
        pill = pill.child(size_dot_btn(
            btn_id,
            diameter,
            active_tier == tier,
            ctx.chrome(btn_id, size_tips[tier]),
            cx.listener(move |this, hovered, _, cx| {
                this.on_toolbar_btn_hover(btn_id, *hovered, cx);
            }),
            cx.listener(move |this, _, _, cx| this.set_mosaic_size_tier(tier, cx)),
        ));
    }

    let no_sub_anim = ctx.skip_subbar_anim || reduced_motion_enabled();
    pill.with_animation(
        "captr-mosaic-subbar-anim",
        fast_out_animation(motion::SUBBAR_ENTER_MS),
        move |el, delta| {
            if no_sub_anim {
                el
            } else {
                el.opacity(0.15 + 0.85 * delta)
            }
        },
    )
    .into_any_element()
}

pub(super) fn render_spotlight_subbar(
    ctx: SubbarCtx,
    cx: &mut Context<OverlayToolbarView>,
) -> AnyElement {
    let t = strings(ctx.lang);
    let mut pill = subbar_shell("captr-spotlight-subbar", ctx.theme);
    let presets: [(&'static str, &'static str, f64, &'static str); 3] = [
        ("spot-dim-light", "35%", 0.35, t.tip_dim_light),
        ("spot-dim-medium", "55%", 0.55, t.tip_dim_medium),
        ("spot-dim-dark", "75%", 0.75, t.tip_dim_dark),
    ];
    for (btn_id, label, dim, tip) in presets {
        let active = (ctx.style.spotlight_dim - dim).abs() < 0.08;
        pill = pill.child(toolbar_spotlight_dim_btn(
            btn_id,
            label,
            active,
            ctx.chrome(btn_id, tip),
            cx.listener(move |this, hovered, _, cx| {
                this.on_toolbar_btn_hover(btn_id, *hovered, cx);
            }),
            cx.listener(move |this, _, _, cx| this.set_spotlight_dim(dim, cx)),
        ));
    }

    let no_sub_anim = ctx.skip_subbar_anim || reduced_motion_enabled();
    pill.with_animation(
        "captr-spotlight-subbar-anim",
        fast_out_animation(motion::SUBBAR_ENTER_MS),
        move |el, delta| {
            if no_sub_anim {
                el
            } else {
                el.opacity(0.15 + 0.85 * delta)
            }
        },
    )
    .into_any_element()
}

pub(super) fn estimate_style_subbar_width(show_fill_modes: bool) -> f64 {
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

pub(super) fn estimate_mosaic_subbar_width(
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

pub(super) fn estimate_spotlight_subbar_width() -> f64 {
    estimate_capsule_width(&[
        estimate_text_btn_width("35%"),
        estimate_text_btn_width("55%"),
        estimate_text_btn_width("75%"),
    ])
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
