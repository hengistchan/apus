//! Reactive state machine and platform action handlers for the Preferences window.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use apus_core::recording::{RecordingFormat, VideoCodec};
use apus_core::settings::{
    AppSettings, Hotkey, HotkeyKey, HotkeyModifiers, ImageExportFormat, LanguagePreference,
    MAX_JPEG_QUALITY, MIN_JPEG_QUALITY, SaveLocation, ThemePreference, ToolbarToolId,
};
use apus_platform::{
    PermissionStatus, ReleaseUpdateInfo, UpdateProgress, check_for_update, download_update,
    install_update, open_file_in_default_app, relaunch_app,
};
use nsh_core::element::desktop::{launch_at_login, quit, set_launch_at_login};
use nsh_core::prelude::{KeyEvent, Owner, Signal, blocking, signal};

use crate::bridge::{AppBridge, ShortcutSuspensionGuard};
use crate::diagnostics;
use crate::i18n::{
    fmt_hotkey_conflict, fmt_hotkey_failed, fmt_hotkey_updated, fmt_record_hotkey_updated,
    fmt_save_updated, resolve_language, strings,
};
use crate::ui::spawn_if_live;

use super::PreferencesTab;

/// Which global shortcut slot is currently being recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HotkeyTarget {
    /// Global screenshot capture hotkey (`AppSettings::capture_hotkey`).
    Capture,
    /// Global screen recording hotkey (`AppSettings::record_hotkey`).
    Record,
}

/// Lifecycle state of the Signed In-App Updater.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseUpdateInfo),
    Failed(String),
    Downloading(ReleaseUpdateInfo),
    Installing(ReleaseUpdateInfo),
    InstallFailed(ReleaseUpdateInfo, String),
}

/// Reactive controller shared across all Preferences tabs and footer.
#[derive(Clone)]
pub(crate) struct PrefsState {
    pub bridge: AppBridge,
    /// Window-root NSH [`Owner`] so tasks spawned from `dynamic`/`effect` UI
    /// callbacks survive subtree reruns and cancel cleanly when Preferences closes.
    owner: Owner,
    pub(super) active_tab: Signal<PreferencesTab>,
    pub(super) recording_target: Signal<Option<HotkeyTarget>>,
    pub(super) status_note: Signal<Option<String>>,
    pub(super) update_state: Signal<UpdateCheckState>,
    pub(super) update_progress: Signal<Option<UpdateProgress>>,
    pub(super) launch_at_login_enabled: Signal<bool>,
    pub(super) screen_recording_granted: Signal<bool>,
    pub(super) accessibility_granted: Signal<bool>,
    pub(super) microphone_granted: Signal<bool>,
    pub(super) microphone_requesting: Signal<bool>,
    update_cancel: Arc<Mutex<Arc<AtomicBool>>>,
    /// Monotonic sequence number guarding async update install / cancel races.
    update_seq: Signal<u64>,
    /// RAII guard keeping global shortcuts suspended while recording a custom hotkey.
    hotkey_suspension: Arc<Mutex<Option<ShortcutSuspensionGuard>>>,
}

impl PrefsState {
    /// Initializes reactive Preferences state from `bridge` and queries live OS
    /// permission and Launch-at-Login status.
    #[must_use]
    pub(crate) fn new(bridge: AppBridge) -> Self {
        let initial_settings = bridge.settings_signal().get_untracked();
        let initial_note = if bridge.startup_hotkey_failed_signal().get_untracked() {
            let lang = resolve_language(initial_settings.language);
            let label = initial_settings.capture_hotkey.display_label();
            Some(fmt_hotkey_failed(lang, &label))
        } else {
            None
        };

        let (screen_ok, ax_ok, mic_ok, login_fallback) = match &bridge.services {
            Some(services) => (
                services.permissions.screen_recording_status() == PermissionStatus::Granted,
                services.permissions.accessibility_status() == PermissionStatus::Granted,
                services.permissions.microphone_status() == PermissionStatus::Granted,
                services.launch_at_login.is_enabled(),
            ),
            None => (false, false, false, false),
        };

        let state = Self {
            bridge,
            owner: Owner::current(),
            active_tab: signal(PreferencesTab::General),
            recording_target: signal(None),
            status_note: signal(initial_note),
            update_state: signal(UpdateCheckState::Idle),
            update_progress: signal(None),
            launch_at_login_enabled: signal(login_fallback),
            screen_recording_granted: signal(screen_ok),
            accessibility_granted: signal(ax_ok),
            microphone_granted: signal(mic_ok),
            microphone_requesting: signal(false),
            update_cancel: Arc::new(Mutex::new(Arc::new(AtomicBool::new(false)))),
            update_seq: signal(0),
            hotkey_suspension: Arc::new(Mutex::new(None)),
        };

        // Surface async startup hotkey registration failures if they resolve
        // after Preferences opens.
        let state_hk = state.clone();
        nsh_core::prelude::effect(move || {
            if state_hk.bridge.startup_hotkey_failed_signal().get()
                && state_hk.status_note.get_untracked().is_none()
            {
                let cur = state_hk.bridge.settings_signal().get_untracked();
                let lang = resolve_language(cur.language);
                let label = cur.capture_hotkey.display_label();
                state_hk
                    .status_note
                    .set(Some(fmt_hotkey_failed(lang, &label)));
            }
        });

        // Query NSH desktop login-item status asynchronously (no-op in headless tests).
        let state_login = state.clone();
        state.spawn_in_window(async move {
            let enabled = launch_at_login().await;
            if enabled {
                state_login.launch_at_login_enabled.set(true);
            }
        });

        state
    }

