//! Pure-Rust state machine for borderless Smart Pin windows (zoom, opacity,
//! and OCR toggle).

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize};

/// Minimum allowed Smart Pin zoom scale (`10%`).
pub const MIN_PIN_SCALE: f64 = 0.10;
/// Maximum allowed Smart Pin zoom scale (`1600%`).
pub const MAX_PIN_SCALE: f64 = 16.0;
/// Minimum allowed Smart Pin opacity (`20%`).
pub const MIN_PIN_OPACITY: f64 = 0.2;
/// Maximum allowed Smart Pin opacity (`100%`).
pub const MAX_PIN_OPACITY: f64 = 1.0;
/// Minimum logical side length for a zoomed Smart Pin window.
pub const MIN_PIN_DIMENSION: f64 = 48.0;
/// Maximum logical side length for a zoomed Smart Pin window (`6000px`,
/// keeping 2x Retina Metal swapchains safely below the `16384px` GPU limit).
pub const MAX_PIN_DIMENSION: f64 = 6_000.0;

/// Transform and interaction state for a single floating Smart Pin window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PinState {
    base_size: LogicalSize,
    scale: f64,
    opacity: f64,
    ocr_active: bool,
}

impl PinState {
    /// Creates a new Smart Pin state at 100% scale and 100% opacity.
    #[must_use]
    pub fn new(base_size: LogicalSize) -> Self {
        Self {
            base_size: LogicalSize::new(base_size.width.max(1.0), base_size.height.max(1.0)),
            scale: 1.0,
            opacity: 1.0,
            ocr_active: false,
        }
    }

    /// Returns the unscaled logical size of the pinned image.
    #[must_use]
    pub const fn base_size(&self) -> LogicalSize {
        self.base_size
    }

    /// Returns the current zoom scale factor (`0.10..=self.max_scale()`).
    #[must_use]
    pub const fn scale(&self) -> f64 {
        self.scale
    }

    /// Returns the effective maximum zoom scale for this pin, bounded by both
    /// [`MAX_PIN_SCALE`] and [`MAX_PIN_DIMENSION`] (preserving aspect ratio).
    #[must_use]
    pub fn max_scale(&self) -> f64 {
        let longest = self.base_size.width.max(self.base_size.height).max(1.0);
        (MAX_PIN_DIMENSION / longest).clamp(1.0, MAX_PIN_SCALE)
    }

    /// Returns the current window opacity (`0.2..=1.0`).
    #[must_use]
    pub const fn opacity(&self) -> f64 {
        self.opacity
    }

    /// Returns `true` if the OCR text-selection overlay is currently active.
    #[must_use]
    pub const fn is_ocr_active(&self) -> bool {
        self.ocr_active
    }

    /// Returns the current scaled logical window size, scaling proportionally
    /// above the [`MIN_PIN_DIMENSION`] floor so zooming never distorts aspect ratio.
    #[must_use]
    pub fn current_size(&self) -> LogicalSize {
        let min_w = MIN_PIN_DIMENSION.min(self.base_size.width);
        let min_h = MIN_PIN_DIMENSION.min(self.base_size.height);
        let min_scale = (min_w / self.base_size.width)
            .max(min_h / self.base_size.height)
            .min(self.max_scale());
        let effective_scale = self.scale.max(min_scale);
        LogicalSize::new(
            (self.base_size.width * effective_scale).max(min_w).round(),
            (self.base_size.height * effective_scale).max(min_h).round(),
        )
    }

    /// Multiplies the current zoom scale by `factor`, clamping to
    /// `[MIN_PIN_SCALE, self.max_scale()]`, and returns the resulting size.
    pub fn zoom_by_factor(&mut self, factor: f64) -> LogicalSize {
        if factor.is_finite() && factor > 0.0 {
            let max_scale = self.max_scale();
            self.scale = (self.scale * factor).clamp(MIN_PIN_SCALE, max_scale);
        }
        self.current_size()
    }

    /// Applies a trackpad two-finger pinch magnification delta (`0.1` = +10%
    /// zoom in, `-0.1` = -10% zoom out) and returns the resulting logical size.
    pub fn zoom_by_pinch(&mut self, delta: f64) -> LogicalSize {
        if !delta.is_finite() || delta.abs() < 1e-6 {
            return self.current_size();
        }
        let factor = (1.0 + delta).clamp(0.5, 2.0);
        self.zoom_by_factor(factor)
    }

    /// Applies a scroll-wheel vertical delta (positive = zoom in, negative =
    /// zoom out) and returns the resulting logical size.
    pub fn zoom_by_scroll(&mut self, delta_y: f64) -> LogicalSize {
        if !delta_y.is_finite() || delta_y.abs() < 1e-6 {
            return self.current_size();
        }
        let step = (delta_y * 0.01).clamp(-0.25, 0.25);
        self.zoom_by_factor(1.0 + step)
    }

