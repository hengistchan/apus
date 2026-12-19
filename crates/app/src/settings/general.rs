//! General Preferences tab: hotkeys, save destination, appearance, language,
//! Launch at Login, diagnostics, and Signed In-App Updater.

use apus_core::settings::{
    CaptureColorProfile, Hotkey, LanguagePreference, SaveLocation, ThemePreference,
};
use apus_platform::UpdateProgress;
use nsh_base::button;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, IntoElement, ParentElement, Signal, Styled, dynamic, px, text,
    view, when,
};

use crate::diagnostics;
use crate::i18n::{Strings, resolve_language, strings};
use crate::icons::{ICON_FOLDER, ICON_KEYBOARD};

use super::state::{
    HotkeyTarget, PrefsState, UpdateCheckState, format_save_display, shorten_home_path,
};
use super::ui::{
    PrefsPalette, caption_text, external_link, form_row, keycap, outline_button,
    outline_icon_button, primary_button, segment_button, styled_switch, svg_icon,
};

/// Renders the General Preferences tab reactively.
pub(crate) fn render_general_tab(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();
    let rec_sig = state.recording_target;
    let login_sig = state.launch_at_login_enabled;

    dynamic(move || {
        let current = settings_sig.get();
        let lang = resolve_language(current.language);
        let t = strings(lang);
        let launch_enabled = login_sig.get();

        let capture_recorder = render_hotkey_recorder(
            state.clone(),
            HotkeyTarget::Capture,
            current.capture_hotkey,
            Hotkey::DEFAULT_CAPTURE,
            rec_sig,
            t,
        );
        let record_recorder = render_hotkey_recorder(
            state.clone(),
            HotkeyTarget::Record,
            current.record_hotkey,
            Hotkey::DEFAULT_RECORD,
            rec_sig,
            t,
        );

        let save_row = render_save_location_row(state.clone(), &current, t);
        let color_row = render_color_profile_row(state.clone(), current.color_profile, t);
        let theme_row = render_theme_row(state.clone(), current.theme, t);
        let lang_row = render_language_row(state.clone(), current.language, t);

        let state_login = state.clone();
        let launch_row = view()
            .flex_col()
            .items_start()
            .gap(px(6.0))
            .child(styled_switch(
                "launch-at-login-switch",
                launch_enabled,
                t.launch_at_login,
                theme_sig,
                move |checked| state_login.toggle_launch_at_login(checked),
            ))
            .child(caption_text(t.launch_at_login_desc, theme_sig))
            .into_element();

        let diagnostics_row = render_diagnostics_row(state.clone(), current.diagnostics_enabled, t);
        let updates_row = render_updates_row(state.clone(), t);

        view()
            .w_full()
            .flex_col()
            .gap(px(16.0))
            .child(form_row(
                format!("{}{}", t.capture_shortcut, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(capture_recorder)
                    .child(caption_text(t.capture_shortcut_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.record_shortcut, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(record_recorder)
                    .child(caption_text(t.record_shortcut_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.save_location, t.colon),
                save_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.color_profile_label, t.colon),
                color_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.appearance, t.colon),
                theme_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.language, t.colon),
                lang_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.launch_at_login, t.colon),
                launch_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.diagnostics_label, t.colon),
                diagnostics_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.updates_label, t.colon),
                updates_row,
                theme_sig,
            ))
            .into_element()
    })
}

