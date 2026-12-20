//! Windows "Launch at Login" provider (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`).

use crate::error::PlatformError;
use crate::traits::LaunchAtLoginProvider;

/// Manages Windows autostart registration in the current user registry hive.
#[derive(Debug, Default)]
pub struct WinLaunchAtLoginProvider;

impl LaunchAtLoginProvider for WinLaunchAtLoginProvider {
    fn is_enabled(&self) -> bool {
        false
    }

    fn set_enabled(&self, _enabled: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows launch at login (HKCU Run registry)",
        ))
    }
}