    /// Synchronizes [`Self::scale`] from an externally resized window size
    /// (e.g. native macOS corner/edge drag resize) so subsequent scroll zoom
    /// continues seamlessly from the new size.
    pub fn sync_scale_from_size(&mut self, actual_size: LogicalSize) {
        if actual_size.width > 1.0 && self.base_size.width > 1.0 {
            let ratio = actual_size.width / self.base_size.width;
            if ratio.is_finite() {
                let max_scale = self.max_scale();
                self.scale = ratio.clamp(MIN_PIN_SCALE, max_scale);
            }
        }
    }

    /// Adjusts opacity by `delta` (clamped to `[MIN_PIN_OPACITY, MAX_PIN_OPACITY]`).
    pub fn adjust_opacity(&mut self, delta: f64) -> f64 {
        if delta.is_finite() {
            self.opacity = (self.opacity + delta).clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        }
        self.opacity
    }

    /// Sets opacity directly (clamped to `[MIN_PIN_OPACITY, MAX_PIN_OPACITY]`).
    pub fn set_opacity(&mut self, opacity: f64) -> f64 {
        if opacity.is_finite() {
            self.opacity = opacity.clamp(MIN_PIN_OPACITY, MAX_PIN_OPACITY);
        }
        self.opacity
    }

    /// Toggles the OCR text-selection layer and returns the new state.
    pub fn toggle_ocr(&mut self) -> bool {
        self.ocr_active = !self.ocr_active;
        self.ocr_active
    }

    /// Sets whether the OCR text-selection layer is active.
    pub fn set_ocr_active(&mut self, active: bool) {
        self.ocr_active = active;
    }

    /// Resets scale to `1.0` and opacity to `1.0`, returning the base size.
    pub fn reset_transform(&mut self) -> LogicalSize {
        self.scale = 1.0;
        self.opacity = 1.0;
        self.current_size()
    }

    /// Returns the rounded zoom percentage (e.g. `100` for `1.0`).
    #[must_use]
    pub fn scale_percent(&self) -> u32 {
        (self.scale * 100.0).round() as u32
    }

    /// Returns the rounded opacity percentage (e.g. `80` for `0.8`).
    #[must_use]
    pub fn opacity_percent(&self) -> u32 {
        (self.opacity * 100.0).round() as u32
    }

    /// Computes a new top-left window rectangle for [`Self::current_size`] that
    /// stays centered around `previous_bounds`.
    #[must_use]
    pub fn centered_bounds_from(&self, previous_bounds: LogicalRect) -> LogicalRect {
        self.anchored_bounds_from(
            previous_bounds,
            LogicalPoint::new(previous_bounds.width * 0.5, previous_bounds.height * 0.5),
        )
    }

    /// Computes a new top-left window rectangle for [`Self::current_size`] that
    /// keeps `local_anchor` (cursor position in window-local logical points)
    /// pinned to the same global screen coordinate during zoom.
    #[must_use]
    pub fn anchored_bounds_from(
        &self,
        previous_bounds: LogicalRect,
        local_anchor: LogicalPoint,
    ) -> LogicalRect {
        let new_size = self.current_size();
        let rx = if previous_bounds.width > 1e-6 {
            (local_anchor.x / previous_bounds.width).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let ry = if previous_bounds.height > 1e-6 {
            (local_anchor.y / previous_bounds.height).clamp(0.0, 1.0)
        } else {
            0.5
        };
        let max_x = if previous_bounds.width.is_finite() {
            previous_bounds.width.max(0.0)
        } else {
            0.0
        };
        let max_y = if previous_bounds.height.is_finite() {
            previous_bounds.height.max(0.0)
        } else {
            0.0
        };
        let lx = if local_anchor.x.is_finite() {
            local_anchor.x.clamp(0.0, max_x)
        } else {
            0.0
        };
        let ly = if local_anchor.y.is_finite() {
            local_anchor.y.clamp(0.0, max_y)
        } else {
            0.0
        };
        let anchor_screen_x = previous_bounds.x + lx;
        let anchor_screen_y = previous_bounds.y + ly;
        let origin = LogicalPoint::new(
            (anchor_screen_x - new_size.width * rx).round(),
            (anchor_screen_y - new_size.height * ry).round(),
        );
        LogicalRect::new(origin.x, origin.y, new_size.width, new_size.height)
    }
}

/// Minimum number of consecutive positive `Gesture Blocking Overlay` probes
/// required before classifying active Smart Pins as stuck (e.g. 2 × 5s = 10s).
pub const STUCK_OVERLAY_CONSECUTIVE_THRESHOLD: u32 = 2;

/// Edge proximity threshold (in logical points) for classifying a Smart Pin as
/// snapped/adjacent to a display border.
const EDGE_SNAP_TOLERANCE_PT: f64 = 16.0;

/// Returns `true` when two axis-aligned logical rectangles have positive-area
/// intersection.
#[must_use]
pub fn rect_intersects(a: LogicalRect, b: LogicalRect) -> bool {
    let ax2 = a.x + a.width;
    let ay2 = a.y + a.height;
    let bx2 = b.x + b.width;
    let by2 = b.y + b.height;
    a.width > 0.0
        && a.height > 0.0
        && b.width > 0.0
        && b.height > 0.0
        && a.x < bx2
        && ax2 > b.x
        && a.y < by2
        && ay2 > b.y
}

/// Display-topology classification for a Smart Pin's current screen rectangle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PinDisplayPlacement {
    /// Number of active displays evaluated.
    pub display_count: usize,
    /// `true` when the pin intersects two or more displays simultaneously.
    pub cross_display: bool,
    /// `true` when any edge of the pin lies within `EDGE_SNAP_TOLERANCE_PT`
    /// (`8.0` pt) of an intersecting display's edge (or extends past it).
    pub edge_snapped: bool,
}

