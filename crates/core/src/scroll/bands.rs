//! Box-averaged multi-band row signatures, active-band motion masking, and
//! decoupled sticky-chrome vs. alignment-exclusion analysis.
//!
//! Inspired by real-time band-signature scroll stitchers (`mark-shot` /
//! `wayscrollshot`): dividing the frame into fixed-width horizontal bands and
//! box-averaging `(R, G, B, horizontal_grad)` eliminates single-pixel sampling
//! aliasing on Retina text stems and 1–2px UI borders while staying cache-local.

/// Number of equal-width horizontal bands sampled across the frame width.
pub(super) const NUM_BANDS: usize = 16;

/// Compact per-band summary for one horizontal row.
///
/// `4` bytes per band × `16` bands = `64` bytes per row (~109 KB for a 1710px
/// tall viewport), fitting comfortably in CPU L2 cache.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct BandCell {
    pub(super) r: u8,
    pub(super) g: u8,
    pub(super) b: u8,
    /// Mean horizontal gradient (`max(|dR|, |dG|, |dB|)`) inside this band.
    /// Flat dark/white backgrounds have `grad == 0`.
    pub(super) grad: u8,
}

/// Box-averaged multi-band signature table for an entire frame.
pub(super) struct BandFrame {
    pub(super) band_count: usize,
    /// Row-major `frame_h × band_count` cells.
    pub(super) cells: Vec<BandCell>,
}

impl BandFrame {
    /// Builds a box-averaged [`BandFrame`] from tightly packed RGBA8 pixels.
    pub(super) fn from_rgba(rgba: &[u8], width: u32, height: u32) -> Self {
        let w = width as usize;
        let h = height as usize;
        let band_count = w.clamp(1, NUM_BANDS);
        let Some(row_bytes) = w.checked_mul(4) else {
            return Self {
                band_count: 0,
                cells: Vec::new(),
            };
        };
        let Some(total_bytes) = row_bytes.checked_mul(h) else {
            return Self {
                band_count: 0,
                cells: Vec::new(),
            };
        };
        let Some(cell_count) = h.checked_mul(band_count) else {
            return Self {
                band_count: 0,
                cells: Vec::new(),
            };
        };
        if w == 0 || h == 0 || rgba.len() < total_bytes {
            return Self {
                band_count: 0,
                cells: Vec::new(),
            };
        }

        // Precompute `(start_x, end_x, sample_step)` per band. On ultra-wide
        // captures (`> 2048px`) sampling every 2nd pixel keeps encoding fast
        // while preserving box-averaged anti-aliasing.
        let x_step = if w > 2048 { 2 } else { 1 };
        let mut ranges = [(0_usize, 0_usize); NUM_BANDS];
        for (b, slot) in ranges.iter_mut().enumerate().take(band_count) {
            let x0 = (b * w) / band_count;
            let x1 = (((b + 1) * w) / band_count).max(x0 + 1).min(w);
            *slot = (x0, x1);
        }

        let mut cells = vec![BandCell::default(); cell_count];
        for y in 0..h {
            let row_base = y * row_bytes;
            let out_row = &mut cells[y * band_count..(y + 1) * band_count];
            for (b, &(x0, x1)) in ranges.iter().enumerate().take(band_count) {
                let mut sum_r = 0_u32;
                let mut sum_g = 0_u32;
                let mut sum_b = 0_u32;
                let mut sum_grad = 0_u32;
                let mut count = 0_u32;
                let mut grad_count = 0_u32;
                let mut prev_rgb = [0_u8; 3];

                let mut x = x0;
                while x < x1 {
                    let off = row_base + x * 4;
                    let r = rgba[off];
                    let g = rgba[off + 1];
                    let bl = rgba[off + 2];
                    sum_r += u32::from(r);
                    sum_g += u32::from(g);
                    sum_b += u32::from(bl);
                    if count > 0 {
                        let dr = r.abs_diff(prev_rgb[0]);
                        let dg = g.abs_diff(prev_rgb[1]);
                        let db = bl.abs_diff(prev_rgb[2]);
                        sum_grad += u32::from(dr.max(dg).max(db));
                        grad_count += 1;
                    }
                    prev_rgb = [r, g, bl];
                    count += 1;
                    x += x_step;
                }

                if let (Some(r), Some(g), Some(bl)) = (
                    sum_r.checked_div(count),
                    sum_g.checked_div(count),
                    sum_b.checked_div(count),
                ) {
                    out_row[b] = BandCell {
                        r: r as u8,
                        g: g as u8,
                        b: bl as u8,
                        grad: sum_grad.checked_div(grad_count).unwrap_or(0) as u8,
                    };
                }
            }
        }

        // Light `[1, 2, 1] / 4` vertical smoothing in-place (64-byte stack row
        // instead of cloning the ~110 KB `cells` buffer) widens the basin of
        // attraction for thin horizontal strokes during coarse search.
        if h >= 3 {
            let mut prev_unsmoothed = [BandCell::default(); NUM_BANDS];
            prev_unsmoothed[..band_count].copy_from_slice(&cells[..band_count]);
            for y in 1..(h - 1) {
                let cur_r = y * band_count;
                let next_r = (y + 1) * band_count;
                for (b, prev_slot) in prev_unsmoothed[..band_count].iter_mut().enumerate() {
                    let a = *prev_slot;
                    let c = cells[cur_r + b];
                    let d = cells[next_r + b];
                    *prev_slot = c;
                    cells[cur_r + b] = BandCell {
                        r: ((u16::from(a.r) + u16::from(c.r) * 2 + u16::from(d.r)) >> 2) as u8,
                        g: ((u16::from(a.g) + u16::from(c.g) * 2 + u16::from(d.g)) >> 2) as u8,
                        b: ((u16::from(a.b) + u16::from(c.b) * 2 + u16::from(d.b)) >> 2) as u8,
                        grad: ((u16::from(a.grad) + u16::from(c.grad) * 2 + u16::from(d.grad)) >> 2)
                            as u8,
                    };
                }
            }
        }

        Self { band_count, cells }
    }

