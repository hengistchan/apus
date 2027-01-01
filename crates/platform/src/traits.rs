//! Cross-platform OS capability traits and DTOs.

use std::path::PathBuf;
use std::sync::Arc;

use apus_core::annotation::AnnotationShape;
use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use apus_core::image::{PixelFormat, RgbaImageData, crop_to_rgba, swap_red_blue_in_place};
use apus_core::recording::RecordingOptions;
use apus_core::settings::CaptureColorProfile;
use apus_core::window::WindowSnapshot;

use crate::error::PlatformError;

/// A frozen lossless 32-bit frame captured from a single physical display.
#[derive(Debug, Clone)]
pub struct CapturedFrame {
    /// Display that produced this frame.
    pub display: DisplayInfo,
    /// Native physical dimensions of the pixel buffer.
    pub size: PhysicalSize,
    /// Native pixel byte order (`Bgra8` on macOS for zero-copy Metal upload).
    pub format: PixelFormat,
    /// Color profile of the captured pixel values (`Srgb` or `DisplayP3`).
    pub color_profile: CaptureColorProfile,
    /// Tightly packed 32-bit pixel data (`size.width * size.height * 4` bytes).
    pub pixels: Arc<[u8]>,
}

impl CapturedFrame {
    /// Creates a [`CapturedFrame`] from tightly packed RGBA8 pixels.
    #[must_use]
    pub fn from_rgba(display: DisplayInfo, size: PhysicalSize, rgba: Vec<u8>) -> Self {
        Self {
            display,
            size,
            format: PixelFormat::Rgba8,
            color_profile: CaptureColorProfile::Srgb,
            pixels: Arc::from(rgba),
        }
    }

    /// Creates a [`CapturedFrame`] from tightly packed BGRA8 pixels.
    #[must_use]
    pub fn from_bgra(display: DisplayInfo, size: PhysicalSize, bgra: Vec<u8>) -> Self {
        Self {
            display,
            size,
            format: PixelFormat::Bgra8,
            color_profile: CaptureColorProfile::Srgb,
            pixels: Arc::from(bgra),
        }
    }

    /// Tags this frame with an explicit [`CaptureColorProfile`].
    #[must_use]
    pub const fn with_color_profile(mut self, color_profile: CaptureColorProfile) -> Self {
        self.color_profile = color_profile;
        self
    }

    /// Consumes this frame and returns tightly packed BGRA8 pixels without
    /// allocating a second buffer when uniquely owned (in-place lossless
    /// channel swap when `Rgba8`).
    #[must_use]
    pub fn into_bgra(self) -> Vec<u8> {
        let mut vec = self.pixels.to_vec();
        if self.format == PixelFormat::Rgba8 {
            swap_red_blue_in_place(&mut vec);
        }
        vec
    }
}

/// Push-based live frame stream for a cropped display region (used by Scroll Capture).
pub trait RegionFrameStream: Send {
    /// Blocks up to `timeout` waiting for the next newly captured RGBA8 frame,
    /// returning `None` on timeout or after the stream has stopped.
    fn recv_timeout(&self, timeout: std::time::Duration) -> Option<RgbaImageData>;

    /// Returns `true` after the underlying capture stream has stopped or failed.
    fn is_stopped(&self) -> bool {
        false
    }

    /// Stops the underlying OS capture stream and releases system resources.
    fn stop(&self);
}

/// Captures frozen display frames at each display's native physical resolution.
pub trait ScreenCapturer: Send + Sync {
    /// Enumerates all currently active displays in top-left logical coordinates.
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError>;

    /// Optionally warms up OS capture metadata (e.g. `SCShareableContent` on
    /// macOS) on a background thread after startup so the first capture is fast.
    fn prewarm(&self) {}

    /// Configures the preferred capture color profile (`Srgb` vs `DisplayP3`).
    fn set_color_profile(&self, _profile: CaptureColorProfile) {}

    /// Captures all active displays synchronously or via blocking bridge before
    /// overlay windows are displayed.
    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError>;

    /// Captures a single display's live region cropped to `phys_rect` in RGBA8.
    ///
    /// Used by Scroll Capture as a single-shot fallback when streaming is unavailable.
    fn capture_display_region(
        &self,
        display_id: u32,
        phys_rect: PhysicalRect,
    ) -> Result<RgbaImageData, PlatformError> {
        let frames = self.capture_all_displays()?;
        let frame = frames
            .into_iter()
            .find(|f| f.display.id == display_id)
            .ok_or_else(|| PlatformError::Backend(format!("display {display_id} not found")))?;
        crop_to_rgba(&frame.pixels, frame.size, frame.format, phys_rect)
            .ok_or_else(|| PlatformError::Backend("scroll capture region was empty".to_string()))
    }

