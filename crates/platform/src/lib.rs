//! Cross-platform OS trait abstractions and native backends for Apus.
//!
//! This crate owns all operating-system integrations behind platform-agnostic
//! traits and the [`PlatformServices`] dependency-injection container. It
//! intentionally has **zero** UI framework dependency.
//!
//! - macOS 15+ implementation lives under [`macos`] (`#[cfg(target_os = "macos")]`).
//! - Future Windows and Linux backends can implement the exact same contract under
//!   `src/windows/` and `src/linux/` without modifying `apus-core` or `apus-app`.
//!
//! ## Backend Contract for Future `src/windows/` and `src/linux/` Implementations
//!
//! 1. **Core traits** (defined in [`traits`], wired into [`default_services`]):
//!    - [`ScreenCapturer`] — enumerate displays and capture full-display or region RGBA frames.
//!    - [`ScreenRecorder`] & [`ActiveRecording`] — start/stop native video recording (with optional pause/resume and mic level metering defaults).
//!    - [`WindowDetector`] & [`UiElementDetector`] — window snapshot Z-order bounds and optional accessibility element bounds.
//!    - [`OcrEngine`] — text recognition (and optional barcode detection default) from RGBA buffers.
//!    - [`ClipboardProvider`] — image copy/paste integration.
//!    - [`InputActivityMonitor`] & [`InputMonitorGuard`] — global input activity stream for scroll/recording overlays.
//!    - [`PermissionChecker`] — progressive OS permission checks and System Settings deep links.
//!    - [`TextRasterizer`] — native font rasterization for annotation text compositing.
//!    - [`ImageFilterBackend`] — optional GPU blur/mosaic acceleration (returns `false` to fall back to `apus-core` CPU rendering).
//!    - [`LaunchAtLoginProvider`] — login-item toggle integration.
//! 2. **Media facade** (dispatched in [`media`]):
//!    - [`PreviewAudioPlayer`], [`load_recording_preview_stream`], [`load_recording_preview_frames`],
//!      [`export_mp4_to_gif`], [`trim_recording`], [`trim_recording_with_gif_options`], and
//!      [`composite_blur_mosaic_gpu`].
//! 3. **Image export facade** (dispatched in [`export`]):
//!    - PNG and WebP encoding are pure Rust and work on every OS out of the box.
//!    - JPEG encoding uses macOS ImageIO (`CGImageDestination`) on macOS and returns
//!      [`PlatformError::Unimplemented`] until Windows (WIC) / Linux encoders are added.
//! 4. **System & updater helpers** (dispatched in [`system`] and [`release`]):
//!    - Locale lookup, reduced-motion/transparency queries, default browser/file open,
//!      process memory snapshots, optional subprocess OCR worker hooks, and release updater.
//! 5. **Safety & layering invariants**:
//!    - Keep all `unsafe` FFI confined to `crates/platform/src/<os>/` with `// SAFETY:` comments.
//!    - Never depend on `nsh-*` or `gpui` anywhere in `apus-platform`.
//!    - Return [`PlatformError::Unimplemented`] for optional capabilities not yet implemented on a target OS.

pub mod error;
pub mod export;
pub mod media;
pub mod ocr_worker;
pub mod release;
pub mod services;
pub mod system;
pub mod traits;
pub mod update;

#[cfg(target_os = "macos")]
pub mod macos;

pub use error::PlatformError;
pub use export::{
    decode_png_to_rgba, encode_rgba_to_jpeg, encode_rgba_to_jpeg_with_profile, encode_rgba_to_png,
    encode_rgba_to_png_with_profile, encode_rgba_to_png_with_scale, encode_rgba_to_webp,
    encode_rgba_to_webp_with_profile, png_scale_factor_from_bytes, save_rgba_as_jpeg,
    save_rgba_as_jpeg_with_profile, save_rgba_as_png, save_rgba_as_png_with_profile,
    save_rgba_as_png_with_scale, save_rgba_as_webp, save_rgba_as_webp_with_profile,
    webp_dimensions_supported,
};
pub use media::{
    GifExportOptions, PreviewAudioPlayer, composite_blur_mosaic_gpu, export_mp4_to_gif,
    load_recording_preview_frames, load_recording_preview_stream, trim_recording,
    trim_recording_with_gif_options,
};
pub use ocr_worker::VISION_WORKER_FLAG;
pub use release::{
    ReleaseUpdateInfo, check_for_update, download_update, install_update, relaunch_app,
};
pub use services::{PlatformServices, default_services, system_locale};
pub use system::{
    ProcessMemorySnapshot, RECORDING_EFFECTS_WINDOW_TITLE, enable_vision_worker_subprocess,
    local_utc_offset_secs, open_file_in_default_app, open_url_in_browser, post_https_bytes,
    prefers_reduced_motion, prefers_reduced_transparency, probe_stuck_pin_overlay,
    process_memory_snapshot, reclaim_idle_memory, recover_unresponsive_pins, run_vision_worker,
    schedule_memory_relief, shutdown_vision_worker,
};
pub use traits::{
    ActiveRecording, BarcodeDetection, CapturedFrame, ClipboardImage, ClipboardProvider,
    ImageFilterBackend, InputActivityEvent, InputActivityMonitor, InputMonitorGuard,
    LaunchAtLoginProvider, OcrBlock, OcrEngine, PermissionChecker, PermissionStatus, PreviewFrame,
    RecordingRequest, RegionFrameStream, ScreenCapturer, ScreenRecorder, TextRasterizer,
    UiElementDetector, WindowDetector,
};
pub use update::{StagedUpdate, UpdateProgress};
