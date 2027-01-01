//! Pure Rust RGBA8 pixel buffer operations: cropping, sampling, loupe grid, and
//! color formatting.

use std::collections::VecDeque;
use std::sync::OnceLock;

use crate::coords::{PhysicalPoint, PhysicalRect, PhysicalSize};

/// Byte order of tightly packed 32-bit pixels (`4` bytes per pixel).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PixelFormat {
    /// `[R, G, B, A]` — used for PNG export, clipboard encoding, and Vision OCR.
    #[default]
    Rgba8,
    /// `[B, G, R, A]` — native macOS `CGImage` / Metal `RenderImage` layout.
    Bgra8,
}

/// An 8-bit RGBA color sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RgbaColor {
    /// Red channel (`0..=255`).
    pub r: u8,
    /// Green channel (`0..=255`).
    pub g: u8,
    /// Blue channel (`0..=255`).
    pub b: u8,
    /// Alpha channel (`0..=255`).
    pub a: u8,
}

impl RgbaColor {
    /// Creates a new RGBA color.
    #[must_use]
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Formats the color as an uppercase `#RRGGBB` hex string.
    #[must_use]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Parses a `#RRGGBB` (or `RRGGBB`) hex string into an opaque [`RgbaColor`].
    #[must_use]
    pub fn from_hex(hex: &str) -> Option<Self> {
        let trimmed = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        if trimmed.len() != 6 || !trimmed.is_ascii() {
            return None;
        }
        let r = u8::from_str_radix(&trimmed[0..2], 16).ok()?;
        let g = u8::from_str_radix(&trimmed[2..4], 16).ok()?;
        let b = u8::from_str_radix(&trimmed[4..6], 16).ok()?;
        Some(Self::new(r, g, b, 255))
    }

    /// Formats the color as `rgb(R, G, B)`.
    #[must_use]
    pub fn to_rgb_string(self) -> String {
        format!("rgb({}, {}, {})", self.r, self.g, self.b)
    }
}

/// A tightly packed RGBA8 image buffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaImageData {
    /// Dimensions in physical pixels.
    pub size: PhysicalSize,
    /// Tightly packed RGBA8 bytes (`size.width * size.height * 4`).
    pub rgba: Vec<u8>,
}

/// Samples a single pixel from a tightly packed buffer with the given
/// [`PixelFormat`], returning `None` if out of bounds.
#[must_use]
pub fn sample_pixel_with_format(
    pixels: &[u8],
    size: PhysicalSize,
    format: PixelFormat,
    point: PhysicalPoint,
) -> Option<RgbaColor> {
    if point.x < 0 || point.y < 0 {
        return None;
    }
    let x = point.x as u32;
    let y = point.y as u32;
    if x >= size.width || y >= size.height {
        return None;
    }
    let idx = ((y as usize) * (size.width as usize) + (x as usize)) * 4;
    let slice = pixels.get(idx..idx + 4)?;
    Some(match format {
        PixelFormat::Rgba8 => RgbaColor::new(slice[0], slice[1], slice[2], slice[3]),
        PixelFormat::Bgra8 => RgbaColor::new(slice[2], slice[1], slice[0], slice[3]),
    })
}

/// Samples a single pixel from an RGBA8 buffer, returning `None` if out of bounds.
#[must_use]
pub fn sample_pixel(rgba: &[u8], size: PhysicalSize, point: PhysicalPoint) -> Option<RgbaColor> {
    sample_pixel_with_format(rgba, size, PixelFormat::Rgba8, point)
}

/// Crops `rect` out of a tightly packed buffer of any [`PixelFormat`] and
/// returns tightly packed lossless **RGBA8** pixels (`size.width * size.height * 4`).
///
/// When `format == PixelFormat::Bgra8`, channel swapping happens only for the
/// cropped selection region rather than the entire Retina display frame, and
/// parallelizes across worker threads when the output exceeds 4 MiB.
#[must_use]
pub fn crop_to_rgba(
    pixels: &[u8],
    size: PhysicalSize,
    format: PixelFormat,
    rect: PhysicalRect,
) -> Option<RgbaImageData> {
    crop_pixels(pixels, size, format, PixelFormat::Rgba8, rect)
}

/// Crops `rect` out of a tightly packed buffer of any [`PixelFormat`] and
/// returns tightly packed **BGRA8** pixels (`size.width * size.height * 4`)
/// without channel swapping when `format == PixelFormat::Bgra8`.
///
/// Ideal for channel-order-invariant preview passes (box blur, mosaic) that
/// upload directly into BGRA8 GPU textures.
#[must_use]
pub fn crop_to_bgra(
    pixels: &[u8],
    size: PhysicalSize,
    format: PixelFormat,
    rect: PhysicalRect,
) -> Option<RgbaImageData> {
    crop_pixels(pixels, size, format, PixelFormat::Bgra8, rect)
}

