//! Windows 10/11 backend for `apus-platform`.
//!
//! All Win32 / WinRT code lives strictly under this module (`#[cfg(target_os = "windows")]`),
//! keeping macOS and core crates completely unaffected.

pub mod accessibility;
pub mod capture;
pub mod clipboard;
pub mod input_monitor;
pub mod login_item;
pub mod media;
pub mod ocr;
pub mod permissions;
pub mod recorder;
pub mod system;
pub mod text;
pub mod window_detector;

pub use accessibility::WinUiElementDetector;
pub use capture::{WinRegionFrameStream, WinScreenCapturer};
pub use clipboard::WinClipboardProvider;
pub use input_monitor::WinInputActivityMonitor;
pub use login_item::WinLaunchAtLoginProvider;
pub use media::WinPreviewAudioPlayer;
pub use ocr::WinOcrEngine;
pub use permissions::WinPermissionChecker;
pub use recorder::{WinActiveRecording, WinScreenRecorder};
pub use text::WinTextRasterizer;
pub use window_detector::WinWindowDetector;
