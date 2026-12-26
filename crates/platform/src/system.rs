//! Cross-platform host system helpers: memory pressure relief, isolated OCR
//! worker lifecycle, accessibility preferences, Pin recovery, and OS open helpers.

use crate::error::PlatformError;

#[cfg(target_os = "macos")]
use crate::macos;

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
    #[cfg(not(target_os = "macos"))]
    {
        ProcessMemorySnapshot::default()
    }
}

/// Immediately advises the OS allocator to release idle heap pages back to the
/// operating system (macOS `malloc_zone_pressure_relief(NULL, 0)`).
pub fn reclaim_idle_memory() {
    #[cfg(target_os = "macos")]
    macos::reclaim_idle_memory();
}

/// Schedules a debounced [`reclaim_idle_memory`] pass after heavy windows or
/// capture sessions close so Activity Monitor's `phys_footprint` drops promptly.
pub fn schedule_memory_relief() {
    #[cfg(target_os = "macos")]
    macos::schedule_memory_relief();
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
    #[cfg(not(target_os = "macos"))]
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
    #[cfg(not(target_os = "macos"))]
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

/// Returns the local system UTC offset in seconds (e.g. `+28_800` for UTC+8,
/// `-28_800` for UTC-8), accounting for DST at the current instant.
///
/// Returns `0` (UTC) on platforms without a native implementation.
#[must_use]
pub fn local_utc_offset_secs() -> i32 {
    #[cfg(target_os = "macos")]
    {
        macos::local_utc_offset_secs()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}

/// Opens a canonical, validated `https://` URL in the user's default browser.
///
/// Uses [`apus_core::ocr::is_safe_https_url`] so its contract matches
/// `DetectedBarcode::is_url()`, rejecting non-HTTPS schemes, whitespace,
/// control/bidi/zero-width characters, backslashes, userinfo (`@`), and
/// malformed authorities.
pub fn open_url_in_browser(url: &str) -> Result<(), PlatformError> {
    if !apus_core::ocr::is_safe_https_url(url) {
        return Err(PlatformError::Backend(
            "refusing to open non-HTTPS or malformed URL".to_string(),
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
    #[cfg(not(target_os = "macos"))]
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
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        Err(PlatformError::Unimplemented("open file in default app"))
    }
}

/// Sends a best-effort HTTPS POST request with a binary payload (used by
/// anonymous diagnostics transport so `apus-app` never invokes `/usr/bin/curl`
/// directly).
pub fn post_https_bytes(
    url: &str,
    content_type: &str,
    headers: &[(&str, &str)],
    user_agent: &str,
    payload: &[u8],
) {
    if !apus_core::ocr::is_safe_https_url(url) {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut cmd = Command::new("/usr/bin/curl");
        cmd.args([
            "--silent",
            "--show-error",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            "10",
            "-X",
            "POST",
            "-H",
            &format!("Content-Type: {content_type}"),
        ]);
        for &(name, value) in headers {
            cmd.args(["-H", &format!("{name}: {value}")]);
        }
        cmd.args(["-A", user_agent, "--data-binary", "@-", url])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        let Ok(mut child) = cmd.spawn() else {
            return;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(payload);
        }
        let _ = child.wait();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (content_type, headers, user_agent, payload);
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
        assert!(open_url_in_browser("HTTPS://example.com").is_err());
        assert!(open_url_in_browser("https://trusted.com@evil.com").is_err());
        assert!(open_url_in_browser("https://\\evil.com").is_err());
        assert!(open_url_in_browser("https://:80").is_err());
        assert!(open_url_in_browser("https://example.com\0evil").is_err());
        assert!(open_url_in_browser("  https://example.com  ").is_err());
    }

    #[test]
    fn local_utc_offset_secs_returns_plausible_timezone_offset() {
        let offset = local_utc_offset_secs();
        assert!((-14 * 3_600..=14 * 3_600).contains(&offset));
        assert_eq!(offset % 900, 0);
    }
}
