//! Inline frosted-glass capture toolbar, detached secondary options strip,
//! OCR action bar, and Screen Recording setup bar.
//!
//! Positioned via `captr_core::annotation::compute_toolbar_layout_with_insets`
//! with display safe-area insets and dynamic capsule width estimation so the
//! secondary options strip always expands away from the selection and never
//! causes the primary bar to jump.

use captr_core::annotation::{
    AnnotationShape, AnnotationStyle, AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode,
    compute_toolbar_layout_with_insets,
};
use captr_core::capture::CapturePhase;
use captr_core::coords::LogicalSize;
use captr_core::recording::{RecordingFormat, VideoCodec};
use captr_core::settings::ResolvedLanguage;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{
    AnyElement, Cursor, Interactive, IntoElement, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, ParentElement, PressEvent, Styled, computed,
    dynamic, image, px, rgba, text, view,
};

use super::icons::{
    ICON_DROPLET, ICON_SQUARE_DASHED, annotation_tool_icon, fill_mode_icon, record_dot_icon,
};
use super::state::{COLOR_PALETTE, OcrUiState, OverlayController};
use crate::bridge::OverlayMode;
use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_CLOSE, ICON_COPY, ICON_DOWNLOAD, ICON_PAINTBRUSH, ICON_PIN, ICON_REDO, ICON_SCAN_TEXT,
    ICON_SCROLL, ICON_UNDO, stroke_icon,
};
use crate::theme::{
    SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_transparency_enabled,
};

const CAPSULE_ITEM_GAP: f64 = 2.0;
const DIVIDER_OUTER_WIDTH: f64 = 7.0; // 1px line + 3px horizontal margin on each side
const SWATCH_BTN_SIZE: f32 = 24.0;
const SIZE_DOT_DIAMETERS: [f32; 3] = [5.0, 8.0, 11.0];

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
    match (lang, all_selected) {
        (ResolvedLanguage::En, false) => "All",
        (ResolvedLanguage::En, true) => "Deselect",
        (ResolvedLanguage::ZhCn, false) => "全选",
        (ResolvedLanguage::ZhCn, true) => "取消全选",
    }
}

/// Localized tooltip for the OCR "Select All" / "Deselect All" toggle button.
#[must_use]
const fn ocr_select_toggle_tip(lang: ResolvedLanguage, all_selected: bool) -> &'static str {
    match (lang, all_selected) {
        (ResolvedLanguage::En, false) => "Select All (Cmd+A)",
        (ResolvedLanguage::En, true) => "Deselect All",
        (ResolvedLanguage::ZhCn, false) => "全选 (Cmd+A)",
        (ResolvedLanguage::ZhCn, true) => "取消全选",
    }
}

/// Localized tooltip for closing the overlay.
#[must_use]
const fn close_overlay_tip(lang: ResolvedLanguage) -> &'static str {
    match lang {
        ResolvedLanguage::En => "Close (Esc)",
        ResolvedLanguage::ZhCn => "关闭 (Esc)",
    }
}

/// Localized tooltip for exiting OCR mode.
#[must_use]
const fn exit_ocr_tip(lang: ResolvedLanguage) -> &'static str {
    match lang {
        ResolvedLanguage::En => "Exit OCR (Esc)",
        ResolvedLanguage::ZhCn => "退出 OCR (Esc)",
    }
}

/// Builds a frosted macOS capsule container with concentric outer radius and
/// drop shadow.
fn capsule_container(theme: SurfaceTheme) -> nsh_core::prelude::View {
    let mut box_view = view()
        .flex_row()
        .items_center()
        .gap(px(CAPSULE_ITEM_GAP as f32))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark));

    if !reduced_transparency_enabled() {
        let mut backdrop = MacOsBackdrop::default();
        backdrop.material = MacOsBackdropMaterial::HudWindow;
        backdrop.blending = MacOsBackdropBlending::WithinWindow;
        backdrop.state = MacOsBackdropState::Active;
        box_view = box_view.macos_backdrop(backdrop);
    }
    box_view
}

/// Compact tooltip pill element for toolbar buttons.
fn tooltip_pill(label: &str, theme: SurfaceTheme) -> AnyElement {
    view()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .child(
            text(label.to_string())
                .text_size(px(11.0))
                .text_color(rgba(theme.ink_primary)),
        )
        .into_element()
}

