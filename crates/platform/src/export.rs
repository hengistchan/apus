//! Cross-platform image encoding and file export utilities.

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use apus_core::coords::PhysicalSize;

use crate::error::PlatformError;

/// Encodes an RGBA8 pixel buffer into PNG bytes in memory.
pub fn encode_rgba_to_png(rgba: &[u8], size: PhysicalSize) -> Result<Vec<u8>, PlatformError> {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, size.width, size.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        // Tag as sRGB so viewers do not guess the color space.
        encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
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

/// Pixel count threshold (~8 MP, e.g. 4K+ or tall scroll captures) above which
/// `save_rgba_as_png` switches from `Filter::Adaptive` to `Filter::Sub` to
/// avoid evaluating all 5 PNG row filters per scanline (2–3x faster disk export
/// with negligible file-size impact).
const LARGE_PNG_PIXEL_THRESHOLD: u64 = 8_000_000;

/// Writes an RGBA8 pixel buffer to `path` as a PNG file.
pub fn save_rgba_as_png(rgba: &[u8], size: PhysicalSize, path: &Path) -> Result<(), PlatformError> {
    let file = File::create(path).map_err(|err| {
        PlatformError::Backend(format!("failed to create {}: {err}", path.display()))
    })?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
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
