//! Reactive application controller & native bridge facade (`AppBridge`).
//!
//! Centralizes all command dispatch, reactive state (`Signal`), settings
//! persistence (`SharedSettings`), NSH desktop integrations (Tray, Global
//! Shortcuts, Clipboard, Save/Open Dialogs, Launch-at-Login), and
//! `apus-platform` background orchestration.
//!
//! ## Future TSX Extension Point
//!
//! All domain commands and reactive accessors live on [`AppBridge`] rather
//! than inside individual views. When TSX views or community plugins are added
//! in the future, a thin `#[native_module("apus/native")]` wrapper can bind
//! directly to [`AppBridge`]'s methods and signals without rewriting any
//! capture, annotation, OCR, pin, scroll, recording, or settings logic.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
use apus_core::image::RgbaImageData;
use apus_core::pin::{
    PinState, StuckOverlayTracker, clamp_pin_origin_to_displays, classify_pin_display_placement,
};
use apus_core::recording::RecordingOptions;
use apus_core::settings::{AppSettings, Hotkey, HotkeyKey, ResolvedLanguage, ThemePreference};
use apus_core::window::WindowSnapshot;
use apus_platform::{
    CapturedFrame, PermissionStatus, PlatformError, PlatformServices, default_services,
};
use nsh_core::element::Answer;
use nsh_core::element::desktop::{
    MenuItem, WindowRef, displays as desktop_displays, quit, register_global_shortcut, set_tray,
    tray, unregister_all_global_shortcuts,
};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::{
    Owner, Signal, SignalEquals, blocking, pick_paths, pick_save_path, set_clipboard_text,
    set_interval, signal, signal_with, spawn, try_os, untracked,
};

use crate::diagnostics::{self, PinStuckOverlayReport};
use crate::i18n::{resolve_language, strings};
use crate::theme::{SurfaceTheme, apply_theme_preference};

/// Localized menu bar tray item labels matching the active UI language.
#[must_use]
fn tray_labels(
    lang: ResolvedLanguage,
    capture_hotkey: Hotkey,
    record_hotkey: Hotkey,
) -> (String, String, &'static str, &'static str, &'static str) {
    match lang {
        ResolvedLanguage::En => (
            format!("Capture Area ({})", capture_hotkey.display_label()),
            format!("Record Screen ({})", record_hotkey.display_label()),
            "Preferences…",
            "Check for Updates…",
            "Quit Apus",
        ),
        ResolvedLanguage::ZhCn => (
            format!("截取区域 ({})", capture_hotkey.display_label()),
            format!("录制屏幕 ({})", record_hotkey.display_label()),
            "偏好设置…",
            "检查更新…",
            "退出 Apus",
        ),
    }
}

/// Writes `contents` to `path` atomically (temp file in the same directory + rename).
fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

/// Thread-safe, disk-backed settings container shared across overlay, Smart Pin,
/// scroll, recording, and Preferences views.
#[derive(Clone)]
pub struct SharedSettings {
    inner: Arc<RwLock<AppSettings>>,
    path: Option<PathBuf>,
    /// Monotonic revision of the latest requested write (latest-wins).
    revision: Arc<AtomicU64>,
    /// Coalesces rapid bursts of setting mutations onto a single background writer.
    writer_active: Arc<AtomicBool>,
    /// Serializes background writers so the file is never written concurrently.
    write_lock: Arc<Mutex<()>>,
}

impl Default for SharedSettings {
    fn default() -> Self {
        Self::in_memory(AppSettings::default())
    }
}

impl SharedSettings {
    /// Creates an in-memory settings store (ideal for headless tests).
    #[must_use]
    pub fn in_memory(settings: AppSettings) -> Self {
        Self {
            inner: Arc::new(RwLock::new(settings)),
            path: None,
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
        }
    }

    /// Returns a cloned snapshot of the current settings from any thread.
    #[must_use]
    pub fn snapshot(&self) -> AppSettings {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Loads persisted settings from the default user config path, falling back
    /// cleanly to [`AppSettings::default`] if the file does not exist yet.
    #[must_use]
    pub fn load_default() -> Self {
        let path = default_config_path();
        let loaded = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|raw| AppSettings::from_config_string(&raw))
            .unwrap_or_default();
        Self {
            inner: Arc::new(RwLock::new(loaded)),
            path,
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
        }
    }