/// Square icon-only toolbar button (`30×30px`) with hover & `:active` feedback.
#[allow(clippy::too_many_arguments)]
fn icon_button(
    test_id: &'static str,
    icon_src: ImageSrc,
    icon_size: f32,
    tooltip: &str,
    active: bool,
    disabled: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };

    let mut btn = view()
        .test_id(test_id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .tooltip(tooltip_pill(tooltip, theme))
        .child(image(icon_src).w(px(icon_size)).h(px(icon_size)));

    if !disabled {
        let hover_bg = if active {
            theme.active_bg
        } else {
            theme.hover_bg
        };
        let press_bg = theme.press_bg;
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(move |s| s.bg(rgba(hover_bg)))
            .active(move |s| s.bg(rgba(press_bg)))
            .on_press(move |_: &PressEvent| on_press());
    }

    btn.into_element()
}

/// Icon + compact label toolbar button (e.g. OCR) with hover & `:active` feedback.
#[allow(clippy::too_many_arguments)]
fn icon_label_button(
    test_id: &'static str,
    icon_src: ImageSrc,
    label: &str,
    tooltip: &str,
    active: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let ink = if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };
    let hover_bg = if active {
        theme.active_bg
    } else {
        theme.hover_bg
    };
    let press_bg = theme.press_bg;

    view()
        .test_id(test_id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &PressEvent| on_press())
        .child(image(icon_src).w(px(14.0)).h(px(14.0)))
        .child(
            text(label.to_string())
                .text_size(px(12.0))
                .text_color(rgba(ink)),
        )
        .into_element()
}

/// Compact text pill toolbar button (e.g. `35%`, `MP4`, `Pixel`, `All`) with
/// hover & `:active` feedback.
#[allow(clippy::too_many_arguments)]
fn tool_button(
    test_id: &'static str,
    label: &str,
    tooltip: &str,
    active: bool,
    disabled: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let ink = if disabled {
        theme.ink_disabled
    } else if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };

    let mut btn = view()
        .test_id(test_id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .min_w(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .tooltip(tooltip_pill(tooltip, theme))
        .child(
            text(label.to_string())
                .text_size(px(12.0))
                .text_color(rgba(ink)),
        );

    if !disabled {
        let hover_bg = if active {
            theme.active_bg
        } else {
            theme.hover_bg
        };
        let press_bg = theme.press_bg;
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(move |s| s.bg(rgba(hover_bg)))
            .active(move |s| s.bg(rgba(press_bg)))
            .on_press(move |_: &PressEvent| on_press());
    }

    btn.into_element()
}

/// Proportional dot button (`5px / 8px / 11px`) for stroke, brush, font, and
/// mosaic block size presets.
fn size_dot_button(
    test_id: &'static str,
    dot_diameter: f32,
    tooltip: &str,
    active: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };
    let dot_color = if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let hover_bg = if active {
        theme.active_bg
    } else {
        theme.hover_bg
    };
    let press_bg = theme.press_bg;

    view()
        .test_id(test_id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &PressEvent| on_press())
        .child(
            view()
                .w(px(dot_diameter))
                .h(px(dot_diameter))
                .rounded(px(dot_diameter * 0.5))
                .bg(rgba(dot_color)),
        )
        .into_element()
}

/// Primary CTA button (Copy / Copy Text / Start Recording) with optional icon,
/// hover, and `:active` feedback.
#[allow(clippy::too_many_arguments)]
fn cta_button(
    test_id: &'static str,
    icon_src: Option<ImageSrc>,
    label: &str,
    tooltip: &str,
    theme: SurfaceTheme,
    accent_override: Option<(u32, u32, u32)>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let (bg_color, hover_bg, press_bg) =
        accent_override.unwrap_or((theme.cta_bg, theme.cta_hover_bg, theme.cta_press_bg));

    let mut btn = view()
        .test_id(test_id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &PressEvent| on_press());

    if let Some(src) = icon_src {
        btn = btn.child(image(src).w(px(13.0)).h(px(13.0)));
    }

    btn.child(
        text(label.to_string())
            .text_size(px(12.0))
            .text_color(rgba(theme.cta_ink)),
    )
    .into_element()
}

/// 1px vertical hairline divider inside a toolbar capsule.
fn divider(theme: SurfaceTheme) -> AnyElement {
    view()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(theme.divider))
        .into_element()
}

/// Estimates horizontal text width for ASCII and CJK labels in 12px system font.
#[must_use]
fn estimate_label_width(label: &str) -> f64 {
    label
        .chars()
        .map(|ch| if ch.is_ascii() { 7.0 } else { 12.0 })
        .sum()
}

