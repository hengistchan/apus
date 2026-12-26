//! Pure-Rust OCR text-box projection, hit-testing, marquee selection, and
//! reading-order text merging.

use crate::coords::{LogicalPoint, LogicalRect};

/// A recognized text block in top-left normalized `[0.0, 1.0]` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedTextBlock {
    /// Recognized text content.
    pub text: String,
    /// Bounding rectangle in `[0.0, 1.0]` relative to the cropped image
    /// (top-left origin, Y downward).
    pub normalized_bounds: LogicalRect,
    /// Recognition confidence score in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// A recognized barcode or QR code in top-left normalized `[0.0, 1.0]` coordinates.
#[derive(Debug, Clone, PartialEq)]
pub struct DetectedBarcode {
    /// Decoded string payload (e.g. URL, plain text, or identifier).
    pub payload: String,
    /// Symbology identifier (e.g. `"QR"`, `"EAN-13"`, `"Code 128"`).
    pub kind: String,
    /// Bounding rectangle in `[0.0, 1.0]` relative to the cropped image
    /// (top-left origin, Y downward).
    pub normalized_bounds: LogicalRect,
}

impl DetectedBarcode {
    /// Returns `true` only when `payload` is a canonical, safe `https://` URL
    /// accepted by `apus_platform::open_url_in_browser`.
    ///
    /// Delegates to [`is_safe_https_url`], rejecting non-HTTPS schemes,
    /// uppercase schemes, whitespace, control/bidi/zero-width characters,
    /// backslashes, userinfo (`@`), and malformed host authorities.
    #[must_use]
    pub fn is_url(&self) -> bool {
        is_safe_https_url(&self.payload)
    }

    /// Projects [`Self::normalized_bounds`] onto `container` in logical coordinates.
    #[must_use]
    pub fn projected_bounds(&self, container: LogicalRect) -> LogicalRect {
        project_normalized_rect(self.normalized_bounds, container)
    }
}

/// Returns `true` when `ch` is a Unicode zero-width, bidirectional override/isolate,
/// BOM, or invisible formatting character.
fn is_bidi_or_format_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// Validates that `url` is a canonical, safe `https://` URL with a well-formed
/// host authority.
///
/// Rejects:
/// - non-`https://` or non-lowercase schemes (e.g. `http://`, `HTTPS://`, `javascript:`, `file:`)
/// - any leading, trailing, or embedded whitespace
/// - control characters, Unicode bidi/zero-width/format characters, and backslashes (`\`)
/// - authority userinfo (`@`, e.g. `https://trusted.com@evil.com`)
/// - empty hosts, `:port`-only hosts, leading/trailing dots, empty labels (`..`),
///   or invalid host/port syntax
#[must_use]
pub fn is_safe_https_url(url: &str) -> bool {
    if url.is_empty()
        || url.chars().any(|ch| {
            ch.is_control() || ch.is_whitespace() || is_bidi_or_format_char(ch) || ch == '\\'
        })
    {
        return false;
    }

    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return false;
        };
        if ipv6.parse::<std::net::Ipv6Addr>().is_err() {
            return false;
        }
        return match tail.strip_prefix(':') {
            Some(port) => is_valid_port(port),
            None => tail.is_empty(),
        };
    }

    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port
        && !is_valid_port(p)
    {
        return false;
    }

    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

fn is_valid_port(port: &str) -> bool {
    !port.is_empty()
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
}

/// A projected OCR text box ready for overlay hit-testing and rendering.
#[derive(Debug, Clone, PartialEq)]
pub struct OcrTextBox {
    /// Recognized text content.
    pub text: String,
    /// Original top-left normalized `[0.0, 1.0]` bounds (preserved for re-projection on zoom).
    pub normalized_bounds: LogicalRect,
    /// Projected bounds in logical display/window coordinates.
    pub bounds: LogicalRect,
    /// Recognition confidence score in `[0.0, 1.0]`.
    pub confidence: f32,
}

