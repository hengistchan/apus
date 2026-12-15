//! Inline native text editor for `AnnotationTool::Text` annotations.
//!
//! Uses NSH's built-in `input()` element so macOS IME (CJK, dead keys, emoji,
//! selection, copy/paste) works natively without custom `EntityInputHandler`
//! plumbing.

use nsh_core::element::input;
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, dynamic, px, rgba, view};

use super::state::OverlayController;
use crate::i18n::{resolve_language, strings};

/// Renders the floating inline text editor whenever [`OverlayController::text_edit`]
/// is active.
pub fn inline_text_editor(ctrl: OverlayController) -> AnyElement {
    let text_sig = ctrl.text_edit;
    let settings_sig = ctrl.bridge.settings;

    dynamic(move || {
        let Some(edit) = text_sig.get() else {
            return view().into_element();
        };

        let lang = resolve_language(settings_sig.get_untracked().language);
        let placeholder = strings(lang).text_placeholder;
        let color_packed = (u32::from(edit.color.r) << 24)
            | (u32::from(edit.color.g) << 16)
            | (u32::from(edit.color.b) << 8)
            | u32::from(edit.color.a);

        let ctrl_change = ctrl.clone();
        let ctrl_key = ctrl.clone();
        let ctrl_submit = ctrl.clone();

        view()
            .absolute()
            .left(px(edit.position.x as f32 - 4.0))
            .top(px(edit.position.y as f32 - 4.0))
            .min_w(px(140.0))
            .max_w(px(480.0))
            .px(px(6.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgba(0x18181BCC))
            .border_1()
            .border_color(rgba(0x0A84FFFF))
            .z_index(40)
            .child(
                input()
                    .value(edit.text.clone())
                    .placeholder(placeholder)
                    .multiline(true)
                    .auto_focus(true)
                    .text_size(px(edit.font_size as f32))
                    .text_color(rgba(color_packed))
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
    })
}
