//! Toolbar customization tab: toggle visibility and reorder inline annotation tools.

use apus_core::settings::ToolbarToolId;
use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, ParentElement, Styled, dynamic, px, text, view,
};

use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_CHEVRON_DOWN, ICON_CHEVRON_UP};

use super::state::PrefsState;
use super::ui::{PrefsPalette, caption_text, icon_button, outline_button, styled_switch};

/// Renders the Toolbar Preferences tab reactively.
pub(crate) fn render_toolbar_tab(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();

    dynamic(move || {
        let current = settings_sig.get();
        let lang = resolve_language(current.language);
        let t = strings(lang);

        let visible = &current.toolbar.visible_tools;
        let hidden: Vec<ToolbarToolId> = ToolbarToolId::all()
            .into_iter()
            .filter(|id| !visible.contains(id))
            .collect();

        let mut list = view().w_full().flex_col().gap(px(6.0));

        for (idx, &tool) in visible.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < visible.len();
            let state_toggle = state.clone();
            let state_up = state.clone();
            let state_down = state.clone();

            let row =
                view()
                    .test_id(&format!("tb-row-vis-{}", tool.id()))
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
                    .bg(move || PrefsPalette::resolve(theme_sig.get()).muted)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(styled_switch(
                                &format!("tb-switch-vis-{}", tool.id()),
                                true,
                                t.toolbar_tool_label(tool),
                                theme_sig,
                                move |_| state_toggle.toggle_toolbar_tool(tool),
                            ))
                            .child(text(t.toolbar_tool_label(tool)).text_sm().text_color(
                                move || PrefsPalette::resolve(theme_sig.get()).foreground,
                            )),
                    )
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(4.0))
                            .child(icon_button(
                                &format!("tb-up-{}", tool.id()),
                                ICON_CHEVRON_UP,
                                t.tip_move_up,
                                !can_up,
                                theme_sig,
                                move || state_up.move_toolbar_tool_up(tool),
                            ))
                            .child(icon_button(
                                &format!("tb-down-{}", tool.id()),
                                ICON_CHEVRON_DOWN,
                                t.tip_move_down,
                                !can_down,
                                theme_sig,
                                move || state_down.move_toolbar_tool_down(tool),
                            )),
                    );
            list = list.child(row);
        }

        for tool in hidden {
            let state_toggle = state.clone();
            let row =
                view()
                    .test_id(&format!("tb-row-hid-{}", tool.id()))
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded_lg()
                    .border_1()
                    .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
                    .bg(move || PrefsPalette::resolve(theme_sig.get()).muted)
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(10.0))
                            .child(styled_switch(
                                &format!("tb-switch-hid-{}", tool.id()),
                                false,
                                t.toolbar_tool_label(tool),
                                theme_sig,
                                move |_| state_toggle.toggle_toolbar_tool(tool),
                            ))
                            .child(text(t.toolbar_tool_label(tool)).text_sm().text_color(
                                move || PrefsPalette::resolve(theme_sig.get()).muted_foreground,
                            )),
                    );
            list = list.child(row);
        }

        let state_reset = state.clone();
        view()
            .w_full()
            .flex_col()
            .gap(px(12.0))
            .child(
                view()
                    .w_full()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .child(caption_text(t.nav_toolbar_desc, theme_sig))
                    .child(outline_button(
                        "tb-reset-default",
                        t.btn_reset_default,
                        false,
                        theme_sig,
                        move || state_reset.reset_toolbar_tools(),
                    )),
            )
            .child(list)
            .into_element()
    })
}
