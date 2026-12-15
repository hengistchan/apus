//! Inline frosted-glass capture toolbar, detached secondary options strip,
//! OCR action bar, and Screen Recording setup bar.
//!
//! Positioned via `captr_core::annotation::compute_toolbar_layout_with_insets`
//! so the secondary options strip always expands away from the selection and
//! never causes the primary bar to jump.

use captr_core::annotation::{
    AnnotationTool, MosaicDrawMode, MosaicStyle, ShapeFillMode, compute_toolbar_layout,
};
use captr_core::capture::CapturePhase;
use captr_core::coords::LogicalSize;
use captr_core::recording::{RecordingFormat, VideoCodec};
use captr_core::settings::ToolbarToolId;
use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, ParentElement, PressEvent, Styled, dynamic, px,
    rgba, text, view,
};

use super::state::{COLOR_PALETTE, OcrUiState, OverlayController};
use crate::bridge::OverlayMode;
use crate::i18n::{resolve_language, strings};
use crate::theme::{
    SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_transparency_enabled,
};

const PRIMARY_H: f64 = 38.0;
const SECONDARY_H: f64 = 36.0;

/// Maps a persisted [`ToolbarToolId`] to its runtime [`AnnotationTool`].
#[must_use]
const fn tool_id_to_annotation(id: ToolbarToolId) -> AnnotationTool {
    match id {
        ToolbarToolId::Rectangle => AnnotationTool::Rectangle,
        ToolbarToolId::Ellipse => AnnotationTool::Ellipse,
        ToolbarToolId::Line => AnnotationTool::Line,
        ToolbarToolId::Arrow => AnnotationTool::Arrow,
        ToolbarToolId::Pen => AnnotationTool::Pen,
        ToolbarToolId::Highlighter => AnnotationTool::Highlighter,
        ToolbarToolId::Mosaic => AnnotationTool::Mosaic,
        ToolbarToolId::Spotlight => AnnotationTool::Spotlight,
        ToolbarToolId::Numbered => AnnotationTool::Numbered,
        ToolbarToolId::Text => AnnotationTool::Text,
    }
}

/// Compact crisp glyph label for each annotation tool button.
#[must_use]
const fn tool_glyph(tool: AnnotationTool) -> &'static str {
    match tool {
        AnnotationTool::Select => "↖",
        AnnotationTool::Rectangle => "□",
        AnnotationTool::Ellipse => "○",
        AnnotationTool::Line => "╱",
        AnnotationTool::Arrow => "↗",
        AnnotationTool::Pen => "✎",
        AnnotationTool::Highlighter => "🖍",
        AnnotationTool::Mosaic => "▦",
        AnnotationTool::Spotlight => "◎",
        AnnotationTool::Numbered => "①",
        AnnotationTool::Text => "T",
    }
}

