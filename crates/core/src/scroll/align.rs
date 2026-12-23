//! Two-stage coarse-to-fine vertical scroll alignment with dynamic-region
//! masking and Zero-Mean Normalized Cross-Correlation (ZNCC) verification.
//!
//! Algorithm pipeline:
//! 1. **Differential frame masking** (`dy = 0`): identifies dynamic columns
//!    (excluding fixed sidebars) and static header/footer bands.
//! 2. **Coarse 1D signature search**: computes compact per-row luma/gradient
//!    signatures across active columns and scans `min_dy..=max_dy` with
//!    `COARSE_STEP = 4`, keeping the top candidates.
//! 3. **Fine 2D MAD + ZNCC verification**: refines around the top coarse
//!    candidates, performs an exact (`row_step = 1`) ±2px micro-refinement, and
//!    validates absolute MAD, relative improvement over `dy = 0`, vertical
//!    texture energy, and ZNCC (`>= 0.85`).

/// Below this `dy = 0` MAD, frames are treated as stationary immediately.
pub(super) const ZERO_SCROLL_MAD: f64 = 1.5;
/// Largest mean absolute channel difference accepted as a valid alignment.
const MAX_ACCEPT_MAD: f64 = 6.5;
/// Best shifted MAD must beat `dy = 0` MAD by at least this factor so cursor
/// blinks or hover highlights on a stationary page never trigger false stitches.
const RELATIVE_MAD_RATIO: f64 = 0.45;
/// Minimum Zero-Mean Normalized Cross-Correlation required for a valid match,
/// rejecting misaligned shifts on sparse white/dark pages.
const MIN_ACCEPT_ZNCC: f64 = 0.85;
/// Tie-breaker margin for exact ties in genuinely repeating content.
const TIE_BREAK_MARGIN: f64 = 1e-4;
/// Minimum vertical texture energy required so flat solid-color regions are not
/// matched at arbitrary offsets.
const MIN_TEXTURE_ENERGY: f64 = 1.5;
/// Coarse search step in physical pixel rows.
/// Using `2` (together with 1D vertical signature smoothing) guarantees every
/// integer scroll shift lands within ±1px of a coarse probe so thin text lines
/// in terminals, code editors, and documents never drop out of top candidates.
const COARSE_STEP: u32 = 2;
/// Number of top coarse candidates refined in the 2D fine stage.
/// Higher count prevents periodic text line heights (terminals, code editors)
/// from crowding out the true upward/downward scroll shift.
const TOP_COARSE_CANDIDATES: usize = 12;
/// Fine refinement radius around each coarse candidate.
const FINE_RADIUS: u32 = 5;
/// Maximum number of horizontal columns sampled for dynamic masking & MAD.
const MAX_SAMPLE_COLS: usize = 64;

/// Compact 1D per-row feature used in the coarse alignment pass.
#[derive(Debug, Clone, Copy, Default)]
struct RowSignature {
    /// Mean luma across 4 horizontal quartiles of the active dynamic columns.
    bands: [u16; 4],
    /// Mean horizontal luma gradient across the active dynamic columns.
    grad: u16,
}

/// Detected active scrolling region between two frames at `dy = 0`.
pub(super) struct DynamicRegion {
    /// Sampled `x` pixel coordinates that changed at `dy = 0` (excludes fixed sidebars).
    pub(super) active_xs: Vec<usize>,
    /// Fraction (`0.0..=1.0`) of interior rows that changed at `dy = 0`.
    pub(super) changed_row_ratio: f64,
    /// Top interior row for alignment (skips static header).
    pub(super) y_start: u32,
    /// Bottom interior row (exclusive) for alignment (skips static footer).
    pub(super) y_end: u32,
    /// Detected textured sticky top bar height in physical pixels (`0` if none).
    pub(super) sticky_header_h: u32,
    /// Detected textured sticky bottom bar height in physical pixels (`0` if none).
    pub(super) sticky_footer_h: u32,
}