/// Classifies whether `pin_bounds` spans multiple displays or sits flush
/// against a display edge (in global top-left logical coordinates, supporting
/// negative secondary-display coordinates such as a display stacked above the
/// primary screen).
#[must_use]
pub fn classify_pin_display_placement(
    pin_bounds: LogicalRect,
    displays: &[LogicalRect],
) -> PinDisplayPlacement {
    let mut intersecting = 0usize;
    let mut edge_snapped = false;
    let px1 = pin_bounds.x;
    let py1 = pin_bounds.y;
    let px2 = pin_bounds.x + pin_bounds.width;
    let py2 = pin_bounds.y + pin_bounds.height;

    for &d in displays {
        if !rect_intersects(pin_bounds, d) {
            continue;
        }
        intersecting += 1;
        let dx1 = d.x;
        let dy1 = d.y;
        let dx2 = d.x + d.width;
        let dy2 = d.y + d.height;
        if (px1 - dx1).abs() <= EDGE_SNAP_TOLERANCE_PT
            || (px2 - dx2).abs() <= EDGE_SNAP_TOLERANCE_PT
            || (py1 - dy1).abs() <= EDGE_SNAP_TOLERANCE_PT
            || (py2 - dy2).abs() <= EDGE_SNAP_TOLERANCE_PT
            || px1 < dx1
            || px2 > dx2
            || py1 < dy1
            || py2 > dy2
        {
            edge_snapped = true;
        }
    }

    PinDisplayPlacement {
        display_count: displays.len(),
        cross_display: intersecting >= 2,
        edge_snapped,
    }
}

/// Transition returned by [`StuckOverlayTracker::observe`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StuckOverlayTransition {
    /// Current number of consecutive positive probes.
    pub consecutive_hits: u32,
    /// `true` once `consecutive_hits >= threshold`.
    pub is_stuck: bool,
    /// `true` exactly once per stuck episode (the tick it crosses `threshold`),
    /// preventing duplicate Sentry warning reports while the overlay persists.
    pub should_report: bool,
}

/// Debounced detector for persistent `WindowManager` `Gesture Blocking Overlay`
/// windows covering an active Smart Pin.
#[derive(Debug, Clone, Copy)]
pub struct StuckOverlayTracker {
    threshold: u32,
    consecutive_hits: u32,
    reported_current_episode: bool,
}

impl Default for StuckOverlayTracker {
    fn default() -> Self {
        Self::new(STUCK_OVERLAY_CONSECUTIVE_THRESHOLD)
    }
}

impl StuckOverlayTracker {
    /// Creates a new tracker requiring `threshold` consecutive hits (>= 1).
    #[must_use]
    pub fn new(threshold: u32) -> Self {
        Self {
            threshold: threshold.max(1),
            consecutive_hits: 0,
            reported_current_episode: false,
        }
    }

    /// Feeds one probe observation (`overlay_blocking_pin == true` when an
    /// on-screen `Gesture Blocking Overlay` intersects at least one active pin).
    pub fn observe(&mut self, overlay_blocking_pin: bool) -> StuckOverlayTransition {
        if !overlay_blocking_pin {
            self.reset();
            return StuckOverlayTransition {
                consecutive_hits: 0,
                is_stuck: false,
                should_report: false,
            };
        }

        self.consecutive_hits = self.consecutive_hits.saturating_add(1);
        let is_stuck = self.consecutive_hits >= self.threshold;
        let should_report = is_stuck && !self.reported_current_episode;
        if should_report {
            self.reported_current_episode = true;
        }
        StuckOverlayTransition {
            consecutive_hits: self.consecutive_hits,
            is_stuck,
            should_report,
        }
    }