    /// Starts a push-based live frame stream (e.g. `SCStream` on macOS 15+)
    /// scoped to `phys_rect` on `display_id`, optionally excluding windows owned
    /// by `exclude_pid` (such as Apus's own Scroll HUD and guide border).
    fn start_region_stream(
        &self,
        _display_id: u32,
        _phys_rect: PhysicalRect,
        _exclude_pid: Option<i32>,
    ) -> Result<Box<dyn RegionFrameStream>, PlatformError> {
        Err(PlatformError::Unimplemented("region streaming"))
    }
}

/// Parameters for starting a screen recording session (MP4 or GIF).
#[derive(Debug, Clone)]
pub struct RecordingRequest {
    /// Target display identifier.
    pub display_id: u32,
    /// Display-local physical pixel region to record.
    pub phys_rect: PhysicalRect,
    /// Backing scale factor of the target display.
    pub scale_factor: f64,
    /// Output format (MP4 / GIF), FPS, audio toggles, and cursor visibility.
    pub options: RecordingOptions,
    /// Destination file path (`.mp4` or `.gif`).
    pub output_path: PathBuf,
    /// Optional PID whose windows (e.g. Apus's Recording HUD & border) should
    /// be excluded from the recording.
    pub exclude_pid: Option<i32>,
}

/// Handle to an active in-progress screen recording session.
pub trait ActiveRecording: Send {
    /// Stops recording, flushes the output file to disk, and returns its path.
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError>;

    /// Stops recording, flushes any salvaged output file to disk, and returns
    /// `(path, warning)` where `warning` describes a non-fatal mid-recording
    /// stream interruption (if one occurred).
    fn stop_with_warning(self: Box<Self>) -> Result<(PathBuf, Option<String>), PlatformError> {
        self.stop().map(|path| (path, None))
    }

    /// Stops recording and deletes any partial output file.
    fn cancel(self: Box<Self>);

    /// Pauses capturing new frames and audio into this recording session.
    ///
    /// Implementations should shift post-resume sample timestamps so paused
    /// intervals do not introduce frozen gaps or A/V drift in the output file.
    fn pause(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented("recording pause"))
    }

    /// Resumes a paused recording session.
    fn resume(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented("recording resume"))
    }

    /// Returns `true` if this recording session is currently paused.
    fn is_paused(&self) -> bool {
        false
    }

    /// Returns the most recent normalized microphone input level in `[0.0, 1.0]`.
    ///
    /// Returns `0.0` when microphone capture is disabled or unsupported.
    fn mic_level(&self) -> f32 {
        0.0
    }
}

/// Starts hardware-accelerated MP4 or animated GIF screen recordings.
pub trait ScreenRecorder: Send + Sync {
    /// Starts recording the requested display region and returns an active session handle.
    fn start_recording(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError>;
}

/// Snapshots Z-ordered desktop window geometry at capture trigger time.
pub trait WindowDetector: Send + Sync {
    /// Returns a front-to-back snapshot of visible desktop windows.
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError>;
}

/// Optional UI-element detector (e.g. `AXUIElement` on macOS) for fine-grained
/// Smart Snap when Accessibility permission is granted.
pub trait UiElementDetector: Send + Sync {
    /// Returns the bounding rectangle of the UI control under `global_point`
    /// within `target_pid`'s window hierarchy, or `None` if unavailable,
    /// permission is not granted, or `target_pid` is `None`.
    fn hit_test_element(
        &self,
        global_point: LogicalPoint,
        target_pid: Option<i32>,
    ) -> Result<Option<LogicalRect>, PlatformError>;
}

/// A recognized line or block of text returned by [`OcrEngine`].
#[derive(Debug, Clone, PartialEq)]
pub struct OcrBlock {
    /// Recognized text content.
    pub text: String,
    /// Normalized bounding box in `[0.0, 1.0]` relative to the cropped image
    /// (top-left origin, Y downward).
    pub normalized_bounds: LogicalRect,
    /// Recognition confidence score in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// A QR code or barcode detected by [`OcrEngine::detect_barcodes_rgba`].
#[derive(Debug, Clone, PartialEq)]
pub struct BarcodeDetection {
    /// Decoded UTF-8 payload string.
    pub payload: String,
    /// Symbology identifier (e.g. `"QR"`, `"EAN13"`, `"Code128"`).
    pub kind: String,
    /// Normalized bounding box in `[0.0, 1.0]` relative to the cropped image
    /// (top-left origin, Y downward).
    pub normalized_bounds: LogicalRect,
}

/// Combined outcome of running text recognition and QR/barcode detection on a
/// single RGBA8 buffer.
pub type CombinedOcrResult = (
    Result<Vec<OcrBlock>, PlatformError>,
    Result<Vec<BarcodeDetection>, PlatformError>,
);

/// Offline OCR engine (e.g. Apple Vision `VNRecognizeTextRequest` on macOS).
pub trait OcrEngine: Send + Sync {
    /// Recognizes text in an RGBA8 image buffer.
    fn recognize_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError>;

