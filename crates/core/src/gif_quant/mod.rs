//! Pure-Rust 2-Pass GIF color quantizer combining:
//! - **Exact 8-bit high-frequency UI color locking** (top 48 flat UI colors
//!   preserved verbatim, eliminating olive/green cast on dark-mode grays).
//! - **Wu's Minimum-Variance Quantizer (Wu, 1992)** over a 3D integral color
//!   moment table (`33 × 33 × 33`) for globally optimal palette allocation
//!   across multi-frame screen recordings.
//! - **Oklab perceptual color space** (Björn Ottosson, 2020) for nearest-color
//!   matching, UI deduplication, and dither gating.
//! - **Lazy 6-bit 3D LUT (`64 × 64 × 64`, 256 KB)** + Oklab-gated Bayer 4×4
//!   ordered dithering (zero noise on flat UI & text, smooth gradients).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

/// Reserved palette index for transparent pixels (`alpha < 128`) in GIF delta
/// patches (`DisposalMethod::Keep`).
pub const GIF_TRANSPARENT_INDEX: u8 = 255;

/// Maximum number of opaque colors in the palette (`0..255`).
const MAX_OPAQUE_COLORS: usize = 255;

/// Maximum number of exact high-frequency 8-bit UI colors locked verbatim into
/// the palette before Wu's quantizer allocates remaining slots. Candidates
/// must cover at least `0.12%` (`>= 6` samples) of sampled opaque pixels and
/// stay farther than [`LOCK_DEDUP_DELTA_E_OK`] from already-locked colors.
const MAX_LOCKED_UI_COLORS: usize = 48;

/// Sentinel value in the 256 KB 6-bit 3D LUT indicating an uncomputed bucket.
const LUT_UNCOMPUTED: u8 = 255;

/// Total entries in the 6-bit 3D RGB lookup table (`64 * 64 * 64 = 262,144`).
const LUT_SIZE: usize = 64 * 64 * 64;

/// 3D Wu moment grid dimension (`32` bins per axis + 1-based prefix padding = `33`).
const WU_DIM: usize = 33;
const WU_SIZE: usize = WU_DIM * WU_DIM * WU_DIM;

/// Computes squared perceptual Oklab distance `(ΔE_ok)²` for threshold constants.
const fn oklab_delta_e_sq_f32(delta_e_ok: f32) -> f32 {
    delta_e_ok * delta_e_ok
}

/// Computes squared perceptual Oklab distance `(ΔE_ok)²` in `f64` for drift thresholds.
const fn oklab_delta_e_sq_f64(delta_e_ok: f64) -> f64 {
    delta_e_ok * delta_e_ok
}

/// Base perceptual Oklab distance (`ΔE_ok`) below which two candidate locked
/// UI colors are considered perceptually identical (`0.012247449² ≈ 0.00015`).
const LOCK_DEDUP_DELTA_E_OK: f32 = 0.012_247_449;

/// Oklab squared distance threshold derived from [`LOCK_DEDUP_DELTA_E_OK`]
/// below which two candidate locked UI colors are deduplicated.
const LOCK_DEDUP_OKLAB_SQ: f32 = oklab_delta_e_sq_f32(LOCK_DEDUP_DELTA_E_OK);

/// Base perceptual Oklab distance (`ΔE_ok`) below which a pixel is considered
/// an exact UI / text match and emitted **without** Bayer dithering
/// (`0.021908903² ≈ 0.00048`). Intentionally wider than
/// [`LOCK_DEDUP_DELTA_E_OK`] so deduplicated UI colors never pick up dither.
const EXACT_UI_DELTA_E_OK: f32 = 0.021_908_903;

/// Oklab squared distance threshold derived from [`EXACT_UI_DELTA_E_OK`]
/// below which a pixel is emitted without Bayer dithering.
const EXACT_UI_OKLAB_SQ: f32 = oklab_delta_e_sq_f32(EXACT_UI_DELTA_E_OK);

/// Base RMS perceptual Oklab distance (`ΔE_ok`) above which a scene change has
/// occurred and callers should build a fresh local palette
/// (`0.09486832980505137² ≈ 0.009`).
pub const GIF_PALETTE_DRIFT_DELTA_E_OK: f64 = 0.094_868_329_805_051_37;

/// Recommended mean squared Oklab error threshold above which a scene change
/// has occurred and the caller should build a fresh local palette, derived from
/// [`GIF_PALETTE_DRIFT_DELTA_E_OK`] (`RMS ΔE_ok ≈ 0.0949`).
pub const GIF_PALETTE_DRIFT_OKLAB_THRESHOLD: f64 =
    oklab_delta_e_sq_f64(GIF_PALETTE_DRIFT_DELTA_E_OK);

