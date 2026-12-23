//! Pure Rust state machine for the interactive per-display capture overlay.

use crate::coords::{
    DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect,
    display_local_to_physical,
};
use crate::selection::{MIN_SELECTION_SIZE, ResizeHandle, SelectionHit, SelectionRect};
use crate::window::WindowSnapshot;

/// Default maximum number of entries retained in [`RecentCaptureList`].
///
/// Kept in memory rather than written into `AppSettings` so frequent captures
/// never churn the preferences config file.
pub const MAX_RECENT_CAPTURES: usize = 10;

/// Optional countdown delay before entering interactive capture or recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureDelay {
    /// Capture immediately with no countdown.
    #[default]
    None,
    /// Wait 3 seconds before capturing.
    Secs3,
    /// Wait 5 seconds before capturing.
    Secs5,
}

impl CaptureDelay {
    /// Returns all supported capture delays in display order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[Self::None, Self::Secs3, Self::Secs5]
    }

    /// Delay duration in whole seconds.
    #[must_use]
    pub const fn seconds(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Secs3 => 3,
            Self::Secs5 => 5,
        }
    }

    /// Compact human-readable label for menus and controls.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Secs3 => "3s",
            Self::Secs5 => "5s",
        }
    }

    /// Stable machine identifier.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Secs3 => "3s",
            Self::Secs5 => "5s",
        }
    }

    /// Parses a capture delay from its identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "none" | "0" | "0s" => Some(Self::None),
            "3" | "3s" => Some(Self::Secs3),
            "5" | "5s" => Some(Self::Secs5),
            _ => None,
        }
    }
}

/// Validates and clamps a saved `last_selection` rectangle against `display_bounds`.
///
/// Both rectangles must share the same coordinate space (either display-local
/// `[0..width, 0..height]` or global logical coordinates). Returns `None` if
/// either rectangle contains non-finite values, has no overlap, or shrinks
/// below [`MIN_SELECTION_SIZE`].
#[must_use]
pub fn clamp_selection_to_display(
    last_selection: LogicalRect,
    display_bounds: LogicalRect,
) -> Option<LogicalRect> {
    if !last_selection.x.is_finite()
        || !last_selection.y.is_finite()
        || !last_selection.width.is_finite()
        || !last_selection.height.is_finite()
        || !display_bounds.x.is_finite()
        || !display_bounds.y.is_finite()
        || !display_bounds.width.is_finite()
        || !display_bounds.height.is_finite()
        || last_selection.width < MIN_SELECTION_SIZE
        || last_selection.height < MIN_SELECTION_SIZE
        || display_bounds.width < MIN_SELECTION_SIZE
        || display_bounds.height < MIN_SELECTION_SIZE
    {
        return None;
    }

    let clipped = last_selection.intersect(&display_bounds)?;
    if clipped.width < MIN_SELECTION_SIZE || clipped.height < MIN_SELECTION_SIZE {
        return None;
    }
    Some(clipped)
}

/// Kind of saved artifact tracked in [`RecentCaptureList`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecentCaptureKind {
    /// Still screenshot.
    #[default]
    Screenshot,
    /// Stitched scrolling screenshot.
    ScrollCapture,
    /// Screen recording (MP4 or GIF).
    Recording,
}

impl RecentCaptureKind {
    /// Stable machine identifier.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Screenshot => "screenshot",
            Self::ScrollCapture => "scroll",
            Self::Recording => "recording",
        }
    }

    /// Human-readable label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Screenshot => "Screenshot",
            Self::ScrollCapture => "Scroll",
            Self::Recording => "Recording",
        }
    }
}

/// Metadata entry for a recently saved capture or recording.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentCapture {
    /// Absolute filesystem path to the saved file.
    pub path: String,
    /// Capture artifact kind.
    pub kind: RecentCaptureKind,
    /// Save timestamp as Unix seconds.
    pub timestamp_unix_secs: u64,
    /// Pixel width of the saved image or video.
    pub width: u32,
    /// Pixel height of the saved image or video.
    pub height: u32,
}

/// Bounded most-recent-first history of saved captures (default max 10).
///
/// Intentionally stored outside `AppSettings` so every screenshot save does not
/// rewrite the user preferences config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentCaptureList {
    max_items: usize,
    items: Vec<RecentCapture>,
}

impl Default for RecentCaptureList {
    fn default() -> Self {
        Self::new()
    }
}

