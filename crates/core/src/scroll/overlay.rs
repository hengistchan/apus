//! Multi-frame persistent floating-overlay detector and cross-frame real-pixel
//! healer.
//!
//! Unlike single-frame horizontal inpainting (which falsely flags colliding
//! text lines and smears glyphs into horizontal streaks), this module:
//! 1. Tracks per-cell persistence across **multiple distinct scrolled frames**
//!    (`|delta_y| >= MIN_OVERLAY_SHIFT_PX`, `persist >= MIN_PERSIST_FRAMES`),
//!    so scrolling text resets immediately to `0`.
//! 2. Promotes only **compact interior** components that contrast clearly with
//!    their immediate surroundings.
//! 3. Records occluded canvas coordinates and **backfills them with authentic
//!    unoccluded pixels** from a later (or earlier) frame once the content
//!    scrolls out from behind the floating control. If a region never leaves
//!    the overlay, its original pixels remain untouched — never smeared.

use std::collections::VecDeque;

/// Minimum vertical displacement (physical pixels) for a frame step to count
/// as real motion behind a candidate floating overlay.
const MIN_OVERLAY_SHIFT_PX: i64 = super::MIN_STITCH_DY_PX as i64;
/// Number of consecutive moving frames a compact viewport blob must stay
/// pixel-stable (while differing from scrolled content) before confirmation.
const MIN_PERSIST_FRAMES: u16 = 3;
/// Per-channel mean difference tolerance when testing cell stability.
const CELL_STABLE_DIFF: u32 = 10;
/// Minimum RGB contrast between a candidate blob and its surrounding ring.
const MIN_RING_CONTRAST: u32 = 12;
/// Maximum number of recent viewport origins kept for retroactive occlusion
/// registration during the warm-up frames before confirmation.
const MAX_RECENT_ORIGINS: usize = 8;

/// Viewport-relative pixel rectangle (`[x0, x1) × [y0, y1)`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ViewportRect {
    pub(super) x0: u32,
    pub(super) y0: u32,
    pub(super) x1: u32,
    pub(super) y1: u32,
}

impl ViewportRect {
    #[inline]
    fn intersects(self, other: Self) -> bool {
        self.x0 < other.x1 && other.x0 < self.x1 && self.y0 < other.y1 && other.y0 < self.y1
    }
}

/// Canvas-space occluded rectangle waiting to be healed from an unoccluded
/// observation in a future frame (`y0..y1` are relative coordinates matching
/// `ScrollStitcher`'s `min_y..max_y + frame_h` frame coordinate system).
#[derive(Debug, Clone, Copy)]
pub(super) struct OccludedCanvasRect {
    pub(super) x0: u32,
    pub(super) x1: u32,
    pub(super) canvas_y0: i64,
    pub(super) canvas_y1: i64,
}

/// Tracks multi-frame persistent floating overlays and pending canvas heals.
#[derive(Debug, Clone)]
pub(super) struct FloatingOverlayTracker {
    width: u32,
    frame_h: u32,
    cell_size: usize,
    grid_w: usize,
    grid_h: usize,
    persist: Vec<u16>,
    confirmed_rects: Vec<ViewportRect>,
    recent_origins: VecDeque<i64>,
    pending_patches: Vec<OccludedCanvasRect>,
    pub(super) healed_count: usize,
}

impl FloatingOverlayTracker {
    pub(super) fn new(width: u32, frame_h: u32, initial_origin: i64) -> Self {
        let cell_size = (width as usize / 80).clamp(1, 8);
        let grid_w = (width as usize).div_ceil(cell_size).max(1);
        let grid_h = (frame_h as usize).div_ceil(cell_size).max(1);
        let mut recent_origins = VecDeque::with_capacity(MAX_RECENT_ORIGINS);
        recent_origins.push_back(initial_origin);
        Self {
            width,
            frame_h,
            cell_size,
            grid_w,
            grid_h,
            persist: vec![0; grid_w * grid_h],
            confirmed_rects: Vec::new(),
            recent_origins,
            pending_patches: Vec::new(),
            healed_count: 0,
        }
    }

    pub(super) fn confirmed_count(&self) -> usize {
        self.confirmed_rects.len()
    }

