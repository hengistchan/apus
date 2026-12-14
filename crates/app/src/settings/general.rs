//! General tab rendering (hotkeys, save location, appearance, language, updates).

use captr_core::settings::{
    AppSettings, Hotkey, LanguagePreference, ResolvedLanguage, SaveLocation, ThemePreference,
};
use captr_platform::UpdateProgress;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    BoxShadow, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement,
    StatefulInteractiveElement, Styled, div, point, px, svg,
};

use crate::i18n::Strings;

use super::widgets::{caption_text, form_row, format_preset_label, format_save_display};
use super::{HotkeyTarget, PreferencesView, UpdateCheckState};

impl PreferencesView {
    fn render_hotkey_recorder(
        &self,
        target: HotkeyTarget,
        hotkey: Hotkey,
        default_hotkey: Hotkey,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let is_recording = self.recording_target == Some(target);
        let is_custom = hotkey != default_hotkey;
        let (recorder_id, recorder_focus) = match target {
            HotkeyTarget::Capture => ("capture-hotkey-recorder", &self.hotkey_focus_handles[0]),
            HotkeyTarget::Record => ("record-hotkey-recorder", &self.hotkey_focus_handles[1]),
        };
        let reset_id = match target {
            HotkeyTarget::Capture => "capture-hotkey-reset",
            HotkeyTarget::Record => "record-hotkey-reset",
        };
        let recording_bg = theme.primary.opacity(0.14);
        let recording_hover = theme.primary.opacity(0.22);
        let recording_border = theme.primary.opacity(0.38);
        let hover_bg = theme.accent;
        let ring = theme.ring;

        let mut row = div()
            .w_full()
            .p_1()
            .rounded_lg()
            .bg(if is_recording {
                recording_bg
            } else {
                theme.muted
            })
            .border_1()
            .border_color(if is_recording {
                recording_border
            } else {
                theme.border
            })
            .flex()
            .items_center()
            .justify_between()
            .gap_1p5()
            .child(
                div()
                    .id(recorder_id)
                    .track_focus(recorder_focus)
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .hover(move |s| {
                        s.bg(if is_recording {
                            recording_hover
                        } else {
                            hover_bg
                        })
                    })
                    .focus_visible(move |s| {
                        s.shadow(vec![BoxShadow {
                            color: ring,
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(2.0),
                            inset: true,
                        }])
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if this.recording_target.is_none()
                            && matches!(event.keystroke.key.as_str(), "enter" | "space")
                        {
                            this.start_recording_hotkey(target, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_recording_hotkey(target, window, cx);
                    }))
                    .child(if is_recording {
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .child(
                                svg()
                                    .path("icons/keyboard.svg")
                                    .size_3p5()
                                    .text_color(theme.primary),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.primary)
                                    .child(t.hotkey_press_prompt),
                            )
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Kbd::label(hotkey.display_label()))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(t.hotkey_click_to_record),
                            )
                    }),
            );

        if is_custom && !is_recording {
            row = row.child(
                Button::new(reset_id)
                    .small()
                    .outline()
                    .label(t.hotkey_reset)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.reset_hotkey(target, cx);
                    })),
            );
        }

        row
    }

    pub(super) fn render_general_tab(
        &self,
        current: &AppSettings,
        lang: ResolvedLanguage,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let capture_recorder = self.render_hotkey_recorder(
            HotkeyTarget::Capture,
            current.capture_hotkey,
            Hotkey::DEFAULT_CAPTURE,
            t,
            cx,
        );
        let record_recorder = self.render_hotkey_recorder(
            HotkeyTarget::Record,
            current.record_hotkey,
            Hotkey::DEFAULT_RECORD,
            t,
            cx,
        );

        let save_display = format_save_display(current, lang, t);
        let current_loc = current.save_location;
        let has_custom_dir = current.custom_save_dir.is_some();
        let view_entity = cx.entity().downgrade();

        let save_dropdown = Button::new("save-location-dropdown-trigger")
            .small()
            .outline()
            .icon(Icon::empty().path("icons/folder.svg"))
            .label(save_display)
            .dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                for loc in SaveLocation::all().iter().copied() {
                    let selected = !has_custom_dir && current_loc == loc;
                    let item_label = format_preset_label(loc, lang, t);
                    let weak = view_entity.clone();
                    menu = menu.item(PopupMenuItem::new(item_label).checked(selected).on_click(
                        move |_, _, cx| {
                            let _ = weak.update(cx, |this, cx| {
                                this.select_save_location(loc, cx);
                            });
                        },
                    ));
                }
                menu
            });

        let save_row = div()
            .w_full()
            .flex()
            .flex_col()
            .items_start()
            .gap_1p5()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(save_dropdown)
                    .child(
                        Button::new("choose-save-dir-btn")
                            .small()
                            .outline()
                            .label(t.btn_choose_dir)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.choose_custom_save_dir(cx);
                            })),
                    ),
            )
            .child(caption_text(t.save_location_desc, cx));

        let theme_prefs = ThemePreference::all();
        let mut theme_group = ButtonGroup::new("theme-pref-group").small().outline();
        for pref in theme_prefs.iter().copied() {
            let active = current.theme == pref;
            theme_group = theme_group.child(
                Button::new(("theme-pref", pref as usize))
                    .label(t.theme_label(pref))
                    .selected(active),
            );
        }
        let theme_group =
            theme_group.on_click(cx.listener(move |this, clicks: &Vec<usize>, window, cx| {
                if let Some(&idx) = clicks.first()
                    && let Some(&pref) = theme_prefs.get(idx)
                {
                    this.select_theme(pref, window, cx);
                }
            }));

        let lang_prefs = LanguagePreference::all();
        let mut lang_group = ButtonGroup::new("lang-pref-group").small().outline();
        for pref in lang_prefs.iter().copied() {
            let active = current.language == pref;
            lang_group = lang_group.child(
                Button::new(("lang-pref", pref as usize))
                    .label(t.language_label(pref))
                    .selected(active),
            );
        }
        let lang_group =
            lang_group.on_click(cx.listener(move |this, clicks: &Vec<usize>, window, cx| {
                if let Some(&idx) = clicks.first()
                    && let Some(&pref) = lang_prefs.get(idx)
                {
                    this.select_language(pref, window, cx);
                }
            }));

        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(form_row(
                t.capture_shortcut,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1p5()
                    .child(capture_recorder)
                    .child(caption_text(t.capture_shortcut_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.record_shortcut,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1p5()
                    .child(record_recorder)
                    .child(caption_text(t.record_shortcut_desc, cx)),
                cx,
            ))
            .child(form_row(t.save_location, t.colon, save_row, cx))
            .child(form_row(
                t.appearance,
                t.colon,
                div().flex().items_start().child(theme_group),
                cx,
            ))
            .child(form_row(
                t.language,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1p5()
                    .child(lang_group)
                    .child(caption_text(t.language_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.launch_at_login,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1p5()
                    .child(
                        Switch::new("launch-at-login-switch")
                            .checked(self.launch_at_login_enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.toggle_launch_at_login(*checked, cx);
                            })),
                    )
                    .child(caption_text(t.launch_at_login_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.diagnostics_label,
                t.colon,
                div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_1p5()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Switch::new("diagnostics-switch")
                                    .checked(current.diagnostics_enabled)
                                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                        this.toggle_diagnostics(*checked, cx);
                                    })),
                            )
                            .child(
                                Button::new("export-diagnostic-logs-btn")
                                    .small()
                                    .outline()
                                    .label(t.btn_export_logs)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.export_diagnostic_logs(cx);
                                    })),
                            ),
                    )
                    .child(caption_text(t.diagnostics_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.updates_label,
                t.colon,
                self.render_updates_control(t, cx),
                cx,
            ))
    }

    fn render_updates_control(
        &self,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let mut row = div().flex().items_center().gap_2().flex_wrap();
        let checking = matches!(self.update_state, UpdateCheckState::Checking);
        let busy = checking
            || matches!(
                self.update_state,
                UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
            );
        row = row.child(
            Button::new("check-updates-btn")
                .small()
                .outline()
                .loading(checking)
                .disabled(busy)
                .label(if checking {
                    t.updates_checking
                } else {
                    t.btn_check_updates
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trigger_update_check(cx);
                })),
        );

        match &self.update_state {
            UpdateCheckState::Idle | UpdateCheckState::Checking => {}
            UpdateCheckState::UpToDate => {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(format!(
                            "{} (v{})",
                            t.updates_up_to_date,
                            env!("CARGO_PKG_VERSION")
                        )),
                );
            }
            UpdateCheckState::Downloading(info) | UpdateCheckState::Installing(info) => {
                let installing = matches!(self.update_state, UpdateCheckState::Installing(_));
                let snapshot = self.update_progress.lock().ok().and_then(|g| *g);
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
                    div()
                        .text_xs()
                        .font_family("Menlo")
                        .text_color(theme.info)
                        .child(label),
                );
                if !installing {
                    row = row.child(
                        Button::new("cancel-update-btn")
                            .small()
                            .outline()
                            .label(t.btn_cancel_update)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.cancel_update_install(cx);
                            })),
                    );
                }
            }
            UpdateCheckState::InstallFailed(info, err) => {
                let url = info.html_url.clone();
                let retry_info = info.clone();
                row = row
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.danger)
                            .child(format!("{} ({err})", t.updates_failed_hint)),
                    )
                    .child(
                        Button::new("retry-update-btn")
                            .small()
                            .outline()
                            .label(t.btn_update_now)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_update_install(retry_info.clone(), cx);
                            })),
                    )
                    .child(
                        Link::new("open-release-url-link-failed")
                            .href(url)
                            .text_xs()
                            .child(t.btn_open_release),
                    );
            }
            UpdateCheckState::Available(info) => {
                let url = info.html_url.clone();
                let copied_msg = t.updates_brew_copied;
                let install_info = info.clone();
                row = row
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.info)
                            .child(info.tag_name.clone()),
                    )
                    .child(
                        Button::new("install-update-btn")
                            .small()
                            .primary()
                            .label(t.btn_update_now)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.start_update_install(install_info.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("copy-brew-upgrade-btn")
                            .small()
                            .outline()
                            .label(t.btn_copy_brew)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this
                                    .services
                                    .clipboard
                                    .write_text("brew upgrade --cask captr");
                                this.status_note = Some(copied_msg.to_string());
                                cx.notify();
                            })),
                    )
                    .child(
                        Link::new("open-release-url-link")
                            .href(url)
                            .text_xs()
                            .child(t.btn_open_release),
                    );
            }
            UpdateCheckState::Failed(err) => {
                row = row.child(div().text_xs().text_color(theme.danger).child(err.clone()));
            }
        }
        row
    }
}