/// Shared immutable context for aligning two same-sized RGBA8 frames.
pub(super) struct AlignCtx<'a> {
    pub(super) prev: &'a [u8],
    pub(super) next: &'a [u8],
    pub(super) width: u32,
    pub(super) frame_h: u32,
    pub(super) region: &'a DynamicRegion,
    pub(super) zero_mad: f64,
}

impl<'a> AlignCtx<'a> {
    /// Returns a swapped view (`prev` <-> `next`) for upward-scroll alignment.
    fn swapped(&self) -> Self {
        Self {
            prev: self.next,
            next: self.prev,
            width: self.width,
            frame_h: self.frame_h,
            region: self.region,
            zero_mad: self.zero_mad,
        }
    }

    #[inline]
    fn row_bytes(&self) -> usize {
        self.width as usize * 4
    }
}

/// Detects the active scrolling columns (excluding static sidebars) and static
/// header/footer bands between `prev` and `next` at `dy = 0`.
pub(super) fn detect_dynamic_region(
    prev: &[u8],
    next: &[u8],
    width: u32,
    frame_h: u32,
) -> DynamicRegion {
    let w = width as usize;
    let row_bytes = w * 4;
    let col_count = w.clamp(1, MAX_SAMPLE_COLS);
    let col_step = (w / col_count).max(1);

    let mut all_xs = Vec::with_capacity(col_count);
    let mut x = 0_usize;
    while x < w && all_xs.len() < MAX_SAMPLE_COLS {
        all_xs.push(x);
        x += col_step;
    }

    // 1. Find columns that changed across interior rows at `dy = 0`.
    let margin_y = (frame_h / 8).max(1);
    let probe_y_start = margin_y;
    let probe_y_end = frame_h.saturating_sub(margin_y).max(probe_y_start + 1);
    let probe_row_step = ((probe_y_end - probe_y_start) / 32).max(1);

    let mut active_xs = Vec::with_capacity(all_xs.len());
    for &cx in &all_xs {
        let mut diff_sum = 0_u64;
        let mut diff_cnt = 0_u64;
        let mut y = probe_y_start;
        while y < probe_y_end {
            let idx = y as usize * row_bytes + cx * 4;
            diff_sum += u64::from(prev[idx].abs_diff(next[idx]));
            diff_sum += u64::from(prev[idx + 1].abs_diff(next[idx + 1]));
            diff_sum += u64::from(prev[idx + 2].abs_diff(next[idx + 2]));
            diff_cnt += 3;
            y += probe_row_step;
        }
        if diff_cnt > 0 && (diff_sum as f64 / diff_cnt as f64) >= 2.0 {
            active_xs.push(cx);
        }
    }
    // Require at least 25% of sampled columns to be dynamic before narrowing
    // `active_xs` (otherwise it's a localized hover/caret, not a sidebar).
    let min_dynamic_cols = (all_xs.len() / 4).max(4);
    if active_xs.len() < min_dynamic_cols {
        active_xs = all_xs;
    }

    // Measure what fraction of interior rows actually changed across `active_xs`
    // so localized animations (blinking cursor, hover button) are rejected early.
    let mut changed_rows = 0_u32;
    let mut probed_rows = 0_u32;
    let mut py = probe_y_start;
    while py < probe_y_end {
        if row_diff_at_y(prev, next, row_bytes, py, &active_xs) >= 1.5 {
            changed_rows += 1;
        }
        probed_rows += 1;
        py += probe_row_step;
    }
    let changed_row_ratio = if probed_rows == 0 {
        0.0
    } else {
        f64::from(changed_rows) / f64::from(probed_rows)
    };

    // 2. Detect static header / footer bands at `dy = 0`.
    let max_sticky = frame_h / 3;
    let mut static_top = 0_u32;
    while static_top < max_sticky
        && row_diff_at_y(prev, next, row_bytes, static_top, &active_xs) < 1.5
    {
        static_top += 1;
    }

    let mut static_bottom = 0_u32;
    while static_bottom < max_sticky {
        let y = frame_h - 1 - static_bottom;
        if row_diff_at_y(prev, next, row_bytes, y, &active_xs) < 1.5 {
            static_bottom += 1;
        } else {
            break;
        }
    }

    // Only treat a static top band as a sticky header if it contains visual
    // texture (not a uniform blank/white top margin).
    let sticky_header_h = if static_top >= 8
        && band_horizontal_texture(next, row_bytes, 0, static_top, &active_xs) >= 4.0
    {
        static_top
    } else {
        0
    };

    // Only treat a static bottom band as a sticky footer if it contains visual
    // texture (not a uniform blank/white bottom margin).
    let sticky_footer_h = if static_bottom >= 8
        && band_horizontal_texture(
            next,
            row_bytes,
            frame_h - static_bottom,
            frame_h,
            &active_xs,
        ) >= 4.0
    {
        static_bottom
    } else {
        0
    };

    // Use a thin 2px edge guard when no sticky bar is detected so fast upward
    // or downward scrolls retain up to ~98% usable overlap instead of dropping
    // 25% of the viewport to `margin_y`.
    let edge_guard = 2_u32;
    let y_start = static_top.max(edge_guard);
    let y_end = frame_h.saturating_sub(static_bottom.max(edge_guard));
    let (y_start, y_end) = if y_end > y_start + 16 {
        (y_start, y_end)
    } else {
        (margin_y, frame_h.saturating_sub(margin_y))
    };

    DynamicRegion {
        active_xs,
        changed_row_ratio,
        y_start,
        y_end,
        sticky_header_h,
        sticky_footer_h,
    }
}