    /// Resets the tracker (e.g. when no pins remain open or after user recovery).
    pub fn reset(&mut self) {
        self.consecutive_hits = 0;
        self.reported_current_episode = false;
    }

    /// Returns whether the tracker currently considers pins stuck.
    #[must_use]
    pub const fn is_stuck(&self) -> bool {
        self.consecutive_hits >= self.threshold
    }
}

/// Resolves Smart Pin logical size and backing scale for a clipboard image.
///
/// Prefers the image's own `pHYs` / TIFF point scale when present so a 1x
/// bitmap stays 1x on a Retina display. Missing DPI is treated as 1x rather
/// than guessed from the display scale, which would shrink ordinary screenshots
/// and web images on Retina panels.
#[must_use]
pub fn clipboard_pin_geometry(
    pixel: crate::coords::PhysicalSize,
    image_scale: Option<f64>,
    display_scale: f64,
) -> (LogicalSize, f64) {
    let _ = display_scale;
    let scale = image_scale
        .filter(|s| s.is_finite() && *s > 0.0)
        .map(snap_clipboard_backing_scale)
        .unwrap_or(1.0)
        .max(1.0);
    let logical = LogicalSize::new(
        (f64::from(pixel.width) / scale).max(1.0),
        (f64::from(pixel.height) / scale).max(1.0),
    );
    (logical, scale)
}

