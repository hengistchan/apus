//! Reactive application controller & native bridge facade (`AppBridge`).
//!
//! Centralizes all command dispatch, reactive state (`Signal`), settings
//! persistence (`SharedSettings`), NSH desktop integrations (Tray, Global
//! Shortcuts, Clipboard, Save/Open Dialogs, Launch-at-Login), and
//! `captr-platform` background orchestration.
//!
//! ## Future TSX Extension Point
//!
//! All domain commands and reactive accessors live on [`AppBridge`] rather
//! than inside individual views. When TSX views or community plugins are added
//! in the future, a thin `#[native_module("captr/native")]` wrapper can bind
//! directly to [`AppBridge`]'s methods and signals without rewriting any
//! capture, annotation, OCR, pin, scroll, recording, or settings logic.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
use captr_core::pin::PinState;
use captr_core::settings::{AppSettings, Hotkey, HotkeyKey, ThemePreference};
use captr_core::window::WindowSnapshot;
use captr_platform::{
    CapturedFrame, PermissionStatus, PlatformError, PlatformServices, default_services,
};
use nsh_core::element::desktop::{
    MenuItem, quit, register_global_shortcut, set_tray, tray, unregister_all_global_shortcuts,
};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::prelude::{
    Signal, blocking, pick_paths, pick_save_path, set_clipboard_text, signal, spawn,
};

