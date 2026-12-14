//! Persistent user settings store and native macOS-style Preferences window
//! (centered icon toolbar tabs + right-aligned two-column form grid + minimal footer).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use captr_core::settings::{
    AppSettings, Hotkey, HotkeyKey, HotkeyModifiers, LanguagePreference, ResolvedLanguage,
    SaveLocation, ThemePreference, ToolbarToolId,
};
use captr_platform::{
    PermissionStatus, PlatformServices, ReleaseUpdateInfo, UpdateProgress, check_for_update,
    download_update, install_update, open_file_in_default_app, relaunch_app,
};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::link::Link;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::theme::{ActiveTheme, Theme, ThemeMode};
use gpui_kit::component::{Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, Bounds, BoxShadow, ClickEvent, Context, FocusHandle,
    Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions,
    Render, StatefulInteractiveElement, Styled, Subscription, TitlebarOptions, WeakEntity, Window,
    WindowBounds, WindowOptions, div, point, px, rems, rgba, size, svg,
};

use crate::i18n::{
    Strings, fmt_hotkey_conflict, fmt_hotkey_failed, fmt_hotkey_updated, fmt_record_hotkey_updated,
    fmt_save_updated, fmt_update_available, resolve_language, strings,
};

/// Active top-toolbar tab in [`PreferencesView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreferencesTab {
    /// Capture shortcut, save location, appearance, and language.
    #[default]
    General,
    /// Inline capture toolbar tool visibility and order.
    Toolbar,
    /// Progressive macOS Screen Recording and Accessibility permissions.
    Permissions,
    /// Visual keycap reference for Overlay and Smart Pin shortcuts.
    Shortcuts,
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
/// and Preferences views.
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
    /// Creates an in-memory settings store (ideal for tests).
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
            // Coalesced background writer: drains all concurrent setting mutations
            // on a single worker thread and writes atomically via temp file + rename.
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
                        tracing::warn!(error = %err, path = %path.display(), "failed to persist Captr settings");
                    }
                    if latest.load(Ordering::SeqCst) == target_rev {
                        active.store(false, Ordering::Release);
                        // Guard against a mutation landing right before `active` cleared.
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

    /// Resolves the active destination directory for saved PNG screenshots.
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

/// Applies a [`ThemePreference`] to `gpui-component`'s global [`Theme`] and
/// projects Captr's neutral monochrome graphite / crisp light semantic tokens
/// into the active theme so every view and `gpui-component` control reads
/// solely from `cx.theme()`.
pub fn apply_theme_preference(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    let mode = match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::System => {
            if captr_platform::services::system_prefers_dark_mode() {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    };
    Theme::change(mode, window, cx);

    // Use `Theme::update` (never `Theme::global_mut`) so `theme.colors`,
    // `theme.tokens` (used by `Button::primary()`, `Switch`, etc.), and the
    // `gpui-base` projection stay reconciled with zero drift.
    Theme::update(cx, |theme| {
        if mode.is_dark() {
            theme.background = rgba(0x141416FF).into();
            theme.title_bar = rgba(0x18181BFF).into();
            theme.title_bar_border = rgba(0xFFFFFF0D).into();
            theme.tab_bar = rgba(0x18181BFF).into();
            theme.foreground = rgba(0xF4F4F5EB).into();
            theme.muted = rgba(0xFFFFFF0A).into();
            theme.muted_foreground = rgba(0xFFFFFF9E).into();
            theme.border = rgba(0xFFFFFF1A).into();
            theme.accent = rgba(0xFFFFFF14).into();
            theme.accent_foreground = rgba(0xFFFFFFFF).into();
            theme.secondary = rgba(0xFFFFFF14).into();
            theme.secondary_hover = rgba(0xFFFFFF1F).into();
            theme.secondary_active = rgba(0xFFFFFF29).into();
            theme.secondary_foreground = rgba(0xF4F4F5EB).into();
            theme.popover = rgba(0x1C1C1FFF).into();
            theme.popover_foreground = rgba(0xF4F4F5EB).into();
            theme.group_box = rgba(0xFFFFFF0A).into();
            theme.group_box_foreground = rgba(0xF4F4F5EB).into();
            theme.primary = rgba(0x0A84FFFF).into();
            theme.primary_hover = rgba(0x2292FFFF).into();
            theme.primary_active = rgba(0x0071E3FF).into();
            theme.primary_foreground = rgba(0xFFFFFFFF).into();
            theme.button = rgba(0xFFFFFF14).into();
            theme.button_hover = rgba(0xFFFFFF1F).into();
            theme.button_active = rgba(0xFFFFFF29).into();
            theme.button_foreground = theme.foreground;
            theme.button_primary = theme.primary;
            theme.button_primary_hover = theme.primary_hover;
            theme.button_primary_active = theme.primary_active;
            theme.button_primary_foreground = theme.primary_foreground;
            theme.button_secondary = theme.secondary;
            theme.button_secondary_hover = theme.secondary_hover;
            theme.button_secondary_active = theme.secondary_active;
            theme.button_secondary_foreground = theme.secondary_foreground;
            theme.input = rgba(0xFFFFFF1A).into();
            theme.ring = rgba(0x0A84FFCC).into();
            theme.link = rgba(0x409CFFFF).into();
            theme.link_hover = rgba(0x64B5FFFF).into();
            theme.link_active = rgba(0x0A84FFFF).into();
            theme.info = rgba(0x38BDF8FF).into();
            theme.success = rgba(0x4ADE80D9).into();
            theme.warning = rgba(0xF59E0BD9).into();
            theme.danger = rgba(0xF87171FF).into();
        } else {
            theme.background = rgba(0xFAFAFAFF).into();
            theme.title_bar = rgba(0xF4F4F5FF).into();
            theme.title_bar_border = rgba(0x18181B0F).into();
            theme.tab_bar = rgba(0xF4F4F5FF).into();
            theme.foreground = rgba(0x18181BFF).into();
            theme.muted = rgba(0x18181B0B).into();
            theme.muted_foreground = rgba(0x18181BA6).into();
            theme.border = rgba(0x18181B1A).into();
            theme.accent = rgba(0x18181B0F).into();
            theme.accent_foreground = rgba(0x18181BFF).into();
            theme.secondary = rgba(0x18181B0D).into();
            theme.secondary_hover = rgba(0x18181B17).into();
            theme.secondary_active = rgba(0x18181B22).into();
            theme.secondary_foreground = rgba(0x18181BFF).into();
            theme.popover = rgba(0xFFFFFFFF).into();
            theme.popover_foreground = rgba(0x18181BFF).into();
            theme.group_box = rgba(0x18181B0B).into();
            theme.group_box_foreground = rgba(0x18181BFF).into();
            theme.primary = rgba(0x007AFFFF).into();
            theme.primary_hover = rgba(0x1A85FFFF).into();
            theme.primary_active = rgba(0x0062CCFF).into();
            theme.primary_foreground = rgba(0xFFFFFFFF).into();
            theme.button = rgba(0x18181B0D).into();
            theme.button_hover = rgba(0x18181B17).into();
            theme.button_active = rgba(0x18181B22).into();
            theme.button_foreground = theme.foreground;
            theme.button_primary = theme.primary;
            theme.button_primary_hover = theme.primary_hover;
            theme.button_primary_active = theme.primary_active;
            theme.button_primary_foreground = theme.primary_foreground;
            theme.button_secondary = theme.secondary;
            theme.button_secondary_hover = theme.secondary_hover;
            theme.button_secondary_active = theme.secondary_active;
            theme.button_secondary_foreground = theme.secondary_foreground;
            theme.input = rgba(0x18181B1A).into();
            theme.ring = rgba(0x007AFFB8).into();
            theme.link = rgba(0x0066D6FF).into();
            theme.link_hover = rgba(0x007AFFFF).into();
            theme.link_active = rgba(0x0051A8FF).into();
            theme.info = rgba(0x0284C7FF).into();
            theme.success = rgba(0x15803DE6).into();
            theme.warning = rgba(0xB45309E6).into();
            theme.danger = rgba(0xDC2626FF).into();
        }
    });
}

type PreferencesWindowSlot = Option<(AnyWindowHandle, WeakEntity<PreferencesView>)>;

/// Ensures at most one Preferences window is open at a time.
#[derive(Clone, Default)]
pub struct PreferencesWindowRegistry {
    handle: Arc<Mutex<PreferencesWindowSlot>>,
}

impl PreferencesWindowRegistry {
    /// Opens the Preferences window or focuses the existing one.
    pub fn open_or_focus(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        self.open_inner(settings, services, false, cx);
    }

    /// Opens or focuses the Preferences window and immediately checks GitHub
    /// Releases for a newer version.
    pub fn open_and_check_updates(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        cx: &mut App,
    ) {
        self.open_inner(settings, services, true, cx);
    }

    fn open_inner(
        &self,
        settings: SharedSettings,
        services: PlatformServices,
        trigger_update_check: bool,
        cx: &mut App,
    ) {
        let existing = self.handle.lock().ok().and_then(|g| g.clone());
        if let Some((window_handle, weak_view)) = existing {
            if let Some(view) = weak_view.upgrade()
                && window_handle
                    .update(cx, |_, window, cx| {
                        // Menu-bar (Accessory) apps stay behind the frontmost app
                        // unless the process is activated. `makeKeyAndOrderFront`
                        // alone does not raise an already-open Preferences window.
                        cx.activate(true);
                        window.activate_window();
                        if trigger_update_check {
                            view.update(cx, |prefs, cx| {
                                prefs.active_tab = PreferencesTab::General;
                                prefs.trigger_update_check(cx);
                            });
                        }
                    })
                    .is_ok()
            {
                return;
            }
            self.clear();
        }

        let lang = resolve_language(settings.get().language);
        let t = strings(lang);
        let reg = self.clone();
        // Window dimensions and traffic-light coordinates are platform window boundaries.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(640.0), px(576.0)),
                cx,
            ))),
            window_min_size: Some(size(px(580.0), px(480.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(t.prefs_window_title.into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_resizable: true,
            is_minimizable: true,
            ..WindowOptions::default()
        };

        match gpui_kit::open_window(options, cx, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                let mut view = PreferencesView::new(settings, services, reg.clone(), window, cx);
                if trigger_update_check {
                    view.trigger_update_check(cx);
                }
                view
            })
        }) {
            Ok((handle, view)) => {
                if let Ok(mut guard) = self.handle.lock() {
                    *guard = Some((handle, view.downgrade()));
                }
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to open Preferences window");
            }
        }
    }

    fn clear(&self) {
        if let Ok(mut guard) = self.handle.lock() {
            *guard = None;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HotkeyTarget {
    Capture,
    Record,
}

#[derive(Debug, Clone, Default)]
enum UpdateCheckState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(ReleaseUpdateInfo),
    Failed(String),
    /// Downloading and authenticating the signed update package.
    Downloading(ReleaseUpdateInfo),
    /// Handing the verified bundle to the install helper before quitting.
    Installing(ReleaseUpdateInfo),
    /// In-app install failed; the release page stays available as a fallback.
    InstallFailed(ReleaseUpdateInfo, String),
}

/// Native macOS-style Preferences view (centered icon toolbar + two-column form + footer).
pub struct PreferencesView {
    settings: SharedSettings,
    services: PlatformServices,
    registry: PreferencesWindowRegistry,
    active_tab: PreferencesTab,
    recording_target: Option<HotkeyTarget>,
    focus_handle: FocusHandle,
    tab_focus_handles: [FocusHandle; 4],
    hotkey_focus_handles: [FocusHandle; 2],
    status_note: Option<String>,
    update_state: UpdateCheckState,
    update_cancel: Arc<AtomicBool>,
    update_progress: Arc<Mutex<Option<UpdateProgress>>>,
    launch_at_login_enabled: bool,
    cached_settings: AppSettings,
    cached_settings_rev: u64,
    screen_recording_granted: bool,
    accessibility_granted: bool,
    _appearance_sub: Subscription,
}

impl Drop for PreferencesView {
    fn drop(&mut self) {
        if self.recording_target.is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
        }
        self.registry.clear();
    }
}