    /// Returns a cloned snapshot of the current [`AppSettings`].
    #[must_use]
    pub fn get(&self) -> AppSettings {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Returns the monotonic revision incremented on every [`Self::update`].
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Mutates settings and persists them to disk if backed by a file path.
    pub fn update(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let updated = match self.inner.write() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => return self.get(),
        };
        self.revision.fetch_add(1, Ordering::SeqCst);
        if let Some(path) = &self.path
            && self
                .writer_active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let inner = Arc::clone(&self.inner);
            let latest = Arc::clone(&self.revision);
            let active = Arc::clone(&self.writer_active);
            let lock = Arc::clone(&self.write_lock);
            let path = path.clone();
            std::thread::spawn(move || {
                let _guard = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                loop {
                    let target_rev = latest.load(Ordering::SeqCst);
                    let contents = inner
                        .read()
                        .map(|g| g.to_config_string())
                        .unwrap_or_default();
                    if !contents.is_empty()
                        && let Err(err) = write_atomic(&path, &contents)
                    {
                        tracing::warn!(
                            error = %err,
                            path = %path.display(),
                            "failed to persist Apus settings"
                        );
                    }
                    if latest.load(Ordering::SeqCst) == target_rev {
                        active.store(false, Ordering::Release);
                        if latest.load(Ordering::SeqCst) == target_rev
                            || active
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
        updated
    }

    /// Resolves the active destination directory for saved screenshots and recordings.
    #[must_use]
    pub fn save_directory(&self) -> PathBuf {
        let current = self.get();
        if let Some(custom) = current.custom_save_dir {
            let candidate = PathBuf::from(custom);
            if candidate.is_dir() {
                return candidate;
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let dir = PathBuf::from(home).join(current.save_location.home_subdir());
            if dir.is_dir() {
                return dir;
            }
        }
        PathBuf::from(".")
    }
}

fn default_config_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    #[cfg(target_os = "macos")]
    {
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Apus")
                .join("settings.conf"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("apus")
                .join("settings.conf"),
        )
    }
}

/// Active mode for a capture overlay session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayMode {
    /// Interactive screenshot capture, Smart Snap, annotations, OCR, scroll, and pin.
    #[default]
    Screenshot,
    /// Interactive screen recording region selection and setup.
    Record,
}

/// Frozen per-display snapshot passed into the NSH overlay host.
#[derive(Clone)]
pub struct CaptureSession {
    /// Monotonic session identifier (changes on every fresh capture).
    pub id: u64,
    /// Screenshot vs. Recording region selection mode.
    pub mode: OverlayMode,
    /// Captured native frames (one per active display).
    pub frames: Arc<Vec<CapturedFrame>>,
    /// Z-order window snapshot captured before showing any overlay window.
    pub windows: Arc<WindowSnapshot>,
}

impl PartialEq for CaptureSession {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.mode == other.mode
    }
}

/// State for a single floating Smart Pin window (`WindowKind::Panel`).
#[derive(Clone)]
pub struct PinEntry {
    /// Unique pin identifier used as the NSH window id (`pin-<id>`).
    pub id: u64,
    /// Raw straight RGBA8 image bytes for the pinned screenshot.
    pub rgba: Arc<[u8]>,
    /// Physical pixel dimensions of `rgba`.
    pub pixel_size: PhysicalSize,
    /// Initial logical origin in primary-top-left display coordinates.
    pub origin: LogicalPoint,
    /// Backing display scale factor (`2.0` on Retina, `1.0` on standard DPI).
    pub scale_factor: f64,
    /// Pure-Rust Smart Pin transform / opacity / OCR state.
    pub state: PinState,
}

impl PartialEq for PinEntry {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.pixel_size == other.pixel_size
    }
}

/// Active Scroll Capture session state.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollSession {
    /// Monotonic session identifier.
    pub id: u64,
    /// Originating display metadata.
    pub display: DisplayInfo,
    /// Selected capture region in display-local logical coordinates.
    pub region: LogicalRect,
    /// Optional frozen crop seeded immediately at t=0 from the overlay frame.
    pub seed_frame: Option<RgbaImageData>,
}

