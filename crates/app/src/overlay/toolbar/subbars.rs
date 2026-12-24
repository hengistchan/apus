//! Secondary annotation options strip (color swatches, size presets, fill
//! mode, mosaic/blur controls, and spotlight dim presets).

use apus_core::annotation::{
    AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
};
use nsh_base::button;
use nsh_core::element::ComponentBuilder;
use nsh_core::prelude::{AnyElement, Cursor, IntoElement, ParentElement, Styled, px, rgba, view};

use super::components::{
    ButtonState, SIZE_DOT_DIAMETERS, SWATCH_BTN_SIZE, capsule_container, divider, icon_button,
    icon_label_button, size_dot_button, tool_button,
};
use crate::i18n::Strings;
use crate::icons::{ICON_PAINTBRUSH, stroke_icon};
use crate::overlay::icons::{ICON_DROPLET, ICON_SQUARE_DASHED, fill_mode_icon};
use crate::overlay::state::{COLOR_PALETTE, OverlayController};
use crate::theme::SurfaceTheme;

/// Returns the active size tier (`0` = S, `1` = M, `2` = L) for a given tool
/// and [`AnnotationStyle`].
#[must_use]
pub(super) fn active_size_tier(tool: AnnotationTool, style: AnnotationStyle) -> u8 {
    match tool {
        AnnotationTool::Mosaic => match style.mosaic_draw_mode {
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
        },
        AnnotationTool::Highlighter => {
            if style.highlighter_width < 13.0 {
                0
            } else if style.highlighter_width < 20.0 {
                1
            } else {
                2
            }
        }
        AnnotationTool::Text => {
            if style.font_size < 16.0 {
                0
            } else if style.font_size < 22.0 {
                1
            } else {
                2
            }
        }
        _ => {
            if style.stroke_width < 2.5 {
                0
            } else if style.stroke_width < 4.5 {
                1
            } else {
                2
            }
        }
    }
}