/// Computes `dy = 0` RGB MAD across `region`.
pub(super) fn zero_shift_mad(prev: &[u8], next: &[u8], width: u32, region: &DynamicRegion) -> f64 {
    let overlap_end = region.y_end;
    if overlap_end <= region.y_start + 8 || region.active_xs.is_empty() {
        return f64::INFINITY;
    }
    let row_step = ((overlap_end - region.y_start) / 96).max(1);
    mad_with_step(
        prev,
        next,
        MadParams {
            row_bytes: width as usize * 4,
            dy: 0,
            active_xs: &region.active_xs,
            y_start: region.y_start,
            overlap_end,
            row_step,
        },
    )
}

/// Aligns `ctx.next` relative to `ctx.prev` in both downward (`+dy`) and upward
/// (`-dy`) directions, returning `(signed_delta_y, mad)` on a high-confidence match.
pub(super) fn align_bidirectional(
    ctx: &AlignCtx<'_>,
    min_dy: u32,
    max_dy: u32,
) -> Option<(i64, f64)> {
    let row_bytes = ctx.row_bytes();
    let prev_sigs = compute_row_signatures(ctx.prev, row_bytes, ctx.frame_h, &ctx.region.active_xs);
    let next_sigs = compute_row_signatures(ctx.next, row_bytes, ctx.frame_h, &ctx.region.active_xs);

    let down = best_alignment_with_sigs(ctx, &prev_sigs, &next_sigs, min_dy, max_dy);
    let swapped = ctx.swapped();
    let up = best_alignment_with_sigs(&swapped, &next_sigs, &prev_sigs, min_dy, max_dy);

    match (down, up) {
        (Some((d_dy, d_mad)), Some((u_dy, u_mad))) => {
            if d_mad <= u_mad {
                Some((i64::from(d_dy), d_mad))
            } else {
                Some((-i64::from(u_dy), u_mad))
            }
        }
        (Some((d_dy, d_mad)), None) => Some((i64::from(d_dy), d_mad)),
        (None, Some((u_dy, u_mad))) => Some((-i64::from(u_dy), u_mad)),
        (None, None) => None,
    }
}

/// One-way coarse-to-fine alignment where `ctx.prev[y + dy] == ctx.next[y]`.
pub(super) fn align_one_way(ctx: &AlignCtx<'_>, min_dy: u32, max_dy: u32) -> Option<(u32, f64)> {
    let row_bytes = ctx.row_bytes();
    let prev_sigs = compute_row_signatures(ctx.prev, row_bytes, ctx.frame_h, &ctx.region.active_xs);
    let next_sigs = compute_row_signatures(ctx.next, row_bytes, ctx.frame_h, &ctx.region.active_xs);
    best_alignment_with_sigs(ctx, &prev_sigs, &next_sigs, min_dy, max_dy)
}