/// Converts a bottom-left normalized `[0.0, 1.0]` bounding box (such as Apple
/// Vision's `VNRecognizedTextObservation.boundingBox`) into Apus's top-left
/// normalized `[0.0, 1.0]` coordinate space.
#[must_use]
pub fn vision_normalized_to_top_left(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
    let finite_or_zero = |v: f64| if v.is_finite() { v } else { 0.0 };
    let left = finite_or_zero(x).clamp(0.0, 1.0);
    let w = finite_or_zero(width).clamp(0.0, 1.0 - left);
    let bottom = finite_or_zero(y).clamp(0.0, 1.0);
    let h = finite_or_zero(height).clamp(0.0, 1.0 - bottom);
    let top = (1.0 - (bottom + h)).clamp(0.0, 1.0);
    LogicalRect::new(left, top, w, h)
}

/// Projects a top-left normalized `[0.0, 1.0]` rectangle onto `container` in
/// logical coordinates.
#[must_use]
pub fn project_normalized_rect(normalized: LogicalRect, container: LogicalRect) -> LogicalRect {
    LogicalRect::new(
        container.x + normalized.x * container.width,
        container.y + normalized.y * container.height,
        normalized.width * container.width,
        normalized.height * container.height,
    )
}

const OCR_DRAG_THRESHOLD_PX: f64 = 4.0;

/// Interactive state for an in-selection or Smart Pin OCR text overlay.
#[derive(Debug, Clone, Default)]
pub struct OcrLayerState {
    boxes: Vec<OcrTextBox>,
    selected: Vec<bool>,
    hovered: Option<usize>,
    drag_origin: Option<LogicalPoint>,
    marquee: Option<LogicalRect>,
}

impl OcrLayerState {
    /// Builds an [`OcrLayerState`] from normalized text blocks, sorting them
    /// into natural top-to-bottom, left-to-right reading order and projecting
    /// their bounds into `container`.
    #[must_use]
    pub fn from_blocks(blocks: &[NormalizedTextBlock], container: LogicalRect) -> Self {
        let mut boxes: Vec<OcrTextBox> = blocks
            .iter()
            .filter(|b| !b.text.trim().is_empty())
            .map(|b| OcrTextBox {
                text: b.text.clone(),
                normalized_bounds: b.normalized_bounds,
                bounds: project_normalized_rect(b.normalized_bounds, container),
                confidence: b.confidence,
            })
            .collect();

        sort_reading_order(&mut boxes);
        let selected = vec![false; boxes.len()];
        Self {
            boxes,
            selected,
            hovered: None,
            drag_origin: None,
            marquee: None,
        }
    }

    /// Re-projects all text boxes onto a new `container` (e.g. after zooming a
    /// Smart Pin or adjusting selection bounds).
    pub fn reproject(&mut self, container: LogicalRect) {
        for item in &mut self.boxes {
            item.bounds = project_normalized_rect(item.normalized_bounds, container);
        }
    }

    /// Returns all projected OCR text boxes in reading order.
    #[must_use]
    pub fn boxes(&self) -> &[OcrTextBox] {
        &self.boxes
    }

