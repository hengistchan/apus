//! Cross-platform image encoding and file export utilities.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use apus_core::coords::PhysicalSize;
use apus_core::settings::CaptureColorProfile;

use crate::error::PlatformError;

fn build_png_encoder<W: std::io::Write>(
    writer: W,
    size: PhysicalSize,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
) -> Result<png::Encoder<'static, W>, PlatformError> {
    let mut info = png::Info::with_size(size.width, size.height);
    info.color_type = png::ColorType::Rgba;
    info.bit_depth = png::BitDepth::Eight;
    info.pixel_dims = retina_pixel_dims(scale_factor);
    #[cfg(target_os = "macos")]
    if color_profile == CaptureColorProfile::DisplayP3
        && let Some(icc) = crate::macos::capture::display_p3_icc_profile()
    {
        info.icc_profile = Some(std::borrow::Cow::Borrowed(icc));
        return png::Encoder::with_info(writer, info)
            .map_err(|err| PlatformError::Backend(format!("PNG info error: {err}")));
    }
    let _ = color_profile;
    info.srgb = Some(png::SrgbRenderingIntent::Perceptual);
    png::Encoder::with_info(writer, info)
        .map_err(|err| PlatformError::Backend(format!("PNG info error: {err}")))
}

fn retina_pixel_dims(scale_factor: f64) -> Option<png::PixelDimensions> {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return None;
    }
    let dpi = 72.0 * scale_factor.max(1.0);
    let ppm = (dpi / 0.0254).round() as u32;
    Some(png::PixelDimensions {
        xppu: ppm,
        yppu: ppm,
        unit: png::Unit::Meter,
    })
}

/// Encodes an RGBA8 pixel buffer into PNG bytes in memory.
pub fn encode_rgba_to_png(rgba: &[u8], size: PhysicalSize) -> Result<Vec<u8>, PlatformError> {
    encode_rgba_to_png_with_scale(rgba, size, 1.0)
}

/// Encodes an RGBA8 pixel buffer into PNG bytes in memory with `pHYs` DPI
/// metadata matching `scale_factor` (e.g. 144 DPI at `2.0`).
pub fn encode_rgba_to_png_with_scale(
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
) -> Result<Vec<u8>, PlatformError> {
    encode_rgba_to_png_with_profile(rgba, size, scale_factor, CaptureColorProfile::Srgb)
}

/// Encodes an RGBA8 pixel buffer into PNG bytes in memory with `pHYs` DPI
/// metadata and an explicit [`CaptureColorProfile`] (`sRGB` or `Display P3` ICC).
pub fn encode_rgba_to_png_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
) -> Result<Vec<u8>, PlatformError> {
    let mut out = Vec::new();
    {
        let mut encoder = build_png_encoder(&mut out, size, scale_factor, color_profile)?;
        // Fast compression + Sub filter is ~5-8x faster than Default/Adaptive on
        // Retina screenshots while keeping clipboard PNG size compact.
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
        let mut writer = encoder
            .write_header()
            .map_err(|err| PlatformError::Backend(format!("PNG header error: {err}")))?;
        writer
            .write_image_data(rgba)
            .map_err(|err| PlatformError::Backend(format!("PNG encode error: {err}")))?;
        writer
            .finish()
            .map_err(|err| PlatformError::Backend(format!("PNG finish error: {err}")))?;
    }
    Ok(out)
}

/// Pixel count threshold (~2 MP, e.g. 2x Retina screenshots or tall scroll
/// captures) above which `save_rgba_as_png` switches from `Filter::Adaptive`
/// to `Filter::Sub` to avoid evaluating all 5 PNG row filters per scanline
/// (2–3x faster disk export with negligible file-size impact).
const LARGE_PNG_PIXEL_THRESHOLD: u64 = 2_000_000;

/// Writes an RGBA8 pixel buffer to `path` as a PNG file.
pub fn save_rgba_as_png(rgba: &[u8], size: PhysicalSize, path: &Path) -> Result<(), PlatformError> {
    save_rgba_as_png_with_scale(rgba, size, 1.0, path)
}

