//! Windows UI Automation (`IUIAutomation`) element detector for fine-grained Smart Snap.

use apus_core::coords::{LogicalPoint, LogicalRect};

use crate::error::PlatformError;
use crate::traits::UiElementDetector;

/// Detects UI elements under the cursor via Windows UI Automation.
#[derive(Debug, Default)]
pub struct WinUiElementDetector;

impl UiElementDetector for WinUiElementDetector {
    fn hit_test_element(
        &self,
        _global_point: LogicalPoint,
        _target_pid: Option<i32>,
    ) -> Result<Option<LogicalRect>, PlatformError> {
        // Requires Windows runtime verification with IUIAutomation::ElementFromPoint.
        Ok(None)
    }
}
