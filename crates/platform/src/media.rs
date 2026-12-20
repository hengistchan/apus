//! Cross-platform media preview, transcoding, trimming, and GPU filter facades.

use crate::error::PlatformError;
use crate::traits::PreviewFrame;

#[cfg(target_os = "macos")]
use crate::macos;
#[cfg(target_os = "macos")]
use crate::traits::ImageFilterBackend as _;
#[cfg(target_os = "windows")]
use crate::windows;

/// Lightweight audio player synchronized with the post-recording preview scrubber.
#[derive(Debug)]
pub struct PreviewAudioPlayer {
    #[cfg(target_os = "macos")]
    pub(crate) inner: macos::MacPreviewAudioPlayer,
    #[cfg(target_os = "windows")]
    pub(crate) inner: windows::WinPreviewAudioPlayer,
}

impl PreviewAudioPlayer {
    /// Opens a local media file (e.g. `.mp4`) for synchronized audio playback.
    pub fn open(path: &std::path::Path) -> Result<Self, PlatformError> {
        #[cfg(target_os = "macos")]
        {
            Ok(Self {
                inner: macos::MacPreviewAudioPlayer::open(path)?,
            })
        }
        #[cfg(target_os = "windows")]
        {
            Ok(Self {
                inner: windows::WinPreviewAudioPlayer::open(path)?,
            })
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = path;
            Err(PlatformError::Unimplemented("preview audio player"))
        }
    }

    /// Starts or resumes playback at the configured rate.
    pub fn play(&self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.inner.play();
    }

    /// Pauses playback.
    pub fn pause(&self) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.inner.pause();
    }

    /// Seeks playback to `ms` milliseconds.
    pub fn seek_ms(&self, ms: u64) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.inner.seek_ms(ms);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = ms;
    }

    /// Mutes or unmutes audio output.
    pub fn set_muted(&self, muted: bool) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.inner.set_muted(muted);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = muted;
    }

    /// Updates playback rate.
    pub fn set_rate(&self, rate: f32) {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        self.inner.set_rate(rate);
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let _ = rate;
    }

    /// Returns the current playback position in milliseconds, or `None` if unavailable.
    #[must_use]
    pub fn current_time_ms(&self) -> Option<u64> {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        {
            self.inner.current_time_ms()
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            None
        }
    }
}

/// Streams up to `max_frames` decoded preview frames from a recorded `.mp4` or
/// `.gif` file via `on_frame` so Frame 0 displays immediately (< 100ms).
/// Returns the exact total media duration in milliseconds.
pub fn load_recording_preview_stream(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
    on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_stream(path, max_width, max_frames, on_frame)
    }
    #[cfg(target_os = "windows")]
    {
        windows::media::load_recording_preview_stream(path, max_width, max_frames, on_frame)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (path, max_width, max_frames, on_frame);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Decodes up to `max_frames` preview frames from a recorded `.mp4` or `.gif`
/// file so the post-recording preview window can play it smoothly.
pub fn load_recording_preview_frames(
    path: &std::path::Path,
    max_width: u32,
    max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::load_recording_preview_frames(path, max_width, max_frames)
    }
    #[cfg(target_os = "windows")]
    {
        windows::media::load_recording_preview_frames(path, max_width, max_frames)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (path, max_width, max_frames);
        Err(PlatformError::Unimplemented("recording preview decoding"))
    }
}

/// Configuration for offline 2-Pass MP4-to-GIF transcoding via `AVAssetReader`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GifExportOptions {
    /// Trim start offset in milliseconds.
    pub start_ms: u64,
    /// Trim end offset in milliseconds (`end_ms > start_ms`).
    pub end_ms: u64,
    /// Target output frame rate (e.g. `12` or `15`).
    pub fps: u32,
    /// Maximum output width in pixels (default `1920`).
    pub max_width: u32,
    /// Originating display's backing scale factor (used for exact 2:1 downscale).
    pub scale_factor: f64,
}

impl Default for GifExportOptions {
    fn default() -> Self {
        Self {
            start_ms: 0,
            end_ms: 0,
            fps: 15,
            max_width: apus_core::recording::DEFAULT_GIF_MAX_WIDTH,
            scale_factor: 2.0,
        }
    }
}

/// Transcodes `[options.start_ms, options.end_ms]` of `src_mp4` into an
/// optimized 2-Pass Oklab/Wu animated GIF at `dst_gif`.
///
/// Periodically checks `cancel` and invokes `on_progress` with `0.0..=1.0`.
/// Returns the final GIF file size in bytes on success.
pub fn export_mp4_to_gif(
    src_mp4: &std::path::Path,
    dst_gif: &std::path::Path,
    options: GifExportOptions,
    cancel: &std::sync::atomic::AtomicBool,
    on_progress: impl FnMut(f32),
) -> Result<u64, PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::export_mp4_to_gif(src_mp4, dst_gif, options, cancel, on_progress)
    }
    #[cfg(target_os = "windows")]
    {
        windows::media::export_mp4_to_gif(src_mp4, dst_gif, options, cancel, on_progress)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (src_mp4, dst_gif, options, cancel, on_progress);
        Err(PlatformError::Unimplemented("MP4-to-GIF export"))
    }
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
pub fn trim_recording(
    src_path: &std::path::Path,
    dst_path: &std::path::Path,
    format: apus_core::recording::RecordingFormat,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::trim_recording(src_path, dst_path, format, start_ms, end_ms)
    }
    #[cfg(target_os = "windows")]
    {
        windows::media::trim_recording(src_path, dst_path, format, start_ms, end_ms)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (src_path, dst_path, format, start_ms, end_ms);
        Err(PlatformError::Unimplemented("recording trimming"))
    }
}

/// Applies blur and mosaic annotations (`BlurRect`, `BlurBrush`, `Mosaic`,
/// `MosaicBrush`) using the native GPU image-filter backend when available
/// (macOS Core Image `CIGaussianBlur` / `CIPixellate` on Metal).
///
/// Returns `true` if the GPU backend rendered the filters, or `false` if the
/// caller should fall back to `apus_core::annotation::composite_annotations`.
#[must_use]
pub fn composite_blur_mosaic_gpu(
    image: &mut apus_core::image::RgbaImageData,
    format: apus_core::image::PixelFormat,
    selection_origin: apus_core::coords::LogicalPoint,
    scale_factor: f64,
    annotations: &[apus_core::annotation::AnnotationShape],
) -> bool {
    #[cfg(target_os = "macos")]
    {
        macos::MacImageFilterBackend
            .apply_blur_mosaic(image, format, selection_origin, scale_factor, annotations)
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (image, format, selection_origin, scale_factor, annotations);
        false
    }
}

/// Writes a synthetic H.264 `.mp4` fixture for E2E & benchmark tests.
#[doc(hidden)]
pub fn write_synthetic_mp4_fixture(
    path: &std::path::Path,
    width: u32,
    height: u32,
    frames: u32,
    fps: i32,
) -> Result<(), PlatformError> {
    #[cfg(target_os = "macos")]
    {
        macos::recorder::write_synthetic_mp4_fixture(path, width, height, frames, fps)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, width, height, frames, fps);
        Err(PlatformError::Unimplemented("synthetic mp4 fixture"))
    }
}
