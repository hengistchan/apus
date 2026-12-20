//! Windows screen recorder backend (`Windows.Graphics.Capture` + Media Foundation).

use std::path::PathBuf;

use crate::error::PlatformError;
use crate::traits::{ActiveRecording, RecordingRequest, ScreenRecorder};

/// Handle to an active Windows screen recording session.
#[derive(Debug)]
pub struct WinActiveRecording;

impl ActiveRecording for WinActiveRecording {
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows screen recording stop",
        ))
    }

    fn cancel(self: Box<Self>) {}
}

/// Starts MP4 or animated GIF screen recordings on Windows.
#[derive(Debug, Default)]
pub struct WinScreenRecorder;

impl WinScreenRecorder {
    /// Creates a new [`WinScreenRecorder`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ScreenRecorder for WinScreenRecorder {
    fn start_recording(
        &self,
        _request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows screen recording (Media Foundation / WGC)",
        ))
    }
}
