//! Compact frosted-glass Recording Setup Capsule docked beneath the active
//! selection when the overlay is in `OverlayMode::Record`.

use captr_core::annotation::compute_toolbar_layout_with_insets;
use captr_core::coords::LogicalSize;
use captr_core::recording::RecordingFormat;
use gpui_kit::{
    App, ClickEvent, Context, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba, svg,
};

use super::super::toolbar_view::{OverlayToolbarView, ToolbarSnapshot};
use crate::i18n::strings;
use crate::tokens::{floating_capsule_shadow_for, metrics};

/// Renders the compact frosted-glass Recording Setup Capsule docked beneath
/// `snap.selection` when the overlay is in `OverlayMode::Record`.
pub(in super::super) fn render_recording_setup_bar(
    snap: &ToolbarSnapshot,
    cx: &mut Context<OverlayToolbarView>,
) -> impl IntoElement {
    let selection = snap.selection;
    let display_size = snap.display_size;
    let safe_area = snap.safe_area;
    let options = snap.recording_options;
    let theme = snap.theme;
    let t = strings(snap.lang);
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