    /// Returns `true` if no text boxes were recognized.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.boxes.is_empty()
    }

    /// Returns the number of recognized text boxes.
    #[must_use]
    pub fn len(&self) -> usize {
        self.boxes.len()
    }

    /// Returns `true` if the text box at `index` is currently selected.
    #[must_use]
    pub fn is_selected(&self, index: usize) -> bool {
        self.selected.get(index).copied().unwrap_or(false)
    }

    /// Returns `true` if at least one text box is selected.
    #[must_use]
    pub fn has_selection(&self) -> bool {
        self.selected.iter().any(|&s| s)
    }

    /// Returns the count of currently selected text boxes.
    #[must_use]
    pub fn selected_count(&self) -> usize {
        self.selected.iter().filter(|&&s| s).count()
    }

    /// Returns the index of the text box containing `point`, if any.
    #[must_use]
    pub fn hit_test(&self, point: LogicalPoint) -> Option<usize> {
        self.boxes
            .iter()
            .position(|b| b.bounds.contains_point(point))
    }

    /// Toggles selection state of the text box at `index`.
    pub fn toggle_box(&mut self, index: usize) {
        if let Some(slot) = self.selected.get_mut(index) {
            *slot = !*slot;
        }
    }

    /// Selects only the text box at `index`, clearing all other selections.
    pub fn select_only(&mut self, index: usize) {
        for (i, slot) in self.selected.iter_mut().enumerate() {
            *slot = i == index;
        }
    }

    /// Selects every recognized text box.
    pub fn select_all(&mut self) {
        self.selected.fill(true);
    }

    /// Returns the index of the currently hovered text box, if any.
    #[must_use]
    pub const fn hovered_index(&self) -> Option<usize> {
        self.hovered
    }

    /// Returns `true` if a pointer drag interaction is currently in progress.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.drag_origin.is_some()
    }

    /// Begins a pointer interaction (click or marquee drag) at `point`.
    pub fn on_pointer_down(&mut self, point: LogicalPoint) {
        self.drag_origin = Some(point);
        self.hovered = self.hit_test(point);
    }

    /// Updates hover state or active marquee selection as the pointer moves.
    /// Returns `true` if visual state changed and a repaint is needed.
    pub fn on_pointer_move(&mut self, point: LogicalPoint) -> bool {
        if let Some(origin) = self.drag_origin {
            let dist = ((point.x - origin.x).powi(2) + (point.y - origin.y).powi(2)).sqrt();
            if dist >= OCR_DRAG_THRESHOLD_PX {
                self.update_marquee(LogicalRect::from_points(origin, point));
                return true;
            }
            return false;
        }
        let next_hover = self.hit_test(point);
        if next_hover != self.hovered {
            self.hovered = next_hover;
            return true;
        }
        false
    }

    /// Completes a pointer interaction at `point` (either committing a marquee
    /// drag or toggling the clicked text box). Returns `true` if an active
    /// pointer interaction was consumed.
    pub fn on_pointer_up(&mut self, point: LogicalPoint) -> bool {
        let Some(origin) = self.drag_origin.take() else {
            return false;
        };
        let dist = ((point.x - origin.x).powi(2) + (point.y - origin.y).powi(2)).sqrt();
        if dist >= OCR_DRAG_THRESHOLD_PX {
            self.finish_marquee();
        } else if let Some(idx) = self.hit_test(point) {
            self.finish_marquee();
            self.toggle_box(idx);
        } else {
            self.clear_selection();
        }
        self.hovered = self.hit_test(point);
        true
    }

    /// Clears all selected text boxes and any active marquee rectangle.
    pub fn clear_selection(&mut self) {
        self.selected.fill(false);
        self.drag_origin = None;
        self.marquee = None;
    }

    /// Updates the drag-selection marquee and selects every box intersecting it.
    pub fn update_marquee(&mut self, rect: LogicalRect) {
        self.marquee = Some(rect);
        for (i, item) in self.boxes.iter().enumerate() {
            if let Some(slot) = self.selected.get_mut(i) {
                *slot = item.bounds.intersect(&rect).is_some();
            }
        }
    }

    /// Finishes the drag-selection marquee while preserving the selected boxes.
    pub fn finish_marquee(&mut self) {
        self.marquee = None;
    }

    /// Returns the currently active marquee drag rectangle, if any.
    #[must_use]
    pub fn marquee(&self) -> Option<LogicalRect> {
        self.marquee
    }

    /// Merges the currently selected text boxes into a reading-order string.
    ///
    /// Boxes on the same visual line are separated by a single space; distinct
    /// lines are separated by `\n`.
    #[must_use]
    pub fn merged_selected_text(&self) -> String {
        let chosen: Vec<&OcrTextBox> = self
            .boxes
            .iter()
            .enumerate()
            .filter_map(|(i, item)| self.is_selected(i).then_some(item))
            .collect();
        merge_boxes_to_text(&chosen)
    }

    /// Merges all recognized text boxes into a reading-order string.
    #[must_use]
    pub fn merged_all_text(&self) -> String {
        let all: Vec<&OcrTextBox> = self.boxes.iter().collect();
        merge_boxes_to_text(&all)
    }

    /// Returns [`Self::merged_selected_text`] if any boxes are selected, or
    /// [`Self::merged_all_text`] otherwise.
    #[must_use]
    pub fn copy_text(&self) -> String {
        if self.has_selection() {
            self.merged_selected_text()
        } else {
            self.merged_all_text()
        }
    }
}

