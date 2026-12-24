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
use objc2_core_foundation::{
    CFData, CFDictionary, CFNumber, CFNumberType, CFString, CFType, ConcreteType,
};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSData, NSString, NSURL};
use objc2_image_io::{
    CGImageSource, kCGImagePropertyDPIWidth, kCGImagePropertyPixelHeight,
    kCGImagePropertyPixelWidth,
};

use crate::error::PlatformError;
use crate::export::{
    encode_rgba_to_png_with_profile, png_scale_factor_from_bytes, validate_decode_dimensions,
};
use crate::traits::{ClipboardImage, ClipboardProvider};

/// Maximum raw clipboard payload or image file size read into memory (64 MiB).
const MAX_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;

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
        tiff_bytes: Option<Vec<u8>>,
    },
    Tiff(Vec<u8>),
    File(PathBuf),
}

fn snapshot_ns_data_capped(data: &NSData, label: &str) -> Result<Vec<u8>, PlatformError> {
    let len = data.length();
    if len > MAX_CLIPBOARD_BYTES {
        return Err(PlatformError::Backend(format!(
            "clipboard {label} payload size {len} bytes exceeds maximum {MAX_CLIPBOARD_BYTES}"
        )));
    }
    Ok(data.to_vec())
}

fn snapshot_clipboard_image_payload() -> Result<Option<ClipboardImagePayload>, PlatformError> {
    autoreleasepool(|_| {
        let pasteboard = NSPasteboard::generalPasteboard();
        // SAFETY: pasteboard type constants are valid AppKit globals.
        let png = unsafe { pasteboard.dataForType(NSPasteboardTypePNG) };
        let tiff = unsafe { pasteboard.dataForType(NSPasteboardTypeTIFF) };
        if let Some(data) = png {
            let bytes = snapshot_ns_data_capped(&data, "PNG")?;
            // Only snapshot accompanying TIFF bytes for DPI extraction off the main
            // thread when within the cap; never parse TIFF on the AppKit main thread.
            let tiff_bytes = tiff
                .as_deref()
                .filter(|t| t.length() <= MAX_CLIPBOARD_BYTES)
                .map(NSData::to_vec);
            return Ok(Some(ClipboardImagePayload::Png { bytes, tiff_bytes }));
        }
        if let Some(data) = tiff {
            let bytes = snapshot_ns_data_capped(&data, "TIFF")?;
            return Ok(Some(ClipboardImagePayload::Tiff(bytes)));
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
        ClipboardImagePayload::Png { bytes, tiff_bytes } => {
            let (size, rgba) = crate::decode_png_to_rgba(&bytes)?;
            let scale_factor = png_scale_factor_from_bytes(&bytes).or_else(|| {
                tiff_bytes
                    .as_deref()
                    .and_then(tiff_backing_scale_from_bytes)
            });
            Ok(Some(ClipboardImage {
                size,
                rgba,
                scale_factor,
            }))
        }
        ClipboardImagePayload::Tiff(bytes) => tiff_bytes_to_clipboard_image(&bytes),
        ClipboardImagePayload::File(path) => clipboard_image_from_file(&path),
    }
}

fn cf_dict_f64(dict: &CFDictionary, key: &CFString) -> Option<f64> {
    let key_ptr: *const CFString = key;
    // SAFETY: `key` is an immutable ImageIO `CFString` constant.
    let val = unsafe { dict.value(key_ptr.cast()) };
    if val.is_null() {
        return None;
    }
    // SAFETY: `val` is a non-null CoreFoundation object retained inside `dict`;
    // inspect its runtime type ID via `CFType` before downcasting to `CFNumber`.
    let cf_type = unsafe { &*val.cast::<CFType>() };
    if objc2_core_foundation::CFGetTypeID(Some(cf_type)) != CFNumber::type_id() {
        return None;
    }
    // SAFETY: Runtime type ID verified equal to `CFNumber::type_id()`.
    let num = unsafe { &*val.cast::<CFNumber>() };
    let mut out: f64 = 0.0;
    // SAFETY: `out` is a valid mutable `f64` matching `CFNumberType::Float64Type`.
    let ok = unsafe {
        num.value(
            CFNumberType::Float64Type,
            std::ptr::from_mut(&mut out).cast(),
        )
    };
    ok.then_some(out)
}

fn cf_dict_u32(dict: &CFDictionary, key: &CFString) -> Option<u32> {
    let value = cf_dict_f64(dict, key)?;
    if !value.is_finite() || value < 0.0 || value > f64::from(u32::MAX) {
        return None;
    }
    Some(value.round() as u32)
}

fn dpi_to_scale_factor(dpi_width: Option<f64>) -> Option<f64> {
    let dpi = dpi_width?;
    if !dpi.is_finite() || dpi <= 0.0 {
        return None;
    }
    let scale = dpi / 72.0;
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

fn create_image_source(
    bytes: &[u8],
) -> Result<objc2_core_foundation::CFRetained<CGImageSource>, PlatformError> {
    if bytes.len() > MAX_CLIPBOARD_BYTES {
        return Err(PlatformError::Backend(format!(
            "clipboard image payload size {} bytes exceeds maximum {MAX_CLIPBOARD_BYTES}",
            bytes.len()
        )));
    }
    let cf_len = isize::try_from(bytes.len()).map_err(|_| {
        PlatformError::Backend("clipboard image payload exceeds CFIndex".to_string())
    })?;
    // SAFETY: `bytes` is valid for `cf_len` bytes while `CFData::new` copies it
    // into an immutable `CFData` buffer.
    let cf_data = unsafe { CFData::new(None, bytes.as_ptr(), cf_len) }.ok_or_else(|| {
        PlatformError::Backend("failed to create CFData for clipboard image".to_string())
    })?;
    // SAFETY: `cf_data` is a valid immutable `CFData` buffer.
    unsafe { CGImageSource::with_data(&cf_data, None) }.ok_or_else(|| {
        PlatformError::Backend("clipboard image source could not be created".to_string())
    })
}

fn tiff_backing_scale_from_bytes(bytes: &[u8]) -> Option<f64> {
    autoreleasepool(|_| {
        let source = create_image_source(bytes).ok()?;
        // SAFETY: `source` is a valid `CGImageSource`.
        if unsafe { source.count() } == 0 {
            return None;
        }
        // SAFETY: `source` is valid and has at least one image at index 0.
        let props = unsafe { source.properties_at_index(0, None) }?;
        // SAFETY: `kCGImagePropertyDPIWidth` is an immutable static `CFString`.
        let dpi = cf_dict_f64(&props, unsafe { kCGImagePropertyDPIWidth });
        dpi_to_scale_factor(dpi)
    })
}

fn validate_tiff_properties(props: Option<&CFDictionary>) -> Result<Option<f64>, PlatformError> {
    let Some(p) = props else {
        return Err(PlatformError::Backend(
            "TIFF decode error: missing image properties".to_string(),
        ));
    };
    // SAFETY: ImageIO property keys are immutable static `CFString` constants.
    let prop_w = cf_dict_u32(p, unsafe { kCGImagePropertyPixelWidth });
    // SAFETY: ImageIO property keys are immutable static `CFString` constants.
    let prop_h = cf_dict_u32(p, unsafe { kCGImagePropertyPixelHeight });
    let (Some(w), Some(h)) = (prop_w, prop_h) else {
        return Err(PlatformError::Backend(
            "TIFF decode error: missing or invalid pixel dimensions".to_string(),
        ));
    };
    validate_decode_dimensions(w, h, "TIFF")?;
    // SAFETY: `kCGImagePropertyDPIWidth` is an immutable static `CFString`.
    Ok(dpi_to_scale_factor(cf_dict_f64(p, unsafe {
        kCGImagePropertyDPIWidth
    })))
}

fn tiff_bytes_to_clipboard_image(bytes: &[u8]) -> Result<Option<ClipboardImage>, PlatformError> {
    autoreleasepool(|_| {
        let source = create_image_source(bytes)?;
        // SAFETY: `source` is a valid `CGImageSource`.
        if unsafe { source.count() } == 0 {
            return Err(PlatformError::Backend(
                "clipboard TIFF contains no images".to_string(),
            ));
        }

        // Inspect and require header dimensions via ImageIO off the main thread
        // before decoding pixels so malformed/oversized images fail fast.
        // SAFETY: `source` is valid and has at least one image at index 0.
        let props = unsafe { source.properties_at_index(0, None) };
        let scale_factor = validate_tiff_properties(props.as_deref())?;

        // SAFETY: `source` is valid and index 0 exists.
        let cg_image = unsafe { source.image_at_index(0, None) }.ok_or_else(|| {
            PlatformError::Backend("clipboard TIFF could not be decoded".to_string())
        })?;
        let width = u32::try_from(CGImage::width(Some(&cg_image))).map_err(|_| {
            PlatformError::Backend("TIFF decode error: width exceeds u32".to_string())
        })?;
        let height = u32::try_from(CGImage::height(Some(&cg_image))).map_err(|_| {
            PlatformError::Backend("TIFF decode error: height exceeds u32".to_string())
        })?;
        validate_decode_dimensions(width, height, "TIFF")?;

        let size = PhysicalSize::new(width, height);
        let (rgba, _) =
            crate::macos::pixel_convert::cg_image_to_rgba_with_mode(&cg_image, size, false)?;
        Ok(Some(ClipboardImage {
            size,
            rgba,
            scale_factor,
        }))
    })
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let ns_url = NSURL::URLWithString(&NSString::from_str(url))?;
    ns_url.path().map(|path| PathBuf::from(path.to_string()))
}

fn read_regular_file_capped(path: &Path, max_bytes: usize) -> Result<Vec<u8>, PlatformError> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    const O_NONBLOCK: i32 = 0x0004;

    // Open non-blocking first so a FIFO/device node cannot hang `open()`,
    // then verify `is_file()` and size on the opened fd (no TOCTOU).
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NONBLOCK)
        .open(path)
        .map_err(|err| {
            PlatformError::Backend(format!(
                "failed to open clipboard image file {}: {err}",
                path.display()
            ))
        })?;
    let meta = file.metadata().map_err(|err| {
        PlatformError::Backend(format!(
            "failed to stat clipboard image file {}: {err}",
            path.display()
        ))
    })?;
    if !meta.is_file() {
        return Err(PlatformError::Backend(format!(
            "clipboard image path is not a regular file: {}",
            path.display()
        )));
    }
    if meta.len() > max_bytes as u64 {
        return Err(PlatformError::Backend(format!(
            "clipboard image file {} ({} bytes) exceeds maximum {max_bytes}",
            path.display(),
            meta.len()
        )));
    }
    let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(max_bytes));
    let cap = (max_bytes as u64).saturating_add(1);
    file.take(cap).read_to_end(&mut bytes).map_err(|err| {
        PlatformError::Backend(format!(
            "failed to read clipboard image file {}: {err}",
            path.display()
        ))
    })?;
    if bytes.len() > max_bytes {
        return Err(PlatformError::Backend(format!(
            "clipboard image file {} exceeds maximum {max_bytes} bytes",
            path.display()
        )));
    }
    Ok(bytes)
}

