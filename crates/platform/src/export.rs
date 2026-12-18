//! Cross-platform image encoding and file export utilities.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use apus_core::coords::PhysicalSize;

use crate::error::PlatformError;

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
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, size.width, size.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Tag as sRGB so viewers do not guess the color space.
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
        if let Some(dims) = retina_pixel_dims(scale_factor) {
            encoder.set_pixel_dims(Some(dims));
        }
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
    let file = File::create(path).map_err(|err| {
        PlatformError::Backend(format!("failed to create {}: {err}", path.display()))
    })?;
    let mut encoder = png::Encoder::new(
        BufWriter::with_capacity(256 * 1024, file),
        size.width,
        size.height,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
    if let Some(dims) = retina_pixel_dims(scale_factor) {
        encoder.set_pixel_dims(Some(dims));
    }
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_rgba_to_png_with_scale_writes_retina_phys_dpi() {
        let rgba = vec![255_u8; 2 * 2 * 4];
        let bytes = encode_rgba_to_png_with_scale(&rgba, PhysicalSize::new(2, 2), 2.0)
            .expect("encode 2x png");
        let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
        let reader = decoder.read_info().expect("read png info");
        let dims = reader.info().pixel_dims.expect("expected pHYs chunk");
        assert_eq!(dims.unit, png::Unit::Meter);
        assert_eq!(dims.xppu, 5669);
        assert_eq!(dims.yppu, 5669);
    }
}