#[must_use]
fn estimate_icon_label_btn_width(label: &str) -> f64 {
    18.0 + 14.0 + 5.0 + estimate_label_width(label)
}

#[must_use]
fn estimate_text_btn_width(label: &str) -> f64 {
    18.0 + estimate_label_width(label)
}

#[must_use]
fn estimate_capsule_width(item_widths: &[f64]) -> f64 {
    let outer_chrome = f64::from(metrics::CAPSULE_PAD * 2.0 + 2.0);
    let gaps = CAPSULE_ITEM_GAP * item_widths.len().saturating_sub(1) as f64;
    let items: f64 = item_widths.iter().sum();
    (outer_chrome + gaps + items).ceil()
}

#[must_use]
fn estimate_primary_toolbar_width(
    visible_tool_count: usize,
    ocr_label: &str,
    copy_label: &str,
) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut items = Vec::with_capacity(visible_tool_count + 10);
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
        icon, // close
    ]);
    estimate_capsule_width(&items)
}

#[must_use]
fn estimate_style_subbar_width(show_fill_modes: bool) -> f64 {
    let swatch = f64::from(SWATCH_BTN_SIZE);
    let btn = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut widths = Vec::with_capacity(COLOR_PALETTE.len() + 8);
    widths.resize(COLOR_PALETTE.len(), swatch);
    widths.push(DIVIDER_OUTER_WIDTH);
    widths.extend([btn, btn, btn]);
    if show_fill_modes {
        widths.push(DIVIDER_OUTER_WIDTH);
        widths.extend([btn, btn, btn]);
    }
    estimate_capsule_width(&widths)
}

#[must_use]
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

#[must_use]
fn estimate_spotlight_subbar_width() -> f64 {
    estimate_capsule_width(&[
        estimate_text_btn_width("35%"),
        estimate_text_btn_width("55%"),
        estimate_text_btn_width("75%"),
    ])
}

#[must_use]
fn estimate_ocr_subbar_width(count_label: &str, all_label: &str, copy_text_label: &str) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    estimate_capsule_width(&[
        12.0 + estimate_label_width(count_label),
        estimate_text_btn_width(all_label),
        estimate_icon_label_btn_width(copy_text_label),
        icon,
    ])
}

#[must_use]
fn estimate_recording_bar_width(
    opts: captr_core::recording::RecordingOptions,
    s: &crate::i18n::Strings,
) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    let fps_label = format!("{}fps", opts.fps);
    let mut items = vec![
        estimate_text_btn_width("MP4"),
        estimate_text_btn_width("GIF"),
        DIVIDER_OUTER_WIDTH,
        estimate_text_btn_width(&fps_label),
    ];
    if opts.format == RecordingFormat::Mp4 {
        let codec_label = match opts.codec {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
        };
        items.push(estimate_text_btn_width(codec_label));
        items.push(DIVIDER_OUTER_WIDTH);
        items.push(estimate_text_btn_width(s.rec_sys_audio));
        items.push(estimate_text_btn_width(s.rec_mic));
    }
    items.push(DIVIDER_OUTER_WIDTH);
    items.push(estimate_text_btn_width(s.rec_click_highlight));
    items.push(estimate_text_btn_width(s.rec_keystrokes));
    items.push(DIVIDER_OUTER_WIDTH);
    items.push(icon); // cancel
    items.push(estimate_icon_label_btn_width(s.rec_start));
    estimate_capsule_width(&items)
}