fn clipboard_image_from_file(path: &Path) -> Result<Option<ClipboardImage>, PlatformError> {
    let bytes = read_regular_file_capped(path, MAX_CLIPBOARD_BYTES)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_test_tiff(rgba: &[u8], width: usize, height: usize, dpi: f64) -> Vec<u8> {
        use objc2_core_foundation::{CFMutableData, CFString};
        use objc2_core_graphics::{
            CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImageAlphaInfo,
            CGImageByteOrderInfo,
        };
        use objc2_image_io::{CGImageDestination, kCGImagePropertyDPIHeight};

        let bytes_per_row = width * 4;
        // SAFETY: `rgba` lives across `CFData::new`, which copies its bytes.
        let cf_data =
            unsafe { CFData::new(None, rgba.as_ptr(), rgba.len() as isize) }.expect("CFData::new");
        let provider = CGDataProvider::with_cf_data(Some(&cf_data)).expect("CGDataProvider");
        let cs = CGColorSpace::new_device_rgb().expect("CGColorSpace");
        let bitmap_info =
            CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::Order32Big.0);
        // SAFETY: `provider` holds `bytes_per_row * height` bytes of RGBA8 pixels.
        let image = unsafe {
            CGImage::new(
                width,
                height,
                8,
                32,
                bytes_per_row,
                Some(&cs),
                bitmap_info,
                Some(&provider),
                std::ptr::null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .expect("CGImage::new");
        let out = CFMutableData::new(None, 0).expect("CFMutableData");
        let uti = CFString::from_static_str("public.tiff");
        // SAFETY: valid ImageIO destination for a single TIFF image.
        let dest = unsafe { CGImageDestination::with_data(&out, &uti, 1, None) }
            .expect("CGImageDestination");
        let dpi_num = CFNumber::new_f64(dpi);
        // SAFETY: ImageIO DPI keys are immutable static `CFString` constants.
        let opts = unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[kCGImagePropertyDPIWidth, kCGImagePropertyDPIHeight],
                &[&dpi_num, &dpi_num],
            )
        };
        // SAFETY: `image` and `opts` match ImageIO expectations.
        let finalized = unsafe {
            dest.add_image(&image, Some(opts.as_opaque()));
            dest.finalize()
        };
        assert!(finalized);
        // SAFETY: `out` is finalized and immutable while copied.
        unsafe { out.as_bytes_unchecked() }.to_vec()
    }

    #[test]
    fn tiff_decoding_and_dpi_scale_run_via_imageio() {
        let rgba = vec![
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255,
        ];
        let tiff_2x = encode_test_tiff(&rgba, 2, 2, 144.0);
        let scale = tiff_backing_scale_from_bytes(&tiff_2x).expect("2x TIFF DPI");
        assert!((scale - 2.0).abs() < 0.01, "expected 2.0, got {scale}");

        let decoded = tiff_bytes_to_clipboard_image(&tiff_2x)
            .expect("decode TIFF")
            .expect("Some(ClipboardImage)");
        assert_eq!(decoded.size, PhysicalSize::new(2, 2));
        assert_eq!(decoded.rgba, rgba);
        let decoded_scale = decoded.scale_factor.expect("scale_factor");
        assert!(
            (decoded_scale - 2.0).abs() < 0.01,
            "expected 2.0, got {decoded_scale}"
        );

        let tiff_1x = encode_test_tiff(&rgba, 2, 2, 72.0);
        let one_x = tiff_backing_scale_from_bytes(&tiff_1x).expect("1x TIFF DPI");
        assert!((one_x - 1.0).abs() < 0.01, "expected 1.0, got {one_x}");
    }

    #[test]
    fn read_regular_file_capped_rejects_dir_oversized_and_fifo() {
        let dir = std::env::temp_dir();
        assert!(read_regular_file_capped(&dir, 1024).is_err());

        let path = dir.join(format!(
            "apus-clipboard-cap-test-{}.bin",
            std::process::id()
        ));
        std::fs::write(&path, vec![0u8; 64]).expect("write temp file");
        assert!(read_regular_file_capped(&path, 32).is_err());
        assert_eq!(
            read_regular_file_capped(&path, 64)
                .expect("exact cap")
                .len(),
            64
        );
        let _ = std::fs::remove_file(&path);

        let fifo = dir.join(format!(
            "apus-clipboard-fifo-test-{}.pipe",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&fifo);
        let status = std::process::Command::new("/usr/bin/mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo");
        assert!(status.success());
        let res = read_regular_file_capped(&fifo, 1024);
        let _ = std::fs::remove_file(&fifo);
        assert!(res.is_err(), "FIFO must be rejected without blocking");
    }

    #[test]
    fn validate_tiff_properties_rejects_missing_and_invalid_dimensions() {
        // Missing properties dictionary.
        assert!(validate_tiff_properties(None).is_err());

        // Missing keys.
        let empty = CFDictionary::<CFString, CFNumber>::from_slices(&[], &[]);
        assert!(validate_tiff_properties(Some(empty.as_opaque())).is_err());

        // Negative width.
        let neg = CFNumber::new_f64(-10.0);
        let pos = CFNumber::new_f64(16.0);
        // SAFETY: ImageIO dimension keys are immutable static `CFString` constants.
        let neg_dict = unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[kCGImagePropertyPixelWidth, kCGImagePropertyPixelHeight],
                &[&neg, &pos],
            )
        };
        assert!(validate_tiff_properties(Some(neg_dict.as_opaque())).is_err());

        // Width exceeding u32::MAX.
        let huge = CFNumber::new_f64(f64::from(u32::MAX) + 1024.0);
        // SAFETY: ImageIO dimension keys are immutable static `CFString` constants.
        let huge_dict = unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[kCGImagePropertyPixelWidth, kCGImagePropertyPixelHeight],
                &[&huge, &pos],
            )
        };
        assert!(validate_tiff_properties(Some(huge_dict.as_opaque())).is_err());

        // Wrong runtime type (CFString instead of CFNumber) is safely rejected.
        let bad_val = CFString::from_static_str("not-a-number");
        // SAFETY: ImageIO dimension keys are immutable static `CFString` constants.
        let wrong_type = unsafe {
            CFDictionary::<CFString, CFString>::from_slices(
                &[kCGImagePropertyPixelWidth, kCGImagePropertyPixelHeight],
                &[&bad_val, &bad_val],
            )
        };
        assert!(validate_tiff_properties(Some(wrong_type.as_opaque())).is_err());

        // Valid dimensions + 144 DPI succeed.
        let dpi = CFNumber::new_f64(144.0);
        // SAFETY: ImageIO keys are immutable static `CFString` constants.
        let ok_dict = unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[
                    kCGImagePropertyPixelWidth,
                    kCGImagePropertyPixelHeight,
                    kCGImagePropertyDPIWidth,
                ],
                &[&pos, &pos, &dpi],
            )
        };
        let scale = validate_tiff_properties(Some(ok_dict.as_opaque()))
            .expect("valid properties")
            .expect("DPI scale");
        assert!((scale - 2.0).abs() < 0.01);
    }
}