impl RecentCaptureList {
    /// Creates an empty list capped at [`MAX_RECENT_CAPTURES`] entries.
    #[must_use]
    pub fn new() -> Self {
        Self::with_capacity(MAX_RECENT_CAPTURES)
    }

    /// Creates an empty list capped at `max_items` (minimum `1`).
    #[must_use]
    pub fn with_capacity(max_items: usize) -> Self {
        Self {
            max_items: max_items.max(1),
            items: Vec::new(),
        }
    }

    /// Inserts `entry` at the front, deduplicating any existing entry with the
    /// same `path` and evicting the oldest items beyond capacity.
    pub fn push(&mut self, entry: RecentCapture) {
        self.items.retain(|existing| existing.path != entry.path);
        self.items.insert(0, entry);
        if self.items.len() > self.max_items {
            self.items.truncate(self.max_items);
        }
    }

    /// Removes the entry matching `path`, returning `true` if one was removed.
    pub fn remove_by_path(&mut self, path: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|existing| existing.path != path);
        self.items.len() != before
    }

    /// Clears all recorded entries.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Returns entries ordered from most recent to oldest.
    #[must_use]
    pub fn items(&self) -> &[RecentCapture] {
        &self.items
    }

    /// Returns the number of stored entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Returns `true` when no recent captures are stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

/// Minimum pointer movement (in logical points) to treat a press-and-move as
/// a freeform drag rather than a single click-to-snap.
pub const DRAG_THRESHOLD: f64 = 4.0;

/// Hit-test radius (in logical points) around each of the 8 resize handles.
pub const HANDLE_HIT_RADIUS: f64 = 7.0;

/// Current interaction phase of a capture overlay session.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CapturePhase {
    /// Hovering over the frozen desktop with live Smart Snap highlight.
    HoverSnap,
    /// Pointer is pressed and dragging a new freeform selection from `origin`.
    DraggingNew {
        /// Display-local starting point of the drag.
        origin: LogicalPoint,
        /// Whether the pointer has moved beyond [`DRAG_THRESHOLD`].
        crossed_threshold: bool,
    },
    /// A selection rectangle is locked in and ready for adjustment or action.
    Selected,
    /// Dragging the interior of an existing selection to reposition it.
    MovingSelection {
        /// Pointer position at the start of the move.
        start_pointer: LogicalPoint,
        /// Selection rectangle at the start of the move.
        initial_selection: SelectionRect,
    },
    /// Dragging one of the 8 resize handles on an existing selection.
    ResizingSelection {
        /// Active resize handle.
        handle: ResizeHandle,
    },
}

/// Interactive state for a single display's capture overlay.
#[derive(Debug, Clone)]
pub struct CaptureSessionState {
    display: DisplayInfo,
    phase: CapturePhase,
    cursor: LogicalPoint,
    hovered_snap: Option<LogicalRect>,
    selection: Option<SelectionRect>,
}

impl CaptureSessionState {
    /// Creates a new capture session in [`CapturePhase::HoverSnap`].
    #[must_use]
    pub fn new(display: DisplayInfo) -> Self {
        Self {
            display,
            phase: CapturePhase::HoverSnap,
            cursor: LogicalPoint::default(),
            hovered_snap: None,
            selection: None,
        }
    }

    /// Returns the display associated with this overlay session.
    #[must_use]
    pub const fn display(&self) -> &DisplayInfo {
        &self.display
    }

    /// Returns the current interaction phase.
    #[must_use]
    pub const fn phase(&self) -> CapturePhase {
        self.phase
    }

    /// Returns the latest display-local cursor position.
    #[must_use]
    pub const fn cursor(&self) -> LogicalPoint {
        self.cursor
    }

    /// Returns the cursor position in physical pixels for loupe sampling.
    #[must_use]
    pub fn cursor_physical(&self) -> PhysicalPoint {
        PhysicalPoint::new(
            (self.cursor.x * self.display.scale_factor).round() as i32,
            (self.cursor.y * self.display.scale_factor).round() as i32,
        )
    }

    /// Returns the currently highlighted Smart Snap rectangle (when hovering).
    #[must_use]
    pub const fn hovered_snap(&self) -> Option<LogicalRect> {
        self.hovered_snap
    }

    /// Returns the active selection rectangle, if any.
    #[must_use]
    pub const fn selection(&self) -> Option<SelectionRect> {
        self.selection
    }