fn crop_pixels(
    pixels: &[u8],
    size: PhysicalSize,
    src_format: PixelFormat,
    dst_format: PixelFormat,
    rect: PhysicalRect,
) -> Option<RgbaImageData> {
    let expected_len = (size.width as usize)
        .checked_mul(size.height as usize)?
        .checked_mul(4)?;
    if pixels.len() < expected_len {
        return None;
    }

    let x1 = rect.x.clamp(0, size.width as i32) as u32;
    let y1 = rect.y.clamp(0, size.height as i32) as u32;
    let x2 = rect
        .x
        .saturating_add(rect.width as i32)
        .clamp(0, size.width as i32) as u32;
    let y2 = rect
        .y
        .saturating_add(rect.height as i32)
        .clamp(0, size.height as i32) as u32;

    if x2 <= x1 || y2 <= y1 {
        return None;
    }

    let out_w = x2 - x1;
    let out_h = y2 - y1;
    let src_stride = (size.width as usize) * 4;
    let row_bytes = (out_w as usize) * 4;
    let total_bytes = row_bytes.checked_mul(out_h as usize)?;
    let x_off = (x1 as usize) * 4;
    let y_start = y1 as usize;
    let out_rows = out_h as usize;

    let mut out = vec![0_u8; total_bytes];
    if src_format != dst_format {
        if total_bytes >= PARALLEL_SWIZZLE_THRESHOLD_BYTES && out_rows > 1 {
            let threads = std::thread::available_parallelism()
                .map_or(4, std::num::NonZeroUsize::get)
                .clamp(1, 8)
                .min(out_rows);
            if threads > 1 {
                let rows_per_chunk = out_rows.div_ceil(threads).max(1);
                let chunk_bytes = rows_per_chunk * row_bytes;
                std::thread::scope(|s| {
                    for (chunk_idx, dst_chunk) in out.chunks_mut(chunk_bytes).enumerate() {
                        let base_row = y_start + chunk_idx * rows_per_chunk;
                        s.spawn(move || {
                            for (r, dst_row) in dst_chunk.chunks_exact_mut(row_bytes).enumerate() {
                                let start = (base_row + r) * src_stride + x_off;
                                swizzle_rb_copy_chunk(&pixels[start..start + row_bytes], dst_row);
                            }
                        });
                    }
                });
            } else {
                for (r, dst_row) in out.chunks_exact_mut(row_bytes).enumerate() {
                    let start = (y_start + r) * src_stride + x_off;
                    swizzle_rb_copy_chunk(&pixels[start..start + row_bytes], dst_row);
                }
            }
        } else {
            for (r, dst_row) in out.chunks_exact_mut(row_bytes).enumerate() {
                let start = (y_start + r) * src_stride + x_off;
                swizzle_rb_copy_chunk(&pixels[start..start + row_bytes], dst_row);
            }
        }
    } else {
        for (r, dst_row) in out.chunks_exact_mut(row_bytes).enumerate() {
            let start = (y_start + r) * src_stride + x_off;
            dst_row.copy_from_slice(&pixels[start..start + row_bytes]);
        }
    }

    Some(RgbaImageData {
        size: PhysicalSize::new(out_w, out_h),
        rgba: out,
    })
}

/// Crops `rect` out of an RGBA8 frame buffer, clamping cleanly to `[0, size]`.
///
/// Returns `None` if the clamped region has zero width or height, or if `rgba`
/// is smaller than `size.width * size.height * 4`.
#[must_use]
pub fn crop_rgba(rgba: &[u8], size: PhysicalSize, rect: PhysicalRect) -> Option<RgbaImageData> {
    crop_to_rgba(rgba, size, PixelFormat::Rgba8, rect)
}

/// Extracts a `(2 * radius + 1) x (2 * radius + 1)` grid of pixel colors centered
/// on `center` from a buffer with the given [`PixelFormat`].
///
/// Pixels outside the image bounds are filled with opaque black.
#[must_use]
pub fn extract_loupe_grid_with_format(
    pixels: &[u8],
    size: PhysicalSize,
    format: PixelFormat,
    center: PhysicalPoint,
    radius: i32,
) -> Vec<RgbaColor> {
    let radius = radius.max(0);
    let side = (radius * 2 + 1) as usize;
    let mut grid = Vec::with_capacity(side * side);
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let color = sample_pixel_with_format(
                pixels,
                size,
                format,
                PhysicalPoint::new(center.x + dx, center.y + dy),
            )
            .unwrap_or(RgbaColor::new(0, 0, 0, 255));
            grid.push(color);
        }
    }
    grid
}

/// Extracts a `(2 * radius + 1) x (2 * radius + 1)` grid of pixel colors centered
/// on `center` for rendering the circular pixel loupe.
///
/// Pixels outside the image bounds are filled with opaque black.
#[must_use]
pub fn extract_loupe_grid(
    rgba: &[u8],
    size: PhysicalSize,
    center: PhysicalPoint,
    radius: i32,
) -> Vec<RgbaColor> {
    extract_loupe_grid_with_format(rgba, size, PixelFormat::Rgba8, center, radius)
}

/// Minimum byte buffer size (`4 MiB`) to fan out BGRA↔RGBA channel swizzling
/// across worker threads via `std::thread::scope`.
const PARALLEL_SWIZZLE_THRESHOLD_BYTES: usize = 4 * 1024 * 1024;

#[inline]
fn swizzle_rb_copy_chunk(src: &[u8], dst: &mut [u8]) {
    let (src_px, src_rem) = src.as_chunks::<4>();
    let (dst_px, dst_rem) = dst.as_chunks_mut::<4>();
    for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
        *d = [s[2], s[1], s[0], s[3]];
    }
    if !src_rem.is_empty() {
        dst_rem.copy_from_slice(src_rem);
    }
}

