//! Selection rectangle clamping, movement, and 8-way resize handle geometry.

use crate::coords::{LogicalPoint, LogicalRect, LogicalSize};

/// Minimum width or height (in logical points) for a valid selection.
pub const MIN_SELECTION_SIZE: f64 = 1.0;

/// One of the 8 interactive resize handles around a selection rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ResizeHandle {
    /// Top-left corner handle.
    TopLeft,
    /// Top edge midpoint handle.
    Top,
    /// Top-right corner handle.
    TopRight,
    /// Right edge midpoint handle.
    Right,
    /// Bottom-right corner handle.
    BottomRight,
    /// Bottom edge midpoint handle.
    Bottom,
    /// Bottom-left corner handle.
    BottomLeft,
    /// Left edge midpoint handle.
    Left,
}

/// Result of hit-testing a cursor position against a selection rectangle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionHit {
    /// Cursor is over one of the 8 resize handles.
    Handle(ResizeHandle),
    /// Cursor is inside the selection body (for moving the selection).
    Interior,
    /// Cursor is outside the selection.
    Outside,
}

/// A display-local selection rectangle confined to a single display's bounds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelectionRect {
    rect: LogicalRect,
}

impl SelectionRect {
    /// Creates a selection from two drag points, clamped to `[0, display_size]`.
    #[must_use]
    pub fn from_drag(a: LogicalPoint, b: LogicalPoint, display_size: LogicalSize) -> Self {
        let clamped_a = clamp_point(a, display_size);
        let clamped_b = clamp_point(b, display_size);
        Self {
            rect: LogicalRect::from_points(clamped_a, clamped_b),
        }
    }

    /// Creates a selection from an existing display-local rectangle, clamped to
    /// `[0, display_size]`.
    #[must_use]
    pub fn from_rect_clamped(rect: LogicalRect, display_size: LogicalSize) -> Self {
        let x1 = rect.x.clamp(0.0, display_size.width);
        let y1 = rect.y.clamp(0.0, display_size.height);
        let x2 = rect.max_x().clamp(0.0, display_size.width);
        let y2 = rect.max_y().clamp(0.0, display_size.height);
        Self {
            rect: LogicalRect::new(x1, y1, (x2 - x1).max(0.0), (y2 - y1).max(0.0)),
        }
    }

    /// Returns the underlying display-local rectangle.
    #[must_use]
    pub const fn rect(&self) -> LogicalRect {
        self.rect
    }

    /// Translates the selection by `(dx, dy)` while keeping its size unchanged
    /// and staying strictly within `[0, display_size]`.
    #[must_use]
    pub fn moved_by(&self, dx: f64, dy: f64, display_size: LogicalSize) -> Self {
        let max_x = (display_size.width - self.rect.width).max(0.0);
        let max_y = (display_size.height - self.rect.height).max(0.0);
        Self {
            rect: LogicalRect {
                x: (self.rect.x + dx).clamp(0.0, max_x),
                y: (self.rect.y + dy).clamp(0.0, max_y),
                width: self.rect.width,
                height: self.rect.height,
            },
        }
    }

    /// Resizes the selection by dragging `handle` to `target`, clamping to
    /// `[0, display_size]` and enforcing [`MIN_SELECTION_SIZE`].
    #[must_use]
    pub fn resized_by(
        &self,
        handle: ResizeHandle,
        target: LogicalPoint,
        display_size: LogicalSize,
    ) -> Self {
        let target = clamp_point(target, display_size);
        let mut left = self.rect.x;
        let mut top = self.rect.y;
        let mut right = self.rect.max_x();
        let mut bottom = self.rect.max_y();

        match handle {
            ResizeHandle::TopLeft => {
                left = target.x.min(right - MIN_SELECTION_SIZE);
                top = target.y.min(bottom - MIN_SELECTION_SIZE);
            }
            ResizeHandle::Top => {
                top = target.y.min(bottom - MIN_SELECTION_SIZE);
            }
            ResizeHandle::TopRight => {
                right = target.x.max(left + MIN_SELECTION_SIZE);
                top = target.y.min(bottom - MIN_SELECTION_SIZE);
            }
            ResizeHandle::Right => {
                right = target.x.max(left + MIN_SELECTION_SIZE);
            }
            ResizeHandle::BottomRight => {
                right = target.x.max(left + MIN_SELECTION_SIZE);
                bottom = target.y.max(top + MIN_SELECTION_SIZE);
            }
            ResizeHandle::Bottom => {
                bottom = target.y.max(top + MIN_SELECTION_SIZE);
            }
            ResizeHandle::BottomLeft => {
                left = target.x.min(right - MIN_SELECTION_SIZE);
                bottom = target.y.max(top + MIN_SELECTION_SIZE);
            }
            ResizeHandle::Left => {
                left = target.x.min(right - MIN_SELECTION_SIZE);
            }
        }

        Self::from_rect_clamped(
            LogicalRect::new(left, top, right - left, bottom - top),
            display_size,
        )
    }

