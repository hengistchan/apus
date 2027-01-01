//! Incremental bidirectional viewport stitcher and floating-overlay healer.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::coords::PhysicalSize;
use crate::image::RgbaImageData;

use super::align::{
    AlignCtx, ZERO_SCROLL_MAE, align_bidirectional, align_one_way, has_small_shift_match,
    zero_shift_mae,
};
use super::bands::{BandFrame, analyze_motion_region};
use super::overlay::FloatingOverlayTracker;
use super::{
    MAX_SCROLL_HEIGHT_PX, MIN_STITCH_DY_PX, ScrollAppendOutcome, ScrollDiagnostics,
    ScrollRejectReason,
};

/// Most recently extended edge of the stitched canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum StitchEdge {
    #[default]
    Bottom,
    Top,
}

/// Incrementally stitches overlapping vertical scroll frames (both downward and
/// upward) into one tall [`RgbaImageData`].
///
/// Stores newly revealed strips in a [`VecDeque`] so both downward appends and
/// upward prepends run in `O(delta_rows)` with zero copying of previously
/// captured strips.
pub struct ScrollStitcher {
    pub(super) width: u32,
    pub(super) frame_height: u32,
    pub(super) total_height: u32,
    pub(super) strips: VecDeque<Vec<u8>>,
    /// Optional sticky header held separately so it is emitted once at the very
    /// top instead of being stamped repeatedly on every upward strip.
    pub(super) leading_header: Vec<u8>,
    /// Exact height (in physical rows) of `leading_header` (`0` when empty).
    pub(super) leading_header_rows: u32,
    /// Optional sticky footer held separately so it is emitted once at the very
    /// bottom instead of being stamped repeatedly on every downward strip.
    pub(super) trailing_footer: Vec<u8>,
    /// Exact height (in physical rows) of `trailing_footer` (`0` when empty).
    pub(super) trailing_footer_rows: u32,
    /// Current viewport top coordinate relative to the initial frame (`0`).
    pub(super) cursor_y: i64,
    /// Topmost covered viewport coordinate (`<= 0`).
    pub(super) min_y: i64,
    /// Bottommost covered viewport coordinate (`>= 0`).
    pub(super) max_y: i64,
    /// Most recently aligned frame at `cursor_y`.
    pub(super) last_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `last_frame`.
    pub(super) last_bands: Arc<BandFrame>,
    /// Frame at `min_y`.
    pub(super) top_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `top_frame`.
    pub(super) top_bands: Arc<BandFrame>,
    /// Frame at `max_y`.
    pub(super) bottom_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `bottom_frame`.
    pub(super) bottom_bands: Arc<BandFrame>,
    /// Last confirmed signed displacement (`delta_y`) for velocity-seeded search.
    pub(super) last_delta_y: Option<i64>,
    /// Multi-frame persistent floating-overlay detector and cross-frame healer.
    pub(super) overlay_tracker: FloatingOverlayTracker,
    pub(super) frame_count: usize,
    pub(super) no_scroll_count: usize,
    pub(super) mismatch_count: usize,
    pub(super) direction_flips: usize,
    pub(super) last_reason: ScrollRejectReason,
    pub(super) last_stitch_edge: StitchEdge,
}

impl ScrollStitcher {
    /// Initializes a stitcher with the initial `first_frame`.
    #[must_use]
    pub fn new(first_frame: &RgbaImageData) -> Self {
        let mut strips = VecDeque::with_capacity(64);
        strips.push_back(first_frame.rgba.clone());
        let initial_frame = Arc::new(first_frame.rgba.clone());
        let initial_bands = Arc::new(BandFrame::from_rgba(
            &first_frame.rgba,
            first_frame.size.width,
            first_frame.size.height,
        ));
        Self {
            width: first_frame.size.width,
            frame_height: first_frame.size.height,
            total_height: first_frame.size.height,
            strips,
            leading_header: Vec::new(),
            leading_header_rows: 0,
            trailing_footer: Vec::new(),
            trailing_footer_rows: 0,
            cursor_y: 0,
            min_y: 0,
            max_y: 0,
            last_frame: Arc::clone(&initial_frame),
            last_bands: Arc::clone(&initial_bands),
            top_frame: Arc::clone(&initial_frame),
            top_bands: Arc::clone(&initial_bands),
            bottom_frame: initial_frame,
            bottom_bands: initial_bands,
            last_delta_y: None,
            overlay_tracker: FloatingOverlayTracker::new(
                first_frame.size.width,
                first_frame.size.height,
                0,
            ),
            frame_count: 1,
            no_scroll_count: 0,
            mismatch_count: 0,
            direction_flips: 0,
            last_reason: ScrollRejectReason::None,
            last_stitch_edge: StitchEdge::Bottom,
        }
    }