fn on_same_line(a: &LogicalRect, b: &LogicalRect) -> bool {
    let min_h = a.height.min(b.height).max(1e-6);
    let overlap_top = a.y.max(b.y);
    let overlap_bottom = a.max_y().min(b.max_y());
    let overlap = (overlap_bottom - overlap_top).max(0.0);
    if overlap >= min_h * 0.45 {
        return true;
    }
    let center_a = a.y + a.height * 0.5;
    let center_b = b.y + b.height * 0.5;
    (center_a - center_b).abs() <= min_h * 0.5
}

fn sort_reading_order(boxes: &mut [OcrTextBox]) {
    if boxes.len() <= 1 {
        return;
    }
    // First sort roughly by top edge so line grouping is deterministic.
    boxes.sort_by(|a, b| {
        a.normalized_bounds
            .y
            .total_cmp(&b.normalized_bounds.y)
            .then_with(|| a.normalized_bounds.x.total_cmp(&b.normalized_bounds.x))
    });

    // Group into horizontal line bands and sort each line left-to-right.
    let mut lines: Vec<Vec<OcrTextBox>> = Vec::new();
    for item in boxes.iter().cloned() {
        if let Some(line) = lines.iter_mut().find(|line| {
            line.first().is_some_and(|first| {
                on_same_line(&first.normalized_bounds, &item.normalized_bounds)
            })
        }) {
            line.push(item);
        } else {
            lines.push(vec![item]);
        }
    }

    for line in &mut lines {
        line.sort_by(|a, b| a.normalized_bounds.x.total_cmp(&b.normalized_bounds.x));
    }
    lines.sort_by(|a, b| {
        let ay = a.first().map_or(0.0, |i| i.normalized_bounds.y);
        let by = b.first().map_or(0.0, |i| i.normalized_bounds.y);
        ay.total_cmp(&by)
    });

    let mut idx = 0;
    for line in lines {
        for item in line {
            boxes[idx] = item;
            idx += 1;
        }
    }
}