/// Returns the active size tier (`0` = S, `1` = M, `2` = L) for a given tool
/// and [`AnnotationStyle`].
#[must_use]
fn active_size_tier(tool: AnnotationTool, style: AnnotationStyle) -> u8 {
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

/// Renders the inline capture toolbar (and secondary options strip, OCR bar,
/// or Recording Setup bar) whenever a selection is locked in (`CapturePhase::Selected`).
pub fn overlay_toolbar(ctrl: OverlayController) -> AnyElement {
    let session_sig = ctrl.session;
    let tool_sig = ctrl.active_tool;
    let style_sig = ctrl.style;
    let ann_sig = ctrl.annotations;
    let ocr_sig = ctrl.ocr;
    let rec_sig = ctrl.recording_options;
    let settings_sig = ctrl.bridge.settings;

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
        let ocr_state = ocr_sig.get();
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

        let layout = compute_toolbar_layout_with_insets(
            sel_rect,
            display_size,
            LogicalSize::new(primary_w, toolbar_h),
            LogicalSize::new(secondary_w, secondary_h),
            safe_area,
        );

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
                is_active,
                false,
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
            false,
            !can_undo,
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
            false,
            !can_redo,
            theme,
            move || c_redo.redo(),
        ));

        primary = primary.child(divider(theme));

        // 3. OCR, Scroll, Pin, Save, Copy CTA, Close.
        let ocr_active = !matches!(ocr_state, OcrUiState::Idle);
        let ocr_ink = if ocr_active {
            theme.ink_strong
        } else {
            theme.ink_primary
        };
        let c_ocr = ctrl.clone();
        primary = primary.child(icon_label_button(
            "action-ocr",
            stroke_icon(ICON_SCAN_TEXT, ocr_ink, 14),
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
            false,
            false,
            theme,
            move || c_scroll.start_scroll(),
        ));
        let c_pin = ctrl.clone();
        primary = primary.child(icon_button(
            "action-pin",
            stroke_icon(ICON_PIN, theme.ink_primary, 15),
            15.0,
            s.tip_pin,
            false,
            false,
            theme,
            move || c_pin.spawn_pin(),
        ));
        let c_save = ctrl.clone();
        primary = primary.child(icon_button(
            "action-save",
            stroke_icon(ICON_DOWNLOAD, theme.ink_primary, 15),
            15.0,
            s.tip_save,
            false,
            false,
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
            false,
            false,
            theme,
            move || c_close.bridge.close_overlay(),
        ));

        let mut root = view().child(
            view()
                .absolute()
                .left(px(layout.primary.x as f32))
                .top(px(layout.primary.y as f32))
                .z_index(50)
                .child(primary),
        );

        // 4. Detached secondary bar (OCR actions OR active / selected-shape annotation options).
        if let OcrUiState::Ready(ref layer) = ocr_state {
            let mut ocr_bar = capsule_container(theme);
            let count_label = if layer.has_selection() {
                format!("{}/{}", layer.selected_count(), layer.len())
            } else {
                format!("{}", layer.len())
            };
            ocr_bar = ocr_bar.child(
                view().px(px(6.0)).child(
                    text(count_label)
                        .text_size(px(11.0))
                        .text_color(rgba(theme.ink_muted)),
                ),
            );
            let all_selected = !layer.is_empty() && layer.selected_count() == layer.len();
            let c_all = ctrl.clone();
            ocr_bar = ocr_bar.child(tool_button(
                "action-ocr-select-toggle",
                ocr_select_toggle_label(lang, all_selected),
                ocr_select_toggle_tip(lang, all_selected),
                all_selected,
                false,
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
            let c_copy_txt = ctrl.clone();
            ocr_bar = ocr_bar.child(cta_button(
                "action-ocr-copy",
                Some(stroke_icon(ICON_COPY, theme.cta_ink, 13)),
                s.tb_copy_text,
                s.tb_copy_text,
                theme,
                None,
                move || c_copy_txt.copy_ocr_text(),
            ));
            let c_exit = ctrl.clone();
            ocr_bar = ocr_bar.child(icon_button(
                "action-ocr-exit",
                stroke_icon(ICON_CLOSE, theme.ink_primary, 14),
                14.0,
                exit_ocr_tip(lang),
                false,
                false,
                theme,
                move || {
                    c_exit.cancel_ocr();
                },
            ));

            root = root.child(
                view()
                    .absolute()
                    .left(px(layout.secondary.x as f32))
                    .top(px(layout.secondary.y as f32))
                    .z_index(49)
                    .child(ocr_bar),
            );
        } else if subbar_tool != AnnotationTool::Select {
            let secondary = build_secondary_options_bar(&ctrl, subbar_tool, subbar_style, theme, s);
            root = root.child(
                view()
                    .absolute()
                    .left(px(layout.secondary.x as f32))
                    .top(px(layout.secondary.y as f32))
                    .z_index(49)
                    .child(secondary),
            );
        }

        root.into_element()
    })
}

