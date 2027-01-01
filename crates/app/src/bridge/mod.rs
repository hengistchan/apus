//! Reactive application controller & native bridge facade (`AppBridge`).
//!
//! Centralizes all command dispatch, reactive state (`Signal`), settings
//! persistence (`SharedSettings`), NSH desktop integrations (Tray, Global
//! Shortcuts, Clipboard, Save/Open Dialogs, Notifications, Launch-at-Login),
//! URL-scheme command routing, and `apus-platform` background orchestration.
//!
//! ## Future TSX Extension Point
//!
//! All domain commands and reactive accessors live on [`AppBridge`] rather
//! than inside individual views. When TSX views or community plugins are added
//! in the future, a thin `#[native_module("apus/native")]` wrapper can bind
//! directly to [`AppBridge`]'s methods and signals without rewriting any
//! capture, annotation, OCR, pin, scroll, recording, or settings logic.

mod capture;
mod export;
mod pin;
mod recording;
mod sessions;
mod settings_store;
mod shortcuts;
mod tray;

#[cfg(test)]
pub(crate) use export::reserve_unique_path_with_limit;
pub(crate) use export::{
    SavePathReservation, SaveTarget, next_staging_temp_path, publish_file_chosen,
    publish_file_no_overwrite, reserve_unique_path, save_rgba_to_target,
};
pub use export::{local_utc_offset_secs, timestamp_filename};
pub use sessions::{CaptureSession, OverlayMode, PinEntry, RecordingSession, ScrollSession};
pub use settings_store::SharedSettings;
pub use shortcuts::{ShortcutSuspensionGuard, hotkey_to_nsh_keystroke};

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apus_core::capture::{RecentCapture, RecentCaptureList};
use apus_core::coords::LogicalRect;
use apus_core::settings::{AppSettings, ResolvedLanguage, ThemePreference};
use apus_platform::{PermissionStatus, PlatformServices, default_services};
use nsh_core::element::desktop::WindowRef;
use nsh_core::prelude::{Owner, ReadSignal, Signal, SignalEquals, signal, signal_with, spawn};

use crate::diagnostics;
use crate::i18n::resolve_language;
use crate::theme::{SurfaceTheme, apply_theme_preference};

/// Parsed command routed by [`AppBridge::handle_url_command`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UrlCommand {
    Capture,
    Record,
    PinClipboard,
    Preferences,
}

/// Strictly parses an `apus://<host>` command URL.
///
/// Requires exact `apus` scheme (case-insensitive), rejects whitespace, control
/// characters, backslashes, userinfo (`@`), and unexpected subpaths (only empty
/// path or `"/"` is accepted).
fn parse_url_command(raw: &str) -> Option<UrlCommand> {
    let trimmed = raw.trim();
    let (scheme, rest) = trimmed.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("apus") {
        return None;
    }
    if rest
        .chars()
        .any(|c| c.is_whitespace() || c.is_control() || c == '\\')
    {
        return None;
    }
    let after_query = rest.split(['?', '#']).next().unwrap_or(rest);
    let (host, path) = match after_query.split_once('/') {
        Some((h, p)) => (h, p),
        None => (after_query, ""),
    };
    if host.is_empty() || host.contains('@') || host.contains(':') {
        return None;
    }
    if !path.is_empty() {
        return None;
    }
    match host {
        "capture" => Some(UrlCommand::Capture),
        "record" => Some(UrlCommand::Record),
        "pin-clipboard" => Some(UrlCommand::PinClipboard),
        "preferences" => Some(UrlCommand::Preferences),
        _ => None,
    }
}