pub(super) fn build_secondary_options_bar(
    ctrl: &OverlayController,
    tool: AnnotationTool,
    style: AnnotationStyle,
    theme: SurfaceTheme,
    s: &Strings,
) -> AnyElement {
    let mut bar = capsule_container(theme);
    let tier = active_size_tier(tool, style);

    match tool {
        AnnotationTool::Mosaic => {
            let c1 = ctrl.clone();
            bar = bar.child(tool_button(
                "mosaic-effect-pixel",
                s.tb_mosaic_pixel,
                s.tb_mosaic_pixel,
                style.mosaic_style == MosaicStyle::Pixelate,
                false,
                theme,
                move || c1.set_mosaic_style(MosaicStyle::Pixelate),
            ));
            let blur_active = style.mosaic_style == MosaicStyle::GaussianBlur;
            let blur_ink = if blur_active {
                theme.ink_strong
            } else {
                theme.ink_primary
            };
            let c2 = ctrl.clone();
            bar = bar.child(icon_label_button(
                "mosaic-effect-blur",
                stroke_icon(ICON_DROPLET, blur_ink, 14),
                s.tb_mosaic_blur,
                s.tb_mosaic_blur,
                blur_active,
                theme,
                move || c2.set_mosaic_style(MosaicStyle::GaussianBlur),
            ));
            bar = bar.child(divider(theme));
            let area_active = style.mosaic_draw_mode == MosaicDrawMode::Area;
            let area_ink = if area_active {
                theme.ink_strong
            } else {
                theme.ink_primary
            };
            let c3 = ctrl.clone();
            bar = bar.child(icon_label_button(
                "mosaic-mode-area",
                stroke_icon(ICON_SQUARE_DASHED, area_ink, 14),
                s.tb_mosaic_area,
                s.tb_mosaic_area,
                area_active,
                theme,
                move || c3.set_mosaic_draw_mode(MosaicDrawMode::Area),
            ));
            let brush_active = style.mosaic_draw_mode == MosaicDrawMode::Brush;
            let brush_ink = if brush_active {
                theme.ink_strong
            } else {
                theme.ink_primary
            };
            let c4 = ctrl.clone();
            bar = bar.child(icon_label_button(
                "mosaic-mode-brush",
                stroke_icon(ICON_PAINTBRUSH, brush_ink, 14),
                s.tb_mosaic_brush,
                s.tb_mosaic_brush,
                brush_active,
                theme,
                move || c4.set_mosaic_draw_mode(MosaicDrawMode::Brush),
            ));
            bar = bar.child(divider(theme));
            bar = append_size_presets(bar, ctrl, tier, theme, s);
        }
        AnnotationTool::Spotlight => {
            for (id, label, tip, dim) in [
                ("spot-dim-light", "35%", s.tip_dim_light, 0.35_f64),
                ("spot-dim-medium", "55%", s.tip_dim_medium, 0.55_f64),
                ("spot-dim-dark", "75%", s.tip_dim_dark, 0.75_f64),
            ] {
                let c = ctrl.clone();
                let active = (style.spotlight_dim - dim).abs() < 0.08;
                bar = bar.child(tool_button(
                    id,
                    label,
                    tip,
                    active,
                    false,
                    theme,
                    move || {
                        c.set_spotlight_dim(dim);
                    },
                ));
            }
        }
        _ => {
            // Color swatches with hover & active feedback.
            for (swatch_idx, &swatch) in COLOR_PALETTE.iter().enumerate() {
                let packed = (u32::from(swatch.r) << 24)
                    | (u32::from(swatch.g) << 16)
                    | (u32::from(swatch.b) << 8)
                    | u32::from(swatch.a);
                let is_selected = style.color == swatch;
                let swatch_label = format!("#{:02X}{:02X}{:02X}", swatch.r, swatch.g, swatch.b);
                let swatch_test_id = format!("color-swatch-{swatch_idx}");
                let ring = if is_selected {
                    theme.ink_strong
                } else {
                    0x00000000
                };
                let swatch_border = if theme.is_dark {
                    if swatch.r < 48 && swatch.g < 48 && swatch.b < 48 {
                        0xFFFFFF4D
                    } else {
                        0xFFFFFF29
                    }
                } else {
                    0x00000026
                };
                let hover_bg = theme.hover_bg;
                let press_bg = theme.press_bg;
                let c = ctrl.clone();
                bar = bar.child(
                    button()
                        .test_id(&swatch_test_id)
                        .accessibility_label(Some(swatch_label.into()))
                        .w(px(SWATCH_BTN_SIZE))
                        .h(px(SWATCH_BTN_SIZE))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(SWATCH_BTN_SIZE * 0.5))
                        .border_1()
                        .border_color(rgba(ring))
                        .cursor(Cursor::Pointer)
                        .hover(move |s| s.bg(rgba(hover_bg)))
                        .active(move |s| s.bg(rgba(press_bg)))
                        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
                        .on_press(move |_: &()| c.set_color(swatch))
                        .child(
                            view()
                                .w(px(13.0))
                                .h(px(13.0))
                                .rounded(px(7.0))
                                .bg(rgba(packed))
                                .border_1()
                                .border_color(rgba(swatch_border)),
                        ),
                );
            }

            bar = bar.child(divider(theme));

            // Proportional dot size presets (5px / 8px / 11px).
            bar = append_size_presets(bar, ctrl, tier, theme, s);

            // Vector fill-mode icons for Rectangle / Ellipse.
            if matches!(tool, AnnotationTool::Rectangle | AnnotationTool::Ellipse) {
                bar = bar.child(divider(theme));
                for (id, tip, mode) in [
                    ("fill-none", s.tip_fill_none, ShapeFillMode::None),
                    (
                        "fill-translucent",
                        s.tip_fill_translucent,
                        ShapeFillMode::Translucent,
                    ),
                    ("fill-solid", s.tip_fill_solid, ShapeFillMode::Solid),
                ] {
                    let is_active = style.fill_mode == mode;
                    let ink = if is_active {
                        theme.ink_strong
                    } else {
                        theme.ink_primary
                    };
                    let c = ctrl.clone();
                    bar = bar.child(icon_button(
                        id,
                        fill_mode_icon(mode, ink, theme.icon_faint, 14),
                        14.0,
                        tip,
                        ButtonState::active(is_active),
                        theme,
                        move || c.set_fill_mode(mode),
                    ));
                }
            }
        }
    }

    bar.into_element()
}

fn append_size_presets(
    mut bar: nsh_core::prelude::View,
    ctrl: &OverlayController,
    active_idx: u8,
    theme: SurfaceTheme,
    s: &Strings,
) -> nsh_core::prelude::View {
    let specs: [(u8, &'static str, f32, &'static str); 3] = [
        (0, "size-dot-s", SIZE_DOT_DIAMETERS[0], s.tip_size_small),
        (1, "size-dot-m", SIZE_DOT_DIAMETERS[1], s.tip_size_medium),
        (2, "size-dot-l", SIZE_DOT_DIAMETERS[2], s.tip_size_large),
    ];
    for (idx, test_id, diameter, tip) in specs {
        let c = ctrl.clone();
        bar = bar.child(size_dot_button(
            test_id,
            diameter,
            tip,
            active_idx == idx,
            theme,
            move || c.set_size_preset(idx),
        ));
    }
    bar
}
