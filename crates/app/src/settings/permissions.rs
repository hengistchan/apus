//! Permissions & Smart Snap tab: Screen Recording, Accessibility (opt-in),
//! Microphone, live status badges, Refresh, and stale TCC troubleshooting.

use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, dynamic, px, text, view};

use crate::i18n::{resolve_language, strings};

use super::state::PrefsState;
use super::ui::{
    PrefsPalette, caption_text, form_row, outline_button, primary_button, status_dot_row,
    styled_switch,
};

/// Renders the Permissions Preferences tab reactively.
pub(crate) fn render_permissions_tab(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();
    let screen_sig = state.screen_recording_granted;
    let ax_sig = state.accessibility_granted;
    let mic_sig = state.microphone_granted;
    let mic_req_sig = state.microphone_requesting;

    dynamic(move || {
        let current = settings_sig.get();
        let lang = resolve_language(current.language);
        let t = strings(lang);
        let screen_ok = screen_sig.get();
        let ax_ok = ax_sig.get();
        let mic_ok = mic_sig.get();
        let mic_requesting = mic_req_sig.get();

        let state_screen = state.clone();
        let state_ax_toggle = state.clone();
        let state_ax_grant = state.clone();
        let state_mic = state.clone();
        let state_refresh_all = state.clone();

        let mut col = view()
            .w_full()
            .flex_col()
            .gap(px(18.0))
            // Screen Recording
            .child(form_row(
                format!("{}{}", t.screen_recording, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(status_dot_row(
                                if screen_ok {
                                    t.badge_granted
                                } else {
                                    t.badge_required
                                },
                                screen_ok,
                                theme_sig,
                            ))
                            .child(outline_button(
                                "req-screen-recording",
                                if screen_ok {
                                    t.btn_refresh
                                } else {
                                    t.btn_grant
                                },
                                false,
                                theme_sig,
                                move || state_screen.request_screen_recording(),
                            )),
                    )
                    .child(caption_text(t.screen_recording_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            // UI-Element Smart Snap (Accessibility)
            .child(form_row(
                format!("{}{}", t.ui_element_snap, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(
                                view()
                                    .flex_row()
                                    .items_center()
                                    .gap(px(10.0))
                                    .child(styled_switch(
                                        "toggle-ui-snap",
                                        current.ui_element_snap,
                                        t.ui_element_snap,
                                        theme_sig,
                                        move |checked| {
                                            state_ax_toggle.toggle_ui_element_snap(checked)
                                        },
                                    ))
                                    .child(status_dot_row(
                                        if ax_ok {
                                            t.badge_granted
                                        } else {
                                            t.badge_opt_in
                                        },
                                        ax_ok,
                                        theme_sig,
                                    )),
                            )
                            .child(if current.ui_element_snap && !ax_ok {
                                primary_button(
                                    "grant-ax",
                                    t.btn_grant_ax,
                                    false,
                                    theme_sig,
                                    move || state_ax_grant.request_accessibility(),
                                )
                            } else {
                                view().into_element()
                            }),
                    )
                    .child(caption_text(t.ui_element_snap_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            // Microphone (for Screen Recording narration)
            .child(form_row(
                format!("{}{}", t.rec_mic, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        view()
                            .w_full()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .child(status_dot_row(
                                if mic_ok {
                                    t.badge_granted
                                } else {
                                    t.badge_opt_in
                                },
                                mic_ok,
                                theme_sig,
                            ))
                            .child(outline_button(
                                "req-microphone",
                                if mic_ok { t.btn_refresh } else { t.btn_grant },
                                mic_requesting,
                                theme_sig,
                                move || state_mic.request_microphone(),
                            )),
                    )
                    .child(caption_text(t.rec_mic_denied, theme_sig))
                    .into_element(),
                theme_sig,
            ));

        if current.ui_element_snap && !ax_ok {
            col = col.child(form_row(
                "",
                text(t.ax_needed_hint)
                    .text_xs()
                    .text_color(move || PrefsPalette::resolve(theme_sig.get()).warning)
                    .into_element(),
                theme_sig,
            ));
        }

        // Refresh all + stale TCC troubleshooting row.
        let state_reset = state.clone();
        let state_restart = state.clone();
        let needs_help = !screen_ok || (current.ui_element_snap && !ax_ok);

        let mut actions = view()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .child(outline_button(
                "refresh-all-permissions",
                t.btn_refresh,
                false,
                theme_sig,
                move || state_refresh_all.refresh_permission_statuses(),
            ));

        if needs_help {
            actions = actions
                .child(outline_button(
                    "reset-permissions",
                    t.btn_reset_permissions,
                    false,
                    theme_sig,
                    move || state_reset.reset_permission_records(),
                ))
                .child(outline_button(
                    "restart-app",
                    t.btn_restart_app,
                    false,
                    theme_sig,
                    move || state_restart.restart_app(),
                ));
        }

        let mut help_col = view().w_full().flex_col().gap(px(8.0));
        if needs_help {
            help_col = help_col.child(caption_text(t.perm_stale_hint, theme_sig));
        }
        help_col = help_col.child(actions);

        col = col.child(form_row("", help_col.into_element(), theme_sig));
        col.into_element()
    })
}
