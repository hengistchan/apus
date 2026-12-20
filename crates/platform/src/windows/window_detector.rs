//! Windows Z-ordered window enumeration via `EnumWindows` & `DwmGetWindowAttribute`.

use apus_core::window::WindowSnapshot;

use crate::error::PlatformError;
use crate::traits::WindowDetector;

/// Snapshots Z-ordered desktop windows on Windows.
#[derive(Debug, Default)]
pub struct WinWindowDetector;

impl WindowDetector for WinWindowDetector {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows window enumeration (EnumWindows / DWM)",
        ))
    }
}