impl PreferencesView {
    /// Creates a new [`PreferencesView`].
    pub fn new(
        settings: SharedSettings,
        services: PlatformServices,
        registry: PreferencesWindowRegistry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_self = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_self.update(cx, |prefs, _| {
                if prefs.recording_target.take().is_some() {
                    let _ = prefs.services.overlay.set_hotkeys_suspended(false);
                }
                prefs.registry.clear();
            });
            true
        });
        let weak_appearance = cx.weak_entity();
        let settings_for_appearance = settings.clone();
        let appearance_sub = window.observe_window_appearance(move |win, cx| {
            if settings_for_appearance.get().theme == ThemePreference::System {
                apply_theme_preference(ThemePreference::System, Some(win), cx);
                let _ = weak_appearance.update(cx, |_, cx| cx.notify());
            }
        });
        let tab_focus_handles = [
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        ];
        let hotkey_focus_handles = [
            cx.focus_handle().tab_stop(true),
            cx.focus_handle().tab_stop(true),
        ];
        let cached_settings = settings.get();
        let cached_settings_rev = settings.revision();
        let initial_note = if captr_platform::startup_hotkey_failed() {
            let lang = resolve_language(cached_settings.language);
            let label = cached_settings.capture_hotkey.display_label();
            Some(fmt_hotkey_failed(lang, &label))
        } else {
            None
        };
        let launch_at_login_enabled = services.launch_at_login.is_enabled();
        let screen_recording_granted =
            services.permissions.screen_recording_status() == PermissionStatus::Granted;
        let accessibility_granted =
            services.permissions.accessibility_status() == PermissionStatus::Granted;
        Self {
            settings,
            services,
            registry,
            active_tab: PreferencesTab::General,
            recording_target: None,
            focus_handle,
            tab_focus_handles,
            hotkey_focus_handles,
            status_note: initial_note,
            update_state: UpdateCheckState::Idle,
            update_cancel: Arc::new(AtomicBool::new(false)),
            update_progress: Arc::new(Mutex::new(None)),
            launch_at_login_enabled,
            cached_settings,
            cached_settings_rev,
            screen_recording_granted,
            accessibility_granted,
            _appearance_sub: appearance_sub,
        }
    }

    fn refresh_permission_statuses(&mut self) {
        self.screen_recording_granted =
            self.services.permissions.screen_recording_status() == PermissionStatus::Granted;
        self.accessibility_granted =
            self.services.permissions.accessibility_status() == PermissionStatus::Granted;
    }

    fn toggle_launch_at_login(&mut self, checked: bool, cx: &mut Context<Self>) {
        if let Err(err) = self.services.launch_at_login.set_enabled(checked) {
            self.status_note = Some(err.to_string());
        } else {
            self.status_note = None;
        }
        self.launch_at_login_enabled = self.services.launch_at_login.is_enabled();
        cx.notify();
    }

    fn toggle_diagnostics(&mut self, checked: bool, cx: &mut Context<Self>) {
        self.settings.update(|s| s.diagnostics_enabled = checked);
        crate::diagnostics::set_diagnostics_enabled(checked);
        cx.notify();
    }

    fn export_diagnostic_logs(&mut self, cx: &mut Context<Self>) {
        let save_dir = self.settings.save_directory();
        let lang = resolve_language(self.settings.get().language);
        match crate::diagnostics::export_diagnostic_logs(&save_dir) {
            Ok(path) => {
                let _ = open_file_in_default_app(&path);
                self.status_note = Some(format!(
                    "{}: {}",
                    strings(lang).logs_exported,
                    path.file_name().map_or_else(
                        || path.display().to_string(),
                        |n| n.to_string_lossy().to_string()
                    )
                ));
            }
            Err(err) => {
                self.status_note = Some(err);
            }
        }
        cx.notify();
    }

    fn trigger_update_check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.update_state, UpdateCheckState::Checking) {
            return;
        }
        self.update_state = UpdateCheckState::Checking;
        cx.notify();
        let current_ver = env!("CARGO_PKG_VERSION").to_string();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { check_for_update("hengistchan/captr", &current_ver) })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.update_state = match result {
                    Ok(Some(info)) => UpdateCheckState::Available(info),
                    Ok(None) => UpdateCheckState::UpToDate,
                    Err(err) => UpdateCheckState::Failed(err.to_string()),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Downloads, authenticates and installs `info`, then quits so the detached
    /// helper can swap the bundle and relaunch. Any failure keeps the running
    /// version untouched and exposes the release page as a manual fallback.
    fn start_update_install(&mut self, info: ReleaseUpdateInfo, cx: &mut Context<Self>) {
        if matches!(
            self.update_state,
            UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
        ) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.update_cancel = Arc::clone(&cancel);
        if let Ok(mut guard) = self.update_progress.lock() {
            *guard = None;
        }
        self.update_state = UpdateCheckState::Downloading(info.clone());
        cx.notify();

        let progress = Arc::clone(&self.update_progress);
        let progress_for_task = Arc::clone(&progress);
        let tag = info.tag_name.clone();
        let info_for_task = info.clone();

        // Lightweight UI poller: repaints the progress readout while downloading.
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let active = matches!(view.update_state, UpdateCheckState::Downloading(_));
                        if active {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    download_update(
                        "hengistchan/captr",
                        &tag,
                        &mut |p| {
                            if let Ok(mut guard) = progress_for_task.lock() {
                                *guard = Some(p);
                            }
                        },
                        &cancel,
                    )
                })
                .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(staged) => {
                    view.update_state = UpdateCheckState::Installing(info_for_task.clone());
                    cx.notify();
                    match install_update(&staged) {
                        Ok(()) => cx.quit(),
                        Err(err) => {
                            view.update_state =
                                UpdateCheckState::InstallFailed(info_for_task, err.to_string());
                            cx.notify();
                        }
                    }
                }
                Err(err) => {
                    view.update_state =
                        UpdateCheckState::InstallFailed(info_for_task, err.to_string());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn cancel_update_install(&mut self, cx: &mut Context<Self>) {
        self.update_cancel.store(true, Ordering::Relaxed);
        if let UpdateCheckState::Downloading(info) = &self.update_state {
            self.update_state = UpdateCheckState::Available(info.clone());
        }
        cx.notify();
    }

    fn reset_permission_records(&mut self, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        let t = strings(lang);
        match self.services.permissions.reset_permission_records() {
            Ok(()) => self.status_note = Some(t.perm_reset_done.to_string()),
            Err(err) => self.status_note = Some(format!("{}: {err}", t.perm_reset_failed)),
        }
        self.refresh_permission_statuses();
        cx.notify();
    }

    fn restart_app(&mut self, cx: &mut Context<Self>) {
        match relaunch_app() {
            Ok(()) => cx.quit(),
            Err(_) => {
                let lang = resolve_language(self.settings.get().language);
                self.status_note = Some(strings(lang).restart_unavailable.to_string());
                cx.notify();
            }
        }
    }

    /// Moves keyboard focus and selection across the top Preferences tab bar
    /// (`Left` / `Right` / `Home` / `End` composite navigation).
    fn navigate_tab_by_key(
        &mut self,
        current_ix: usize,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        const TABS: [PreferencesTab; 4] = [
            PreferencesTab::General,
            PreferencesTab::Toolbar,
            PreferencesTab::Permissions,
            PreferencesTab::Shortcuts,
        ];
        let next_ix = match key {
            "left" => (current_ix + TABS.len() - 1) % TABS.len(),
            "right" => (current_ix + 1) % TABS.len(),
            "home" => 0,
            "end" => TABS.len() - 1,
            "enter" | "space" => current_ix,
            _ => return false,
        };
        self.tab_focus_handles[next_ix].focus(window, cx);
        self.select_tab(TABS[next_ix], cx);
        true
    }
    /// Returns the currently active [`PreferencesTab`].
    #[must_use]
    pub const fn active_tab(&self) -> PreferencesTab {
        self.active_tab
    }

    /// Switches the active toolbar tab.
    pub fn select_tab(&mut self, tab: PreferencesTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            if self.recording_target.take().is_some() {
                let _ = self.services.overlay.set_hotkeys_suspended(false);
            }
            self.active_tab = tab;
            self.status_note = None;
            if tab == PreferencesTab::Permissions {
                self.refresh_permission_statuses();
            }
            cx.notify();
        }
    }

    fn start_recording_hotkey(
        &mut self,
        target: HotkeyTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.recording_target == Some(target) {
            self.cancel_recording_hotkey(cx);
            return;
        }
        self.recording_target = Some(target);
        self.status_note = None;
        let _ = self.services.overlay.set_hotkeys_suspended(true);
        self.focus_handle.focus(window, cx);
        cx.notify();
    }

    fn cancel_recording_hotkey(&mut self, cx: &mut Context<Self>) {
        if self.recording_target.take().is_some() {
            let _ = self.services.overlay.set_hotkeys_suspended(false);
            cx.notify();
        }
    }

    fn apply_hotkey(&mut self, target: HotkeyTarget, hotkey: Hotkey, cx: &mut Context<Self>) {
        let current = self.settings.get();
        let lang = resolve_language(current.language);
        let label = hotkey.display_label();
        let other = match target {
            HotkeyTarget::Capture => current.record_hotkey,
            HotkeyTarget::Record => current.capture_hotkey,
        };
        if hotkey == other {
            self.status_note = Some(fmt_hotkey_conflict(lang, &label));
            cx.notify();
            return;
        }

        let result = match target {
            HotkeyTarget::Capture => self.services.overlay.set_capture_hotkey(hotkey),
            HotkeyTarget::Record => self.services.overlay.set_record_hotkey(hotkey),
        };
        self.recording_target = None;
        let _ = self.services.overlay.set_hotkeys_suspended(false);

        match result {
            Ok(()) => {
                self.settings.update(|s| match target {
                    HotkeyTarget::Capture => s.capture_hotkey = hotkey,
                    HotkeyTarget::Record => s.record_hotkey = hotkey,
                });
                self.status_note = Some(match target {
                    HotkeyTarget::Capture => fmt_hotkey_updated(lang, &label),
                    HotkeyTarget::Record => fmt_record_hotkey_updated(lang, &label),
                });
            }
            Err(err) => {
                tracing::warn!(error = %err, hotkey = %label, "failed to register custom hotkey");
                self.status_note = Some(fmt_hotkey_failed(lang, &label));
            }
        }
        cx.notify();
    }

    fn reset_hotkey(&mut self, target: HotkeyTarget, cx: &mut Context<Self>) {
        let default = match target {
            HotkeyTarget::Capture => Hotkey::DEFAULT_CAPTURE,
            HotkeyTarget::Record => Hotkey::DEFAULT_RECORD,
        };
        self.apply_hotkey(target, default, cx);
    }

    fn select_save_location(&mut self, loc: SaveLocation, cx: &mut Context<Self>) {
        let lang = resolve_language(self.settings.get().language);
        self.settings.update(|s| {
            s.save_location = loc;
            s.custom_save_dir = None;
        });
        let display = format!("~/{}", loc.home_subdir());
        self.status_note = Some(fmt_save_updated(lang, &display));
        cx.notify();
    }

    fn choose_custom_save_dir(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: None,
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let Some(chosen) = paths.into_iter().next() else {
                return;
            };
            let raw = chosen.to_string_lossy().to_string();
            let _ = this.update(cx, |view, cx| {
                let lang = resolve_language(view.settings.get().language);
                view.settings.update(|s| {
                    s.custom_save_dir = Some(raw.clone());
                });
                let display = shorten_home_path(&raw);
                view.status_note = Some(fmt_save_updated(lang, &display));
                cx.notify();
            });
        })
        .detach();
    }

    fn select_theme(&mut self, pref: ThemePreference, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.update(|s| s.theme = pref);
        apply_theme_preference(pref, Some(window), cx);
        cx.notify();
    }

    fn select_language(
        &mut self,
        pref: LanguagePreference,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.update(|s| s.language = pref);
        let resolved = resolve_language(pref);
        let _ = self.services.overlay.set_shell_language(resolved);
        window.set_window_title(strings(resolved).prefs_window_title);
        self.status_note = None;
        cx.notify();
    }

    fn toggle_ui_element_snap(&mut self, enabled: bool, cx: &mut Context<Self>) {
        let t = strings(resolve_language(self.settings.get().language));
        self.settings.update(|s| s.ui_element_snap = enabled);
        if enabled && self.services.permissions.accessibility_status() != PermissionStatus::Granted
        {
            self.status_note = Some(t.note_ax_needed.to_string());
        } else {
            self.status_note = Some(
                if enabled {
                    t.note_ui_snap_on
                } else {
                    t.note_ui_snap_off
                }
                .to_string(),
            );
        }
        cx.notify();
    }

    fn toggle_toolbar_tool(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.toggle(tool));
        cx.notify();
    }

    fn move_toolbar_tool_up(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_up(tool);
        });
        cx.notify();
    }

    fn move_toolbar_tool_down(&mut self, tool: ToolbarToolId, cx: &mut Context<Self>) {
        self.settings.update(|s| {
            s.toolbar.move_down(tool);
        });
        cx.notify();
    }

    fn reset_toolbar_tools(&mut self, cx: &mut Context<Self>) {
        self.settings.update(|s| s.toolbar.reset());
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(target) = self.recording_target {
            let key = event.keystroke.key.as_str();
            let mods = HotkeyModifiers {
                cmd: event.keystroke.modifiers.platform,
                ctrl: event.keystroke.modifiers.control,
                alt: event.keystroke.modifiers.alt,
                shift: event.keystroke.modifiers.shift,
            };
            if key == "escape" && mods.is_empty() {
                self.cancel_recording_hotkey(cx);
                cx.stop_propagation();
                return;
            }
            if matches!(
                key,
                "shift"
                    | "control"
                    | "alt"
                    | "platform"
                    | "meta"
                    | "command"
                    | "option"
                    | "capslock"
                    | "fn"
            ) {
                cx.stop_propagation();
                return;
            }
            let lang = resolve_language(self.settings.get().language);
            let t = strings(lang);
            let Some(parsed_key) = HotkeyKey::from_token(key) else {
                self.status_note = Some(t.hotkey_unsupported_key.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            };
            let hotkey = Hotkey::new(mods, parsed_key);
            if !hotkey.is_valid() {
                self.status_note = Some(t.hotkey_need_modifier.to_string());
                cx.stop_propagation();
                cx.notify();
                return;
            }
            cx.stop_propagation();
            self.apply_hotkey(target, hotkey, cx);
            return;
        }

        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        if key == "escape" || (cmd && key == "w") {
            window.remove_window();
            return;
        }
        if cmd {
            match key {
                "1" => self.select_tab(PreferencesTab::General, cx),
                "2" => self.select_tab(PreferencesTab::Toolbar, cx),
                "3" => self.select_tab(PreferencesTab::Permissions, cx),
                "4" => self.select_tab(PreferencesTab::Shortcuts, cx),
                _ => {}
            }
        }
    }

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

    fn render_general_tab(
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

    fn render_permissions_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let screen_ok = self.screen_recording_granted;
        let ax_ok = self.accessibility_granted;

        let mut col = div()
            .flex()
            .flex_col()
            .gap_5()
            .child(form_row(
                t.screen_recording,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(status_dot_row(
                                if screen_ok {
                                    t.badge_granted
                                } else {
                                    t.badge_required
                                },
                                screen_ok,
                                cx,
                            ))
                            .child(
                                Button::new("req-screen-recording")
                                    .small()
                                    .outline()
                                    .label(if screen_ok {
                                        t.btn_refresh
                                    } else {
                                        t.btn_grant
                                    })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if this.services.permissions.screen_recording_status()
                                            != PermissionStatus::Granted
                                        {
                                            let _ = this
                                                .services
                                                .permissions
                                                .request_screen_recording();
                                        }
                                        this.refresh_permission_statuses();
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(caption_text(t.screen_recording_desc, cx)),
                cx,
            ))
            .child(form_row(
                t.ui_element_snap,
                t.colon,
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2p5()
                                    .child(
                                        Switch::new("toggle-ui-snap")
                                            .checked(current.ui_element_snap)
                                            .on_click(cx.listener(
                                                |this, checked: &bool, _, cx| {
                                                    this.toggle_ui_element_snap(*checked, cx);
                                                },
                                            )),
                                    )
                                    .child(status_dot_row(
                                        if ax_ok {
                                            t.badge_granted
                                        } else {
                                            t.badge_opt_in
                                        },
                                        ax_ok,
                                        cx,
                                    )),
                            )
                            .child(if current.ui_element_snap && !ax_ok {
                                div().child(
                                    Button::new("grant-ax")
                                        .small()
                                        .primary()
                                        .label(t.btn_grant_ax)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let t = strings(resolve_language(
                                                this.settings.get().language,
                                            ));
                                            let _ =
                                                this.services.permissions.request_accessibility();
                                            this.refresh_permission_statuses();
                                            this.status_note = Some(t.note_ax_prompted.to_string());
                                            cx.notify();
                                        })),
                                )
                            } else {
                                div()
                            }),
                    )
                    .child(caption_text(t.ui_element_snap_desc, cx)),
                cx,
            ));

        if current.ui_element_snap && !ax_ok {
            col = col.child(form_row(
                "",
                "",
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(t.ax_needed_hint),
                cx,
            ));
        }

        let needs_help = !screen_ok || (current.ui_element_snap && !ax_ok);
        if needs_help {
            col = col.child(form_row(
                "",
                "",
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1p5()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(t.perm_stale_hint),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("reset-permissions")
                                    .small()
                                    .outline()
                                    .label(t.btn_reset_permissions)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.reset_permission_records(cx);
                                    })),
                            )
                            .child(
                                Button::new("restart-app")
                                    .small()
                                    .outline()
                                    .label(t.btn_restart_app)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restart_app(cx);
                                    })),
                            ),
                    ),
                cx,
            ));
        }

        col
    }

    fn render_toolbar_tab(
        &self,
        current: &AppSettings,
        t: &'static Strings,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let visible = &current.toolbar.visible_tools;
        let hidden: Vec<ToolbarToolId> = ToolbarToolId::all()
            .into_iter()
            .filter(|id| !visible.contains(id))
            .collect();

        let mut list = div().flex().flex_col().gap_1p5();
        for (idx, &tool) in visible.iter().enumerate() {
            let can_up = idx > 0;
            let can_down = idx + 1 < visible.len();
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-vis", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.muted)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Switch::new(("tb-switch-vis", tool_key))
                                    .checked(true)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.foreground)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new(("tb-up", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_up)
                                    .icon(Icon::empty().path("icons/chevron-up.svg"))
                                    .tooltip(t.tip_move_up)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_up(tool, cx);
                                    })),
                            )
                            .child(
                                Button::new(("tb-down", tool_key))
                                    .xsmall()
                                    .ghost()
                                    .disabled(!can_down)
                                    .icon(Icon::empty().path("icons/chevron-down.svg"))
                                    .tooltip(t.tip_move_down)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.move_toolbar_tool_down(tool, cx);
                                    })),
                            ),
                    ),
            );
        }

        for tool in hidden {
            let tool_key = tool as usize;
            list = list.child(
                div()
                    .id(("tb-row-hid", tool_key))
                    .flex()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .bg(theme.muted)
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2p5()
                            .child(
                                Switch::new(("tb-switch-hid", tool_key))
                                    .checked(false)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_toolbar_tool(tool, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(theme.muted_foreground)
                                    .child(t.toolbar_tool_label(tool)),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(caption_text(t.nav_toolbar_desc, cx))
                    .child(
                        Button::new("tb-reset-default")
                            .small()
                            .outline()
                            .label(t.btn_reset_default)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.reset_toolbar_tools(cx);
                            })),
                    ),
            )
            .child(list)
    }

    fn render_shortcuts_tab(&self, t: &'static Strings, cx: &Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .flex()
            .gap_6()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .pb_0p5()
                            .child(t.shortcuts_capture_group),
                    )
                    .child(shortcut_item(t.sc_ocr, &["O"], cx))
                    .child(shortcut_item(t.sc_pin, &["P"], cx))
                    .child(shortcut_item(t.tip_scroll, &["G"], cx))
                    .child(shortcut_item(t.sc_color, &["C"], cx))
                    .child(shortcut_item(t.sc_copy, &["⌘", "C"], cx))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], cx))
                    .child(shortcut_item(t.sc_tools, &["V/R/E/L/A", "D/H/M/S/N/T"], cx))
                    .child(shortcut_item(t.sc_undo, &["⌘", "Z / ⇧⌘Z"], cx))
                    .child(shortcut_item(t.sc_exit, &["Esc"], cx)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .pb_0p5()
                            .child(t.shortcuts_pin_group),
                    )
                    .child(shortcut_item(t.sc_pin_zoom, &["Scroll / - +"], cx))
                    .child(shortcut_item(t.sc_pin_opacity, &["⌘Scroll / [ ]"], cx))
                    .child(shortcut_item(t.sc_pin_reset, &["0"], cx))
                    .child(shortcut_item(t.sc_save, &["⌘", "S"], cx))
                    .child(shortcut_item(t.sc_pin_menu, &[t.key_right_click], cx))
                    .child(shortcut_item(t.sc_exit, &["Esc"], cx)),
            )
    }
}

