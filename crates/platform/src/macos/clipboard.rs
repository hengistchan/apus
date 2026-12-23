//! macOS clipboard (`NSPasteboard`) provider.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use apus_core::coords::PhysicalSize;
use apus_core::settings::CaptureColorProfile;
use objc2::MainThreadMarker;
use objc2::rc::autoreleasepool;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardTypeFileURL, NSPasteboardTypePNG, NSPasteboardTypeString,
    NSPasteboardTypeTIFF,
};
use objc2_foundation::{NSData, NSString, NSURL};

use crate::error::PlatformError;
use crate::export::{encode_rgba_to_png_with_profile, png_scale_factor_from_bytes};
use crate::traits::{ClipboardImage, ClipboardProvider};

/// macOS [`ClipboardProvider`] backed by `NSPasteboard::generalPasteboard()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacClipboardProvider;

/// Runs AppKit pasteboard work on the main thread.
///
/// `NSPasteboard` is not safe to touch from NSH background tasks. Callers may
/// invoke clipboard methods from `blocking` workers, so this hops to the main
/// queue unless the current thread is already the AppKit main thread.
fn on_appkit_thread<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    if MainThreadMarker::new().is_some() {
        return work();
    }
    let slot = Mutex::new(None);
    dispatch2::DispatchQueue::main().exec_sync(|| {
        let value = work();
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(value);
    });
    match slot.into_inner() {
        Ok(Some(value)) => value,
        Ok(None) | Err(_) => {
            unreachable!("dispatch_sync must run AppKit clipboard work before returning")
        }
    }
}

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
        on_appkit_thread(move || {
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
        })
    }

    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        let text = text.to_string();
        on_appkit_thread(move || {
            autoreleasepool(|_| {
                let ns_str = NSString::from_str(&text);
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
        })
    }

    fn write_file_url(&self, path: &Path) -> Result<(), PlatformError> {
        let abs_path = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        on_appkit_thread(move || {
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
        })
    }

    fn read_image_rgba(&self) -> Result<Option<(PhysicalSize, Vec<u8>)>, PlatformError> {
        Ok(self
            .read_clipboard_image()?
            .map(|image| (image.size, image.rgba)))
    }

    fn read_clipboard_image(&self) -> Result<Option<ClipboardImage>, PlatformError> {
        let payload = on_appkit_thread(snapshot_clipboard_image_payload)?;
        decode_clipboard_image_payload(payload)
    }

    fn read_text(&self) -> Result<Option<String>, PlatformError> {
        on_appkit_thread(|| {
            autoreleasepool(|_| {
                let pasteboard = NSPasteboard::generalPasteboard();
                // SAFETY: `NSPasteboardTypeString` is a valid AppKit pasteboard type constant.
                let text = unsafe { pasteboard.stringForType(NSPasteboardTypeString) };
                Ok(text.map(|s| s.to_string()))
            })
        })
    }
}

enum ClipboardImagePayload {
    Png {
        bytes: Vec<u8>,
        tiff_scale: Option<f64>,
    },
    Tiff(Vec<u8>),
    File(PathBuf),
}

fn snapshot_clipboard_image_payload() -> Result<Option<ClipboardImagePayload>, PlatformError> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        // SAFETY: pasteboard type constants are valid AppKit globals.
        let png = unsafe { pasteboard.dataForType(NSPasteboardTypePNG) };
        let tiff = unsafe { pasteboard.dataForType(NSPasteboardTypeTIFF) };
        if let Some(data) = png {
            let tiff_scale = tiff.as_deref().and_then(tiff_backing_scale);
            return Ok(Some(ClipboardImagePayload::Png {
                bytes: data.to_vec(),
                tiff_scale,
            }));
        }
        if let Some(data) = tiff {
            return Ok(Some(ClipboardImagePayload::Tiff(data.to_vec())));
        }
        // SAFETY: `NSPasteboardTypeFileURL` is a valid AppKit pasteboard type constant.
        let file_url = unsafe { pasteboard.stringForType(NSPasteboardTypeFileURL) };
        let Some(file_url) = file_url else {
            return Ok(None);
        };
        Ok(file_url_to_path(&file_url.to_string()).map(ClipboardImagePayload::File))
    })
}

