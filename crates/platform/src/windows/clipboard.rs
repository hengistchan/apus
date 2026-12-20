//! Windows clipboard provider (`CF_DIBV5`, `PNG`, `CF_UNICODETEXT`, `CF_HDROP`).

use std::path::Path;

use apus_core::coords::PhysicalSize;

use crate::error::PlatformError;
use crate::traits::ClipboardProvider;

/// Writes captured images, UTF-8 text, and file drops to the Windows clipboard.
#[derive(Debug, Default)]
pub struct WinClipboardProvider;

impl ClipboardProvider for WinClipboardProvider {
    fn write_image_rgba(&self, _rgba: &[u8], _size: PhysicalSize) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows clipboard image write",
        ))
    }

    fn write_text(&self, _text: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows clipboard text write",
        ))
    }

    fn write_file_url(&self, _path: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows clipboard file URL (CF_HDROP)",
        ))
    }
}
