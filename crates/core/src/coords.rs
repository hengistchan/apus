//! Coordinate spaces, multi-monitor axis conversion, and Retina/DPI scaling.
//!
//! Apus standardizes all internal geometry on a **top-left origin** coordinate
//! system (Y increases downward, measured in logical points), matching
//! CoreGraphics (`CGDisplayBounds`, `CGWindowListCopyWindowInfo`) and NSH.
//!
//! Helper functions convert to/from AppKit's bottom-left origin using the
//! **primary display's height** as the single global reference axis.

use crate::error::CoreError;

/// A point in logical points (top-left origin, Y downward).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LogicalPoint {
    /// Horizontal coordinate in logical points.
    pub x: f64,
    /// Vertical coordinate in logical points.
    pub y: f64,
}

impl LogicalPoint {
    /// Creates a new logical point.
    #[must_use]
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
}

/// A point in physical pixels (top-left origin, Y downward).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysicalPoint {
    /// Horizontal coordinate in physical pixels.
    pub x: i32,
    /// Vertical coordinate in physical pixels.
    pub y: i32,
}

impl PhysicalPoint {
    /// Creates a new physical pixel point.
    #[must_use]
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// A 2D size in logical points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LogicalSize {
    /// Width in logical points.
    pub width: f64,
    /// Height in logical points.
    pub height: f64,
}

impl LogicalSize {
    /// Creates a new logical size.
    #[must_use]
    pub const fn new(width: f64, height: f64) -> Self {
        Self { width, height }
    }
}

/// A 2D size in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysicalSize {
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

impl PhysicalSize {
    /// Creates a new physical pixel size.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// An axis-aligned rectangle in logical points (top-left origin, Y downward).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LogicalRect {
    /// Left edge X coordinate in logical points.
    pub x: f64,
    /// Top edge Y coordinate in logical points.
    pub y: f64,
    /// Non-negative width in logical points.
    pub width: f64,
    /// Non-negative height in logical points.
    pub height: f64,
}

impl LogicalRect {
    /// Creates a new logical rectangle.
    #[must_use]
    pub const fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Creates a normalized rectangle from two arbitrary corner points.
    #[must_use]
    pub fn from_points(a: LogicalPoint, b: LogicalPoint) -> Self {
        let min_x = a.x.min(b.x);
        let min_y = a.y.min(b.y);
        let max_x = a.x.max(b.x);
        let max_y = a.y.max(b.y);
        Self {
            x: min_x,
            y: min_y,
            width: max_x - min_x,
            height: max_y - min_y,
        }
    }

    /// Returns the right edge X coordinate (`x + width`).
    #[must_use]
    pub fn max_x(&self) -> f64 {
        self.x + self.width
    }

    /// Returns the bottom edge Y coordinate (`y + height`).
    #[must_use]
    pub fn max_y(&self) -> f64 {
        self.y + self.height
    }

    /// Returns `true` if the rectangle has zero or negative area.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.width <= 0.0 || self.height <= 0.0
    }

    /// Returns `true` if `point` lies inside `[x, max_x]` and `[y, max_y]`.
    #[must_use]
    pub fn contains_point(&self, point: LogicalPoint) -> bool {
        !self.is_empty()
            && point.x >= self.x
            && point.x <= self.max_x()
            && point.y >= self.y
            && point.y <= self.max_y()
    }

    /// Returns an equivalent rectangle with non-negative `width` and `height`
    /// (normalizing negative drag deltas leftward or upward).
    #[must_use]
    pub const fn normalized(self) -> Self {
        let x = if self.width < 0.0 {
            self.x + self.width
        } else {
            self.x
        };
        let y = if self.height < 0.0 {
            self.y + self.height
        } else {
            self.y
        };
        Self::new(x, y, self.width.abs(), self.height.abs())
    }

    /// Computes the intersection of two rectangles, returning `None` if disjoint.
    #[must_use]
    pub fn intersect(&self, other: &Self) -> Option<Self> {
        let x1 = self.x.max(other.x);
        let y1 = self.y.max(other.y);
        let x2 = self.max_x().min(other.max_x());
        let y2 = self.max_y().min(other.max_y());
        if x2 <= x1 || y2 <= y1 {
            None
        } else {
            Some(Self::new(x1, y1, x2 - x1, y2 - y1))
        }
    }
}

