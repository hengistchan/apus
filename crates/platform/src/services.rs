//! Dependency-injected platform service bundle and event-driven OS shell handle.
//!
//! `captr-app` interacts with the host OS exclusively through [`PlatformServices`]
//! and [`ShellEvent`], keeping UI code 100% free of `#[cfg(target_os = ...)]`
//! imports and concrete OS backend types.

use std::sync::Arc;

use captr_core::settings::{Hotkey, ResolvedLanguage};

use crate::error::PlatformError;
use crate::traits::{
    ClipboardProvider, InputActivityMonitor, LaunchAtLoginProvider, OcrEngine, PermissionChecker,
    ScreenCapturer, ScreenRecorder, TextRasterizer, UiElementDetector, WindowDetector,
    WindowOverlayExt,
};

/// High-level events pushed immediately by native OS hotkey and tray callbacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellEvent {
    /// Global capture shortcut or tray "Capture" item triggered.
    Capture,
    /// Global record shortcut or tray "Record Screen" item triggered.
    RecordScreen,
    /// System-wide `Esc` pressed while a capture overlay session is active.
    CancelCapture,
    /// Tray "Preferences" item clicked.
    OpenPreferences,
    /// Tray "Fix Unresponsive Pins" recovery item clicked.
    RecoverUnresponsivePins,
    /// Tray "Check for Updates…" item clicked.
    CheckForUpdates,
    /// Tray "Quit" item clicked.
    Quit,
}

/// Opaque RAII guard that keeps the native tray icon and global hotkeys alive
/// for the lifetime of the application.
pub struct PlatformShellHandle {
    #[cfg(target_os = "macos")]
    _macos_shell: crate::macos::MacShellGuard,
}

/// Dependency-injected bundle of cross-platform OS capability trait objects.
#[derive(Clone)]
pub struct PlatformServices {
    /// Captures frozen display frames at native physical resolution.
    pub capturer: Arc<dyn ScreenCapturer>,
    /// Records selected display regions to hardware-encoded MP4 or animated GIF.
    pub recorder: Arc<dyn ScreenRecorder>,
    /// Snapshots Z-ordered desktop windows into memory.
    pub windows: Arc<dyn WindowDetector>,
    /// Optional UI-element detector (gracefully degrades when unauthorized).
    pub ui_elements: Arc<dyn UiElementDetector>,
    /// Offline OCR engine (e.g. Apple Vision on macOS).
    pub ocr: Arc<dyn OcrEngine>,
    /// Native OS text rasterizer for exporting text annotations.
    pub text_rasterizer: Arc<dyn TextRasterizer>,
    /// System clipboard image & text writer.
    pub clipboard: Arc<dyn ClipboardProvider>,
    /// Native overlay & Smart Pin window configurator.
    pub overlay: Arc<dyn WindowOverlayExt>,
    /// Progressive OS privacy permission checker.
    pub permissions: Arc<dyn PermissionChecker>,
    /// Launch-at-login registration provider (e.g. macOS `SMAppService`).
    pub launch_at_login: Arc<dyn LaunchAtLoginProvider>,
    /// Global click & keystroke monitor for screen recording presentation overlays.
    pub input_monitor: Arc<dyn InputActivityMonitor>,
}

/// Constructs the default [`PlatformServices`] implementation for the current OS.
pub fn default_services() -> Result<PlatformServices, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let capturer = Arc::new(crate::macos::MacScreenCapturer::new());
        let recorder = Arc::new(crate::macos::MacScreenRecorder::new(Arc::clone(&capturer)));
        Ok(PlatformServices {
            capturer,
            recorder,
            windows: Arc::new(crate::macos::MacWindowDetector),
            ui_elements: Arc::new(crate::macos::MacUiElementDetector),
            ocr: Arc::new(crate::macos::MacVisionOcrEngine),
            text_rasterizer: Arc::new(crate::macos::MacTextRasterizer),
            clipboard: Arc::new(crate::macos::MacClipboardProvider),
            overlay: Arc::new(crate::macos::MacWindowOverlayExt),
            permissions: Arc::new(crate::macos::MacPermissionChecker),
            launch_at_login: Arc::new(crate::macos::MacLaunchAtLoginProvider),
            input_monitor: Arc::new(crate::macos::MacInputActivityMonitor),
        })
    }

    #[cfg(not(target_os = "macos"))]
    {
        Err(PlatformError::Unimplemented(
            "platform backend not yet implemented for this OS",
        ))
    }
}

/// Initializes the menu-bar-only app policy, system tray, and event-driven
/// global hotkey listener, pushing [`ShellEvent`]s immediately to `on_event`.
pub fn init_platform_shell(
    initial_hotkey: Hotkey,
    initial_record_hotkey: Hotkey,
    initial_language: ResolvedLanguage,
    on_event: impl Fn(ShellEvent) + Send + Sync + 'static,
) -> Result<PlatformShellHandle, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        let _macos_shell = crate::macos::init_macos_shell(
            initial_hotkey,
            initial_record_hotkey,
            initial_language,
            Arc::new(on_event),
        )?;
        Ok(PlatformShellHandle { _macos_shell })
    }

    #[cfg(not(target_os = "macos"))]
    {
        let _ = (
            initial_hotkey,
            initial_record_hotkey,
            initial_language,
            on_event,
        );
        Err(PlatformError::Unimplemented(
            "platform shell not yet implemented for this OS",
        ))
    }
}

/// Returns the host machine's preferred UI locale (e.g. `"zh-Hans-CN"` or
/// `"en-US"`).
///
/// On macOS, queries `NSLocale::preferredLanguages` so `.app` bundles launched
/// from Finder/Spotlight accurately detect the system language even when shell
/// `LANG`/`LC_ALL` variables are unset.
#[must_use]
pub fn system_locale() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(locale) = crate::macos::preferred_system_locale() {
            return Some(locale);
        }
    }
    std::env::var("LC_ALL")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("LANG").ok().filter(|s| !s.is_empty()))
}

/// Returns `true` if the host OS appearance is currently set to Dark mode.
#[must_use]
pub fn system_prefers_dark_mode() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::macos::system_prefers_dark_mode()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}