impl Focusable for PreferencesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreferencesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rev = self.settings.revision();
        if rev != self.cached_settings_rev {
            self.cached_settings = self.settings.get();
            self.cached_settings_rev = rev;
        }
        let lang = resolve_language(self.cached_settings.language);
        let t = strings(lang);
        let theme = cx.theme();

        // Top macOS toolbar: centered window title + centered icon-above-label tabs.
        let toolbar = div()
            .flex_shrink_0()
            .w_full()
            .bg(theme.title_bar)
            .py_2p5()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(theme.title_bar_border)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.foreground)
                    .child(t.prefs_window_title),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(toolbar_tab(
                        "tab-general",
                        "icons/sliders-horizontal.svg",
                        t.nav_general,
                        self.active_tab == PreferencesTab::General,
                        &self.tab_focus_handles[0],
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::General, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(0, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        "tab-toolbar",
                        "icons/paintbrush.svg",
                        t.nav_toolbar,
                        self.active_tab == PreferencesTab::Toolbar,
                        &self.tab_focus_handles[1],
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Toolbar, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(1, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        "tab-permissions",
                        "icons/shield-check.svg",
                        t.nav_permissions,
                        self.active_tab == PreferencesTab::Permissions,
                        &self.tab_focus_handles[2],
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Permissions, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(2, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    ))
                    .child(toolbar_tab(
                        "tab-shortcuts",
                        "icons/keyboard.svg",
                        t.nav_shortcuts,
                        self.active_tab == PreferencesTab::Shortcuts,
                        &self.tab_focus_handles[3],
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.select_tab(PreferencesTab::Shortcuts, cx);
                        }),
                        cx.listener(|this, event: &KeyDownEvent, window, cx| {
                            if this.navigate_tab_by_key(3, event.keystroke.key.as_str(), window, cx)
                            {
                                cx.stop_propagation();
                            }
                        }),
                    )),
            );

        let tab_content = match self.active_tab {
            PreferencesTab::General => {
                div().child(self.render_general_tab(&self.cached_settings, lang, t, cx))
            }
            PreferencesTab::Toolbar => {
                div().child(self.render_toolbar_tab(&self.cached_settings, t, cx))
            }
            PreferencesTab::Permissions => {
                div().child(self.render_permissions_tab(&self.cached_settings, t, cx))
            }
            PreferencesTab::Shortcuts => div().child(self.render_shortcuts_tab(t, cx)),
        };

        let body = div()
            .id(("prefs-body-scroll", self.active_tab as usize))
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .child(
                div()
                    .w_full()
                    .px_6()
                    .py_4()
                    .flex()
                    .flex_col()
                    .child(tab_content),
            );

        // Minimal macOS-native footer status bar: optional left note + bottom-right version & truth-reflective update status.
        let mut version_status = div()
            .flex()
            .items_center()
            .gap_1p5()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(format!("v{}", env!("CARGO_PKG_VERSION")));
        match &self.update_state {
            UpdateCheckState::Idle
            | UpdateCheckState::Failed(_)
            | UpdateCheckState::InstallFailed(..) => {}
            UpdateCheckState::Downloading(_) => {
                version_status = version_status.child("·").child(t.updates_downloading);
            }
            UpdateCheckState::Installing(_) => {
                version_status = version_status.child("·").child(t.updates_installing);
            }
            UpdateCheckState::Checking => {
                version_status = version_status.child("·").child(t.updates_checking);
            }
            UpdateCheckState::UpToDate => {
                version_status = version_status
                    .child(
                        svg()
                            .path("icons/circle-check.svg")
                            .size_3()
                            .text_color(theme.success),
                    )
                    .child(t.status_up_to_date);
            }
            UpdateCheckState::Available(info) => {
                version_status = version_status.child(
                    div()
                        .text_color(theme.info)
                        .child(fmt_update_available(lang, &info.tag_name)),
                );
            }
        }

        let footer = div()
            .flex_shrink_0()
            .w_full()
            .px_4()
            .py_2()
            .border_t_1()
            .border_color(theme.title_bar_border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.status_note.clone().unwrap_or_default()),
            )
            .child(version_status);

        div()
            .id("captr-preferences-root")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_hidden()
            .bg(theme.background)
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(toolbar)
            .child(body)
            .child(footer)
    }
}

