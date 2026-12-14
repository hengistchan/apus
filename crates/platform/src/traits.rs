//! Cross-platform OS capability traits and DTOs.

use std::path::PathBuf;
use std::sync::Arc;

use captr_core::annotation::AnnotationShape;
use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use captr_core::image::{PixelFormat, RgbaImageData, crop_to_rgba, swap_red_blue_in_place};
use captr_core::recording::RecordingOptions;
use captr_core::settings::{Hotkey, ResolvedLanguage, ThemePreference};
use captr_core::window::WindowSnapshot;
use raw_window_handle::RawWindowHandle;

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
    /// Tightly packed 32-bit pixel data (`size.width * size.height * 4` bytes).
    pub pixels: Vec<u8>,
}

impl CapturedFrame {
    /// Creates a [`CapturedFrame`] from tightly packed RGBA8 pixels.
    #[must_use]
    pub fn from_rgba(display: DisplayInfo, size: PhysicalSize, rgba: Vec<u8>) -> Self {
        Self {
            display,
            size,
            format: PixelFormat::Rgba8,
            pixels: rgba,
        }
    }

    /// Creates a [`CapturedFrame`] from tightly packed BGRA8 pixels.
    #[must_use]
    pub fn from_bgra(display: DisplayInfo, size: PhysicalSize, bgra: Vec<u8>) -> Self {
        Self {
            display,
            size,
            format: PixelFormat::Bgra8,
            pixels: bgra,
        }
    }

    /// Consumes this frame and returns tightly packed BGRA8 pixels without
    /// allocating a second buffer (zero-copy when already `Bgra8`, in-place
    /// lossless channel swap when `Rgba8`).
    #[must_use]
    pub fn into_bgra(mut self) -> Vec<u8> {
        if self.format == PixelFormat::Rgba8 {
            swap_red_blue_in_place(&mut self.pixels);
        }
        self.pixels
    }
}

/// Push-based live frame stream for a cropped display region (used by Scroll Capture).
pub trait RegionFrameStream: Send {
    /// Blocks up to `timeout` waiting for the next newly captured RGBA8 frame,
    /// returning `None` on timeout or after the stream has stopped.
    fn recv_timeout(&self, timeout: std::time::Duration) -> Option<RgbaImageData>;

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
    /// by `exclude_pid` (such as Captr's own Scroll HUD and guide border).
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
    /// Optional PID whose windows (e.g. Captr's Recording HUD & border) should
    /// be excluded from the recording.
    pub exclude_pid: Option<i32>,
}

/// A single decoded RGBA8 preview frame with display duration for the
/// post-recording preview player.
#[derive(Debug, Clone)]
pub struct PreviewFrame {
    /// Physical pixel dimensions of this preview frame.
    pub size: PhysicalSize,
    /// Tightly packed RGBA8 pixel data.
    pub rgba: Vec<u8>,
    /// How long to display this frame before advancing (milliseconds).
    pub delay_ms: u64,
}

/// Handle to an active in-progress screen recording session.
pub trait ActiveRecording: Send {
    /// Stops recording, flushes the output file to disk, and returns its path.
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError>;

    /// Stops recording and deletes any partial output file.
    fn cancel(self: Box<Self>);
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

/// Offline OCR engine (e.g. Apple Vision `VNRecognizeTextRequest` on macOS).
pub trait OcrEngine: Send + Sync {
    /// Recognizes text in an RGBA8 image buffer.
    fn recognize_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError>;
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

/// Writes captured images and recognized text to the OS clipboard.
pub trait ClipboardProvider: Send + Sync {
    /// Copies an RGBA8 image to the system clipboard.
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError>;

    /// Copies UTF-8 plain text to the system clipboard.
    fn write_text(&self, text: &str) -> Result<(), PlatformError>;

    /// Copies a local file URL (e.g. recorded `.mp4` or `.gif`) to the OS
    /// clipboard so it can be pasted directly into Finder, chat apps, or PRs.
    fn write_file_url(&self, _path: &std::path::Path) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented("clipboard file URL"))
    }
}

/// Platform-agnostic global hotkey specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HotkeySpec {
    /// Human-readable accelerator label (e.g. `"Cmd+Shift+A"`).
    pub label: String,
}

/// Registers and manages system-wide keyboard shortcuts.
pub trait GlobalHotkeyManager {
    /// Registers the primary capture hotkey and returns its opaque identifier.
    fn register_capture_hotkey(&mut self) -> Result<u32, PlatformError>;

    /// Non-blocking poll for whether the capture hotkey was triggered.
    fn poll_capture_triggered(&self) -> bool;
}

/// Actions emitted by the system menu-bar / tray icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    /// Trigger an immediate screenshot capture.
    Capture,
    /// Open the Preferences window.
    OpenPreferences,
    /// Quit Captr.
    Quit,
}

/// Manages the menu-bar / system tray icon and its context menu.
pub trait TrayManager {
    /// Non-blocking poll for the next pending tray menu action.
    fn poll_action(&self) -> Option<TrayAction>;
}