fn render_hotkey_recorder(
    state: PrefsState,
    target: HotkeyTarget,
    hotkey: Hotkey,
    default_hotkey: Hotkey,
    rec_sig: Signal<Option<HotkeyTarget>>,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let is_custom = hotkey != default_hotkey;
    let (recorder_id, reset_id) = match target {
        HotkeyTarget::Capture => ("capture-hotkey-recorder", "capture-hotkey-reset"),
        HotkeyTarget::Record => ("record-hotkey-recorder", "record-hotkey-reset"),
    };

    let state_click = state.clone();
    let a11y_label = match target {
        HotkeyTarget::Capture => t.capture_shortcut,
        HotkeyTarget::Record => t.record_shortcut,
    };
    let hotkey_label = hotkey.display_label();
    let trigger = button()
        .test_id(recorder_id)
        .focusable(true)
        .accessibility_label(Some(a11y_label.into()))
        .flex_1()
        .min_w(px(0.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded_md()
        .focus_visible(move |s| {
            s.border_1()
                .border_color(move || PrefsPalette::resolve(theme_sig.get()).primary_border)
        })
        .hover(move |s| {
            s.bg(move || {
                let p = PrefsPalette::resolve(theme_sig.get());
                if rec_sig.get() == Some(target) {
                    p.primary_tint
                } else {
                    p.accent
                }
            })
        })
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .on_press(move |_: &()| state_click.toggle_recording_hotkey(target))
        .child(dynamic(move || {
            if rec_sig.get() == Some(target) {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(svg_icon(ICON_KEYBOARD, 14.0, move || {
                        PrefsPalette::resolve(theme_sig.get()).primary
                    }))
                    .child(
                        text(t.hotkey_press_prompt)
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).primary),
                    )
                    .into_element()
            } else {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(svg_icon(ICON_KEYBOARD, 14.0, move || {
                        PrefsPalette::resolve(theme_sig.get()).muted_foreground
                    }))
                    .child(keycap(hotkey_label.clone(), theme_sig))
                    .child(
                        text(t.hotkey_click_to_record)
                            .text_xs()
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    )
                    .into_element()
            }
        }));

    let state_reset = state.clone();
    view()
        .w_full()
        .p(px(4.0))
        .rounded_lg()
        .border_1()
        .border_color(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if rec_sig.get() == Some(target) {
                p.primary_border
            } else {
                p.border
            }
        })
        .bg(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if rec_sig.get() == Some(target) {
                p.primary_tint
            } else {
                p.muted
            }
        })
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(trigger)
        .child(when(
            move || is_custom && rec_sig.get() != Some(target),
            move || {
                let s = state_reset.clone();
                outline_button(reset_id, t.hotkey_reset, false, theme_sig, move || {
                    s.reset_hotkey(target)
                })
            },
        ))
        .into_element()
}