use crate::diagnostics;
use crate::i18n::{resolve_language, strings};
use crate::theme::{SurfaceTheme, apply_theme_preference};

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
                            "failed to persist Captr settings"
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
                .join("Captr")
                .join("settings.conf"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("captr")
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
    /// Monotonic counter for session/window ids.
    next_id: Arc<AtomicU64>,
    /// Re-entrancy guard preventing overlapping `ScreenCaptureKit` snapshots.
    capture_in_flight: Arc<AtomicBool>,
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
            pins: signal(Vec::new()),
            scroll_session: signal(None),
            recording_session: signal(None),
            preferences_open: signal(false),
            preferences_check_updates: signal(false),
            next_id: Arc::new(AtomicU64::new(1)),
            capture_in_flight: Arc::new(AtomicBool::new(false)),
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
        if prev.capture_hotkey != updated.capture_hotkey
            || prev.record_hotkey != updated.record_hotkey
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

    /// Initializes NSH theme, prewarms `ScreenCaptureKit` (when permitted),
    /// registers NSH global hotkeys, and configures the NSH menu-bar tray.
    pub fn bootstrap_shell(&self) {
        apply_theme_preference(self.theme_pref.get_untracked());
        self.sync_global_shortcuts();
        self.sync_tray();

        // Prewarm ScreenCaptureKit display metadata off the main thread when
        // Screen Recording is already granted so the first capture hits cache.
        if let Some(services) = self.services.clone()
            && services.permissions.screen_recording_status() == PermissionStatus::Granted
        {
            let capturer = Arc::clone(&services.capturer);
            std::thread::spawn(move || {
                capturer.prewarm();
            });
        }
    }

    /// Registers `capture_hotkey` and `record_hotkey` via NSH's built-in
    /// desktop global shortcut API.
    pub fn sync_global_shortcuts(&self) {
        unregister_all_global_shortcuts();
        let current = self.settings.get_untracked();

        let capture_keystroke = hotkey_to_nsh_keystroke(current.capture_hotkey);
        let bridge_cap = self.clone();
        drop(register_global_shortcut(&capture_keystroke, move || {
            bridge_cap.start_capture(OverlayMode::Screenshot);
        }));

        let record_keystroke = hotkey_to_nsh_keystroke(current.record_hotkey);
        let bridge_rec = self.clone();
        drop(register_global_shortcut(&record_keystroke, move || {
            bridge_rec.trigger_record_shortcut();
        }));

        tracing::info!(
            capture = %capture_keystroke,
            record = %record_keystroke,
            "registered NSH global shortcuts"
        );
    }

    /// Configures or refreshes the NSH system tray / macOS menu-bar icon and menu.
    pub fn sync_tray(&self) {
        let current = self.settings.get_untracked();
        let lang = resolve_language(current.language);
        let s = strings(lang);

        let b_capture = self.clone();
        let b_record = self.clone();
        let b_prefs = self.clone();
        let b_updates = self.clone();

        let menu = vec![
            MenuItem::new(format!(
                "{} ({})",
                s.tb_copy.split_whitespace().next().unwrap_or("Capture"),
                current.capture_hotkey.display_label()
            ))
            .label(format!(
                "Capture Screenshot  {}",
                current.capture_hotkey.display_label()
            ))
            .on_select(move || b_capture.start_capture(OverlayMode::Screenshot)),
            MenuItem::new(format!(
                "Record Screen  {}",
                current.record_hotkey.display_label()
            ))
            .on_select(move || b_record.trigger_record_shortcut()),
            MenuItem::separator(),
            MenuItem::new(s.prefs_window_title).on_select(move || b_prefs.open_preferences()),
            MenuItem::new("Check for Updates...")
                .on_select(move || b_updates.open_preferences_check_updates()),
            MenuItem::separator(),
            MenuItem::new("Quit Captr").on_select(quit),
        ];

        set_tray(tray().tooltip("Captr").menu(menu));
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

        // Hide any existing overlay BEFORE taking a fresh snapshot.
        self.overlay_session.set(None);

        let Some(services) = self.services.clone() else {
            self.capture_in_flight.store(false, Ordering::Release);
            tracing::warn!("start_capture called without platform services");
            return;
        };

        if services.permissions.screen_recording_status() != PermissionStatus::Granted {
            tracing::warn!("Screen Recording permission not granted; requesting access");
            let _ = services.permissions.request_screen_recording();
            self.capture_in_flight.store(false, Ordering::Release);
            self.open_preferences();
            return;
        }

        let bridge = self.clone();
        spawn(async move {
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

            bridge.capture_in_flight.store(false, Ordering::Release);

            match result {
                Ok(Ok((frames, windows))) => {
                    let session = CaptureSession {
                        id: bridge.alloc_id(),
                        mode,
                        frames: Arc::new(frames),
                        windows: Arc::new(windows),
                    };
                    tracing::info!(
                        displays = session.frames.len(),
                        capture_ms = started.elapsed().as_millis(),
                        "capture snapshot ready for NSH overlay"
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
        self.overlay_session.set(None);
    }

    /// Opens a new floating Smart Pin window (`WindowKind::Panel`).
    pub fn open_pin(
        &self,
        rgba: Arc<[u8]>,
        pixel_size: PhysicalSize,
        origin: LogicalPoint,
        state: PinState,
    ) -> u64 {
        let id = self.alloc_id();
        let entry = PinEntry {
            id,
            rgba,
            pixel_size,
            origin,
            state,
        };
        self.pins.update(|list| list.push(entry));
        id
    }

    /// Closes a floating Smart Pin window by id.
    pub fn close_pin(&self, pin_id: u64) {
        self.pins.update(|list| list.retain(|p| p.id != pin_id));
    }

    /// Starts a Scroll Capture session for `region` on `display`.
    pub fn start_scroll(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        let id = self.alloc_id();
        self.overlay_session.set(None);
        self.scroll_session.set(Some(ScrollSession {
            id,
            display,
            region,
        }));
        id
    }

    /// Dismisses the active Scroll Capture session.
    pub fn close_scroll(&self) {
        self.scroll_session.set(None);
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

    /// Starts a Screen Recording session for `region` on `display`.
    pub fn start_recording(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        let id = self.alloc_id();
        self.overlay_session.set(None);
        self.recording_session.set(Some(RecordingSession {
            id,
            display,
            region,
            is_recording: true,
        }));
        id
    }

    /// Transitions an active recording into preview mode.
    pub fn stop_recording(&self) {
        self.recording_session.update(|slot| {
            if let Some(session) = slot {
                session.is_recording = false;
            }
        });
    }

    /// Closes the active recording HUD or preview window.
    pub fn close_recording(&self) {
        self.recording_session.set(None);
    }

    /// Opens or focuses the Preferences window.
    pub fn open_preferences(&self) {
        self.preferences_check_updates.set(false);
        self.preferences_open.set(true);
    }

    /// Opens the Preferences window and triggers an immediate update check.
    pub fn open_preferences_check_updates(&self) {
        self.preferences_check_updates.set(true);
        self.preferences_open.set(true);
    }

    /// Closes the Preferences window.
    pub fn close_preferences(&self) {
        self.preferences_open.set(false);
        self.preferences_check_updates.set(false);
    }

    /// Copies plain UTF-8 text to the system clipboard via NSH's built-in clipboard API.
    pub fn copy_text(&self, text: impl Into<String>) {
        drop(set_clipboard_text(text));
    }

    /// Copies a raw straight RGBA8 image directly to the system clipboard via
    /// `captr-platform` (`NSPasteboard`, avoiding temp-file PNG round-trips).
    pub fn copy_rgba_image(&self, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        let Some(services) = &self.services else {
            return Err("platform services unavailable".to_string());
        };
        services
            .clipboard
            .write_image_rgba(rgba, PhysicalSize::new(width, height))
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
    use captr_core::settings::HotkeyModifiers;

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
}
