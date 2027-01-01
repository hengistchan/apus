//! Three-stage vertical scroll alignment built on box-averaged multi-band
//! signatures, spaced local-minima peak selection, and exact native-pixel
//! verification.
//!
//! Orthogonal parameters (replacing the old ~19 coupled heuristics):
//! 1. [`MIN_OVERLAP_ROWS`] — minimum physical overlap rows (`24`).
//! 2. [`MAX_ACCEPT_MAE`] — mean RGB error bound on native pixels (`6.5`,
//!    tightened to `4.0` on small overlaps).
//! 3. [`RELATIVE_MAE_RATIO`] — shift must decisively beat `dy = 0` (`0.45`).
//! 4. [`MAX_FG_MAE`] — mean RGB error bound on textured/non-flat rows (`16.0`),
//!    preventing flat dark/white backgrounds from diluting mismatches.
//! 5. [`MAX_OUTLIER_ROW_RATIO`] — max fraction of textured rows differing by
//!    more than `20.0` (`0.25`).
//! 6. [`MIN_ZNCC`] — structural luma correlation (`0.85`, `0.92` on small overlaps).

use super::bands::{BandFrame, MotionRegion, band_cell_diff, pixel_luma, row_is_textured};
use super::{STATIONARY_MAE_FLOOR, ScrollRejectReason};

/// Below this `dy = 0` RGB MAE, frames are treated as stationary immediately.
pub(super) const ZERO_SCROLL_MAE: f64 = STATIONARY_MAE_FLOOR;
/// Minimum physical overlap rows required for any accepted alignment.
const MIN_OVERLAP_ROWS: u32 = 24;
/// Largest mean RGB channel error accepted at native resolution.
const MAX_ACCEPT_MAE: f64 = 6.5;
/// Best shifted MAE must beat `dy = 0` MAE by at least this factor.
const RELATIVE_MAE_RATIO: f64 = 0.45;
/// Mean RGB error bound computed strictly across non-flat (textured) rows.
const MAX_FG_MAE: f64 = 16.0;
/// Maximum fraction of textured rows permitted to exceed `OUTLIER_ROW_DIFF`.
const MAX_OUTLIER_ROW_RATIO: f64 = 0.25;
/// Per-row mean RGB error above which a textured row counts as an outlier.
const OUTLIER_ROW_DIFF: f64 = 20.0;
/// Minimum Zero-Mean Normalized Cross-Correlation required for acceptance.
const MIN_ZNCC: f64 = 0.85;
/// Minimum vertical texture energy required to reject flat solid-color bands.
const MIN_TEXTURE_ENERGY: f64 = STATIONARY_MAE_FLOOR;

/// Small-overlap tightening threshold (`< max(64, usable_h * 25%)`).
const SMALL_OVERLAP_MIN_PX: u32 = 64;
const SMALL_OVERLAP_FRAC: f64 = 0.25;
const SMALL_OVERLAP_MAX_MAE: f64 = 4.0;
const SMALL_OVERLAP_MIN_ZNCC: f64 = 0.92;
const SMALL_OVERLAP_MIN_TEX_ROWS: u32 = 16;
const SMALL_OVERLAP_MIN_TEX_RATIO: f64 = 0.45;

/// Multi-band coarse search step and peak-spacing configuration.
const COARSE_STEP: u32 = 2;
const MAX_PEAKS: usize = 12;
const PEAK_MIN_SEPARATION: u32 = 6;
const FINE_RADIUS: u32 = 4;
const VELOCITY_WINDOW: u32 = 24;

/// When two fully verified candidates exist, prefer the larger overlap
/// (smaller `dy`) unless the smaller overlap is decisively better.
const OVERLAP_PREF_FACTOR: f64 = 1.5;
const OVERLAP_PREF_OFFSET: f64 = 0.5;