    /// Detects QR codes and barcodes in an RGBA8 image buffer.
    fn detect_barcodes_rgba(
        &self,
        _rgba: &[u8],
        _size: PhysicalSize,
    ) -> Result<Vec<BarcodeDetection>, PlatformError> {
        Ok(Vec::new())
    }

    /// Recognizes text and detects QR/barcodes in a single pass over `rgba`.
    ///
    /// Backends override this to transmit `rgba` once over worker IPC and share
    /// image decoding / neural feature pyramids across both requests.
    fn recognize_and_detect_barcodes_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> CombinedOcrResult {
        (
            self.recognize_rgba(rgba, size),
            self.detect_barcodes_rgba(rgba, size),
        )
    }

    /// Optionally prewarms neural OCR models/lexicons in the background at
    /// app startup so the first user OCR request avoids cold-start latency.
    fn prewarm(&self) {}
}

/// Native OS text rasterizer for compositing [`AnnotationShape::Text`] into
/// exported physical-pixel RGBA8 images (with full Unicode / CJK / Emoji support).
pub trait TextRasterizer: Send + Sync {
    /// Composites all [`AnnotationShape::Text`] entries in `annotations` onto `image`.
    fn composite_text_annotations(
        &self,
        image: &mut RgbaImageData,
        selection_origin: LogicalPoint,
        scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<(), PlatformError>;
}

/// RGBA clipboard image plus optional backing scale from DPI metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipboardImage {
    /// Native pixel dimensions of [`Self::rgba`].
    pub size: PhysicalSize,
    /// Tightly packed RGBA8 pixels.
    pub rgba: Vec<u8>,
    /// Backing scale from PNG `pHYs` or TIFF point size, if the payload
    /// carries DPI metadata (`2.0` for a Retina screenshot).
    pub scale_factor: Option<f64>,
}

/// Writes captured images and recognized text to the OS clipboard.
pub trait ClipboardProvider: Send + Sync {
    /// Copies an RGBA8 image to the system clipboard.
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError>;

    /// Copies an RGBA8 image to the system clipboard with `pHYs` DPI metadata
    /// matching `scale_factor` (e.g. 144 DPI at `2.0` Retina).
    fn write_image_rgba_with_scale(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
        _scale_factor: f64,
    ) -> Result<(), PlatformError> {
        self.write_image_rgba(rgba, size)
    }

    /// Copies an RGBA8 image to the system clipboard with `pHYs` DPI metadata
    /// and an explicit [`CaptureColorProfile`] (`sRGB` or `Display P3` ICC).
    fn write_image_rgba_with_profile(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
        scale_factor: f64,
        _color_profile: CaptureColorProfile,
    ) -> Result<(), PlatformError> {
        self.write_image_rgba_with_scale(rgba, size, scale_factor)
    }

    /// Copies UTF-8 plain text to the system clipboard.
    fn write_text(&self, text: &str) -> Result<(), PlatformError>;

    /// Copies a local file URL (e.g. recorded `.mp4` or `.gif`) to the OS
    /// clipboard so it can be pasted directly into Finder, chat apps, or PRs.
    fn write_file_url(&self, _path: &std::path::Path) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented("clipboard file URL"))
    }

    /// Reads an RGBA8 image from the system clipboard, if one is present.
    fn read_image_rgba(&self) -> Result<Option<(PhysicalSize, Vec<u8>)>, PlatformError> {
        Err(PlatformError::Unimplemented("clipboard image read"))
    }

