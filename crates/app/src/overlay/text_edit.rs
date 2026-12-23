//! Inline native text editor for `AnnotationTool::Text` annotations.
//!
//! Uses NSH's built-in `input()` element mounted inside a stable `when(...)`
//! branch with reactive value/style bindings so macOS IME (CJK, dead keys,
//! emoji, selection, copy/paste) is never interrupted by per-keystroke
//! element teardown.

use nsh_core::element::{KeyOptions, input, on_key_with};
use nsh_core::keymap::When;
use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, ParentElement, Styled, SubmitBehavior, px, rgba, view,
    when,
};

use super::state::OverlayController;
use crate::i18n::{resolve_language, strings};
use crate::theme::SurfaceTheme;

/// Renders the floating inline text editor whenever [`OverlayController::text_edit`]
/// is active.
pub fn inline_text_editor(ctrl: OverlayController) -> AnyElement {
    let text_sig = ctrl.text_edit;
    let settings_sig = ctrl.bridge.settings_signal();

    when(
        move || text_sig.get().is_some(),
        move || {
            let settings = settings_sig.get_untracked();
            let lang = resolve_language(settings.language);
            let placeholder = strings(lang).text_placeholder;
            let theme = SurfaceTheme::resolve(settings.theme);

            let ctrl_change = ctrl.clone();
            let ctrl_key = ctrl.clone();
            let ctrl_submit = ctrl.clone();
            let ctrl_commit_key = ctrl.clone();

            // `input().multiline(true)` defaults to `SubmitBehavior::Newline`.
            // Use `SubmitBehavior::Submit` so plain `Enter` commits while
            // `Shift+Enter` inserts a newline, and keep `Cmd+Enter` as a
            // commit shortcut across platforms.
            let commit_opts = KeyOptions {
                when: When::Always,
                ..KeyOptions::default()
            };
            on_key_with("mod+enter", commit_opts, move |_| {
                ctrl_commit_key.commit_text_edit();
            });

            view()
                .absolute()
                .left(move || {
                    let x = text_sig
                        .get()
                        .map(|edit| edit.position.x as f32 - 4.0)
                        .unwrap_or(0.0);
                    px(x)
                })
                .top(move || {
                    let y = text_sig
                        .get()
                        .map(|edit| edit.position.y as f32 - 4.0)
                        .unwrap_or(0.0);
                    px(y)
                })
                .min_w(px(140.0))
                .max_w(px(480.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgba(theme.bg))
                .border_1()
                .border_color(rgba(theme.hairline_active))
                .z_index(40)
                .child(
                    input()
                        .test_id("overlay-text-input")
                        .value(move || text_sig.get().map(|edit| edit.text).unwrap_or_default())
                        .placeholder(placeholder)
                        .multiline(true)
                        .submit_behavior(SubmitBehavior::Submit)
                        .auto_focus(true)
                        .text_size(move || {
                            let size = text_sig
                                .get()
                                .map(|edit| edit.font_size as f32)
                                .unwrap_or(18.0);
                            px(size)
                        })
                        .text_color(move || {
                            let packed = text_sig
                                .get()
                                .map(|edit| {
                                    (u32::from(edit.color.r) << 24)
                                        | (u32::from(edit.color.g) << 16)
                                        | (u32::from(edit.color.b) << 8)
                                        | u32::from(edit.color.a)
                                })
                                .unwrap_or(0xFFFFFFFF);
                            rgba(packed)
                        })
                        .caret_color(rgba(0x0A84FFFF))
                        .on_change(move |next: &str| {
                            ctrl_change.set_text_edit_value(next.to_string());
                        })
                        .on_submit(move |_: &str| {
                            ctrl_submit.commit_text_edit();
                        })
                        .on_key_press(move |key: &str| {
                            if key == "Escape" {
                                ctrl_key.cancel_text_edit();
                            }
                        }),
                )
                .into_element()
        },
    )
    .into_element()
}