    /// Hit-tests `point` against resize handles (within `handle_radius` logical
    /// points of each handle center) and then the selection interior.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint, handle_radius: f64) -> SelectionHit {
        let cx = self.rect.x + self.rect.width * 0.5;
        let cy = self.rect.y + self.rect.height * 0.5;
        let handles = [
            (
                ResizeHandle::TopLeft,
                LogicalPoint::new(self.rect.x, self.rect.y),
            ),
            (ResizeHandle::Top, LogicalPoint::new(cx, self.rect.y)),
            (
                ResizeHandle::TopRight,
                LogicalPoint::new(self.rect.max_x(), self.rect.y),
            ),
            (
                ResizeHandle::Right,
                LogicalPoint::new(self.rect.max_x(), cy),
            ),
            (
                ResizeHandle::BottomRight,
                LogicalPoint::new(self.rect.max_x(), self.rect.max_y()),
            ),
            (
                ResizeHandle::Bottom,
                LogicalPoint::new(cx, self.rect.max_y()),
            ),
            (
                ResizeHandle::BottomLeft,
                LogicalPoint::new(self.rect.x, self.rect.max_y()),
            ),
            (ResizeHandle::Left, LogicalPoint::new(self.rect.x, cy)),
        ];

        for (handle, center) in handles {
            if (point.x - center.x).abs() <= handle_radius
                && (point.y - center.y).abs() <= handle_radius
            {
                return SelectionHit::Handle(handle);
            }
        }

        if self.rect.contains_point(point) {
            SelectionHit::Interior
        } else {
            SelectionHit::Outside
        }
    }
}

fn clamp_point(point: LogicalPoint, display_size: LogicalSize) -> LogicalPoint {
    let max_w = if display_size.width.is_finite() {
        display_size.width.max(0.0)
    } else {
        0.0
    };
    let max_h = if display_size.height.is_finite() {
        display_size.height.max(0.0)
    } else {
        0.0
    };
    let x = if point.x.is_finite() {
        point.x.clamp(0.0, max_w)
    } else {
        0.0
    };
    let y = if point.y.is_finite() {
        point.y.clamp(0.0, max_h)
    } else {
        0.0
    };
    LogicalPoint::new(x, y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: LogicalSize = LogicalSize::new(1440.0, 900.0);

    #[test]
    fn reverse_drag_normalizes_and_clamps() {
        let sel = SelectionRect::from_drag(
            LogicalPoint::new(500.0, 400.0),
            LogicalPoint::new(-20.0, 100.0),
            DISPLAY,
        );
        assert_eq!(sel.rect(), LogicalRect::new(0.0, 100.0, 500.0, 300.0));
    }

    #[test]
    fn moving_selection_clamps_to_display_edges() {
        let sel =
            SelectionRect::from_rect_clamped(LogicalRect::new(100.0, 100.0, 300.0, 200.0), DISPLAY);
        let moved = sel.moved_by(5000.0, -500.0, DISPLAY);
        assert_eq!(moved.rect(), LogicalRect::new(1140.0, 0.0, 300.0, 200.0));
    }

    #[test]
    fn resizing_respects_minimum_size() {
        let sel =
            SelectionRect::from_rect_clamped(LogicalRect::new(100.0, 100.0, 200.0, 200.0), DISPLAY);
        let resized = sel.resized_by(
            ResizeHandle::TopLeft,
            LogicalPoint::new(400.0, 400.0),
            DISPLAY,
        );
        assert_eq!(
            resized.rect(),
            LogicalRect::new(299.0, 299.0, MIN_SELECTION_SIZE, MIN_SELECTION_SIZE)
        );
    }

    #[test]
    fn hit_test_prioritizes_handles_over_interior() {
        let sel =
            SelectionRect::from_rect_clamped(LogicalRect::new(100.0, 100.0, 200.0, 100.0), DISPLAY);
        assert_eq!(
            sel.hit_test(LogicalPoint::new(102.0, 102.0), 6.0),
            SelectionHit::Handle(ResizeHandle::TopLeft)
        );
        assert_eq!(
            sel.hit_test(LogicalPoint::new(200.0, 150.0), 6.0),
            SelectionHit::Interior
        );
        assert_eq!(
            sel.hit_test(LogicalPoint::new(50.0, 50.0), 6.0),
            SelectionHit::Outside
        );
    }
}
