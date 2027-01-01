//! Open-addressed 24-bit RGB histogram accumulator, locked UI-color promotion,
//! and Xiaolin Wu's 3D Minimum-Variance Color Quantizer.

use super::{
    GifPaletteQuantizer, LOCK_DEDUP_OKLAB_SQ, MAX_LOCKED_UI_COLORS, MAX_OPAQUE_COLORS, WU_DIM,
    WU_SIZE, oklab_sq_dist, srgb_to_oklab,
};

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

/// Aggregate RGB moment totals and pixel weight for a [`WuBox`].
#[derive(Debug, Clone, Copy)]
struct WuBoxTotals {
    r: i64,
    g: i64,
    b: i64,
    w: i64,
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

    fn maximize(
        &self,
        c: &WuBox,
        dir: u8,
        range: std::ops::Range<usize>,
        whole: WuBoxTotals,
    ) -> (f64, Option<usize>) {
        let base_r = Self::bottom_i64(c, dir, self.mr);
        let base_g = Self::bottom_i64(c, dir, self.mg);
        let base_b = Self::bottom_i64(c, dir, self.mb);
        let base_w = Self::bottom_i64(c, dir, self.wt);

        let mut max_val = 0.0_f64;
        let mut cut = None;

        for pos in range {
            let half_w = base_w + Self::top_i64(c, dir, pos, self.wt);
            if half_w <= 0 {
                continue;
            }
            let rem_w = whole.w - half_w;
            if rem_w <= 0 {
                continue;
            }
            let half_r = (base_r + Self::top_i64(c, dir, pos, self.mr)) as f64;
            let half_g = (base_g + Self::top_i64(c, dir, pos, self.mg)) as f64;
            let half_b = (base_b + Self::top_i64(c, dir, pos, self.mb)) as f64;

            let mut temp = (half_r * half_r + half_g * half_g + half_b * half_b) / (half_w as f64);

            let rem_r = whole.r as f64 - half_r;
            let rem_g = whole.g as f64 - half_g;
            let rem_b = whole.b as f64 - half_b;
            temp += (rem_r * rem_r + rem_g * rem_g + rem_b * rem_b) / (rem_w as f64);

            if temp > max_val {
                max_val = temp;
                cut = Some(pos);
            }
        }
        (max_val, cut)
    }

    fn cut(&self, set1: &mut WuBox, set2: &mut WuBox) -> bool {
        let whole = WuBoxTotals {
            r: Self::vol_i64(set1, self.mr),
            g: Self::vol_i64(set1, self.mg),
            b: Self::vol_i64(set1, self.mb),
            w: Self::vol_i64(set1, self.wt),
        };

        let (max_r, cut_r) = self.maximize(set1, 0, (set1.r0 + 1)..set1.r1, whole);
        let (max_g, cut_g) = self.maximize(set1, 1, (set1.g0 + 1)..set1.g1, whole);
        let (max_b, cut_b) = self.maximize(set1, 2, (set1.b0 + 1)..set1.b1, whole);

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