fn decode_clipboard_image_payload(
    payload: Option<ClipboardImagePayload>,
) -> Result<Option<ClipboardImage>, PlatformError> {
    let Some(payload) = payload else {
        return Ok(None);
    };
    match payload {
        ClipboardImagePayload::Png { bytes, tiff_scale } => {
            let (size, rgba) = crate::decode_png_to_rgba(&bytes)?;
            Ok(Some(ClipboardImage {
                size,
                rgba,
                scale_factor: png_scale_factor_from_bytes(&bytes).or(tiff_scale),
            }))
        }
        ClipboardImagePayload::Tiff(bytes) => tiff_bytes_to_clipboard_image(&bytes),
        ClipboardImagePayload::File(path) => clipboard_image_from_file(&path),
    }
}

fn tiff_backing_scale(data: &NSData) -> Option<f64> {
    use objc2_app_kit::NSBitmapImageRep;
    let rep = NSBitmapImageRep::imageRepWithData(data)?;
    let pixels_wide = rep.pixelsWide();
    let point_width = rep.size().width;
    if pixels_wide > 0 && point_width.is_finite() && point_width > 0.0 {
        let scale = pixels_wide as f64 / point_width;
        (scale.is_finite() && scale > 0.0).then_some(scale)
    } else {
        None
    }
}

fn tiff_bytes_to_clipboard_image(bytes: &[u8]) -> Result<Option<ClipboardImage>, PlatformError> {
    let owned = bytes.to_vec();
    let (png_bytes, scale_factor) = on_appkit_thread(move || tiff_bytes_to_png(&owned))?;
    let (size, rgba) = crate::decode_png_to_rgba(&png_bytes)?;
    Ok(Some(ClipboardImage {
        size,
        rgba,
        scale_factor: scale_factor.or_else(|| png_scale_factor_from_bytes(&png_bytes)),
    }))
}

fn tiff_bytes_to_png(bytes: &[u8]) -> Result<(Vec<u8>, Option<f64>), PlatformError> {
    let data = NSData::with_bytes(bytes);
    tiff_data_to_png(&data)
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let ns_url = NSURL::URLWithString(&NSString::from_str(url))?;
    ns_url.path().map(|path| PathBuf::from(path.to_string()))
}

fn clipboard_image_from_file(path: &Path) -> Result<Option<ClipboardImage>, PlatformError> {
    let bytes = std::fs::read(path).map_err(|err| {
        PlatformError::Backend(format!(
            "failed to read clipboard image file {}: {err}",
            path.display()
        ))
    })?;
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n']) {
        let (size, rgba) = crate::decode_png_to_rgba(&bytes)?;
        return Ok(Some(ClipboardImage {
            size,
            rgba,
            scale_factor: png_scale_factor_from_bytes(&bytes),
        }));
    }
    tiff_bytes_to_clipboard_image(&bytes)
}

fn tiff_data_to_png(
    data: &objc2_foundation::NSData,
) -> Result<(Vec<u8>, Option<f64>), PlatformError> {
    use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep};
    use objc2_foundation::NSDictionary;

    let Some(rep) = NSBitmapImageRep::imageRepWithData(data) else {
        return Err(PlatformError::Backend(
            "clipboard TIFF could not be decoded".to_string(),
        ));
    };
    let pixels_wide = rep.pixelsWide();
    let point_width = rep.size().width;
    let scale_factor = if pixels_wide > 0 && point_width.is_finite() && point_width > 0.0 {
        let scale = pixels_wide as f64 / point_width;
        (scale.is_finite() && scale > 0.0).then_some(scale)
    } else {
        None
    };
    let props = NSDictionary::new();
    // SAFETY: empty properties dictionary is valid for PNG encoding.
    let png = unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) };
    let Some(png) = png else {
        return Err(PlatformError::Backend(
            "clipboard TIFF could not be converted to PNG".to_string(),
        ));
    };
    Ok((png.to_vec(), scale_factor))
}
