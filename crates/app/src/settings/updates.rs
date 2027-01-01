//! Diagnostics export and Signed In-App Updater rows for General Preferences.

use apus_platform::UpdateProgress;
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, dynamic, px, text, view};

use crate::diagnostics;
use crate::i18n::Strings;

use super::state::{PrefsState, UpdateCheckState, shorten_home_path};
use super::ui::{
    PrefsPalette, caption_text, external_link, outline_button, primary_button, styled_switch,
};

pub(super) fn render_diagnostics_row(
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

pub(super) fn render_updates_row(state: PrefsState, t: &'static Strings) -> AnyElement {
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
