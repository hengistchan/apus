//! Windows screen capture backend (`Windows.Graphics.Capture` / DXGI / GDI).

use std::time::Duration;

use apus_core::coords::{DisplayInfo, PhysicalRect};
use apus_core::image::RgbaImageData;
use apus_core::settings::CaptureColorProfile;

use crate::error::PlatformError;
use crate::traits::{CapturedFrame, RegionFrameStream, ScreenCapturer};

/// Push-based live frame stream for a cropped Windows display region.
#[derive(Debug)]
pub struct WinRegionFrameStream;

impl RegionFrameStream for WinRegionFrameStream {
    fn recv_timeout(&self, _timeout: Duration) -> Option<RgbaImageData> {
        None
    }

    fn stop(&self) {}
}

/// Captures frozen display frames on Windows at native physical resolution.
#[derive(Debug, Default)]
pub struct WinScreenCapturer;

impl WinScreenCapturer {
    /// Creates a new [`WinScreenCapturer`].
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl ScreenCapturer for WinScreenCapturer {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows display enumeration (EnumDisplayMonitors)",
        ))
    }

    fn set_color_profile(&self, _profile: CaptureColorProfile) {}

    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows screen capture (Windows.Graphics.Capture / DXGI)",
        ))
    }

    fn start_region_stream(
        &self,
        _display_id: u32,
        _phys_rect: PhysicalRect,
        _exclude_pid: Option<i32>,
    ) -> Result<Box<dyn RegionFrameStream>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows region frame streaming",
        ))
    }
}