/// Writes an RGBA8 pixel buffer to `path` as a PNG file with `pHYs` DPI
/// metadata matching `scale_factor` (e.g. 144 DPI at `2.0`).
pub fn save_rgba_as_png_with_scale(
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
    path: &Path,
) -> Result<(), PlatformError> {
    save_rgba_as_png_with_profile(rgba, size, scale_factor, CaptureColorProfile::Srgb, path)
}

/// Writes an RGBA8 pixel buffer to `path` as a PNG file with `pHYs` DPI
/// metadata and an explicit [`CaptureColorProfile`] (`sRGB` or `Display P3` ICC).
pub fn save_rgba_as_png_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
    path: &Path,
) -> Result<(), PlatformError> {
    let file = File::create(path).map_err(|err| {
        PlatformError::Backend(format!("failed to create {}: {err}", path.display()))
    })?;
    let mut encoder = build_png_encoder(
        BufWriter::with_capacity(256 * 1024, file),
        size,
        scale_factor,
        color_profile,
    )?;
    encoder.set_compression(png::Compression::Balanced);
    let total_pixels = u64::from(size.width) * u64::from(size.height);
    if total_pixels > LARGE_PNG_PIXEL_THRESHOLD {
        encoder.set_filter(png::Filter::Sub);
    } else {
        encoder.set_filter(png::Filter::Adaptive);
    }
    let mut writer = encoder
        .write_header()
        .map_err(|err| PlatformError::Backend(format!("PNG header error: {err}")))?;
    writer
        .write_image_data(rgba)
        .map_err(|err| PlatformError::Backend(format!("PNG write error: {err}")))?;
    writer
        .finish()
        .map_err(|err| PlatformError::Backend(format!("PNG finish error: {err}")))?;
    Ok(())
}

fn validate_rgba_buffer(
    rgba: &[u8],
    size: PhysicalSize,
    format_name: &str,
) -> Result<usize, PlatformError> {
    if size.width == 0 || size.height == 0 {
        return Err(PlatformError::Backend(format!(
            "{format_name} encode error: image dimensions must be non-zero"
        )));
    }
    let expected_len = (size.width as usize)
        .checked_mul(size.height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            PlatformError::Backend(format!("{format_name} encode error: image size overflow"))
        })?;
    if rgba.len() < expected_len {
        return Err(PlatformError::Backend(format!(
            "{format_name} encode error: RGBA buffer too small (got {}, expected {expected_len})",
            rgba.len()
        )));
    }
    Ok(expected_len)
}

/// Composites straight-alpha RGBA8 pixels onto opaque white `(255, 255, 255)`
/// when any pixel has `alpha < 255`, returning `Cow::Borrowed` without
/// allocating for the common opaque fast path.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn flatten_rgba_on_white_if_needed(rgba: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    let has_alpha = rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
    if !has_alpha {
        return std::borrow::Cow::Borrowed(rgba);
    }
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        let inv_a = 255 - a;
        let r = ((u32::from(px[0]) * a + 255 * inv_a + 127) / 255) as u8;
        let g = ((u32::from(px[1]) * a + 255 * inv_a + 127) / 255) as u8;
        let b = ((u32::from(px[2]) * a + 255 * inv_a + 127) / 255) as u8;
        out.extend_from_slice(&[r, g, b, 255]);
    }
    std::borrow::Cow::Owned(out)
}

/// Encodes an RGBA8 pixel buffer into JPEG bytes in memory using the native
/// platform encoder (macOS ImageIO `CGImageDestination`) with the sRGB profile.
///
/// `quality` is clamped to `1..=100` (mapped to `0.01..=1.0`). When
/// `scale_factor` is finite and positive, DPI metadata
/// (`72.0 * scale_factor.max(1.0)`) is embedded in the output. Transparent and
/// translucent pixels are composited onto opaque white `(255, 255, 255)`.
pub fn encode_rgba_to_jpeg(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
) -> Result<Vec<u8>, PlatformError> {
    encode_rgba_to_jpeg_with_profile(rgba, size, quality, scale_factor, CaptureColorProfile::Srgb)
}

