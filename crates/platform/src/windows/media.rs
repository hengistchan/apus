//! Windows media preview, GIF export, and trimming helpers (Media Foundation).

use std::path::Path;
use std::sync::atomic::AtomicBool;

use apus_core::recording::RecordingFormat;

use crate::error::PlatformError;
use crate::media::GifExportOptions;
use crate::traits::PreviewFrame;

/// Lightweight audio player synchronized with the post-recording preview scrubber.
#[derive(Debug)]
pub struct WinPreviewAudioPlayer;

impl WinPreviewAudioPlayer {
    /// Opens a local media file for synchronized audio playback.
    pub fn open(_path: &Path) -> Result<Self, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows preview audio player (Media Foundation)",
        ))
    }

    /// Starts or resumes playback.
    pub fn play(&self) {}

    /// Pauses playback.
    pub fn pause(&self) {}

    /// Seeks playback to `ms` milliseconds.
    pub fn seek_ms(&self, _ms: u64) {}

    /// Mutes or unmutes audio output.
    pub fn set_muted(&self, _muted: bool) {}

    /// Updates playback rate.
    pub fn set_rate(&self, _rate: f32) {}

    /// Returns the current playback position in milliseconds, if available.
    #[must_use]
    pub fn current_time_ms(&self) -> Option<u64> {
        None
    }
}

/// Streams decoded preview frames from a recorded `.mp4` or `.gif` file.
pub fn load_recording_preview_stream(
    _path: &Path,
    _max_width: u32,
    _max_frames: usize,
    _on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    Err(PlatformError::Unimplemented(
        "windows recording preview decoding (Media Foundation)",
    ))
}

/// Decodes preview frames from a recorded `.mp4` or `.gif` file.
pub fn load_recording_preview_frames(
    _path: &Path,
    _max_width: u32,
    _max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    Err(PlatformError::Unimplemented(
        "windows recording preview decoding (Media Foundation)",
    ))
}

/// Transcodes a segment of an MP4 file into an animated GIF.
pub fn export_mp4_to_gif(
    _src_mp4: &Path,
    _dst_gif: &Path,
    _options: GifExportOptions,
    _cancel: &AtomicBool,
    _on_progress: impl FnMut(f32),
) -> Result<u64, PlatformError> {
    Err(PlatformError::Unimplemented(
        "windows MP4-to-GIF export (Media Foundation)",
    ))
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]`.
pub fn trim_recording(
    _src_path: &Path,
    _dst_path: &Path,
    _format: RecordingFormat,
    _start_ms: u64,
    _end_ms: u64,
) -> Result<(), PlatformError> {
    Err(PlatformError::Unimplemented(
        "windows recording trimming (Media Foundation)",
    ))
}
