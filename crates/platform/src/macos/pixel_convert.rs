//! Fast lossless `CGImage` → straight RGBA8 extraction and BGRA8/RGBA8 swizzle
//! helpers for macOS `ScreenCaptureKit` and `AVAssetImageGenerator` frames.

use std::ffi::c_void;

use apus_core::coords::PhysicalSize;
use apus_core::image::swap_red_blue_in_place;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};

use crate::error::PlatformError;

/// Threshold above which BGRA→RGBA swizzle fans out across worker threads.
const PARALLEL_SWIZZLE_THRESHOLD_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum AlphaMode {
    /// Set alpha to `255` (opaque desktop/region captures, zero-copy `CGImage` eligible).
    ForceOpaque,
    /// Preserve straight alpha channel as-is.
    CopyStraight,
    /// Convert premultiplied RGB (`PremultipliedFirst`) to straight RGBA8.
    Unpremultiply,
}

/// Extracts lossless tightly packed straight 32-bit **RGBA8** pixels from `image`.
///
/// Returns `(pixels, used_fast_path)`. When the `CGImage` is native 32-bit
/// little-endian BGRA at the exact physical resolution (the standard macOS
/// `SCScreenshotManager` format), copies and swizzles BGRA→RGBA directly from
/// `CGDataProvider` in a single pass (parallelized across row chunks via
/// `std::thread::scope` when `total_bytes >= 4 MiB`). Otherwise falls back to
/// a BGRA8 `CGBitmapContext` render plus in-place R/B swap.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn cg_image_to_rgba(
    image: &CGImage,
    size: PhysicalSize,
) -> Result<(Vec<u8>, bool), PlatformError> {
    cg_image_to_rgba_with_mode(image, size, false)
}

/// Extracts opaque (`alpha = 255`) tightly packed 32-bit **RGBA8** pixels from
/// a desktop or screen-region `CGImage`.
///
/// Stripping corner-mask `alpha = 0` pixels returned by `SCScreenshotManager`
/// ensures NSH takes the zero-copy `CGImage` path (`is_opaque == true`) instead
/// of copying and re-premultiplying into an `IOSurface`, and prevents transparent
/// holes in exported PNGs.
pub(crate) fn cg_image_to_opaque_rgba(
    image: &CGImage,
    size: PhysicalSize,
) -> Result<(Vec<u8>, bool), PlatformError> {
    cg_image_to_rgba_with_mode(image, size, true)
}

pub(crate) fn cg_image_to_rgba_with_mode(
    image: &CGImage,
    size: PhysicalSize,
    force_opaque: bool,
) -> Result<(Vec<u8>, bool), PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let row_bytes = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("image row stride overflow".to_string()))?;
    let total_bytes = row_bytes
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("image buffer size overflow".to_string()))?;

    if let Some(rgba) =
        try_extract_native_rgba_direct(image, width, height, row_bytes, total_bytes, force_opaque)
    {
        return Ok((rgba, true));
    }

    // Fallback for non-BGRA8 / 10-bit / mismatched-size images: render into
    // a native BGRA8 CGBitmapContext and swap R/B in-place.
    let mut pixels = vec![0u8; total_bytes];
    // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global string constant.
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .ok_or_else(|| PlatformError::Backend("failed to create sRGB CGColorSpace".to_string()))?;
    let bitmap_info =
        CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;

    // SAFETY: `pixels` has exact capacity `row_bytes * height` and lives for the
    // entire lifetime of `ctx`, which is dropped before swizzling `pixels`.
    let ctx = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            row_bytes,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreate returned null".to_string()))?;

    let rect = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(size.width as f64, size.height as f64),
    );
    CGContext::draw_image(Some(&ctx), rect, Some(image));
    drop(ctx);

    swap_red_blue_in_place(&mut pixels);
    if force_opaque {
        for px in pixels.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    } else {
        for px in pixels.as_chunks_mut::<4>().0 {
            unpremultiply_rgba_pixel(px);
        }
    }
    Ok((pixels, false))
}