/// Encodes an RGBA8 pixel buffer into JPEG bytes in memory with an explicit
/// [`CaptureColorProfile`] (`sRGB` or `Display P3`).
///
/// See [`encode_rgba_to_jpeg`] for `quality`, `scale_factor`, and alpha
/// flattening semantics.
pub fn encode_rgba_to_jpeg_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
) -> Result<Vec<u8>, PlatformError> {
    let expected_len = validate_rgba_buffer(rgba, size, "JPEG")?;
    let clamped_quality = quality.clamp(1, 100);
    #[cfg(target_os = "macos")]
    {
        crate::macos::export::encode_rgba_to_jpeg_macos(
            &rgba[..expected_len],
            size,
            clamped_quality,
            scale_factor,
            color_profile,
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (expected_len, clamped_quality, scale_factor, color_profile);
        Err(PlatformError::Unimplemented("JPEG encoding"))
    }
}

/// Writes an RGBA8 pixel buffer to `path` as a JPEG file with the sRGB profile.
///
/// See [`encode_rgba_to_jpeg`] for `quality` and `scale_factor` semantics.
pub fn save_rgba_as_jpeg(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    path: &Path,
) -> Result<(), PlatformError> {
    save_rgba_as_jpeg_with_profile(
        rgba,
        size,
        quality,
        scale_factor,
        CaptureColorProfile::Srgb,
        path,
    )
}

/// Writes an RGBA8 pixel buffer to `path` as a JPEG file with an explicit
/// [`CaptureColorProfile`] (`sRGB` or `Display P3`).
///
/// See [`encode_rgba_to_jpeg`] for `quality`, `scale_factor`, and alpha
/// flattening semantics.
pub fn save_rgba_as_jpeg_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
    path: &Path,
) -> Result<(), PlatformError> {
    let bytes = encode_rgba_to_jpeg_with_profile(rgba, size, quality, scale_factor, color_profile)?;
    std::fs::write(path, bytes)
        .map_err(|err| PlatformError::Backend(format!("failed to write {}: {err}", path.display())))
}

/// Maximum width or height accepted by the lossless WebP (VP8L) bitstream format.
const MAX_WEBP_DIMENSION: u32 = 16_384;

/// Returns whether `size` can be encoded as WebP at `quality`.
#[must_use]
pub fn webp_dimensions_supported(size: PhysicalSize, quality: u8) -> bool {
    let max_dim = if quality >= 100 {
        MAX_WEBP_DIMENSION
    } else {
        MAX_LOSSY_WEBP_DIMENSION
    };
    size.width > 0 && size.height > 0 && size.width <= max_dim && size.height <= max_dim
}
/// Maximum width or height accepted by `image-webp` 0.2.5 lossy VP8 encoding
/// (its 14-bit frame header masks dimensions with `& 0x3FFF`, turning `16_384` into `0`).
const MAX_LOSSY_WEBP_DIMENSION: u32 = 16_383;

/// Encodes an RGBA8 pixel buffer into WebP bytes in memory using the pure-Rust
/// `image-webp` encoder (cross-platform on macOS, Windows, and Linux) with the
/// default sRGB color profile.
///
/// `quality` is clamped to `1..=100`: `100` selects lossless VP8L encoding
/// (up to `16_384` px per side), while `1..=99` selects lossy VP8 encoding at
/// that quality factor (up to `16_383` px per side).
/// `scale_factor` is accepted for API symmetry with PNG/JPEG export helpers;
/// DPI metadata is not currently embedded in the WebP container.
pub fn encode_rgba_to_webp(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
) -> Result<Vec<u8>, PlatformError> {
    encode_rgba_to_webp_with_profile(rgba, size, quality, scale_factor, CaptureColorProfile::Srgb)
}