fn render_save_location_row(
    state: PrefsState,
    current: &apus_core::settings::AppSettings,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let has_custom = current.custom_save_dir.is_some();
    let display_path = format_save_display(current);

    let mut presets = view().flex_row().items_center().gap(px(6.0)).flex_wrap();
    for &loc in SaveLocation::all() {
        let selected = !has_custom && current.save_location == loc;
        let state_loc = state.clone();
        presets = presets.child(segment_button(
            format!("save-loc-{}", loc.id()),
            t.save_location_label(loc),
            selected,
            theme_sig,
            move || state_loc.select_save_location(loc),
        ));
    }

    let state_choose = state.clone();
    let mut actions = view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .flex_wrap()
        .child(
            view()
                .px(px(8.0))
                .py(px(4.0))
                .rounded_md()
                .border_1()
                .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
                .bg(move || PrefsPalette::resolve(theme_sig.get()).muted)
                .child(
                    text(display_path)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        )
        .child(outline_icon_button(
            "choose-save-dir-btn",
            ICON_FOLDER,
            t.btn_choose_dir,
            false,
            theme_sig,
            move || state_choose.choose_custom_save_dir(),
        ));

    if has_custom {
        let state_reset = state.clone();
        let fallback_loc = current.save_location;
        actions = actions.child(outline_button(
            "reset-save-dir-btn",
            t.hotkey_reset,
            false,
            theme_sig,
            move || state_reset.select_save_location(fallback_loc),
        ));
    }

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(presets)
        .child(actions)
        .child(caption_text(t.save_location_desc, theme_sig))
        .into_element()
}

fn render_color_profile_row(
    state: PrefsState,
    current_profile: CaptureColorProfile,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &profile in CaptureColorProfile::all() {
        let state_p = state.clone();
        group = group.child(segment_button(
            format!("color-profile-{}", profile.id()),
            t.color_profile_label(profile),
            current_profile == profile,
            theme_sig,
            move || state_p.select_color_profile(profile),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.color_profile_desc, theme_sig))
        .into_element()
}

fn render_theme_row(
    state: PrefsState,
    current_theme: ThemePreference,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &pref in ThemePreference::all() {
        let state_pref = state.clone();
        group = group.child(segment_button(
            format!("theme-pref-{}", pref.id()),
            t.theme_label(pref),
            current_theme == pref,
            theme_sig,
            move || state_pref.select_theme(pref),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.appearance_desc, theme_sig))
        .into_element()
}

fn render_language_row(
    state: PrefsState,
    current_lang: LanguagePreference,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &pref in LanguagePreference::all() {
        let state_lang = state.clone();
        group = group.child(segment_button(
            format!("lang-pref-{}", pref.id()),
            t.language_label(pref),
            current_lang == pref,
            theme_sig,
            move || state_lang.select_language(pref),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.language_desc, theme_sig))
        .into_element()
}

fn render_diagnostics_row(
    state: PrefsState,
    diagnostics_enabled: bool,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let state_toggle = state.clone();
    let state_export = state.clone();
    let state_copy = state.clone();

    let log_dir_display = diagnostics::log_file_path().parent().map_or_else(
        || shorten_home_path(&diagnostics::log_file_path().display().to_string()),
        |p| shorten_home_path(&p.display().to_string()),
    );

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_wrap()
                .child(styled_switch(
                    "diagnostics-switch",
                    diagnostics_enabled,
                    t.diagnostics_label,
                    theme_sig,
                    move |checked| state_toggle.toggle_diagnostics(checked),
                ))
                .child(outline_button(
                    "export-diagnostic-logs-btn",
                    t.btn_export_logs,
                    false,
                    theme_sig,
                    move || state_export.export_diagnostic_logs(),
                ))
                .child(outline_button(
                    "copy-log-dir-btn",
                    log_dir_display,
                    false,
                    theme_sig,
                    move || state_copy.copy_log_directory(),
                )),
        )
        .child(caption_text(t.diagnostics_desc, theme_sig))
        .into_element()
}

fn render_updates_row(state: PrefsState, t: &'static Strings) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let update_sig = state.update_state;
    let progress_sig = state.update_progress;

    dynamic(move || {
        let update_state = update_sig.get();
        let snapshot = progress_sig.get();
        let checking = matches!(update_state, UpdateCheckState::Checking);
        let busy = checking
            || matches!(
                update_state,
                UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
            );

        let state_check = state.clone();
        let mut row = view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .child(outline_button(
                "check-updates-btn",
                if checking {
                    t.updates_checking
                } else {
                    t.btn_check_updates
                },
                busy,
                theme_sig,
                move || state_check.trigger_update_check(),
            ));

        match update_state {
            UpdateCheckState::Idle | UpdateCheckState::Checking => {}
            UpdateCheckState::UpToDate => {
                row = row.child(
                    text(format!(
                        "{} (v{})",
                        t.updates_up_to_date,
                        env!("CARGO_PKG_VERSION")
                    ))
                    .text_xs()
                    .text_color(move || PrefsPalette::resolve(theme_sig.get()).muted_foreground),
                );
            }
            UpdateCheckState::Downloading(info) | UpdateCheckState::Installing(info) => {
                let installing =
                    matches!(update_sig.get_untracked(), UpdateCheckState::Installing(_));
                let label = if installing {
                    t.updates_installing.to_string()
                } else {
                    match snapshot {
                        Some(UpdateProgress {
                            downloaded,
                            total: Some(total),
                        }) if total > 0 && downloaded < total => format!(
                            "{} {} · {:.1} / {:.1} MB",
                            t.updates_downloading,
                            info.tag_name,
                            downloaded as f64 / 1_048_576.0,
                            total as f64 / 1_048_576.0
                        ),
                        Some(UpdateProgress { downloaded, total }) if total == Some(downloaded) => {
                            t.updates_verifying.to_string()
                        }
                        _ => format!("{} {}", t.updates_downloading, info.tag_name),
                    }
                };
                row = row.child(
                    text(label)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).info),
                );
                if !installing {
                    let state_cancel = state.clone();
                    row = row.child(outline_button(
                        "cancel-update-btn",
                        t.btn_cancel_update,
                        false,
                        theme_sig,
                        move || state_cancel.cancel_update_install(),
                    ));
                }
            }
            UpdateCheckState::InstallFailed(info, err) => {
                let url = info.html_url.clone();
                let state_retry = state.clone();
                row = row
                    .child(
                        text(format!("{} ({err})", t.updates_failed_hint))
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).danger),
                    )
                    .child(outline_button(
                        "retry-update-btn",
                        t.btn_update_now,
                        false,
                        theme_sig,
                        move || state_retry.start_update_install(info.clone()),
                    ))
                    .child(external_link(
                        "open-release-url-link-failed",
                        url,
                        t.btn_open_release,
                        theme_sig,
                    ));
            }
            UpdateCheckState::Available(info) => {
                let url = info.html_url.clone();
                let tag_label = info.tag_name.clone();
                let state_install = state.clone();
                let state_brew = state.clone();
                row = row
                    .child(
                        text(tag_label)
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).info),
                    )
                    .child(primary_button(
                        "install-update-btn",
                        t.btn_update_now,
                        false,
                        theme_sig,
                        move || state_install.start_update_install(info.clone()),
                    ))
                    .child(outline_button(
                        "copy-brew-upgrade-btn",
                        t.btn_copy_brew,
                        false,
                        theme_sig,
                        move || state_brew.copy_brew_upgrade(),
                    ))
                    .child(external_link(
                        "open-release-url-link",
                        url,
                        t.btn_open_release,
                        theme_sig,
                    ));
            }
            UpdateCheckState::Failed(err) => {
                row = row.child(
                    text(err)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).danger),
                );
            }
        }

        row.into_element()
    })
}
