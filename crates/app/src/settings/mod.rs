//! Preferences window module (General, Toolbar, Permissions, Shortcuts, Updates).
//!
//! ## Module Contract
//! - Entrypoint: [`preferences_host`] mounted once inside [`crate::ApusApp`].
//! - Inner view: [`preferences_content`] cleanly separated for `nsh-testing`
//!   headless tests.
//! - Subscribes to [`crate::bridge::AppBridge::preferences_open_signal`],
//!   [`crate::bridge::AppBridge::preferences_check_updates_signal`],
//!   [`crate::bridge::AppBridge::settings_signal`], and
//!   [`crate::bridge::AppBridge::surface_theme`].
//! - Uses `nsh-base` controls (`button`, `switch`, `tabs`, `tab`, `link`) styled
//!   with [`crate::theme::SurfaceTheme`] tokens and [`crate::i18n::strings`].

mod general;
mod permissions;
mod shortcuts;
mod state;
mod toolbar;
mod ui;
mod updates;

use nsh_base::{tab, tabs};
use nsh_core::desktop::{
    TitleBarOptions, TitleBarStyle, WindowAttributes, WindowKind, WindowPosition,
};
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::element::{Element, KeyOptions};
use nsh_core::geometry::Axis;
use nsh_core::keymap::When;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, FontWeight, Interactive, IntoElement, KeyEvent, ParentElement,
    Styled, cleanup, dynamic, effect, element_ref, on_key, on_key_with, point, px, scroll, size,
    text, view,
};

use crate::bridge::AppBridge;
use crate::i18n::{fmt_update_available, resolve_language, strings};

use self::general::render_general_tab;
use self::permissions::render_permissions_tab;
use self::shortcuts::render_shortcuts_tab;
use self::state::{PrefsState, UpdateCheckState};
use self::toolbar::render_toolbar_tab;
use self::ui::{
    ICON_CIRCLE_CHECK, ICON_KEYBOARD, ICON_PAINTBRUSH, ICON_SHIELD_CHECK, ICON_SLIDERS_HORIZONTAL,
    IconMask, PrefsPalette, svg_icon,
};

/// Active top-toolbar tab in the Preferences window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture/record shortcuts, save location, appearance, language, diagnostics, and updates.
    #[default]
    General,
    /// Inline capture toolbar tool visibility and order.
    Toolbar,
    /// Progressive macOS Screen Recording, Accessibility, and Microphone permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
}

impl PreferencesTab {
    /// All Preferences tabs in display order.
    #[must_use]
    pub const fn all() -> [Self; 4] {
        [
            Self::General,
            Self::Toolbar,
            Self::Permissions,
            Self::Shortcuts,
        ]
    }

    /// Returns the next tab in display order, wrapping around at the end.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::General => Self::Toolbar,
            Self::Toolbar => Self::Permissions,
            Self::Permissions => Self::Shortcuts,
            Self::Shortcuts => Self::General,
        }
    }

    /// Returns the previous tab in display order, wrapping around at the start.
    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::General => Self::Shortcuts,
            Self::Toolbar => Self::General,
            Self::Permissions => Self::Toolbar,
            Self::Shortcuts => Self::Permissions,
        }
    }
}

/// Reactive host for the Apus Preferences window.
pub fn preferences_host(bridge: AppBridge) -> AnyElement {
    let open_sig = bridge.preferences_open_signal();
    let settings_sig = bridge.settings_signal();
    let bridge_close = bridge.clone();
    let bridge_content = bridge.clone();

    let mut title_bar = TitleBarOptions::default();
    title_bar.style = TitleBarStyle::Hidden;
    title_bar.controls_offset = Some(point(px(14.0), px(12.0)));

    let mut attrs = WindowAttributes::default();
    attrs.title_bar = Some(title_bar);
    attrs.min_size = Some(Some(size(px(580.0), px(480.0))));

    desktop_window()
        .id("apus-preferences")
        .kind(WindowKind::Normal)
        .title(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).prefs_window_title.to_string()
        })
        .attributes(attrs)
        .default_position(WindowPosition::Center)
        .default_size(size(px(640.0), px(576.0)))
        .open(open_sig)
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_preferences();
            }
        })
        .content(move || preferences_content(bridge_content.clone()))
        .into_element()
}

