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
/// the palette before Wu's quantizer allocates remaining slots.
const MAX_LOCKED_UI_COLORS: usize = 48;

/// Sentinel value in the 256 KB 6-bit 3D LUT indicating an uncomputed bucket.
const LUT_UNCOMPUTED: u8 = 255;

/// Total entries in the 6-bit 3D RGB lookup table (`64 * 64 * 64 = 262,144`).
const LUT_SIZE: usize = 64 * 64 * 64;

/// 3D Wu moment grid dimension (`32` bins per axis + 1-based prefix padding = `33`).
const WU_DIM: usize = 33;
const WU_SIZE: usize = WU_DIM * WU_DIM * WU_DIM;

/// Oklab squared distance threshold below which two candidate locked UI colors
/// are considered perceptually identical (`ΔE_ok ≈ 0.012`).
const LOCK_DEDUP_OKLAB_SQ: f32 = 0.00015;

/// Oklab squared distance threshold below which a pixel is considered an exact
/// UI / text match and emitted **without** Bayer dithering (`ΔE_ok ≈ 0.022`).
const EXACT_UI_OKLAB_SQ: f32 = 0.00048;

/// Recommended mean squared Oklab error threshold above which a scene change
/// has occurred and the caller should build a fresh local palette (`ΔE_ok ≈ 0.095`).
pub const GIF_PALETTE_DRIFT_OKLAB_THRESHOLD: f64 = 0.009;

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