/// Checks whether a small sub-threshold displacement (`2..min_dy`) aligns `prev`
/// and `next`, so slow trackpad scrolling accumulates cleanly instead of
/// flagging `Mismatch`.
pub(super) fn has_small_shift_match(ctx: &AlignCtx<'_>, min_dy: u32) -> bool {
    let swapped = ctx.swapped();
    let mut dy = 2_u32;
    while dy < min_dy {
        let mad_down = region_mad(ctx, dy);
        if mad_down <= MAX_ACCEPT_MAD && mad_down <= ctx.zero_mad * 0.65 {
            return true;
        }
        let mad_up = region_mad(&swapped, dy);
        if mad_up <= MAX_ACCEPT_MAD && mad_up <= ctx.zero_mad * 0.65 {
            return true;
        }
        dy += 2;
    }
    false
}

/// Two-stage coarse-to-fine matcher with MAD, relative-MAD, texture, and ZNCC gates.
fn best_alignment_with_sigs(
    ctx: &AlignCtx<'_>,
    prev_sigs: &[RowSignature],
    next_sigs: &[RowSignature],
    min_dy: u32,
    max_dy: u32,
) -> Option<(u32, f64)> {
    if min_dy > max_dy {
        return None;
    }

    // Stage 1: Coarse 1D signature search (step = COARSE_STEP).
    let mut top_coarse: [(u32, f64); TOP_COARSE_CANDIDATES] =
        [(0, f64::INFINITY); TOP_COARSE_CANDIDATES];
    let mut dy = min_dy;
    while dy <= max_dy {
        let score = coarse_sig_score(
            prev_sigs,
            next_sigs,
            dy,
            ctx.region.y_start,
            ctx.region.y_end,
        );
        if score < top_coarse[TOP_COARSE_CANDIDATES - 1].1 {
            top_coarse[TOP_COARSE_CANDIDATES - 1] = (dy, score);
            for i in (1..TOP_COARSE_CANDIDATES).rev() {
                if top_coarse[i].1 < top_coarse[i - 1].1 {
                    top_coarse.swap(i, i - 1);
                } else {
                    break;
                }
            }
        }
        dy += COARSE_STEP;
    }

    // Stage 2: Fine 2D RGB MAD verification in ±FINE_RADIUS around each top candidate.
    let mut best_dy = 0_u32;
    let mut best_mad = f64::INFINITY;
    let mut evaluated = Vec::with_capacity(TOP_COARSE_CANDIDATES * (FINE_RADIUS as usize * 2 + 1));

    for &(cand_dy, cand_score) in &top_coarse {
        if !cand_score.is_finite() {
            continue;
        }
        let lo = cand_dy.saturating_sub(FINE_RADIUS).max(min_dy);
        let hi = (cand_dy + FINE_RADIUS).min(max_dy);
        for d in lo..=hi {
            if evaluated.contains(&d) {
                continue;
            }
            evaluated.push(d);
            let mad = region_mad(ctx, d);
            if mad + TIE_BREAK_MARGIN < best_mad
                || ((mad - best_mad).abs() <= TIE_BREAK_MARGIN && (best_dy == 0 || d < best_dy))
            {
                best_mad = mad;
                best_dy = d;
            }
        }
    }

    if best_dy == 0 || !best_mad.is_finite() {
        return None;
    }

    // Stage 3: Exact 1-pixel micro-refinement (`row_step = 1`) around `best_dy`
    // to eliminate row-sampling aliasing on thin horizontal strokes/text lines.
    let micro_lo = best_dy.saturating_sub(2).max(min_dy);
    let micro_hi = (best_dy + 2).min(max_dy);
    let mut exact_dy = best_dy;
    let mut exact_mad = f64::INFINITY;
    for d in micro_lo..=micro_hi {
        let mad = region_mad_exact(ctx, d);
        if mad + TIE_BREAK_MARGIN < exact_mad
            || ((mad - exact_mad).abs() <= TIE_BREAK_MARGIN && d < exact_dy)
        {
            exact_mad = mad;
            exact_dy = d;
        }
    }
    best_dy = exact_dy;
    best_mad = exact_mad;

    // Gate 1: Strict absolute + relative MAD gate against unshifted `dy = 0`.
    if best_mad > MAX_ACCEPT_MAD || best_mad > ctx.zero_mad * RELATIVE_MAD_RATIO {
        return None;
    }

    // Gate 2: Reject nearly flat solid-color bands (with exact fallback if the
    // strided sample happens to alias into periodic blank line gaps).
    let overlap_end = ctx.region.y_end.saturating_sub(best_dy);
    let row_bytes = ctx.row_bytes();
    let mut tex_next = vertical_texture_energy(
        ctx.next,
        row_bytes,
        ctx.region.y_start,
        overlap_end,
        &ctx.region.active_xs,
        false,
    );
    let mut tex_prev = vertical_texture_energy(
        ctx.prev,
        row_bytes,
        ctx.region.y_start + best_dy,
        overlap_end + best_dy,
        &ctx.region.active_xs,
        false,
    );
    if tex_next < MIN_TEXTURE_ENERGY && tex_prev < MIN_TEXTURE_ENERGY {
        tex_next = vertical_texture_energy(
            ctx.next,
            row_bytes,
            ctx.region.y_start,
            overlap_end,
            &ctx.region.active_xs,
            true,
        );
        tex_prev = vertical_texture_energy(
            ctx.prev,
            row_bytes,
            ctx.region.y_start + best_dy,
            overlap_end + best_dy,
            &ctx.region.active_xs,
            true,
        );
    }
    if tex_next < MIN_TEXTURE_ENERGY && tex_prev < MIN_TEXTURE_ENERGY {
        return None;
    }

    // Gate 3: Zero-Mean Normalized Cross-Correlation (ZNCC) check.
    let zncc = region_luma_zncc(ctx, best_dy);
    if zncc < MIN_ACCEPT_ZNCC {
        return None;
    }

    Some((best_dy, best_mad))
}

