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
//! 4. **Viewport tracking, splicing & streaming preview** (`stitcher.rs`,
//!    `preview.rs`): maintains `cursor_y` inside `[min_y, max_y]` and streams
//!    Lanczos-3 viewport previews directly over strip spans.

mod align;
mod bands;
mod overlay;
mod preview;
mod stitcher;
#[cfg(test)]
mod tests;

#[cfg(test)]
use crate::{coords::PhysicalSize, image::RgbaImageData};
#[cfg(test)]
use preview::sample_index;
pub use stitcher::ScrollStitcher;

/// Maximum stitched physical height (`32,768` px) to bound memory usage during
/// long scrolling captures (~150 MB at 1200px width).
pub const MAX_SCROLL_HEIGHT_PX: u32 = 32_768;

/// Base per-channel RGB noise floor (`1.5`) below which adjacent frames, bands,
/// or static edge rows are treated as stationary / flat.
pub(super) const STATIONARY_MAE_FLOOR: f64 = 1.5;

/// Minimum vertical shift (physical pixels) before committing a stitched strip
/// or advancing floating-overlay persistence.
pub(super) const MIN_STITCH_DY_PX: u32 = 16;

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
