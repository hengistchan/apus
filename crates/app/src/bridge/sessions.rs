//! Cross-window reactive session DTOs owned by [`super::AppBridge`].

use std::sync::{Arc, Mutex};

use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
use apus_core::image::RgbaImageData;
use apus_core::pin::PinState;
use apus_core::recording::RecordingOptions;
use apus_core::window::WindowSnapshot;
use apus_platform::CapturedFrame;

/// Active mode for a capture overlay session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayMode {
    /// Interactive screenshot capture, Smart Snap, annotations, OCR, scroll, and pin.
    #[default]
    Screenshot,
    /// Interactive screen recording region selection and setup.
    Record,
}

/// Frozen per-display snapshot passed into the NSH overlay host.
#[derive(Clone)]
pub struct CaptureSession {
    /// Monotonic session identifier (changes on every fresh capture).
    pub id: u64,
    /// Screenshot vs. Recording region selection mode.
    pub mode: OverlayMode,
    /// Total number of captured displays in this session.
    pub display_count: usize,
    /// Index of the primary display within `frames` (defaults to `0`).
    pub primary_index: usize,
    /// Captured native frames (one slot per active display), drained via
    /// [`Self::take_frame`] when each display's `OverlayController` is created
    /// so `Bgra8` source buffers are released immediately after RGBA swizzle.
    pub frames: Arc<Mutex<Vec<Option<CapturedFrame>>>>,
    /// Z-order window snapshot captured before showing any overlay window.
    pub windows: Arc<WindowSnapshot>,
}

impl CaptureSession {
    /// Wraps captured display frames into a drainable [`CaptureSession`].
    #[must_use]
    pub fn from_frames(
        id: u64,
        mode: OverlayMode,
        frames: Vec<CapturedFrame>,
        windows: Arc<WindowSnapshot>,
    ) -> Self {
        let display_count = frames.len();
        let primary_index = frames
            .iter()
            .position(|f| f.display.is_primary)
            .unwrap_or(0);
        let slots = frames.into_iter().map(Some).collect();
        Self {
            id,
            mode,
            display_count,
            primary_index,
            frames: Arc::new(Mutex::new(slots)),
            windows,
        }
    }

    /// Takes ownership of the captured frame at `idx`, leaving `None` behind so
    /// the original buffer drops as soon as the caller finishes converting it.
    #[must_use]
    pub fn take_frame(&self, idx: usize) -> Option<CapturedFrame> {
        let mut guard = self.frames.lock().ok()?;
        guard.get_mut(idx)?.take()
    }
}

impl PartialEq for CaptureSession {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.mode == other.mode
    }
}

/// State for a single floating Smart Pin window (`WindowKind::Panel`).
#[derive(Clone)]
pub struct PinEntry {
    /// Unique pin identifier used as the NSH window id (`pin-<id>`).
    pub id: u64,
    /// Raw straight RGBA8 image bytes for the pinned screenshot.
    pub rgba: Arc<[u8]>,
    /// Physical pixel dimensions of `rgba`.
    pub pixel_size: PhysicalSize,
    /// Initial logical origin in primary-top-left display coordinates.
    pub origin: LogicalPoint,
    /// Backing display scale factor (`2.0` on Retina, `1.0` on standard DPI).
    pub scale_factor: f64,
    /// Pure-Rust Smart Pin transform / opacity / OCR state.
    pub state: PinState,
}

impl PartialEq for PinEntry {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.pixel_size == other.pixel_size
    }
}

/// Active Scroll Capture session state.
#[derive(Debug, Clone, PartialEq)]
pub struct ScrollSession {
    /// Monotonic session identifier.
    pub id: u64,
    /// Originating display metadata.
    pub display: DisplayInfo,
    /// Selected capture region in display-local logical coordinates.
    pub region: LogicalRect,
    /// Optional frozen crop seeded immediately at t=0 from the overlay frame.
    pub seed_frame: Option<RgbaImageData>,
}

/// Active Screen Recording session state (live HUD or post-recording preview).
#[derive(Debug, Clone, PartialEq)]
pub struct RecordingSession {
    /// Monotonic session identifier.
    pub id: u64,
    /// Originating display metadata.
    pub display: DisplayInfo,
    /// Selected recording region in display-local logical coordinates.
    pub region: LogicalRect,
    /// User-selected recording options (format, codec, FPS, audio, visual effects).
    pub options: RecordingOptions,
    /// Whether the recording is currently active (`true`) or in preview (`false`).
    pub is_recording: bool,
}