/// Shared reactive application controller & native bridge.
///
/// Cheap to clone (`Copy` signals + `Arc` handles) and safe to pass into
/// every NSH component and callback.
#[derive(Clone)]
pub struct AppBridge {
    /// OS platform services (`ScreenCaptureKit`, `CGWindowList`, `AXUIElement`, Vision OCR, etc.).
    pub services: Option<Arc<PlatformServices>>,
    /// Disk-backed thread-safe settings store.
    pub shared_settings: SharedSettings,
    /// Reactive settings snapshot.
    settings: Signal<AppSettings>,
    /// Reactive theme preference.
    theme_pref: Signal<ThemePreference>,
    /// Active per-display capture overlay session, if any.
    overlay_session: Signal<Option<CaptureSession>>,
    /// Display id that currently owns an active drag/selection across multi-display overlays.
    locked_display: Signal<Option<u32>>,
    /// Monotonic counter raised by the app-scoped Escape fallback so overlay
    /// windows can run layered dismiss even when they are not key.
    overlay_escape_seq: Signal<u64>,
    /// Active floating Smart Pin windows.
    pins: Signal<Vec<PinEntry>>,
    /// Active Scroll Capture session, if any.
    scroll_session: Signal<Option<ScrollSession>>,
    /// Active Screen Recording or Preview session, if any.
    recording_session: Signal<Option<RecordingSession>>,
    /// Bounded recent-captures list mirrored into [`Self::recent_captures`].
    recent_captures_list: Arc<Mutex<RecentCaptureList>>,
    /// Reactive snapshot of recent saved captures (most recent first, max 10).
    recent_captures: Signal<Vec<RecentCapture>>,
    /// Last confirmed `(display_id, region)` for Repeat Last Region.
    last_selection: Signal<Option<(u32, LogicalRect)>>,
    /// Whether the Preferences window is open.
    preferences_open: Signal<bool>,
    /// Set to `true` when Preferences was opened via "Check for Updates".
    preferences_check_updates: Signal<bool>,
    /// `true` if registering the global capture or record shortcut failed.
    startup_hotkey_failed: Signal<bool>,
    /// Monotonic counter for session/window ids.
    next_id: Arc<AtomicU64>,
    /// Re-entrancy guard preventing overlapping `ScreenCaptureKit` snapshots.
    capture_in_flight: Arc<AtomicBool>,
    /// Monotonic generation counter cancelling superseded delayed captures.
    capture_delay_generation: Arc<AtomicU64>,
    /// Ensures the 5s Smart Pin stuck-overlay watchdog timer is started once.
    watchdog_started: Arc<AtomicBool>,
    /// Active RAII global-shortcut suspension count (e.g. while recording a hotkey).
    pub(super) shortcut_suspensions: Arc<AtomicUsize>,
    /// Monotonic generation counter invalidating superseded async shortcut registrations.
    shortcut_generation: Arc<AtomicU64>,
    /// Live handle to the Preferences window so re-opening focuses it when already open.
    preferences_window: Signal<Option<WindowRef>>,
    /// Live [`WindowRef`]s for open Smart Pin panels, used by the stuck-overlay watchdog.
    pin_windows: Signal<Vec<(u64, WindowRef)>>,
    /// Root reactive [`Owner`] that owns all [`AppBridge`] signals.
    owner: Owner,
}