    /// Spawns a Preferences-scoped async task under the window-root [`Owner`].
    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        spawn_if_live(self.owner, future);
    }

    /// Releases background resources (global shortcut suspension guard and any
    /// in-flight update download cancellation flag) during `Owner` teardown
    /// without touching reactive signals whose owner is already `Disposing`.
    pub(crate) fn cleanup_on_close(&self) {
        let guard = self
            .hotkey_suspension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(guard);
        if let Ok(cancel) = self.update_cancel.lock() {
            cancel.store(true, Ordering::Release);
        }
    }

    /// Switches the active Preferences tab and cancels any active hotkey recording.
    pub(crate) fn select_tab(&self, tab: PreferencesTab) {
        if self.active_tab.get_untracked() != tab {
            self.cancel_recording_hotkey();
            self.active_tab.set(tab);
            self.status_note.set(None);
            if tab == PreferencesTab::Permissions {
                self.refresh_permission_statuses();
            }
        }
    }

    /// Advances to the next Preferences tab (wrapping around).
    pub(crate) fn select_next_tab(&self) {
        self.select_tab(self.active_tab.get_untracked().next());
    }

    /// Moves to the previous Preferences tab (wrapping around).
    pub(crate) fn select_prev_tab(&self) {
        self.select_tab(self.active_tab.get_untracked().prev());
    }

    /// Re-queries Screen Recording, Accessibility, and Microphone statuses.
    pub(crate) fn refresh_permission_statuses(&self) {
        let Some(services) = &self.bridge.services else {
            return;
        };
        self.screen_recording_granted
            .set(services.permissions.screen_recording_status() == PermissionStatus::Granted);
        self.accessibility_granted
            .set(services.permissions.accessibility_status() == PermissionStatus::Granted);
        self.microphone_granted
            .set(services.permissions.microphone_status() == PermissionStatus::Granted);
    }

    /// Begins or cancels live shortcut recording for `target`.
    pub(crate) fn toggle_recording_hotkey(&self, target: HotkeyTarget) {
        if self.recording_target.get_untracked() == Some(target) {
            self.cancel_recording_hotkey();
            return;
        }
        self.recording_target.set(Some(target));
        self.status_note.set(None);
        let mut slot = self
            .hotkey_suspension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(self.bridge.suspend_global_shortcuts());
        }
    }

    /// Cancels an in-progress shortcut recording and restores global shortcuts
    /// automatically when the RAII [`ShortcutSuspensionGuard`] drops.
    pub(crate) fn cancel_recording_hotkey(&self) {
        if self.owner.is_live() {
            self.recording_target.set(None);
        }
        let guard = self
            .hotkey_suspension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        drop(guard);
    }

    /// Validates, persists, and live-registers a new global shortcut.
    pub(crate) fn apply_hotkey(&self, target: HotkeyTarget, hotkey: Hotkey) {
        let current = self.bridge.settings_signal().get_untracked();
        let lang = resolve_language(current.language);
        let label = hotkey.display_label();
        let other = match target {
            HotkeyTarget::Capture => current.record_hotkey,
            HotkeyTarget::Record => current.capture_hotkey,
        };
        if hotkey == other {
            self.status_note
                .set(Some(fmt_hotkey_conflict(lang, &label)));
            return;
        }

        self.recording_target.set(None);
        let suspension = self
            .hotkey_suspension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(guard) = suspension {
            guard.disarm();
        }

        // In headless tests (no platform services), persist directly without
        // awaiting an OS global-shortcut daemon.
        if self.bridge.services.is_none() {
            self.bridge.update_settings(|s| match target {
                HotkeyTarget::Capture => s.capture_hotkey = hotkey,
                HotkeyTarget::Record => s.record_hotkey = hotkey,
            });
            self.status_note.set(Some(match target {
                HotkeyTarget::Capture => fmt_hotkey_updated(lang, &label),
                HotkeyTarget::Record => fmt_record_hotkey_updated(lang, &label),
            }));
            return;
        }

        let (next_capture, next_record) = match target {
            HotkeyTarget::Capture => (hotkey, current.record_hotkey),
            HotkeyTarget::Record => (current.capture_hotkey, hotkey),
        };
        let (generation, cap_answer, rec_answer) = self
            .bridge
            .register_shortcuts_for(next_capture, next_record);

        let state = self.clone();
        let prefs_owner = self.owner;
        self.bridge.spawn_detached(async move {
            let cap_ok = cap_answer.await;
            let rec_ok = rec_answer.await;
            if !state.bridge.is_latest_shortcut_generation(generation) {
                return;
            }
            let target_ok = match target {
                HotkeyTarget::Capture => cap_ok,
                HotkeyTarget::Record => rec_ok,
            };
            if !target_ok {
                tracing::warn!(hotkey = %label, "failed to register custom NSH global shortcut");
                state.bridge.sync_global_shortcuts();
                if prefs_owner.is_live() {
                    state.status_note.set(Some(fmt_hotkey_failed(lang, &label)));
                }
                return;
            }

            state.bridge.set_startup_hotkey_failed(!cap_ok || !rec_ok);
            state
                .bridge
                .update_settings_without_shortcut_resync(|s| match target {
                    HotkeyTarget::Capture => s.capture_hotkey = hotkey,
                    HotkeyTarget::Record => s.record_hotkey = hotkey,
                });
            if prefs_owner.is_live() {
                state.status_note.set(Some(match target {
                    HotkeyTarget::Capture => fmt_hotkey_updated(lang, &label),
                    HotkeyTarget::Record => fmt_record_hotkey_updated(lang, &label),
                }));
            }
        });
    }

    /// Resets `target` back to its built-in default shortcut.
    pub(crate) fn reset_hotkey(&self, target: HotkeyTarget) {
        let default = match target {
            HotkeyTarget::Capture => Hotkey::DEFAULT_CAPTURE,
            HotkeyTarget::Record => Hotkey::DEFAULT_RECORD,
        };
        self.apply_hotkey(target, default);
    }

    /// Handles window-level key events (live hotkey recording + `Cmd+1..4` + `Esc`/`Cmd+W`).
    pub(crate) fn handle_key_down(&self, event: &KeyEvent) {
        let key_lower = event.key.to_ascii_lowercase();
        let mods = HotkeyModifiers {
            cmd: event.modifiers.cmd,
            ctrl: event.modifiers.ctrl,
            alt: event.modifiers.alt,
            shift: event.modifiers.shift,
        };

        if let Some(target) = self.recording_target.get_untracked() {
            if key_lower == "escape" && mods.is_empty() {
                self.cancel_recording_hotkey();
                return;
            }
            if is_modifier_only_key(&key_lower) {
                return;
            }
            let lang = self.bridge.current_language();
            let t = strings(lang);
            let Some(parsed_key) = parse_key_event(event) else {
                self.status_note
                    .set(Some(t.hotkey_unsupported_key.to_string()));
                return;
            };
            let hotkey = Hotkey::new(mods, parsed_key);
            if !hotkey.is_valid() {
                self.status_note
                    .set(Some(t.hotkey_need_modifier.to_string()));
                return;
            }
            self.apply_hotkey(target, hotkey);
            return;
        }

        if key_lower == "escape" || (event.modifiers.cmd && key_lower == "w") {
            self.bridge.close_preferences();
            return;
        }

        if mods.is_empty() {
            match key_lower.as_str() {
                "arrowleft" | "left" => {
                    self.select_prev_tab();
                    return;
                }
                "arrowright" | "right" => {
                    self.select_next_tab();
                    return;
                }
                _ => {}
            }
        }

        if event.modifiers.cmd {
            match key_lower.as_str() {
                "1" => self.select_tab(PreferencesTab::General),
                "2" => self.select_tab(PreferencesTab::Toolbar),
                "3" => self.select_tab(PreferencesTab::Permissions),
                "4" => self.select_tab(PreferencesTab::Shortcuts),
                _ => {}
            }
        }
    }

    /// Selects a preset save directory (`~/Desktop`, `~/Pictures`, or `~/Downloads`).
    pub(crate) fn select_save_location(&self, loc: SaveLocation) {
        let lang = self.bridge.current_language();
        self.bridge.update_settings(|s| {
            s.save_location = loc;
            s.custom_save_dir = None;
        });
        let display = format!("~/{}", loc.home_subdir());
        self.status_note.set(Some(fmt_save_updated(lang, &display)));
    }

    /// Opens the native folder picker via `AppBridge::prompt_pick_folder` (`FileDialog::open_folder`).
    pub(crate) fn choose_custom_save_dir(&self) {
        let state = self.clone();
        self.spawn_in_window(async move {
            let Ok(Some(chosen)) = state.bridge.prompt_pick_folder().await else {
                return;
            };
            let raw = chosen.to_string_lossy().to_string();
            let lang = state.bridge.current_language();
            state.bridge.update_settings(|s| {
                s.custom_save_dir = Some(raw.clone());
            });
            let display = shorten_home_path(&raw);
            state
                .status_note
                .set(Some(fmt_save_updated(lang, &display)));
        });
    }

    /// Updates the active theme preference (immediately updates NSH color scheme).
    pub(crate) fn select_theme(&self, pref: ThemePreference) {
        self.bridge.update_settings(|s| s.theme = pref);
    }

    /// Updates the active UI language preference reactively.
    pub(crate) fn select_language(&self, pref: LanguagePreference) {
        self.bridge.update_settings(|s| s.language = pref);
        self.status_note.set(None);
    }

    /// Updates the screenshot color profile (`sRGB` vs `Display P3`).
    pub(crate) fn select_color_profile(&self, profile: apus_core::settings::CaptureColorProfile) {
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.color_profile = profile);
    }

    /// Updates the default screenshot export format (`PNG` / `JPEG` / `WebP`).
    pub(crate) fn select_save_format(&self, format: ImageExportFormat) {
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.save_format = format);
    }

    /// Updates the JPEG/WebP export quality (`40..=100`).
    pub(crate) fn select_jpeg_quality(&self, quality: u8) {
        let clamped = quality.clamp(MIN_JPEG_QUALITY, MAX_JPEG_QUALITY);
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.jpeg_quality = clamped);
    }

    /// Updates the screenshot filename template preset.
    pub(crate) fn select_filename_template(&self, template: &str) {
        let template = template.to_string();
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.filename_template = template);
    }

    /// Toggles save-completion notifications.
    pub(crate) fn toggle_save_notifications(&self, enabled: bool) {
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.save_notifications = enabled);
    }

    /// Updates the delayed screenshot capture wait duration (`1..=30` seconds).
    pub(crate) fn select_capture_delay_secs(&self, secs: u8) {
        let normalized = apus_core::settings::normalize_capture_delay_secs(secs);
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.capture_delay_secs = normalized);
    }

    /// Updates the pre-recording countdown duration (`0` = Off, `3` = 3s).
    pub(crate) fn select_recording_countdown(&self, secs: u8) {
        let normalized = if secs >= 3 { 3 } else { 0 };
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.recording_countdown_secs = normalized);
    }

    /// Updates the default recording container format (`MP4` / `GIF`).
    pub(crate) fn select_recording_default_format(&self, format: RecordingFormat) {
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.recording_options.set_format(format));
    }

    /// Updates the default MP4 video codec (`H.264` / `HEVC`).
    pub(crate) fn select_recording_default_codec(&self, codec: VideoCodec) {
        self.bridge
            .update_settings_without_shortcut_resync(|s| s.recording_options.codec = codec);
    }

    /// Toggles the default click highlight indicator for new recordings.
    pub(crate) fn toggle_recording_default_clicks(&self, enabled: bool) {
        self.bridge.update_settings_without_shortcut_resync(|s| {
            s.recording_options.show_click_highlight = enabled;
        });
    }

    /// Toggles the default keystroke HUD indicator for new recordings.
    pub(crate) fn toggle_recording_default_keystrokes(&self, enabled: bool) {
        self.bridge.update_settings_without_shortcut_resync(|s| {
            s.recording_options.show_keystrokes = enabled;
        });
    }

    /// Toggles Launch at Login using NSH's `set_launch_at_login` API (falling back
    /// to `apus_platform`'s provider when running outside a packaged NSH bundle).
    pub(crate) fn toggle_launch_at_login(&self, checked: bool) {
        let state = self.clone();
        self.spawn_in_window(async move {
            match set_launch_at_login(checked).await {
                Ok(()) => {
                    state.launch_at_login_enabled.set(checked);
                    state.status_note.set(None);
                }
                Err(nsh_err) => {
                    if let Some(services) = &state.bridge.services {
                        if let Err(plat_err) = services.launch_at_login.set_enabled(checked) {
                            state.status_note.set(Some(plat_err.to_string()));
                        } else {
                            state.status_note.set(None);
                        }
                        state
                            .launch_at_login_enabled
                            .set(services.launch_at_login.is_enabled());
                    } else {
                        state.launch_at_login_enabled.set(checked);
                        state.status_note.set(Some(nsh_err.to_string()));
                    }
                }
            }
        });
    }

    /// Toggles anonymous crash/error diagnostics.
    pub(crate) fn toggle_diagnostics(&self, checked: bool) {
        self.bridge
            .update_settings(|s| s.diagnostics_enabled = checked);
    }

    /// Exports scrubbed diagnostic logs into the user's save directory off-thread
    /// and opens the exported bundle in the default viewer.
    pub(crate) fn export_diagnostic_logs(&self) {
        let save_dir = self.bridge.shared_settings.save_directory();
        let state = self.clone();
        let owner = self.owner;
        self.spawn_in_window(async move {
            let res = blocking(move || {
                let path = diagnostics::export_diagnostic_logs(&save_dir)?;
                let _ = open_file_in_default_app(&path);
                Ok::<_, String>(path)
            })
            .await;
            if !owner.is_live() {
                return;
            }
            let lang = state.bridge.current_language();
            match res {
                Ok(Ok(path)) => {
                    let name = path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().to_string(),
                    );
                    state
                        .status_note
                        .set(Some(format!("{}: {name}", strings(lang).logs_exported)));
                }
                Ok(Err(err)) => {
                    state.status_note.set(Some(err));
                }
                Err(join_err) => {
                    state.status_note.set(Some(join_err.to_string()));
                }
            }
        });
    }

    /// Copies the local diagnostics log directory path to the clipboard.
    pub(crate) fn copy_log_directory(&self) {
        let log_path = diagnostics::log_file_path();
        let dir = log_path.parent().map_or_else(
            || log_path.display().to_string(),
            |p| p.display().to_string(),
        );
        self.bridge.copy_text(dir.clone());
        let lang = self.bridge.current_language();
        self.status_note.set(Some(format!(
            "{} {}",
            strings(lang).prefs_copied_dir,
            shorten_home_path(&dir)
        )));
    }

    /// Checks GitHub Releases off-thread for a newer signed release.
    pub(crate) fn trigger_update_check(&self) {
        if matches!(
            self.update_state.get_untracked(),
            UpdateCheckState::Checking
                | UpdateCheckState::Downloading(_)
                | UpdateCheckState::Installing(_)
        ) {
            return;
        }
        self.update_state.set(UpdateCheckState::Checking);
        let state = self.clone();
        let current_ver = env!("CARGO_PKG_VERSION").to_string();
        self.spawn_in_window(async move {
            let result = blocking(move || check_for_update("hengistchan/apus", &current_ver)).await;
            let next = match result {
                Ok(Ok(Some(info))) => UpdateCheckState::Available(info),
                Ok(Ok(None)) => UpdateCheckState::UpToDate,
                Ok(Err(err)) => UpdateCheckState::Failed(err.to_string()),
                Err(join_err) => UpdateCheckState::Failed(join_err.to_string()),
            };
            state.update_state.set(next);
        });
    }

    /// Downloads, verifies (Ed25519), and installs `info`, then quits to let
    /// the detached helper swap the bundle and relaunch Apus.
    pub(crate) fn start_update_install(&self, info: ReleaseUpdateInfo) {
        if matches!(
            self.update_state.get_untracked(),
            UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
        ) {
            return;
        }
        let seq = self.update_seq.get_untracked().wrapping_add(1);
        self.update_seq.set(seq);
        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut guard) = self.update_cancel.lock() {
            *guard = Arc::clone(&cancel);
        }
        self.update_progress.set(None);
        self.update_state
            .set(UpdateCheckState::Downloading(info.clone()));

        let state = self.clone();
        let tag = info.tag_name.clone();
        let shared_progress = Arc::new(Mutex::new(None::<UpdateProgress>));
        let progress_writer = Arc::clone(&shared_progress);
        let progress_reader = Arc::clone(&shared_progress);

        // Background progress publisher.
        let state_poll = self.clone();
        self.spawn_in_window(async move {
            loop {
                nsh_core::prelude::timer(std::time::Duration::from_millis(200)).await;
                if state_poll.update_seq.get_untracked() != seq
                    || !matches!(
                        state_poll.update_state.get_untracked(),
                        UpdateCheckState::Downloading(_)
                    )
                {
                    break;
                }
                if let Ok(guard) = progress_reader.lock() {
                    state_poll.update_progress.set(*guard);
                }
            }
        });

        let cancel_check = Arc::clone(&cancel);
        self.spawn_in_window(async move {
            let result = blocking(move || {
                download_update(
                    "hengistchan/apus",
                    &tag,
                    &mut |p| {
                        if let Ok(mut guard) = progress_writer.lock() {
                            *guard = Some(p);
                        }
                    },
                    &cancel,
                )
            })
            .await;

            if state.update_seq.get_untracked() != seq || cancel_check.load(Ordering::Acquire) {
                return;
            }

            match result {
                Ok(Ok(staged)) => {
                    state
                        .update_state
                        .set(UpdateCheckState::Installing(info.clone()));
                    // `install_update` runs `codesign --verify --deep --strict`
                    // synchronously, so keep it off the UI thread.
                    let install_res = blocking(move || install_update(&staged)).await;
                    if !state.owner.is_live() {
                        return;
                    }
                    match install_res {
                        Ok(Ok(())) => quit(),
                        Ok(Err(err)) => {
                            state
                                .update_state
                                .set(UpdateCheckState::InstallFailed(info, err.to_string()));
                        }
                        Err(join_err) => {
                            state
                                .update_state
                                .set(UpdateCheckState::InstallFailed(info, join_err.to_string()));
                        }
                    }
                }
                Ok(Err(err)) => {
                    state
                        .update_state
                        .set(UpdateCheckState::InstallFailed(info, err.to_string()));
                }
                Err(join_err) => {
                    state
                        .update_state
                        .set(UpdateCheckState::InstallFailed(info, join_err.to_string()));
                }
            }
        });
    }

    /// Cancels an active update download.
    pub(crate) fn cancel_update_install(&self) {
        if let Ok(guard) = self.update_cancel.lock() {
            guard.store(true, Ordering::Release);
        }
        if !self.owner.is_live() {
            return;
        }
        let next_seq = self.update_seq.get_untracked().wrapping_add(1);
        self.update_seq.set(next_seq);
        if let UpdateCheckState::Downloading(info) = self.update_state.get_untracked() {
            self.update_state.set(UpdateCheckState::Available(info));
        }
    }

    /// Copies the Homebrew cask upgrade command to the system clipboard.
    pub(crate) fn copy_brew_upgrade(&self) {
        let lang = self.bridge.current_language();
        self.bridge
            .copy_text("brew update && brew upgrade --cask hengistchan/apus/apus");
        self.status_note
            .set(Some(strings(lang).updates_brew_copied.to_string()));
    }

    /// Requests Screen Recording permission or refreshes status if already granted.
    pub(crate) fn request_screen_recording(&self) {
        if let Some(services) = &self.bridge.services {
            if services.permissions.screen_recording_status() != PermissionStatus::Granted {
                let _ = services.permissions.request_screen_recording();
            }
            self.refresh_permission_statuses();
        }
    }

    /// Toggles opt-in `AXUIElement` UI-element Smart Snap.
    pub(crate) fn toggle_ui_element_snap(&self, enabled: bool) {
        let lang = self.bridge.current_language();
        let t = strings(lang);
        self.bridge.update_settings(|s| s.ui_element_snap = enabled);
        let ax_ok = self.accessibility_granted.get_untracked();
        if enabled && !ax_ok {
            self.status_note.set(Some(t.note_ax_needed.to_string()));
        } else {
            self.status_note.set(Some(
                if enabled {
                    t.note_ui_snap_on
                } else {
                    t.note_ui_snap_off
                }
                .to_string(),
            ));
        }
    }

    /// Prompts macOS Accessibility permission for UI-element Smart Snap.
    pub(crate) fn request_accessibility(&self) {
        let lang = self.bridge.current_language();
        if let Some(services) = &self.bridge.services {
            let _ = services.permissions.request_accessibility();
            self.refresh_permission_statuses();
        }
        self.status_note
            .set(Some(strings(lang).note_ax_prompted.to_string()));
    }

    /// Requests Microphone permission off-thread so the UI never blocks on macOS's
    /// synchronous AVFoundation authorization prompt, then publishes updated status.
    pub(crate) fn request_microphone(&self) {
        let Some(services) = self.bridge.services.clone() else {
            return;
        };
        if services.permissions.microphone_status() == PermissionStatus::Granted {
            self.refresh_permission_statuses();
            return;
        }
        if self.microphone_requesting.get_untracked() {
            return;
        }
        self.microphone_requesting.set(true);
        let state = self.clone();
        let owner = self.owner;
        self.spawn_in_window(async move {
            let perms = Arc::clone(&services.permissions);
            let _ = blocking(move || perms.request_microphone()).await;
            if owner.is_live() {
                state.microphone_requesting.set(false);
                state.refresh_permission_statuses();
            }
        });
    }

    /// Clears stale macOS TCC permission records for Apus and immediately
    /// re-registers the current bundle so users do not have to manually remove
    /// old entries and re-add Apus in System Settings.
    pub(crate) fn reset_permission_records(&self) {
        let lang = self.bridge.current_language();
        let t = strings(lang);
        let Some(services) = self.bridge.services.clone() else {
            self.status_note.set(Some(t.perm_reset_failed.to_string()));
            return;
        };
        let want_a11y = self
            .bridge
            .settings_signal()
            .get_untracked()
            .ui_element_snap;
        let state = self.clone();
        let owner = self.owner;
        self.spawn_in_window(async move {
            let perms = Arc::clone(&services.permissions);
            let res = blocking(move || {
                let out = perms.reset_permission_records();
                if out.is_ok() {
                    // Re-register the current bundle with Screen Recording (and
                    // Accessibility if Smart Snap is enabled) right after clearing
                    // stale entries so System Settings displays the fresh app.
                    let _ = perms.request_screen_recording();
                    if want_a11y {
                        let _ = perms.request_accessibility();
                    }
                }
                out
            })
            .await;
            if !owner.is_live() {
                return;
            }
            match res {
                Ok(Ok(())) => state.status_note.set(Some(t.perm_reset_done.to_string())),
                Ok(Err(err)) => state
                    .status_note
                    .set(Some(format!("{}: {err}", t.perm_reset_failed))),
                Err(err) => state
                    .status_note
                    .set(Some(format!("{}: {err}", t.perm_reset_failed))),
            }
            state.refresh_permission_statuses();
        });
    }

    /// Relaunches Apus after permission changes.
    pub(crate) fn restart_app(&self) {
        match relaunch_app() {
            Ok(()) => quit(),
            Err(_) => {
                let lang = self.bridge.current_language();
                self.status_note
                    .set(Some(strings(lang).restart_unavailable.to_string()));
            }
        }
    }

    /// Toggles visibility of a customizable annotation tool in the inline toolbar.
    pub(crate) fn toggle_toolbar_tool(&self, tool: ToolbarToolId) {
        self.bridge.update_settings(|s| s.toolbar.toggle(tool));
    }

    /// Moves a visible annotation tool one position earlier in the inline toolbar.
    pub(crate) fn move_toolbar_tool_up(&self, tool: ToolbarToolId) {
        self.bridge.update_settings(|s| {
            s.toolbar.move_up(tool);
        });
    }

    /// Moves a visible annotation tool one position later in the inline toolbar.
    pub(crate) fn move_toolbar_tool_down(&self, tool: ToolbarToolId) {
        self.bridge.update_settings(|s| {
            s.toolbar.move_down(tool);
        });
    }

    /// Restores the default inline annotation toolbar order and visibility.
    pub(crate) fn reset_toolbar_tools(&self) {
        self.bridge.update_settings(|s| s.toolbar.reset());
    }
}