/// Swaps red and blue channels in place for a tightly packed 32-bit buffer
/// (`RGBA8 <-> BGRA8`, lossless).
///
/// Buffers smaller than `4 MiB` run single-threaded; larger Retina/5K buffers
/// parallelize across worker threads via `std::thread::scope`.
pub fn swap_red_blue_in_place(pixels: &mut [u8]) {
    if pixels.len() < PARALLEL_SWIZZLE_THRESHOLD_BYTES {
        swap_rb_in_place_chunk(pixels);
        return;
    }

    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    if threads <= 1 {
        swap_rb_in_place_chunk(pixels);
        return;
    }

    let total_pixels = pixels.len() / 4;
    let chunk_pixels = total_pixels.div_ceil(threads).max(16);
    let chunk_bytes = chunk_pixels * 4;

    std::thread::scope(|s| {
        for chunk in pixels.chunks_mut(chunk_bytes) {
            s.spawn(move || {
                swap_rb_in_place_chunk(chunk);
            });
        }
    });
}

#[inline]
fn swap_rb_in_place_chunk(pixels: &mut [u8]) {
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
}

/// Converts a tightly packed BGRA8 buffer into a newly allocated RGBA8 buffer
/// in a single copy-and-swizzle pass (lossless).
///
/// Buffers smaller than `4 MiB` take a deterministic single-threaded 4-byte
/// chunked fast path; buffers `>= 4 MiB` parallelize across worker threads via
/// `std::thread::scope`.
#[must_use]
pub fn bgra_to_rgba_vec(bgra: &[u8]) -> Vec<u8> {
    if bgra.is_empty() {
        return Vec::new();
    }
    let mut out = vec![0_u8; bgra.len()];
    if bgra.len() < PARALLEL_SWIZZLE_THRESHOLD_BYTES {
        swizzle_rb_copy_chunk(bgra, &mut out);
        return out;
    }

    let threads = std::thread::available_parallelism()
        .map_or(4, std::num::NonZeroUsize::get)
        .clamp(1, 8);
    if threads <= 1 {
        swizzle_rb_copy_chunk(bgra, &mut out);
        return out;
    }

    let total_pixels = bgra.len() / 4;
    let chunk_pixels = total_pixels.div_ceil(threads).max(16);
    let chunk_bytes = chunk_pixels * 4;

    std::thread::scope(|s| {
        for (src_chunk, dst_chunk) in bgra.chunks(chunk_bytes).zip(out.chunks_mut(chunk_bytes)) {
            s.spawn(move || {
                swizzle_rb_copy_chunk(src_chunk, dst_chunk);
            });
        }
    });

    out
}

/// Converts a tightly packed RGBA8 buffer into BGRA8 (e.g. for BGRA8 GPU
/// texture upload or `CVPixelBuffer` submission).
#[must_use]
pub fn rgba_to_bgra(rgba: &[u8]) -> Vec<u8> {
    bgra_to_rgba_vec(rgba)
}

/// Converts a tightly packed BGRA8 buffer into RGBA8 (lossless).
#[must_use]
pub fn bgra_to_rgba(bgra: &[u8]) -> Vec<u8> {
    bgra_to_rgba_vec(bgra)
}

/// Single-pass exact 2:1 box-average downsampler from tightly packed **BGRA8**
/// to tightly packed **RGBA8** (`(w/2, h/2)`, clamping odd trailing edges).
///
/// Averages each 2×2 physical pixel block in integer arithmetic while swapping
/// B↔R on the fly, producing equivalent 4:4:4 chroma from 4:2:0 H.264 frames
/// with zero intermediate full-resolution copy.
#[must_use]
pub fn downsample_bgra_2x_box(src_bgra: &[u8], src_size: PhysicalSize) -> Option<RgbaImageData> {
    let stride = (src_size.width as usize).checked_mul(4)?;
    downsample_bgra_2x_box_strided(src_bgra, src_size, stride)
}

/// Strided variant of [`downsample_bgra_2x_box`] for row-padded pixel buffers
/// (e.g. macOS `CVPixelBuffer` from `AVAssetReader`).
#[must_use]
pub fn downsample_bgra_2x_box_strided(
    src_bgra: &[u8],
    src_size: PhysicalSize,
    src_bytes_per_row: usize,
) -> Option<RgbaImageData> {
    let sw = src_size.width as usize;
    let sh = src_size.height as usize;
    let min_row_bytes = sw.checked_mul(4)?;
    if sw == 0 || sh == 0 || src_bytes_per_row < min_row_bytes {
        return None;
    }
    let required = (sh - 1)
        .checked_mul(src_bytes_per_row)?
        .checked_add(min_row_bytes)?;
    if src_bgra.len() < required {
        return None;
    }

    let dw = (sw / 2).max(1);
    let dh = (sh / 2).max(1);
    let mut out = vec![0_u8; dw * dh * 4];

    for dy in 0..dh {
        let sy0 = (dy * 2).min(sh - 1);
        let sy1 = (sy0 + 1).min(sh - 1);
        let row0 = &src_bgra[sy0 * src_bytes_per_row..sy0 * src_bytes_per_row + min_row_bytes];
        let row1 = &src_bgra[sy1 * src_bytes_per_row..sy1 * src_bytes_per_row + min_row_bytes];
        let dst_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];

        if sw >= 2 {
            let pair_bytes = dw * 8;
            for ((p0, p1), dst) in row0[..pair_bytes]
                .as_chunks::<8>()
                .0
                .iter()
                .zip(row1[..pair_bytes].as_chunks::<8>().0.iter())
                .zip(dst_row.as_chunks_mut::<4>().0.iter_mut())
            {
                let b =
                    u32::from(p0[0]) + u32::from(p0[4]) + u32::from(p1[0]) + u32::from(p1[4]) + 2;
                let g =
                    u32::from(p0[1]) + u32::from(p0[5]) + u32::from(p1[1]) + u32::from(p1[5]) + 2;
                let r =
                    u32::from(p0[2]) + u32::from(p0[6]) + u32::from(p1[2]) + u32::from(p1[6]) + 2;
                let a =
                    u32::from(p0[3]) + u32::from(p0[7]) + u32::from(p1[3]) + u32::from(p1[7]) + 2;
                *dst = [
                    (r >> 2) as u8,
                    (g >> 2) as u8,
                    (b >> 2) as u8,
                    (a >> 2) as u8,
                ];
            }
        } else {
            let b = (u32::from(row0[0]) * 2 + u32::from(row1[0]) * 2 + 2) >> 2;
            let g = (u32::from(row0[1]) * 2 + u32::from(row1[1]) * 2 + 2) >> 2;
            let r = (u32::from(row0[2]) * 2 + u32::from(row1[2]) * 2 + 2) >> 2;
            let a = (u32::from(row0[3]) * 2 + u32::from(row1[3]) * 2 + 2) >> 2;
            dst_row.copy_from_slice(&[r as u8, g as u8, b as u8, a as u8]);
        }
    }

    Some(RgbaImageData {
        size: PhysicalSize::new(dw as u32, dh as u32),
        rgba: out,
    })
}