// Compile-time invariants locking the perceptual ordering of the three tiers:
//   dedup (≈ 0.0122) < undithered UI (≈ 0.0219) < scene-drift RMS (≈ 0.0949).
const _: () = {
    assert!(LOCK_DEDUP_DELTA_E_OK > 0.0);
    assert!(LOCK_DEDUP_DELTA_E_OK < EXACT_UI_DELTA_E_OK);
    assert!((EXACT_UI_DELTA_E_OK as f64) < GIF_PALETTE_DRIFT_DELTA_E_OK);
    assert!(LOCK_DEDUP_OKLAB_SQ < EXACT_UI_OKLAB_SQ);
    assert!((EXACT_UI_OKLAB_SQ as f64) < GIF_PALETTE_DRIFT_OKLAB_THRESHOLD);
};

/// Normalized 4×4 Bayer ordered dithering offsets in `[-7, +8]`.
const BAYER_4X4: [[i16; 4]; 4] = [
    [-7, 1, -5, 3],
    [5, -3, 7, -1],
    [-4, 4, -6, 2],
    [8, 0, 6, -2],
];

/// Precomputed 256-entry sRGB `[0..=255]` → linear RGB `[0.0..=1.0]` table.
fn srgb_to_linear_lut() -> &'static [f32; 256] {
    static LUT: OnceLock<[f32; 256]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0.0_f32; 256];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            *slot = if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            };
        }
        table
    })
}

/// Fast inline cube root for non-negative linear-light values (`x >= 0.0`).
///
/// Uses an IEEE-754 exponent/3 seed (~5 bits) followed by two Halley steps
/// (cubing convergence: 5 → 15 → 45 bits), matching `libm::cbrtf` to ≤ 1 ULP
/// across normal `f32` values without external `libm` calls.
#[inline(always)]
fn fast_cbrt_nonneg(x: f32) -> f32 {
    if x <= f32::MIN_POSITIVE {
        return if x <= 0.0 { 0.0 } else { x.cbrt() };
    }
    let mut y = f32::from_bits(0x2a51_1cd0 + (x.to_bits() / 3));
    let y3 = y * y * y;
    y *= (y3 + 2.0 * x) / (2.0 * y3 + x);
    let y3 = y * y * y;
    y * ((y3 + 2.0 * x) / (2.0 * y3 + x))
}

/// Converts an 8-bit sRGB color `(r, g, b)` into perceptual **Oklab** `[L, a, b]`.
#[inline]
#[must_use]
pub fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    let lut = srgb_to_linear_lut();
    let lr = lut[usize::from(r)];
    let lg = lut[usize::from(g)];
    let lb = lut[usize::from(b)];

    let l = fast_cbrt_nonneg(0.412_221_46 * lr + 0.536_332_55 * lg + 0.051_445_995 * lb);
    let m = fast_cbrt_nonneg(0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb);
    let s = fast_cbrt_nonneg(0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb);

    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

/// Squared Euclidean distance in Oklab space.
#[inline]
#[must_use]
pub fn oklab_sq_dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    let dl = a[0] - b[0];
    let da = a[1] - b[1];
    let db = a[2] - b[2];
    dl * dl + da * da + db * db
}

/// Result of mapping an RGBA8 frame/patch onto a [`GifPaletteQuantizer`].
#[derive(Debug, Clone)]
pub struct QuantizedGifFrame {
    /// Palette index per pixel (`0..255` opaque, `255` transparent).
    pub indices: Vec<u8>,
    /// Mean squared Oklab error across sampled opaque pixels (useful for
    /// detecting scene changes where a local palette should be rebuilt).
    pub mean_oklab_sq_error: f64,
    /// `true` if at least one transparent pixel (`alpha < 128`) was emitted.
    pub has_transparency: bool,
}

/// Minimum frame pixel count (`256 × 256`) to parallelize `map_rgba` across
/// worker threads via `std::thread::scope`.
const PARALLEL_MAP_THRESHOLD_PIXELS: usize = 65_536;

mod wu;
pub use wu::GifHistogramAccumulator;

/// Lock-free 256 KB 6-bit 3D LUT (`64 × 64 × 64`) shared across parallel
/// `map_rgba` row workers. Every bucket value is a deterministic pure function
/// of the palette so relaxed stores are race-free and order-independent.
struct AtomicLut(Box<[AtomicU8]>);