/// Formats a shortened display path (replacing `$HOME` prefix with `~`).
#[must_use]
pub(crate) fn shorten_home_path(raw: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = raw.strip_prefix(&home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~{rest}");
    }
    raw.to_string()
}

/// Formats the active save destination path for display in Preferences.
#[must_use]
pub(crate) fn format_save_display(current: &AppSettings) -> String {
    if let Some(custom) = &current.custom_save_dir {
        shorten_home_path(custom)
    } else {
        format!("~/{}", current.save_location.home_subdir())
    }
}

fn is_modifier_only_key(key_lower: &str) -> bool {
    matches!(
        key_lower,
        "shift"
            | "control"
            | "alt"
            | "meta"
            | "super"
            | "command"
            | "option"
            | "platform"
            | "capslock"
            | "fn"
            | "altgraph"
    )
}

/// Parses an NSH [`KeyEvent`] into a [`HotkeyKey`], preferring the physical DOM
/// `code` when present (so `Option+X` on macOS maps cleanly to `X` instead of `≈`).
fn parse_key_event(event: &KeyEvent) -> Option<HotkeyKey> {
    if let Some(from_code) = parse_dom_code(event.code.as_str()) {
        return Some(from_code);
    }
    HotkeyKey::from_token(event.key.as_str())
}