/// Computes Zero-Mean Normalized Cross-Correlation (ZNCC) on luma values
/// between `ctx.prev[y + dy]` and `ctx.next[y]` across `active_xs`.
fn region_luma_zncc(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.y_start + 8 || ctx.region.active_xs.is_empty() {
        return 0.0;
    }
    let row_step = ((overlap_end - ctx.region.y_start) / 64).max(1);
    if let Some(zncc) = region_luma_zncc_with_step(ctx, dy, overlap_end, row_step) {
        return zncc;
    }
    if row_step > 1 {
        return region_luma_zncc_with_step(ctx, dy, overlap_end, 1).unwrap_or(0.0);
    }
    0.0
}

fn region_luma_zncc_with_step(
    ctx: &AlignCtx<'_>,
    dy: u32,
    overlap_end: u32,
    row_step: u32,
) -> Option<f64> {
    let row_bytes = ctx.row_bytes();

    let mut n = 0_f64;
    let mut sum_a = 0_f64;
    let mut sum_b = 0_f64;
    let mut sum_aa = 0_f64;
    let mut sum_bb = 0_f64;
    let mut sum_ab = 0_f64;

    let mut y = ctx.region.y_start;
    while y < overlap_end {
        let prev_row = (y + dy) as usize * row_bytes;
        let next_row = y as usize * row_bytes;
        for &x in &ctx.region.active_xs {
            let a = f64::from(pixel_luma(ctx.prev, prev_row + x * 4));
            let b = f64::from(pixel_luma(ctx.next, next_row + x * 4));
            sum_a += a;
            sum_b += b;
            sum_aa += a * a;
            sum_bb += b * b;
            sum_ab += a * b;
            n += 1.0;
        }
        y += row_step;
    }

    if n < 16.0 {
        return None;
    }
    let var_a = (sum_aa - (sum_a * sum_a) / n).max(0.0);
    let var_b = (sum_bb - (sum_b * sum_b) / n).max(0.0);
    let denom = (var_a * var_b).sqrt();
    if denom < 1e-6 {
        return None;
    }
    let cov = sum_ab - (sum_a * sum_b) / n;
    Some((cov / denom).clamp(-1.0, 1.0))
}

