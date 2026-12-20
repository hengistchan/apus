//! Dependency-injected platform service bundle.
//!
//! `apus-app` interacts with the host OS exclusively through [`PlatformServices`]
//! and top-level capability helpers, keeping UI code free of concrete OS backend
//! types.

use std::sync::Arc;

use crate::error::PlatformError;
use crate::traits::{
    ClipboardProvider, InputActivityMonitor, LaunchAtLoginProvider, OcrEngine, PermissionChecker,
    ScreenCapturer, ScreenRecorder, TextRasterizer, UiElementDetector, WindowDetector,
};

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
        crate::macos::warm_accessibility_preferences();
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
            permissions: Arc::new(crate::macos::MacPermissionChecker),
            launch_at_login: Arc::new(crate::macos::MacLaunchAtLoginProvider),
            input_monitor: Arc::new(crate::macos::MacInputActivityMonitor),
        })
    }

    #[cfg(target_os = "windows")]
    {
        Ok(PlatformServices {
            capturer: Arc::new(crate::windows::WinScreenCapturer::new()),
            recorder: Arc::new(crate::windows::WinScreenRecorder::new()),
            windows: Arc::new(crate::windows::WinWindowDetector),
            ui_elements: Arc::new(crate::windows::WinUiElementDetector),
            ocr: Arc::new(crate::windows::WinOcrEngine),
            text_rasterizer: Arc::new(crate::windows::WinTextRasterizer),
            clipboard: Arc::new(crate::windows::WinClipboardProvider),
            permissions: Arc::new(crate::windows::WinPermissionChecker),
            launch_at_login: Arc::new(crate::windows::WinLaunchAtLoginProvider),
            input_monitor: Arc::new(crate::windows::WinInputActivityMonitor),
        })
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err(PlatformError::Unimplemented(
            "platform backend not yet implemented for this OS",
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
    #[cfg(target_os = "windows")]
    {
        if let Some(locale) = crate::windows::system::preferred_system_locale() {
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
    #[cfg(target_os = "windows")]
    {
        crate::windows::system::system_prefers_dark_mode()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        true
    }
}