/// Window presentation modes applied through [`WindowOverlayExt`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OverlayWindowMode {
    /// Full-screen capture overlay above Dock, menu bar, and full-screen apps,
    /// explicitly snapped to `display_bounds` (global top-left logical points)
    /// so macOS never shifts the window below the menu bar or notch.
    CaptureOverlay {
        /// Target display bounds in global top-left logical coordinates.
        display_bounds: LogicalRect,
        /// Whether this display's overlay should become the key window on open.
        make_key: bool,
    },
    /// Borderless always-on-top floating Smart Pin window.
    SmartPin {
        /// Optional target window bounds in global top-left logical coordinates.
        /// When `Some`, repositions and resizes the native window cleanly.
        bounds: Option<LogicalRect>,
        /// Native window opacity in `[0.2, 1.0]`.
        opacity: f64,
        /// Whether the pin window should become key.
        make_key: bool,
    },
    /// Borderless, click-through floating guide frame for Scroll Capture.
    ScrollGuide {
        /// Exact global logical bounds of the guide border window.
        bounds: LogicalRect,
    },
    /// Borderless, click-through floating presentation overlay (click ripples +
    /// Keystroke HUD) that is intentionally **included** in Screen Recording output.
    RecordingEffects {
        /// Exact global logical bounds of the recording region.
        bounds: LogicalRect,
    },
}

/// Configures native OS window attributes (window level, Spaces behavior,
/// instant animation-free dismissal) without leaking OS types
/// into `captr-app`.
pub trait WindowOverlayExt: Send + Sync {
    /// Applies overlay or Smart Pin behavior to an existing native window.
    fn configure_window(
        &self,
        handle: RawWindowHandle,
        mode: OverlayWindowMode,
    ) -> Result<(), PlatformError>;