    /// Reads a clipboard image together with optional DPI / backing-scale
    /// metadata. Default implementation wraps [`Self::read_image_rgba`].
    fn read_clipboard_image(&self) -> Result<Option<ClipboardImage>, PlatformError> {
        Ok(self.read_image_rgba()?.map(|(size, rgba)| ClipboardImage {
            size,
            rgba,
            scale_factor: None,
        }))
    }

    /// Reads UTF-8 plain text from the system clipboard, if present.
    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        Err(PlatformError::Unimplemented("clipboard text read"))
    }
}

/// Current authorization status for a progressive OS permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionStatus {
    /// Permission is granted.
    Granted,
    /// Permission is not granted yet or was denied.
    Denied,
}

/// Queries and requests OS privacy permissions progressively.
pub trait PermissionChecker: Send + Sync {
    /// Checks Screen Recording permission without blocking.
    fn screen_recording_status(&self) -> PermissionStatus;

    /// Requests Screen Recording permission (or guides user to System Settings).
    fn request_screen_recording(&self) -> Result<(), PlatformError>;

    /// Checks Accessibility permission (`AXUIElement`) **without** prompting.
    fn accessibility_status(&self) -> PermissionStatus;

    /// Explicitly prompts for Accessibility permission (called only when the
    /// user enables UI-element Smart Snap in Preferences).
    fn request_accessibility(&self) -> Result<(), PlatformError>;

    /// Clears this app's stale Screen Recording, Accessibility, and Microphone
    /// grants so the system prompts again. Needed when a switch of code-signing
    /// identity left an orphaned "enabled" entry that no longer matches the
    /// running binary.
    fn reset_permission_records(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented("permission reset"))
    }

    /// Checks Microphone permission without prompting.
    fn microphone_status(&self) -> PermissionStatus {
        PermissionStatus::Denied
    }

    /// Explicitly prompts for Microphone permission (called only when the user
    /// toggles Microphone recording ON).
    ///
    /// On first prompt this may block waiting for the user's response in the
    /// system authorization sheet, so callers should invoke it off the UI
    /// thread. Returns `Ok(())` if granted, or `Err(PlatformError::PermissionDenied)`
    /// if denied or restricted.
    fn request_microphone(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

/// Manages OS "Launch at Login" registration (e.g. macOS `SMAppService`).
pub trait LaunchAtLoginProvider: Send + Sync {
    /// Returns `true` if Apus is currently registered to launch at login.
    fn is_enabled(&self) -> bool;

    /// Enables or disables Launch at Login registration.
    fn set_enabled(&self, enabled: bool) -> Result<(), PlatformError>;
}

/// Global user input event emitted while a screen recording presentation
/// overlay (click highlight ripples / Keystroke HUD) is active.
#[derive(Debug, Clone)]
pub enum InputActivityEvent {
    /// Global mouse button press in top-left global logical screen coordinates.
    MouseDown {
        /// Global X coordinate in logical points (top-left origin).
        global_x: f64,
        /// Global Y coordinate in logical points (top-left origin).
        global_y: f64,
        /// `true` for secondary (right) click.
        is_right: bool,
    },
    /// Global key press formatted for HUD display (e.g. `"⌘C"`, `"Space"`, `"↩"`).
    KeyDown {
        /// Display-ready key/shortcut badge text.
        label: String,
    },
}

/// Opaque RAII guard that stops global input monitoring when dropped.
pub trait InputMonitorGuard: Send {}

/// Monitors global mouse clicks and keystrokes during screen recording.
pub trait InputActivityMonitor: Send + Sync {
    /// Starts monitoring the requested input classes, invoking `on_event` on
    /// each event until the returned guard is dropped.
    fn start(
        &self,
        capture_clicks: bool,
        capture_keys: bool,
        on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError>;
}

/// Hardware-accelerated image filter backend for blur and mosaic annotations
/// (e.g. macOS Core Image `CIGaussianBlur` / `CIPixellate` on Metal).
pub trait ImageFilterBackend: Send + Sync {
    /// Applies all blur/mosaic annotations (`BlurRect`, `BlurBrush`, `Mosaic`,
    /// `MosaicBrush`) onto `image` in-place.
    ///
    /// Returns `Ok(true)` if the GPU backend rendered the filters, or `Ok(false)`
    /// when there were no blur/mosaic shapes or the caller should fall back to
    /// `apus_core::annotation::composite_annotations` on CPU.
    fn apply_blur_mosaic(
        &self,
        image: &mut RgbaImageData,
        format: apus_core::image::PixelFormat,
        selection_origin: LogicalPoint,
        scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<bool, PlatformError>;
}