/// Fast single-pass bilinear resizer from row-padded **BGRA8** directly to
/// tightly packed **RGBA8** (`dst_size`), handling 1:1 copy, exact 2:1 box
/// downscale, or arbitrary downscale ratios cleanly.
#[must_use]
pub fn resize_bgra_strided_to_rgba(
    src_bgra: &[u8],
    src_size: PhysicalSize,
    src_bytes_per_row: usize,
    dst_size: PhysicalSize,
) -> Option<RgbaImageData> {
    let sw = src_size.width as usize;
    let sh = src_size.height as usize;
    let dw = dst_size.width as usize;
    let dh = dst_size.height as usize;
    let min_row_bytes = sw.checked_mul(4)?;
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src_bytes_per_row < min_row_bytes {
        return None;
    }
    let required = (sh - 1)
        .checked_mul(src_bytes_per_row)?
        .checked_add(min_row_bytes)?;
    if src_bgra.len() < required {
        return None;
    }

    // Fast path 1: 1:1 native copy with B<->R swap.
    if sw == dw && sh == dh {
        if src_bytes_per_row == min_row_bytes {
            return Some(RgbaImageData {
                size: dst_size,
                rgba: bgra_to_rgba_vec(&src_bgra[..min_row_bytes * sh]),
            });
        }
        let mut out = vec![0_u8; dw * dh * 4];
        for y in 0..dh {
            let src_row = &src_bgra[y * src_bytes_per_row..y * src_bytes_per_row + min_row_bytes];
            let dst_row = &mut out[y * dw * 4..(y + 1) * dw * 4];
            swizzle_rb_copy_chunk(src_row, dst_row);
        }
        return Some(RgbaImageData {
            size: dst_size,
            rgba: out,
        });
    }

    // Fast path 2: Exact 2:1 integer box average.
    if (sw / 2).max(1) == dw && (sh / 2).max(1) == dh {
        return downsample_bgra_2x_box_strided(src_bgra, src_size, src_bytes_per_row);
    }

    // General path: fixed-point bilinear resize with BGRA -> RGBA swap.
    let scale_x = sw as f64 / dw as f64;
    let mut x_lut: Vec<(usize, usize, u32, u32)> = Vec::with_capacity(dw);
    for dx in 0..dw {
        let sx_f = ((dx as f64 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f64);
        let x0 = sx_f.floor() as usize;
        let x1 = (x0 + 1).min(sw - 1);
        let fx = ((sx_f - x0 as f64) * 256.0).round() as u32;
        x_lut.push((x0, x1, 256 - fx, fx));
    }

    let scale_y = sh as f64 / dh as f64;
    let dst_row_bytes = dw.checked_mul(4)?;
    let out_len = dst_row_bytes.checked_mul(dh)?;
    let mut out = vec![0_u8; out_len];
    for dy in 0..dh {
        let sy_f = ((dy as f64 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f64);
        let y0 = sy_f.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let fy = ((sy_f - y0 as f64) * 256.0).round() as u32;
        let inv_fy = 256 - fy;
        let (r0_px, _) = src_bgra[y0 * src_bytes_per_row..y0 * src_bytes_per_row + min_row_bytes]
            .as_chunks::<4>();
        let (r1_px, _) = src_bgra[y1 * src_bytes_per_row..y1 * src_bytes_per_row + min_row_bytes]
            .as_chunks::<4>();
        let dst_row = &mut out[dy * dst_row_bytes..(dy + 1) * dst_row_bytes];

        for (dst_px, &(x0, x1, inv_fx, fx)) in
            dst_row.as_chunks_mut::<4>().0.iter_mut().zip(x_lut.iter())
        {
            let w00 = inv_fx * inv_fy;
            let w10 = fx * inv_fy;
            let w01 = inv_fx * fy;
            let w11 = fx * fy;
            let p00 = r0_px[x0];
            let p10 = r0_px[x1];
            let p01 = r1_px[x0];
            let p11 = r1_px[x1];
            let b = (u32::from(p00[0]) * w00
                + u32::from(p10[0]) * w10
                + u32::from(p01[0]) * w01
                + u32::from(p11[0]) * w11
                + 32_768)
                >> 16;
            let g = (u32::from(p00[1]) * w00
                + u32::from(p10[1]) * w10
                + u32::from(p01[1]) * w01
                + u32::from(p11[1]) * w11
                + 32_768)
                >> 16;
            let r = (u32::from(p00[2]) * w00
                + u32::from(p10[2]) * w10
                + u32::from(p01[2]) * w01
                + u32::from(p11[2]) * w11
                + 32_768)
                >> 16;
            let a = (u32::from(p00[3]) * w00
                + u32::from(p10[3]) * w10
                + u32::from(p01[3]) * w01
                + u32::from(p11[3]) * w11
                + 32_768)
                >> 16;
            *dst_px = [r as u8, g as u8, b as u8, a as u8];
        }
    }

    Some(RgbaImageData {
        size: dst_size,
        rgba: out,
    })
}

/// Evaluates the Lanczos-3 reconstruction kernel at distance `x`.
#[inline]
fn lanczos3(x: f64) -> f64 {
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax >= 3.0 {
        0.0
    } else {
        let pi_x = std::f64::consts::PI * ax;
        let pi_x3 = pi_x / 3.0;
        (pi_x.sin() / pi_x) * (pi_x3.sin() / pi_x3)
    }
}

/// Streaming separable Lanczos-3 resampler for tightly packed RGBA8 rows.
///
/// Calls `read_row(sy)` for each required source row `sy` in `0..src.height`
/// while keeping a bounded ring buffer of `~ceil(6 * scale_y)` horizontally
/// filtered rows in memory so large Retina/5K downscales avoid allocating a
/// full-height intermediate `f32` buffer. Rows for which `read_row` returns
/// `None` (or a slice shorter than `src.width * 4` bytes) are treated as
/// transparent black.
#[must_use]
pub(crate) fn resample_rgba_lanczos3_rows<'a, F>(
    src: PhysicalSize,
    dst: PhysicalSize,
    mut read_row: F,
) -> Option<RgbaImageData>
where
    F: FnMut(u32) -> Option<&'a [u8]>,
{
    if src.width == 0 || src.height == 0 || dst.width == 0 || dst.height == 0 {
        return None;
    }

    let sw = src.width as usize;
    let sh = src.height as usize;
    let dw = dst.width as usize;
    let dh = dst.height as usize;
    let row_bytes = sw.checked_mul(4)?;
    let out_len = dw.checked_mul(dh)?.checked_mul(4)?;

    // Precompute flat contiguous horizontal tap tables (2 allocations total
    // instead of `dw` per-column heap vectors).
    let scale_x = sw as f64 / dw as f64;
    let inv_filter_x = 1.0 / scale_x.max(1.0);
    let support_x = 3.0 * scale_x.max(1.0);
    let est_taps_per_col = ((support_x.ceil() as usize) * 2 + 2).max(7);
    let mut x_weights: Vec<f32> = Vec::with_capacity(dw.saturating_mul(est_taps_per_col));
    let mut x_spans: Vec<(usize, usize, usize)> = Vec::with_capacity(dw);
    for dx in 0..dw {
        let center = (dx as f64 + 0.5) * scale_x - 0.5;
        let left = (center - support_x).floor().max(0.0) as usize;
        let right = (center + support_x).ceil().min((sw - 1) as f64) as usize;
        let w_start = x_weights.len();
        let mut sum = 0.0;
        for sx in left..=right {
            let w = lanczos3((sx as f64 - center) * inv_filter_x);
            let wf = if w.abs() > 1e-6 {
                sum += w;
                w as f32
            } else {
                0.0
            };
            x_weights.push(wf);
        }
        let tap_len = right - left + 1;
        let inv = if sum.abs() > 1e-9 {
            (1.0 / sum) as f32
        } else {
            1.0
        };
        for w in &mut x_weights[w_start..w_start + tap_len] {
            *w *= inv;
        }
        x_spans.push((left * 4, w_start, tap_len));
    }

    let scale_y = sh as f64 / dh as f64;
    let inv_filter_y = 1.0 / scale_y.max(1.0);
    let support_y = 3.0 * scale_y.max(1.0);
    let max_y_taps = ((support_y.ceil() as usize) * 2 + 2).max(8);
    let mut horiz_ring: VecDeque<(usize, Vec<f32>)> = VecDeque::with_capacity(max_y_taps);
    let mut spare_rows: Vec<Vec<f32>> = Vec::new();
    let mut y_weights: Vec<(usize, f32)> = Vec::with_capacity(max_y_taps);
    let mut acc_row = vec![0.0_f32; dw * 4];
    let mut next_sy_to_fill = 0_usize;

    let mut out = vec![0u8; out_len];
    for dy in 0..dh {
        let center = (dy as f64 + 0.5) * scale_y - 0.5;
        let top = (center - support_y).floor().max(0.0) as usize;
        let bottom = (center + support_y).ceil().min((sh - 1) as f64) as usize;

        while let Some(&(front_sy, _)) = horiz_ring.front() {
            if front_sy < top {
                if let Some((_, buf)) = horiz_ring.pop_front() {
                    spare_rows.push(buf);
                }
            } else {
                break;
            }
        }
        if next_sy_to_fill < top {
            next_sy_to_fill = top;
        }
        while next_sy_to_fill <= bottom {
            let sy = next_sy_to_fill;
            next_sy_to_fill += 1;
            let mut hrow = spare_rows.pop().unwrap_or_else(|| vec![0.0_f32; dw * 4]);
            if let Some(src_row) = read_row(sy as u32)
                && src_row.len() >= row_bytes
            {
                let src_row = &src_row[..row_bytes];
                for (&(left_off, w_start, tap_len), dst_px) in
                    x_spans.iter().zip(hrow.as_chunks_mut::<4>().0.iter_mut())
                {
                    let mut acc = [0.0_f32; 4];
                    let src_span = &src_row[left_off..left_off + tap_len * 4];
                    let w_span = &x_weights[w_start..w_start + tap_len];
                    for (px, &w) in src_span.as_chunks::<4>().0.iter().zip(w_span.iter()) {
                        acc[0] += f32::from(px[0]) * w;
                        acc[1] += f32::from(px[1]) * w;
                        acc[2] += f32::from(px[2]) * w;
                        acc[3] += f32::from(px[3]) * w;
                    }
                    *dst_px = acc;
                }
            } else {
                hrow.fill(0.0);
            }
            horiz_ring.push_back((sy, hrow));
        }

        y_weights.clear();
        let mut y_sum = 0.0;
        for sy in top..=bottom {
            let w = lanczos3((sy as f64 - center) * inv_filter_y);
            if w.abs() > 1e-6 {
                y_weights.push((sy - top, w as f32));
                y_sum += w;
            }
        }
        let y_inv = if y_sum.abs() > 1e-9 {
            (1.0 / y_sum) as f32
        } else {
            1.0
        };

        // Vectorizable vertical convolution: resolve `VecDeque` slices once per
        // vertical tap and accumulate across contiguous `dw * 4` `f32` lanes.
        acc_row.fill(0.0);
        for &(ring_idx, w) in &y_weights {
            if let Some((_, hrow)) = horiz_ring.get(ring_idx) {
                let nw = w * y_inv;
                for (a, &v) in acc_row.iter_mut().zip(hrow.iter()) {
                    *a += v * nw;
                }
            }
        }

        let dst_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];
        for (dst_b, &val) in dst_row.iter_mut().zip(acc_row.iter()) {
            *dst_b = val.round().clamp(0.0, 255.0) as u8;
        }
    }

    Some(RgbaImageData {
        size: dst,
        rgba: out,
    })
}