/// Inner content of the Preferences window (directly mountable in headless tests).
pub fn preferences_content(bridge: AppBridge) -> AnyElement {
    let window_ref = current_window();
    window_ref.focus();
    bridge.set_preferences_window(Some(window_ref));
    let state = PrefsState::new(bridge.clone());

    let state_cleanup = state.clone();
    let bridge_cleanup = bridge.clone();
    cleanup(move || {
        state_cleanup.cleanup_on_close();
        bridge_cleanup.set_preferences_window(None);
    });

    // Left/Right cycle Preferences tabs unless a text field or hotkey recorder
    // is active. `tabs()` also handles arrows while the tab strip is focused.
    {
        let s = state.clone();
        on_key_with(
            "left",
            KeyOptions {
                when: When::NotEditing,
                ..KeyOptions::default()
            },
            move |_| {
                if s.recording_target.get_untracked().is_none() {
                    s.select_prev_tab();
                }
            },
        );
    }
    {
        let s = state.clone();
        on_key_with(
            "right",
            KeyOptions {
                when: When::NotEditing,
                ..KeyOptions::default()
            },
            move |_| {
                if s.recording_target.get_untracked().is_none() {
                    s.select_next_tab();
                }
            },
        );
    }
    {
        let s = state.clone();
        on_key("escape", move |_| {
            if s.recording_target.get_untracked().is_some() {
                s.cancel_recording_hotkey();
            } else {
                s.bridge.close_preferences();
            }
        });
    }

    // React to "Check for Updates..." triggered from the system tray.
    let check_updates_sig = bridge.preferences_check_updates_signal();
    let bridge_updates = bridge.clone();
    let state_updates = state.clone();
    effect(move || {
        if check_updates_sig.get() {
            state_updates.select_tab(PreferencesTab::General);
            state_updates.trigger_update_check();
            bridge_updates.clear_preferences_check_updates();
        }
    });

    // Auto-refresh permission badges while the Permissions tab is open so users
    // see grants immediately after toggling switches in macOS System Settings.
    if bridge.services.is_some() {
        let state_poll = state.clone();
        let poll_owner = nsh_core::prelude::Owner::current();
        drop(nsh_core::prelude::set_interval(
            std::time::Duration::from_millis(1500),
            move || {
                if !poll_owner.is_live() {
                    return;
                }
                if state_poll.active_tab.get_untracked() == PreferencesTab::Permissions
                    && (!state_poll.screen_recording_granted.get_untracked()
                        || !state_poll.accessibility_granted.get_untracked()
                        || !state_poll.microphone_granted.get_untracked())
                {
                    state_poll.refresh_permission_statuses();
                }
            },
        ));
    }

    let theme_sig = bridge.theme_pref_signal();
    let active_tab_sig = state.active_tab;
    let state_keys = state.clone();
    let state_tabs = state.clone();
    let state_body = state.clone();
    let state_footer = state.clone();

    let body_scroll = element_ref();
    {
        let last_tab = std::cell::Cell::new(active_tab_sig.get_untracked());
        effect(move || {
            let tab = active_tab_sig.get();
            if tab != last_tab.get() {
                last_tab.set(tab);
                body_scroll.scroll_to(point(px(0.0), px(0.0)), false);
            }
        });
    }

    view()
        .test_id("apus-preferences-root")
        .focusable(true)
        .size_full()
        .overflow_hidden()
        .flex_col()
        .bg(move || PrefsPalette::resolve(theme_sig.get()).background)
        .on_key_down(move |event: &KeyEvent| state_keys.handle_key_down(event))
        .child(render_toolbar(state_tabs))
        .child(
            scroll()
                .test_id("prefs-body-scroll")
                .element_ref(&body_scroll)
                .flex_1()
                .min_h(px(0.0))
                .w_full()
                .child(
                    view()
                        .w_full()
                        .px(px(24.0))
                        .py(px(16.0))
                        .flex_col()
                        .child(dynamic(move || match active_tab_sig.get() {
                            PreferencesTab::General => render_general_tab(state_body.clone()),
                            PreferencesTab::Toolbar => render_toolbar_tab(state_body.clone()),
                            PreferencesTab::Permissions => {
                                render_permissions_tab(state_body.clone())
                            }
                            PreferencesTab::Shortcuts => render_shortcuts_tab(state_body.clone()),
                        })),
                ),
        )
        .child(render_footer(state_footer))
        .into_element()
}