/// Active Screen Recording session state (live HUD or post-recording preview).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingSession {
    /// Monotonic session identifier.
    pub id: u64,
    /// Originating display metadata.
    pub display: DisplayInfo,
    /// Selected recording region in display-local logical coordinates.
    pub region: LogicalRect,
    /// User-selected recording options (format, codec, FPS, audio, visual effects).
    pub options: RecordingOptions,
    /// Whether the recording is currently active (`true`) or in preview (`false`).
    pub is_recording: bool,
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
    pub settings: Signal<AppSettings>,
    /// Reactive theme preference.
    pub theme_pref: Signal<ThemePreference>,
    /// Active per-display capture overlay session, if any.
    pub overlay_session: Signal<Option<CaptureSession>>,
    /// Display id that currently owns an active drag/selection across multi-display overlays.
    pub locked_display: Signal<Option<u32>>,
    /// Active floating Smart Pin windows.
    pub pins: Signal<Vec<PinEntry>>,
    /// Active Scroll Capture session, if any.
    pub scroll_session: Signal<Option<ScrollSession>>,
    /// Active Screen Recording or Preview session, if any.
    pub recording_session: Signal<Option<RecordingSession>>,
    /// Whether the Preferences window is open.
    pub preferences_open: Signal<bool>,
    /// Set to `true` when Preferences was opened via "Check for Updates".
    pub preferences_check_updates: Signal<bool>,
    /// `true` if registering the global capture or record shortcut failed.
    pub startup_hotkey_failed: Signal<bool>,
    /// Monotonic counter for session/window ids.
    next_id: Arc<AtomicU64>,
    /// Re-entrancy guard preventing overlapping `ScreenCaptureKit` snapshots.
    capture_in_flight: Arc<AtomicBool>,
    /// Ensures the 5s Smart Pin stuck-overlay watchdog timer is started once.
    watchdog_started: Arc<AtomicBool>,
    /// Active RAII global-shortcut suspension count (e.g. while recording a hotkey).
    shortcut_suspensions: Arc<AtomicUsize>,
    /// Monotonic generation counter invalidating superseded async shortcut registrations.
    shortcut_generation: Arc<AtomicU64>,
    /// Live handle to the Preferences window so re-opening focuses it when already open.
    preferences_window: Signal<Option<WindowRef>>,
    /// Live [`WindowRef`]s for open Smart Pin panels, used by the stuck-overlay watchdog.
    pin_windows: Signal<Vec<(u64, WindowRef)>>,
}

/// RAII guard releasing [`AppBridge::capture_in_flight`] even if the capture task is cancelled.
struct CaptureInFlightGuard(Arc<AtomicBool>);

