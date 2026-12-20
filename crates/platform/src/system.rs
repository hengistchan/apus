//! Cross-platform host system helpers: memory pressure relief, isolated OCR
//! worker lifecycle, accessibility preferences, Pin recovery, and OS open helpers.

use crate::error::PlatformError;

#[cfg(target_os = "macos")]
use crate::macos;
#[cfg(target_os = "windows")]
use crate::windows;

/// Window title applied to the Screen Recording presentation effects overlay
/// (click highlight ripples + Keystroke HUD) so `ScreenCaptureKit` includes it
/// in recorded video while still excluding all other Apus windows.
pub const RECORDING_EFFECTS_WINDOW_TITLE: &str = "ApusRecordingEffects";

/// Snapshot of the current process's memory footprint in MiB.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemorySnapshot {
    /// Physical memory footprint (`phys_footprint` on macOS, matching Activity Monitor).
    pub phys_footprint_mb: f64,
    /// Resident set size (`RSS`).
    pub resident_mb: f64,
}

/// Returns the current process's memory footprint snapshot in MiB.
#[must_use]
pub fn process_memory_snapshot() -> ProcessMemorySnapshot {
    #[cfg(target_os = "macos")]
    {
        let s = macos::memory::process_memory_snapshot();
        ProcessMemorySnapshot {
            phys_footprint_mb: s.phys_footprint_mb,
            resident_mb: s.resident_mb,
        }
    }
    #[cfg(target_os = "windows")]
    {
        windows::system::process_memory_snapshot()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        ProcessMemorySnapshot::default()
    }
}

/// Immediately advises the OS allocator to release idle heap pages back to the
/// operating system (macOS `malloc_zone_pressure_relief(NULL, 0)`).
pub fn reclaim_idle_memory() {
    #[cfg(target_os = "macos")]
    macos::reclaim_idle_memory();
    #[cfg(target_os = "windows")]
    windows::system::reclaim_idle_memory();
}

/// Schedules a debounced [`reclaim_idle_memory`] pass after heavy windows or
/// capture sessions close so Activity Monitor's `phys_footprint` drops promptly.
pub fn schedule_memory_relief() {
    #[cfg(target_os = "macos")]
    macos::schedule_memory_relief();
    #[cfg(target_os = "windows")]
    windows::system::schedule_memory_relief();
}

/// Enables routing Apple Vision OCR into an isolated `--vision-worker`
/// subprocess that auto-exits after 25s of inactivity.
pub fn enable_vision_worker_subprocess() {
    #[cfg(target_os = "macos")]
    macos::enable_vision_worker_subprocess();
}

/// Gracefully shuts down any running `--vision-worker` OCR subprocess.
pub fn shutdown_vision_worker() {
    #[cfg(target_os = "macos")]
    macos::shutdown_vision_worker();
}

/// Runs the isolated `--vision-worker` OCR subprocess loop until idle timeout
/// or parent pipe EOF.
pub fn run_vision_worker() -> std::process::ExitCode {
    #[cfg(target_os = "macos")]
    {
        macos::run_vision_worker_loop()
    }
    #[cfg(not(target_os = "macos"))]
    {
        std::process::ExitCode::FAILURE
    }
}

/// Returns `true` when the user enabled the system "Reduce motion" preference.
///
/// Safe and cheap to call from any thread (including NSH's engine thread).
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::prefers_reduced_motion()
    }
    #[cfg(target_os = "windows")]
    {
        windows::system::prefers_reduced_motion()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Returns `true` when the user enabled the system "Reduce transparency" or
/// "Increase contrast" accessibility preference.
///
/// Safe and cheap to call from any thread (including NSH's engine thread).
#[must_use]
pub fn prefers_reduced_transparency() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::prefers_reduced_transparency()
    }
    #[cfg(target_os = "windows")]
    {
        windows::system::prefers_reduced_transparency()
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        false
    }
}

/// Inspects on-screen OS windows for a stuck `WindowManager`
/// `"Gesture Blocking Overlay"` intersecting any live Smart Pin bounds.
#[must_use]
pub fn probe_stuck_pin_overlay(pin_bounds: &[apus_core::coords::LogicalRect]) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::probe_stuck_pin_overlay(pin_bounds)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pin_bounds;
        false
    }
}

/// User-initiated recovery action for unresponsive Smart Pins: restarts macOS
/// `WindowManager` (`launchd` relaunches it immediately without affecting open
/// app windows). Never invoked automatically.
pub fn recover_unresponsive_pins() -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recover_unresponsive_pins()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

/// Opens an `https://` URL in the user's default browser.
///
/// Rejects non-HTTPS schemes (such as `file://` or `javascript:`) so untrusted
/// remote metadata can never invoke local files or handlers.
pub fn open_url_in_browser(url: &str) -> Result<(), PlatformError> {
    if !url.starts_with("https://") {
        return Err(PlatformError::Backend(
            "refusing to open non-HTTPS URL".to_string(),
        ));
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(url)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open URL: {e}")))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        windows::system::open_url_in_browser(url)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        Err(PlatformError::Unimplemented("open URL in browser"))
    }
}

/// Opens a recorded file in the OS default viewer (e.g. QuickTime / Preview on macOS).
pub fn open_file_in_default_app(path: &std::path::Path) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(path)
            .spawn()
            .map_err(|e| PlatformError::Backend(format!("failed to open file: {e}")))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        windows::system::open_file_in_default_app(path)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = path;
        Err(PlatformError::Unimplemented("open file in default app"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_url_rejects_non_https_schemes() {
        assert!(open_url_in_browser("file:///etc/passwd").is_err());
        assert!(open_url_in_browser("http://example.com").is_err());
        assert!(open_url_in_browser("javascript:alert(1)").is_err());
    }
}