/// Builds a frosted macOS capsule container with concentric outer radius and
/// drop shadow.
fn capsule_container(theme: SurfaceTheme) -> nsh_core::prelude::View {
    let mut box_view = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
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

/// Compact icon/label toolbar button with hover & active feedback.
fn tool_button(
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

    view()
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .min_w(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &PressEvent| {
            if !disabled {
                on_press();
            }
        })
        .child(
            text(label.to_string())
                .text_size(px(13.0))
                .text_color(rgba(ink)),
        )
        .into_element()
}

/// Primary blue CTA button (Copy / Copy Text / Record).
fn cta_button(
    label: &str,
    tooltip: &str,
    theme: SurfaceTheme,
    accent_override: Option<u32>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = accent_override.unwrap_or(theme.cta_bg);
    view()
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(10.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &PressEvent| on_press())
        .child(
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
        .h(px(18.0))
        .mx(px(3.0))
        .bg(rgba(theme.divider))
        .into_element()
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

    dynamic(move || {
        let session = session_sig.get();
        if session.phase() != CapturePhase::Selected {
            return view().into_element();
        }
        let Some(sel) = session.selection() else {
            return view().into_element();
        };

        let settings = settings_sig.get();
        let theme = ctrl.bridge.surface_theme();
        let lang = resolve_language(settings.language);
        let s = strings(lang);
        let display_size = LogicalSize::new(ctrl.display.bounds.width, ctrl.display.bounds.height);

        if ctrl.mode == OverlayMode::Record {
            return render_recording_setup_bar(
                &ctrl,
                sel.rect(),
                display_size,
                rec_sig.get(),
                theme,
                s,
            );
        }

        let active_tool = tool_sig.get();
        let style = style_sig.get();
        let stack = ann_sig.get();
        let ocr_state = ocr_sig.get();

        let visible_tools = &settings.toolbar.visible_tools;
        let primary_w =
            (visible_tools.len() as f64 * 32.0 + 290.0).clamp(360.0, display_size.width - 16.0);
        let secondary_w = 300.0_f64.min(display_size.width - 16.0);

        let layout = compute_toolbar_layout(
            sel.rect(),
            display_size,
            LogicalSize::new(primary_w, PRIMARY_H),
            LogicalSize::new(secondary_w, SECONDARY_H),
        );

        let mut primary = capsule_container(theme);

        // 1. Annotation tool buttons in user-configured order.
        for &tool_id in visible_tools {
            let tool = tool_id_to_annotation(tool_id);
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
            primary = primary.child(tool_button(
                tool_glyph(tool),
                tip,
                active_tool == tool,
                false,
                theme,
                move || c.select_tool(tool),
            ));
        }

        primary = primary.child(divider(theme));

        // 2. Undo / Redo.
        let c_undo = ctrl.clone();
        primary = primary.child(tool_button(
            "↩",
            s.tip_undo,
            false,
            !stack.can_undo(),
            theme,
            move || c_undo.undo(),
        ));
        let c_redo = ctrl.clone();
        primary = primary.child(tool_button(
            "↪",
            s.tip_redo,
            false,
            !stack.can_redo(),
            theme,
            move || c_redo.redo(),
        ));

        primary = primary.child(divider(theme));

        // 3. OCR, Scroll, Pin, Save, Copy CTA, Close.
        let ocr_active = !matches!(ocr_state, OcrUiState::Idle);
        let c_ocr = ctrl.clone();
        primary = primary.child(tool_button(
            s.tb_ocr,
            s.tip_ocr,
            ocr_active,
            false,
            theme,
            move || c_ocr.trigger_ocr(),
        ));
        let c_scroll = ctrl.clone();
        primary = primary.child(tool_button(
            "↕",
            s.tip_scroll,
            false,
            false,
            theme,
            move || c_scroll.start_scroll(),
        ));
        let c_pin = ctrl.clone();
        primary = primary.child(tool_button(
            s.tb_pin,
            s.tip_pin,
            false,
            false,
            theme,
            move || c_pin.spawn_pin(),
        ));
        let c_save = ctrl.clone();
        primary = primary.child(tool_button(
            s.tb_save,
            s.tip_save,
            false,
            false,
            theme,
            move || c_save.save_png(),
        ));
        let c_copy = ctrl.clone();
        primary = primary.child(cta_button(s.tb_copy, s.tip_copy, theme, None, move || {
            c_copy.copy_to_clipboard();
        }));
        let c_close = ctrl.clone();
        primary = primary.child(tool_button(
            "✕",
            "Close (Esc)",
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

        // 4. Detached secondary bar (OCR actions OR active annotation tool options).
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
            let c_all = ctrl.clone();
            ocr_bar = ocr_bar.child(tool_button(
                "All",
                "Select All (Cmd+A)",
                false,
                false,
                theme,
                move || {
                    c_all.ocr.update(|st| {
                        if let OcrUiState::Ready(l) = st {
                            l.select_all();
                        }
                    });
                },
            ));
            let c_copy_txt = ctrl.clone();
            ocr_bar = ocr_bar.child(cta_button(
                s.tb_copy_text,
                "Copy Recognized Text (Cmd+C)",
                theme,
                None,
                move || c_copy_txt.copy_ocr_text(),
            ));
            let c_exit = ctrl.clone();
            ocr_bar = ocr_bar.child(tool_button(
                "✕",
                "Exit OCR (Esc)",
                false,
                false,
                theme,
                move || {
                    c_exit.ocr.set(OcrUiState::Idle);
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
        } else if active_tool != AnnotationTool::Select {
            let secondary = build_secondary_options_bar(&ctrl, active_tool, style, theme, s);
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
    style: captr_core::annotation::AnnotationStyle,
    theme: SurfaceTheme,
    s: &crate::i18n::Strings,
) -> AnyElement {
    let mut bar = capsule_container(theme);

    match tool {
        AnnotationTool::Mosaic => {
            let c1 = ctrl.clone();
            bar = bar.child(tool_button(
                s.tb_mosaic_pixel,
                s.tb_mosaic_pixel,
                style.mosaic_style == MosaicStyle::Pixelate,
                false,
                theme,
                move || c1.set_mosaic_style(MosaicStyle::Pixelate),
            ));
            let c2 = ctrl.clone();
            bar = bar.child(tool_button(
                s.tb_mosaic_blur,
                s.tb_mosaic_blur,
                style.mosaic_style == MosaicStyle::GaussianBlur,
                false,
                theme,
                move || c2.set_mosaic_style(MosaicStyle::GaussianBlur),
            ));
            bar = bar.child(divider(theme));
            let c3 = ctrl.clone();
            bar = bar.child(tool_button(
                s.tb_mosaic_area,
                s.tb_mosaic_area,
                style.mosaic_draw_mode == MosaicDrawMode::Area,
                false,
                theme,
                move || c3.set_mosaic_draw_mode(MosaicDrawMode::Area),
            ));
            let c4 = ctrl.clone();
            bar = bar.child(tool_button(
                s.tb_mosaic_brush,
                s.tb_mosaic_brush,
                style.mosaic_draw_mode == MosaicDrawMode::Brush,
                false,
                theme,
                move || c4.set_mosaic_draw_mode(MosaicDrawMode::Brush),
            ));
            bar = bar.child(divider(theme));
            bar = append_size_presets(bar, ctrl, style.mosaic_block_size, theme, s);
        }
        AnnotationTool::Spotlight => {
            for (label, tip, dim) in [
                ("35%", s.tip_dim_light, 0.35_f64),
                ("55%", s.tip_dim_medium, 0.55_f64),
                ("75%", s.tip_dim_dark, 0.75_f64),
            ] {
                let c = ctrl.clone();
                let active = (style.spotlight_dim - dim).abs() < 0.08;
                bar = bar.child(tool_button(label, tip, active, false, theme, move || {
                    c.set_spotlight_dim(dim);
                }));
            }
        }
        _ => {
            // Color swatches.
            for &swatch in COLOR_PALETTE {
                let packed = (u32::from(swatch.r) << 24)
                    | (u32::from(swatch.g) << 16)
                    | (u32::from(swatch.b) << 8)
                    | u32::from(swatch.a);
                let is_selected = style.color == swatch;
                let ring = if is_selected {
                    theme.ink_strong
                } else {
                    theme.hairline
                };
                let c = ctrl.clone();
                bar = bar.child(
                    view()
                        .w(px(22.0))
                        .h(px(22.0))
                        .mx(px(2.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(11.0))
                        .border_1()
                        .border_color(rgba(ring))
                        .on_press(move |_: &PressEvent| c.set_color(swatch))
                        .child(
                            view()
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(7.0))
                                .bg(rgba(packed)),
                        ),
                );
            }

            bar = bar.child(divider(theme));

            // Size presets (S / M / L).
            let current_preset = if style.stroke_width <= 2.5 {
                6
            } else if style.stroke_width <= 4.5 {
                10
            } else {
                16
            };
            bar = append_size_presets(bar, ctrl, current_preset, theme, s);

            // Fill mode for Rectangle / Ellipse.
            if matches!(tool, AnnotationTool::Rectangle | AnnotationTool::Ellipse) {
                bar = bar.child(divider(theme));
                for (label, tip, mode) in [
                    ("☐", s.tip_fill_none, ShapeFillMode::None),
                    ("◫", s.tip_fill_translucent, ShapeFillMode::Translucent),
                    ("■", s.tip_fill_solid, ShapeFillMode::Solid),
                ] {
                    let c = ctrl.clone();
                    bar = bar.child(tool_button(
                        label,
                        tip,
                        style.fill_mode == mode,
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
    block_size_indicator: u32,
    theme: SurfaceTheme,
    s: &crate::i18n::Strings,
) -> nsh_core::prelude::View {
    let active_idx: u8 = if block_size_indicator <= 7 {
        0
    } else if block_size_indicator <= 12 {
        1
    } else {
        2
    };
    for (idx, label, tip) in [
        (0_u8, "S", s.tip_size_small),
        (1_u8, "M", s.tip_size_medium),
        (2_u8, "L", s.tip_size_large),
    ] {
        let c = ctrl.clone();
        bar = bar.child(tool_button(
            label,
            tip,
            active_idx == idx,
            false,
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
    opts: captr_core::recording::RecordingOptions,
    theme: SurfaceTheme,
    s: &crate::i18n::Strings,
) -> AnyElement {
    let bar_w = 500.0_f64.min(display_size.width - 16.0);
    let layout = compute_toolbar_layout(
        sel_rect,
        display_size,
        LogicalSize::new(bar_w, PRIMARY_H),
        LogicalSize::new(bar_w, 0.0),
    );

    let mut bar = capsule_container(theme);

    let c_mp4 = ctrl.clone();
    bar = bar.child(tool_button(
        "MP4",
        "MP4 Video",
        opts.format == RecordingFormat::Mp4,
        false,
        theme,
        move || c_mp4.set_recording_format(RecordingFormat::Mp4),
    ));
    let c_gif = ctrl.clone();
    bar = bar.child(tool_button(
        "GIF",
        "Animated GIF",
        opts.format == RecordingFormat::Gif,
        false,
        theme,
        move || c_gif.set_recording_format(RecordingFormat::Gif),
    ));

    if opts.format == RecordingFormat::Mp4 {
        let codec_label = match opts.codec {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
        };
        let c_codec = ctrl.clone();
        bar = bar.child(tool_button(
            codec_label,
            "Toggle Video Codec",
            false,
            false,
            theme,
            move || c_codec.toggle_recording_codec(),
        ));
    }

    let fps_label = format!("{}fps", opts.fps);
    let c_fps = ctrl.clone();
    bar = bar.child(tool_button(
        &fps_label,
        "Toggle Frame Rate",
        false,
        false,
        theme,
        move || c_fps.toggle_recording_fps(),
    ));

    bar = bar.child(divider(theme));

    if opts.format == RecordingFormat::Mp4 {
        let c_sys = ctrl.clone();
        bar = bar.child(tool_button(
            s.rec_sys_audio,
            s.rec_sys_audio,
            opts.audio.capture_system_audio,
            false,
            theme,
            move || c_sys.toggle_recording_system_audio(),
        ));
        let c_mic = ctrl.clone();
        bar = bar.child(tool_button(
            s.rec_mic,
            s.rec_mic,
            opts.audio.capture_microphone,
            false,
            theme,
            move || c_mic.toggle_recording_mic(),
        ));
    }

    let c_click = ctrl.clone();
    bar = bar.child(tool_button(
        s.rec_click_highlight,
        s.rec_click_highlight,
        opts.show_click_highlight,
        false,
        theme,
        move || c_click.toggle_recording_click_highlight(),
    ));
    let c_keys = ctrl.clone();
    bar = bar.child(tool_button(
        s.rec_keystrokes,
        s.rec_keystrokes,
        opts.show_keystrokes,
        false,
        theme,
        move || c_keys.toggle_recording_keystrokes(),
    ));

    bar = bar.child(divider(theme));

    let c_start = ctrl.clone();
    bar = bar.child(cta_button(
        s.rec_start,
        "Start Recording (Enter)",
        theme,
        Some(0xFF3B30FF),
        move || c_start.start_recording(),
    ));
    let c_cancel = ctrl.clone();
    bar = bar.child(tool_button(
        "✕",
        s.rec_cancel,
        false,
        false,
        theme,
        move || c_cancel.bridge.close_overlay(),
    ));

    view()
        .absolute()
        .left(px(layout.primary.x as f32))
        .top(px(layout.primary.y as f32))
        .z_index(50)
        .child(bar)
        .into_element()
}
