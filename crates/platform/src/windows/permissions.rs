//! Windows permission status & prompts.

use crate::error::PlatformError;
use crate::traits::{PermissionChecker, PermissionStatus};

/// Queries Windows privacy permissions (desktop capture & UIA are generally
/// granted without macOS-style TCC prompts).
#[derive(Debug, Default)]
pub struct WinPermissionChecker;

impl PermissionChecker for WinPermissionChecker {
    fn screen_recording_status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }

    fn request_screen_recording(&self) -> Result<(), PlatformError> {
        Ok(())
    }

    fn accessibility_status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }

    fn request_accessibility(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}
