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
        let shared_settings = SharedSettings::load_default();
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
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use apus_core::capture::{CaptureDelay, MAX_RECENT_CAPTURES, RecentCapture, RecentCaptureKind};
    use apus_core::coords::{DisplayInfo, PhysicalSize};
    use apus_core::image::RgbaImageData;
    use apus_core::settings::{Hotkey, HotkeyKey, HotkeyModifiers, ImageExportFormat};

    use super::shortcuts::tray_labels;
    use super::*;

    #[test]
    fn hotkey_conversion_matches_nsh_shortcut_syntax() {
        let hk = Hotkey {
            modifiers: HotkeyModifiers::CMD_SHIFT,
            key: HotkeyKey::A,
        };
        assert_eq!(hotkey_to_nsh_keystroke(hk), "mod+shift+a");

        let f4 = Hotkey {
            modifiers: HotkeyModifiers::NONE,
            key: HotkeyKey::F4,
        };
        assert_eq!(hotkey_to_nsh_keystroke(f4), "f4");
    }

    #[test]
    fn tray_labels_localize_en_and_zh_cn() {
        let cap = Hotkey {
            modifiers: HotkeyModifiers::CMD_SHIFT,
            key: HotkeyKey::A,
        };
        let rec = Hotkey {
            modifiers: HotkeyModifiers::CMD_SHIFT,
            key: HotkeyKey::R,
        };

        let (en_cap, en_rec, en_prefs, en_upd, en_quit) =
            tray_labels(ResolvedLanguage::En, cap, rec);
        assert!(en_cap.starts_with("Capture Area"));
        assert!(en_rec.starts_with("Record Screen"));
        assert_eq!(en_prefs, "Preferences…");
        assert_eq!(en_upd, "Check for Updates…");
        assert_eq!(en_quit, "Quit Apus");

        let (zh_cap, zh_rec, zh_prefs, zh_upd, zh_quit) =
            tray_labels(ResolvedLanguage::ZhCn, cap, rec);
        assert!(zh_cap.starts_with("截取区域"));
        assert!(zh_rec.starts_with("录制屏幕"));
        assert_eq!(zh_prefs, "偏好设置…");
        assert_eq!(zh_upd, "检查更新…");
        assert_eq!(zh_quit, "退出 Apus");
    }

    #[test]
    fn parse_url_command_validates_scheme_and_host_strictly() {
        assert_eq!(
            parse_url_command("apus://capture"),
            Some(UrlCommand::Capture)
        );
        assert_eq!(
            parse_url_command("APUS://record/"),
            Some(UrlCommand::Record)
        );
        assert_eq!(
            parse_url_command("  apus://pin-clipboard  "),
            Some(UrlCommand::PinClipboard)
        );
        assert_eq!(
            parse_url_command("apus://preferences?tab=general"),
            Some(UrlCommand::Preferences)
        );

        assert_eq!(parse_url_command("http://capture"), None);
        assert_eq!(parse_url_command("myapus://capture"), None);
        assert_eq!(parse_url_command("apus:capture"), None);
        assert_eq!(parse_url_command("apus://"), None);
        assert_eq!(parse_url_command("apus://unknown"), None);
        assert_eq!(parse_url_command("apus://capture/extra"), None);
        assert_eq!(parse_url_command("apus://capture@evil.com"), None);
        assert_eq!(parse_url_command("apus://capture:8080"), None);
        assert_eq!(parse_url_command("apus://capture\\evil"), None);
        assert_eq!(parse_url_command("apus://capture evil"), None);
        assert_eq!(parse_url_command("apus://CAPTURE"), None);
    }

    #[test]
    fn start_recording_with_options_preserves_recording_options()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        struct RecordingOptionsFixture;
        impl Component for RecordingOptionsFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let display = DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                    scale_factor: 2.0,
                    is_primary: true,
                };
                let region = LogicalRect::new(100.0, 100.0, 640.0, 480.0);
                let mut custom = RecordingOptions {
                    format: RecordingFormat::Gif,
                    codec: VideoCodec::Hevc,
                    fps: 60,
                    shows_cursor: false,
                    show_click_highlight: false,
                    show_keystrokes: true,
                    ..RecordingOptions::default()
                };
                custom.audio.capture_system_audio = true;
                custom.audio.capture_microphone = true;

                let id = bridge.start_recording_with_options(display, region, custom);
                let session = bridge
                    .recording_session
                    .get_untracked()
                    .expect("recording session should be active");
                assert_eq!(session.id, id);
                assert_eq!(session.options, custom);
                assert!(session.is_recording);
                assert!(!bridge.startup_hotkey_failed.get_untracked());
                view().size_full().test_id("recording-options-verified")
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                RecordingOptionsFixture,
            >()))?;
        app.wait_for("id:recording-options-verified")?;
        Ok(())
    }

    #[test]
    fn timestamp_filename_and_auto_save_write_png_to_save_dir() {
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, ParentElement, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        let name = timestamp_filename("Apus-Pin", "png");
        assert!(name.starts_with("Apus-Pin-"));
        assert!(name.ends_with(".png"));
        // Readable YYYY-MM-DD-HH-MM-SS stem segment after prefix.
        let date_time = name
            .strip_prefix("Apus-Pin-")
            .and_then(|s| s.strip_suffix(".png"))
            .expect("expected prefix and suffix");
        let parts: Vec<&str> = date_time.split('-').collect();
        assert_eq!(parts.len(), 6, "expected YYYY-MM-DD-HH-MM-SS, got {name}");
        assert_eq!(parts[0].len(), 4);
        assert!(parts[1..].iter().all(|p| p.len() == 2));

        struct AutoSaveFixture;
        impl Component for AutoSaveFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let tmp = std::env::temp_dir().join(format!(
                    "apus-bridge-autosave-{}",
                    SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_nanos())
                ));
                std::fs::create_dir_all(&tmp).expect("create temp dir");
                let settings = AppSettings {
                    custom_save_dir: Some(tmp.to_string_lossy().into_owned()),
                    filename_template: "Shot-{date}".to_string(),
                    ..AppSettings::default()
                };
                let bridge = AppBridge::headless(settings);
                let custom_name = bridge.format_capture_filename("Apus", "png");
                assert!(custom_name.starts_with("Shot-"));
                assert!(custom_name.ends_with(".png"));

                let rgba: Arc<[u8]> = vec![255_u8; 2 * 2 * 4].into();
                let path = bridge.save_rgba_auto_png("Apus-Pin", PhysicalSize::new(2, 2), rgba);
                assert!(path.starts_with(&tmp));
                // RecentCaptureList must NOT contain the path before background write completes.
                assert!(
                    bridge.recent_captures_signal().get_untracked().is_empty(),
                    "recent captures must not update before background file write finishes"
                );

                // Wait briefly for the background writer thread to flush the PNG.
                for _ in 0..80 {
                    if path.exists() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert!(
                    path.exists() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0),
                    "expected non-empty auto-saved PNG at {}",
                    path.display()
                );

                // Rapid second save of the same prefix in the same second must not collide.
                let rgba_dup: Arc<[u8]> = vec![200_u8; 2 * 2 * 4].into();
                let path_dup =
                    bridge.save_rgba_auto_png("Apus-Pin", PhysicalSize::new(2, 2), rgba_dup);
                assert_ne!(path, path_dup, "rapid auto-saves must reserve unique paths");
                for _ in 0..80 {
                    if path_dup.exists() && std::fs::metadata(&path_dup).is_ok_and(|m| m.len() > 0)
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert!(
                    path_dup.exists() && std::fs::metadata(&path_dup).is_ok_and(|m| m.len() > 0),
                    "expected non-empty duplicate-safe PNG at {}",
                    path_dup.display()
                );

                // Multi-format auto-save (WebP works cross-platform in pure Rust).
                bridge.update_settings(|s| {
                    s.save_format = ImageExportFormat::Webp;
                    s.jpeg_quality = 90;
                });
                let webp_rgba: Arc<[u8]> = vec![180_u8; 4 * 4 * 4].into();
                let webp_path = bridge.save_rgba_auto_image(
                    "Apus-Shot",
                    PhysicalSize::new(4, 4),
                    2.0,
                    webp_rgba,
                );
                assert_eq!(webp_path.extension().and_then(|e| e.to_str()), Some("webp"));
                for _ in 0..80 {
                    if webp_path.exists()
                        && std::fs::metadata(&webp_path).is_ok_and(|m| m.len() > 0)
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert!(
                    webp_path.exists() && std::fs::metadata(&webp_path).is_ok_and(|m| m.len() > 0),
                    "expected non-empty auto-saved WebP at {}",
                    webp_path.display()
                );

                let tmp_for_cleanup = tmp;
                view()
                    .size_full()
                    .test_id("autosave-verified")
                    .child(nsh_core::prelude::dynamic(move || {
                        let count = bridge.recent_captures_signal().get().len();
                        if count == 3 {
                            let _ = std::fs::remove_dir_all(&tmp_for_cleanup);
                            view()
                                .size_full()
                                .test_id("autosave-recent-ready")
                                .child(nsh_core::prelude::text("recent:3"))
                                .into_element()
                        } else {
                            view()
                                .size_full()
                                .child(nsh_core::prelude::text(format!("recent:{count}")))
                                .into_element()
                        }
                    }))
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                AutoSaveFixture,
            >()))
            .expect("headless start");
        app.wait_for("id:autosave-verified").expect("verified");
        app.wait_for("id:autosave-recent-ready")
            .expect("recent captures should populate after background writes succeed");
    }

    #[test]
    fn unique_save_path_reservation_handles_in_flight_and_overflow_fallback() {
        let tmp = std::env::temp_dir().join(format!(
            "apus-save-reserve-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&tmp).expect("create temp dir");

        let r1 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
        let r2 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
        let r3 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
        let r4 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);

        assert_eq!(
            r1.path().file_name().and_then(|s| s.to_str()),
            Some("Shot.png")
        );
        assert_eq!(
            r2.path().file_name().and_then(|s| s.to_str()),
            Some("Shot-2.png")
        );
        assert_eq!(
            r3.path().file_name().and_then(|s| s.to_str()),
            Some("Shot-3.png")
        );
        // After max_suffix collisions, must NEVER fall back to Shot.png.
        assert_ne!(r4.path(), r1.path());
        assert_ne!(r4.path(), r2.path());
        assert_ne!(r4.path(), r3.path());
        let r4_name = r4
            .path()
            .file_name()
            .and_then(|s| s.to_str())
            .expect("utf8 filename");
        assert!(r4_name.starts_with("Shot-") && r4_name.ends_with(".png"));

        // Dropping r1 releases its reservation so it can be acquired again if absent on disk.
        drop(r1);
        let r_reused = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
        assert_eq!(
            r_reused.path().file_name().and_then(|s| s.to_str()),
            Some("Shot.png")
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tray_filename_truncation_respects_utf8_boundaries() {
        assert_eq!(
            tray::truncate_tray_filename("short.png", tray::MAX_RECENT_LABEL_CHARS),
            "short.png"
        );
        let long_cjk =
            "截图测试文件名称非常非常长超过四十个字符的边界检查场景演示测试额外补充截图文件.png";
        assert!(long_cjk.chars().count() > tray::MAX_RECENT_LABEL_CHARS);
        let truncated = tray::truncate_tray_filename(long_cjk, tray::MAX_RECENT_LABEL_CHARS);
        assert_eq!(truncated.chars().count(), tray::MAX_RECENT_LABEL_CHARS);
        assert!(truncated.ends_with('…'));
        assert!(!truncated.contains("..."));
    }

    #[test]
    fn direct_capture_scroll_and_recording_cancel_pending_delayed_capture() {
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        struct DelayCancelFixture;
        impl Component for DelayCancelFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let display = DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                    scale_factor: 2.0,
                    is_primary: true,
                };
                let region = LogicalRect::new(0.0, 0.0, 200.0, 150.0);

                bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
                let g1 = bridge.capture_delay_generation.load(Ordering::Acquire);
                bridge.start_capture(OverlayMode::Screenshot);
                let g2 = bridge.capture_delay_generation.load(Ordering::Acquire);
                assert!(
                    g2 > g1,
                    "start_capture must invalidate pending delayed capture"
                );

                bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
                let g3 = bridge.capture_delay_generation.load(Ordering::Acquire);
                let _ = bridge.start_scroll_with_seed(display, region, None);
                let g4 = bridge.capture_delay_generation.load(Ordering::Acquire);
                assert!(
                    g4 > g3,
                    "start_scroll_with_seed must invalidate pending delayed capture"
                );

                bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
                let g5 = bridge.capture_delay_generation.load(Ordering::Acquire);
                let _ = bridge.start_recording_with_options(
                    display,
                    region,
                    apus_core::recording::RecordingOptions::default(),
                );
                let g6 = bridge.capture_delay_generation.load(Ordering::Acquire);
                assert!(
                    g6 > g5,
                    "start_recording_with_options must invalidate pending delayed capture"
                );

                view().size_full().test_id("delay-cancel-verified")
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                DelayCancelFixture,
            >()))
            .expect("headless start");
        app.wait_for("id:delay-cancel-verified").expect("verified");
    }

    #[test]
    fn start_scroll_with_seed_and_locked_display_roundtrip() {
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        struct BridgeParityFixture;
        impl Component for BridgeParityFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                bridge.locked_display.set(Some(7));
                assert_eq!(bridge.locked_display.get_untracked(), Some(7));
                bridge.close_overlay();
                assert_eq!(bridge.locked_display.get_untracked(), None);

                let display = DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                    scale_factor: 2.0,
                    is_primary: true,
                };
                let region = LogicalRect::new(10.0, 20.0, 200.0, 300.0);
                let seed = RgbaImageData {
                    size: PhysicalSize::new(2, 2),
                    rgba: vec![128_u8; 16],
                };
                let id = bridge.start_scroll_with_seed(display, region, Some(seed.clone()));
                let sess = bridge
                    .scroll_session
                    .get_untracked()
                    .expect("scroll session active");
                assert_eq!(sess.id, id);
                assert_eq!(sess.seed_frame, Some(seed));

                view().size_full().test_id("bridge-parity-verified")
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                BridgeParityFixture,
            >()))
            .expect("headless start");
        app.wait_for("id:bridge-parity-verified").expect("verified");
    }

    #[test]
    fn recent_captures_last_selection_delay_and_url_dispatch() {
        use nsh_core::prelude::{
            Component, Interactive, IntoElement, NoEvent, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        struct BridgeFeaturesFixture;
        impl Component for BridgeFeaturesFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());

                // Recent captures are capped at MAX_RECENT_CAPTURES (10).
                for i in 0..12_u64 {
                    bridge.record_recent_capture(RecentCapture {
                        path: format!("/tmp/shot-{i}.png"),
                        kind: RecentCaptureKind::Screenshot,
                        timestamp_unix_secs: 1_700_000_000 + i,
                        width: 100,
                        height: 100,
                    });
                }
                let recent = bridge.recent_captures_signal().get_untracked();
                assert_eq!(recent.len(), MAX_RECENT_CAPTURES);
                assert_eq!(recent[0].path, "/tmp/shot-11.png");

                // Repeat last region clamps to display bounds and isolates display id.
                let bounds = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
                bridge.set_last_selection(3, LogicalRect::new(1300.0, -10.0, 300.0, 200.0));
                assert_eq!(bridge.last_selection_for_display(1, bounds), None);
                assert_eq!(
                    bridge.last_selection_for_display(3, bounds),
                    Some(LogicalRect::new(1300.0, 0.0, 140.0, 190.0))
                );

                // Delayed capture & pin-from-clipboard run safely in headless mode.
                bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::None);
                bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs3);
                bridge.pin_from_clipboard();
                bridge.notify("apus.test", "Apus", "No-op in headless");

                // URL command routing.
                assert!(bridge.handle_url_command("apus://preferences"));
                assert!(bridge.preferences_open_signal().get_untracked());
                bridge.close_preferences();
                assert!(bridge.handle_url_command("apus://capture"));
                assert!(bridge.handle_url_command("apus://record"));
                assert!(bridge.handle_url_command("apus://pin-clipboard"));
                assert!(!bridge.handle_url_command("apus://capture/bad"));
                assert!(!bridge.handle_url_command("https://example.com"));

                view().size_full().test_id("bridge-features-verified")
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                BridgeFeaturesFixture,
            >()))
            .expect("headless start");
        app.wait_for("id:bridge-features-verified")
            .expect("verified");
    }

    #[test]
    fn tray_apus_svg_is_valid_vector_and_rasterizes_cleanly() {
        let raster_1x = nsh_core::svg::rasterize(crate::icons::TRAY_APUS_SVG.as_bytes(), 18)
            .expect("tray SVG should rasterize at 1x");
        assert_eq!(raster_1x.width, 18);
        assert_eq!(raster_1x.height, 18);
        assert!(
            raster_1x
                .pixels
                .as_chunks::<4>()
                .0
                .iter()
                .any(|px| px[3] > 0),
            "1x vector tray icon should have visible alpha pixels"
        );

        let raster_2x = nsh_core::svg::rasterize(crate::icons::TRAY_APUS_SVG.as_bytes(), 36)
            .expect("tray SVG should rasterize at 2x Retina");
        assert_eq!(raster_2x.width, 36);
        assert_eq!(raster_2x.height, 36);
        assert!(
            !nsh_core::element::ImageSrc::svg_markup(crate::icons::TRAY_APUS_SVG).is_empty(),
            "svg_markup ImageSrc must be non-empty"
        );
    }
}