/// Converts an 8-bit sRGB color `(r, g, b)` into perceptual **Oklab** `[L, a, b]`.
#[inline]
#[must_use]
pub fn srgb_to_oklab(r: u8, g: u8, b: u8) -> [f32; 3] {
    let lut = srgb_to_linear_lut();
    let lr = lut[usize::from(r)];
    let lg = lut[usize::from(g)];
    let lb = lut[usize::from(b)];

    let l = (0.412_221_46 * lr + 0.536_332_55 * lg + 0.051_445_995 * lb).cbrt();
    let m = (0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb).cbrt();
    let s = (0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb).cbrt();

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

/// Bitmask for the 40-bit count stored in each packed `RgbCountMap` slot.
const RGB_COUNT_MASK: u64 = (1_u64 << 40) - 1;

/// Open-addressed 24-bit RGB → count hash table packing `(rgb24 << 40) | count`
/// into a single `u64` per slot (`0` = empty), eliminating per-pixel `HashMap`
/// SipHash and heap-node overhead.
#[derive(Debug, Clone)]
struct RgbCountMap {
    slots: Vec<u64>,
    len: usize,
}

impl RgbCountMap {
    fn with_capacity_pow2(cap: usize) -> Self {
        let cap = cap.max(64).next_power_of_two();
        Self {
            slots: vec![0_u64; cap],
            len: 0,
        }
    }

    #[inline]
    fn hash_rgb24(key: u32) -> usize {
        let mut x = key.wrapping_mul(0x9E37_79B1);
        x ^= x >> 16;
        x = x.wrapping_mul(0x85EB_CA77);
        x ^= x >> 13;
        x as usize
    }

    #[inline]
    fn add(&mut self, key: u32, count: u64) {
        if count == 0 {
            return;
        }
        if (self.len + 1) * 2 >= self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut idx = Self::hash_rgb24(key) & mask;
        let key_tag = u64::from(key) << 40;
        loop {
            let slot = self.slots[idx];
            if slot == 0 {
                self.slots[idx] = key_tag | count.min(RGB_COUNT_MASK);
                self.len += 1;
                return;
            }
            if (slot >> 40) as u32 == key {
                let cur = slot & RGB_COUNT_MASK;
                let next = cur.saturating_add(count).min(RGB_COUNT_MASK);
                self.slots[idx] = key_tag | next;
                return;
            }
            idx = (idx + 1) & mask;
        }
    }

    #[cold]
    fn grow(&mut self) {
        let new_cap = (self.slots.len() * 2).max(64);
        let mut new_slots = vec![0_u64; new_cap];
        let mask = new_cap - 1;
        for &slot in &self.slots {
            if slot == 0 {
                continue;
            }
            let key = (slot >> 40) as u32;
            let mut idx = Self::hash_rgb24(key) & mask;
            while new_slots[idx] != 0 {
                idx = (idx + 1) & mask;
            }
            new_slots[idx] = slot;
        }
        self.slots = new_slots;
    }

    fn collect_above(&self, min_count: u64) -> Vec<(u32, u64)> {
        let mut out = Vec::new();
        for &slot in &self.slots {
            if slot == 0 {
                continue;
            }
            let count = slot & RGB_COUNT_MASK;
            if count >= min_count {
                out.push(((slot >> 40) as u32, count));
            }
        }
        out
    }
}

/// Packed 5-bit Wu 3D moment cell (`40` bytes, fits in a single 64-byte cache line).
#[derive(Debug, Clone, Copy, Default)]
struct WuMomentCell {
    wt: u64,
    mr: u64,
    mg: u64,
    mb: u64,
    m2: u64,
}

/// Multi-frame 2-Pass histogram accumulator feeding locked exact UI colors and
/// Wu's 3D minimum-variance color quantizer.
#[derive(Debug, Clone)]
pub struct GifHistogramAccumulator {
    /// Exact 24-bit RGB frequency counts for locking flat UI colors verbatim.
    exact_counts: RgbCountMap,
    /// Total opaque pixels sampled into `exact_counts`.
    sampled_opaque: u64,
    /// 5-bit 3D moment cells indexed by `wu_idx(r5 + 1, g5 + 1, b5 + 1)`.
    moments: Vec<WuMomentCell>,
}

impl Default for GifHistogramAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

impl GifHistogramAccumulator {
    /// Creates an empty multi-frame histogram accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self {
            exact_counts: RgbCountMap::with_capacity_pow2(8192),
            sampled_opaque: 0,
            moments: vec![WuMomentCell::default(); WU_SIZE],
        }
    }

    #[inline]
    fn flush_run(&mut self, key: u32, run: u64) {
        self.exact_counts.add(key, run);
        self.sampled_opaque += run;

        let r = ((key >> 16) & 0xFF) as u64;
        let g = ((key >> 8) & 0xFF) as u64;
        let b = (key & 0xFF) as u64;
        let idx = wu_idx(
            ((r as usize) >> 3) + 1,
            ((g as usize) >> 3) + 1,
            ((b as usize) >> 3) + 1,
        );
        let cell = &mut self.moments[idx];
        cell.wt += run;
        cell.mr += r * run;
        cell.mg += g * run;
        cell.mb += b * run;
        cell.m2 += (r * r + g * g + b * b) * run;
    }

    /// Accumulates an RGBA8 frame into the multi-frame histogram, sampling
    /// every `pixel_stride`-th pixel (`>= 1`).
    pub fn add_frame_sampled(&mut self, rgba: &[u8], pixel_stride: usize) {
        let step = pixel_stride.max(1);
        let mut last_key = u32::MAX;
        let mut last_run = 0_u64;

        for px in rgba.as_chunks::<4>().0.iter().step_by(step) {
            if px[3] < 128 {
                continue;
            }
            let key = (u32::from(px[0]) << 16) | (u32::from(px[1]) << 8) | u32::from(px[2]);
            if key == last_key {
                last_run += 1;
                continue;
            }
            if last_run > 0 {
                self.flush_run(last_key, last_run);
            }
            last_key = key;
            last_run = 1;
        }
        if last_run > 0 {
            self.flush_run(last_key, last_run);
        }
    }

    /// Builds a 255-color [`GifPaletteQuantizer`] from all accumulated frames:
    /// 1. Locks up to 48 high-frequency exact 8-bit UI colors verbatim.
    /// 2. Runs Wu's Minimum-Variance Quantizer on the remaining 3D moments to
    ///    fill the remaining palette slots.
    #[must_use]
    pub fn build_quantizer(&self) -> GifPaletteQuantizer {
        if self.sampled_opaque == 0 {
            return GifPaletteQuantizer::from_colors(vec![[0, 0, 0]]);
        }

        // Step 1: Lock top high-frequency exact 8-bit UI colors (>= 0.12% of
        // sampled opaque pixels, minimum 6 samples) in descending frequency.
        let min_lock_count = (self.sampled_opaque / 833).max(6);
        let mut freq_list = self.exact_counts.collect_above(min_lock_count);
        freq_list.sort_unstable_by_key(|a| std::cmp::Reverse(a.1));

        let mut locked_colors: Vec<[u8; 3]> = Vec::with_capacity(MAX_LOCKED_UI_COLORS);
        let mut locked_labs: Vec<[f32; 3]> = Vec::with_capacity(MAX_LOCKED_UI_COLORS);
        for (key, _) in freq_list {
            if locked_colors.len() >= MAX_LOCKED_UI_COLORS {
                break;
            }
            let cand = [
                ((key >> 16) & 0xFF) as u8,
                ((key >> 8) & 0xFF) as u8,
                (key & 0xFF) as u8,
            ];
            let lab = srgb_to_oklab(cand[0], cand[1], cand[2]);
            if !locked_labs
                .iter()
                .any(|&other| oklab_sq_dist(lab, other) <= LOCK_DEDUP_OKLAB_SQ)
            {
                locked_colors.push(cand);
                locked_labs.push(lab);
            }
        }

        // Step 2: Materialize 3D moment arrays, zero out buckets already covered by
        // locked exact UI colors so Wu allocates all remaining slots to
        // gradients, icons, and non-locked regions, then build 3D prefix sums.
        let mut wt = Vec::with_capacity(WU_SIZE);
        let mut mr = Vec::with_capacity(WU_SIZE);
        let mut mg = Vec::with_capacity(WU_SIZE);
        let mut mb = Vec::with_capacity(WU_SIZE);
        let mut m2 = Vec::with_capacity(WU_SIZE);
        for cell in &self.moments {
            wt.push(cell.wt as i64);
            mr.push(cell.mr as i64);
            mg.push(cell.mg as i64);
            mb.push(cell.mb as i64);
            m2.push(cell.m2 as f64);
        }

        for &c in &locked_colors {
            let idx = wu_idx(
                (c[0] >> 3) as usize + 1,
                (c[1] >> 3) as usize + 1,
                (c[2] >> 3) as usize + 1,
            );
            wt[idx] = 0;
            mr[idx] = 0;
            mg[idx] = 0;
            mb[idx] = 0;
            m2[idx] = 0.0;
        }

        wu_build_prefix_moments(&mut wt, &mut mr, &mut mg, &mut mb, &mut m2);

        let mut colors = locked_colors;
        let remaining_slots = MAX_OPAQUE_COLORS.saturating_sub(colors.len());
        if remaining_slots > 0 && wt[wu_idx(32, 32, 32)] > 0 {
            let wu_table = WuMoments {
                wt: &wt,
                mr: &mr,
                mg: &mg,
                mb: &mb,
                m2: &m2,
            };
            let wu_colors = wu_table.quantize(remaining_slots);
            colors.extend(wu_colors);
        }

        if colors.is_empty() {
            colors.push([0, 0, 0]);
        }

        GifPaletteQuantizer::from_colors(colors)
    }
}