impl Drop for CaptureInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// RAII guard that temporarily suspends global shortcuts while active (e.g.
/// during live hotkey recording in Preferences) and restores them on drop.
pub struct ShortcutSuspensionGuard {
    bridge: AppBridge,
    disarmed: bool,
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
            pins: signal(Vec::new()),
            scroll_session: signal(None),
            recording_session: signal(None),
            preferences_open: signal(false),
            preferences_check_updates: signal(false),
            startup_hotkey_failed: signal(false),
            next_id: Arc::new(AtomicU64::new(1)),
            capture_in_flight: Arc::new(AtomicBool::new(false)),
            watchdog_started: Arc::new(AtomicBool::new(false)),
            shortcut_suspensions: Arc::new(AtomicUsize::new(0)),
            shortcut_generation: Arc::new(AtomicU64::new(0)),
            preferences_window: signal(None),
            pin_windows: signal_with(Vec::new(), SignalEquals::Never),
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
        let updated = self.shared_settings.update(f);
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
        {
            self.sync_tray();
        }
        updated
    }

    /// Spawns an async task under a detached NSH [`Owner`] so closing a transient
    /// window (such as the capture overlay) never cancels post-close work like
    /// clipboard writes, save dialogs, or OS permission prompts.
    pub fn spawn_detached(&self, future: impl std::future::Future<Output = ()> + 'static) {
        Owner::detached().run(|| {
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
        self.sync_tray();
        self.start_pin_watchdog();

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

    /// Configures or refreshes the NSH system tray / macOS menu-bar icon and menu.
    pub fn sync_tray(&self) {
        let current = self.settings.get_untracked();
        let lang = resolve_language(current.language);
        let t = strings(lang);
        let has_pins = !self.pins.get_untracked().is_empty();
        let (capture_text, record_text, prefs_text, updates_text, quit_text) =
            tray_labels(lang, current.capture_hotkey, current.record_hotkey);

        let b_capture = self.clone();
        let b_record = self.clone();
        let b_recover = self.clone();
        let b_prefs = self.clone();
        let b_updates = self.clone();

        let mut menu = vec![
            MenuItem::new(capture_text)
                .on_select(move || b_capture.start_capture(OverlayMode::Screenshot)),
            MenuItem::new(record_text).on_select(move || b_record.trigger_record_shortcut()),
            MenuItem::separator(),
        ];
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

    /// Triggers a fresh per-display capture session:
    /// 1. Acquires the re-entrancy guard and closes any open overlay.
    /// 2. Verifies Screen Recording permission (opens Preferences if denied).
    /// 3. Captures all display frames + window snapshot in parallel off-thread
    ///    BEFORE showing any overlay window (`AGENTS.md` section 4.2).
    /// 4. Publishes the [`CaptureSession`] to `self.overlay_session`.
    pub fn start_capture(&self, mode: OverlayMode) {
        if self
            .capture_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("capture snapshot already in flight; ignoring duplicate trigger");
            return;
        }

        let _in_flight_guard = CaptureInFlightGuard(Arc::clone(&self.capture_in_flight));

        // Hide any existing overlay BEFORE taking a fresh snapshot.
        self.locked_display.set(None);
        self.overlay_session.set(None);

        let Some(services) = self.services.clone() else {
            tracing::warn!("start_capture called without platform services");
            return;
        };

        if services.permissions.screen_recording_status() != PermissionStatus::Granted {
            tracing::warn!("Screen Recording permission not granted; requesting access");
            let _ = services.permissions.request_screen_recording();
            self.open_preferences();
            return;
        }

        let bridge = self.clone();
        self.spawn_detached(async move {
            let _guard = _in_flight_guard;
            let started = Instant::now();
            let result = blocking(move || {
                std::thread::scope(|scope| {
                    let win_handle = scope.spawn(|| services.windows.snapshot_windows());
                    let frames_res = services.capturer.capture_all_displays();
                    let win_res = win_handle.join().map_err(|_| {
                        PlatformError::Backend("window snapshot thread panicked".to_string())
                    })?;
                    Ok::<_, PlatformError>((frames_res?, win_res?))
                })
            })
            .await;

            drop(_guard);

            match result {
                Ok(Ok((frames, windows))) => {
                    let frame_bytes: usize = frames.iter().map(|f| f.pixels.len()).sum();
                    let session = CaptureSession {
                        id: bridge.alloc_id(),
                        mode,
                        frames: Arc::new(frames),
                        windows: Arc::new(windows),
                    };
                    let mem = apus_platform::process_memory_snapshot();
                    tracing::info!(
                        displays = session.frames.len(),
                        capture_ms = started.elapsed().as_millis(),
                        "capture snapshot ready for NSH overlay"
                    );
                    tracing::info!(
                        target: "apus::mem",
                        displays = session.frames.len(),
                        frame_buffers_mb = format_args!("{:.1}", frame_bytes as f64 / (1024.0 * 1024.0)),
                        phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                        resident_mb = format_args!("{:.1}", mem.resident_mb),
                        "capture_overlay_ready"
                    );
                    bridge.overlay_session.set(Some(session));
                }
                Ok(Err(PlatformError::PermissionDenied(_))) => {
                    tracing::warn!("ScreenCaptureKit permission denied; opening Preferences");
                    bridge.open_preferences();
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to snapshot displays before overlay");
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "capture background task failed");
                }
            }
        });
    }

    /// Dismisses all active capture overlay windows.
    pub fn close_overlay(&self) {
        self.locked_display.set(None);
        self.overlay_session.set(None);
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "overlay_closed"
        );
        apus_platform::schedule_memory_relief();
    }

    /// Registers a live Smart Pin [`WindowRef`] for watchdog bounds probing.
    pub fn register_pin_window(&self, pin_id: u64, window: WindowRef) {
        self.pin_windows.update(|list| {
            list.retain(|(id, _)| *id != pin_id);
            list.push((pin_id, window));
        });
    }

    /// Unregisters a Smart Pin [`WindowRef`] when its panel unmounts.
    pub fn unregister_pin_window(&self, pin_id: u64) {
        self.pin_windows.update(|list| {
            list.retain(|(id, _)| *id != pin_id);
        });
    }

    /// Returns a snapshot of live Smart Pin `(id, global_bounds)` pairs.
    #[must_use]
    pub fn pin_frames_snapshot(&self) -> Vec<(u64, LogicalRect)> {
        let windows = self.pin_windows.get_untracked();
        let mut frames = Vec::with_capacity(windows.len());
        for (id, win) in windows {
            if let Some(win_state) = win.state() {
                let b = win_state.bounds;
                frames.push((
                    id,
                    LogicalRect::new(
                        f64::from(b.origin.x.0),
                        f64::from(b.origin.y.0),
                        f64::from(b.size.width.0),
                        f64::from(b.size.height.0),
                    ),
                ));
            }
        }
        if frames.is_empty() {
            for pin in self.pins.get_untracked() {
                let sz = pin.state.current_size();
                frames.push((
                    pin.id,
                    LogicalRect::new(pin.origin.x, pin.origin.y, sz.width, sz.height),
                ));
            }
        }
        frames
    }

    fn active_display_bounds(&self) -> Vec<LogicalRect> {
        let mut rects: Vec<LogicalRect> = if try_os().is_some() {
            untracked(|| {
                desktop_displays()
                    .into_iter()
                    .map(|d| {
                        LogicalRect::new(
                            f64::from(d.bounds.origin.x.0),
                            f64::from(d.bounds.origin.y.0),
                            f64::from(d.bounds.size.width.0),
                            f64::from(d.bounds.size.height.0),
                        )
                    })
                    .collect()
            })
        } else {
            Vec::new()
        };
        if rects.is_empty()
            && let Some(services) = &self.services
            && let Ok(list) = services.capturer.list_displays()
        {
            rects = list.into_iter().map(|d| d.bounds).collect();
        }
        rects
    }

    /// Starts the periodic 5s watchdog detecting stuck macOS `WindowManager`
    /// `"Gesture Blocking Overlay"` windows covering active Smart Pins.
    ///
    /// Runs zero OS queries when no pins are open; never auto-kills processes —
    /// only logs + reports a single Sentry warning per episode while exposing
    /// the tray's manual `"Fix Unresponsive Pins"` action.
    fn start_pin_watchdog(&self) {
        if try_os().is_none()
            || self
                .watchdog_started
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        let bridge = self.clone();
        let tracker = Arc::new(Mutex::new(StuckOverlayTracker::default()));
        Owner::detached().run(|| {
            drop(set_interval(Duration::from_secs(5), move || {
                if bridge.pins.get_untracked().is_empty() {
                    if let Ok(mut t) = tracker.lock() {
                        t.reset();
                    }
                    return;
                }
                let pin_frames = bridge.pin_frames_snapshot();
                let probe = probe_stuck_pin_overlay_hook(&pin_frames);
                let is_blocking = probe
                    .as_ref()
                    .is_some_and(|p| !p.affected_pin_ids.is_empty());
                let transition = tracker
                    .lock()
                    .ok()
                    .map(|mut t| t.observe(is_blocking));
                if let (Some(probe), Some(transition)) = (probe, transition)
                    && transition.should_report
                {
                    tracing::warn!(
                        target: "apus::pin",
                        os_version = %probe.os_version,
                        window_manager_present = probe.window_manager_present,
                        consecutive_hits = transition.consecutive_hits,
                        display_count = probe.displays.len(),
                        affected_pin_ids = ?probe.affected_pin_ids,
                        blocking_overlays = ?probe.blocking_overlay_frames,
                        pin_frames = ?probe.pin_frames,
                        "pin_stuck_overlay detected; user can recover via tray 'Fix Unresponsive Pins'"
                    );
                    diagnostics::report_pin_stuck_overlay(&probe, transition.consecutive_hits);
                }
            }));
        });
    }

    /// Invokes user-triggered Smart Pin recovery (tray `"Fix Unresponsive Pins"`).
    pub fn recover_unresponsive_pins(&self) {
        tracing::info!(
            target: "apus::pin",
            "user triggered Fix Unresponsive Pins"
        );
        std::thread::spawn(move || {
            if let Err(err) = recover_unresponsive_pins_hook() {
                tracing::warn!(
                    target: "apus::pin",
                    error = %err,
                    "failed to recover unresponsive Smart Pins"
                );
            }
        });
        for (_, win) in self.pin_windows.get_untracked() {
            win.focus();
        }
    }

    /// Opens a new floating Smart Pin window (`WindowKind::Panel`), clamping its
    /// initial origin to active display bounds so it stays reachable.
    pub fn open_pin(
        &self,
        rgba: Arc<[u8]>,
        pixel_size: PhysicalSize,
        origin: LogicalPoint,
        state: PinState,
    ) -> u64 {
        let inferred_scale = {
            let base_w = state.base_size().width;
            if base_w > 0.0 && pixel_size.width > 0 {
                (f64::from(pixel_size.width) / base_w).max(1.0)
            } else {
                1.0
            }
        };
        self.open_pin_with_scale(rgba, pixel_size, origin, state, inferred_scale)
    }

    /// Creates a new floating Smart Pin window with an explicit backing display
    /// `scale_factor` (avoiding DPI distortion when `state.base_size()` is
    /// shrunk to fit tall scroll captures).
    pub fn open_pin_with_scale(
        &self,
        rgba: Arc<[u8]>,
        pixel_size: PhysicalSize,
        origin: LogicalPoint,
        state: PinState,
        scale_factor: f64,
    ) -> u64 {
        let id = self.alloc_id();
        let pin_size = state.current_size();
        let display_rects = self.active_display_bounds();
        let clamped_origin = clamp_pin_origin_to_displays(origin, pin_size, &display_rects, 48.0);
        let placement = classify_pin_display_placement(
            LogicalRect::new(
                clamped_origin.x,
                clamped_origin.y,
                pin_size.width,
                pin_size.height,
            ),
            &display_rects,
        );
        let was_empty = self.pins.get_untracked().is_empty();
        let entry = PinEntry {
            id,
            rgba,
            pixel_size,
            origin: clamped_origin,
            scale_factor: if scale_factor.is_finite() && scale_factor > 0.0 {
                scale_factor.max(1.0)
            } else {
                1.0
            },
            state,
        };
        let pin_rgba_mb = entry.rgba.len() as f64 / (1024.0 * 1024.0);
        self.pins.update(|list| list.push(entry));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::pin",
            pin_id = id,
            x = clamped_origin.x,
            y = clamped_origin.y,
            w = pin_size.width,
            h = pin_size.height,
            cross_display = placement.cross_display,
            edge_snapped = placement.edge_snapped,
            display_count = placement.display_count,
            "pin_created"
        );
        tracing::info!(
            target: "apus::mem",
            pin_id = id,
            pin_rgba_mb = format_args!("{pin_rgba_mb:.1}"),
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "pin_created"
        );
        if was_empty && try_os().is_some() {
            self.sync_tray();
        }
        id
    }

    /// Closes a floating Smart Pin window by id.
    pub fn close_pin(&self, pin_id: u64) {
        self.close_pin_with_reason(pin_id, "closed");
    }

    /// Closes a floating Smart Pin window by id and logs the lifecycle `reason`.
    pub fn close_pin_with_reason(&self, pin_id: u64, reason: &'static str) {
        let mut removed = false;
        let mut now_empty = false;
        self.pins.update(|list| {
            let before = list.len();
            list.retain(|p| p.id != pin_id);
            removed = list.len() != before;
            now_empty = list.is_empty();
        });
        self.unregister_pin_window(pin_id);
        if removed {
            let mem = apus_platform::process_memory_snapshot();
            tracing::info!(
                target: "apus::pin",
                pin_id,
                reason,
                "pin_closed"
            );
            tracing::info!(
                target: "apus::mem",
                pin_id,
                reason,
                remaining_pins = self.pins.get_untracked().len(),
                phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                resident_mb = format_args!("{:.1}", mem.resident_mb),
                "pin_closed"
            );
            if now_empty && try_os().is_some() {
                self.sync_tray();
            }
            apus_platform::schedule_memory_relief();
        }
    }

    /// Starts a Scroll Capture session for `region` on `display`.
    pub fn start_scroll(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        self.start_scroll_with_seed(display, region, None)
    }

    /// Starts a Scroll Capture session for `region` on `display`, optionally
    /// seeding the stitcher immediately at t=0 from `seed`.
    pub fn start_scroll_with_seed(
        &self,
        display: DisplayInfo,
        region: LogicalRect,
        seed: Option<RgbaImageData>,
    ) -> u64 {
        let id = self.alloc_id();
        self.locked_display.set(None);
        self.overlay_session.set(None);
        self.scroll_session.set(Some(ScrollSession {
            id,
            display,
            region,
            seed_frame: seed,
        }));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            scroll_id = id,
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "scroll_started"
        );
        id
    }

    /// Dismisses the active Scroll Capture session.
    pub fn close_scroll(&self) {
        self.scroll_session.set(None);
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "scroll_closed"
        );
        apus_platform::schedule_memory_relief();
    }

    /// Handles the global Record Screen shortcut: stops an active recording
    /// if one is running, otherwise enters recording region selection.
    pub fn trigger_record_shortcut(&self) {
        if let Some(active) = self.recording_session.get_untracked()
            && active.is_recording
        {
            self.stop_recording();
            return;
        }
        self.start_capture(OverlayMode::Record);
    }

    /// Starts a Screen Recording session for `region` on `display` using default
    /// [`RecordingOptions`].
    pub fn start_recording(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        self.start_recording_with_options(display, region, RecordingOptions::default())
    }

    /// Starts a Screen Recording session for `region` on `display` with explicit
    /// user-configured [`RecordingOptions`].
    pub fn start_recording_with_options(
        &self,
        display: DisplayInfo,
        region: LogicalRect,
        options: RecordingOptions,
    ) -> u64 {
        let id = self.alloc_id();
        self.overlay_session.set(None);
        self.recording_session.set(Some(RecordingSession {
            id,
            display,
            region,
            options,
            is_recording: true,
        }));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            recording_id = id,
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_started"
        );
        id
    }

    /// Transitions an active recording into preview mode.
    pub fn stop_recording(&self) {
        self.recording_session.update(|slot| {
            if let Some(session) = slot {
                session.is_recording = false;
            }
        });
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_stopped_preview"
        );
    }

    /// Closes the active recording HUD or preview window.
    pub fn close_recording(&self) {
        self.recording_session.set(None);
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_closed"
        );
        apus_platform::schedule_memory_relief();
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
        self.preferences_check_updates.set(false);
        let already_open = self.preferences_open.get_untracked();
        self.preferences_open.set(true);
        if already_open {
            self.focus_preferences_if_open();
        }
    }

    /// Opens the Preferences window and triggers an immediate update check.
    pub fn open_preferences_check_updates(&self) {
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

    /// Copies plain UTF-8 text to the system clipboard via NSH's built-in clipboard API.
    pub fn copy_text(&self, text: impl Into<String>) {
        drop(set_clipboard_text(text));
    }

    /// Copies a raw straight RGBA8 image directly to the system clipboard via
    /// `apus-platform` (`NSPasteboard`, avoiding temp-file PNG round-trips).
    pub fn copy_rgba_image(&self, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        self.copy_rgba_image_with_scale(width, height, rgba, 1.0)
    }

    /// Copies a raw straight RGBA8 image directly to the system clipboard with
    /// `pHYs` DPI metadata matching `scale_factor` (e.g. `144 DPI` at `2.0`).
    pub fn copy_rgba_image_with_scale(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
        scale_factor: f64,
    ) -> Result<(), String> {
        let Some(services) = &self.services else {
            return Err("platform services unavailable".to_string());
        };
        let color_profile = self.shared_settings.snapshot().color_profile;
        services
            .clipboard
            .write_image_rgba_with_profile(
                rgba,
                PhysicalSize::new(width, height),
                scale_factor,
                color_profile,
            )
            .map_err(|e| e.to_string())
    }

    /// Prompts the user for a destination path using NSH's native Save Dialog.
    pub async fn prompt_save_file(
        &self,
        default_name: &str,
        filter_name: &str,
        extensions: &[&str],
    ) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        let dialog = SaveDialog::new()
            .directory(dir)
            .file_name(default_name)
            .filter(FileFilter::new(filter_name, extensions.iter().copied()));
        pick_save_path(dialog).await
    }

    /// Prompts the user to pick a directory using NSH's native Open Dialog.
    pub async fn prompt_pick_folder(&self) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        let dialog = OpenDialog::folders().directory(dir);
        let picked = pick_paths(dialog).await?;
        Ok(picked.and_then(|mut list| list.pop()))
    }

    /// Resolves a unique PNG path inside [`SharedSettings::save_directory`],
    /// spawns off-thread PNG encoding, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_png(&self, prefix: &str, size: PhysicalSize, rgba: Arc<[u8]>) -> PathBuf {
        self.save_rgba_auto_png_with_scale(prefix, size, 1.0, rgba)
    }

    /// Resolves a unique PNG path inside [`SharedSettings::save_directory`],
    /// spawns off-thread PNG encoding with `pHYs` DPI metadata matching
    /// `scale_factor`, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_png_with_scale(
        &self,
        prefix: &str,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        let dir = self.shared_settings.save_directory();
        let color_profile = self.shared_settings.snapshot().color_profile;
        let path = unique_timestamped_path(&dir, prefix, "png");
        let path_bg = path.clone();
        std::thread::spawn(move || {
            if let Err(err) = apus_platform::save_rgba_as_png_with_profile(
                &rgba,
                size,
                scale_factor,
                color_profile,
                &path_bg,
            ) {
                tracing::error!(
                    error = %err,
                    path = %path_bg.display(),
                    "failed to save PNG"
                );
            } else {
                tracing::info!(
                    path = %path_bg.display(),
                    width = size.width,
                    height = size.height,
                    "saved PNG"
                );
            }
        });
        path
    }
}