fn build_secondary_options_bar(
    ctrl: &OverlayController,
    tool: AnnotationTool,
    style: AnnotationStyle,
    theme: SurfaceTheme,
    s: &crate::i18n::Strings,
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
            for &swatch in COLOR_PALETTE {
                let packed = (u32::from(swatch.r) << 24)
                    | (u32::from(swatch.g) << 16)
                    | (u32::from(swatch.b) << 8)
                    | u32::from(swatch.a);
                let is_selected = style.color == swatch;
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
                    view()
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
                        .on_press(move |_: &PressEvent| c.set_color(swatch))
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
                        is_active,
                        false,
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
    s: &crate::i18n::Strings,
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

fn render_recording_setup_bar(
    ctrl: &OverlayController,
    sel_rect: captr_core::coords::LogicalRect,
    display_size: LogicalSize,
    safe_area: captr_core::coords::SafeAreaInsets,
    opts: captr_core::recording::RecordingOptions,
    theme: SurfaceTheme,
    s: &crate::i18n::Strings,
) -> AnyElement {
    let bar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let max_w = (display_size.width - 16.0).max(200.0);
    let bar_w = estimate_recording_bar_width(opts, s).min(max_w);
    let layout = compute_toolbar_layout_with_insets(
        sel_rect,
        display_size,
        LogicalSize::new(bar_w, bar_h),
        LogicalSize::new(bar_w, 0.0),
        safe_area,
    );

    let mut bar = capsule_container(theme);

    let c_mp4 = ctrl.clone();
    bar = bar.child(tool_button(
        "rec-fmt-mp4",
        "MP4",
        "MP4 Video",
        opts.format == RecordingFormat::Mp4,
        false,
        theme,
        move || c_mp4.set_recording_format(RecordingFormat::Mp4),
    ));
    let c_gif = ctrl.clone();
    bar = bar.child(tool_button(
        "rec-fmt-gif",
        "GIF",
        "Animated GIF",
        opts.format == RecordingFormat::Gif,
        false,
        theme,
        move || c_gif.set_recording_format(RecordingFormat::Gif),
    ));

    bar = bar.child(divider(theme));

    let fps_label = format!("{}fps", opts.fps);
    let c_fps = ctrl.clone();
    bar = bar.child(tool_button(
        "rec-fps",
        &fps_label,
        "Toggle Frame Rate",
        false,
        false,
        theme,
        move || c_fps.toggle_recording_fps(),
    ));

    if opts.format == RecordingFormat::Mp4 {
        let codec_label = match opts.codec {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
        };
        let c_codec = ctrl.clone();
        bar = bar.child(tool_button(
            "rec-codec",
            codec_label,
            "Toggle Video Codec",
            opts.codec == VideoCodec::Hevc,
            false,
            theme,
            move || c_codec.toggle_recording_codec(),
        ));

        bar = bar.child(divider(theme));

        let c_sys = ctrl.clone();
        bar = bar.child(tool_button(
            "rec-sys-audio",
            s.rec_sys_audio,
            s.rec_sys_audio,
            opts.audio.capture_system_audio,
            false,
            theme,
            move || c_sys.toggle_recording_system_audio(),
        ));
        let c_mic = ctrl.clone();
        bar = bar.child(tool_button(
            "rec-mic",
            s.rec_mic,
            s.rec_mic,
            opts.audio.capture_microphone,
            false,
            theme,
            move || c_mic.toggle_recording_mic(),
        ));
    }

    bar = bar.child(divider(theme));

    let c_click = ctrl.clone();
    bar = bar.child(tool_button(
        "rec-clicks",
        s.rec_click_highlight,
        s.rec_click_highlight,
        opts.show_click_highlight,
        false,
        theme,
        move || c_click.toggle_recording_click_highlight(),
    ));
    let c_keys = ctrl.clone();
    bar = bar.child(tool_button(
        "rec-keys",
        s.rec_keystrokes,
        s.rec_keystrokes,
        opts.show_keystrokes,
        false,
        theme,
        move || c_keys.toggle_recording_keystrokes(),
    ));

    bar = bar.child(divider(theme));

    let c_cancel = ctrl.clone();
    bar = bar.child(icon_button(
        "rec-cancel",
        stroke_icon(ICON_CLOSE, theme.ink_primary, 14),
        14.0,
        s.rec_cancel,
        false,
        false,
        theme,
        move || c_cancel.bridge.close_overlay(),
    ));
    let c_start = ctrl.clone();
    bar = bar.child(cta_button(
        "rec-start",
        Some(record_dot_icon(theme.cta_ink, 8)),
        s.rec_start,
        "Start Recording (Enter)",
        theme,
        Some((0xDC2626FF, 0xEF4444FF, 0xB91C1CFF)),
        move || c_start.start_recording(),
    ));

    view()
        .absolute()
        .left(px(layout.primary.x as f32))
        .top(px(layout.primary.y as f32))
        .z_index(50)
        .child(bar)
        .into_element()
}
