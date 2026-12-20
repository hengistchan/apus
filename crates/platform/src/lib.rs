//! Cross-platform OS trait abstractions and native backends for Apus.
//!
//! This crate owns all operating-system integrations behind platform-agnostic
//! traits and the [`PlatformServices`] dependency-injection container. It
//! intentionally has **zero** UI framework dependency.
//!
//! - macOS 15+ implementation lives under [`macos`] (`#[cfg(target_os = "macos")]`).
//! - Future Windows and Linux backends can implement the exact same traits under
//!   `src/windows/` and `src/linux/` without modifying `apus-core` or `apus-app`.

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

#[cfg(target_os = "windows")]
pub mod windows;

pub use error::PlatformError;
pub use export::{
    encode_rgba_to_png, encode_rgba_to_png_with_profile, encode_rgba_to_png_with_scale,
    save_rgba_as_png, save_rgba_as_png_with_profile, save_rgba_as_png_with_scale,
};
pub use media::{
    GifExportOptions, PreviewAudioPlayer, composite_blur_mosaic_gpu, export_mp4_to_gif,
    load_recording_preview_frames, load_recording_preview_stream, trim_recording,
};
pub use ocr_worker::VISION_WORKER_FLAG;
pub use release::{
    ReleaseUpdateInfo, check_for_update, download_update, install_update, relaunch_app,
};
pub use services::{PlatformServices, default_services, system_locale};
pub use system::{
    ProcessMemorySnapshot, RECORDING_EFFECTS_WINDOW_TITLE, enable_vision_worker_subprocess,
    open_file_in_default_app, open_url_in_browser, prefers_reduced_motion,
    prefers_reduced_transparency, probe_stuck_pin_overlay, process_memory_snapshot,
    reclaim_idle_memory, recover_unresponsive_pins, run_vision_worker, schedule_memory_relief,
    shutdown_vision_worker,
};
pub use traits::{
    ActiveRecording, CapturedFrame, ClipboardProvider, ImageFilterBackend, InputActivityEvent,
    InputActivityMonitor, InputMonitorGuard, LaunchAtLoginProvider, OcrBlock, OcrEngine,
    PermissionChecker, PermissionStatus, PreviewFrame, RecordingRequest, RegionFrameStream,
    ScreenCapturer, ScreenRecorder, TextRasterizer, UiElementDetector, WindowDetector,
};
pub use update::{StagedUpdate, UpdateProgress};