fn snap_clipboard_backing_scale(scale: f64) -> f64 {
    if (scale - 1.0).abs() <= 0.08 {
        1.0
    } else if (scale - 2.0).abs() <= 0.08 {
        2.0
    } else if (1.0..=3.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

/// Computes a proportional initial Smart Pin logical size for a (potentially
/// super-tall) scroll capture inside `max_height`, avoiding independent
/// single-axis clamping that would distort aspect ratio.
#[must_use]
pub fn fit_scroll_pin_size(logical_w: f64, logical_h: f64, max_height: f64) -> LogicalSize {
    let w = logical_w.max(1.0);
    let h = logical_h.max(1.0);
    let max_h = max_height.max(MIN_PIN_DIMENSION);
    let fit_scale = if h > max_h { max_h / h } else { 1.0 };
    let mut pin_w = w * fit_scale;
    let mut pin_h = h * fit_scale;
    // Keep narrow/small captures above the interactive minimum without
    // breaking aspect ratio unless height itself would exceed `max_h`.
    if pin_w < MIN_PIN_DIMENSION && w >= MIN_PIN_DIMENSION {
        let min_scale = (MIN_PIN_DIMENSION / w).min(max_h / h);
        pin_w = w * min_scale;
        pin_h = h * min_scale;
    }
    LogicalSize::new(
        pin_w.max(MIN_PIN_DIMENSION).round(),
        pin_h.max(MIN_PIN_DIMENSION).round(),
    )
}

/// Keeps a zoomed Smart Pin anchored to the display that owned it before the
/// zoom, keeping the entire window inside `home` when it fits and extending
/// away from neighboring displays when an enlarged pin exceeds `home`.
///
/// macOS AppKit assigns windows to the screen with the largest overlap area
/// (not top-left origin) and runs `constrainFrameRect:toScreen:` during
/// `setFrame`. Keeping the full rect inside `home` (or pushing any overflow
/// away from adjacent displays) prevents tall scroll pins from jumping screens.
#[must_use]
pub fn retain_zoomed_pin_on_display(
    previous: LogicalRect,
    zoomed: LogicalRect,
    displays: &[LogicalRect],
) -> LogicalRect {
    let Some(home) = home_display_for_pin(previous, displays) else {
        return zoomed;
    };
    retain_zoomed_pin_on_home(home, zoomed, displays)
}

/// Retains `zoomed` on an already-known `home` display, accounting for
/// neighboring displays in `displays` so macOS never flips the window onto an
/// adjacent screen.
#[must_use]
pub fn retain_zoomed_pin_on_home(
    home: LogicalRect,
    zoomed: LogicalRect,
    displays: &[LogicalRect],
) -> LogicalRect {
    if !zoomed.x.is_finite()
        || !zoomed.y.is_finite()
        || !zoomed.width.is_finite()
        || !zoomed.height.is_finite()
    {
        return zoomed;
    }

    let (neighbor_left, neighbor_right, neighbor_above, neighbor_below) =
        adjacent_displays(home, displays);
    let x = clamp_axis_to_home(
        zoomed.x,
        zoomed.width,
        home.x,
        home.width,
        neighbor_left,
        neighbor_right,
    );
    let y = clamp_axis_to_home(
        zoomed.y,
        zoomed.height,
        home.y,
        home.height,
        neighbor_above,
        neighbor_below,
    );
    LogicalRect::new(x, y, zoomed.width, zoomed.height)
}

fn clamp_axis_to_home(
    pos: f64,
    len: f64,
    home_min: f64,
    home_len: f64,
    has_neg_neighbor: bool,
    has_pos_neighbor: bool,
) -> f64 {
    let home_max = home_min + home_len;
    if len <= home_len {
        return pos.clamp(home_min, home_max - len);
    }
    // Overflowing axis: push overflow away from the neighboring display so
    // `overlap_area(pin, neighbor) == 0` and macOS keeps the pin on `home`.
    match (has_neg_neighbor, has_pos_neighbor) {
        (true, false) => home_min,
        (false, true) => home_max - len,
        _ => {
            const ORIGIN_MARGIN: f64 = 48.0;
            let max_origin = (home_max - ORIGIN_MARGIN).max(home_min);
            pos.clamp(home_min, max_origin)
        }
    }
}

fn adjacent_displays(home: LogicalRect, displays: &[LogicalRect]) -> (bool, bool, bool, bool) {
    const EPS: f64 = 1.0;
    let mut left = false;
    let mut right = false;
    let mut above = false;
    let mut below = false;
    let h_x2 = home.x + home.width;
    let h_y2 = home.y + home.height;

    for &d in displays {
        if (d.x - home.x).abs() <= EPS
            && (d.y - home.y).abs() <= EPS
            && (d.width - home.width).abs() <= EPS
            && (d.height - home.height).abs() <= EPS
        {
            continue;
        }
        let d_x2 = d.x + d.width;
        let d_y2 = d.y + d.height;
        let overlaps_y = d.y < h_y2 - EPS && d_y2 > home.y + EPS;
        let overlaps_x = d.x < h_x2 - EPS && d_x2 > home.x + EPS;
        if overlaps_y {
            if d_x2 <= home.x + EPS {
                left = true;
            } else if d.x >= h_x2 - EPS {
                right = true;
            }
        }
        if overlaps_x {
            if d_y2 <= home.y + EPS {
                above = true;
            } else if d.y >= h_y2 - EPS {
                below = true;
            }
        }
    }
    (left, right, above, below)
}

/// Returns `true` when `current`'s origin has left the display that owned `previous`,
/// or when another display now has strictly more overlap than that home display.
#[must_use]
pub fn pin_left_home_display(
    previous: LogicalRect,
    current: LogicalRect,
    displays: &[LogicalRect],
) -> bool {
    let Some(home) = home_display_for_pin(previous, displays) else {
        return false;
    };
    pin_left_home(home, current, displays)
}

/// Returns `true` when `current` has left its tracked `home` display (either
/// it no longer overlaps `home`, or another display now covers more of it).
#[must_use]
pub fn pin_left_home(home: LogicalRect, current: LogicalRect, displays: &[LogicalRect]) -> bool {
    let home_overlap = overlap_area(current, home);
    if home_overlap <= 1.0 {
        return true;
    }
    displays
        .iter()
        .copied()
        .any(|d| !same_rect(d, home) && overlap_area(current, d) > home_overlap + 1.0)
}

fn same_rect(a: LogicalRect, b: LogicalRect) -> bool {
    (a.x - b.x).abs() <= 1.0
        && (a.y - b.y).abs() <= 1.0
        && (a.width - b.width).abs() <= 1.0
        && (a.height - b.height).abs() <= 1.0
}

/// Returns the display in `displays` that owns `pin` (preferring the display
/// containing `pin`'s center, falling back to maximum overlap area).
#[must_use]
pub fn home_display_for_pin(pin: LogicalRect, displays: &[LogicalRect]) -> Option<LogicalRect> {
    let center = LogicalPoint::new(pin.x + pin.width * 0.5, pin.y + pin.height * 0.5);
    if let Some(home) = displays
        .iter()
        .copied()
        .find(|display| display.contains_point(center))
    {
        return Some(home);
    }
    displays.iter().copied().max_by(|a, b| {
        overlap_area(pin, *a)
            .partial_cmp(&overlap_area(pin, *b))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

fn overlap_area(a: LogicalRect, b: LogicalRect) -> f64 {
    let x1 = a.x.max(b.x);
    let y1 = a.y.max(b.y);
    let x2 = (a.x + a.width).min(b.x + b.width);
    let y2 = (a.y + a.height).min(b.y + b.height);
    (x2 - x1).max(0.0) * (y2 - y1).max(0.0)
}

/// Clamps a candidate Smart Pin origin (in AppKit or top-left global screen
/// coordinates — both are axis-aligned) against the set of active display
/// frames so at least `min_visible_margin` points of the pin remain reachable
/// on at least one display without blocking smooth cross-display drags.
#[must_use]
pub fn clamp_pin_origin_to_displays(
    origin: LogicalPoint,
    size: LogicalSize,
    displays: &[LogicalRect],
    min_visible_margin: f64,
) -> LogicalPoint {
    if displays.is_empty() || !origin.x.is_finite() || !origin.y.is_finite() {
        return origin;
    }
    let margin_x = min_visible_margin.clamp(1.0, size.width.max(1.0));
    let margin_y = min_visible_margin.clamp(1.0, size.height.max(1.0));
    let candidate = LogicalRect::new(origin.x, origin.y, size.width, size.height);

    // If at least `margin_x × margin_y` of the pin is already inside any
    // display, leave the position completely untouched so cross-display drags
    // glide freely across monitor boundaries.
    for &d in displays {
        let ix1 = candidate.x.max(d.x);
        let iy1 = candidate.y.max(d.y);
        let ix2 = (candidate.x + candidate.width).min(d.x + d.width);
        let iy2 = (candidate.y + candidate.height).min(d.y + d.height);
        if (ix2 - ix1) >= margin_x && (iy2 - iy1) >= margin_y {
            return origin;
        }
    }

    // Otherwise clamp onto the nearest display by center distance.
    let cx = origin.x + size.width * 0.5;
    let cy = origin.y + size.height * 0.5;
    let mut best_origin = origin;
    let mut best_dist_sq = f64::INFINITY;
    for &d in displays {
        let min_x = d.x + margin_x - size.width;
        let max_x = d.x + d.width - margin_x;
        let min_y = d.y + margin_y - size.height;
        let max_y = d.y + d.height - margin_y;
        let clamped_x = origin.x.clamp(min_x.min(max_x), min_x.max(max_x));
        let clamped_y = origin.y.clamp(min_y.min(max_y), min_y.max(max_y));
        let dcx = clamped_x + size.width * 0.5 - cx;
        let dcy = clamped_y + size.height * 0.5 - cy;
        let dist_sq = dcx * dcx + dcy * dcy;
        if dist_sq < best_dist_sq {
            best_dist_sq = dist_sq;
            best_origin = LogicalPoint::new(clamped_x, clamped_y);
        }
    }
    best_origin
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::PhysicalSize;

    #[test]
    fn zoom_clamps_to_valid_range_and_preserves_center() {
        let mut pin = PinState::new(LogicalSize::new(200.0, 100.0));
        assert_eq!(pin.current_size(), LogicalSize::new(200.0, 100.0));

        let prev = LogicalRect::new(100.0, 100.0, 200.0, 100.0);
        pin.zoom_by_factor(2.0);
        assert_eq!(pin.scale_percent(), 200);
        assert_eq!(pin.current_size(), LogicalSize::new(400.0, 200.0));

        let next = pin.centered_bounds_from(prev);
        assert_eq!(next, LogicalRect::new(0.0, 50.0, 400.0, 200.0));

        pin.zoom_by_factor(100.0);
        assert!((pin.scale() - MAX_PIN_SCALE).abs() < 1e-9);

        pin.zoom_by_factor(0.001);
        assert!((pin.scale() - MIN_PIN_SCALE).abs() < 1e-9);

        pin.reset_transform();
        assert_eq!(pin.scale_percent(), 100);
        pin.zoom_by_pinch(0.25);
        assert_eq!(pin.scale_percent(), 125);
        pin.zoom_by_pinch(-0.2);
        assert_eq!(pin.scale_percent(), 100);
    }

    #[test]
    fn large_pin_zoom_respects_max_dimension_and_aspect_ratio() {
        let mut large = PinState::new(LogicalSize::new(1500.0, 1000.0));
        let zoomed = large.zoom_by_factor(100.0);
        assert!((large.scale() - 4.0).abs() < 1e-9);
        assert_eq!(zoomed, LogicalSize::new(6000.0, 4000.0));
    }

    #[test]
    fn opacity_and_ocr_behave_cleanly() {
        let mut pin = PinState::new(LogicalSize::new(300.0, 200.0));
        pin.adjust_opacity(-0.3);
        assert_eq!(pin.opacity_percent(), 70);

        pin.adjust_opacity(-2.0);
        assert!((pin.opacity() - MIN_PIN_OPACITY).abs() < 1e-9);

        pin.set_ocr_active(true);
        assert!(pin.is_ocr_active());

        assert!(!pin.toggle_ocr());
        assert!(!pin.is_ocr_active());
    }

    #[test]
    fn cursor_anchored_zoom_preserves_anchor_screen_position() {
        let mut pin = PinState::new(LogicalSize::new(200.0, 100.0));
        let prev = LogicalRect::new(100.0, 100.0, 200.0, 100.0);
        // Cursor at top-left quarter (50, 25) -> screen (150, 125).
        let anchor = LogicalPoint::new(50.0, 25.0);
        pin.zoom_by_factor(2.0);
        let next = pin.anchored_bounds_from(prev, anchor);
        assert_eq!(next, LogicalRect::new(50.0, 75.0, 400.0, 200.0));
        // Screen position of relative point (0.25, 0.25) remains (150, 125).
        assert!(((next.x + next.width * 0.25) - 150.0).abs() < 1e-6);
        assert!(((next.y + next.height * 0.25) - 125.0).abs() < 1e-6);
    }

    #[test]
    fn stuck_overlay_tracker_debounces_and_reports_once_per_episode() {
        let mut tracker = StuckOverlayTracker::default();
        assert!(!tracker.is_stuck());

        let t1 = tracker.observe(true);
        assert_eq!(t1.consecutive_hits, 1);
        assert!(!t1.is_stuck);
        assert!(!t1.should_report);

        let t2 = tracker.observe(true);
        assert_eq!(t2.consecutive_hits, 2);
        assert!(t2.is_stuck);
        assert!(t2.should_report);

        let t3 = tracker.observe(true);
        assert_eq!(t3.consecutive_hits, 3);
        assert!(t3.is_stuck);
        assert!(!t3.should_report);

        let cleared = tracker.observe(false);
        assert_eq!(cleared.consecutive_hits, 0);
        assert!(!cleared.is_stuck);
        assert!(!cleared.should_report);

        // Next episode should report again after hitting threshold.
        assert!(!tracker.observe(true).should_report);
        assert!(tracker.observe(true).should_report);
    }

    #[test]
    fn classify_pin_placement_handles_secondary_above_primary_negative_y() {
        let primary = LogicalRect::new(0.0, 0.0, 1512.0, 982.0);
        let secondary_above = LogicalRect::new(-219.0, -1080.0, 1920.0, 1080.0);
        let displays = [primary, secondary_above];

        // Centered inside secondary display (negative Y).
        let p_in = classify_pin_display_placement(
            LogicalRect::new(200.0, -600.0, 300.0, 200.0),
            &displays,
        );
        assert_eq!(p_in.display_count, 2);
        assert!(!p_in.cross_display);
        assert!(!p_in.edge_snapped);

        // Spanning boundary between secondary_above (y=0) and primary (y=0).
        let p_cross = classify_pin_display_placement(
            LogicalRect::new(200.0, -100.0, 300.0, 200.0),
            &displays,
        );
        assert!(p_cross.cross_display);
        assert!(p_cross.edge_snapped);

        // Snapped to left edge of secondary display at x=-219.
        let p_edge = classify_pin_display_placement(
            LogicalRect::new(-215.0, -500.0, 200.0, 150.0),
            &displays,
        );
        assert!(!p_edge.cross_display);
        assert!(p_edge.edge_snapped);
    }

    #[test]
    fn clamp_pin_origin_allows_cross_display_and_keeps_margin_on_screen() {
        let primary = LogicalRect::new(0.0, 0.0, 1512.0, 982.0);
        let secondary_above = LogicalRect::new(-219.0, -1080.0, 1920.0, 1080.0);
        let displays = [primary, secondary_above];
        let size = LogicalSize::new(300.0, 200.0);

        // Free glide across display seam (y = -100 spans both displays).
        let seam =
            clamp_pin_origin_to_displays(LogicalPoint::new(100.0, -100.0), size, &displays, 48.0);
        assert_eq!(seam, LogicalPoint::new(100.0, -100.0));

        // Dragged completely off top of secondary display -> clamped back with >= 48pt visible.
        let off_top =
            clamp_pin_origin_to_displays(LogicalPoint::new(100.0, -1500.0), size, &displays, 48.0);
        assert_eq!(off_top.x, 100.0);
        assert_eq!(off_top.y, -1080.0 + 48.0 - 200.0);
    }

    #[test]
    fn zooming_a_tall_pin_keeps_its_origin_on_the_same_display() {
        let primary = LogicalRect::new(0.0, 0.0, 1512.0, 982.0);
        let secondary_above = LogicalRect::new(-219.0, -1080.0, 1920.0, 1080.0);
        let displays = [primary, secondary_above];

        let mut pin = PinState::new(LogicalSize::new(72.0, 720.0));
        let prev = LogicalRect::new(200.0, 40.0, 72.0, 720.0);
        pin.zoom_by_factor(2.0);
        let raw = pin.centered_bounds_from(prev);
        assert!(
            raw.y < 0.0,
            "centered zoom of a tall pin currently pushes the origin onto the display above"
        );

        let kept = retain_zoomed_pin_on_display(prev, raw, &displays);
        assert!(
            primary.contains_point(LogicalPoint::new(kept.x, kept.y)),
            "zoomed tall pin origin stayed on the display above: {kept:?}"
        );
        // Overflow extends downward away from the display above so 0px spills upward.
        assert_eq!(kept.y, primary.y);
        assert_eq!(overlap_area(kept, secondary_above), 0.0);
        assert_eq!(kept.width, raw.width);
        assert_eq!(kept.height, raw.height);

        // When the zoomed pin still fits on the home display, clamp the full rect inside it.
        let modest = LogicalRect::new(200.0, 150.0, 90.0, 900.0);
        let kept_modest = retain_zoomed_pin_on_display(prev, modest, &displays);
        assert_eq!(kept_modest.y, 82.0);
        assert!(kept_modest.y + kept_modest.height <= primary.y + primary.height);

        // On the TOP display, an overflowing zoom extends upward (0px on primary below),
        // and `pin_left_home` accepts that upward overflow without flagging a display jump.
        let prev_top = LogicalRect::new(300.0, -900.0, 120.0, 720.0);
        assert_eq!(
            home_display_for_pin(prev_top, &displays),
            Some(secondary_above)
        );
        let raw_top = LogicalRect::new(300.0, -1200.0, 240.0, 1600.0);
        let kept_top = retain_zoomed_pin_on_home(secondary_above, raw_top, &displays);
        assert_eq!(
            kept_top.y + kept_top.height,
            secondary_above.y + secondary_above.height
        );
        assert_eq!(overlap_area(kept_top, primary), 0.0);
        assert!(!pin_left_home(secondary_above, kept_top, &displays));

        // Side-by-side seam clamping keeps the pin completely inside its home display.
        let left = LogicalRect::new(0.0, 0.0, 1512.0, 982.0);
        let right = LogicalRect::new(1512.0, 0.0, 1920.0, 1080.0);
        let side_by_side = [left, right];
        let near_seam = LogicalRect::new(1380.0, 100.0, 300.0, 400.0);
        let kept_left = retain_zoomed_pin_on_home(left, near_seam, &side_by_side);
        assert_eq!(kept_left.x + kept_left.width, left.x + left.width);
        assert_eq!(overlap_area(kept_left, right), 0.0);

        let jumped = LogicalRect::new(200.0, -900.0, 144.0, 1440.0);
        assert!(pin_left_home_display(prev, jumped, &displays));
        assert!(pin_left_home(primary, jumped, &displays));
        assert!(!pin_left_home(primary, kept, &displays));
    }

    #[test]
    fn fit_scroll_pin_size_and_current_size_preserve_tall_aspect_ratio() {
        let size = fit_scroll_pin_size(500.0, 5000.0, 720.0);
        assert_eq!(size, LogicalSize::new(72.0, 720.0));

        // Proportional zoom-out never stretches one axis independently.
        let mut pin = PinState::new(size);
        pin.zoom_by_factor(0.3);
        let zoomed = pin.current_size();
        assert_eq!(zoomed.width, 48.0);
        assert_eq!(zoomed.height, 480.0);
    }

    #[test]
    fn clipboard_pin_geometry_keeps_one_x_images_full_size_on_retina() {
        let (logical, scale) = clipboard_pin_geometry(PhysicalSize::new(800, 600), Some(1.0), 2.0);
        assert!((scale - 1.0).abs() < f64::EPSILON);
        assert_eq!(logical, LogicalSize::new(800.0, 600.0));
    }

    #[test]
    fn clipboard_pin_geometry_uses_retina_phys_scale_on_one_x_display() {
        let (logical, scale) =
            clipboard_pin_geometry(PhysicalSize::new(1600, 1200), Some(2.0), 1.0);
        assert!((scale - 2.0).abs() < f64::EPSILON);
        assert_eq!(logical, LogicalSize::new(800.0, 600.0));
    }

    #[test]
    fn clipboard_pin_geometry_falls_back_to_display_scale_without_image_dpi() {
        let (logical, scale) = clipboard_pin_geometry(PhysicalSize::new(800, 600), None, 1.0);
        assert!((scale - 1.0).abs() < f64::EPSILON);
        assert_eq!(logical, LogicalSize::new(800.0, 600.0));
    }

    #[test]
    fn clipboard_pin_geometry_snaps_near_retina_and_rejects_print_dpi() {
        let (_, retina) = clipboard_pin_geometry(PhysicalSize::new(1600, 1200), Some(1.999), 1.0);
        assert!((retina - 2.0).abs() < f64::EPSILON);
        let (logical, scale) =
            clipboard_pin_geometry(PhysicalSize::new(3000, 2000), Some(300.0 / 72.0), 2.0);
        assert!((scale - 1.0).abs() < f64::EPSILON);
        assert_eq!(logical, LogicalSize::new(3000.0, 2000.0));
    }

    #[test]
    fn clipboard_pin_geometry_keeps_no_dpi_images_one_x_on_retina() {
        let (logical, scale) = clipboard_pin_geometry(PhysicalSize::new(800, 600), None, 2.0);
        assert!(
            (scale - 1.0).abs() < f64::EPSILON,
            "missing DPI must not inherit a Retina display scale, got {scale}"
        );
        assert_eq!(logical, LogicalSize::new(800.0, 600.0));
    }
}