/// Shared immutable context for aligning two same-sized RGBA8 frames.
pub(super) struct AlignCtx<'a> {
    pub(super) prev: &'a [u8],
    pub(super) next: &'a [u8],
    pub(super) prev_bands: &'a BandFrame,
    pub(super) next_bands: &'a BandFrame,
    pub(super) width: u32,
    pub(super) region: &'a MotionRegion,
    pub(super) zero_mae: f64,
}

impl<'a> AlignCtx<'a> {
    fn swapped(&self) -> Self {
        Self {
            prev: self.next,
            next: self.prev,
            prev_bands: self.next_bands,
            next_bands: self.prev_bands,
            width: self.width,
            region: self.region,
            zero_mae: self.zero_mae,
        }
    }

    #[inline]
    fn row_bytes(&self) -> usize {
        self.width as usize * 4
    }
}

/// Verified vertical alignment result.
#[derive(Debug, Clone, Copy)]
pub(super) struct AlignMatch {
    pub(super) delta_y: i64,
}

/// Computes `dy = 0` native RGB MAE across `region.exact_xs`.
pub(super) fn zero_shift_mae(prev: &[u8], next: &[u8], width: u32, region: &MotionRegion) -> f64 {
    let overlap_end = region.align_y_end;
    if overlap_end <= region.align_y_start + 8 || region.exact_xs.is_empty() {
        return f64::INFINITY;
    }
    let row_step = ((overlap_end - region.align_y_start) / 96).max(1);
    mae_with_step(
        prev,
        next,
        width as usize * 4,
        0,
        &region.exact_xs,
        region.align_y_start,
        overlap_end,
        row_step,
    )
}

/// Aligns `ctx.next` relative to `ctx.prev` in both downward (`+dy`) and upward
/// (`-dy`) directions, seeding the search around `predicted_dy` when available.
pub(super) fn align_bidirectional(
    ctx: &AlignCtx<'_>,
    min_dy: u32,
    max_dy: u32,
    predicted_dy: Option<i64>,
) -> Result<AlignMatch, ScrollRejectReason> {
    let pred_down = predicted_dy.filter(|&d| d > 0).map(|d| d as u32);
    let pred_up = predicted_dy
        .filter(|&d| d < 0)
        .map(|d| d.unsigned_abs() as u32);

    let down = align_one_way(ctx, min_dy, max_dy, pred_down);
    let swapped = ctx.swapped();
    let up = align_one_way(&swapped, min_dy, max_dy, pred_up);

    match (down, up) {
        (Ok((d_dy, d_mae)), Ok((u_dy, u_mae))) => {
            // Prefer the larger overlap (smaller |dy|) unless the smaller
            // overlap is decisively better.
            let pick_down = if d_dy <= u_dy {
                u_mae * OVERLAP_PREF_FACTOR + OVERLAP_PREF_OFFSET >= d_mae
            } else {
                d_mae * OVERLAP_PREF_FACTOR + OVERLAP_PREF_OFFSET < u_mae
            };
            if pick_down {
                Ok(AlignMatch {
                    delta_y: i64::from(d_dy),
                })
            } else {
                Ok(AlignMatch {
                    delta_y: -i64::from(u_dy),
                })
            }
        }
        (Ok((d_dy, _)), Err(_)) => Ok(AlignMatch {
            delta_y: i64::from(d_dy),
        }),
        (Err(_), Ok((u_dy, _))) => Ok(AlignMatch {
            delta_y: -i64::from(u_dy),
        }),
        (Err(e_down), Err(e_up)) => Err(more_informative_reason(e_down, e_up)),
    }
}