fn parse_dom_code(code: &str) -> Option<HotkeyKey> {
    if let Some(letter) = code.strip_prefix("Key") {
        return HotkeyKey::from_token(letter);
    }
    if let Some(digit) = code.strip_prefix("Digit") {
        return HotkeyKey::from_token(digit);
    }
    match code {
        "F1" => Some(HotkeyKey::F1),
        "F2" => Some(HotkeyKey::F2),
        "F3" => Some(HotkeyKey::F3),
        "F4" => Some(HotkeyKey::F4),
        "F5" => Some(HotkeyKey::F5),
        "F6" => Some(HotkeyKey::F6),
        "F7" => Some(HotkeyKey::F7),
        "F8" => Some(HotkeyKey::F8),
        "F9" => Some(HotkeyKey::F9),
        "F10" => Some(HotkeyKey::F10),
        "F11" => Some(HotkeyKey::F11),
        "F12" => Some(HotkeyKey::F12),
        "Space" => Some(HotkeyKey::Space),
        "Tab" => Some(HotkeyKey::Tab),
        "Enter" => Some(HotkeyKey::Enter),
        "Backspace" => Some(HotkeyKey::Backspace),
        "Delete" => Some(HotkeyKey::Delete),
        "Minus" => Some(HotkeyKey::Minus),
        "Equal" => Some(HotkeyKey::Equal),
        "BracketLeft" => Some(HotkeyKey::BracketLeft),
        "BracketRight" => Some(HotkeyKey::BracketRight),
        "Backslash" => Some(HotkeyKey::Backslash),
        "Semicolon" => Some(HotkeyKey::Semicolon),
        "Quote" => Some(HotkeyKey::Quote),
        "Comma" => Some(HotkeyKey::Comma),
        "Period" => Some(HotkeyKey::Period),
        "Slash" => Some(HotkeyKey::Slash),
        "Backquote" => Some(HotkeyKey::Backquote),
        "ArrowUp" => Some(HotkeyKey::Up),
        "ArrowDown" => Some(HotkeyKey::Down),
        "ArrowLeft" => Some(HotkeyKey::Left),
        "ArrowRight" => Some(HotkeyKey::Right),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::settings::CaptureColorProfile;
    use nsh_core::prelude::{Component, IntoElement, NoEvent, Scope, view};
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    fn make_key_event(key: &'static str, code: &'static str, mods: HotkeyModifiers) -> KeyEvent {
        let mut event = KeyEvent::default();
        event.key = key.into();
        event.code = code.into();
        event.modifiers.cmd = mods.cmd;
        event.modifiers.ctrl = mods.ctrl;
        event.modifiers.alt = mods.alt;
        event.modifiers.shift = mods.shift;
        event
    }

    #[test]
    fn shorten_home_path_and_format_save_display() {
        assert_eq!(
            shorten_home_path("/opt/apus-captures"),
            "/opt/apus-captures"
        );
        if let Ok(home) = std::env::var("HOME")
            && !home.is_empty()
        {
            assert_eq!(shorten_home_path(&home), "~");
            assert_eq!(shorten_home_path(&format!("{home}/Shots")), "~/Shots");
        }

        let mut settings = AppSettings {
            save_location: SaveLocation::Pictures,
            custom_save_dir: None,
            ..AppSettings::default()
        };
        assert_eq!(format_save_display(&settings), "~/Pictures");
        settings.save_location = SaveLocation::Downloads;
        assert_eq!(format_save_display(&settings), "~/Downloads");
        settings.custom_save_dir = Some("/opt/custom/dir".to_string());
        assert_eq!(format_save_display(&settings), "/opt/custom/dir");
    }

    #[test]
    fn modifier_only_detection_and_dom_code_parsing() {
        for key in [
            "shift", "control", "alt", "meta", "super", "command", "option", "platform",
            "capslock", "fn", "altgraph",
        ] {
            assert!(is_modifier_only_key(key), "expected modifier: {key}");
        }
        for key in ["a", "escape", "f1", "space", "enter"] {
            assert!(!is_modifier_only_key(key), "expected non-modifier: {key}");
        }

        assert_eq!(parse_dom_code("KeyA"), HotkeyKey::from_token("A"));
        assert_eq!(parse_dom_code("Digit4"), HotkeyKey::from_token("4"));
        assert_eq!(parse_dom_code("F12"), Some(HotkeyKey::F12));
        assert_eq!(parse_dom_code("Space"), Some(HotkeyKey::Space));
        assert_eq!(parse_dom_code("ArrowUp"), Some(HotkeyKey::Up));
        assert_eq!(parse_dom_code("BracketLeft"), Some(HotkeyKey::BracketLeft));
        assert_eq!(parse_dom_code("UnknownCode"), None);

        // Prefers physical DOM `code` (e.g. macOS Option+X reports key "≈").
        let opt_x = make_key_event(
            "≈",
            "KeyX",
            HotkeyModifiers {
                alt: true,
                ..HotkeyModifiers::default()
            },
        );
        assert_eq!(parse_key_event(&opt_x), HotkeyKey::from_token("X"));

        // Falls back to logical `key` when DOM `code` is empty.
        let fallback = make_key_event("s", "", HotkeyModifiers::default());
        assert_eq!(parse_key_event(&fallback), HotkeyKey::from_token("S"));
    }

    #[test]
    fn prefs_state_tabs_and_hotkey_recording_transitions() -> Result<(), Box<dyn std::error::Error>>
    {
        struct PrefsHarness;
        impl Component for PrefsHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let state = PrefsState::new(bridge.clone());
                assert_eq!(state.active_tab.get_untracked(), PreferencesTab::General);

                // Tab cycling wraps around and cancels active hotkey recording.
                state.toggle_recording_hotkey(HotkeyTarget::Capture);
                assert_eq!(
                    state.recording_target.get_untracked(),
                    Some(HotkeyTarget::Capture)
                );
                state.select_next_tab();
                assert_eq!(state.active_tab.get_untracked(), PreferencesTab::Toolbar);
                assert_eq!(state.recording_target.get_untracked(), None);
                state.select_prev_tab();
                state.select_prev_tab();
                assert_eq!(state.active_tab.get_untracked(), PreferencesTab::Shortcuts);

                // Keyboard navigation when not recording.
                state.handle_key_down(&make_key_event(
                    "ArrowRight",
                    "ArrowRight",
                    HotkeyModifiers::default(),
                ));
                assert_eq!(state.active_tab.get_untracked(), PreferencesTab::General);
                state.handle_key_down(&make_key_event(
                    "3",
                    "Digit3",
                    HotkeyModifiers {
                        cmd: true,
                        ..HotkeyModifiers::default()
                    },
                ));
                assert_eq!(
                    state.active_tab.get_untracked(),
                    PreferencesTab::Permissions
                );

                // Conflict with the opposite slot is rejected without overwriting.
                let record_default = bridge.settings_snapshot().record_hotkey;
                state.toggle_recording_hotkey(HotkeyTarget::Capture);
                state.apply_hotkey(HotkeyTarget::Capture, record_default);
                assert_eq!(
                    state.recording_target.get_untracked(),
                    Some(HotkeyTarget::Capture)
                );
                assert!(state.status_note.get_untracked().is_some());
                assert_eq!(
                    bridge.settings_snapshot().capture_hotkey,
                    Hotkey::DEFAULT_CAPTURE
                );

                // Modifier-only event is ignored; bare Escape cancels recording.
                state.status_note.set(None);
                state.handle_key_down(&make_key_event(
                    "Shift",
                    "ShiftLeft",
                    HotkeyModifiers {
                        shift: true,
                        ..HotkeyModifiers::default()
                    },
                ));
                assert_eq!(
                    state.recording_target.get_untracked(),
                    Some(HotkeyTarget::Capture)
                );
                assert_eq!(state.status_note.get_untracked(), None);
                state.handle_key_down(&make_key_event(
                    "Escape",
                    "Escape",
                    HotkeyModifiers::default(),
                ));
                assert_eq!(state.recording_target.get_untracked(), None);

                // Recording rejects keys without modifiers and commits valid combos.
                state.toggle_recording_hotkey(HotkeyTarget::Capture);
                state.handle_key_down(&make_key_event("k", "KeyK", HotkeyModifiers::default()));
                assert!(state.status_note.get_untracked().is_some());
                assert_eq!(
                    state.recording_target.get_untracked(),
                    Some(HotkeyTarget::Capture)
                );
                let combo = HotkeyModifiers {
                    cmd: true,
                    shift: true,
                    ..HotkeyModifiers::default()
                };
                state.handle_key_down(&make_key_event("k", "KeyK", combo));
                assert_eq!(state.recording_target.get_untracked(), None);
                assert_eq!(
                    bridge.settings_snapshot().capture_hotkey,
                    Hotkey::new(combo, HotkeyKey::K)
                );

                // Reset restores default shortcut.
                state.reset_hotkey(HotkeyTarget::Capture);
                assert_eq!(
                    bridge.settings_snapshot().capture_hotkey,
                    Hotkey::DEFAULT_CAPTURE
                );

                // Toggle recording same target twice cancels it.
                state.toggle_recording_hotkey(HotkeyTarget::Record);
                assert_eq!(
                    state.recording_target.get_untracked(),
                    Some(HotkeyTarget::Record)
                );
                state.toggle_recording_hotkey(HotkeyTarget::Record);
                assert_eq!(state.recording_target.get_untracked(), None);

                view()
            }
        }

        let _app = Headless::start(EngineConfig::new(
            nsh_testing::windowed_root::<PrefsHarness>(),
        ))?;
        Ok(())
    }

    #[test]
    fn prefs_state_settings_validation_and_toolbar_helpers()
    -> Result<(), Box<dyn std::error::Error>> {
        struct SettingsHarness;
        impl Component for SettingsHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    custom_save_dir: Some("/opt/custom".to_string()),
                    ..AppSettings::default()
                });
                let state = PrefsState::new(bridge.clone());

                // Save preset clears custom_save_dir.
                state.select_save_location(SaveLocation::Downloads);
                let snap = bridge.settings_snapshot();
                assert_eq!(snap.save_location, SaveLocation::Downloads);
                assert_eq!(snap.custom_save_dir, None);

                // JPEG quality clamping & countdown normalization.
                state.select_jpeg_quality(1);
                assert_eq!(bridge.settings_snapshot().jpeg_quality, MIN_JPEG_QUALITY);
                state.select_jpeg_quality(250);
                assert_eq!(bridge.settings_snapshot().jpeg_quality, MAX_JPEG_QUALITY);
                state.select_capture_delay_secs(0);
                assert_eq!(bridge.settings_snapshot().capture_delay_secs, 1);
                state.select_capture_delay_secs(7);
                assert_eq!(bridge.settings_snapshot().capture_delay_secs, 7);
                state.select_capture_delay_secs(99);
                assert_eq!(bridge.settings_snapshot().capture_delay_secs, 30);

                state.select_recording_countdown(2);
                assert_eq!(bridge.settings_snapshot().recording_countdown_secs, 0);
                state.select_recording_countdown(5);
                assert_eq!(bridge.settings_snapshot().recording_countdown_secs, 3);

                // General & recording preference setters.
                state.select_theme(ThemePreference::Dark);
                state.select_language(LanguagePreference::SimplifiedChinese);
                state.select_color_profile(CaptureColorProfile::DisplayP3);
                state.select_save_format(ImageExportFormat::Webp);
                state.select_filename_template("Shot-{date}");
                state.toggle_save_notifications(false);
                state.select_recording_default_format(RecordingFormat::Gif);
                state.select_recording_default_codec(VideoCodec::Hevc);
                state.toggle_recording_default_clicks(true);
                state.toggle_recording_default_keystrokes(true);
                let snap = bridge.settings_snapshot();
                assert_eq!(snap.theme, ThemePreference::Dark);
                assert_eq!(snap.language, LanguagePreference::SimplifiedChinese);
                assert_eq!(snap.color_profile, CaptureColorProfile::DisplayP3);
                assert_eq!(snap.save_format, ImageExportFormat::Webp);
                assert_eq!(snap.filename_template, "Shot-{date}");
                assert!(!snap.save_notifications);
                assert_eq!(snap.recording_options.format, RecordingFormat::Gif);
                assert_eq!(snap.recording_options.codec, VideoCodec::Hevc);
                assert!(snap.recording_options.show_click_highlight);
                assert!(snap.recording_options.show_keystrokes);

                // Toolbar customization & reset.
                let default_toolbar = AppSettings::default().toolbar;
                state.toggle_toolbar_tool(ToolbarToolId::Rectangle);
                assert_ne!(bridge.settings_snapshot().toolbar, default_toolbar);
                state.move_toolbar_tool_down(ToolbarToolId::Arrow);
                state.move_toolbar_tool_up(ToolbarToolId::Arrow);
                state.reset_toolbar_tools();
                assert_eq!(bridge.settings_snapshot().toolbar, default_toolbar);

                // Cleanup drops any active suspension guard and flags cancellation.
                state.toggle_recording_hotkey(HotkeyTarget::Capture);
                state.cleanup_on_close();
                assert!(
                    state
                        .update_cancel
                        .lock()
                        .expect("update_cancel lock")
                        .load(Ordering::Acquire)
                );

                view()
            }
        }

        let _app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
            SettingsHarness,
        >()))?;
        Ok(())
    }
}