/// An axis-aligned rectangle in physical pixels (top-left origin, Y downward).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PhysicalRect {
    /// Left edge X coordinate in physical pixels.
    pub x: i32,
    /// Top edge Y coordinate in physical pixels.
    pub y: i32,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
}

impl PhysicalRect {
    /// Creates a new physical pixel rectangle.
    #[must_use]
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }
}

/// Hardware safe-area insets for a display (e.g. MacBook Pro camera notch at
/// the top center) in logical points.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SafeAreaInsets {
    /// Obstructed inset along the top edge (e.g. ~32–38pt for MacBook camera notch).
    pub top: f64,
    /// Obstructed inset along the bottom edge.
    pub bottom: f64,
    /// Obstructed inset along the left edge.
    pub left: f64,
    /// Obstructed inset along the right edge.
    pub right: f64,
}

impl SafeAreaInsets {
    /// Zero insets on all four sides.
    pub const ZERO: Self = Self {
        top: 0.0,
        bottom: 0.0,
        left: 0.0,
        right: 0.0,
    };

    /// Creates insets with only a top safe-area offset (e.g. display notch).
    #[must_use]
    pub const fn top_only(top: f64) -> Self {
        Self {
            top,
            bottom: 0.0,
            left: 0.0,
            right: 0.0,
        }
    }
}

/// Metadata describing an active physical display.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayInfo {
    /// Platform-assigned display identifier (e.g. `CGDirectDisplayID` on macOS).
    pub id: u32,
    /// Global display bounds in logical points (top-left origin).
    pub bounds: LogicalRect,
    /// Backing scale factor (`1.0` for standard, `2.0` for Retina).
    pub scale_factor: f64,
    /// Whether this display is the primary display (`origin == (0, 0)`).
    pub is_primary: bool,
}

impl DisplayInfo {
    /// Computes the display's native physical pixel dimensions.
    pub fn physical_size(&self) -> Result<PhysicalSize, CoreError> {
        validate_scale(self.scale_factor)?;
        if !self.bounds.width.is_finite()
            || !self.bounds.height.is_finite()
            || self.bounds.width <= 0.0
            || self.bounds.height <= 0.0
        {
            return Err(CoreError::InvalidDisplayDimensions {
                width: self.bounds.width,
                height: self.bounds.height,
            });
        }
        Ok(PhysicalSize {
            width: (self.bounds.width * self.scale_factor).round() as u32,
            height: (self.bounds.height * self.scale_factor).round() as u32,
        })
    }
}

/// Converts a global AppKit rectangle (bottom-left origin, Y upward) into a
/// top-left origin rectangle (CoreGraphics / NSH convention) using the
/// **primary display's height**.
#[must_use]
pub fn appkit_rect_to_top_left(
    appkit_rect: LogicalRect,
    primary_display_height: f64,
) -> LogicalRect {
    LogicalRect {
        x: appkit_rect.x,
        y: primary_display_height - (appkit_rect.y + appkit_rect.height),
        width: appkit_rect.width,
        height: appkit_rect.height,
    }
}

/// Converts a global top-left origin rectangle (CoreGraphics / NSH convention)
/// into an AppKit rectangle (bottom-left origin, Y upward) using the
/// **primary display's height**.
#[must_use]
pub fn top_left_rect_to_appkit(
    top_left_rect: LogicalRect,
    primary_display_height: f64,
) -> LogicalRect {
    LogicalRect {
        x: top_left_rect.x,
        y: primary_display_height - (top_left_rect.y + top_left_rect.height),
        width: top_left_rect.width,
        height: top_left_rect.height,
    }
}

/// Translates a global top-left rectangle into display-local logical coordinates
/// relative to `display.bounds.x` and `display.bounds.y`.
#[must_use]
pub fn global_to_display_local(global_rect: LogicalRect, display: &DisplayInfo) -> LogicalRect {
    LogicalRect {
        x: global_rect.x - display.bounds.x,
        y: global_rect.y - display.bounds.y,
        width: global_rect.width,
        height: global_rect.height,
    }
}