/// One-way alignment where `ctx.prev[y + dy] ≈ ctx.next[y]`.
pub(super) fn align_one_way(
    ctx: &AlignCtx<'_>,
    min_dy: u32,
    max_dy: u32,
    predicted_dy: Option<u32>,
) -> Result<(u32, f64), ScrollRejectReason> {
    if min_dy > max_dy || ctx.region.exact_xs.is_empty() || ctx.region.active_band_count == 0 {
        return Err(ScrollRejectReason::InsufficientOverlap);
    }

    // Stage 1: Multi-band coarse search with spaced local-minima selection so
    // distant repeating lines (e.g. identical chat headers) stay represented
    // alongside the predicted-velocity peak.
    let peaks = find_coarse_peaks(ctx, min_dy, max_dy, predicted_dy);
    if peaks.is_empty() {
        return Err(ScrollRejectReason::NoCandidate);
    }

    // Stage 2: Native-pixel refinement around each coarse peak (`±FINE_RADIUS`).
    let mut evaluated = Vec::with_capacity(peaks.len() * (FINE_RADIUS as usize * 2 + 1));
    let mut candidates = Vec::new();
    let max_mae = MAX_ACCEPT_MAE.min(ctx.zero_mae * RELATIVE_MAE_RATIO);
    for cand_dy in peaks {
        let lo = cand_dy.saturating_sub(FINE_RADIUS).max(min_dy);
        let hi = (cand_dy + FINE_RADIUS).min(max_dy);
        for d in lo..=hi {
            if evaluated.contains(&d) {
                continue;
            }
            evaluated.push(d);
            let mae = region_mae_strided(ctx, d);
            if mae.is_finite() && mae <= max_mae * 1.35 + 1.0 {
                candidates.push((d, mae));
            }
        }
    }
    if candidates.is_empty() {
        return Err(ScrollRejectReason::NoCandidate);
    }

    // Re-score passing candidates at exact `row_step = 1` across `exact_xs`.
    let mut exact: Vec<(u32, f64)> = candidates
        .into_iter()
        .map(|(d, _)| (d, region_mae_exact(ctx, d)))
        .filter(|&(_, mae)| mae.is_finite() && mae <= max_mae)
        .collect();
    if exact.is_empty() {
        return Err(ScrollRejectReason::NoCandidate);
    }
    exact.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    // Stage 3: Orthogonal exact verification + overlap-aware selection.
    let usable_h = ctx.region.usable_height();
    let mut winner: Option<(u32, f64)> = None;
    let mut last_reject = ScrollRejectReason::NoCandidate;

    for (dy, mae) in exact {
        match verify_candidate(ctx, dy, mae, usable_h) {
            Ok(()) => match winner {
                None => winner = Some((dy, mae)),
                Some((win_dy, win_mae)) => {
                    if dy < win_dy && mae <= win_mae * OVERLAP_PREF_FACTOR + OVERLAP_PREF_OFFSET {
                        winner = Some((dy, mae));
                    }
                }
            },
            Err(reason) => last_reject = reason,
        }
    }

    winner.ok_or(last_reject)
}

/// Checks whether a small sub-threshold shift (`2..min_dy`) aligns `prev` and
/// `next`, allowing slow trackpad scrolling to accumulate cleanly.
pub(super) fn has_small_shift_match(ctx: &AlignCtx<'_>, min_dy: u32) -> bool {
    let swapped = ctx.swapped();
    let mut dy = 2_u32;
    while dy < min_dy {
        let mae_down = region_mae_strided(ctx, dy);
        if mae_down <= MAX_ACCEPT_MAE && mae_down <= ctx.zero_mae * 0.65 {
            return true;
        }
        let mae_up = region_mae_strided(&swapped, dy);
        if mae_up <= MAX_ACCEPT_MAE && mae_up <= ctx.zero_mae * 0.65 {
            return true;
        }
        dy += 2;
    }
    false
}