fn merge_boxes_to_text(boxes: &[&OcrTextBox]) -> String {
    let mut out = String::new();
    let mut prev_rect: Option<&LogicalRect> = None;

    for item in boxes {
        let text = item.text.trim();
        if text.is_empty() {
            continue;
        }
        if let Some(prev) = prev_rect {
            if on_same_line(prev, &item.normalized_bounds) {
                out.push(' ');
            } else {
                out.push('\n');
            }
        }
        out.push_str(text);
        prev_rect = Some(&item.normalized_bounds);
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vision_bottom_left_converts_to_top_left_normalized() {
        // Vision box near top of image: y=0.8, h=0.1 -> top-left y=0.1, h=0.1.
        let rect = vision_normalized_to_top_left(0.25, 0.8, 0.5, 0.1);
        assert!((rect.x - 0.25).abs() < 1e-9);
        assert!((rect.y - 0.1).abs() < 1e-9);
        assert!((rect.width - 0.5).abs() < 1e-9);
        assert!((rect.height - 0.1).abs() < 1e-9);
    }

    #[test]
    fn projects_normalized_bounds_onto_selection_rect() {
        let container = LogicalRect::new(100.0, 200.0, 400.0, 200.0);
        let norm = LogicalRect::new(0.1, 0.25, 0.5, 0.2);
        let projected = project_normalized_rect(norm, container);
        assert!((projected.x - 140.0).abs() < 1e-9);
        assert!((projected.y - 250.0).abs() < 1e-9);
        assert!((projected.width - 200.0).abs() < 1e-9);
        assert!((projected.height - 40.0).abs() < 1e-9);
    }

    #[test]
    fn reading_order_and_line_merging() {
        let blocks = vec![
            NormalizedTextBlock {
                text: "World".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.10, 0.3, 0.1),
                confidence: 0.99,
            },
            NormalizedTextBlock {
                text: "Second line".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.40, 0.6, 0.1),
                confidence: 0.95,
            },
            NormalizedTextBlock {
                text: "Hello".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.11, 0.3, 0.1),
                confidence: 0.98,
            },
        ];

        let container = LogicalRect::new(0.0, 0.0, 200.0, 100.0);
        let state = OcrLayerState::from_blocks(&blocks, container);
        assert_eq!(state.len(), 3);
        assert_eq!(state.merged_all_text(), "Hello World\nSecond line");
        assert_eq!(state.copy_text(), "Hello World\nSecond line");
    }

    #[test]
    fn hit_test_toggle_and_marquee_selection() {
        let blocks = vec![
            NormalizedTextBlock {
                text: "Alpha".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 0.4, 0.2),
                confidence: 1.0,
            },
            NormalizedTextBlock {
                text: "Beta".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.5, 0.4, 0.2),
                confidence: 1.0,
            },
        ];

        let container = LogicalRect::new(10.0, 20.0, 100.0, 100.0);
        let mut state = OcrLayerState::from_blocks(&blocks, container);

        let hit = state.hit_test(LogicalPoint::new(20.0, 30.0));
        assert_eq!(hit, Some(0));
        state.toggle_box(0);
        assert_eq!(state.selected_count(), 1);
        assert_eq!(state.copy_text(), "Alpha");

        // Marquee intersecting only the second box.
        state.update_marquee(LogicalRect::new(5.0, 65.0, 80.0, 30.0));
        state.finish_marquee();
        assert_eq!(state.selected_count(), 1);
        assert_eq!(state.copy_text(), "Beta");

        // Reprojecting on 2x zoom scales box bounds cleanly.
        state.reproject(LogicalRect::new(0.0, 0.0, 200.0, 200.0));
        assert!((state.boxes()[1].bounds.y - 100.0).abs() < 1e-9);
    }

    #[test]
    fn pointer_hover_click_and_marquee_lifecycle() {
        let blocks = vec![
            NormalizedTextBlock {
                text: "First".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.0, 0.5, 0.3),
                confidence: 1.0,
            },
            NormalizedTextBlock {
                text: "Second".to_string(),
                normalized_bounds: LogicalRect::new(0.0, 0.6, 0.5, 0.3),
                confidence: 1.0,
            },
        ];
        let mut state =
            OcrLayerState::from_blocks(&blocks, LogicalRect::new(0.0, 0.0, 100.0, 100.0));

        // Hover enters first box.
        assert!(state.on_pointer_move(LogicalPoint::new(10.0, 10.0)));
        assert_eq!(state.hovered_index(), Some(0));
        // Hover staying in same box returns false (no redundant repaint).
        assert!(!state.on_pointer_move(LogicalPoint::new(15.0, 15.0)));

        // Click toggles first box.
        state.on_pointer_down(LogicalPoint::new(15.0, 15.0));
        assert!(state.on_pointer_up(LogicalPoint::new(15.0, 15.0)));
        assert_eq!(state.copy_text(), "First");

        // Drag marquee selects second box.
        state.on_pointer_down(LogicalPoint::new(0.0, 55.0));
        assert!(state.on_pointer_move(LogicalPoint::new(60.0, 95.0)));
        assert!(state.marquee().is_some());
        assert!(state.on_pointer_up(LogicalPoint::new(60.0, 95.0)));
        assert!(state.marquee().is_none());
        assert_eq!(state.copy_text(), "Second");
    }

    #[test]
    fn vision_normalized_to_top_left_guards_non_finite_values() {
        let r_nan = vision_normalized_to_top_left(f64::NAN, f64::NAN, f64::NAN, f64::NAN);
        assert_eq!(r_nan, LogicalRect::new(0.0, 1.0, 0.0, 0.0));

        let r_inf = vision_normalized_to_top_left(
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
        );
        assert_eq!(r_inf, LogicalRect::new(0.0, 1.0, 0.0, 0.0));

        let r_mixed = vision_normalized_to_top_left(0.2, f64::NAN, 0.5, 0.25);
        assert!((r_mixed.x - 0.2).abs() < 1e-9);
        assert!((r_mixed.y - 0.75).abs() < 1e-9);
        assert!((r_mixed.width - 0.5).abs() < 1e-9);
        assert!((r_mixed.height - 0.25).abs() < 1e-9);
    }

    #[test]
    fn detected_barcode_is_url_allows_only_canonical_safe_https() {
        let make = |payload: &str| DetectedBarcode {
            payload: payload.to_string(),
            kind: "QR".to_string(),
            normalized_bounds: LogicalRect::new(0.1, 0.2, 0.3, 0.4),
        };

        assert!(make("https://example.com").is_url());
        assert!(make("https://example.com/ok").is_url());
        assert!(make("https://Apus.dev:8443/docs?a=1#frag").is_url());
        assert!(make("https://[::1]:8443/ok").is_url());

        // Non-HTTPS, uppercase scheme, and dangerous schemes.
        assert!(!make("http://example.com/path?a=1#frag").is_url());
        assert!(!make("HTTPS://Apus.dev/docs").is_url());
        assert!(!make("  https://example.com  ").is_url());
        assert!(!make("javascript:alert(1)").is_url());
        assert!(!make("data:text/html,<script>alert(1)</script>").is_url());
        assert!(!make("file:///etc/passwd").is_url());
        assert!(!make("ftp://example.com").is_url());

        // Authority, userinfo, backslash, control, bidi, and zero-width bypasses.
        assert!(!make("https://").is_url());
        assert!(!make("https:///path").is_url());
        assert!(!make("https://:80").is_url());
        assert!(!make("https://example.com:").is_url());
        assert!(!make("https://example.com:0").is_url());
        assert!(!make("https://example.com:99999").is_url());
        assert!(!make("https://example.com:80:80").is_url());
        assert!(!make("https://.example.com").is_url());
        assert!(!make("https://example.com.").is_url());
        assert!(!make("https://a..b.com").is_url());
        assert!(!make("https://-bad.example.com").is_url());
        assert!(!make("https://bad-.example.com").is_url());
        assert!(!make("https://trusted.com@evil.com").is_url());
        assert!(!make("https://trusted.com%40evil.com").is_url());
        assert!(!make("https://\\evil.com").is_url());
        assert!(!make("https://example.com\\path").is_url());
        assert!(!make("https://example.com\0evil").is_url());
        assert!(!make("https://example.com\nevil").is_url());
        assert!(!make("https://example.com/has space").is_url());
        assert!(!make("https://example.com/\u{202e}gnp").is_url());
        assert!(!make("https://example.com/\u{200b}path").is_url());
        assert!(!make("https://[]/ok").is_url());
        assert!(!make("https://[::1").is_url());
        assert!(!make("https://[:::]").is_url());
        assert!(!make("https://[::1::2]").is_url());
        assert!(!make("https://[12345::1]").is_url());
        assert!(!make("https://[1:2:3:4:5:6:7:8:9]/").is_url());
        assert!(!make("plain text").is_url());

        let projected = make("https://example.com")
            .projected_bounds(LogicalRect::new(100.0, 200.0, 200.0, 100.0));
        assert!((projected.x - 120.0).abs() < 1e-9);
        assert!((projected.y - 220.0).abs() < 1e-9);
        assert!((projected.width - 60.0).abs() < 1e-9);
        assert!((projected.height - 40.0).abs() < 1e-9);
    }
}
