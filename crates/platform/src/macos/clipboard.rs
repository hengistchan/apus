//! macOS clipboard (`NSPasteboard`) provider.

use std::path::Path;

use apus_core::coords::PhysicalSize;
use apus_core::settings::CaptureColorProfile;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF,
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

    fn read_image_rgba(&self) -> Result<Option<(PhysicalSize, Vec<u8>)>, PlatformError> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            // SAFETY: pasteboard type constants are valid AppKit globals.
            let png = unsafe { pasteboard.dataForType(NSPasteboardTypePNG) };
            if let Some(data) = png {
                let bytes = data.to_vec();
                return crate::decode_png_to_rgba(&bytes).map(Some);
            }
            let tiff = unsafe { pasteboard.dataForType(NSPasteboardTypeTIFF) };
            let Some(data) = tiff else {
                return Ok(None);
            };
            tiff_data_to_rgba(&data)
        })
    }

    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        autoreleasepool(|_| {
            let pasteboard = NSPasteboard::generalPasteboard();
            // SAFETY: `NSPasteboardTypeString` is a valid AppKit pasteboard type constant.
            let text = unsafe { pasteboard.stringForType(NSPasteboardTypeString) };
            Ok(text.map(|s| s.to_string()))
        })
    }
}

fn tiff_data_to_rgba(
    data: &objc2_foundation::NSData,
) -> Result<Option<(PhysicalSize, Vec<u8>)>, PlatformError> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let Some(rep) = NSBitmapImageRep::imageRepWithData(data) else {
        return Err(PlatformError::Backend(
            "clipboard TIFF could not be decoded".to_string(),
        ));
    };
    let props = NSDictionary::new();
    // SAFETY: empty properties dictionary is valid for PNG encoding.
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) };
    let Some(png) = png else {
        return Err(PlatformError::Backend(
            "clipboard TIFF could not be converted to PNG".to_string(),
        ));
    };
    crate::decode_png_to_rgba(&png.to_vec()).map(Some)
}