    #[inline]
    pub(super) fn row(&self, y: u32) -> &[BandCell] {
        let start = y as usize * self.band_count;
        &self.cells[start..start + self.band_count]
    }
}

/// Per-frame-pair motion mask separating:
/// - `active_bands`: moving vertical bands (excludes static sidebars/scrollbars).
/// - `align_y_start..align_y_end`: vertical range for alignment (excludes real
///   sticky bars and static 1px dividers, while keeping purely blank margins).
/// - `sticky_header_h` / `sticky_footer_h`: confirmed textured sticky chrome
///   heights (stricter than `align_*` so blank gaps or single dividers never
///   trim real content).
pub(super) struct MotionRegion {
    pub(super) active_bands: [bool; NUM_BANDS],
    pub(super) active_band_count: usize,
    pub(super) band_count: usize,
    /// Evenly-spaced horizontal pixel grid spanning the active band range for
    /// exact native-pixel refinement and verification.
    pub(super) exact_xs: Vec<usize>,
    /// Fraction (`0.0..=1.0`) of interior rows that changed at `dy = 0`.
    pub(super) changed_row_ratio: f64,
    pub(super) align_y_start: u32,
    pub(super) align_y_end: u32,
    pub(super) sticky_header_h: u32,
    pub(super) sticky_footer_h: u32,
}

impl MotionRegion {
    #[inline]
    pub(super) fn usable_height(&self) -> u32 {
        self.align_y_end.saturating_sub(self.align_y_start)
    }
}