/// Scans the multi-band representation and returns up to [`MAX_PEAKS`] spaced
/// local minima, prioritizing the window around `predicted_dy` first.
fn find_coarse_peaks(
    ctx: &AlignCtx<'_>,
    min_dy: u32,
    max_dy: u32,
    predicted_dy: Option<u32>,
) -> Vec<u32> {
    let coarse_cap = ((max_dy.saturating_sub(min_dy)) / COARSE_STEP) as usize
        + (VELOCITY_WINDOW as usize * 2)
        + 4;
    let mut scored: Vec<(u32, f64)> = Vec::with_capacity(coarse_cap);

    let pred_window = predicted_dy.map(|pred| {
        let lo = pred.saturating_sub(VELOCITY_WINDOW).max(min_dy);
        let hi = pred.saturating_add(VELOCITY_WINDOW).min(max_dy);
        for dy in lo..=hi {
            let s = coarse_band_score(ctx, dy);
            if s.is_finite() {
                scored.push((dy, s));
            }
        }
        (lo, hi)
    });

    let mut dy = min_dy;
    while dy <= max_dy {
        let already_scored = pred_window.is_some_and(|(lo, hi)| dy >= lo && dy <= hi);
        if !already_scored {
            let s = coarse_band_score(ctx, dy);
            if s.is_finite() {
                scored.push((dy, s));
            }
        }
        dy = dy.saturating_add(COARSE_STEP);
    }

    scored.sort_by(|a, b| {
        a.1.partial_cmp(&b.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.0.cmp(&b.0))
    });

    let mut peaks: Vec<u32> = Vec::with_capacity(MAX_PEAKS);
    for (cand_dy, _) in scored {
        if peaks
            .iter()
            .any(|&p| p.abs_diff(cand_dy) < PEAK_MIN_SEPARATION)
        {
            continue;
        }
        peaks.push(cand_dy);
        if peaks.len() >= MAX_PEAKS {
            break;
        }
    }
    peaks
}

fn coarse_band_score(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let y_start = ctx.region.align_y_start;
    let overlap_end = ctx.region.align_y_end.saturating_sub(dy);
    if overlap_end <= y_start + 8 {
        return f64::INFINITY;
    }
    // Keep coarse sampling dense enough (~128 samples, max stride ~13px on a
    // 1710px Retina window) so a single text line flanked by huge blank gaps
    // is never stepped over.
    let row_step = ((overlap_end - y_start) / 128).max(1);
    let band_count = ctx.region.band_count;
    let active = &ctx.region.active_bands;

    let mut sum = 0_u64;
    let mut count = 0_u64;
    let mut y = y_start;
    while y < overlap_end {
        let row_a = ctx.prev_bands.row(y + dy);
        let row_b = ctx.next_bands.row(y);
        for b in 0..band_count {
            if active[b] {
                sum += u64::from(band_cell_diff(row_a[b], row_b[b]));
                count += 5;
            }
        }
        y += row_step;
    }
    if count == 0 {
        f64::INFINITY
    } else {
        sum as f64 / count as f64
    }
}