fn try_extract_native_rgba_direct(
    image: &CGImage,
    width: usize,
    height: usize,
    row_bytes: usize,
    total_bytes: usize,
    force_opaque: bool,
) -> Option<Vec<u8>> {
    if total_bytes == 0 {
        return Some(Vec::new());
    }
    if CGImage::width(Some(image)) != width
        || CGImage::height(Some(image)) != height
        || CGImage::bits_per_component(Some(image)) != 8
        || CGImage::bits_per_pixel(Some(image)) != 32
    {
        return None;
    }

    let byte_order = CGImage::byte_order_info(Some(image));
    if byte_order != CGImageByteOrderInfo::Order32Little {
        return None;
    }

    let alpha_info = CGImage::alpha_info(Some(image));
    let alpha_mode = if force_opaque {
        match alpha_info {
            CGImageAlphaInfo::PremultipliedFirst
            | CGImageAlphaInfo::First
            | CGImageAlphaInfo::NoneSkipFirst => AlphaMode::ForceOpaque,
            _ => return None,
        }
    } else {
        match alpha_info {
            CGImageAlphaInfo::PremultipliedFirst => AlphaMode::Unpremultiply,
            CGImageAlphaInfo::First => AlphaMode::CopyStraight,
            CGImageAlphaInfo::NoneSkipFirst => AlphaMode::ForceOpaque,
            _ => return None,
        }
    };

    let src_stride = CGImage::bytes_per_row(Some(image));
    if src_stride < row_bytes {
        return None;
    }

    let provider = CGImage::data_provider(Some(image))?;
    let cf_data = CGDataProvider::data(Some(&provider))?;
    let required_src_bytes = src_stride.checked_mul(height)?;

    // Pre-allocate destination BEFORE borrowing `cf_data` bytes.
    let mut rgba = vec![0u8; total_bytes];

    // SAFETY: `cf_data` is an immutable `CFData` returned by `CGDataProviderCopyData`
    // and is not mutated while `src` is borrowed.
    let src = unsafe { cf_data.as_bytes_unchecked() };
    if src.len() < required_src_bytes {
        return None;
    }

    if total_bytes >= PARALLEL_SWIZZLE_THRESHOLD_BYTES && height > 1 {
        let workers = std::thread::available_parallelism()
            .map_or(4, std::num::NonZeroUsize::get)
            .clamp(2, 8);
        let rows_per_chunk = height.div_ceil(workers).max(1);
        let chunk_bytes = rows_per_chunk * row_bytes;
        std::thread::scope(|scope| {
            for (chunk_idx, dst_chunk) in rgba.chunks_mut(chunk_bytes).enumerate() {
                let start_row = chunk_idx * rows_per_chunk;
                scope.spawn(move || {
                    copy_bgra_chunk_to_rgba(
                        src, src_stride, start_row, row_bytes, alpha_mode, dst_chunk,
                    );
                });
            }
        });
    } else {
        copy_bgra_chunk_to_rgba(src, src_stride, 0, row_bytes, alpha_mode, &mut rgba);
    }

    drop(cf_data);
    drop(provider);
    Some(rgba)
}

fn copy_bgra_chunk_to_rgba(
    src: &[u8],
    src_stride: usize,
    start_row: usize,
    row_bytes: usize,
    alpha_mode: AlphaMode,
    dst_chunk: &mut [u8],
) {
    let chunk_rows = dst_chunk.len() / row_bytes;
    for row in 0..chunk_rows {
        let src_off = (start_row + row) * src_stride;
        let src_row = &src[src_off..src_off + row_bytes];
        let dst_row = &mut dst_chunk[row * row_bytes..(row + 1) * row_bytes];
        swizzle_bgra_row_to_rgba(src_row, dst_row, alpha_mode);
    }
}

#[inline]
fn unpremultiply_rgba_pixel(px: &mut [u8; 4]) {
    let a = u16::from(px[3]);
    if a == 255 {
        return;
    }
    if a == 0 {
        px[0] = 0;
        px[1] = 0;
        px[2] = 0;
        return;
    }
    let half = a / 2;
    px[0] = ((u16::from(px[0]) * 255 + half) / a).min(255) as u8;
    px[1] = ((u16::from(px[1]) * 255 + half) / a).min(255) as u8;
    px[2] = ((u16::from(px[2]) * 255 + half) / a).min(255) as u8;
}

#[inline]
fn swizzle_bgra_row_to_rgba(src_row: &[u8], dst_row: &mut [u8], alpha_mode: AlphaMode) {
    let (src_px, _) = src_row.as_chunks::<4>();
    let (dst_px, _) = dst_row.as_chunks_mut::<4>();
    match alpha_mode {
        AlphaMode::ForceOpaque => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = 255;
            }
        }
        AlphaMode::CopyStraight => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
        }
        AlphaMode::Unpremultiply => {
            for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
                *d = [s[2], s[1], s[0], s[3]];
                unpremultiply_rgba_pixel(d);
            }
        }
    }
}