impl AtomicLut {
    fn new_uncomputed() -> Self {
        let mut v = Vec::with_capacity(LUT_SIZE);
        v.resize_with(LUT_SIZE, || AtomicU8::new(LUT_UNCOMPUTED));
        Self(v.into_boxed_slice())
    }

    #[inline]
    fn get(&self, idx: usize) -> u8 {
        self.0[idx].load(Ordering::Relaxed)
    }

    #[inline]
    fn set(&self, idx: usize, val: u8) {
        self.0[idx].store(val, Ordering::Relaxed);
    }
}

impl Clone for AtomicLut {
    fn clone(&self) -> Self {
        let mut v = Vec::with_capacity(self.0.len());
        for entry in &self.0 {
            v.push(AtomicU8::new(entry.load(Ordering::Relaxed)));
        }
        Self(v.into_boxed_slice())
    }
}

impl std::fmt::Debug for AtomicLut {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AtomicLut")
            .field("len", &self.0.len())
            .finish()
    }
}

/// Reusable 255-color GIF palette (locked exact UI colors + Wu's Minimum-Variance
/// Quantizer) backed by a lazy 256 KB 6-bit 3D Oklab LUT.
#[derive(Debug, Clone)]
pub struct GifPaletteQuantizer {
    /// Palette entries as `[R, G, B]` triples (`len <= 255`).
    colors: Vec<[u8; 3]>,
    /// Precomputed Oklab coordinates for every palette color.
    oklab_colors: Vec<[f32; 3]>,
    /// SoA Oklab channels for auto-vectorized 4-wide nearest-color search.
    oklab_l: Vec<f32>,
    oklab_a: Vec<f32>,
    oklab_b: Vec<f32>,
    /// Flat 768-byte RGB palette ready for `gif::Encoder` (index 255 reserved).
    palette_rgb: Vec<u8>,
    /// Lazy 6-bit 3D LUT (`(r>>2)<<12 | (g>>2)<<6 | (b>>2)` -> palette index).
    lut: AtomicLut,
}

impl GifPaletteQuantizer {
    /// Trains a 255-color palette from a single RGBA8 frame (convenience
    /// wrapper around [`GifHistogramAccumulator`]).
    #[must_use]
    pub fn from_rgba(rgba: &[u8]) -> Self {
        let pixels = rgba.len() / 4;
        let stride = if pixels > 250_000 { 2 } else { 1 };
        let mut acc = GifHistogramAccumulator::new();
        acc.add_frame_sampled(rgba, stride);
        acc.build_quantizer()
    }

    pub(super) fn from_colors(mut colors: Vec<[u8; 3]>) -> Self {
        colors.truncate(MAX_OPAQUE_COLORS);
        let mut palette_rgb = vec![0_u8; 256 * 3];
        let mut oklab_colors = Vec::with_capacity(colors.len());
        let mut oklab_l = Vec::with_capacity(colors.len());
        let mut oklab_a = Vec::with_capacity(colors.len());
        let mut oklab_b = Vec::with_capacity(colors.len());
        let lut = AtomicLut::new_uncomputed();
        for (i, c) in colors.iter().enumerate() {
            palette_rgb[i * 3] = c[0];
            palette_rgb[i * 3 + 1] = c[1];
            palette_rgb[i * 3 + 2] = c[2];
            let lab = srgb_to_oklab(c[0], c[1], c[2]);
            oklab_colors.push(lab);
            oklab_l.push(lab[0]);
            oklab_a.push(lab[1]);
            oklab_b.push(lab[2]);
            let bucket = lut_index(c[0], c[1], c[2]);
            if lut.get(bucket) == LUT_UNCOMPUTED {
                lut.set(bucket, i as u8);
            }
        }
        Self {
            colors,
            oklab_colors,
            oklab_l,
            oklab_a,
            oklab_b,
            palette_rgb,
            lut,
        }
    }

    /// Returns the 768-byte flat RGB global/local palette (`256 × 3` bytes,
    /// index `255` reserved for transparency).
    #[must_use]
    pub fn palette_rgb(&self) -> &[u8] {
        &self.palette_rgb
    }