/// Verifies a single exact-scored candidate against all orthogonal gates.
fn verify_candidate(
    ctx: &AlignCtx<'_>,
    dy: u32,
    exact_mae: f64,
    usable_h: u32,
) -> Result<(), ScrollRejectReason> {
    let y_start = ctx.region.align_y_start;
    let overlap_end = ctx.region.align_y_end.saturating_sub(dy);
    if overlap_end <= y_start {
        return Err(ScrollRejectReason::InsufficientOverlap);
    }
    let overlap_h = overlap_end - y_start;
    if overlap_h < MIN_OVERLAP_ROWS {
        return Err(ScrollRejectReason::InsufficientOverlap);
    }

    let small_limit = ((f64::from(usable_h) * SMALL_OVERLAP_FRAC).round() as u32)
        .max(SMALL_OVERLAP_MIN_PX)
        .min(usable_h);
    let is_small = overlap_h < small_limit;
    if is_small && exact_mae > SMALL_OVERLAP_MAX_MAE {
        return Err(ScrollRejectReason::HighForegroundError);
    }

    let row_bytes = ctx.row_bytes();
    let xs = &ctx.region.exact_xs;
    let mut active_rows = 0_u32;
    let mut outlier_rows = 0_u32;
    let mut fg_diff_sum = 0_f64;
    let mut fg_vert_sum = 0_f64;

    for y in y_start..overlap_end {
        let prev_row = (y + dy) as usize * row_bytes;
        let next_row = y as usize * row_bytes;
        let prev_vert_diff = if y > y_start {
            row_diff_pair(ctx.prev, prev_row, ctx.prev, prev_row - row_bytes, xs)
        } else {
            0.0
        };
        let next_vert_diff = if y > y_start {
            row_diff_pair(ctx.next, next_row, ctx.next, next_row - row_bytes, xs)
        } else {
            0.0
        };
        let prev_vert = prev_vert_diff >= 2.0;
        let next_vert = next_vert_diff >= 2.0;
        let textured = prev_vert
            || next_vert
            || row_is_textured(ctx.prev, prev_row, xs)
            || row_is_textured(ctx.next, next_row, xs);
        let rdiff = row_diff_pair(ctx.prev, prev_row, ctx.next, next_row, xs);
        if textured || rdiff > OUTLIER_ROW_DIFF * 0.5 {
            active_rows += 1;
            fg_diff_sum += rdiff;
            fg_vert_sum += prev_vert_diff.max(next_vert_diff);
            if rdiff > OUTLIER_ROW_DIFF {
                outlier_rows += 1;
            }
        }
    }

    if active_rows == 0 {
        return Err(ScrollRejectReason::LowTexture);
    }
    if is_small {
        let tex_ratio = f64::from(active_rows) / f64::from(overlap_h);
        if active_rows < SMALL_OVERLAP_MIN_TEX_ROWS && tex_ratio < SMALL_OVERLAP_MIN_TEX_RATIO {
            return Err(ScrollRejectReason::InsufficientOverlap);
        }
    }

    if fg_diff_sum / f64::from(active_rows) > MAX_FG_MAE {
        return Err(ScrollRejectReason::HighForegroundError);
    }
    if f64::from(outlier_rows) / f64::from(active_rows) > MAX_OUTLIER_ROW_RATIO {
        return Err(ScrollRejectReason::TooManyOutlierRows);
    }

    let mut tex_next =
        vertical_texture_energy(ctx.next, row_bytes, y_start, overlap_end, xs, false);
    let mut tex_prev = vertical_texture_energy(
        ctx.prev,
        row_bytes,
        y_start + dy,
        overlap_end + dy,
        xs,
        false,
    );
    if tex_next < MIN_TEXTURE_ENERGY && tex_prev < MIN_TEXTURE_ENERGY {
        tex_next = vertical_texture_energy(ctx.next, row_bytes, y_start, overlap_end, xs, true);
        tex_prev = vertical_texture_energy(
            ctx.prev,
            row_bytes,
            y_start + dy,
            overlap_end + dy,
            xs,
            true,
        );
    }
    // Sparse pages with large blank gaps between paragraphs dilute global
    // `vertical_texture_energy` below `MIN_TEXTURE_ENERGY` even when a real
    // paragraph aligns with near-zero error; accept when foreground rows
    // themselves carry clear vertical contrast.
    let fg_vert_energy = fg_vert_sum / f64::from(active_rows);
    let has_sparse_fg_texture = active_rows >= 4 && fg_vert_energy >= 2.5;
    if tex_next < MIN_TEXTURE_ENERGY && tex_prev < MIN_TEXTURE_ENERGY && !has_sparse_fg_texture {
        return Err(ScrollRejectReason::LowTexture);
    }

    let zncc = region_luma_zncc(ctx, dy);
    let min_zncc = if is_small {
        SMALL_OVERLAP_MIN_ZNCC
    } else {
        MIN_ZNCC
    };
    if zncc < min_zncc {
        return Err(ScrollRejectReason::LowCorrelation);
    }

    Ok(())
}

fn region_mae_strided(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.align_y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.align_y_start + 8 || ctx.region.exact_xs.is_empty() {
        return f64::INFINITY;
    }
    let row_step = ((overlap_end - ctx.region.align_y_start) / 96).max(1);
    mae_with_step(
        ctx.prev,
        ctx.next,
        ctx.row_bytes(),
        dy,
        &ctx.region.exact_xs,
        ctx.region.align_y_start,
        overlap_end,
        row_step,
    )
}