/// Builds a timestamped filename (`"<prefix>-<unix_secs>.<ext>"`).
#[must_use]
pub fn timestamp_filename(prefix: &str, ext: &str) -> String {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let ext = ext.trim_start_matches('.');
    format!("{prefix}-{ts}.{ext}")
}

fn unique_timestamped_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let ext = ext.trim_start_matches('.');
    let filename = timestamp_filename(prefix, ext);
    let first = dir.join(&filename);
    if !first.exists() {
        return first;
    }
    let stem = filename
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(&filename);
    for n in 2_u32..=999 {
        let candidate = dir.join(format!("{stem}-{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

/// Hook for probing stuck macOS `WindowManager` overlays covering active pins.
fn probe_stuck_pin_overlay_hook(
    pin_frames: &[(u64, LogicalRect)],
) -> Option<PinStuckOverlayReport> {
    let all_rects: Vec<LogicalRect> = pin_frames.iter().map(|&(_, rect)| rect).collect();
    if !apus_platform::probe_stuck_pin_overlay(&all_rects) {
        return None;
    }

    let mut affected_pin_ids: Vec<u64> = pin_frames
        .iter()
        .filter(|&&(_, rect)| apus_platform::probe_stuck_pin_overlay(&[rect]))
        .map(|&(id, _)| id)
        .collect();
    if affected_pin_ids.is_empty() {
        affected_pin_ids = pin_frames.iter().map(|&(id, _)| id).collect();
    }

    Some(PinStuckOverlayReport {
        os_version: std::env::consts::OS.to_string(),
        window_manager_present: true,
        displays: Vec::new(),
        blocking_overlay_frames: Vec::new(),
        pin_frames: pin_frames.to_vec(),
        affected_pin_ids,
    })
}

/// Hook for user-triggered recovery of unresponsive Smart Pins.
fn recover_unresponsive_pins_hook() -> Result<(), String> {
    apus_platform::recover_unresponsive_pins().map_err(|err| err.to_string())
}

impl Default for AppBridge {
    fn default() -> Self {
        Self::new()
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

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::settings::HotkeyModifiers;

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
    fn start_recording_with_options_preserves_recording_options()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::recording::{RecordingFormat, VideoCodec};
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
            Component, Interactive, IntoElement, NoEvent, Scope, Styled, view,
        };
        use nsh_engine::EngineConfig;

        let name = timestamp_filename("Apus-Pin", "png");
        assert!(name.starts_with("Apus-Pin-"));
        assert!(name.ends_with(".png"));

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
                    ..AppSettings::default()
                };
                let bridge = AppBridge::headless(settings);
                let rgba: Arc<[u8]> = vec![255_u8; 2 * 2 * 4].into();
                let path = bridge.save_rgba_auto_png("Apus-Pin", PhysicalSize::new(2, 2), rgba);
                assert!(path.starts_with(&tmp));

                // Wait briefly for the background writer thread to flush the PNG.
                for _ in 0..40 {
                    if path.exists() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                assert!(
                    path.exists(),
                    "expected auto-saved PNG at {}",
                    path.display()
                );
                let _ = std::fs::remove_dir_all(&tmp);
                view().size_full().test_id("autosave-verified")
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                AutoSaveFixture,
            >()))
            .expect("headless start");
        app.wait_for("id:autosave-verified").expect("verified");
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