/// Scales a display-local logical rectangle into physical pixels for cropping
/// a Retina/mixed-DPI frame buffer.
pub fn display_local_to_physical(
    local_rect: LogicalRect,
    scale_factor: f64,
) -> Result<PhysicalRect, CoreError> {
    validate_scale(scale_factor)?;
    let x = (local_rect.x * scale_factor).round() as i32;
    let y = (local_rect.y * scale_factor).round() as i32;
    let max_x = (local_rect.max_x() * scale_factor).round() as i32;
    let max_y = (local_rect.max_y() * scale_factor).round() as i32;
    Ok(PhysicalRect {
        x,
        y,
        width: (max_x - x).max(0) as u32,
        height: (max_y - y).max(0) as u32,
    })
}

fn validate_scale(scale_factor: f64) -> Result<(), CoreError> {
    if !scale_factor.is_finite() || scale_factor <= 0.0 {
        return Err(CoreError::InvalidScaleFactor(scale_factor));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appkit_conversion_primary_display_round_trip() {
        let primary_h = 982.0;
        let appkit = LogicalRect::new(100.0, 200.0, 400.0, 300.0);
        let top_left = appkit_rect_to_top_left(appkit, primary_h);
        assert_eq!(top_left, LogicalRect::new(100.0, 482.0, 400.0, 300.0));
        assert_eq!(top_left_rect_to_appkit(top_left, primary_h), appkit);
    }

    #[test]
    fn appkit_conversion_secondary_monitor_above_primary() {
        // Primary: 1512x982 at AppKit (0, 0).
        // Secondary: 2560x1440 directly above primary at AppKit (0, 982).
        let primary_h = 982.0;
        let secondary_appkit = LogicalRect::new(0.0, 982.0, 2560.0, 1440.0);
        let secondary_cg = appkit_rect_to_top_left(secondary_appkit, primary_h);
        // In CG top-left coordinates, a monitor above primary has negative Y (-1440).
        assert_eq!(secondary_cg, LogicalRect::new(0.0, -1440.0, 2560.0, 1440.0));
        assert_eq!(
            top_left_rect_to_appkit(secondary_cg, primary_h),
            secondary_appkit
        );
    }

    #[test]
    fn appkit_conversion_secondary_monitor_left_with_negative_x() {
        // Secondary 1920x1080 to the left of a 1440x900 primary, bottom-aligned in AppKit.
        let primary_h = 900.0;
        let secondary_appkit = LogicalRect::new(-1920.0, 0.0, 1920.0, 1080.0);
        let secondary_cg = appkit_rect_to_top_left(secondary_appkit, primary_h);
        // Top of secondary sits 180pt above primary's top edge -> cg_y = -180.
        assert_eq!(
            secondary_cg,
            LogicalRect::new(-1920.0, -180.0, 1920.0, 1080.0)
        );
    }

    #[test]
    fn mixed_dpi_scaling_and_local_translation() {
        let retina = DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 1512.0, 982.0),
            scale_factor: 2.0,
            is_primary: true,
        };
        let external_1x = DisplayInfo {
            id: 2,
            bounds: LogicalRect::new(-1920.0, -180.0, 1920.0, 1080.0),
            scale_factor: 1.0,
            is_primary: false,
        };

        assert_eq!(
            retina.physical_size().unwrap(),
            PhysicalSize::new(3024, 1964)
        );
        assert_eq!(
            external_1x.physical_size().unwrap(),
            PhysicalSize::new(1920, 1080)
        );

        let global_win = LogicalRect::new(-1820.0, -80.0, 600.0, 400.0);
        let local = global_to_display_local(global_win, &external_1x);
        assert_eq!(local, LogicalRect::new(100.0, 100.0, 600.0, 400.0));

        let phys_retina =
            display_local_to_physical(LogicalRect::new(10.5, 20.0, 100.5, 50.0), 2.0).unwrap();
        assert_eq!(phys_retina, PhysicalRect::new(21, 40, 201, 100));
    }

    #[test]
    fn invalid_scale_factor_is_rejected() {
        assert!(display_local_to_physical(LogicalRect::new(0.0, 0.0, 10.0, 10.0), 0.0).is_err());
        assert!(display_local_to_physical(LogicalRect::new(0.0, 0.0, 10.0, 10.0), -2.0).is_err());
        assert!(
            display_local_to_physical(LogicalRect::new(0.0, 0.0, 10.0, 10.0), f64::NAN).is_err()
        );
    }
}