    /// Moves a locked selection by `(dx, dy)` logical points, clamped to the display.
    pub fn nudge_selection(&mut self, dx: f64, dy: f64) -> bool {
        if self.phase != CapturePhase::Selected {
            return false;
        }
        let Some(sel) = self.selection else {
            return false;
        };
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);
        self.selection = Some(sel.moved_by(dx, dy, display_size));
        true
    }

    /// Resizes a locked selection from the bottom-right corner by `(dx, dy)`.
    pub fn resize_selection_by(&mut self, dx: f64, dy: f64) -> bool {
        if self.phase != CapturePhase::Selected {
            return false;
        }
        let Some(sel) = self.selection else {
            return false;
        };
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);
        let rect = sel.rect();
        let target = LogicalPoint::new(rect.max_x() + dx, rect.max_y() + dy);
        self.selection = Some(sel.resized_by(
            crate::selection::ResizeHandle::BottomRight,
            target,
            display_size,
        ));
        true
    }

    /// Returns the rectangle currently cut out from the dimmed backdrop:
    /// either the active selection or the hovered Smart Snap target.
    #[must_use]
    pub fn active_highlight_rect(&self) -> Option<LogicalRect> {
        self.selection.map(|sel| sel.rect()).or(self.hovered_snap)
    }

    /// Returns the active selection converted to physical pixel coordinates
    /// for Retina-accurate cropping.
    #[must_use]
    pub fn selection_physical_rect(&self) -> Option<PhysicalRect> {
        let sel = self.selection?;
        display_local_to_physical(sel.rect(), self.display.scale_factor).ok()
    }

    /// Handles a pointer move in display-local logical coordinates.
    ///
    /// In [`CapturePhase::HoverSnap`], `ui_element_override` (if provided by
    /// optional Accessibility detection) takes precedence over `window_snapshot`.
    pub fn on_pointer_move(
        &mut self,
        point: LogicalPoint,
        window_snapshot: &WindowSnapshot,
        exclude_pid: Option<i32>,
        ui_element_override: Option<LogicalRect>,
    ) {
        self.cursor = point;
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);

        match self.phase {
            CapturePhase::HoverSnap => {
                self.hovered_snap = ui_element_override
                    .and_then(|r| {
                        let local = SelectionRect::from_rect_clamped(r, display_size).rect();
                        (!local.is_empty()).then_some(local)
                    })
                    .or_else(|| {
                        window_snapshot
                            .hit_test(point, &self.display, exclude_pid)
                            .map(|target| target.local_bounds)
                    });
            }
            CapturePhase::DraggingNew {
                origin,
                mut crossed_threshold,
            } => {
                if !crossed_threshold
                    && ((point.x - origin.x).abs() >= DRAG_THRESHOLD
                        || (point.y - origin.y).abs() >= DRAG_THRESHOLD)
                {
                    crossed_threshold = true;
                    self.phase = CapturePhase::DraggingNew {
                        origin,
                        crossed_threshold,
                    };
                }
                if crossed_threshold {
                    self.selection = Some(SelectionRect::from_drag(origin, point, display_size));
                }
            }
            CapturePhase::MovingSelection {
                start_pointer,
                initial_selection,
            } => {
                let dx = point.x - start_pointer.x;
                let dy = point.y - start_pointer.y;
                self.selection = Some(initial_selection.moved_by(dx, dy, display_size));
            }
            CapturePhase::ResizingSelection { handle } => {
                if let Some(sel) = self.selection {
                    self.selection = Some(sel.resized_by(handle, point, display_size));
                }
            }
            CapturePhase::Selected => {}
        }
    }

    /// Handles primary mouse button press in display-local logical coordinates.
    pub fn on_pointer_down(&mut self, point: LogicalPoint) {
        self.cursor = point;
        match self.phase {
            CapturePhase::HoverSnap => {
                self.phase = CapturePhase::DraggingNew {
                    origin: point,
                    crossed_threshold: false,
                };
            }
            CapturePhase::Selected => {
                if let Some(sel) = self.selection {
                    match sel.hit_test(point, HANDLE_HIT_RADIUS) {
                        SelectionHit::Handle(handle) => {
                            self.phase = CapturePhase::ResizingSelection { handle };
                        }
                        SelectionHit::Interior => {
                            self.phase = CapturePhase::MovingSelection {
                                start_pointer: point,
                                initial_selection: sel,
                            };
                        }
                        SelectionHit::Outside => {
                            // Clicking outside starts a fresh freeform selection.
                            self.selection = None;
                            self.phase = CapturePhase::DraggingNew {
                                origin: point,
                                crossed_threshold: false,
                            };
                        }
                    }
                }
            }
            CapturePhase::DraggingNew { .. }
            | CapturePhase::MovingSelection { .. }
            | CapturePhase::ResizingSelection { .. } => {}
        }
    }

    /// Handles primary mouse button release in display-local logical coordinates.
    pub fn on_pointer_up(&mut self, point: LogicalPoint) {
        self.cursor = point;
        let display_size = LogicalSize::new(self.display.bounds.width, self.display.bounds.height);

        match self.phase {
            CapturePhase::DraggingNew {
                origin,
                crossed_threshold,
            } => {
                if crossed_threshold {
                    let sel = SelectionRect::from_drag(origin, point, display_size);
                    if !sel.rect().is_empty() {
                        self.selection = Some(sel);
                        self.phase = CapturePhase::Selected;
                    } else {
                        self.selection = None;
                        self.phase = CapturePhase::HoverSnap;
                    }
                } else if let Some(snap) = self.hovered_snap {
                    // Single click without dragging locks in the Smart Snap target.
                    self.selection = Some(SelectionRect::from_rect_clamped(snap, display_size));
                    self.phase = CapturePhase::Selected;
                } else {
                    self.phase = CapturePhase::HoverSnap;
                }
            }
            CapturePhase::MovingSelection { .. } | CapturePhase::ResizingSelection { .. } => {
                self.phase = CapturePhase::Selected;
            }
            CapturePhase::HoverSnap | CapturePhase::Selected => {}
        }
    }

    /// Resets an active selection back to [`CapturePhase::HoverSnap`].
    pub fn clear_selection(&mut self) {
        self.selection = None;
        self.phase = CapturePhase::HoverSnap;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::window::WindowInfo;

    fn sample_display() -> DisplayInfo {
        DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
            scale_factor: 2.0,
            is_primary: true,
        }
    }

    fn sample_snapshot() -> WindowSnapshot {
        WindowSnapshot::new(vec![WindowInfo {
            id: 42,
            owner_pid: 123,
            owner_name: "Finder".to_string(),
            title: "Desktop".to_string(),
            bounds: LogicalRect::new(100.0, 80.0, 600.0, 400.0),
            layer: 0,
            is_on_screen: true,
        }])
    }

    #[test]
    fn single_click_locks_smart_snap_target() {
        let mut session = CaptureSessionState::new(sample_display());
        let snapshot = sample_snapshot();

        session.on_pointer_move(LogicalPoint::new(200.0, 200.0), &snapshot, None, None);
        assert_eq!(
            session.hovered_snap(),
            Some(LogicalRect::new(100.0, 80.0, 600.0, 400.0))
        );

        session.on_pointer_down(LogicalPoint::new(200.0, 200.0));
        session.on_pointer_up(LogicalPoint::new(201.0, 201.0));

        assert_eq!(session.phase(), CapturePhase::Selected);
        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(100.0, 80.0, 600.0, 400.0))
        );
        assert_eq!(
            session.selection_physical_rect(),
            Some(PhysicalRect::new(200, 160, 1200, 800))
        );
    }

    #[test]
    fn drag_beyond_threshold_creates_freeform_selection_and_resizes() {
        let mut session = CaptureSessionState::new(sample_display());
        let snapshot = sample_snapshot();

        session.on_pointer_down(LogicalPoint::new(50.0, 50.0));
        session.on_pointer_move(LogicalPoint::new(250.0, 150.0), &snapshot, None, None);
        session.on_pointer_up(LogicalPoint::new(250.0, 150.0));

        assert_eq!(session.phase(), CapturePhase::Selected);
        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(50.0, 50.0, 200.0, 100.0))
        );

        // Drag bottom-right handle to (300, 200)
        session.on_pointer_down(LogicalPoint::new(250.0, 150.0));
        session.on_pointer_move(LogicalPoint::new(300.0, 200.0), &snapshot, None, None);
        session.on_pointer_up(LogicalPoint::new(300.0, 200.0));

        assert_eq!(
            session.selection().map(|s| s.rect()),
            Some(LogicalRect::new(50.0, 50.0, 250.0, 150.0))
        );
    }

    #[test]
    fn capture_delay_helpers() {
        assert_eq!(CaptureDelay::all().len(), 3);
        assert_eq!(CaptureDelay::None.seconds(), 0);
        assert_eq!(CaptureDelay::Secs3.seconds(), 3);
        assert_eq!(CaptureDelay::Secs5.seconds(), 5);
        assert_eq!(CaptureDelay::Secs3.label(), "3s");
        assert_eq!(CaptureDelay::from_id("5s"), Some(CaptureDelay::Secs5));
        assert_eq!(CaptureDelay::from_id("0"), Some(CaptureDelay::None));
        assert_eq!(CaptureDelay::from_id("invalid"), None);
    }

    #[test]
    fn clamp_selection_to_display_clips_and_rejects_offscreen_or_invalid() {
        let display = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);

        // Fully inside stays unchanged.
        assert_eq!(
            clamp_selection_to_display(LogicalRect::new(100.0, 80.0, 300.0, 200.0), display),
            Some(LogicalRect::new(100.0, 80.0, 300.0, 200.0))
        );
        // Partially extending outside is clipped cleanly.
        assert_eq!(
            clamp_selection_to_display(LogicalRect::new(1200.0, -20.0, 400.0, 200.0), display),
            Some(LogicalRect::new(1200.0, 0.0, 240.0, 180.0))
        );
        // Completely off-screen returns None.
        assert_eq!(
            clamp_selection_to_display(LogicalRect::new(1600.0, 100.0, 200.0, 200.0), display),
            None
        );
        // Degenerate or non-finite returns None.
        assert_eq!(
            clamp_selection_to_display(LogicalRect::new(f64::NAN, 10.0, 100.0, 100.0), display),
            None
        );
        assert_eq!(
            clamp_selection_to_display(LogicalRect::new(10.0, 10.0, 0.5, 100.0), display),
            None
        );
    }

    #[test]
    fn keyboard_nudge_and_resize_keep_selection_inside_display() {
        let mut session = CaptureSessionState::new(sample_display());
        session.phase = CapturePhase::Selected;
        session.selection = Some(SelectionRect::from_rect_clamped(
            LogicalRect::new(100.0, 80.0, 200.0, 120.0),
            LogicalSize::new(1440.0, 900.0),
        ));

        assert!(session.nudge_selection(10.0, -5.0));
        assert_eq!(
            session.selection().map(|sel| sel.rect()),
            Some(LogicalRect::new(110.0, 75.0, 200.0, 120.0))
        );

        assert!(session.resize_selection_by(20.0, 10.0));
        assert_eq!(
            session.selection().map(|sel| sel.rect()),
            Some(LogicalRect::new(110.0, 75.0, 220.0, 130.0))
        );

        assert!(session.nudge_selection(10_000.0, 10_000.0));
        let moved = session.selection().expect("selection").rect();
        let display = sample_display();
        assert!(moved.max_x() <= display.bounds.width);
        assert!(moved.max_y() <= display.bounds.height);
    }

    #[test]
    fn recent_capture_list_deduplicates_and_caps_at_max() {
        let mut list = RecentCaptureList::new();
        assert!(list.is_empty());

        for i in 0..12u64 {
            list.push(RecentCapture {
                path: format!("/tmp/shot-{i}.png"),
                kind: RecentCaptureKind::Screenshot,
                timestamp_unix_secs: 1_700_000_000 + i,
                width: 800,
                height: 600,
            });
        }
        assert_eq!(list.len(), MAX_RECENT_CAPTURES);
        assert_eq!(list.items()[0].path, "/tmp/shot-11.png");
        assert_eq!(list.items()[9].path, "/tmp/shot-2.png");

        // Pushing an existing path moves it to the front without growing length.
        list.push(RecentCapture {
            path: "/tmp/shot-5.png".to_string(),
            kind: RecentCaptureKind::Recording,
            timestamp_unix_secs: 1_700_000_100,
            width: 1920,
            height: 1080,
        });
        assert_eq!(list.len(), MAX_RECENT_CAPTURES);
        assert_eq!(list.items()[0].path, "/tmp/shot-5.png");
        assert_eq!(list.items()[0].kind, RecentCaptureKind::Recording);

        assert!(list.remove_by_path("/tmp/shot-5.png"));
        assert!(!list.remove_by_path("/tmp/missing.png"));
        assert_eq!(list.len(), MAX_RECENT_CAPTURES - 1);

        list.clear();
        assert!(list.is_empty());
    }
}
