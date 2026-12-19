//! Global shortcut suspension RAII guard, hotkey-to-NSH keystroke formatting,
//! and localized menu-bar tray labels.

use std::sync::atomic::Ordering;

use apus_core::settings::{Hotkey, HotkeyKey, ResolvedLanguage};

use super::AppBridge;
use crate::i18n::strings;

#[must_use]
pub(super) fn tray_labels(
    lang: ResolvedLanguage,
    capture_hotkey: Hotkey,
    record_hotkey: Hotkey,
) -> (String, String, &'static str, &'static str, &'static str) {
    let t = strings(lang);
    (
        format!(
            "{} ({})",
            t.tray_capture_area,
            capture_hotkey.display_label()
        ),
        format!(
            "{} ({})",
            t.tray_record_screen,
            record_hotkey.display_label()
        ),
        t.tray_preferences,
        t.tray_check_updates,
        t.tray_quit,
    )
}

/// RAII guard that temporarily suspends global shortcuts while active (e.g.
/// during live hotkey recording in Preferences) and restores them on drop.
pub struct ShortcutSuspensionGuard {
    pub(super) bridge: AppBridge,
    pub(super) disarmed: bool,
}

impl ShortcutSuspensionGuard {
    /// Releases the suspension count without re-syncing the old shortcuts
    /// (used when the caller is immediately registering replacement shortcuts).
    pub fn disarm(mut self) {
        if !self.disarmed {
            self.disarmed = true;
            self.bridge
                .shortcut_suspensions
                .fetch_sub(1, Ordering::AcqRel);
        }
    }
}

impl Drop for ShortcutSuspensionGuard {
    fn drop(&mut self) {
        if self.disarmed {
            return;
        }
        let prev = self
            .bridge
            .shortcut_suspensions
            .fetch_sub(1, Ordering::AcqRel);
        if prev == 1 {
            self.bridge.sync_global_shortcuts();
        }
    }
}

/// Converts a pure-Rust [`Hotkey`] into an NSH keystroke string accepted by
/// `nsh_core::element::desktop::register_global_shortcut` (e.g. `"mod+shift+a"`).
#[must_use]
pub fn hotkey_to_nsh_keystroke(hotkey: Hotkey) -> String {
    let mut parts: Vec<&str> = Vec::with_capacity(5);
    if hotkey.modifiers.cmd {
        parts.push("mod");
    }
    if hotkey.modifiers.ctrl {
        parts.push("ctrl");
    }
    if hotkey.modifiers.alt {
        parts.push("alt");
    }
    if hotkey.modifiers.shift {
        parts.push("shift");
    }
    let key = match hotkey.key {
        HotkeyKey::A => "a",
        HotkeyKey::B => "b",
        HotkeyKey::C => "c",
        HotkeyKey::D => "d",
        HotkeyKey::E => "e",
        HotkeyKey::F => "f",
        HotkeyKey::G => "g",
        HotkeyKey::H => "h",
        HotkeyKey::I => "i",
        HotkeyKey::J => "j",
        HotkeyKey::K => "k",
        HotkeyKey::L => "l",
        HotkeyKey::M => "m",
        HotkeyKey::N => "n",
        HotkeyKey::O => "o",
        HotkeyKey::P => "p",
        HotkeyKey::Q => "q",
        HotkeyKey::R => "r",
        HotkeyKey::S => "s",
        HotkeyKey::T => "t",
        HotkeyKey::U => "u",
        HotkeyKey::V => "v",
        HotkeyKey::W => "w",
        HotkeyKey::X => "x",
        HotkeyKey::Y => "y",
        HotkeyKey::Z => "z",
        HotkeyKey::Digit0 => "0",
        HotkeyKey::Digit1 => "1",
        HotkeyKey::Digit2 => "2",
        HotkeyKey::Digit3 => "3",
        HotkeyKey::Digit4 => "4",
        HotkeyKey::Digit5 => "5",
        HotkeyKey::Digit6 => "6",
        HotkeyKey::Digit7 => "7",
        HotkeyKey::Digit8 => "8",
        HotkeyKey::Digit9 => "9",
        HotkeyKey::F1 => "f1",
        HotkeyKey::F2 => "f2",
        HotkeyKey::F3 => "f3",
        HotkeyKey::F4 => "f4",
        HotkeyKey::F5 => "f5",
        HotkeyKey::F6 => "f6",
        HotkeyKey::F7 => "f7",
        HotkeyKey::F8 => "f8",
        HotkeyKey::F9 => "f9",
        HotkeyKey::F10 => "f10",
        HotkeyKey::F11 => "f11",
        HotkeyKey::F12 => "f12",
        HotkeyKey::Space => "space",
        HotkeyKey::Tab => "tab",
        HotkeyKey::Enter => "enter",
        HotkeyKey::Backspace => "backspace",
        HotkeyKey::Delete => "delete",
        HotkeyKey::Minus => "-",
        HotkeyKey::Equal => "=",
        HotkeyKey::BracketLeft => "[",
        HotkeyKey::BracketRight => "]",
        HotkeyKey::Backslash => "\\",
        HotkeyKey::Semicolon => ";",
        HotkeyKey::Quote => "'",
        HotkeyKey::Comma => ",",
        HotkeyKey::Period => ".",
        HotkeyKey::Slash => "/",
        HotkeyKey::Backquote => "`",
        HotkeyKey::Up => "up",
        HotkeyKey::Down => "down",
        HotkeyKey::Left => "left",
        HotkeyKey::Right => "right",
    };
    parts.push(key);
    parts.join("+")
}