    /// Fast-path resize for a Smart Pin window during live zoom (skips
    /// shadow invalidation and synchronous redraws).
    fn resize_pin_window(
        &self,
        _handle: RawWindowHandle,
        _bounds: LogicalRect,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Restores the Smart Pin window's native drop shadow after live zoom settles.
    fn restore_pin_shadow(&self, _handle: RawWindowHandle) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Returns the native window's current frame in global top-left logical
    /// coordinates, if supported on the host OS.
    fn window_bounds(
        &self,
        _handle: RawWindowHandle,
    ) -> Result<Option<LogicalRect>, PlatformError> {
        Ok(None)
    }

    /// Immediately hides a native overlay window with zero OS animation
    /// prior to tearing down the UI window, preventing cross-monitor flashes
    /// during multi-display dismissal.
    fn dismiss_window(&self, _handle: RawWindowHandle) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Hides a pooled native overlay window off-screen (`orderOut:` on macOS)
    /// with zero animation while keeping the underlying UI window alive for
    /// instant reuse on the next capture.
    fn hide_window(&self, _handle: RawWindowHandle) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Enables or disables system-wide `Esc` capture cancellation while a
    /// capture overlay session is active.
    ///
    /// On macOS, `NonactivatingPanel` overlays intentionally avoid stealing
    /// app activation from underlying apps; temporarily registering `Esc`
    /// ensures pressing `Esc` always cancels the capture session without
    /// leaking the keystroke to the background app.
    fn set_capture_escape_enabled(&self, _enabled: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Toggles OS text-input (IME) mode on an active capture overlay window.
    ///
    /// On macOS, capture overlays normally use `NonactivatingPanel` and a high
    /// window level so they never steal focus or jump Spaces. While inline text
    /// annotation is active, enabling text-input mode activates the app,
    /// temporarily clears `NonactivatingPanel` so macOS routes input-source
    /// switches (`Caps Lock`, `Ctrl+Space`, `Globe`) to the overlay, and lowers
    /// the window level below the system IME candidate bar while staying above
    /// the menu bar, Dock, and fullscreen apps.
    fn set_text_input_mode(
        &self,
        _handle: RawWindowHandle,
        _enabled: bool,
    ) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Re-registers the system-wide capture shortcut live (and updates the
    /// menu-bar label) without restarting Captr.
    fn set_capture_hotkey(&self, _hotkey: Hotkey) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Re-registers the system-wide screen-recording shortcut live (and updates
    /// the menu-bar label) without restarting Captr.
    fn set_record_hotkey(&self, _hotkey: Hotkey) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Temporarily suspends or resumes global capture/record hotkeys (used
    /// while the user is recording a custom shortcut in Preferences so pressing
    /// the existing hotkey does not fire an action).
    fn set_hotkeys_suspended(&self, _suspended: bool) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Updates native OS shell labels (e.g. menu-bar dropdown items) live when
    /// the user changes the display language.
    fn set_shell_language(&self, _lang: ResolvedLanguage) -> Result<(), PlatformError> {
        Ok(())
    }

    /// Queries the top hardware safe-area inset (e.g. MacBook camera notch height
    /// in logical points) for the display hosting `handle`. Must be called on
    /// the main thread; returns `0.0` when unavailable or on non-notched displays.
    fn window_safe_area_top(&self, _handle: RawWindowHandle) -> f64 {
        0.0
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

    /// Clears this app's stale Screen Recording and Accessibility grants so the
    /// system prompts again. Needed when a switch of code-signing identity left
    /// an orphaned "enabled" entry that no longer matches the running binary.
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
    /// Returns `true` if Captr is currently registered to launch at login.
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
    /// `captr_core::annotation::composite_annotations` on CPU.
    fn apply_blur_mosaic(
        &self,
        image: &mut RgbaImageData,
        format: captr_core::image::PixelFormat,
        selection_origin: LogicalPoint,
        scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<bool, PlatformError>;
}

/// Native hardware-accelerated video player attached to a preview window's
/// stage region (e.g. macOS `AVPlayer` + `AVPlayerLayer` subview).
///
/// Delivers native 60fps hardware decoding with synchronized audio and zero
/// GPUI Metal Texture Atlas uploads.
pub trait NativeVideoPlayer {
    /// Repositions and resizes the native player subview to match the painted
    /// GPUI stage bounds (top-left logical coordinates relative to the window).
    fn set_stage_bounds(&self, bounds: LogicalRect);

    /// Starts or resumes video + audio playback.
    fn play(&self);

    /// Pauses playback.
    fn pause(&self);

    /// Seeks accurately to `position_ms`.
    fn seek_ms(&self, position_ms: u64);

    /// Returns the current playback timestamp in milliseconds.
    fn current_time_ms(&self) -> u64;

    /// Returns the exact total media duration in milliseconds.
    fn duration_ms(&self) -> u64;

    /// Stops playback and detaches the native subview/layer from the host window.
    fn detach(&self);
}

/// RGBA (`0xRRGGBBAA`) color palette injected by the presentation layer for
/// native floating Smart Pin micro-chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativePinPalette {
    /// Primary frosted capsule surface.
    pub bg: u32,
    /// Subtle hover trigger surface.
    pub bg_subtle: u32,
    /// 1px outer hairline border.
    pub hairline: u32,
    /// 1px active button border.
    pub hairline_active: u32,
    /// Primary icon & toast ink.
    pub ink_primary: u32,
    /// High-contrast active icon ink.
    pub ink_strong: u32,
    /// Button hover fill.
    pub hover_bg: u32,
    /// Button press fill.
    pub press_bg: u32,
    /// Active toggle fill.
    pub active_bg: u32,
    /// 1px outer pin window border.
    pub pin_border: u32,
}

/// Localized toast strings injected by the presentation layer for native
/// floating Smart Pin feedback.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativePinStrings {
    /// Shown while offline OCR is running (e.g. `"OCR…"`).
    pub ocr_loading: &'static str,
    /// Shown when OCR detects zero text blocks (e.g. `"No text detected"`).
    pub no_text: &'static str,
    /// Shown when OCR fails with an error (e.g. `"OCR failed"`).
    pub ocr_failed: &'static str,
    /// Shown when the pinned image is copied (e.g. `"Copied image"`).
    pub copied_image: &'static str,
}

/// Configuration for spawning a pure native floating Smart Pin window
/// (`NSPanel` + `CALayer` on macOS, bypassing GPUI Metal swapchain overhead).
pub struct NativePinConfig {
    /// Unique identifier allocated by the app's pin registry.
    pub pin_id: u64,
    /// Lossless RGBA8 pixel buffer of the pinned image.
    pub rgba: Arc<Vec<u8>>,
    /// Physical pixel dimensions of `rgba`.
    pub phys_size: PhysicalSize,
    /// Initial global top-left logical screen rectangle for the floating pin.
    pub global_bounds: LogicalRect,
    /// Active UI language for formatted native toasts.
    pub lang: ResolvedLanguage,
    /// User's theme preference (`Dark`, `Light`, or `System`).
    pub theme: ThemePreference,
    /// Dark-mode floating chrome palette supplied by `captr-app`.
    pub dark_palette: NativePinPalette,
    /// Light-mode floating chrome palette supplied by `captr-app`.
    pub light_palette: NativePinPalette,
    /// Localized static feedback copy supplied by `captr-app`.
    pub strings: NativePinStrings,
    /// Default directory used when saving the pinned image via `⌘S`.
    pub save_directory: PathBuf,
    /// Clipboard provider for `⌘C` image copy and OCR text copy.
    pub clipboard: Arc<dyn ClipboardProvider>,
    /// Offline OCR engine for `O` / context-menu text extraction.
    pub ocr: Arc<dyn OcrEngine>,
    /// Callback invoked on the main thread when the user closes the native pin.
    pub on_close: Arc<dyn Fn(u64) + Send + Sync>,
}

/// Live handle to a pure native floating Smart Pin window.
pub trait NativePinWindow: Send {
    /// Closes the native pin window and releases its backing image immediately.
    fn close(&self);
}