/// Computes the ephemeral [`MotionRegion`] between `prev` and `next` at `dy = 0`.
pub(super) fn analyze_motion_region(
    prev_rgba: &[u8],
    next_rgba: &[u8],
    prev_bands: &BandFrame,
    next_bands: &BandFrame,
    width: u32,
    frame_h: u32,
) -> MotionRegion {
    let band_count = prev_bands.band_count.min(next_bands.band_count);
    let w = width as usize;
    let margin_y = (frame_h / 8).max(1);
    // Probe nearly the full height (excluding only the 2px edge guard) so a
    // single paragraph near the top or bottom of a large blank gap is never
    // clipped out of `active_bands` or `changed_row_ratio`.
    let probe_start = 2_u32.min(frame_h.saturating_sub(1));
    let probe_end = frame_h.saturating_sub(2).max(probe_start + 1);
    let probe_step = ((probe_end - probe_start) / 64).max(1);

    // 1. Identify which vertical bands moved across interior rows.
    let mut active_bands = [false; NUM_BANDS];
    let mut active_count = 0_usize;
    for (b, slot) in active_bands.iter_mut().enumerate().take(band_count) {
        let mut diff_sum = 0_u64;
        let mut diff_cnt = 0_u64;
        let mut y = probe_start;
        while y < probe_end {
            let a = prev_bands.row(y)[b];
            let c = next_bands.row(y)[b];
            diff_sum += u64::from(band_cell_diff(a, c));
            diff_cnt += 4;
            y += probe_step;
        }
        if diff_cnt > 0 && (diff_sum as f64 / diff_cnt as f64) >= super::STATIONARY_MAE_FLOOR {
            *slot = true;
            active_count += 1;
        }
    }

    // Require at least 25% of bands (min 2) to be active before dropping static
    // bands; otherwise treat the change as localized (cursor blink / hover) and
    // retain all bands.
    let min_active = (band_count / 4).max(2).min(band_count);
    let narrowed = active_count >= min_active;
    if !narrowed {
        for slot in active_bands.iter_mut().take(band_count) {
            *slot = true;
        }
        active_count = band_count;
    }

    // Build an evenly-spaced exact pixel grid spanning all active bands.
    let exact_xs = build_exact_xs(w, band_count, &active_bands, narrowed);

    // 2. Measure fraction of interior rows with meaningful change.
    let mut changed_rows = 0_u32;
    let mut probed_rows = 0_u32;
    let mut py = probe_start;
    while py < probe_end {
        if band_row_diff(
            prev_bands.row(py),
            next_bands.row(py),
            &active_bands,
            band_count,
        ) >= 1.25
        {
            changed_rows += 1;
        }
        probed_rows += 1;
        py += probe_step;
    }
    let changed_row_ratio = if probed_rows == 0 {
        0.0
    } else {
        f64::from(changed_rows) / f64::from(probed_rows)
    };

    // 3. Detect static top/bottom edge bands using RAW pixels (not vertically
    //    smoothed bands!) so the exact boundary row next to a scrolling body
    //    is never pulled off by 1px.
    let row_bytes = w * 4;
    let max_sticky = frame_h / 3;
    let mut static_top = 0_u32;
    while static_top < max_sticky
        && raw_row_diff(prev_rgba, next_rgba, row_bytes, static_top, &exact_xs)
            < super::STATIONARY_MAE_FLOOR
    {
        static_top += 1;
    }
    let mut static_bottom = 0_u32;
    while static_bottom < max_sticky {
        let y = frame_h - 1 - static_bottom;
        if raw_row_diff(prev_rgba, next_rgba, row_bytes, y, &exact_xs) < super::STATIONARY_MAE_FLOOR
        {
            static_bottom += 1;
        } else {
            break;
        }
    }

    // Sticky chrome requires multiple textured rows (>= 2 rows and >= 20% of
    // band height) so blank margins + a single 1px divider never lock trimming.
    let sticky_header_h = if static_top >= 8
        && band_has_sticky_texture(next_rgba, row_bytes, 0, static_top, &exact_xs)
    {
        static_top
    } else {
        0
    };
    let sticky_footer_h = if static_bottom >= 8
        && band_has_sticky_texture(
            next_rgba,
            row_bytes,
            frame_h - static_bottom,
            frame_h,
            &exact_xs,
        ) {
        static_bottom
    } else {
        0
    };

    // Alignment exclusion band: exclude confirmed sticky bars AND static edges
    // containing at least one textured row/divider (capped at `frame_h / 4`),
    // while keeping purely blank margins inside `[align_y_start, align_y_end)`.
    let edge_guard = 2_u32;
    let non_sticky_cap = frame_h / 4;
    let excl_top = if sticky_header_h > 0 {
        sticky_header_h
    } else if static_top >= 4
        && static_top <= non_sticky_cap
        && band_has_any_texture(next_rgba, row_bytes, 0, static_top, &exact_xs)
    {
        static_top
    } else {
        0
    };
    let excl_bottom = if sticky_footer_h > 0 {
        sticky_footer_h
    } else if static_bottom >= 4
        && static_bottom <= non_sticky_cap
        && band_has_any_texture(
            next_rgba,
            row_bytes,
            frame_h - static_bottom,
            frame_h,
            &exact_xs,
        )
    {
        static_bottom
    } else {
        0
    };

    // Ensure `prev_rgba` stays referenced symmetrically in debug checks.
    let _ = prev_rgba.len();

    let align_y_start = excl_top.max(edge_guard);
    let align_y_end = frame_h.saturating_sub(excl_bottom.max(edge_guard));
    let (align_y_start, align_y_end) = if align_y_end > align_y_start + super::MIN_STITCH_DY_PX {
        (align_y_start, align_y_end)
    } else {
        (margin_y, frame_h.saturating_sub(margin_y))
    };

    MotionRegion {
        active_bands,
        active_band_count: active_count,
        band_count,
        exact_xs,
        changed_row_ratio,
        align_y_start,
        align_y_end,
        sticky_header_h,
        sticky_footer_h,
    }
}

/// Builds an evenly-spaced horizontal sample grid (up to `160` columns) over
/// the active band span so thin Retina glyphs and 1px borders are never missed.
fn build_exact_xs(
    w: usize,
    band_count: usize,
    active_bands: &[bool; NUM_BANDS],
    narrowed: bool,
) -> Vec<usize> {
    const MAX_EXACT_COLS: usize = 160;
    if w == 0 || band_count == 0 {
        return Vec::new();
    }
    let (min_x, max_x) = if narrowed {
        let mut first = None;
        let mut last = 0_usize;
        for (b, &on) in active_bands.iter().enumerate().take(band_count) {
            if on {
                let x0 = (b * w) / band_count;
                let x1 = (((b + 1) * w) / band_count).saturating_sub(1).min(w - 1);
                if first.is_none() {
                    first = Some(x0);
                }
                last = x1;
            }
        }
        (first.unwrap_or(0), last.min(w - 1))
    } else {
        (0, w - 1)
    };
    let span = max_x.saturating_sub(min_x).saturating_add(1);
    let count = span.min(MAX_EXACT_COLS);
    let mut xs = Vec::with_capacity(count);
    if count == 1 {
        xs.push(min_x);
    } else if count > 1 {
        let max_off = max_x - min_x;
        for i in 0..count {
            xs.push(min_x + (i * max_off) / (count - 1));
        }
    }
    xs
}

