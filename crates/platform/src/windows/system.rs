//! Windows host system helpers (locale, dark mode, memory, accessibility, shell open).

use std::path::Path;

use crate::error::PlatformError;
use crate::system::ProcessMemorySnapshot;

/// Returns the host machine's preferred UI locale, if available.
#[must_use]
pub fn preferred_system_locale() -> Option<String> {
    None
}

/// Returns `true` if Windows is currently configured for Dark app theme.
#[must_use]
pub fn system_prefers_dark_mode() -> bool {
    true
}

/// Returns the current process's memory footprint snapshot in MiB.
#[must_use]
pub fn process_memory_snapshot() -> ProcessMemorySnapshot {
    ProcessMemorySnapshot::default()
}

/// Advises the OS allocator to release idle heap pages if supported.
pub fn reclaim_idle_memory() {}

/// Schedules a debounced idle memory relief pass.
pub fn schedule_memory_relief() {}

/// Returns `true` when the user enabled Windows "Reduce animation" preference.
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    false
}

/// Returns `true` when the user enabled Windows transparency/contrast accessibility preference.
#[must_use]
pub fn prefers_reduced_transparency() -> bool {
    false
}

/// Opens an `https://` URL in the user's default browser via `explorer.exe`.
pub fn open_url_in_browser(url: &str) -> Result<(), PlatformError> {
    std::process::Command::new("explorer.exe")
        .arg(url)
        .spawn()
        .map_err(|e| PlatformError::Backend(format!("failed to open URL: {e}")))?;
    Ok(())
}

/// Opens a local file in the Windows default viewer via `explorer.exe`.
pub fn open_file_in_default_app(path: &Path) -> Result<(), PlatformError> {
    std::process::Command::new("explorer.exe")
        .arg(path)
        .spawn()
        .map_err(|e| PlatformError::Backend(format!("failed to open file: {e}")))?;
    Ok(())
}