/// High-quality separable Lanczos-3 downsampler for RGBA8 buffers (used to
/// produce crisp 0.5x mipmaps for downscaled Smart Pin windows without GPU
/// bilinear aliasing).
#[must_use]
pub fn downsample_rgba_lanczos3(
    rgba: &[u8],
    src: PhysicalSize,
    dst: PhysicalSize,
) -> Option<RgbaImageData> {
    let row_bytes = (src.width as usize).checked_mul(4)?;
    let expected = row_bytes.checked_mul(src.height as usize)?;
    if rgba.len() < expected {
        return None;
    }

    resample_rgba_lanczos3_rows(src, dst, |sy| {
        let start = sy as usize * row_bytes;
        rgba.get(start..start + row_bytes)
    })
}

/// Precomputed per-pixel lookup entry for fast, zero-float circular loupe
/// rasterization at a fixed `220 × 220` Retina diameter (`11 × 11` grid).
#[derive(Clone, Copy)]
struct LoupeLutEntry {
    /// Grid cell index (`0..121`).
    cell_idx: u8,
    /// Analytical anti-aliased circular alpha (`0` outside circle).
    alpha: u8,
    /// `0` = pixel color, `1` = subtle gridline, `2` = outer black reticle, `3` = inner white reticle.
    kind: u8,
}