fn format_preset_label(loc: SaveLocation, lang: ResolvedLanguage, t: &'static Strings) -> String {
    match lang {
        ResolvedLanguage::ZhCn => {
            format!("~/{} ({})", loc.home_subdir(), t.save_location_label(loc))
        }
        ResolvedLanguage::En => format!("~/{}", loc.home_subdir()),
    }
}

fn format_save_display(
    current: &AppSettings,
    lang: ResolvedLanguage,
    t: &'static Strings,
) -> String {
    if let Some(custom) = &current.custom_save_dir {
        shorten_home_path(custom)
    } else {
        format_preset_label(current.save_location, lang, t)
    }
}

fn shorten_home_path(raw: &str) -> String {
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

fn caption_text(text: &'static str, cx: &Context<PreferencesView>) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

#[allow(clippy::too_many_arguments)]
fn toolbar_tab(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    focus_handle: &FocusHandle,
    cx: &Context<PreferencesView>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_key_down: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let fg = if active {
        theme.accent_foreground
    } else {
        theme.muted_foreground
    };
    let hover_bg = theme.accent;
    let active_bg = theme.accent;
    let press_bg = theme.secondary_active;
    let ring = theme.ring;
    div()
        .id(id)
        .track_focus(focus_handle)
        .min_w_20()
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(if active {
            active_bg
        } else {
            gpui_kit::transparent_black()
        })
        .hover(move |s| if active { s } else { s.bg(hover_bg) })
        .active(move |s| s.bg(press_bg))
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
        .flex_col()
        .items_center()
        .gap_1()
        .on_key_down(on_key_down)
        .on_click(on_click)
        .child(svg().path(icon_path).size_4().text_color(fg))
        .child(div().text_xs().text_color(fg).child(label))
}

fn form_row(
    label: &'static str,
    colon: &'static str,
    content: impl IntoElement,
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let label_text = if label.is_empty() {
        String::new()
    } else {
        format!("{label}{colon}")
    };
    div()
        .w_full()
        .flex()
        .items_start()
        .gap_3p5()
        .child(
            div()
                .w(rems(8.5))
                .flex_shrink_0()
                .pt_1()
                .flex()
                .justify_end()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(label_text),
        )
        .child(div().flex_1().min_w_0().child(content))
}

fn status_dot_row(
    label: &'static str,
    ok: bool,
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let dot_color = if ok {
        theme.success
    } else {
        theme.muted_foreground.opacity(0.5)
    };
    let text_color = if ok {
        theme.success
    } else {
        theme.muted_foreground
    };
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(div().size_2().rounded_full().bg(dot_color))
        .child(div().text_sm().text_color(text_color).child(label))
}

fn shortcut_item(
    label: &'static str,
    keys: &[&'static str],
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let mut keycaps = div().flex().items_center().gap_1();
    for &key in keys {
        keycaps = keycaps.child(Kbd::label(key));
    }

    div()
        .w_full()
        .py_0p5()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(label),
        )
        .child(keycaps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_disk_persistence_writes_latest_revision_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "captr-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let path = dir.join("settings.conf");
        let store = SharedSettings {
            inner: Arc::new(RwLock::new(AppSettings::default())),
            path: Some(path.clone()),
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
        };

        for idx in 0..12 {
            store.update(|s| {
                s.ui_element_snap = idx % 2 == 0;
                s.theme = if idx == 11 {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                };
            });
        }

        for _ in 0..50 {
            if !store.writer_active.load(Ordering::Acquire) && path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let raw = std::fs::read_to_string(&path).unwrap_or_default();
        let reloaded = AppSettings::from_config_string(&raw);
        assert_eq!(reloaded.theme, ThemePreference::Light);
        assert!(!reloaded.ui_element_snap);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