#[inline]
pub(super) fn band_cell_diff(a: BandCell, b: BandCell) -> u16 {
    u16::from(a.r.abs_diff(b.r))
        + u16::from(a.g.abs_diff(b.g))
        + u16::from(a.b.abs_diff(b.b))
        + u16::from(a.grad.abs_diff(b.grad)) * 2
}

#[inline]
fn band_row_diff(
    a: &[BandCell],
    b: &[BandCell],
    active: &[bool; NUM_BANDS],
    band_count: usize,
) -> f64 {
    let mut sum = 0_u64;
    let mut count = 0_u64;
    for i in 0..band_count {
        if active[i] {
            sum += u64::from(band_cell_diff(a[i], b[i]));
            count += 5;
        }
    }
    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

#[inline]
fn raw_row_diff(prev: &[u8], next: &[u8], row_bytes: usize, y: u32, xs: &[usize]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let base = y as usize * row_bytes;
    let mut sum = 0_u64;
    for &x in xs {
        let idx = base + x * 4;
        sum += u64::from(prev[idx].abs_diff(next[idx]))
            + u64::from(prev[idx + 1].abs_diff(next[idx + 1]))
            + u64::from(prev[idx + 2].abs_diff(next[idx + 2]));
    }
    sum as f64 / (xs.len() * 3) as f64
}

/// Checks whether a single row carries horizontal RGB variation across `xs`.
pub(super) fn row_is_textured(buf: &[u8], row_base: usize, xs: &[usize]) -> bool {
    if xs.len() < 2 {
        return false;
    }
    let first = row_base + xs[0] * 4;
    let mut min_rgb = [buf[first], buf[first + 1], buf[first + 2]];
    let mut max_rgb = min_rgb;
    let mut prev_luma = pixel_luma(buf, first);
    let mut grad_sum = 0_u32;
    for &x in &xs[1..] {
        let off = row_base + x * 4;
        let rgb = [buf[off], buf[off + 1], buf[off + 2]];
        for c in 0..3 {
            min_rgb[c] = min_rgb[c].min(rgb[c]);
            max_rgb[c] = max_rgb[c].max(rgb[c]);
        }
        let luma = pixel_luma(buf, off);
        grad_sum += u32::from(luma.abs_diff(prev_luma));
        prev_luma = luma;
    }
    let mean_grad = (grad_sum / (xs.len() as u32 - 1)) as u16;
    let max_range = (0..3)
        .map(|c| u16::from(max_rgb[c].saturating_sub(min_rgb[c])))
        .max()
        .unwrap_or(0);
    mean_grad >= 2 || max_range >= 8
}

fn band_has_any_texture(
    buf: &[u8],
    row_bytes: usize,
    y_start: u32,
    y_end: u32,
    xs: &[usize],
) -> bool {
    for y in y_start..y_end {
        if row_is_textured(buf, y as usize * row_bytes, xs) {
            return true;
        }
    }
    false
}

fn band_has_sticky_texture(
    buf: &[u8],
    row_bytes: usize,
    y_start: u32,
    y_end: u32,
    xs: &[usize],
) -> bool {
    if xs.len() < 2 || y_end <= y_start {
        return false;
    }
    let total = y_end - y_start;
    let mut textured = 0_u32;
    for y in y_start..y_end {
        let base = y as usize * row_bytes;
        let mut prev_luma = pixel_luma(buf, base + xs[0] * 4);
        let mut sum = 0_u64;
        for &x in &xs[1..] {
            let luma = pixel_luma(buf, base + x * 4);
            sum += u64::from(luma.abs_diff(prev_luma));
            prev_luma = luma;
        }
        if (sum as f64 / (xs.len() - 1) as f64) >= 4.0 {
            textured += 1;
        }
    }
    textured >= 2 && f64::from(textured) / f64::from(total) >= 0.20
}

#[inline]
pub(super) fn pixel_luma(buf: &[u8], idx: usize) -> u16 {
    (u16::from(buf[idx]) * 77 + u16::from(buf[idx + 1]) * 150 + u16::from(buf[idx + 2]) * 29) >> 8
}
