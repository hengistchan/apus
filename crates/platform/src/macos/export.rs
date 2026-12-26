//! macOS native ImageIO encoders (`CGImageDestination`) kept under `src/macos/`
//! so cross-platform `crate::export` remains free of `unsafe` OS FFI.

use apus_core::coords::PhysicalSize;
use apus_core::settings::CaptureColorProfile;
use objc2_core_foundation::{CFData, CFDictionary, CFMutableData, CFNumber, CFString};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceDisplayP3, kCGColorSpaceSRGB,
};
use objc2_image_io::{
    CGImageDestination, kCGImageDestinationLossyCompressionQuality, kCGImagePropertyDPIHeight,
    kCGImagePropertyDPIWidth,
};

use crate::error::PlatformError;
use crate::export::flatten_rgba_on_white_if_needed;

pub(crate) fn encode_rgba_to_jpeg_macos(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
) -> Result<Vec<u8>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("JPEG encode error: row stride overflow".into()))?;
    let effective = flatten_rgba_on_white_if_needed(rgba);
    let cf_len = isize::try_from(effective.len()).map_err(|_| {
        PlatformError::Backend("JPEG encode error: image byte length exceeds CFIndex".into())
    })?;

    // SAFETY: `effective` is valid for `cf_len` bytes while `CFData::new` copies it
    // into an immutable `CFData` buffer.
    let cf_data = unsafe { CFData::new(None, effective.as_ptr(), cf_len) }.ok_or_else(|| {
        PlatformError::Backend("JPEG encode error: failed to create CFData".into())
    })?;
    let provider = CGDataProvider::with_cf_data(Some(&cf_data)).ok_or_else(|| {
        PlatformError::Backend("JPEG encode error: failed to create CGDataProvider".into())
    })?;
    let color_space_name = match color_profile {
        CaptureColorProfile::DisplayP3 => {
            // SAFETY: `kCGColorSpaceDisplayP3` is an immutable CoreGraphics global constant.
            unsafe { kCGColorSpaceDisplayP3 }
        }
        CaptureColorProfile::Srgb => {
            // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global constant.
            unsafe { kCGColorSpaceSRGB }
        }
    };
    let color_space = CGColorSpace::with_name(Some(color_space_name))
        .or_else(CGColorSpace::new_device_rgb)
        .ok_or_else(|| {
            PlatformError::Backend("JPEG encode error: failed to create CGColorSpace".into())
        })?;
    let bitmap_info =
        CGBitmapInfo(CGImageAlphaInfo::NoneSkipLast.0 | CGImageByteOrderInfo::Order32Big.0);

    // SAFETY: `provider` holds `bytes_per_row * height` bytes of 8-bpc RGBx pixels
    // (`Order32Big | NoneSkipLast`) and `decode` is null.
    let image = unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| PlatformError::Backend("JPEG encode error: CGImage::new failed".into()))?;

    let out_data = CFMutableData::new(None, 0).ok_or_else(|| {
        PlatformError::Backend("JPEG encode error: failed to allocate CFMutableData".into())
    })?;
    let uti_jpeg = CFString::from_static_str("public.jpeg");

    // SAFETY: `out_data` and `uti_jpeg` are valid CoreFoundation objects for
    // creating a single-image ImageIO destination.
    let dest = unsafe { CGImageDestination::with_data(&out_data, &uti_jpeg, 1, None) }.ok_or_else(
        || PlatformError::Backend("JPEG encode error: CGImageDestination init failed".into()),
    )?;

    let quality_num = CFNumber::new_f64(f64::from(quality) / 100.0);
    let options = if scale_factor.is_finite() && scale_factor > 0.0 {
        let dpi_num = CFNumber::new_f64(72.0 * scale_factor.max(1.0));
        // SAFETY: ImageIO property keys are immutable static `CFString` constants.
        unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[
                    kCGImageDestinationLossyCompressionQuality,
                    kCGImagePropertyDPIWidth,
                    kCGImagePropertyDPIHeight,
                ],
                &[&quality_num, &dpi_num, &dpi_num],
            )
        }
    } else {
        // SAFETY: `kCGImageDestinationLossyCompressionQuality` is an immutable static `CFString`.
        unsafe {
            CFDictionary::<CFString, CFNumber>::from_slices(
                &[kCGImageDestinationLossyCompressionQuality],
                &[&quality_num],
            )
        }
    };

    // SAFETY: `image` and `options` match the `CFString -> CFNumber` schema
    // expected by `CGImageDestinationAddImage` and `CGImageDestinationFinalize`.
    let finalized = unsafe {
        dest.add_image(&image, Some(options.as_opaque()));
        dest.finalize()
    };
    if !finalized {
        return Err(PlatformError::Backend(
            "JPEG encode error: CGImageDestination finalize failed".into(),
        ));
    }

    // SAFETY: `out_data` is finalized and not mutated while copying bytes out.
    let bytes = unsafe { out_data.as_bytes_unchecked() };
    Ok(bytes.to_vec())
}