/// Encodes an RGBA8 pixel buffer into WebP bytes in memory with an explicit
/// [`CaptureColorProfile`] (`sRGB` or `Display P3` ICC).
///
/// See [`encode_rgba_to_webp`] for `quality`, dimension limits, and
/// `scale_factor` semantics.
pub fn encode_rgba_to_webp_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
) -> Result<Vec<u8>, PlatformError> {
    let _ = scale_factor;
    let expected_len = validate_rgba_buffer(rgba, size, "WebP")?;
    let max_dim = if quality >= 100 {
        MAX_WEBP_DIMENSION
    } else {
        MAX_LOSSY_WEBP_DIMENSION
    };
    if size.width > max_dim || size.height > max_dim {
        return Err(PlatformError::Backend(format!(
            "WebP encode error: dimensions {}x{} exceed {max_dim}",
            size.width, size.height
        )));
    }
    let slice = &rgba[..expected_len];
    let has_alpha = slice.as_chunks::<4>().0.iter().any(|px| px[3] < 255);

    let mut params = image_webp::EncoderParams::default();
    if quality >= 100 {
        params.use_lossy = false;
    } else {
        params.use_lossy = true;
        params.lossy_quality = quality.clamp(1, 99);
    }

    let mut out = Vec::new();
    let mut encoder = image_webp::WebPEncoder::new(&mut out);
    encoder.set_params(params);
    #[cfg(target_os = "macos")]
    if color_profile == CaptureColorProfile::DisplayP3
        && let Some(icc) = crate::macos::capture::display_p3_icc_profile()
    {
        encoder.set_icc_profile(icc.to_vec());
    }
    let _ = color_profile;

    let encode_res = if has_alpha {
        encoder.encode(slice, size.width, size.height, image_webp::ColorType::Rgba8)
    } else {
        let mut rgb = Vec::with_capacity((size.width as usize) * (size.height as usize) * 3);
        for px in slice.as_chunks::<4>().0 {
            rgb.extend_from_slice(&[px[0], px[1], px[2]]);
        }
        encoder.encode(&rgb, size.width, size.height, image_webp::ColorType::Rgb8)
    };
    encode_res.map_err(|err| PlatformError::Backend(format!("WebP encode error: {err}")))?;
    Ok(out)
}

/// Writes an RGBA8 pixel buffer to `path` as a WebP file with the default sRGB
/// color profile.
///
/// See [`encode_rgba_to_webp`] for `quality` and `scale_factor` semantics.
pub fn save_rgba_as_webp(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    path: &Path,
) -> Result<(), PlatformError> {
    save_rgba_as_webp_with_profile(
        rgba,
        size,
        quality,
        scale_factor,
        CaptureColorProfile::Srgb,
        path,
    )
}

/// Reads a PNG `pHYs` chunk as a backing scale factor (`72 DPI` → `1.0`).
///
/// Returns `None` when the chunk is missing, uses a non-meter unit, or
/// encodes a non-finite / non-positive density.
#[must_use]
pub fn png_scale_factor_from_bytes(bytes: &[u8]) -> Option<f64> {
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let reader = decoder.read_info().ok()?;
    let dims = reader.info().pixel_dims?;
    if dims.unit != png::Unit::Meter || dims.xppu == 0 {
        return None;
    }
    let dpi = f64::from(dims.xppu) * 0.0254;
    let scale = dpi / 72.0;
    (scale.is_finite() && scale > 0.0).then_some(scale)
}

/// Maximum single width or height accepted when decoding external PNG/TIFF
/// data. Matches `apus_core::scroll::MAX_SCROLL_HEIGHT_PX` (`32_768`) so
/// legitimate tall scroll captures still decode cleanly.
pub(crate) const MAX_DECODE_DIMENSION: u32 = 32_768;

/// Maximum decoded RGBA8 buffer size accepted when decoding external PNG/TIFF
/// data (256 MiB — covers 8K/6K Retina and tall scroll captures while blocking
/// decompression bombs).
pub(crate) const MAX_DECODE_BYTES: usize = 256 * 1024 * 1024;