impl AppBridge {
    /// Creates a production [`AppBridge`] wired to real OS [`PlatformServices`]
    /// and disk-backed [`SharedSettings`].
    #[must_use]
    pub fn new() -> Self {
        let services = match default_services() {
            Ok(svc) => Some(Arc::new(svc)),
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize platform services");
                None
            }
        };
        let shared_settings = SharedSettings::process_default();
        Self::with_parts(services, shared_settings)
    }

    /// Creates a headless/test [`AppBridge`] without initializing real macOS
    /// capture services or touching disk settings.
    #[must_use]
    pub fn headless(initial_settings: AppSettings) -> Self {
        Self::with_parts(None, SharedSettings::in_memory(initial_settings))
    }

    /// Read-only reactive view of the current [`AppSettings`].
    #[must_use]
    pub fn settings_signal(&self) -> ReadSignal<AppSettings> {
        self.settings.read_only()
    }

    /// Read-only reactive view of the active [`ThemePreference`].
    #[must_use]
    pub fn theme_pref_signal(&self) -> ReadSignal<ThemePreference> {
        self.theme_pref.read_only()
    }

    /// Read-only reactive view of the active capture overlay session.
    #[must_use]
    pub fn overlay_session_signal(&self) -> ReadSignal<Option<CaptureSession>> {
        self.overlay_session.read_only()
    }

    /// Read-only reactive view of the locked display id across multi-display overlays.
    #[must_use]
    pub fn locked_display_signal(&self) -> ReadSignal<Option<u32>> {
        self.locked_display.read_only()
    }

    /// Read-only reactive view of the open Smart Pin entries.
    #[must_use]
    pub fn pins_signal(&self) -> ReadSignal<Vec<PinEntry>> {
        self.pins.read_only()
    }

    /// Read-only reactive view of the active scroll capture session.
    #[must_use]
    pub fn scroll_session_signal(&self) -> ReadSignal<Option<ScrollSession>> {
        self.scroll_session.read_only()
    }

    /// Read-only reactive view of the active recording or preview session.
    #[must_use]
    pub fn recording_session_signal(&self) -> ReadSignal<Option<RecordingSession>> {
        self.recording_session.read_only()
    }

    /// Read-only reactive view of whether Preferences is open.
    #[must_use]
    pub fn preferences_open_signal(&self) -> ReadSignal<bool> {
        self.preferences_open.read_only()
    }

    /// Read-only reactive view of whether Preferences should trigger an update check.
    #[must_use]
    pub fn preferences_check_updates_signal(&self) -> ReadSignal<bool> {
        self.preferences_check_updates.read_only()
    }

    /// Read-only reactive view of whether startup hotkey registration failed.
    #[must_use]
    pub fn startup_hotkey_failed_signal(&self) -> ReadSignal<bool> {
        self.startup_hotkey_failed.read_only()
    }

    /// Untracked snapshot of the current [`AppSettings`].
    #[must_use]
    pub fn settings_snapshot(&self) -> AppSettings {
        self.settings.get_untracked()
    }

    /// Untracked resolved UI language for imperative handlers and status messages.
    #[must_use]
    pub fn current_language(&self) -> ResolvedLanguage {
        resolve_language(self.settings.get_untracked().language)
    }

    /// Untracked display id that currently owns multi-display overlay interaction.
    #[must_use]
    pub fn locked_display(&self) -> Option<u32> {
        self.locked_display.get_untracked()
    }

    /// Locks or unlocks multi-display overlay interaction to `display_id`.
    pub fn set_locked_display(&self, display_id: Option<u32>) {
        self.locked_display.set(display_id);
    }

    /// Releases the display lock only when it is currently held by `display_id`.
    pub fn release_locked_display(&self, display_id: u32) {
        if self.locked_display.get_untracked() == Some(display_id) {
            self.locked_display.set(None);
        }
    }

    /// Updates whether global hotkey registration failed.
    pub fn set_startup_hotkey_failed(&self, failed: bool) {
        self.startup_hotkey_failed.set(failed);
    }

    /// Clears the one-shot "Check for Updates" trigger once Preferences handles it.
    pub fn clear_preferences_check_updates(&self) {
        self.preferences_check_updates.set(false);
    }

    /// Replaces the active overlay session directly in headless tests.
    #[cfg(test)]
    pub(crate) fn set_overlay_session_for_test(&self, session: Option<CaptureSession>) {
        self.overlay_session.set(session);
    }

    /// Replaces open Smart Pin entries directly in headless tests.
    #[cfg(test)]
    pub(crate) fn set_pins_for_test(&self, pins: Vec<PinEntry>) {
        self.pins.set(pins);
    }

    fn with_parts(
        services: Option<Arc<PlatformServices>>,
        shared_settings: SharedSettings,
    ) -> Self {
        let initial = shared_settings.get();
        let theme_pref = initial.theme;
        Self {
            services,
            shared_settings,
            settings: signal(initial),
            theme_pref: signal(theme_pref),
            overlay_session: signal(None),
            locked_display: signal(None),
            overlay_escape_seq: signal(0),
            pins: signal(Vec::new()),
            scroll_session: signal(None),
            recording_session: signal(None),
            recent_captures_list: Arc::new(Mutex::new(RecentCaptureList::new())),
            recent_captures: signal(Vec::new()),
            last_selection: signal(None),
            preferences_open: signal(false),
            preferences_check_updates: signal(false),
            startup_hotkey_failed: signal(false),
            next_id: Arc::new(AtomicU64::new(1)),
            capture_in_flight: Arc::new(AtomicBool::new(false)),
            capture_delay_generation: Arc::new(AtomicU64::new(0)),
            watchdog_started: Arc::new(AtomicBool::new(false)),
            shortcut_suspensions: Arc::new(AtomicUsize::new(0)),
            shortcut_generation: Arc::new(AtomicU64::new(0)),
            preferences_window: signal(None),
            pin_windows: signal_with(Vec::new(), SignalEquals::Never),
            owner: Owner::current(),
        }
    }

    /// Returns a fresh monotonic id for windows or sessions.
    #[must_use]
    pub fn alloc_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Resolves the current [`SurfaceTheme`] reactively from `theme_pref`.
    #[must_use]
    pub fn surface_theme(&self) -> SurfaceTheme {
        SurfaceTheme::resolve(self.theme_pref.get())
    }

    /// Mutates persistent settings, notifies reactive subscribers, and re-syncs
    /// NSH theme, diagnostics, global shortcuts, and tray menu labels.
    pub fn update_settings(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        self.update_settings_inner(f, true)
    }

    /// Mutates persistent settings without re-registering global shortcuts
    /// (used after `register_shortcuts_for` has already applied and verified
    /// the new keystrokes).
    pub fn update_settings_without_shortcut_resync(
        &self,
        f: impl FnOnce(&mut AppSettings),
    ) -> AppSettings {
        self.update_settings_inner(f, false)
    }

    fn update_settings_inner(
        &self,
        f: impl FnOnce(&mut AppSettings),
        resync_shortcuts: bool,
    ) -> AppSettings {
        let (updated, persist_rx) = self.shared_settings.update_with_persist_result(f);
        let prev = self.settings.get_untracked();
        self.settings.set(updated.clone());
        if prev.theme != updated.theme {
            self.theme_pref.set(updated.theme);
            apply_theme_preference(updated.theme);
        }
        if prev.diagnostics_enabled != updated.diagnostics_enabled {
            diagnostics::set_diagnostics_enabled(updated.diagnostics_enabled);
        }
        if prev.color_profile != updated.color_profile
            && let Some(services) = &self.services
        {
            services.capturer.set_color_profile(updated.color_profile);
        }
        if resync_shortcuts
            && (prev.capture_hotkey != updated.capture_hotkey
                || prev.record_hotkey != updated.record_hotkey)
        {
            self.sync_global_shortcuts();
        }
        if prev.language != updated.language
            || prev.capture_hotkey != updated.capture_hotkey
            || prev.record_hotkey != updated.record_hotkey
            || prev.capture_delay_secs != updated.capture_delay_secs
        {
            self.sync_tray();
        }
        if let Some(rx) = persist_rx {
            let bridge = self.clone();
            self.spawn_detached(async move {
                if let Ok(Ok(Err(err))) = nsh_core::prelude::blocking(move || rx.recv()).await {
                    tracing::debug!(error = %err, "notifying settings persist failure");
                    if !bridge.owner.is_live() {
                        return;
                    }
                    let lang = bridge.current_language();
                    bridge.notify(
                        "apus.settings.persist",
                        crate::i18n::strings(lang).notify_title,
                        crate::i18n::strings(lang).notify_settings_persist_failed,
                    );
                }
            });
        }
        updated
    }

    /// Returns `true` while the root [`AppBridge`] reactive [`Owner`] is still live.
    #[must_use]
    pub(crate) fn is_owner_live(&self) -> bool {
        self.owner.is_live()
    }

    /// Spawns an async task under the root [`AppBridge`] [`Owner`] so closing a
    /// transient window (such as the capture overlay) never cancels post-close
    /// work like clipboard writes, save dialogs, or OS permission prompts, while
    /// tearing down the root app cleanly cancels in-flight bridge tasks.
    pub fn spawn_detached(&self, future: impl std::future::Future<Output = ()> + 'static) {
        if !self.owner.is_live() {
            return;
        }
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    /// Initializes NSH theme, prewarms `ScreenCaptureKit` (when permitted),
    /// registers NSH global hotkeys, and configures the NSH menu-bar tray.
    ///
    /// Escape handling is intentionally kept window-scoped inside the overlay
    /// (`OverlayController::handle_escape`) rather than registered as a global
    /// Carbon hotkey so pressing Escape peels back layers cleanly (text edit →
    /// OCR → active annotation tool → close overlay).
    pub fn bootstrap_shell(&self) {
        apply_theme_preference(self.theme_pref.get_untracked());
        self.sync_global_shortcuts();
        self.bootstrap_tray();
        self.start_pin_watchdog();
        self.listen_for_url_schemes();

        // Prewarm ScreenCaptureKit display metadata (when permitted) and Apple
        // Vision OCR off the main thread so the first capture and first OCR
        // request avoid cold-start latency.
        if let Some(services) = self.services.clone() {
            services
                .capturer
                .set_color_profile(self.settings.get_untracked().color_profile);
            if services.permissions.screen_recording_status() == PermissionStatus::Granted {
                let capturer = Arc::clone(&services.capturer);
                std::thread::spawn(move || {
                    capturer.prewarm();
                });
            }
            let ocr = Arc::clone(&services.ocr);
            std::thread::spawn(move || {
                // Delay background Vision prewarm slightly so launch CPU stays
                // snappy; in subprocess mode the worker exits after 25s idle
                // while leaving compiled CoreML/Vision caches warm on disk.
                std::thread::sleep(Duration::from_secs(3));
                ocr.prewarm();
            });
        }
    }

    /// Routes an `apus://` URL command (`capture`, `record`, `pin-clipboard`,
    /// or `preferences`).
    ///
    /// Returns `true` when the URL matched a supported command and was
    /// dispatched, or `false` if rejected or inactive.
    pub fn handle_url_command(&self, url: &str) -> bool {
        if !self.owner.is_live() {
            return false;
        }
        let Some(cmd) = parse_url_command(url) else {
            tracing::debug!(url = %url, "ignoring unrecognized or invalid apus:// command");
            return false;
        };
        match cmd {
            UrlCommand::Capture => {
                self.start_capture(OverlayMode::Screenshot);
                true
            }
            UrlCommand::Record => {
                self.trigger_record_shortcut();
                true
            }
            UrlCommand::PinClipboard => {
                self.pin_from_clipboard();
                true
            }
            UrlCommand::Preferences => {
                self.open_preferences();
                true
            }
        }
    }

    /// Listens for `apus://` links and routes them through [`Self::handle_url_command`].
    fn listen_for_url_schemes(&self) {
        if nsh_core::prelude::try_os().is_none() || !self.owner.is_live() {
            return;
        }
        let bridge = self.clone();
        self.spawn_detached(async move {
            loop {
                let url = nsh_core::prelude::next_url_scheme_open().await;
                if !bridge.owner.is_live() {
                    break;
                }
                let _ = bridge.handle_url_command(&url);
            }
        });
    }

    /// Registers or clears the active Preferences [`WindowRef`] so re-opening
    /// Preferences while it is already open brings it to the front.
    pub fn set_preferences_window(&self, window: Option<WindowRef>) {
        self.preferences_window.set(window);
    }

    fn focus_preferences_if_open(&self) {
        if let Some(win) = self.preferences_window.get_untracked() {
            win.focus();
        }
    }

    /// Opens or focuses the Preferences window.
    pub fn open_preferences(&self) {
        if !self.owner.is_live() {
            return;
        }
        self.preferences_check_updates.set(false);
        let already_open = self.preferences_open.get_untracked();
        self.preferences_open.set(true);
        if already_open {
            self.focus_preferences_if_open();
        }
    }

    /// Opens the Preferences window and triggers an immediate update check.
    pub fn open_preferences_check_updates(&self) {
        if !self.owner.is_live() {
            return;
        }
        self.preferences_check_updates.set(true);
        let already_open = self.preferences_open.get_untracked();
        self.preferences_open.set(true);
        if already_open {
            self.focus_preferences_if_open();
        }
    }

    /// Closes the Preferences window.
    pub fn close_preferences(&self) {
        self.preferences_open.set(false);
        self.preferences_check_updates.set(false);
        apus_platform::schedule_memory_relief();
    }
}

impl Default for AppBridge {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