    /// Updates persistence counters for a newly aligned frame and returns any
    /// confirmed overlay rectangles currently active in viewport coordinates.
    pub(super) fn observe(
        &mut self,
        prev_rgba: &[u8],
        next_rgba: &[u8],
        delta_y: i64,
        new_origin_y: i64,
    ) {
        if delta_y.abs() < MIN_OVERLAY_SHIFT_PX || self.width == 0 || self.frame_h == 0 {
            return;
        }
        let w = self.width as usize;
        let h = self.frame_h as usize;
        let row_bytes = w * 4;
        if prev_rgba.len() < row_bytes * h || next_rgba.len() < row_bytes * h {
            return;
        }

        let cs = self.cell_size;
        let gw = self.grid_w;
        let gh = self.grid_h;
        let mut cell_rgb = vec![[0_u8; 3]; gw * gh];

        for gy in 0..gh {
            let y0 = gy * cs;
            let y1 = (y0 + cs).min(h);
            let src_y0 = y0 as i64 + delta_y;
            let src_in_frame = src_y0 >= 0 && (src_y0 + (y1 - y0) as i64) <= h as i64;
            for gx in 0..gw {
                let x0 = gx * cs;
                let x1 = (x0 + cs).min(w);
                let cur = mean_rgb(next_rgba, row_bytes, x0, y0, x1, y1);
                let prev_same = mean_rgb(prev_rgba, row_bytes, x0, y0, x1, y1);
                cell_rgb[gy * gw + gx] = cur;

                let stayed = rgb_diff(cur, prev_same) <= CELL_STABLE_DIFF;
                // Short-circuit when `!stayed` (~90–99% of cells during active
                // scrolling) to skip sampling `prev_scrolled`.
                let moved_match = stayed && src_in_frame && {
                    let sy = src_y0 as usize;
                    let prev_scrolled = mean_rgb(prev_rgba, row_bytes, x0, sy, x1, sy + (y1 - y0));
                    rgb_diff(cur, prev_scrolled) <= CELL_STABLE_DIFF
                };

                let idx = gy * gw + gx;
                if stayed && !moved_match {
                    self.persist[idx] = self.persist[idx].saturating_add(1);
                } else {
                    self.persist[idx] = 0;
                }
            }
        }

        let newly_detected = self.extract_confirmed_rects(&cell_rgb);
        let was_empty = self.confirmed_rects.is_empty();
        self.confirmed_rects = newly_detected;

        if was_empty && !self.confirmed_rects.is_empty() {
            // Retroactively register recent warm-up frames so the first few
            // stamped copies of the floating button also get healed once they
            // scroll clear of the overlay.
            for &past_origin in &self.recent_origins {
                for &rect in &self.confirmed_rects {
                    push_pending(&mut self.pending_patches, rect, past_origin);
                }
            }
        }
        for &rect in &self.confirmed_rects {
            push_pending(&mut self.pending_patches, rect, new_origin_y);
        }

        if self.recent_origins.len() == MAX_RECENT_ORIGINS {
            self.recent_origins.pop_front();
        }
        self.recent_origins.push_back(new_origin_y);
    }