fn region_mae_exact(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.align_y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.align_y_start + 8 || ctx.region.exact_xs.is_empty() {
        return f64::INFINITY;
    }
    mae_with_step(
        ctx.prev,
        ctx.next,
        ctx.row_bytes(),
        dy,
        &ctx.region.exact_xs,
        ctx.region.align_y_start,
        overlap_end,
        1,
    )
}

// Low-level strided MAE kernel passes flat slice + stride scalars directly to avoid wrapper indirection in hot alignment loops.
#[allow(clippy::too_many_arguments)]
fn mae_with_step(
    prev: &[u8],
    next: &[u8],
    row_bytes: usize,
    dy: u32,
    xs: &[usize],
    y_start: u32,
    overlap_end: u32,
    row_step: u32,
) -> f64 {
    let mut sum = 0_u64;
    let mut count = 0_u64;
    let mut y = y_start;
    while y < overlap_end {
        let prev_row = (y + dy) as usize * row_bytes;
        let next_row = y as usize * row_bytes;
        for &x in xs {
            let p_idx = prev_row + x * 4;
            let n_idx = next_row + x * 4;
            sum += u64::from(prev[p_idx].abs_diff(next[n_idx]));
            sum += u64::from(prev[p_idx + 1].abs_diff(next[n_idx + 1]));
            sum += u64::from(prev[p_idx + 2].abs_diff(next[n_idx + 2]));
            count += 3;
        }
        y += row_step;
    }
    if count == 0 {
        f64::INFINITY
    } else {
        sum as f64 / count as f64
    }
}

fn row_diff_pair(prev: &[u8], prev_row: usize, next: &[u8], next_row: usize, xs: &[usize]) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut sum = 0_u64;
    for &x in xs {
        let p_idx = prev_row + x * 4;
        let n_idx = next_row + x * 4;
        sum += u64::from(prev[p_idx].abs_diff(next[n_idx]));
        sum += u64::from(prev[p_idx + 1].abs_diff(next[n_idx + 1]));
        sum += u64::from(prev[p_idx + 2].abs_diff(next[n_idx + 2]));
    }
    sum as f64 / (xs.len() * 3) as f64
}

fn region_luma_zncc(ctx: &AlignCtx<'_>, dy: u32) -> f64 {
    let overlap_end = ctx.region.align_y_end.saturating_sub(dy);
    if overlap_end <= ctx.region.align_y_start + 8 || ctx.region.exact_xs.is_empty() {
        return 0.0;
    }
    let row_step = ((overlap_end - ctx.region.align_y_start) / 64).max(1);
    if let Some(z) = zncc_with_step(ctx, dy, overlap_end, row_step) {
        return z;
    }
    if row_step > 1 {
        return zncc_with_step(ctx, dy, overlap_end, 1).unwrap_or(0.0);
    }
    0.0
}

fn zncc_with_step(ctx: &AlignCtx<'_>, dy: u32, overlap_end: u32, row_step: u32) -> Option<f64> {
    let row_bytes = ctx.row_bytes();
    let mut n = 0_f64;
    let mut sum_a = 0_f64;
    let mut sum_b = 0_f64;
    let mut sum_aa = 0_f64;
    let mut sum_bb = 0_f64;
    let mut sum_ab = 0_f64;

    let mut y = ctx.region.align_y_start;
    while y < overlap_end {
        let prev_row = (y + dy) as usize * row_bytes;
        let next_row = y as usize * row_bytes;
        for &x in &ctx.region.exact_xs {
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
    Some(((sum_ab - (sum_a * sum_b) / n) / denom).clamp(-1.0, 1.0))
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

fn more_informative_reason(a: ScrollRejectReason, b: ScrollRejectReason) -> ScrollRejectReason {
    let rank = |r: ScrollRejectReason| match r {
        ScrollRejectReason::HighForegroundError => 5,
        ScrollRejectReason::TooManyOutlierRows => 4,
        ScrollRejectReason::LowCorrelation => 3,
        ScrollRejectReason::LowTexture => 2,
        ScrollRejectReason::InsufficientOverlap => 1,
        _ => 0,
    };
    if rank(a) >= rank(b) { a } else { b }
}