fn coarse_sig_score(
    prev_sigs: &[RowSignature],
    next_sigs: &[RowSignature],
    dy: u32,
    y_start: u32,
    y_end: u32,
) -> f64 {
    let overlap_end = y_end.saturating_sub(dy);
    if overlap_end <= y_start + 8 {
        return f64::INFINITY;
    }
    let row_step = ((overlap_end - y_start) / 64).max(1);
    let mut sum = 0_u64;
    let mut count = 0_u64;
    let mut y = y_start;
    while y < overlap_end {
        let a = prev_sigs[(y + dy) as usize];
        let b = next_sigs[y as usize];
        sum += u64::from(a.bands[0].abs_diff(b.bands[0]));
        sum += u64::from(a.bands[1].abs_diff(b.bands[1]));
        sum += u64::from(a.bands[2].abs_diff(b.bands[2]));
        sum += u64::from(a.bands[3].abs_diff(b.bands[3]));
        sum += u64::from(a.grad.abs_diff(b.grad)) * 2;
        count += 6;
        y += row_step;
    }
    if count == 0 {
        f64::INFINITY
    } else {
        sum as f64 / count as f64
    }
}

fn region_mad(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.y_start + 8 || ctx.region.active_xs.is_empty() {
        return f64::INFINITY;
    }
    let row_step = ((overlap_end - ctx.region.y_start) / 96).max(1);
    mad_with_step(
        ctx.prev,
        ctx.next,
        MadParams {
            row_bytes: ctx.row_bytes(),
            dy,
            active_xs: &ctx.region.active_xs,
            y_start: ctx.region.y_start,
            overlap_end,
            row_step,
        },
    )
}

fn region_mad_exact(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.y_start + 8 || ctx.region.active_xs.is_empty() {
        return f64::INFINITY;
    }
    mad_with_step(
        ctx.prev,
        ctx.next,
        MadParams {
            row_bytes: ctx.row_bytes(),
            dy,
            active_xs: &ctx.region.active_xs,
            y_start: ctx.region.y_start,
            overlap_end,
            row_step: 1,
        },
    )
}

/// Sampling band and stride parameters for [`mad_with_step`].
#[derive(Debug, Clone, Copy)]
struct MadParams<'a> {
    row_bytes: usize,
    dy: u32,
    active_xs: &'a [usize],
    y_start: u32,
    overlap_end: u32,
    row_step: u32,
}

fn mad_with_step(prev: &[u8], next: &[u8], params: MadParams<'_>) -> f64 {
    let mut sum = 0_u64;
    let mut count = 0_u64;

    let mut y = params.y_start;
    while y < params.overlap_end {
        let prev_row = (y + params.dy) as usize * params.row_bytes;
        let next_row = y as usize * params.row_bytes;
        for &x in params.active_xs {
            let p_idx = prev_row + x * 4;
            let n_idx = next_row + x * 4;
            sum += u64::from(prev[p_idx].abs_diff(next[n_idx]));
            sum += u64::from(prev[p_idx + 1].abs_diff(next[n_idx + 1]));
            sum += u64::from(prev[p_idx + 2].abs_diff(next[n_idx + 2]));
            count += 3;
        }
        y += params.row_step;
    }

    if count == 0 {
        f64::INFINITY
    } else {
        sum as f64 / count as f64
    }
}