    /// Computes authentic unoccluded canvas replacements available from `frame`
    /// positioned at `frame_origin_y`, returning `(canvas_y, x0, x1, vp_y)` rows
    /// to copy directly into the stitched strip buffer.
    pub(super) fn take_heal_spans(&mut self, frame_origin_y: i64) -> Vec<(i64, u32, u32, u32)> {
        if self.pending_patches.is_empty() || self.confirmed_rects.is_empty() {
            return Vec::new();
        }
        let frame_end = frame_origin_y + i64::from(self.frame_h);
        let mut heals = Vec::new();
        let mut remaining = Vec::with_capacity(self.pending_patches.len());

        for patch in self.pending_patches.drain(..) {
            let vis_y0 = patch.canvas_y0.max(frame_origin_y);
            let vis_y1 = patch.canvas_y1.min(frame_end);
            if vis_y0 >= vis_y1 {
                remaining.push(patch);
                continue;
            }

            // Heal only rows completely outside every confirmed overlay rect,
            // preserving only contiguous unhealed spans (never re-queueing healed
            // middle or trailing rows).
            let mut unhealed_start: Option<i64> = None;
            let mut healed_any = false;
            let mut unhealed_spans: Vec<(i64, i64)> = Vec::new();
            for cy in vis_y0..vis_y1 {
                let vp_y = (cy - frame_origin_y) as u32;
                let probe = ViewportRect {
                    x0: patch.x0,
                    y0: vp_y,
                    x1: patch.x1,
                    y1: vp_y + 1,
                };
                if self.confirmed_rects.iter().any(|r| r.intersects(probe)) {
                    if unhealed_start.is_none() {
                        unhealed_start = Some(cy);
                    }
                } else {
                    if let Some(sy) = unhealed_start.take() {
                        unhealed_spans.push((sy, cy));
                    }
                    heals.push((cy, patch.x0, patch.x1, vp_y));
                    healed_any = true;
                }
            }
            if let Some(sy) = unhealed_start {
                unhealed_spans.push((sy, vis_y1));
            }
            if healed_any {
                self.healed_count += 1;
            }
            if patch.canvas_y0 < vis_y0 {
                remaining.push(OccludedCanvasRect {
                    canvas_y1: vis_y0,
                    ..patch
                });
            }
            for (sy, ey) in unhealed_spans {
                remaining.push(OccludedCanvasRect {
                    canvas_y0: sy,
                    canvas_y1: ey,
                    ..patch
                });
            }
            if vis_y1 < patch.canvas_y1 {
                remaining.push(OccludedCanvasRect {
                    canvas_y0: vis_y1,
                    ..patch
                });
            }
        }

        // Bound pending patch memory on very long sessions.
        if remaining.len() > 256 {
            let drop_n = remaining.len() - 256;
            remaining.drain(..drop_n);
        }
        self.pending_patches = remaining;
        heals
    }

    fn extract_confirmed_rects(&self, cell_rgb: &[[u8; 3]]) -> Vec<ViewportRect> {
        let gw = self.grid_w;
        let gh = self.grid_h;
        let cs = self.cell_size;
        let max_blob_w = (gw / 3).max(2);
        let max_blob_h = (gh / 4).max(2);
        let min_cells = if cs <= 2 { 12 } else { 2 };

        let mut visited = vec![false; gw * gh];
        let mut rects = Vec::new();

        for start in 0..(gw * gh) {
            if visited[start] || self.persist[start] < MIN_PERSIST_FRAMES {
                continue;
            }
            let mut stack = vec![start];
            let mut cells = Vec::new();
            visited[start] = true;
            let mut min_gx = gw;
            let mut max_gx = 0_usize;
            let mut min_gy = gh;
            let mut max_gy = 0_usize;

            while let Some(idx) = stack.pop() {
                cells.push(idx);
                let gx = idx % gw;
                let gy = idx / gw;
                min_gx = min_gx.min(gx);
                max_gx = max_gx.max(gx);
                min_gy = min_gy.min(gy);
                max_gy = max_gy.max(gy);

                let neighbors = [
                    (gx.wrapping_sub(1), gy, gx > 0),
                    (gx + 1, gy, gx + 1 < gw),
                    (gx, gy.wrapping_sub(1), gy > 0),
                    (gx, gy + 1, gy + 1 < gh),
                ];
                for (nx, ny, ok) in neighbors {
                    if !ok {
                        continue;
                    }
                    let nidx = ny * gw + nx;
                    if !visited[nidx] && self.persist[nidx] >= MIN_PERSIST_FRAMES {
                        visited[nidx] = true;
                        stack.push(nidx);
                    }
                }
            }

            let blob_w = max_gx.saturating_sub(min_gx) + 1;
            let blob_h = max_gy.saturating_sub(min_gy) + 1;
            let interior = min_gy > 0 && max_gy + 1 < gh;
            if !interior || cells.len() < min_cells || blob_w > max_blob_w || blob_h > max_blob_h {
                continue;
            }
            if !blob_contrasts_ring(&cells, &self.persist, cell_rgb, gw, gh) {
                continue;
            }

            // Expand by 1 cell margin (clamped) so anti-aliased fringes around
            // the floating button are also healed cleanly.
            let x0 = ((min_gx.saturating_sub(1)) * cs) as u32;
            let y0 = ((min_gy.saturating_sub(1)) * cs) as u32;
            let x1 = (((max_gx + 2) * cs) as u32).min(self.width);
            let y1 = (((max_gy + 2) * cs) as u32).min(self.frame_h);
            if x1 > x0 && y1 > y0 {
                rects.push(ViewportRect { x0, y0, x1, y1 });
            }
        }
        rects
    }
}