fn render_toolbar(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();
    let active_tab_sig = state.active_tab;

    view()
        .flex_shrink_0()
        .w_full()
        .py(px(10.0))
        .window_drag(true)
        .flex_col()
        .items_center()
        .gap(px(8.0))
        .bg(move || PrefsPalette::resolve(theme_sig.get()).title_bar)
        .border_b_1()
        .border_b_color(move || PrefsPalette::resolve(theme_sig.get()).title_bar_border)
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).prefs_window_title
            })
            .text_sm()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
        )
        .child(
            view().window_drag(false).child(
                tabs()
                    .orientation(Some(Axis::Horizontal))
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(nav_tab_item(
                        "tab-general",
                        ICON_SLIDERS_HORIZONTAL,
                        PreferencesTab::General,
                        active_tab_sig,
                        state.clone(),
                        move || strings(resolve_language(settings_sig.get().language)).nav_general,
                    ))
                    .child(nav_tab_item(
                        "tab-toolbar",
                        ICON_PAINTBRUSH,
                        PreferencesTab::Toolbar,
                        active_tab_sig,
                        state.clone(),
                        move || strings(resolve_language(settings_sig.get().language)).nav_toolbar,
                    ))
                    .child(nav_tab_item(
                        "tab-permissions",
                        ICON_SHIELD_CHECK,
                        PreferencesTab::Permissions,
                        active_tab_sig,
                        state.clone(),
                        move || {
                            strings(resolve_language(settings_sig.get().language)).nav_permissions
                        },
                    ))
                    .child(nav_tab_item(
                        "tab-shortcuts",
                        ICON_KEYBOARD,
                        PreferencesTab::Shortcuts,
                        active_tab_sig,
                        state,
                        move || {
                            strings(resolve_language(settings_sig.get().language)).nav_shortcuts
                        },
                    )),
            ),
        )
        .into_element()
}

fn nav_tab_item(
    id: &'static str,
    icon_markup: IconMask,
    target: PreferencesTab,
    active_tab_sig: nsh_core::prelude::Signal<PreferencesTab>,
    state: PrefsState,
    label: impl Fn() -> &'static str + Copy + 'static,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    tab()
        .test_id(id)
        .selected(move || active_tab_sig.get() == target)
        .accessibility_label(move || Some(nsh_core::prelude::SharedString::from(label())))
        .min_w(px(80.0))
        .px(px(12.0))
        .py(px(6.0))
        .rounded_md()
        .bg(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if active_tab_sig.get() == target {
                p.accent
            } else {
                nsh_core::prelude::transparent_black()
            }
        })
        .hover(move |s| {
            s.bg(move || {
                let p = PrefsPalette::resolve(theme_sig.get());
                if active_tab_sig.get() == target {
                    p.accent
                } else {
                    p.secondary
                }
            })
        })
        .active(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_active))
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(4.0))
        .on_press(move |_: &()| state.select_tab(target))
        .child(svg_icon(icon_markup, 16.0, move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if active_tab_sig.get() == target {
                p.accent_foreground
            } else {
                p.muted_foreground
            }
        }))
        .child(
            text(label)
                .text_xs()
                .style_when(
                    move || active_tab_sig.get() == target,
                    |s| s.font_weight(FontWeight::SEMIBOLD),
                )
                .text_color(move || {
                    let p = PrefsPalette::resolve(theme_sig.get());
                    if active_tab_sig.get() == target {
                        p.accent_foreground
                    } else {
                        p.muted_foreground
                    }
                }),
        )
        .into_element()
}

fn render_footer(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();
    let note_sig = state.status_note;
    let update_sig = state.update_state;

    view()
        .flex_shrink_0()
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .border_t_1()
        .border_t_color(move || PrefsPalette::resolve(theme_sig.get()).title_bar_border)
        .flex_row()
        .items_center()
        .justify_between()
        .child(
            text(move || note_sig.get().unwrap_or_default())
                .text_xs()
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).muted_foreground),
        )
        .child(dynamic(move || {
            let lang = resolve_language(settings_sig.get().language);
            let t = strings(lang);
            let mut status = view().flex_row().items_center().gap(px(6.0)).child(
                text(format!("v{}", env!("CARGO_PKG_VERSION")))
                    .text_xs()
                    .text_color(move || PrefsPalette::resolve(theme_sig.get()).muted_foreground),
            );

            match update_sig.get() {
                UpdateCheckState::Idle
                | UpdateCheckState::Failed(_)
                | UpdateCheckState::InstallFailed(..) => {}
                UpdateCheckState::Checking => {
                    status = status.child(
                        text(format!("· {}", t.updates_checking))
                            .text_xs()
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    );
                }
                UpdateCheckState::Downloading(_) => {
                    status = status.child(
                        text(format!("· {}", t.updates_downloading))
                            .text_xs()
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    );
                }
                UpdateCheckState::Installing(_) => {
                    status = status.child(
                        text(format!("· {}", t.updates_installing))
                            .text_xs()
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    );
                }
                UpdateCheckState::UpToDate => {
                    status =
                        status
                            .child(text("·").text_xs().text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }))
                            .child(svg_icon(ICON_CIRCLE_CHECK, 12.0, move || {
                                PrefsPalette::resolve(theme_sig.get()).success
                            }))
                            .child(text(t.status_up_to_date).text_xs().text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).success
                            }));
                }
                UpdateCheckState::Available(info) => {
                    status = status.child(
                        text(fmt_update_available(lang, &info.tag_name))
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).info),
                    );
                }
            }

            status.into_element()
        }))
        .into_element()
}
