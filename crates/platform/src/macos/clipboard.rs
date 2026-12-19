//! macOS clipboard (`NSPasteboard`) provider.

use std::path::Path;

use apus_core::coords::PhysicalSize;
use apus_core::settings::CaptureColorProfile;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString,
};
use objc2_foundation::{NSData, NSString, NSURL};

use crate::error::PlatformError;
use crate::export::encode_rgba_to_png_with_profile;
use crate::traits::ClipboardProvider;

/// macOS [`ClipboardProvider`] backed by `NSPasteboard::generalPasteboard()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacClipboardProvider;

impl ClipboardProvider for MacClipboardProvider {
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError> {
        self.write_image_rgba_with_scale(rgba, size, 1.0)
    }

    fn write_image_rgba_with_scale(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
        scale_factor: f64,
    ) -> Result<(), PlatformError> {
        self.write_image_rgba_with_profile(rgba, size, scale_factor, CaptureColorProfile::Srgb)
    }

    fn write_image_rgba_with_profile(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
        scale_factor: f64,
        color_profile: CaptureColorProfile,
    ) -> Result<(), PlatformError> {
        let png_bytes = encode_rgba_to_png_with_profile(rgba, size, scale_factor, color_profile)?;
        autoreleasepool(|_| {
            let data = NSData::with_bytes(&png_bytes);
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: `NSPasteboardTypePNG` is a valid global AppKit pasteboard type constant.
            let ok = unsafe { pasteboard.setData_forType(Some(&data), NSPasteboardTypePNG) };
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Backend(
                    "NSPasteboard refused PNG image data".to_string(),
                ))
            }
        })
    }

    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        autoreleasepool(|_| {
            let ns_str = NSString::from_str(text);
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: `NSPasteboardTypeString` is a valid global AppKit pasteboard type constant.
            let ok = unsafe { pasteboard.setString_forType(&ns_str, NSPasteboardTypeString) };
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Backend(
                    "NSPasteboard refused UTF-8 string".to_string(),
                ))
            }
        })
    }

    fn write_file_url(&self, path: &Path) -> Result<(), PlatformError> {
        let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        autoreleasepool(|_| {
            let ns_path = NSString::from_str(&abs_path.to_string_lossy());
            let url = NSURL::fileURLWithPath(&ns_path);
            let Some(url_str) = url.absoluteString() else {
                return Err(PlatformError::Backend(
                    "failed to format file URL for NSPasteboard".to_string(),
                ));
            };
            let pasteboard = NSPasteboard::generalPasteboard();
            pasteboard.clearContents();
            // SAFETY: `NSPasteboardTypeFileURL` is a valid global AppKit pasteboard type constant.
            let ok = unsafe { pasteboard.setString_forType(&url_str, NSPasteboardTypeFileURL) };
            if ok {
                Ok(())
            } else {
                Err(PlatformError::Backend(
                    "NSPasteboard refused file URL".to_string(),
                ))
            }
        })
    }
}
