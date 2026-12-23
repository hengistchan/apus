//! Global shortcut registration/suspension and macOS menu-bar tray lifecycle.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use apus_core::capture::CaptureDelay;
use apus_core::settings::Hotkey;
use nsh_core::element::Answer;
use nsh_core::element::desktop::{
    MenuItem, quit, register_global_shortcut, set_tray, tray, unregister_all_global_shortcuts,
};
use nsh_core::prelude::{Owner, open_path, set_timeout};

use super::AppBridge;
use super::sessions::OverlayMode;
use super::shortcuts::{ShortcutSuspensionGuard, hotkey_to_nsh_keystroke, tray_labels};
use crate::i18n::{fmt_notify_open_recent_failed, resolve_language, strings};

/// Maximum Unicode scalar values shown for a recent-capture filename in the tray submenu.
pub(super) const MAX_RECENT_LABEL_CHARS: usize = 40;

/// Truncates `name` to at most `max_chars` Unicode scalar values, appending a
/// single ellipsis (`…`) when shortened so UTF-8 char boundaries are always respected.
pub(super) fn truncate_tray_filename(name: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if name.chars().count() <= max_chars {
        return name.to_string();
    }
    let prefix: String = name.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

impl AppBridge {
    /// Registers `capture_hotkey` and `record_hotkey` under a detached NSH
    /// [`Owner`] (so closing Preferences never unregisters them) and returns
    /// `(generation, capture_ok, record_ok)` so callers can ignore superseded
    /// registration answers.
    pub fn register_shortcuts_for(
        &self,
        capture_hotkey: Hotkey,
        record_hotkey: Hotkey,
    ) -> (u64, Answer<bool>, Answer<bool>) {
        let generation = self.shortcut_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let capture_keystroke = hotkey_to_nsh_keystroke(capture_hotkey);
        let record_keystroke = hotkey_to_nsh_keystroke(record_hotkey);
        let bridge_cap = self.clone();
        let bridge_rec = self.clone();

        let (capture_answer, record_answer) = Owner::detached().run(|| {
            unregister_all_global_shortcuts();
            let cap = register_global_shortcut(&capture_keystroke, move || {
                bridge_cap.start_capture(OverlayMode::Screenshot);
            });
            let rec = register_global_shortcut(&record_keystroke, move || {
                bridge_rec.trigger_record_shortcut();
            });
            (cap, rec)
        });

        tracing::info!(
            generation,
            capture = %capture_keystroke,
            record = %record_keystroke,
            "registered NSH global shortcuts"
        );
        (generation, capture_answer, record_answer)
    }

    /// Returns `true` when `generation` is still the latest global-shortcut registration.
    #[must_use]
    pub fn is_latest_shortcut_generation(&self, generation: u64) -> bool {
        self.shortcut_generation.load(Ordering::Acquire) == generation
    }

    /// Temporarily suspends all global shortcuts until the returned
    /// [`ShortcutSuspensionGuard`] is dropped (or disarmed).
    #[must_use]
    pub fn suspend_global_shortcuts(&self) -> ShortcutSuspensionGuard {
        let prev = self.shortcut_suspensions.fetch_add(1, Ordering::AcqRel);
        if prev == 0 {
            self.shortcut_generation.fetch_add(1, Ordering::AcqRel);
            unregister_all_global_shortcuts();
        }
        ShortcutSuspensionGuard {
            bridge: self.clone(),
            disarmed: false,
        }
    }

    /// Registers `capture_hotkey` and `record_hotkey` via NSH's built-in
    /// desktop global shortcut API and tracks registration failures on
    /// [`Self::startup_hotkey_failed`].
    pub fn sync_global_shortcuts(&self) {
        let current = self.settings.get_untracked();
        let cap_label = hotkey_to_nsh_keystroke(current.capture_hotkey);
        let rec_label = hotkey_to_nsh_keystroke(current.record_hotkey);
        let (generation, capture_answer, record_answer) =
            self.register_shortcuts_for(current.capture_hotkey, current.record_hotkey);

        let bridge = self.clone();
        let failed_sig = self.startup_hotkey_failed;
        self.spawn_detached(async move {
            let cap_ok = capture_answer.await;
            let rec_ok = record_answer.await;
            if !bridge.is_latest_shortcut_generation(generation) {
                return;
            }
            let any_failed = !cap_ok || !rec_ok;
            failed_sig.set(any_failed);
            if !cap_ok {
                tracing::warn!(
                    shortcut = %cap_label,
                    "failed to register global capture shortcut"
                );
            }
            if !rec_ok {
                tracing::warn!(
                    shortcut = %rec_label,
                    "failed to register global record shortcut"
                );
            }
        });
    }

    /// Temporary workaround for `nsh-platform-macos` 0.10.0: `tray::set` creates the
    /// `NSStatusItem` with `NSVariableStatusItemLength`, attaches `NSMenu`, and then
    /// loads the SVG icon asynchronously. Registering the icon first without a menu
    /// lets AppKit finish launching and size the status item before `sync_tray()`
    /// attaches the `NSMenu` for the first time, preventing a fixed rightward offset
    /// on the initial menu-bar click.
    pub(super) fn bootstrap_tray(&self) {
        const TRAY_MENU_ATTACH_DELAY_MS: u64 = 250;

        Owner::detached().run(|| {
            set_tray(
                tray()
                    .icon(nsh_core::element::ImageSrc::svg_markup(
                        crate::icons::TRAY_APUS_SVG,
                    ))
                    .tooltip("Apus"),
            );
        });

        if !self.owner.is_live() {
            return;
        }
        let bridge = self.clone();
        self.owner.run(|| {
            drop(set_timeout(
                Duration::from_millis(TRAY_MENU_ATTACH_DELAY_MS),
                move || {
                    if bridge.owner.is_live() {
                        bridge.sync_tray();
                    }
                },
            ));
        });
    }

    /// Configures or refreshes the NSH system tray / macOS menu-bar icon and menu.
    pub fn sync_tray(&self) {
        let current = self.settings.get_untracked();
        let lang = resolve_language(current.language);
        let t = strings(lang);
        let has_pins = !self.pins.get_untracked().is_empty();
        let recent = self.recent_captures.get_untracked();
        let (capture_text, record_text, prefs_text, updates_text, quit_text) =
            tray_labels(lang, current.capture_hotkey, current.record_hotkey);
        let delay_3s_label = format!("{} (3s)", t.tray_capture_area);
        let delay_5s_label = format!("{} (5s)", t.tray_capture_area);

        let b_capture = self.clone();
        let b_delay3 = self.clone();
        let b_delay5 = self.clone();
        let b_record = self.clone();
        let b_recover = self.clone();
        let b_prefs = self.clone();
        let b_updates = self.clone();

        let mut menu = vec![
            MenuItem::new(capture_text)
                .on_select(move || b_capture.start_capture(OverlayMode::Screenshot)),
            MenuItem::new(delay_3s_label).on_select(move || {
                b_delay3.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs3)
            }),
            MenuItem::new(delay_5s_label).on_select(move || {
                b_delay5.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5)
            }),
            MenuItem::new(record_text).on_select(move || b_record.trigger_record_shortcut()),
        ];

        if !recent.is_empty() {
            let recent_items: Vec<MenuItem> = recent
                .into_iter()
                .map(|entry| {
                    let raw_name = Path::new(&entry.path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&entry.path)
                        .to_string();
                    let label = truncate_tray_filename(&raw_name, MAX_RECENT_LABEL_CHARS);
                    let display_name_for_err = label.clone();
                    let path_to_open = entry.path;
                    let bridge_open = self.clone();
                    MenuItem::new(label).on_select(move || {
                        if !bridge_open.owner.is_live() {
                            return;
                        }
                        if !Path::new(&path_to_open).exists() {
                            bridge_open.remove_recent_capture(&path_to_open);
                            let t = strings(bridge_open.current_language());
                            bridge_open.notify(
                                "apus.recent.missing",
                                t.notify_title,
                                t.notify_recent_missing,
                            );
                            return;
                        }
                        let target = path_to_open.clone();
                        let bridge_task = bridge_open.clone();
                        let err_name = display_name_for_err.clone();
                        bridge_open.spawn_detached(async move {
                            if let Err(err) = open_path(target).await {
                                tracing::warn!(error = %err, "failed to open recent capture");
                                if bridge_task.owner.is_live() {
                                    let lang = bridge_task.current_language();
                                    let t = strings(lang);
                                    bridge_task.notify(
                                        "apus.recent.error",
                                        t.notify_title,
                                        &fmt_notify_open_recent_failed(lang, &err_name),
                                    );
                                }
                            }
                        });
                    })
                })
                .collect();
            menu.push(MenuItem::separator());
            menu.push(MenuItem::submenu(t.tray_recent_captures, recent_items));
        }

        menu.push(MenuItem::separator());
        {
            let b_pin = self.clone();
            menu.push(MenuItem::new(t.tray_pin_clipboard).on_select(move || {
                b_pin.pin_from_clipboard();
            }));
        }
        if has_pins {
            menu.push(
                MenuItem::new(t.tray_fix_pins)
                    .on_select(move || b_recover.recover_unresponsive_pins()),
            );
        }
        menu.push(MenuItem::new(prefs_text).on_select(move || b_prefs.open_preferences()));
        menu.push(
            MenuItem::new(updates_text)
                .on_select(move || b_updates.open_preferences_check_updates()),
        );
        menu.push(MenuItem::separator());
        menu.push(MenuItem::new(quit_text).on_select(quit));

        // Bind the tray menu to a detached Owner so calling `sync_tray()` from
        // inside a `dynamic` or `effect` (e.g., switching language in Preferences)
        // never disposes the tray handlers when that reactive scope reruns.
        Owner::detached().run(|| {
            set_tray(
                tray()
                    .icon(nsh_core::element::ImageSrc::svg_markup(
                        crate::icons::TRAY_APUS_SVG,
                    ))
                    .tooltip("Apus")
                    .menu(menu),
            );
        });
    }
}