const LOUPE_DIM: usize = 220;
const LOUPE_SIDE: usize = 11;

fn loupe_lut_220x11() -> &'static [LoupeLutEntry] {
    static LUT: OnceLock<Vec<LoupeLutEntry>> = OnceLock::new();
    LUT.get_or_init(|| {
        let dim_f = LOUPE_DIM as f32;
        let center_f = dim_f * 0.5;
        let radius = center_f - 0.5;
        let cell_px = dim_f / (LOUPE_SIDE as f32);
        let center_cell = LOUPE_SIDE / 2;
        let ring_w = (cell_px / 10.0).round().max(1.0);

        let mut lut = Vec::with_capacity(LOUPE_DIM * LOUPE_DIM);
        for py in 0..LOUPE_DIM {
            let dy = (py as f32 + 0.5) - center_f;
            let row = (((py as f32) / cell_px).floor() as usize).min(LOUPE_SIDE - 1);
            let local_y = (py as f32) - (row as f32) * cell_px;

            for px_x in 0..LOUPE_DIM {
                let dx = (px_x as f32 + 0.5) - center_f;
                let dist = (dx * dx + dy * dy).sqrt();
                if dist >= radius + 0.75 {
                    lut.push(LoupeLutEntry {
                        cell_idx: 0,
                        alpha: 0,
                        kind: 0,
                    });
                    continue;
                }
                let alpha = if dist <= radius - 0.75 {
                    255u8
                } else {
                    let t = (radius + 0.75 - dist) / 1.5;
                    (t.clamp(0.0, 1.0) * 255.0).round() as u8
                };

                let col = (((px_x as f32) / cell_px).floor() as usize).min(LOUPE_SIDE - 1);
                let local_x = (px_x as f32) - (col as f32) * cell_px;

                let kind = if row == center_cell && col == center_cell {
                    let edge_dist = local_x
                        .min(cell_px - 1.0 - local_x)
                        .min(local_y)
                        .min(cell_px - 1.0 - local_y);
                    if edge_dist < ring_w {
                        2
                    } else if edge_dist < ring_w * 2.0 {
                        3
                    } else {
                        0
                    }
                } else if local_x < 1.0 || local_y < 1.0 {
                    1
                } else {
                    0
                };

                lut.push(LoupeLutEntry {
                    cell_idx: (row * LOUPE_SIDE + col) as u8,
                    alpha,
                    kind,
                });
            }
        }
        lut
    })
}

