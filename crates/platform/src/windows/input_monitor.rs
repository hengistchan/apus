//! Windows global input monitor (`SetWindowsHookExW` `WH_MOUSE_LL` / `WH_KEYBOARD_LL`).

use std::sync::Arc;

use crate::error::PlatformError;
use crate::traits::{InputActivityEvent, InputActivityMonitor, InputMonitorGuard};

/// Monitors global mouse clicks and keystrokes on Windows during recording.
#[derive(Debug, Default)]
pub struct WinInputActivityMonitor;

impl InputActivityMonitor for WinInputActivityMonitor {
    fn start(
        &self,
        _capture_clicks: bool,
        _capture_keys: bool,
        _on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows global input monitor (SetWindowsHookExW)",
        ))
    }
}