/// Validates external image dimensions against [`MAX_DECODE_DIMENSION`] and
/// [`MAX_DECODE_BYTES`], returning the exact tightly packed RGBA8 byte length.
pub(crate) fn validate_decode_dimensions(
    width: u32,
    height: u32,
    format_name: &str,
) -> Result<usize, PlatformError> {
    if width == 0 || height == 0 {
        return Err(PlatformError::Backend(format!(
            "{format_name} decode error: image dimensions must be non-zero"
        )));
    }
    if width > MAX_DECODE_DIMENSION || height > MAX_DECODE_DIMENSION {
        return Err(PlatformError::Backend(format!(
            "{format_name} decode error: dimensions {width}x{height} exceed maximum {MAX_DECODE_DIMENSION}"
        )));
    }
    let rgba_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| {
            PlatformError::Backend(format!("{format_name} decode error: image size overflow"))
        })?;
    if rgba_len > MAX_DECODE_BYTES {
        return Err(PlatformError::Backend(format!(
            "{format_name} decode error: decoded size {rgba_len} bytes exceeds maximum {MAX_DECODE_BYTES}"
        )));
    }
    Ok(rgba_len)
}

/// Decodes PNG bytes into tightly packed RGBA8 pixels.
pub fn decode_png_to_rgba(bytes: &[u8]) -> Result<(PhysicalSize, Vec<u8>), PlatformError> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(bytes),
        png::Limits {
            bytes: MAX_DECODE_BYTES,
        },
    );
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder
        .read_info()
        .map_err(|err| PlatformError::Backend(format!("failed to read PNG: {err}")))?;
    let header_info = reader.info();
    let rgba_len = validate_decode_dimensions(header_info.width, header_info.height, "PNG")?;
    let buf_len = reader.output_buffer_size().ok_or_else(|| {
        PlatformError::Backend("PNG output buffer size is unavailable".to_string())
    })?;
    if buf_len > MAX_DECODE_BYTES {
        return Err(PlatformError::Backend(format!(
            "PNG decode error: output buffer {buf_len} bytes exceeds maximum {MAX_DECODE_BYTES}"
        )));
    }
    let mut buf = vec![0; buf_len];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|err| PlatformError::Backend(format!("failed to decode PNG: {err}")))?;
    let width = info.width;
    let height = info.height;
    let expected_rgba_len = validate_decode_dimensions(width, height, "PNG")?;
    debug_assert_eq!(rgba_len, expected_rgba_len);
    let rgba = match info.color_type {
        png::ColorType::Rgba => {
            buf.truncate(info.buffer_size());
            buf
        }
        png::ColorType::Rgb => {
            let rgb = &buf[..info.buffer_size()];
            let mut rgba = Vec::with_capacity(expected_rgba_len);
            for chunk in rgb.as_chunks::<3>().0 {
                rgba.extend_from_slice(&[chunk[0], chunk[1], chunk[2], 255]);
            }
            rgba
        }
        png::ColorType::Grayscale => {
            let gray = &buf[..info.buffer_size()];
            let mut rgba = Vec::with_capacity(expected_rgba_len);
            for value in gray {
                rgba.extend_from_slice(&[*value, *value, *value, 255]);
            }
            rgba
        }
        png::ColorType::GrayscaleAlpha => {
            let gray = &buf[..info.buffer_size()];
            let mut rgba = Vec::with_capacity(expected_rgba_len);
            for chunk in gray.as_chunks::<2>().0 {
                rgba.extend_from_slice(&[chunk[0], chunk[0], chunk[0], chunk[1]]);
            }
            rgba
        }
        other => {
            return Err(PlatformError::Backend(format!(
                "unsupported PNG color type: {other:?}"
            )));
        }
    };
    Ok((PhysicalSize::new(width, height), rgba))
}

/// Writes an RGBA8 pixel buffer to `path` as a WebP file with an explicit
/// [`CaptureColorProfile`] (`sRGB` or `Display P3` ICC).
///
/// See [`encode_rgba_to_webp`] for `quality`, dimension limits, and
/// `scale_factor` semantics.
pub fn save_rgba_as_webp_with_profile(
    rgba: &[u8],
    size: PhysicalSize,
    quality: u8,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
    path: &Path,
) -> Result<(), PlatformError> {
    let bytes = encode_rgba_to_webp_with_profile(rgba, size, quality, scale_factor, color_profile)?;
    std::fs::write(path, bytes)
        .map_err(|err| PlatformError::Backend(format!("failed to write {}: {err}", path.display())))
}

#[cfg(test)]
mod tests;