    /// Returns the number of stitched frames so far (including the initial frame).
    #[must_use]
    pub const fn frame_count(&self) -> usize {
        self.frame_count
    }

    /// Returns how many frames could not be aligned (e.g. scrolled too fast).
    #[must_use]
    pub const fn mismatch_count(&self) -> usize {
        self.mismatch_count
    }

    /// Returns the structured reason associated with the last `append_frame` call.
    #[must_use]
    pub const fn last_reason(&self) -> ScrollRejectReason {
        self.last_reason
    }

    /// Returns a snapshot of cumulative session diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> ScrollDiagnostics {
        ScrollDiagnostics {
            stitched_frames: self.frame_count,
            no_scroll_frames: self.no_scroll_count,
            mismatch_frames: self.mismatch_count,
            direction_flips: self.direction_flips,
            confirmed_overlays: self.overlay_tracker.confirmed_count(),
            healed_patches: self.overlay_tracker.healed_count,
            sticky_header_h: self.leading_header_rows,
            sticky_footer_h: self.trailing_footer_rows,
            last_reason: self.last_reason,
        }
    }

    /// Returns `true` if the most recent stitched extension was at the top edge
    /// (upward scroll).
    #[must_use]
    pub const fn is_last_edge_top(&self) -> bool {
        matches!(self.last_stitch_edge, StitchEdge::Top)
    }

    /// Returns the current total stitched dimensions in physical pixels.
    #[must_use]
    pub const fn size(&self) -> PhysicalSize {
        PhysicalSize::new(self.width, self.total_height)
    }

    /// Attempts to align `next` vertically relative to the current viewport (or
    /// boundary frames) and append/prepend only newly revealed rows.
    pub fn append_frame(&mut self, next: &RgbaImageData) -> ScrollAppendOutcome {
        let expected_len = (self.width as usize)
            .saturating_mul(self.frame_height as usize)
            .saturating_mul(4);
        if next.size.width != self.width
            || next.size.height != self.frame_height
            || self.width == 0
            || self.frame_height < 16
            || next.rgba.len() < expected_len
        {
            self.last_reason = ScrollRejectReason::InvalidFrame;
            self.mismatch_count += 1;
            return ScrollAppendOutcome::Mismatch;
        }

        let (w, h) = (self.width, self.frame_height);
        let fallback_max_dy = (h * 4) / 5;
        let min_dy = MIN_STITCH_DY_PX
            .min(fallback_max_dy)
            .max(4.min(fallback_max_dy));

        // Encode `next` once into its box-averaged multi-band signature.
        let next_bands = Arc::new(BandFrame::from_rgba(&next.rgba, w, h));

        // 1. Fast stationary check against current viewport `last_frame`.
        let region_last = analyze_motion_region(
            &self.last_frame,
            &next.rgba,
            &self.last_bands,
            &next_bands,
            w,
            h,
        );
        if region_last.changed_row_ratio < 0.03 {
            return self.record_no_scroll(ScrollRejectReason::Stationary);
        }
        let zero_mae_last = zero_shift_mae(&self.last_frame, &next.rgba, w, &region_last);
        if zero_mae_last < ZERO_SCROLL_MAE {
            return self.record_no_scroll(ScrollRejectReason::Stationary);
        }

        let max_dy_last = region_last
            .usable_height()
            .saturating_sub(12)
            .min((h * 9) / 10)
            .max(min_dy);

        let ctx_last = AlignCtx {
            prev: &self.last_frame,
            next: &next.rgba,
            prev_bands: &self.last_bands,
            next_bands: &next_bands,
            width: w,
            region: &region_last,
            zero_mae: zero_mae_last,
        };

        // 2. Primary alignment: velocity-seeded bidirectional multi-band search.
        let primary_err =
            match align_bidirectional(&ctx_last, min_dy, max_dy_last, self.last_delta_y) {
                Ok(matched) => {
                    let delta_y = matched.delta_y;
                    let new_y = self.cursor_y + delta_y;
                    let extends_canvas = new_y > self.max_y || new_y < self.min_y;
                    if extends_canvas && self.total_height >= MAX_SCROLL_HEIGHT_PX {
                        return self.record_no_scroll(ScrollRejectReason::MaxHeightReached);
                    }
                    if let Some(prev_dy) = self.last_delta_y
                        && prev_dy.signum() != delta_y.signum()
                    {
                        self.direction_flips += 1;
                    }
                    self.last_delta_y = Some(delta_y);
                    self.cursor_y = new_y;

                    self.overlay_tracker
                        .observe(&self.last_frame, &next.rgba, delta_y, new_y);
                    copy_arc_into(&mut self.last_frame, &next.rgba);
                    self.last_bands = Arc::clone(&next_bands);

                    let outcome = if new_y > self.max_y {
                        let add = (new_y - self.max_y) as u32;
                        let footer_h = region_last.sticky_footer_h;
                        self.commit_downward(&next.rgba, add, new_y, footer_h)
                    } else if new_y < self.min_y {
                        let add = (self.min_y - new_y) as u32;
                        let header_h = region_last.sticky_header_h;
                        self.commit_upward(&next.rgba, add, new_y, header_h)
                    } else {
                        self.record_no_scroll(ScrollRejectReason::InsideCapturedRange)
                    };
                    if self.apply_overlay_heals(&next.rgba, new_y) && self.cursor_y != new_y {
                        self.sync_clamped_boundary_frame(new_y > self.max_y);
                    }
                    return outcome;
                }
                Err(reason) => reason,
            };

        // 3. Sub-threshold slow scroll check: accumulate instead of Mismatch.
        if min_dy > 4 && has_small_shift_match(&ctx_last, min_dy) {
            return self.record_no_scroll(ScrollRejectReason::SubThreshold);
        }

        // 4. Historical relocalization against boundary frames (`bottom_frame` /
        //    `top_frame`) when `cursor_y` is not at that boundary.
        let mut best_boundary: Option<(bool, u32, f64, u32)> = None;

        if self.cursor_y != self.max_y {
            let region_bot = analyze_motion_region(
                &self.bottom_frame,
                &next.rgba,
                &self.bottom_bands,
                &next_bands,
                w,
                h,
            );
            let zero_mae_bot = zero_shift_mae(&self.bottom_frame, &next.rgba, w, &region_bot);
            if zero_mae_bot < ZERO_SCROLL_MAE {
                self.cursor_y = self.max_y;
                self.last_frame = Arc::clone(&self.bottom_frame);
                self.last_bands = Arc::clone(&self.bottom_bands);
                return self.record_no_scroll(ScrollRejectReason::InsideCapturedRange);
            }
            let max_dy_bot = region_bot
                .usable_height()
                .saturating_sub(12)
                .min((h * 9) / 10)
                .max(min_dy);
            let ctx_bot = AlignCtx {
                prev: &self.bottom_frame,
                next: &next.rgba,
                prev_bands: &self.bottom_bands,
                next_bands: &next_bands,
                width: w,
                region: &region_bot,
                zero_mae: zero_mae_bot,
            };
            if let Ok((dy, mae)) = align_one_way(&ctx_bot, min_dy, max_dy_bot, None) {
                best_boundary = Some((true, dy, mae, region_bot.sticky_footer_h));
            }
        }

        if self.cursor_y != self.min_y {
            let region_top = analyze_motion_region(
                &self.top_frame,
                &next.rgba,
                &self.top_bands,
                &next_bands,
                w,
                h,
            );
            let zero_mae_top = zero_shift_mae(&self.top_frame, &next.rgba, w, &region_top);
            if zero_mae_top < ZERO_SCROLL_MAE {
                self.cursor_y = self.min_y;
                self.last_frame = Arc::clone(&self.top_frame);
                self.last_bands = Arc::clone(&self.top_bands);
                return self.record_no_scroll(ScrollRejectReason::InsideCapturedRange);
            }
            let max_dy_top = region_top
                .usable_height()
                .saturating_sub(12)
                .min((h * 9) / 10)
                .max(min_dy);
            let ctx_top = AlignCtx {
                prev: &next.rgba,
                next: &self.top_frame,
                prev_bands: &next_bands,
                next_bands: &self.top_bands,
                width: w,
                region: &region_top,
                zero_mae: zero_mae_top,
            };
            if let Ok((dy, mae)) = align_one_way(&ctx_top, min_dy, max_dy_top, None)
                && best_boundary.is_none_or(|(_, _, prev_mae, _)| mae < prev_mae)
            {
                best_boundary = Some((false, dy, mae, region_top.sticky_header_h));
            }
        }

        if let Some((is_down, dy, _mae, sticky_h)) = best_boundary {
            if self.total_height >= MAX_SCROLL_HEIGHT_PX {
                return self.record_no_scroll(ScrollRejectReason::MaxHeightReached);
            }
            let signed_dy = if is_down {
                i64::from(dy)
            } else {
                -i64::from(dy)
            };
            let new_y = if is_down {
                self.max_y + i64::from(dy)
            } else {
                self.min_y - i64::from(dy)
            };
            self.last_delta_y = Some(signed_dy);
            let prev_ref: &[u8] = if is_down {
                &self.bottom_frame
            } else {
                &self.top_frame
            };
            self.overlay_tracker
                .observe(prev_ref, &next.rgba, signed_dy, new_y);
            copy_arc_into(&mut self.last_frame, &next.rgba);
            self.last_bands = Arc::clone(&next_bands);
            self.cursor_y = new_y;

            let outcome = if is_down {
                self.commit_downward(&next.rgba, dy, new_y, sticky_h)
            } else {
                self.commit_upward(&next.rgba, dy, new_y, sticky_h)
            };
            if self.apply_overlay_heals(&next.rgba, new_y) && self.cursor_y != new_y {
                self.sync_clamped_boundary_frame(is_down);
            }
            return outcome;
        }

        self.last_reason = primary_err;
        self.mismatch_count += 1;
        ScrollAppendOutcome::Mismatch
    }

    #[inline]
    fn record_no_scroll(&mut self, reason: ScrollRejectReason) -> ScrollAppendOutcome {
        self.last_reason = reason;
        self.no_scroll_count += 1;
        ScrollAppendOutcome::NoScroll
    }

    /// Backfills previously occluded canvas rows with authentic unoccluded
    /// pixels from `frame` positioned at `frame_origin_y`.
    ///
    /// Returns `true` when at least one canvas span was updated.
    fn apply_overlay_heals(&mut self, frame: &[u8], frame_origin_y: i64) -> bool {
        let heals = self.overlay_tracker.take_heal_spans(frame_origin_y);
        if heals.is_empty() {
            return false;
        }
        let row_bytes = self.width as usize * 4;
        if row_bytes == 0 {
            return false;
        }
        let body_start = self.leading_header_rows as usize;
        let body_rows = self
            .strips
            .iter()
            .map(|s| s.len() / row_bytes)
            .sum::<usize>();
        let mut modified = false;

        for (canvas_y, x0, x1, vp_y) in heals {
            let rel = canvas_y - self.min_y;
            if rel < 0 {
                continue;
            }
            let rel_u = rel as usize;
            if rel_u < body_start || rel_u >= body_start + body_rows {
                continue;
            }
            let mut target_row = rel_u - body_start;
            let src_start = vp_y as usize * row_bytes + x0 as usize * 4;
            let src_end = vp_y as usize * row_bytes + x1 as usize * 4;
            if src_end > frame.len() || src_start >= src_end {
                continue;
            }
            for strip in &mut self.strips {
                let s_rows = strip.len() / row_bytes;
                if target_row < s_rows {
                    let dst_start = target_row * row_bytes + x0 as usize * 4;
                    let dst_end = target_row * row_bytes + x1 as usize * 4;
                    if dst_end <= strip.len() {
                        strip[dst_start..dst_end].copy_from_slice(&frame[src_start..src_end]);
                        modified = true;
                    }
                    break;
                }
                target_row -= s_rows;
            }
        }
        modified
    }

    /// Extracts `count` contiguous RGBA rows starting at canvas row `start_row`
    /// across `leading_header`, `strips`, and `trailing_footer`.
    fn extract_canvas_window_rows(&self, start_row: u32, count: u32) -> Vec<u8> {
        let row_bytes = self.width as usize * 4;
        let mut out = Vec::with_capacity(count as usize * row_bytes);
        let target_start = start_row as usize;
        let target_end = target_start.saturating_add(count as usize);
        let mut cursor = 0_usize;

        let mut copy_from = |slice: &[u8]| {
            if row_bytes == 0 || slice.is_empty() || cursor >= target_end {
                return;
            }
            let rows = slice.len() / row_bytes;
            let slice_end = cursor + rows;
            if slice_end > target_start {
                let take_start = target_start.saturating_sub(cursor);
                let take_end = target_end.min(slice_end) - cursor;
                out.extend_from_slice(&slice[take_start * row_bytes..take_end * row_bytes]);
            }
            cursor = slice_end;
        };

        copy_from(&self.leading_header);
        for strip in &self.strips {
            copy_from(strip);
        }
        copy_from(&self.trailing_footer);
        out
    }

    /// Rebuilds `last_frame`/`last_bands` and the matching boundary frame
    /// (`bottom_frame` or `top_frame`) directly from the stitched canvas when a
    /// cap-clamped commit trimmed rows off `next_rgba`.
    ///
    /// This keeps `last_frame`, `bottom_frame`/`top_frame`, and `cursor_y`
    /// strictly aligned to the true `[min_y, max_y]` boundary so subsequent
    /// reverse scrolling never drifts by `trimmed_rows`.
    fn sync_clamped_boundary_frame(&mut self, is_bottom: bool) {
        let start_row = if is_bottom {
            self.total_height.saturating_sub(self.frame_height)
        } else {
            0
        };
        let clamped = self.extract_canvas_window_rows(start_row, self.frame_height);
        let expected_len = self.frame_height as usize * self.width as usize * 4;
        if clamped.len() != expected_len {
            return;
        }
        let bands = Arc::new(BandFrame::from_rgba(
            &clamped,
            self.width,
            self.frame_height,
        ));
        copy_arc_into(&mut self.last_frame, &clamped);
        self.last_bands = Arc::clone(&bands);
        if is_bottom {
            self.bottom_frame = Arc::clone(&self.last_frame);
            self.bottom_bands = bands;
        } else {
            self.top_frame = Arc::clone(&self.last_frame);
            self.top_bands = bands;
        }
    }

    pub(super) fn commit_downward(
        &mut self,
        next_rgba: &[u8],
        requested_rows: u32,
        new_max_y: i64,
        detected_footer_h: u32,
    ) -> ScrollAppendOutcome {
        let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
        if remaining == 0 {
            return self.record_no_scroll(ScrollRejectReason::MaxHeightReached);
        }
        let add_rows = requested_rows.min(remaining);
        let row_bytes = self.width as usize * 4;
        let frame_rows_bytes = self.frame_height as usize * row_bytes;
        let frame_rgba = &next_rgba[..frame_rows_bytes];
        let trimmed_rows = requested_rows - add_rows;

        // Preserve the exact row-count invariant across consecutive downward
        // scrolls: `sum(strips_rows) + trailing_footer_rows == total_height`.
        if self.trailing_footer_rows > 0 {
            let locked_footer = self.trailing_footer_rows;
            if requested_rows + locked_footer <= self.frame_height {
                // Keep the locked footer height consistent so consecutive scrolls
                // never desync `total_height` or stamp the footer into the body.
                let body_start =
                    (self.frame_height - locked_footer - requested_rows) as usize * row_bytes;
                let body_end = body_start + add_rows as usize * row_bytes;
                self.strips
                    .push_back(frame_rgba[body_start..body_end].to_vec());
                let footer_start = (self.frame_height - locked_footer) as usize * row_bytes;
                copy_slice_into(&mut self.trailing_footer, &frame_rgba[footer_start..]);
            } else {
                // Huge jump where `requested_rows + locked_footer > frame_height`:
                // `trailing_footer` is already counted in `total_height`, so
                // moving it into `strips` adds 0 net rows; append `add_rows`
                // contiguous rows starting adjacent to the previous frame.
                self.strips
                    .push_back(std::mem::take(&mut self.trailing_footer));
                self.trailing_footer_rows = 0;
                let start_row = self
                    .frame_height
                    .saturating_sub(requested_rows)
                    .min(self.frame_height.saturating_sub(add_rows));
                let src_start = start_row as usize * row_bytes;
                let src_end = src_start + add_rows as usize * row_bytes;
                self.strips
                    .push_back(frame_rgba[src_start..src_end].to_vec());
            }
        } else if detected_footer_h >= 8
            && detected_footer_h <= self.frame_height / 3
            && requested_rows + detected_footer_h <= self.frame_height
            && self
                .strips
                .back()
                .is_some_and(|s| s.len() >= detected_footer_h as usize * row_bytes)
        {
            // First downward frame where a textured sticky footer is detected:
            // trim it off the previous strip and hold it as `trailing_footer`.
            let footer_bytes = detected_footer_h as usize * row_bytes;
            if let Some(last_strip) = self.strips.back_mut() {
                last_strip.truncate(last_strip.len() - footer_bytes);
            }
            let body_start =
                (self.frame_height - detected_footer_h - requested_rows) as usize * row_bytes;
            let body_end = body_start + add_rows as usize * row_bytes;
            self.strips
                .push_back(frame_rgba[body_start..body_end].to_vec());
            let footer_start = (self.frame_height - detected_footer_h) as usize * row_bytes;
            copy_slice_into(&mut self.trailing_footer, &frame_rgba[footer_start..]);
            self.trailing_footer_rows = detected_footer_h;
        } else {
            let start_row = self
                .frame_height
                .saturating_sub(requested_rows)
                .min(self.frame_height.saturating_sub(add_rows));
            let src_start = start_row as usize * row_bytes;
            let src_end = src_start + add_rows as usize * row_bytes;
            self.strips
                .push_back(frame_rgba[src_start..src_end].to_vec());
        }

        self.total_height += add_rows;
        self.max_y = new_max_y - i64::from(trimmed_rows);
        self.last_stitch_edge = StitchEdge::Bottom;
        if trimmed_rows > 0 {
            self.cursor_y = self.max_y;
            self.sync_clamped_boundary_frame(true);
        } else {
            self.bottom_frame = Arc::clone(&self.last_frame);
            self.bottom_bands = Arc::clone(&self.last_bands);
        }
        self.frame_count += 1;
        self.last_reason = ScrollRejectReason::None;

        debug_assert_eq!(
            self.leading_header.len()
                + self.strips.iter().map(Vec::len).sum::<usize>()
                + self.trailing_footer.len(),
            self.total_height as usize * row_bytes
        );

        ScrollAppendOutcome::Stitched {
            added_rows: add_rows,
            total_height: self.total_height,
        }
    }

    fn commit_upward(
        &mut self,
        next_rgba: &[u8],
        requested_rows: u32,
        new_min_y: i64,
        detected_header_h: u32,
    ) -> ScrollAppendOutcome {
        let remaining = MAX_SCROLL_HEIGHT_PX.saturating_sub(self.total_height);
        if remaining == 0 {
            return self.record_no_scroll(ScrollRejectReason::MaxHeightReached);
        }
        let add_rows = requested_rows.min(remaining);
        let row_bytes = self.width as usize * 4;
        let frame_rows_bytes = self.frame_height as usize * row_bytes;
        let frame_rgba = &next_rgba[..frame_rows_bytes];
        let trimmed_rows = requested_rows - add_rows;

        // Mirror `commit_downward`'s sticky-footer invariant for sticky headers:
        // `leading_header + sum(strips) + trailing_footer == total_height`.
        if self.leading_header_rows > 0 {
            let locked_header = self.leading_header_rows;
            if requested_rows + locked_header <= self.frame_height {
                let header_end = locked_header as usize * row_bytes;
                let body_start = (locked_header + trimmed_rows) as usize * row_bytes;
                let body_end = body_start + add_rows as usize * row_bytes;
                copy_slice_into(&mut self.leading_header, &frame_rgba[..header_end]);
                self.strips
                    .push_front(frame_rgba[body_start..body_end].to_vec());
            } else {
                self.strips
                    .push_front(std::mem::take(&mut self.leading_header));
                self.leading_header_rows = 0;
                let start_row = trimmed_rows.min(self.frame_height.saturating_sub(add_rows));
                let src_start = start_row as usize * row_bytes;
                let src_end = src_start + add_rows as usize * row_bytes;
                self.strips
                    .push_front(frame_rgba[src_start..src_end].to_vec());
            }
        } else if detected_header_h >= 8
            && detected_header_h <= self.frame_height / 3
            && requested_rows + detected_header_h <= self.frame_height
            && self
                .strips
                .front()
                .is_some_and(|s| s.len() >= detected_header_h as usize * row_bytes)
        {
            let header_bytes = detected_header_h as usize * row_bytes;
            if let Some(first_strip) = self.strips.front_mut() {
                first_strip.drain(..header_bytes);
            }
            let body_start = (detected_header_h + trimmed_rows) as usize * row_bytes;
            let body_end = body_start + add_rows as usize * row_bytes;
            copy_slice_into(&mut self.leading_header, &frame_rgba[..header_bytes]);
            self.strips
                .push_front(frame_rgba[body_start..body_end].to_vec());
            self.leading_header_rows = detected_header_h;
        } else {
            let start_row = trimmed_rows.min(self.frame_height.saturating_sub(add_rows));
            let src_start = start_row as usize * row_bytes;
            let src_end = src_start + add_rows as usize * row_bytes;
            self.strips
                .push_front(frame_rgba[src_start..src_end].to_vec());
        }

        self.total_height += add_rows;
        self.min_y = new_min_y + i64::from(trimmed_rows);
        self.last_stitch_edge = StitchEdge::Top;
        if trimmed_rows > 0 {
            self.cursor_y = self.min_y;
            self.sync_clamped_boundary_frame(false);
        } else {
            self.top_frame = Arc::clone(&self.last_frame);
            self.top_bands = Arc::clone(&self.last_bands);
        }
        self.frame_count += 1;
        self.last_reason = ScrollRejectReason::None;

        debug_assert_eq!(
            self.leading_header.len()
                + self.strips.iter().map(Vec::len).sum::<usize>()
                + self.trailing_footer.len(),
            self.total_height as usize * row_bytes
        );

        ScrollAppendOutcome::Stitched {
            added_rows: add_rows,
            total_height: self.total_height,
        }
    }
}

/// Copies `src` into `dst` while reusing `dst`'s existing heap allocation.
#[inline]
fn copy_slice_into(dst: &mut Vec<u8>, src: &[u8]) {
    dst.clear();
    dst.extend_from_slice(src);
}

/// Copies `src` into an `Arc<Vec<u8>>`, reusing the allocation in place when
/// uniquely owned and cloning-on-write only when shared with a boundary frame.
#[inline]
fn copy_arc_into(dst: &mut Arc<Vec<u8>>, src: &[u8]) {
    let vec = Arc::make_mut(dst);
    vec.clear();
    vec.extend_from_slice(src);
}
