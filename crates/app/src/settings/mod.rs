//! Preferences window module (General, Toolbar, Permissions, Shortcuts, Updates).
//!
//! ## Module Contract
//! - Entrypoint: [`preferences_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::preferences_open`] and [`AppBridge::settings`].
//! - Uses `nsh-base` controls (`Button`, `Switch`, `Select`, `Tabs`, etc.) styled
//!   with [`crate::theme::SurfaceTheme`] tokens and [`crate::i18n::strings`].
//! - Persists changes via [`AppBridge::update_settings`] and uses NSH desktop APIs
//!   for Launch-at-Login (`launch_at_login` / `set_launch_at_login`) and folder
//!   selection (`AppBridge::prompt_pick_folder`).

use nsh_core::desktop::{WindowKind, WindowPosition};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, px, size, text, view};

use crate::bridge::AppBridge;
use crate::i18n::{resolve_language, strings};

/// Active top-toolbar tab in the Preferences window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture shortcut, save location, appearance, and language.
    #[default]
    General,
    /// Inline capture toolbar tool visibility and order.
    Toolbar,
    /// Progressive macOS Screen Recording, Accessibility, and Microphone permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
}

/// Reactive host for the Captr Preferences window.
pub fn preferences_host(bridge: AppBridge) -> AnyElement {
    let open_sig = bridge.preferences_open;
    let settings_sig = bridge.settings;
    let bridge_close = bridge.clone();
    let bridge_content = bridge.clone();

    desktop_window()
        .id("captr-preferences")
        .kind(WindowKind::Normal)
        .title(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).prefs_window_title.to_string()
        })
        .default_position(WindowPosition::Center)
        .default_size(size(px(640.0), px(480.0)))
        .open(open_sig)
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_preferences();
            }
        })
        .content(move || preferences_content(bridge_content.clone()))
        .into_element()
}

/// Inner content of the Preferences window (also directly mountable in headless tests).
pub fn preferences_content(bridge: AppBridge) -> AnyElement {
    let settings_sig = bridge.settings;
    view()
        .size_full()
        .p_6()
        .gap_3()
        .child(text(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).prefs_window_title
        }))
        .child(text(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).prefs_subtitle
        }))
        .into_element()
}