fn compute_row_signatures(
    buf: &[u8],
    row_bytes: usize,
    frame_h: u32,
    active_xs: &[usize],
) -> Vec<RowSignature> {
    let mut sigs = vec![RowSignature::default(); frame_h as usize];
    if active_xs.is_empty() {
        return sigs;
    }
    let n = active_xs.len();
    for (y, sig) in sigs.iter_mut().enumerate() {
        let base = y * row_bytes;
        let mut band_sums = [0_u32; 4];
        let mut band_cnts = [0_u32; 4];
        let mut grad_sum = 0_u32;
        let mut prev_luma = pixel_luma(buf, base + active_xs[0] * 4);

        for (i, &x) in active_xs.iter().enumerate() {
            let luma = pixel_luma(buf, base + x * 4);
            let b = (i * 4) / n;
            band_sums[b] += u32::from(luma);
            band_cnts[b] += 1;
            if i > 0 {
                grad_sum += u32::from(luma.abs_diff(prev_luma));
            }
            prev_luma = luma;
        }

        for b in 0..4 {
            if let Some(avg) = band_sums[b].checked_div(band_cnts[b]) {
                sig.bands[b] = avg as u16;
            }
        }
        if n > 1 {
            sig.grad = (grad_sum / (n as u32 - 1)) as u16;
        }
    }
    // Light `[1, 2, 1] / 4` vertical smoothing widens the basin of attraction
    // for thin horizontal strokes (text lines) so coarse probing never misses
    // the true shift due to 1px offset or row-stride aliasing.
    if sigs.len() < 3 {
        return sigs;
    }
    let mut smoothed = sigs.clone();
    for y in 1..(sigs.len() - 1) {
        let a = sigs[y - 1];
        let b = sigs[y];
        let c = sigs[y + 1];
        let mut bands = [0_u16; 4];
        for i in 0..4 {
            bands[i] = (u32::from(a.bands[i]) + u32::from(b.bands[i]) * 2 + u32::from(c.bands[i]))
                .wrapping_shr(2) as u16;
        }
        let grad =
            (u32::from(a.grad) + u32::from(b.grad) * 2 + u32::from(c.grad)).wrapping_shr(2) as u16;
        smoothed[y] = RowSignature { bands, grad };
    }
    smoothed
}

fn row_diff_at_y(prev: &[u8], next: &[u8], row_bytes: usize, y: u32, xs: &[usize]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let base = y as usize * row_bytes;
    let mut sum = 0_u64;
    for &x in xs {
        let idx = base + x * 4;
        sum += u64::from(prev[idx].abs_diff(next[idx]));
        sum += u64::from(prev[idx + 1].abs_diff(next[idx + 1]));
        sum += u64::from(prev[idx + 2].abs_diff(next[idx + 2]));
    }
    sum as f64 / (xs.len() * 3) as f64
}

fn band_horizontal_texture(
    buf: &[u8],
    row_bytes: usize,
    y_start: u32,
    y_end: u32,
    xs: &[usize],
) -> f64 {
    if xs.len() < 2 || y_end <= y_start {
        return 0.0;
    }
    let step = ((y_end - y_start) / 8).max(1);
    let mut sum = 0_u64;
    let mut count = 0_u64;
    let mut y = y_start;
    while y < y_end {
        let base = y as usize * row_bytes;
        let mut prev_luma = pixel_luma(buf, base + xs[0] * 4);
        for &x in &xs[1..] {
            let luma = pixel_luma(buf, base + x * 4);
            sum += u64::from(luma.abs_diff(prev_luma));
            count += 1;
            prev_luma = luma;
        }
        y += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

fn vertical_texture_energy(
    buf: &[u8],
    row_bytes: usize,
    y_start: u32,
    y_end: u32,
    xs: &[usize],
    exact: bool,
) -> f64 {
    if xs.is_empty() || y_end <= y_start + 2 {
        return 0.0;
    }
    let step = if exact {
        1
    } else {
        ((y_end - y_start) / 32).max(1)
    };
    let mut sum = 0_u64;
    let mut count = 0_u64;
    let mut y = y_start;
    while y + step < y_end {
        let base_a = y as usize * row_bytes;
        let base_b = (y + step) as usize * row_bytes;
        for &x in xs {
            let la = pixel_luma(buf, base_a + x * 4);
            let lb = pixel_luma(buf, base_b + x * 4);
            sum += u64::from(la.abs_diff(lb));
            count += 1;
        }
        y += step;
    }
    if count == 0 {
        0.0
    } else {
        sum as f64 / count as f64
    }
}

#[inline]
fn pixel_luma(buf: &[u8], idx: usize) -> u16 {
    (u16::from(buf[idx]) * 77 + u16::from(buf[idx + 1]) * 150 + u16::from(buf[idx + 2]) * 29) >> 8
}