/// Rasterizes an `11 × 11` pixel grid into a Retina-sharp `220 × 220`
/// analytically circular-clipped **BGRA8** buffer using a one-time precomputed
/// lookup table (zero per-frame `sqrt` or floating-point math).
#[must_use]
pub fn rasterize_loupe_bgra_220(grid: &[RgbaColor]) -> Vec<u8> {
    let mut bgra = vec![0u8; LOUPE_DIM * LOUPE_DIM * 4];
    if grid.len() < LOUPE_SIDE * LOUPE_SIDE {
        return bgra;
    }

    let lut = loupe_lut_220x11();
    for (dst, entry) in bgra.as_chunks_mut::<4>().0.iter_mut().zip(lut.iter()) {
        if entry.alpha == 0 {
            continue;
        }
        let (b, g, r) = match entry.kind {
            2 => (0, 0, 0),
            3 => (255, 255, 255),
            1 => {
                let c = grid[entry.cell_idx as usize];
                (
                    ((u16::from(c.b) * 212) >> 8) as u8,
                    ((u16::from(c.g) * 212) >> 8) as u8,
                    ((u16::from(c.r) * 212) >> 8) as u8,
                )
            }
            _ => {
                let c = grid[entry.cell_idx as usize];
                (c.b, c.g, c.r)
            }
        };
        dst[0] = b;
        dst[1] = g;
        dst[2] = r;
        dst[3] = entry.alpha;
    }

    bgra
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_buffer_4x4() -> (PhysicalSize, Vec<u8>) {
        let size = PhysicalSize::new(4, 4);
        let mut rgba = Vec::with_capacity(4 * 4 * 4);
        for y in 0..4u8 {
            for x in 0..4u8 {
                rgba.extend_from_slice(&[x * 50, y * 50, 128, 255]);
            }
        }
        (size, rgba)
    }

    #[test]
    fn sample_and_format_color() {
        let (size, rgba) = test_buffer_4x4();
        let c = sample_pixel(&rgba, size, PhysicalPoint::new(2, 3)).unwrap();
        assert_eq!(c, RgbaColor::new(100, 150, 128, 255));
        assert_eq!(c.to_hex(), "#649680");
        assert_eq!(c.to_rgb_string(), "rgb(100, 150, 128)");
        assert!(sample_pixel(&rgba, size, PhysicalPoint::new(-1, 0)).is_none());
        assert!(sample_pixel(&rgba, size, PhysicalPoint::new(4, 0)).is_none());
    }

    #[test]
    fn crop_clamps_and_copies_expected_pixels() {
        let (size, rgba) = test_buffer_4x4();
        let cropped = crop_rgba(&rgba, size, PhysicalRect::new(1, 1, 10, 2)).unwrap();
        assert_eq!(cropped.size, PhysicalSize::new(3, 2));
        // Top-left of crop corresponds to (1, 1) -> [50, 50, 128, 255]
        assert_eq!(
            sample_pixel(&cropped.rgba, cropped.size, PhysicalPoint::new(0, 0)),
            Some(RgbaColor::new(50, 50, 128, 255))
        );
        // Bottom-right of crop corresponds to (3, 2) -> [150, 100, 128, 255]
        assert_eq!(
            sample_pixel(&cropped.rgba, cropped.size, PhysicalPoint::new(2, 1)),
            Some(RgbaColor::new(150, 100, 128, 255))
        );
    }

    #[test]
    fn loupe_grid_extracts_centered_patch_with_edge_padding() {
        let (size, rgba) = test_buffer_4x4();
        let grid = extract_loupe_grid(&rgba, size, PhysicalPoint::new(0, 0), 1);
        assert_eq!(grid.len(), 9);
        // (-1, -1) out of bounds -> opaque black
        assert_eq!(grid[0], RgbaColor::new(0, 0, 0, 255));
        // (0, 0) center -> [0, 0, 128, 255]
        assert_eq!(grid[4], RgbaColor::new(0, 0, 128, 255));
        // (1, 1) -> [50, 50, 128, 255]
        assert_eq!(grid[8], RgbaColor::new(50, 50, 128, 255));
    }

    #[test]
    fn rgba_to_bgra_swaps_red_and_blue() {
        let bgra = rgba_to_bgra(&[10, 20, 30, 255, 1, 2, 3, 128]);
        assert_eq!(bgra, vec![30, 20, 10, 255, 3, 2, 1, 128]);
        assert_eq!(bgra_to_rgba(&bgra), vec![10, 20, 30, 255, 1, 2, 3, 128]);
        assert_eq!(bgra_to_rgba_vec(&bgra), vec![10, 20, 30, 255, 1, 2, 3, 128]);
        assert!(bgra_to_rgba_vec(&[]).is_empty());
    }

    #[test]
    fn bgra_to_rgba_vec_parallel_large_buffer_matches_sequential() {
        // 5 MiB (> 4 MiB parallel threshold) + non-aligned trailing pixel count check.
        let len = 5 * 1024 * 1024 + 4;
        let mut bgra = vec![0_u8; len];
        for (i, px) in bgra.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *px = [
                (i & 0xFF) as u8,
                ((i >> 3) & 0xFF) as u8,
                ((i >> 6) & 0xFF) as u8,
                255,
            ];
        }
        let rgba = bgra_to_rgba_vec(&bgra);
        assert_eq!(rgba.len(), len);
        for (i, (src, dst)) in bgra
            .as_chunks::<4>()
            .0
            .iter()
            .zip(rgba.as_chunks::<4>().0.iter())
            .enumerate()
        {
            assert_eq!(
                *dst,
                [src[2], src[1], src[0], src[3]],
                "mismatch at pixel {i}"
            );
        }
        assert_eq!(bgra_to_rgba_vec(&rgba), bgra);
    }

    #[test]
    fn bgra_sampling_and_crop_to_rgba_are_lossless() {
        let (size, rgba) = test_buffer_4x4();
        let bgra = rgba_to_bgra(&rgba);
        assert_eq!(
            sample_pixel_with_format(&bgra, size, PixelFormat::Bgra8, PhysicalPoint::new(2, 3)),
            Some(RgbaColor::new(100, 150, 128, 255))
        );
        let cropped = crop_to_rgba(
            &bgra,
            size,
            PixelFormat::Bgra8,
            PhysicalRect::new(1, 1, 10, 2),
        )
        .unwrap();
        let expected = crop_rgba(&rgba, size, PhysicalRect::new(1, 1, 10, 2)).unwrap();
        assert_eq!(cropped, expected);
    }

    #[test]
    fn downsample_bgra_2x_box_handles_even_and_odd_sizes_accurately() {
        // Even 4x2 BGRA8 -> 2x1 RGBA8 with exact 2x2 averaging and B<->R swap.
        let mut bgra = Vec::new();
        // Top row: (B=10, G=20, R=100) x2, (B=200, G=100, R=40) x2
        for _ in 0..2 {
            bgra.extend_from_slice(&[10, 20, 100, 255]);
        }
        for _ in 0..2 {
            bgra.extend_from_slice(&[200, 100, 40, 255]);
        }
        // Bottom row: (B=30, G=40, R=120) x2, (B=200, G=100, R=40) x2
        for _ in 0..2 {
            bgra.extend_from_slice(&[30, 40, 120, 255]);
        }
        for _ in 0..2 {
            bgra.extend_from_slice(&[200, 100, 40, 255]);
        }
        let out = downsample_bgra_2x_box(&bgra, PhysicalSize::new(4, 2)).unwrap();
        assert_eq!(out.size, PhysicalSize::new(2, 1));
        assert_eq!(out.rgba, vec![110, 30, 20, 255, 40, 100, 200, 255]);

        // Odd 5x3 BGRA8 -> 2x1 RGBA8 without panicking or out-of-bounds.
        let odd = vec![80_u8; 5 * 3 * 4];
        let out_odd = downsample_bgra_2x_box(&odd, PhysicalSize::new(5, 3)).unwrap();
        assert_eq!(out_odd.size, PhysicalSize::new(2, 1));
        assert_eq!(out_odd.rgba, vec![80, 80, 80, 80, 80, 80, 80, 80]);
    }

    #[test]
    fn lanczos3_kernel_and_row_resampler_match_contiguous_path() {
        assert!((lanczos3(0.0) - 1.0).abs() < 1e-12);
        assert!(lanczos3(1.0).abs() < 1e-12);
        assert!(lanczos3(-2.0).abs() < 1e-12);
        assert_eq!(lanczos3(3.0), 0.0);
        assert_eq!(lanczos3(-4.5), 0.0);

        let src = PhysicalSize::new(16, 12);
        let dst = PhysicalSize::new(7, 5);
        let mut rgba = Vec::with_capacity((src.width * src.height * 4) as usize);
        for y in 0..src.height {
            for x in 0..src.width {
                rgba.extend_from_slice(&[
                    ((x * 17 + y * 5) & 0xFF) as u8,
                    ((x * 3 + y * 23) & 0xFF) as u8,
                    (((x * 11) ^ (y * 13)) & 0xFF) as u8,
                    255,
                ]);
            }
        }
        let contiguous = downsample_rgba_lanczos3(&rgba, src, dst).unwrap();
        let row_bytes = src.width as usize * 4;
        let streamed = resample_rgba_lanczos3_rows(src, dst, |sy| {
            let start = sy as usize * row_bytes;
            rgba.get(start..start + row_bytes)
        })
        .unwrap();
        assert_eq!(streamed, contiguous);

        // Zero dimensions and short buffers return None.
        assert!(downsample_rgba_lanczos3(&rgba, PhysicalSize::new(0, 1), dst).is_none());
        assert!(downsample_rgba_lanczos3(&rgba, src, PhysicalSize::new(1, 0)).is_none());
        assert!(downsample_rgba_lanczos3(&rgba[..10], src, dst).is_none());

        // Missing or short rows are treated as transparent black.
        let missing =
            resample_rgba_lanczos3_rows(
                src,
                dst,
                |sy| {
                    if sy == 5 { Some(&rgba[..4]) } else { None }
                },
            )
            .unwrap();
        assert!(missing.rgba.iter().all(|&b| b == 0));
    }
}