#[inline]
const fn wu_idx(r: usize, g: usize, b: usize) -> usize {
    (r * WU_DIM + g) * WU_DIM + b
}

/// Converts raw 5-bit 3D color histograms into 3D summed-area prefix tables
/// in-place (`O(32^3)`).
fn wu_build_prefix_moments(
    wt: &mut [i64],
    mr: &mut [i64],
    mg: &mut [i64],
    mb: &mut [i64],
    m2: &mut [f64],
) {
    for r in 1..WU_DIM {
        let mut area_w = [0_i64; WU_DIM];
        let mut area_r = [0_i64; WU_DIM];
        let mut area_g = [0_i64; WU_DIM];
        let mut area_b = [0_i64; WU_DIM];
        let mut area_2 = [0.0_f64; WU_DIM];

        for g in 1..WU_DIM {
            let (mut line_w, mut line_r, mut line_g, mut line_b) = (0_i64, 0_i64, 0_i64, 0_i64);
            let mut line_2 = 0.0_f64;
            for b in 1..WU_DIM {
                let ind1 = wu_idx(r, g, b);
                let ind2 = wu_idx(r - 1, g, b);

                line_w += wt[ind1];
                line_r += mr[ind1];
                line_g += mg[ind1];
                line_b += mb[ind1];
                line_2 += m2[ind1];

                area_w[b] += line_w;
                area_r[b] += line_r;
                area_g[b] += line_g;
                area_b[b] += line_b;
                area_2[b] += line_2;

                wt[ind1] = wt[ind2] + area_w[b];
                mr[ind1] = mr[ind2] + area_r[b];
                mg[ind1] = mg[ind2] + area_g[b];
                mb[ind1] = mb[ind2] + area_b[b];
                m2[ind1] = m2[ind2] + area_2[b];
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct WuBox {
    r0: usize,
    r1: usize,
    g0: usize,
    g1: usize,
    b0: usize,
    b1: usize,
    vol: usize,
}

struct WuMoments<'a> {
    wt: &'a [i64],
    mr: &'a [i64],
    mg: &'a [i64],
    mb: &'a [i64],
    m2: &'a [f64],
}

impl WuMoments<'_> {
    #[inline]
    fn vol_i64(c: &WuBox, m: &[i64]) -> i64 {
        m[wu_idx(c.r1, c.g1, c.b1)] - m[wu_idx(c.r1, c.g1, c.b0)] - m[wu_idx(c.r1, c.g0, c.b1)]
            + m[wu_idx(c.r1, c.g0, c.b0)]
            - m[wu_idx(c.r0, c.g1, c.b1)]
            + m[wu_idx(c.r0, c.g1, c.b0)]
            + m[wu_idx(c.r0, c.g0, c.b1)]
            - m[wu_idx(c.r0, c.g0, c.b0)]
    }

    #[inline]
    fn vol_f64(c: &WuBox, m: &[f64]) -> f64 {
        m[wu_idx(c.r1, c.g1, c.b1)] - m[wu_idx(c.r1, c.g1, c.b0)] - m[wu_idx(c.r1, c.g0, c.b1)]
            + m[wu_idx(c.r1, c.g0, c.b0)]
            - m[wu_idx(c.r0, c.g1, c.b1)]
            + m[wu_idx(c.r0, c.g1, c.b0)]
            + m[wu_idx(c.r0, c.g0, c.b1)]
            - m[wu_idx(c.r0, c.g0, c.b0)]
    }

    #[inline]
    fn bottom_i64(c: &WuBox, dir: u8, m: &[i64]) -> i64 {
        match dir {
            0 => {
                -m[wu_idx(c.r0, c.g1, c.b1)]
                    + m[wu_idx(c.r0, c.g1, c.b0)]
                    + m[wu_idx(c.r0, c.g0, c.b1)]
                    - m[wu_idx(c.r0, c.g0, c.b0)]
            }
            1 => {
                -m[wu_idx(c.r1, c.g0, c.b1)]
                    + m[wu_idx(c.r1, c.g0, c.b0)]
                    + m[wu_idx(c.r0, c.g0, c.b1)]
                    - m[wu_idx(c.r0, c.g0, c.b0)]
            }
            _ => {
                -m[wu_idx(c.r1, c.g1, c.b0)]
                    + m[wu_idx(c.r1, c.g0, c.b0)]
                    + m[wu_idx(c.r0, c.g1, c.b0)]
                    - m[wu_idx(c.r0, c.g0, c.b0)]
            }
        }
    }

    #[inline]
    fn top_i64(c: &WuBox, dir: u8, pos: usize, m: &[i64]) -> i64 {
        match dir {
            0 => {
                m[wu_idx(pos, c.g1, c.b1)] - m[wu_idx(pos, c.g1, c.b0)] - m[wu_idx(pos, c.g0, c.b1)]
                    + m[wu_idx(pos, c.g0, c.b0)]
            }
            1 => {
                m[wu_idx(c.r1, pos, c.b1)] - m[wu_idx(c.r1, pos, c.b0)] - m[wu_idx(c.r0, pos, c.b1)]
                    + m[wu_idx(c.r0, pos, c.b0)]
            }
            _ => {
                m[wu_idx(c.r1, c.g1, pos)] - m[wu_idx(c.r1, c.g0, pos)] - m[wu_idx(c.r0, c.g1, pos)]
                    + m[wu_idx(c.r0, c.g0, pos)]
            }
        }
    }

    fn variance(&self, c: &WuBox) -> f64 {
        let w = Self::vol_i64(c, self.wt);
        if w <= 0 {
            return 0.0;
        }
        let dr = Self::vol_i64(c, self.mr) as f64;
        let dg = Self::vol_i64(c, self.mg) as f64;
        let db = Self::vol_i64(c, self.mb) as f64;
        let xx = Self::vol_f64(c, self.m2);
        (xx - (dr * dr + dg * dg + db * db) / (w as f64)).max(0.0)
    }

    #[allow(clippy::too_many_arguments)]
    fn maximize(
        &self,
        c: &WuBox,
        dir: u8,
        first: usize,
        last: usize,
        whole_r: i64,
        whole_g: i64,
        whole_b: i64,
        whole_w: i64,
    ) -> (f64, Option<usize>) {
        let base_r = Self::bottom_i64(c, dir, self.mr);
        let base_g = Self::bottom_i64(c, dir, self.mg);
        let base_b = Self::bottom_i64(c, dir, self.mb);
        let base_w = Self::bottom_i64(c, dir, self.wt);

        let mut max_val = 0.0_f64;
        let mut cut = None;

        for pos in first..last {
            let half_w = base_w + Self::top_i64(c, dir, pos, self.wt);
            if half_w <= 0 {
                continue;
            }
            let rem_w = whole_w - half_w;
            if rem_w <= 0 {
                continue;
            }
            let half_r = (base_r + Self::top_i64(c, dir, pos, self.mr)) as f64;
            let half_g = (base_g + Self::top_i64(c, dir, pos, self.mg)) as f64;
            let half_b = (base_b + Self::top_i64(c, dir, pos, self.mb)) as f64;

            let mut temp = (half_r * half_r + half_g * half_g + half_b * half_b) / (half_w as f64);

            let rem_r = whole_r as f64 - half_r;
            let rem_g = whole_g as f64 - half_g;
            let rem_b = whole_b as f64 - half_b;
            temp += (rem_r * rem_r + rem_g * rem_g + rem_b * rem_b) / (rem_w as f64);

            if temp > max_val {
                max_val = temp;
                cut = Some(pos);
            }
        }
        (max_val, cut)
    }

    fn cut(&self, set1: &mut WuBox, set2: &mut WuBox) -> bool {
        let whole_r = Self::vol_i64(set1, self.mr);
        let whole_g = Self::vol_i64(set1, self.mg);
        let whole_b = Self::vol_i64(set1, self.mb);
        let whole_w = Self::vol_i64(set1, self.wt);

        let (max_r, cut_r) = self.maximize(
            set1,
            0,
            set1.r0 + 1,
            set1.r1,
            whole_r,
            whole_g,
            whole_b,
            whole_w,
        );
        let (max_g, cut_g) = self.maximize(
            set1,
            1,
            set1.g0 + 1,
            set1.g1,
            whole_r,
            whole_g,
            whole_b,
            whole_w,
        );
        let (max_b, cut_b) = self.maximize(
            set1,
            2,
            set1.b0 + 1,
            set1.b1,
            whole_r,
            whole_g,
            whole_b,
            whole_w,
        );

        let dir = if max_r >= max_g && max_r >= max_b {
            if cut_r.is_none() {
                return false;
            }
            0
        } else if max_g >= max_r && max_g >= max_b {
            if cut_g.is_none() {
                return false;
            }
            1
        } else {
            if cut_b.is_none() {
                return false;
            }
            2
        };

        set2.r1 = set1.r1;
        set2.g1 = set1.g1;
        set2.b1 = set1.b1;

        match dir {
            0 => {
                let Some(c) = cut_r else { return false };
                set1.r1 = c;
                set2.r0 = c;
                set2.g0 = set1.g0;
                set2.b0 = set1.b0;
            }
            1 => {
                let Some(c) = cut_g else { return false };
                set1.g1 = c;
                set2.g0 = c;
                set2.r0 = set1.r0;
                set2.b0 = set1.b0;
            }
            _ => {
                let Some(c) = cut_b else { return false };
                set1.b1 = c;
                set2.b0 = c;
                set2.r0 = set1.r0;
                set2.g0 = set1.g0;
            }
        }

        set1.vol = (set1.r1 - set1.r0) * (set1.g1 - set1.g0) * (set1.b1 - set1.b0);
        set2.vol = (set2.r1 - set2.r0) * (set2.g1 - set2.g0) * (set2.b1 - set2.b0);
        true
    }

    fn quantize(&self, max_colors: usize) -> Vec<[u8; 3]> {
        let mut cubes = vec![WuBox {
            r0: 0,
            r1: 32,
            g0: 0,
            g1: 32,
            b0: 0,
            b1: 32,
            vol: 32 * 32 * 32,
        }];
        let mut vv = vec![self.variance(&cubes[0])];

        while cubes.len() < max_colors {
            let mut next = 0;
            let mut max_var = 0.0_f64;
            for (k, &v) in vv.iter().enumerate() {
                if v > max_var {
                    max_var = v;
                    next = k;
                }
            }
            if max_var <= 0.0 {
                break;
            }

            let mut set1 = cubes[next];
            let mut set2 = set1;
            if self.cut(&mut set1, &mut set2) {
                cubes[next] = set1;
                vv[next] = if set1.vol > 1 {
                    self.variance(&set1)
                } else {
                    0.0
                };
                let v2 = if set2.vol > 1 {
                    self.variance(&set2)
                } else {
                    0.0
                };
                cubes.push(set2);
                vv.push(v2);
            } else {
                vv[next] = 0.0;
            }
        }

        let mut out = Vec::with_capacity(cubes.len());
        for c in &cubes {
            let w = Self::vol_i64(c, self.wt);
            if w > 0 {
                let r = ((Self::vol_i64(c, self.mr) + w / 2) / w).clamp(0, 255) as u8;
                let g = ((Self::vol_i64(c, self.mg) + w / 2) / w).clamp(0, 255) as u8;
                let b = ((Self::vol_i64(c, self.mb) + w / 2) / w).clamp(0, 255) as u8;
                out.push([r, g, b]);
            }
        }
        out
    }
}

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

    fn from_colors(mut colors: Vec<[u8; 3]>) -> Self {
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
    pub fn map_rgba(&mut self, rgba: &[u8], width: u16, height: u16) -> QuantizedGifFrame {
        let w = usize::from(width);
        let h = usize::from(height);
        let pixel_count = w.saturating_mul(h);
        let mut indices = vec![GIF_TRANSPARENT_INDEX; pixel_count];
        if pixel_count == 0 || rgba.len() < pixel_count * 4 {
            return QuantizedGifFrame {
                indices,
                mean_oklab_sq_error: 0.0,
                has_transparency: false,
            };
        }

        let (has_transparency, err_sum, err_samples) =
            if pixel_count >= PARALLEL_MAP_THRESHOLD_PIXELS && h >= 8 {
                let threads = std::thread::available_parallelism()
                    .map_or(4, std::num::NonZeroUsize::get)
                    .clamp(1, 8)
                    .min(h);
                if threads <= 1 {
                    self.map_rgba_rows(&rgba[..pixel_count * 4], &mut indices, w, 0)
                } else {
                    let chunk_rows = h.div_ceil(threads);
                    let row_px = w;
                    let row_bytes = w * 4;
                    let mut stats = Vec::with_capacity(threads);
                    let quant: &Self = self;
                    std::thread::scope(|s| {
                        let mut handles = Vec::with_capacity(threads);
                        for (chunk_idx, (src_chunk, dst_chunk)) in rgba[..pixel_count * 4]
                            .chunks(chunk_rows * row_bytes)
                            .zip(indices.chunks_mut(chunk_rows * row_px))
                            .enumerate()
                        {
                            let start_y = chunk_idx * chunk_rows;
                            handles.push(s.spawn(move || {
                                quant.map_rgba_rows(src_chunk, dst_chunk, w, start_y)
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
                self.map_rgba_rows(&rgba[..pixel_count * 4], &mut indices, w, 0)
            };

        let mean_oklab_sq_error = if err_samples == 0 {
            0.0
        } else {
            err_sum / err_samples as f64
        };

        QuantizedGifFrame {
            indices,
            mean_oklab_sq_error,
            has_transparency,
        }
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
        let mut prev_rgb: Option<[u8; 3]> = None;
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
                let rgb = [r, g, b];

                let (base_idx, oklab_err, undithered) = if prev_rgb == Some(rgb) {
                    (prev_base_idx, prev_err, prev_undithered)
                } else {
                    let b_idx = self.lookup_rgb(r, g, b);
                    let base_col = self.colors[usize::from(b_idx)];
                    let (err, exact_or_ui) = if base_col == rgb {
                        (0.0_f32, true)
                    } else {
                        let px_lab = srgb_to_oklab(r, g, b);
                        let base_lab = self.oklab_colors[usize::from(b_idx)];
                        let err = oklab_sq_dist(px_lab, base_lab);
                        (err, err <= EXACT_UI_OKLAB_SQ)
                    };
                    prev_rgb = Some(rgb);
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
mod tests {
    use super::*;

    #[test]
    fn wu_quantizer_preserves_exact_ui_colors_and_transparency() {
        let palette_src = [
            [30_u8, 30, 34, 255],
            [255, 255, 255, 255],
            [0, 122, 255, 255],
            [255, 59, 48, 255],
        ];
        let mut rgba = Vec::with_capacity(8 * 4 * 4);
        for (y, &src_color) in palette_src.iter().enumerate() {
            for x in 0..8 {
                if y == 3 && x >= 4 {
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    rgba.extend_from_slice(&src_color);
                }
            }
        }

        let mut quant = GifPaletteQuantizer::from_rgba(&rgba);
        let mapped = quant.map_rgba(&rgba, 8, 4);
        assert!(mapped.has_transparency);
        assert!(
            mapped.mean_oklab_sq_error < 1e-6,
            "exact UI colors should have zero quantization error, got {}",
            mapped.mean_oklab_sq_error
        );

        let pal = quant.palette_rgb();
        for y in 0..4 {
            for x in 0..8 {
                let idx = mapped.indices[y * 8 + x];
                if y == 3 && x >= 4 {
                    assert_eq!(idx, GIF_TRANSPARENT_INDEX);
                } else {
                    assert_ne!(idx, GIF_TRANSPARENT_INDEX);
                    let r = pal[usize::from(idx) * 3];
                    let g = pal[usize::from(idx) * 3 + 1];
                    let b = pal[usize::from(idx) * 3 + 2];
                    assert_eq!([r, g, b, 255], palette_src[y]);
                }
            }
        }
    }

    #[test]
    fn dark_mode_chrome_grays_stay_exact_and_undithered_without_green_tint() {
        let dark_grays = [
            [0x1E_u8, 0x1F, 0x20],
            [0x28, 0x2A, 0x2C],
            [0x33, 0x35, 0x37],
        ];
        let (w, h) = (128_u16, 64_u16);
        let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for y in 0..h {
            for x in 0..w {
                if y < 16 {
                    let c = dark_grays[0];
                    rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                } else if y < 32 {
                    let c = dark_grays[1];
                    rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                } else if y < 48 {
                    if x < 8 {
                        rgba.extend_from_slice(&[34, 197, 94, 255]);
                    } else {
                        let c = dark_grays[2];
                        rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                    }
                } else {
                    rgba.extend_from_slice(&[(x * 2) as u8, ((y - 48) * 16) as u8, 160, 255]);
                }
            }
        }

        let mut acc = GifHistogramAccumulator::new();
        acc.add_frame_sampled(&rgba, 1);
        let mut quant = acc.build_quantizer();
        let mapped = quant.map_rgba(&rgba, w, h);
        let pal = quant.palette_rgb();

        for (band, expected) in dark_grays.iter().enumerate() {
            let y0 = band * 16;
            let x0 = if band == 2 { 8 } else { 0 };
            for y in y0..(y0 + 16) {
                for x in x0..usize::from(w) {
                    let idx = usize::from(mapped.indices[y * usize::from(w) + x]);
                    let got = [pal[idx * 3], pal[idx * 3 + 1], pal[idx * 3 + 2]];
                    assert_eq!(
                        got, *expected,
                        "dark gray band {band} drifted at ({x},{y}): got {got:?}, expected {expected:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn multi_frame_accumulator_covers_scene_switch_without_drift() {
        let mut frame1 = Vec::with_capacity(64 * 64 * 4);
        let mut frame2 = Vec::with_capacity(64 * 64 * 4);
        for _ in 0..(64 * 64) {
            frame1.extend_from_slice(&[20, 30, 60, 255]);
            frame2.extend_from_slice(&[250, 140, 30, 255]);
        }

        let mut acc = GifHistogramAccumulator::new();
        acc.add_frame_sampled(&frame1, 1);
        acc.add_frame_sampled(&frame2, 1);
        let mut quant = acc.build_quantizer();

        let m1 = quant.map_rgba(&frame1, 64, 64);
        let m2 = quant.map_rgba(&frame2, 64, 64);
        assert!(m1.mean_oklab_sq_error < 1e-6);
        assert!(m2.mean_oklab_sq_error < 1e-6);
    }

    #[test]
    fn gradient_quantizes_tightly_in_oklab() {
        let mut rgba = Vec::with_capacity(128 * 64 * 4);
        for y in 0..64 {
            for x in 0..128 {
                rgba.extend_from_slice(&[(x * 2) as u8, (y * 4) as u8, 128, 255]);
            }
        }
        let mut quant = GifPaletteQuantizer::from_rgba(&rgba);
        let mapped = quant.map_rgba(&rgba, 128, 64);
        assert!(!mapped.has_transparency);
        assert!(
            mapped.mean_oklab_sq_error < 0.001,
            "Wu 255-color palette should fit smooth 2D gradient tightly in Oklab, got {}",
            mapped.mean_oklab_sq_error
        );
    }

    #[test]
    fn parallel_map_rgba_matches_sequential_exactly() {
        let (w, h) = (320_u16, 280_u16);
        let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for y in 0..h {
            for x in 0..w {
                if y < 60 {
                    // Flat UI bar
                    rgba.extend_from_slice(&[30, 31, 34, 255]);
                } else if y < 80 && x < 40 {
                    // Transparent patch
                    rgba.extend_from_slice(&[0, 0, 0, 0]);
                } else {
                    // Smooth gradient + noise to exercise both dithered and undithered paths
                    let r = ((x.wrapping_mul(3) ^ y) & 0xFF) as u8;
                    let g = ((y.wrapping_mul(5) + x) & 0xFF) as u8;
                    let b = (((x + y) * 2) & 0xFF) as u8;
                    rgba.extend_from_slice(&[r, g, b, 255]);
                }
            }
        }

        let mut acc = GifHistogramAccumulator::new();
        acc.add_frame_sampled(&rgba, 1);
        let mut quant_par = acc.build_quantizer();
        let quant_seq = quant_par.clone();

        let par = quant_par.map_rgba(&rgba, w, h);
        let mut seq_indices = vec![GIF_TRANSPARENT_INDEX; usize::from(w) * usize::from(h)];
        let (seq_trans, seq_err_sum, seq_samples) =
            quant_seq.map_rgba_rows(&rgba, &mut seq_indices, usize::from(w), 0);
        let seq_mean = seq_err_sum / seq_samples as f64;

        assert_eq!(par.indices, seq_indices);
        assert_eq!(par.has_transparency, seq_trans);
        assert!((par.mean_oklab_sq_error - seq_mean).abs() < 1e-12);
    }
}
