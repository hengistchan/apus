//! Z-order window snapshot and 120fps in-memory Smart Snap hit-testing.

use crate::coords::{DisplayInfo, LogicalPoint, LogicalRect, global_to_display_local};

/// Metadata for a visible desktop window captured at trigger time.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    /// OS window identifier (e.g. `CGWindowNumber` on macOS).
    pub id: u32,
    /// Owning process identifier.
    pub owner_pid: i32,
    /// Human-readable owning application name.
    pub owner_name: String,
    /// Window title (may be empty if the OS omits it).
    pub title: String,
    /// Global window bounds in top-left logical coordinates.
    pub bounds: LogicalRect,
    /// Window layer (normal desktop windows are typically layer `0`).
    pub layer: i32,
    /// Whether the window is currently on-screen.
    pub is_on_screen: bool,
}

/// Result of a Smart Snap hit-test on a specific display.
#[derive(Debug, Clone, PartialEq)]
pub struct SnapTarget {
    /// Matched window ID.
    pub window_id: u32,
    /// Owning process identifier of the matched window.
    pub owner_pid: i32,
    /// Window bounds clamped to the target display, in display-local logical points.
    pub local_bounds: LogicalRect,
}

/// Immutable Z-ordered snapshot of desktop windows (front-to-back).
///
/// Built once when the capture hotkey fires, then queried on every mouse-move
/// event with zero OS IPC overhead.
#[derive(Debug, Clone, Default)]
pub struct WindowSnapshot {
    windows: Vec<WindowInfo>,
}

impl WindowSnapshot {
    /// Creates a snapshot from windows ordered front-to-back.
    #[must_use]
    pub fn new(windows: Vec<WindowInfo>) -> Self {
        Self { windows }
    }

    /// Returns all windows in front-to-back Z-order.
    #[must_use]
    pub fn windows(&self) -> &[WindowInfo] {
        &self.windows
    }

    /// Finds the topmost visible window under `local_point` on `display`,
    /// excluding windows owned by `exclude_pid` (typically Apus's own PID).
    ///
    /// Returns the matched window's bounds clipped to `display` in
    /// display-local logical coordinates.
    #[must_use]
    pub fn hit_test(
        &self,
        local_point: LogicalPoint,
        display: &DisplayInfo,
        exclude_pid: Option<i32>,
    ) -> Option<SnapTarget> {
        let global_point = LogicalPoint::new(
            display.bounds.x + local_point.x,
            display.bounds.y + local_point.y,
        );

        for window in &self.windows {
            if !window.is_on_screen || window.bounds.is_empty() {
                continue;
            }
            if exclude_pid.is_some_and(|pid| window.owner_pid == pid) {
                continue;
            }
            if !window.bounds.contains_point(global_point) {
                continue;
            }
            if let Some(clipped_global) = window.bounds.intersect(&display.bounds) {
                return Some(SnapTarget {
                    window_id: window.id,
                    owner_pid: window.owner_pid,
                    local_bounds: global_to_display_local(clipped_global, display),
                });
            }
        }

        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_window(id: u32, pid: i32, bounds: LogicalRect) -> WindowInfo {
        WindowInfo {
            id,
            owner_pid: pid,
            owner_name: format!("App{id}"),
            title: format!("Window {id}"),
            bounds,
            layer: 0,
            is_on_screen: true,
        }
    }

    #[test]
    fn z_order_returns_topmost_window_and_excludes_own_pid() {
        let display = DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
            scale_factor: 2.0,
            is_primary: true,
        };

        let snapshot = WindowSnapshot::new(vec![
            // Apus's own overlay (should be skipped via exclude_pid)
            make_window(99, 9999, LogicalRect::new(0.0, 0.0, 1440.0, 900.0)),
            // Frontmost user window
            make_window(1, 100, LogicalRect::new(200.0, 100.0, 400.0, 300.0)),
            // Larger background window behind window 1
            make_window(2, 200, LogicalRect::new(100.0, 50.0, 800.0, 600.0)),
        ]);

        let hit_front = snapshot
            .hit_test(LogicalPoint::new(250.0, 150.0), &display, Some(9999))
            .unwrap();
        assert_eq!(hit_front.window_id, 1);
        assert_eq!(
            hit_front.local_bounds,
            LogicalRect::new(200.0, 100.0, 400.0, 300.0)
        );

        let hit_back = snapshot
            .hit_test(LogicalPoint::new(120.0, 60.0), &display, Some(9999))
            .unwrap();
        assert_eq!(hit_back.window_id, 2);
    }

    #[test]
    fn window_spanning_monitors_is_clipped_to_target_display() {
        let secondary = DisplayInfo {
            id: 2,
            bounds: LogicalRect::new(1440.0, 0.0, 1920.0, 1080.0),
            scale_factor: 1.0,
            is_primary: false,
        };

        let spanning = make_window(7, 300, LogicalRect::new(1200.0, 100.0, 600.0, 400.0));
        let snapshot = WindowSnapshot::new(vec![spanning]);

        // Cursor at local (100, 200) on secondary -> global (1540, 200)
        let hit = snapshot
            .hit_test(LogicalPoint::new(100.0, 200.0), &secondary, None)
            .unwrap();
        assert_eq!(hit.window_id, 7);
        // Clipped from global [1440..1800] -> local [0..360]
        assert_eq!(hit.local_bounds, LogicalRect::new(0.0, 100.0, 360.0, 400.0));
    }
}
