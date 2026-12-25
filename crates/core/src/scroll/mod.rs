//! Pure-Rust incremental vertical scroll-capture frame aligner and stitcher.
//!
//! Combines four modular subsystems in pure Rust:
//! 1. **Box-averaged multi-band signatures** (`bands.rs`): encodes each frame
//!    into 16 horizontal bands `(R, G, B, horizontal_grad)`, filtering static
//!    sidebars and separating alignment exclusion bands from sticky chrome.
//! 2. **Three-stage velocity-seeded alignment** (`align.rs`): spaced
//!    local-minima coarse search, native-pixel refinement, and orthogonal
//!    verification (`MAE`, foreground `MAE`, outlier rows, texture, `ZNCC`)
//!    with explicit [`ScrollRejectReason`] reporting.
//! 3. **Multi-frame floating-overlay healer** (`overlay.rs`): detects compact
//!    viewport-fixed controls only after persistence across multiple scrolled
//!    frames and backfills occluded canvas rows with authentic pixels from
//!    unoccluded frames (never horizontal smearing).
//! 4. **Viewport tracking & invariant-safe splicing** (`mod.rs`): maintains
//!    `cursor_y` inside `[min_y, max_y]` so bounce-back or reverse scrolling
//!    never duplicates strips, and exposes [`ScrollDiagnostics`] telemetry.

mod align;
mod bands;
mod overlay;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::sync::Arc;

use crate::coords::PhysicalSize;
use crate::image::RgbaImageData;

use self::align::{
    AlignCtx, ZERO_SCROLL_MAE, align_bidirectional, align_one_way, has_small_shift_match,
    zero_shift_mae,
};
use self::bands::{BandFrame, analyze_motion_region};
use self::overlay::FloatingOverlayTracker;

/// Maximum stitched physical height (`32,768` px) to bound memory usage during
/// long scrolling captures (~150 MB at 1200px width).
pub const MAX_SCROLL_HEIGHT_PX: u32 = 32_768;

/// Minimum vertical shift (physical pixels) before committing a stitched strip.
const MIN_STITCH_DY_PX: u32 = 16;

/// Result of attempting to stitch a newly captured frame onto a [`ScrollStitcher`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollAppendOutcome {
    /// New rows were aligned and appended to the stitched image.
    Stitched {
        /// Newly appended physical pixel rows.
        added_rows: u32,
        /// Updated total stitched height in physical pixels.
        total_height: u32,
    },
    /// Frame was identical to the previous frame, moved within already-captured
    /// bounds, or moved less than the minimum stitch step.
    NoScroll,
    /// Frame did not match any valid overlap or had incompatible dimensions.
    Mismatch,
}

/// Structured reason describing why the most recent frame did (or did not)
/// stitch onto the canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScrollRejectReason {
    /// Frame was stitched successfully.
    #[default]
    None,
    /// Frame had incompatible dimensions or truncated pixel data.
    InvalidFrame,
    /// Frame was virtually identical to the current viewport.
    Stationary,
    /// Frame matched inside the already-captured `[min_y, max_y]` range.
    InsideCapturedRange,
    /// Frame moved less than the minimum stitch threshold (`16px`).
    SubThreshold,
    /// Canvas reached [`MAX_SCROLL_HEIGHT_PX`].
    MaxHeightReached,
    /// No coarse/native candidate cleared the absolute + relative error bounds.
    NoCandidate,
    /// Candidate overlap was too small or too sparse to trust.
    InsufficientOverlap,
    /// Textured (foreground) rows disagreed past the allowed tolerance.
    HighForegroundError,
    /// Too many textured rows exceeded the outlier error threshold.
    TooManyOutlierRows,
    /// Overlap lacked sufficient vertical texture energy.
    LowTexture,
    /// Zero-Mean Normalized Cross-Correlation fell below threshold.
    LowCorrelation,
}

impl ScrollRejectReason {
    /// Compact static label for structured logs and telemetry.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::InvalidFrame => "invalid_frame",
            Self::Stationary => "stationary",
            Self::InsideCapturedRange => "inside_range",
            Self::SubThreshold => "sub_threshold",
            Self::MaxHeightReached => "max_height",
            Self::NoCandidate => "no_candidate",
            Self::InsufficientOverlap => "insufficient_overlap",
            Self::HighForegroundError => "high_fg_error",
            Self::TooManyOutlierRows => "too_many_outliers",
            Self::LowTexture => "low_texture",
            Self::LowCorrelation => "low_correlation",
        }
    }
}