fn push_pending(pending_patches: &mut Vec<OccludedCanvasRect>, rect: ViewportRect, origin_y: i64) {
    let candidate = OccludedCanvasRect {
        x0: rect.x0,
        x1: rect.x1,
        canvas_y0: origin_y + i64::from(rect.y0),
        canvas_y1: origin_y + i64::from(rect.y1),
    };
    let dup = pending_patches.iter().any(|p| {
        p.x0 == candidate.x0
            && p.x1 == candidate.x1
            && p.canvas_y0 == candidate.canvas_y0
            && p.canvas_y1 == candidate.canvas_y1
    });
    if !dup {
        pending_patches.push(candidate);
    }
}

fn blob_contrasts_ring(
    cells: &[usize],
    persist: &[u16],
    cell_rgb: &[[u8; 3]],
    gw: usize,
    gh: usize,
) -> bool {
    let mut blob_sum = [0_u64; 3];
    for &idx in cells {
        let c = cell_rgb[idx];
        blob_sum[0] += u64::from(c[0]);
        blob_sum[1] += u64::from(c[1]);
        blob_sum[2] += u64::from(c[2]);
    }
    let bn = cells.len() as u64;
    let blob_avg = [
        (blob_sum[0] / bn) as u8,
        (blob_sum[1] / bn) as u8,
        (blob_sum[2] / bn) as u8,
    ];

    let mut ring_sum = [0_u64; 3];
    let mut rn = 0_u64;
    for &idx in cells {
        let gx = idx % gw;
        let gy = idx / gw;
        for (nx, ny, ok) in [
            (gx.wrapping_sub(1), gy, gx > 0),
            (gx + 1, gy, gx + 1 < gw),
            (gx, gy.wrapping_sub(1), gy > 0),
            (gx, gy + 1, gy + 1 < gh),
        ] {
            if !ok {
                continue;
            }
            let nidx = ny * gw + nx;
            if persist[nidx] >= MIN_PERSIST_FRAMES {
                continue;
            }
            let c = cell_rgb[nidx];
            ring_sum[0] += u64::from(c[0]);
            ring_sum[1] += u64::from(c[1]);
            ring_sum[2] += u64::from(c[2]);
            rn += 1;
        }
    }
    if rn == 0 {
        return false;
    }
    let ring_avg = [
        (ring_sum[0] / rn) as u8,
        (ring_sum[1] / rn) as u8,
        (ring_sum[2] / rn) as u8,
    ];
    rgb_diff(blob_avg, ring_avg) >= MIN_RING_CONTRAST
}

#[inline]
fn mean_rgb(rgba: &[u8], row_bytes: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> [u8; 3] {
    let mut sr = 0_u32;
    let mut sg = 0_u32;
    let mut sb = 0_u32;
    let mut n = 0_u32;
    for y in y0..y1 {
        let base = y * row_bytes;
        for x in x0..x1 {
            let off = base + x * 4;
            sr += u32::from(rgba[off]);
            sg += u32::from(rgba[off + 1]);
            sb += u32::from(rgba[off + 2]);
            n += 1;
        }
    }
    match (sr.checked_div(n), sg.checked_div(n), sb.checked_div(n)) {
        (Some(r), Some(g), Some(b)) => [r as u8, g as u8, b as u8],
        _ => [0, 0, 0],
    }
}

#[inline]
fn rgb_diff(a: [u8; 3], b: [u8; 3]) -> u32 {
    u32::from(a[0].abs_diff(b[0])) + u32::from(a[1].abs_diff(b[1])) + u32::from(a[2].abs_diff(b[2]))
}