    /// Maps an RGBA8 buffer (`width × height`) to palette indices using the
    /// lazy 6-bit 3D Oklab LUT with Oklab-gated Bayer 4×4 ordered dithering.
    ///
    /// Thread-safe (`&self`): interior `AtomicLut` cells populate lazily via
    /// relaxed atomics without requiring callers to clone the 256 KB LUT.
    #[must_use]
    pub fn map_rgba(&self, rgba: &[u8], width: u16, height: u16) -> QuantizedGifFrame {
        let mut indices = Vec::new();
        let (mean_oklab_sq_error, has_transparency) =
            self.map_rgba_into(rgba, width, height, &mut indices);
        QuantizedGifFrame {
            indices,
            mean_oklab_sq_error,
            has_transparency,
        }
    }

    /// Maps an RGBA8 buffer (`width × height`) into a caller-reused `out_indices`
    /// buffer, returning `(mean_oklab_sq_error, has_transparency)`.
    pub fn map_rgba_into(
        &self,
        rgba: &[u8],
        width: u16,
        height: u16,
        out_indices: &mut Vec<u8>,
    ) -> (f64, bool) {
        out_indices.clear();
        let w = usize::from(width);
        let h = usize::from(height);
        let pixel_count = w.checked_mul(h).unwrap_or(0);
        let expected_bytes = pixel_count.checked_mul(4);
        if pixel_count == 0 || expected_bytes.is_none_or(|n| rgba.len() < n) {
            return (0.0, false);
        }
        out_indices.resize(pixel_count, 0);

        let (has_transparency, err_sum, err_samples) =
            if pixel_count >= PARALLEL_MAP_THRESHOLD_PIXELS && h >= 8 {
                let threads = std::thread::available_parallelism()
                    .map_or(4, std::num::NonZeroUsize::get)
                    .clamp(1, 8)
                    .min(h);
                if threads <= 1 {
                    self.map_rgba_rows(&rgba[..pixel_count * 4], out_indices, w, 0)
                } else {
                    let chunk_rows = h.div_ceil(threads);
                    let row_px = w;
                    let row_bytes = w * 4;
                    let mut stats = Vec::with_capacity(threads);
                    std::thread::scope(|s| {
                        let mut handles = Vec::with_capacity(threads);
                        for (chunk_idx, (src_chunk, dst_chunk)) in rgba[..pixel_count * 4]
                            .chunks(chunk_rows * row_bytes)
                            .zip(out_indices.chunks_mut(chunk_rows * row_px))
                            .enumerate()
                        {
                            let start_y = chunk_idx * chunk_rows;
                            handles.push(s.spawn(move || {
                                self.map_rgba_rows(src_chunk, dst_chunk, w, start_y)
                            }));
                        }
                        for hnd in handles {
                            if let Ok(res) = hnd.join() {
                                stats.push(res);
                            }
                        }
                    });
                    let mut any_trans = false;
                    let mut total_err = 0.0_f64;
                    let mut total_samples = 0_u64;
                    for (t, es, n) in stats {
                        any_trans |= t;
                        total_err += es;
                        total_samples += n;
                    }
                    (any_trans, total_err, total_samples)
                }
            } else {
                self.map_rgba_rows(&rgba[..pixel_count * 4], out_indices, w, 0)
            };

        let mean_oklab_sq_error = if err_samples == 0 {
            0.0
        } else {
            err_sum / err_samples as f64
        };

        (mean_oklab_sq_error, has_transparency)
    }

    fn map_rgba_rows(
        &self,
        rgba: &[u8],
        out_indices: &mut [u8],
        width: usize,
        start_y: usize,
    ) -> (bool, f64, u64) {
        let mut has_transparency = false;
        let mut err_sum = 0.0_f64;
        let mut err_samples = 0_u64;

        let rows = out_indices.len() / width;
        let mut prev_rgb_key: u32 = u32::MAX;
        let mut prev_base_idx = 0_u8;
        let mut prev_err = 0.0_f32;
        let mut prev_undithered = false;

        for local_y in 0..rows {
            let y = start_y + local_y;
            let bayer_row = BAYER_4X4[y & 3];
            let global_row_px = y * width;
            let src_row = &rgba[local_y * width * 4..(local_y + 1) * width * 4];
            let dst_row = &mut out_indices[local_y * width..(local_y + 1) * width];

            for (x, (px, dst)) in src_row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst_row.iter_mut())
                .enumerate()
            {
                if px[3] < 128 {
                    has_transparency = true;
                    *dst = GIF_TRANSPARENT_INDEX;
                    continue;
                }

                let r = px[0];
                let g = px[1];
                let b = px[2];
                let rgb_key = (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);

                let (base_idx, oklab_err, undithered) = if prev_rgb_key == rgb_key {
                    (prev_base_idx, prev_err, prev_undithered)
                } else {
                    let b_idx = self.lookup_rgb(r, g, b);
                    let base_col = self.colors[usize::from(b_idx)];
                    let (err, exact_or_ui) = if base_col == [r, g, b] {
                        (0.0_f32, true)
                    } else {
                        let px_lab = srgb_to_oklab(r, g, b);
                        let base_lab = self.oklab_colors[usize::from(b_idx)];
                        let err = oklab_sq_dist(px_lab, base_lab);
                        (err, err <= EXACT_UI_OKLAB_SQ)
                    };
                    prev_rgb_key = rgb_key;
                    prev_base_idx = b_idx;
                    prev_err = err;
                    prev_undithered = exact_or_ui;
                    (b_idx, err, exact_or_ui)
                };

                let chosen = if undithered {
                    base_idx
                } else {
                    let d = (bayer_row[x & 3] * 3) / 4;
                    let dr = (i16::from(r) + d).clamp(0, 255) as u8;
                    let dg = (i16::from(g) + d).clamp(0, 255) as u8;
                    let db = (i16::from(b) + d).clamp(0, 255) as u8;
                    self.lookup_rgb(dr, dg, db)
                };

                *dst = chosen;

                let p_idx = global_row_px + x;
                if (p_idx & 15) == 0 {
                    err_sum += f64::from(oklab_err);
                    err_samples += 1;
                }
            }
        }