/// Cumulative session diagnostics emitted by [`ScrollStitcher::diagnostics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ScrollDiagnostics {
    /// Total stitched frames (including the initial seed frame).
    pub stitched_frames: usize,
    /// Frames classified as `NoScroll`.
    pub no_scroll_frames: usize,
    /// Frames classified as `Mismatch`.
    pub mismatch_frames: usize,
    /// Number of times scroll direction reversed.
    pub direction_flips: usize,
    /// Number of currently confirmed floating viewport overlays.
    pub confirmed_overlays: usize,
    /// Number of occluded canvas regions healed with real pixels from another frame.
    pub healed_patches: usize,
    /// Locked sticky header height (`0` if none).
    pub sticky_header_h: u32,
    /// Locked sticky footer height (`0` if none).
    pub sticky_footer_h: u32,
    /// Most recent outcome reason.
    pub last_reason: ScrollRejectReason,
}

/// Most recently extended edge of the stitched canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StitchEdge {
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
    width: u32,
    frame_height: u32,
    total_height: u32,
    strips: VecDeque<Vec<u8>>,
    /// Optional sticky header held separately so it is emitted once at the very
    /// top instead of being stamped repeatedly on every upward strip.
    leading_header: Vec<u8>,
    /// Exact height (in physical rows) of `leading_header` (`0` when empty).
    leading_header_rows: u32,
    /// Optional sticky footer held separately so it is emitted once at the very
    /// bottom instead of being stamped repeatedly on every downward strip.
    trailing_footer: Vec<u8>,
    /// Exact height (in physical rows) of `trailing_footer` (`0` when empty).
    trailing_footer_rows: u32,
    /// Current viewport top coordinate relative to the initial frame (`0`).
    cursor_y: i64,
    /// Topmost covered viewport coordinate (`<= 0`).
    min_y: i64,
    /// Bottommost covered viewport coordinate (`>= 0`).
    max_y: i64,
    /// Most recently aligned frame at `cursor_y`.
    last_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `last_frame`.
    last_bands: Arc<BandFrame>,
    /// Frame at `min_y`.
    top_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `top_frame`.
    top_bands: Arc<BandFrame>,
    /// Frame at `max_y`.
    bottom_frame: Arc<Vec<u8>>,
    /// Cached multi-band signature for `bottom_frame`.
    bottom_bands: Arc<BandFrame>,
    /// Last confirmed signed displacement (`delta_y`) for velocity-seeded search.
    last_delta_y: Option<i64>,
    /// Multi-frame persistent floating-overlay detector and cross-frame healer.
    overlay_tracker: FloatingOverlayTracker,
    frame_count: usize,
    no_scroll_count: usize,
    mismatch_count: usize,
    direction_flips: usize,
    last_reason: ScrollRejectReason,
    last_stitch_edge: StitchEdge,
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

    /// Nearest-neighbor preview of the stitched image so far, aspect-fit inside
    /// a `max_edge` × `max_edge` square.
    ///
    /// Samples strip rows in place (including a sticky footer). Does not clone
    /// the full-resolution buffer, so a live HUD can refresh without copying a
    /// multi-megabyte scroll capture on every frame.
    #[must_use]
    pub fn preview(&self, max_edge: u32) -> RgbaImageData {
        self.preview_with_filter(max_edge, max_edge, false)
    }

    /// Renders a viewport-fitted preview bounded independently by `max_width`
    /// and `max_height` while strictly preserving aspect ratio.
    ///
    /// Unlike square `max_edge` thumbnails, tall scroll captures retain crisp
    /// horizontal detail (e.g. `max_width = 744px`, `max_height = 4096px`) and
    /// use 2×2–4×4 area box filtering so long pages stay sharp rather than
    /// aliasing into vertical slivers.
    #[must_use]
    pub fn preview_for_viewport(&self, max_width: u32, max_height: u32) -> RgbaImageData {
        self.preview_with_filter(max_width, max_height, true)
    }

    /// Generates a fast, `O(1)` live preview of the most recently extended
    /// `tail_src_height` physical rows (bottom when scrolling down, top when
    /// scrolling up) scaled to fit `max_width` with Lanczos-3 resampling.
    ///
    /// Used during active Scroll Capture so preview updates stay constant-time,
    /// constant-memory, and Retina-sharp regardless of total stitched height.
    #[must_use]
    pub fn tail_preview_for_viewport(&self, max_width: u32, tail_src_height: u32) -> RgbaImageData {
        let max_width = max_width.max(1);
        let tail_src_height = tail_src_height.max(1);
        let src_w = self.width;
        let total_h = self.total_height;
        if src_w == 0 || total_h == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(0, 0),
                rgba: Vec::new(),
            };
        }

        let crop_h = tail_src_height.min(total_h);
        let start_y = match self.last_stitch_edge {
            StitchEdge::Top => 0,
            StitchEdge::Bottom => total_h - crop_h,
        };
        let scale = (f64::from(max_width) / f64::from(src_w)).min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_width);
        let dst_h = ((f64::from(crop_h) * scale).round() as u32).max(1);

        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        if spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: vec![0_u8; dst_w as usize * dst_h as usize * 4],
            };
        }

        if dst_w == src_w && dst_h == crop_h {
            let mut crop_rgba = vec![0_u8; row_bytes * crop_h as usize];
            for dy in 0..crop_h {
                let src_y = start_y + dy;
                let Some((span_start, bytes)) = span_at(&spans, src_y) else {
                    continue;
                };
                let local = (src_y - span_start) as usize;
                let rows = bytes.len() / row_bytes;
                if local >= rows {
                    continue;
                }
                let src_row = &bytes[local * row_bytes..(local + 1) * row_bytes];
                let dst_off = dy as usize * row_bytes;
                crop_rgba[dst_off..dst_off + row_bytes].copy_from_slice(src_row);
            }
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba: crop_rgba,
            };
        }

        // Downsample the live tail directly from stitch spans so a 5K-wide
        // capture never materializes a full-resolution O(width²) crop.
        self.preview_with_filter_window(start_y, crop_h, dst_w, dst_h)
    }

    fn preview_with_filter_window(
        &self,
        start_y: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
    ) -> RgbaImageData {
        let src_w = self.width;
        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        let mut rgba = vec![0_u8; dst_w as usize * dst_h as usize * 4];
        if src_w == 0 || src_h == 0 || spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba,
            };
        }

        let sw = src_w as usize;
        let sh = src_h as usize;
        let dw = dst_w as usize;
        let dh = dst_h as usize;

        let lanczos3 = |x: f64| -> f64 {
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
        };

        let scale_x = sw as f64 / dw as f64;
        let support_x = 3.0 * scale_x.max(1.0);
        let mut x_taps: Vec<Vec<(usize, f32)>> = Vec::with_capacity(dw);
        for dx in 0..dw {
            let center = (dx as f64 + 0.5) * scale_x - 0.5;
            let left = (center - support_x).floor().max(0.0) as usize;
            let right = (center + support_x).ceil().min((sw - 1) as f64) as usize;
            let mut weights = Vec::with_capacity(right - left + 1);
            let mut sum = 0.0;
            for sx in left..=right {
                let w = lanczos3((sx as f64 - center) / scale_x.max(1.0));
                if w.abs() > 1e-6 {
                    weights.push((sx, w as f32));
                    sum += w;
                }
            }
            let inv = if sum.abs() > 1e-9 {
                (1.0 / sum) as f32
            } else {
                1.0
            };
            for (_, w) in &mut weights {
                *w *= inv;
            }
            x_taps.push(weights);
        }

        let scale_y = sh as f64 / dh as f64;
        let support_y = 3.0 * scale_y.max(1.0);
        let mut horiz_ring: VecDeque<(usize, Vec<f32>)> = VecDeque::new();
        let mut spare_rows: Vec<Vec<f32>> = Vec::new();
        let mut next_sy_to_fill = 0_usize;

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
                if let Some((span_start, bytes)) = span_at(&spans, start_y + sy as u32) {
                    let local = (start_y + sy as u32 - span_start) as usize;
                    let rows = bytes.len() / row_bytes;
                    if local < rows {
                        let src_row = &bytes[local * row_bytes..(local + 1) * row_bytes];
                        for (dx, weights) in x_taps.iter().enumerate() {
                            let mut acc = [0.0_f32; 4];
                            for &(sx, w) in weights {
                                let off = sx * 4;
                                acc[0] += f32::from(src_row[off]) * w;
                                acc[1] += f32::from(src_row[off + 1]) * w;
                                acc[2] += f32::from(src_row[off + 2]) * w;
                                acc[3] += f32::from(src_row[off + 3]) * w;
                            }
                            let out_off = dx * 4;
                            hrow[out_off..out_off + 4].copy_from_slice(&acc);
                        }
                    } else {
                        hrow.fill(0.0);
                    }
                } else {
                    hrow.fill(0.0);
                }
                horiz_ring.push_back((sy, hrow));
            }

            let mut y_weights = Vec::with_capacity(bottom - top + 1);
            let mut y_sum = 0.0;
            for sy in top..=bottom {
                let w = lanczos3((sy as f64 - center) / scale_y.max(1.0));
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

            let dst_row = dy * dw * 4;
            for dx in 0..dw {
                let mut acc = [0.0_f32; 4];
                for &(ring_idx, w) in &y_weights {
                    if let Some((_, hrow)) = horiz_ring.get(ring_idx) {
                        let off = dx * 4;
                        let nw = w * y_inv;
                        acc[0] += hrow[off] * nw;
                        acc[1] += hrow[off + 1] * nw;
                        acc[2] += hrow[off + 2] * nw;
                        acc[3] += hrow[off + 3] * nw;
                    }
                }
                let out_off = dst_row + dx * 4;
                rgba[out_off] = acc[0].round().clamp(0.0, 255.0) as u8;
                rgba[out_off + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
                rgba[out_off + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
                rgba[out_off + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
            }
        }

        RgbaImageData {
            size: PhysicalSize::new(dst_w, dst_h),
            rgba,
        }
    }

    fn preview_with_filter(
        &self,
        max_width: u32,
        max_height: u32,
        area_filter: bool,
    ) -> RgbaImageData {
        let max_width = max_width.max(1);
        let max_height = max_height.max(1);
        let src_w = self.width;
        let src_h = self.total_height;
        if src_w == 0 || src_h == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(0, 0),
                rgba: Vec::new(),
            };
        }

        let scale = (f64::from(max_width) / f64::from(src_w))
            .min(f64::from(max_height) / f64::from(src_h))
            .min(1.0);
        let dst_w = ((f64::from(src_w) * scale).round() as u32).clamp(1, max_width);
        let dst_h = ((f64::from(src_h) * scale).round() as u32).clamp(1, max_height);

        let spans = self.strip_spans();
        let row_bytes = src_w as usize * 4;
        let mut rgba = vec![0_u8; dst_w as usize * dst_h as usize * 4];
        if spans.is_empty() || row_bytes == 0 {
            return RgbaImageData {
                size: PhysicalSize::new(dst_w, dst_h),
                rgba,
            };
        }

        if !area_filter || (dst_w == src_w && dst_h == src_h) {
            for dy in 0..dst_h {
                let src_y = sample_index(dy, dst_h, src_h);
                let Some((start, bytes)) = span_at(&spans, src_y) else {
                    continue;
                };
                let local = (src_y - start) as usize;
                let rows = bytes.len() / row_bytes;
                if local >= rows {
                    continue;
                }
                let src_row = &bytes[local * row_bytes..(local + 1) * row_bytes];
                let dst_row = dy as usize * dst_w as usize * 4;
                for dx in 0..dst_w {
                    let src_x = sample_index(dx, dst_w, src_w) as usize;
                    let src_off = src_x * 4;
                    let dst_off = dst_row + dx as usize * 4;
                    rgba[dst_off..dst_off + 4].copy_from_slice(&src_row[src_off..src_off + 4]);
                }
            }
        } else {
            // Streaming separable Lanczos-3 directly across `spans` so tall
            // completed previews stay sharp without cloning the full canvas.
            let sw = src_w as usize;
            let sh = src_h as usize;
            let dw = dst_w as usize;
            let dh = dst_h as usize;

            let lanczos3 = |x: f64| -> f64 {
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
            };

            let scale_x = sw as f64 / dw as f64;
            let support_x = 3.0 * scale_x.max(1.0);
            let mut x_taps: Vec<Vec<(usize, f32)>> = Vec::with_capacity(dw);
            for dx in 0..dw {
                let center = (dx as f64 + 0.5) * scale_x - 0.5;
                let left = (center - support_x).floor().max(0.0) as usize;
                let right = (center + support_x).ceil().min((sw - 1) as f64) as usize;
                let mut weights = Vec::with_capacity(right - left + 1);
                let mut sum = 0.0;
                for sx in left..=right {
                    let w = lanczos3((sx as f64 - center) / scale_x.max(1.0));
                    if w.abs() > 1e-6 {
                        weights.push((sx, w as f32));
                        sum += w;
                    }
                }
                let inv = if sum.abs() > 1e-9 {
                    (1.0 / sum) as f32
                } else {
                    1.0
                };
                for (_, w) in &mut weights {
                    *w *= inv;
                }
                x_taps.push(weights);
            }

            let scale_y = sh as f64 / dh as f64;
            let support_y = 3.0 * scale_y.max(1.0);
            let mut horiz_ring: VecDeque<(usize, Vec<f32>)> = VecDeque::new();
            let mut spare_rows: Vec<Vec<f32>> = Vec::new();
            let mut next_sy_to_fill = 0_usize;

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
                    if let Some((span_start, bytes)) = span_at(&spans, sy as u32) {
                        let local = (sy as u32 - span_start) as usize;
                        let rows = bytes.len() / row_bytes;
                        if local < rows {
                            let src_row = &bytes[local * row_bytes..(local + 1) * row_bytes];
                            for (dx, weights) in x_taps.iter().enumerate() {
                                let mut acc = [0.0_f32; 4];
                                for &(sx, w) in weights {
                                    let off = sx * 4;
                                    acc[0] += f32::from(src_row[off]) * w;
                                    acc[1] += f32::from(src_row[off + 1]) * w;
                                    acc[2] += f32::from(src_row[off + 2]) * w;
                                    acc[3] += f32::from(src_row[off + 3]) * w;
                                }
                                let out_off = dx * 4;
                                hrow[out_off..out_off + 4].copy_from_slice(&acc);
                            }
                        } else {
                            hrow.fill(0.0);
                        }
                    } else {
                        hrow.fill(0.0);
                    }
                    horiz_ring.push_back((sy, hrow));
                }

                let mut y_weights = Vec::with_capacity(bottom - top + 1);
                let mut y_sum = 0.0;
                for sy in top..=bottom {
                    let w = lanczos3((sy as f64 - center) / scale_y.max(1.0));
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

                let dst_row = dy * dw * 4;
                for dx in 0..dw {
                    let mut acc = [0.0_f32; 4];
                    for &(ring_idx, w) in &y_weights {
                        if let Some((_, hrow)) = horiz_ring.get(ring_idx) {
                            let off = dx * 4;
                            let nw = w * y_inv;
                            acc[0] += hrow[off] * nw;
                            acc[1] += hrow[off + 1] * nw;
                            acc[2] += hrow[off + 2] * nw;
                            acc[3] += hrow[off + 3] * nw;
                        }
                    }
                    let out_off = dst_row + dx * 4;
                    rgba[out_off] = acc[0].round().clamp(0.0, 255.0) as u8;
                    rgba[out_off + 1] = acc[1].round().clamp(0.0, 255.0) as u8;
                    rgba[out_off + 2] = acc[2].round().clamp(0.0, 255.0) as u8;
                    rgba[out_off + 3] = acc[3].round().clamp(0.0, 255.0) as u8;
                }
            }
        }

        RgbaImageData {
            size: PhysicalSize::new(dst_w, dst_h),
            rgba,
        }
    }

    /// `(start_row, tightly packed RGBA)` for the sticky header (if present),
    /// each non-empty body strip, then the sticky footer if present. Ordered
    /// top to bottom.
    fn strip_spans(&self) -> Vec<(u32, &[u8])> {
        let row_bytes = self.width as usize * 4;
        let mut spans = Vec::with_capacity(self.strips.len() + 2);
        if row_bytes == 0 {
            return spans;
        }
        let mut row = 0_u32;
        let header_rows = (self.leading_header.len() / row_bytes) as u32;
        if header_rows > 0 {
            spans.push((row, self.leading_header.as_slice()));
            row = row.saturating_add(header_rows);
        }
        for strip in &self.strips {
            let rows = (strip.len() / row_bytes) as u32;
            if rows == 0 {
                continue;
            }
            spans.push((row, strip.as_slice()));
            row = row.saturating_add(rows);
        }
        let footer_rows = (self.trailing_footer.len() / row_bytes) as u32;
        if footer_rows > 0 {
            spans.push((row, self.trailing_footer.as_slice()));
        }
        spans
    }

    /// Returns a cloned [`RgbaImageData`] of the stitched result so far.
    #[must_use]
    pub fn to_image(&self) -> RgbaImageData {
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = Vec::with_capacity(total_bytes);
        if !self.leading_header.is_empty() {
            rgba.extend_from_slice(&self.leading_header);
        }
        for strip in &self.strips {
            rgba.extend_from_slice(strip);
        }
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
        }
        RgbaImageData {
            size: self.size(),
            rgba,
        }
    }

    /// Consumes the stitcher and returns the final [`RgbaImageData`].
    #[must_use]
    pub fn into_image(mut self) -> RgbaImageData {
        let size = self.size();
        // Release the 3 full-viewport history frames before allocating the
        // contiguous stitched buffer.
        drop(std::mem::take(&mut self.last_frame));
        drop(std::mem::take(&mut self.top_frame));
        drop(std::mem::take(&mut self.bottom_frame));

        if self.leading_header.is_empty()
            && self.strips.len() == 1
            && self.trailing_footer.is_empty()
            && let Some(only) = self.strips.pop_front()
        {
            return RgbaImageData { size, rgba: only };
        }
        let total_bytes = (self.width as usize) * (self.total_height as usize) * 4;
        let mut rgba = if !self.leading_header.is_empty() {
            std::mem::take(&mut self.leading_header)
        } else {
            self.strips.pop_front().unwrap_or_default()
        };
        if let Some(extra) = total_bytes.checked_sub(rgba.len()) {
            rgba.reserve_exact(extra);
        }
        while let Some(strip) = self.strips.pop_front() {
            rgba.extend_from_slice(&strip);
        }
        if !self.trailing_footer.is_empty() {
            rgba.extend_from_slice(&self.trailing_footer);
            drop(std::mem::take(&mut self.trailing_footer));
        }
        RgbaImageData { size, rgba }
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
        if region_last.changed_row_ratio < 0.06 {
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
                    if let Some(prev_dy) = self.last_delta_y
                        && prev_dy.signum() != delta_y.signum()
                    {
                        self.direction_flips += 1;
                    }
                    self.last_delta_y = Some(delta_y);

                    let new_y = self.cursor_y + delta_y;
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
                    self.apply_overlay_heals(&next.rgba, new_y);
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
            self.apply_overlay_heals(&next.rgba, new_y);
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
    fn apply_overlay_heals(&mut self, frame: &[u8], frame_origin_y: i64) {
        let heals = self.overlay_tracker.take_heal_spans(frame_origin_y);
        if heals.is_empty() {
            return;
        }
        let row_bytes = self.width as usize * 4;
        if row_bytes == 0 {
            return;
        }
        let body_start = self.leading_header_rows as usize;
        let body_rows = self
            .strips
            .iter()
            .map(|s| s.len() / row_bytes)
            .sum::<usize>();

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
                    }
                    break;
                }
                target_row -= s_rows;
            }
        }
    }

    fn commit_downward(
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

        // Preserve the exact row-count invariant across consecutive downward
        // scrolls: `sum(strips_rows) + trailing_footer_rows == total_height`.
        if self.trailing_footer_rows > 0 {
            let locked_footer = self.trailing_footer_rows;
            if add_rows + locked_footer <= self.frame_height {
                // Keep the locked footer height consistent so consecutive scrolls
                // never desync `total_height` or stamp the footer into the body.
                let body_end = (self.frame_height - locked_footer) as usize * row_bytes;
                let body_start =
                    (self.frame_height - locked_footer - add_rows) as usize * row_bytes;
                self.strips
                    .push_back(next_rgba[body_start..body_end].to_vec());
                copy_slice_into(&mut self.trailing_footer, &next_rgba[body_end..]);
            } else {
                // Huge jump where `add_rows + locked_footer > frame_height`:
                // `trailing_footer` is already counted in `total_height`, so
                // moving it into `strips` adds 0 net rows; append the full
                // `add_rows` newly revealed rows to preserve the invariant.
                self.strips
                    .push_back(std::mem::take(&mut self.trailing_footer));
                self.trailing_footer_rows = 0;
                let src_start = self.frame_height.saturating_sub(add_rows) as usize * row_bytes;
                self.strips.push_back(next_rgba[src_start..].to_vec());
            }
        } else if detected_footer_h >= 8
            && detected_footer_h <= self.frame_height / 3
            && add_rows + detected_footer_h <= self.frame_height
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
            let body_end = (self.frame_height - detected_footer_h) as usize * row_bytes;
            let body_start =
                (self.frame_height - detected_footer_h - add_rows) as usize * row_bytes;
            self.strips
                .push_back(next_rgba[body_start..body_end].to_vec());
            copy_slice_into(&mut self.trailing_footer, &next_rgba[body_end..]);
            self.trailing_footer_rows = detected_footer_h;
        } else {
            let src_start = (self.frame_height - add_rows) as usize * row_bytes;
            self.strips.push_back(next_rgba[src_start..].to_vec());
        }

        self.total_height += add_rows;
        self.max_y = new_max_y;
        self.last_stitch_edge = StitchEdge::Bottom;
        self.bottom_frame = Arc::clone(&self.last_frame);
        self.bottom_bands = Arc::clone(&self.last_bands);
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

        // Mirror `commit_downward`'s sticky-footer invariant for sticky headers:
        // `leading_header + sum(strips) + trailing_footer == total_height`.
        if self.leading_header_rows > 0 {
            let locked_header = self.leading_header_rows;
            if add_rows + locked_header <= self.frame_height {
                let body_start = locked_header as usize * row_bytes;
                let body_end = (locked_header + add_rows) as usize * row_bytes;
                copy_slice_into(&mut self.leading_header, &next_rgba[..body_start]);
                self.strips
                    .push_front(next_rgba[body_start..body_end].to_vec());
            } else {
                self.strips
                    .push_front(std::mem::take(&mut self.leading_header));
                self.leading_header_rows = 0;
                let add_bytes = add_rows as usize * row_bytes;
                self.strips.push_front(next_rgba[..add_bytes].to_vec());
            }
        } else if detected_header_h >= 8
            && detected_header_h <= self.frame_height / 3
            && add_rows + detected_header_h <= self.frame_height
            && self
                .strips
                .front()
                .is_some_and(|s| s.len() >= detected_header_h as usize * row_bytes)
        {
            let header_bytes = detected_header_h as usize * row_bytes;
            if let Some(first_strip) = self.strips.front_mut() {
                first_strip.drain(..header_bytes);
            }
            let body_end = (detected_header_h + add_rows) as usize * row_bytes;
            copy_slice_into(&mut self.leading_header, &next_rgba[..header_bytes]);
            self.strips
                .push_front(next_rgba[header_bytes..body_end].to_vec());
            self.leading_header_rows = detected_header_h;
        } else {
            let new_top_bytes = add_rows as usize * row_bytes;
            self.strips.push_front(next_rgba[..new_top_bytes].to_vec());
        }

        self.total_height += add_rows;
        self.min_y = new_min_y;
        self.last_stitch_edge = StitchEdge::Top;
        self.top_frame = Arc::clone(&self.last_frame);
        self.top_bands = Arc::clone(&self.last_bands);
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

/// Maps destination pixel `dst` onto a source pixel in `[0, src)`.
#[inline]
fn sample_index(dst: u32, dst_len: u32, src_len: u32) -> u32 {
    if dst_len <= 1 || src_len <= 1 {
        return 0;
    }
    let src = u64::from(dst) * u64::from(src_len) + u64::from(dst_len) / 2;
    (src / u64::from(dst_len)).min(u64::from(src_len - 1)) as u32
}

/// Last span whose start row is `<= src_y`.
fn span_at<'a>(spans: &[(u32, &'a [u8])], src_y: u32) -> Option<(u32, &'a [u8])> {
    let idx = spans.partition_point(|(start, _)| *start <= src_y);
    if idx == 0 { None } else { Some(spans[idx - 1]) }
}
