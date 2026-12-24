//! Screen Recording region setup bar rendered beneath the selection when
//! `OverlayMode::Record` is active.

use apus_core::annotation::compute_toolbar_layout_with_insets;
use apus_core::coords::{LogicalRect, LogicalSize, SafeAreaInsets};
use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, px, view};

use super::components::{
    ButtonState, capsule_container, cta_button, divider, icon_button, tool_button,
};
use super::width::estimate_recording_bar_width;
use crate::i18n::Strings;
use crate::icons::{ICON_CLOSE, stroke_icon};
use crate::overlay::icons::record_dot_icon;
use crate::overlay::state::OverlayController;
use crate::theme::{SurfaceTheme, metrics};

pub(super) fn render_recording_setup_bar(
    ctrl: &OverlayController,
    sel_rect: LogicalRect,
    display_size: LogicalSize,
    safe_area: SafeAreaInsets,
    opts: RecordingOptions,
    theme: SurfaceTheme,
    s: &Strings,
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
        ButtonState::NORMAL,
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