        (has_transparency, err_sum, err_samples)
    }

    #[inline]
    fn lookup_rgb(&self, r: u8, g: u8, b: u8) -> u8 {
        let idx = lut_index(r, g, b);
        let cached = self.lut.get(idx);
        if cached != LUT_UNCOMPUTED {
            return cached;
        }
        let cr = (r & 0xFC) | 2;
        let cg = (g & 0xFC) | 2;
        let cb = (b & 0xFC) | 2;
        let target_lab = srgb_to_oklab(cr, cg, cb);
        let nearest = find_nearest_oklab(&self.oklab_l, &self.oklab_a, &self.oklab_b, target_lab);
        self.lut.set(idx, nearest);
        nearest
    }
}

#[inline]
fn lut_index(r: u8, g: u8, b: u8) -> usize {
    ((usize::from(r) >> 2) << 12) | ((usize::from(g) >> 2) << 6) | (usize::from(b) >> 2)
}

fn find_nearest_oklab(oklab_l: &[f32], oklab_a: &[f32], oklab_b: &[f32], target: [f32; 3]) -> u8 {
    let tl = target[0];
    let ta = target[1];
    let tb = target[2];

    let mut best_idx = 0_usize;
    let mut best_dist = f32::INFINITY;

    let n = oklab_l.len().min(oklab_a.len()).min(oklab_b.len());
    let mut i = 0_usize;
    while i + 4 <= n {
        let dl0 = tl - oklab_l[i];
        let da0 = ta - oklab_a[i];
        let db0 = tb - oklab_b[i];
        let d0 = dl0 * dl0 + da0 * da0 + db0 * db0;

        let dl1 = tl - oklab_l[i + 1];
        let da1 = ta - oklab_a[i + 1];
        let db1 = tb - oklab_b[i + 1];
        let d1 = dl1 * dl1 + da1 * da1 + db1 * db1;

        let dl2 = tl - oklab_l[i + 2];
        let da2 = ta - oklab_a[i + 2];
        let db2 = tb - oklab_b[i + 2];
        let d2 = dl2 * dl2 + da2 * da2 + db2 * db2;

        let dl3 = tl - oklab_l[i + 3];
        let da3 = ta - oklab_a[i + 3];
        let db3 = tb - oklab_b[i + 3];
        let d3 = dl3 * dl3 + da3 * da3 + db3 * db3;

        if d0 < best_dist || d1 < best_dist || d2 < best_dist || d3 < best_dist {
            if d0 < best_dist {
                best_dist = d0;
                best_idx = i;
            }
            if d1 < best_dist {
                best_dist = d1;
                best_idx = i + 1;
            }
            if d2 < best_dist {
                best_dist = d2;
                best_idx = i + 2;
            }
            if d3 < best_dist {
                best_dist = d3;
                best_idx = i + 3;
            }
        }
        i += 4;
    }

    while i < n {
        let dl = tl - oklab_l[i];
        let da = ta - oklab_a[i];
        let db = tb - oklab_b[i];
        let d = dl * dl + da * da + db * db;
        if d < best_dist {
            best_dist = d;
            best_idx = i;
        }
        i += 1;
    }

    best_idx as u8
}

#[cfg(test)]
mod tests;
