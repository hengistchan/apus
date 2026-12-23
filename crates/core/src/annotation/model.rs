//! Pure domain models for Apus vector & pixel-redaction annotations.

use crate::coords::{LogicalPoint, LogicalRect};
use crate::image::RgbaColor;

/// Active inline annotation tool in the capture overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AnnotationTool {
    /// No annotation tool active (selection move/resize mode).
    #[default]
    Select,
    /// Outlined or filled rectangle annotation.
    Rectangle,
    /// Outlined or filled ellipse annotation.
    Ellipse,
    /// Straight line annotation.
    Line,
    /// Directional arrow annotation.
    Arrow,
    /// Freehand pen stroke.
    Pen,
    /// Semi-transparent non-accumulating highlighter stroke.
    Highlighter,
    /// Pixelated mosaic / blur redaction block.
    Mosaic,
    /// Auto-incrementing numbered step badge (with optional drag leader arrow).
    Numbered,
    /// Inline editable text annotation.
    Text,
    /// Spotlight cutout region that dims the surrounding selection.
    Spotlight,
}

/// Fill style for closed geometric shapes (`Rectangle`, `Ellipse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShapeFillMode {
    /// Stroke outline only.
    #[default]
    None,
    /// Semi-transparent interior fill plus solid outline.
    Translucent,
    /// Solid opaque fill.
    Solid,
}

impl ShapeFillMode {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Translucent => "translucent",
            Self::Solid => "solid",
        }
    }

    /// Parses a fill mode from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "none" => Some(Self::None),
            "translucent" => Some(Self::Translucent),
            "solid" => Some(Self::Solid),
            _ => None,
        }
    }

    /// Interior fill alpha (`0..=255`).
    #[must_use]
    pub const fn fill_alpha(self) -> u8 {
        match self {
            Self::None => 0,
            Self::Translucent => 96,
            Self::Solid => 255,
        }
    }
}

/// Returns high-contrast foreground ink (pure white or deep charcoal) for text
/// or symbols rendered on top of `bg`.
#[must_use]
pub fn contrasting_ink(bg: RgbaColor) -> RgbaColor {
    let luma = 0.299 * f64::from(bg.r) + 0.587 * f64::from(bg.g) + 0.114 * f64::from(bg.b);
    if luma >= 165.0 {
        RgbaColor::new(24, 24, 27, 255)
    } else {
        RgbaColor::new(255, 255, 255, 255)
    }
}

/// Visual effect applied when [`AnnotationTool::Mosaic`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicStyle {
    /// Classic pixelated mosaic blocks.
    #[default]
    Pixelate,
    /// Smooth Gaussian-style blur (WeChat / Feishu blur).
    GaussianBlur,
}

impl MosaicStyle {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Pixelate => "pixelate",
            Self::GaussianBlur => "gaussian_blur",
        }
    }

    /// Parses a mosaic style from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "pixelate" => Some(Self::Pixelate),
            "gaussian_blur" | "blur" => Some(Self::GaussianBlur),
            _ => None,
        }
    }
}

/// Drawing interaction mode when [`AnnotationTool::Mosaic`] is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MosaicDrawMode {
    /// Drag a rectangular region (box select).
    #[default]
    Area,
    /// Freehand brush stroke.
    Brush,
}

impl MosaicDrawMode {
    /// Stable machine identifier persisted in config files.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Area => "area",
            Self::Brush => "brush",
        }
    }

    /// Parses a mosaic draw mode from its persisted identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id.trim().to_ascii_lowercase().as_str() {
            "area" => Some(Self::Area),
            "brush" => Some(Self::Brush),
            _ => None,
        }
    }
}

/// Visual style applied to newly created vector annotations.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnnotationStyle {
    /// Stroke/fill color for vector tools.
    pub color: RgbaColor,
    /// Stroke thickness in logical points.
    pub stroke_width: f64,
    /// Fill mode for closed shapes (`Rectangle`, `Ellipse`).
    pub fill_mode: ShapeFillMode,
    /// Highlighter stroke width in logical points.
    pub highlighter_width: f64,
    /// Text annotation font size in logical points.
    pub font_size: f64,
    /// Active mosaic effect (pixelate blocks vs smooth Gaussian blur).
    pub mosaic_style: MosaicStyle,
    /// Active mosaic drawing mode (rectangular area vs freehand brush).
    pub mosaic_draw_mode: MosaicDrawMode,
    /// Mosaic cell size / blur strength in logical points.
    pub mosaic_block_size: u32,
    /// Freehand brush radius in logical points.
    pub brush_radius: f64,
    /// Background dim opacity (`0.15..=0.85`) outside [`AnnotationShape::Spotlight`] cutouts.
    pub spotlight_dim: f64,
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: RgbaColor::new(239, 68, 68, 255), // Crisp red (#EF4444)
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::None,
            highlighter_width: 16.0,
            font_size: 18.0,
            mosaic_style: MosaicStyle::Pixelate,
            mosaic_draw_mode: MosaicDrawMode::Area,
            mosaic_block_size: 10,
            brush_radius: 16.0,
            spotlight_dim: 0.55,
        }
    }
}

/// A committed vector annotation in display-local logical coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum AnnotationShape {
    /// Straight vector arrow from `start` to `end`.
    Arrow {
        /// Tail point in display-local logical coordinates.
        start: LogicalPoint,
        /// Tip point in display-local logical coordinates.
        end: LogicalPoint,
        /// Arrow color.
        color: RgbaColor,
        /// Shaft width in logical points.
        stroke_width: f64,
    },
    /// Straight line segment from `start` to `end`.
    Line {
        /// Start point in display-local logical coordinates.
        start: LogicalPoint,
        /// End point in display-local logical coordinates.
        end: LogicalPoint,
        /// Line color.
        color: RgbaColor,
        /// Line width in logical points.
        stroke_width: f64,
    },
    /// Axis-aligned rectangle outline or filled shape.
    Rectangle {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Border/fill color.
        color: RgbaColor,
        /// Border width in logical points.
        stroke_width: f64,
        /// Interior fill mode.
        fill_mode: ShapeFillMode,
    },
    /// Axis-aligned ellipse outline or filled shape inscribed in `rect`.
    Ellipse {
        /// Display-local bounding rectangle.
        rect: LogicalRect,
        /// Border/fill color.
        color: RgbaColor,
        /// Border width in logical points.
        stroke_width: f64,
        /// Interior fill mode.
        fill_mode: ShapeFillMode,
    },
    /// Freehand opaque pen stroke.
    Freehand {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Stroke color.
        color: RgbaColor,
        /// Stroke width in logical points.
        stroke_width: f64,
    },
    /// Semi-transparent highlighter stroke (non-accumulating within a single stroke).
    Highlighter {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Base highlighter color (rendered at translucent alpha).
        color: RgbaColor,
        /// Stroke width in logical points.
        stroke_width: f64,
    },
    /// Auto-incrementing numbered step badge, optionally pointing to `target`.
    Numbered {
        /// Center of the numbered badge in display-local logical coordinates.
        center: LogicalPoint,
        /// Optional leader-arrow tip when the user drags from the badge.
        target: Option<LogicalPoint>,
        /// Step number (`1, 2, 3...`).
        number: u32,
        /// Badge fill & leader color.
        color: RgbaColor,
        /// Badge radius in logical points.
        radius: f64,
    },
    /// Inline text annotation anchored at its top-left `position`.
    Text {
        /// Top-left anchor in display-local logical coordinates.
        position: LogicalPoint,
        /// UTF-8 text content (may contain newlines).
        text: String,
        /// Text color.
        color: RgbaColor,
        /// Font size in logical points.
        font_size: f64,
    },
    /// Pixelated mosaic block over a rectangular region.
    Mosaic {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Mosaic cell size in logical points.
        block_size: u32,
    },
    /// Freehand pixelated mosaic brush snapped to a uniform pixel grid.
    MosaicBrush {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Mosaic cell size in logical points.
        block_size: u32,
        /// Brush radius in logical points.
        radius: f64,
    },
    /// Smooth Gaussian blur over a rectangular region.
    BlurRect {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Blur kernel radius in logical points.
        blur_radius: u32,
    },
    /// Freehand smooth Gaussian blur brush stroke.
    BlurBrush {
        /// Polyline points in display-local logical coordinates.
        points: Vec<LogicalPoint>,
        /// Brush radius in logical points.
        radius: f64,
    },
    /// Rectangular spotlight cutout that keeps its interior bright while dimming the rest.
    Spotlight {
        /// Display-local logical rectangle.
        rect: LogicalRect,
        /// Background dim opacity (`0.15..=0.85`).
        dim_opacity: f64,
    },
}

/// Interactive hit target on an existing committed [`AnnotationShape`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnnotationHandle {
    /// Whole-shape body (dragging translates the entire annotation).
    Body,
    /// Start / tail endpoint (`Arrow`, `Line`) or badge center (`Numbered`).
    Start,
    /// End / tip endpoint (`Arrow`, `Line`, or `Numbered` leader tip).
    End,
}

impl AnnotationShape {
    /// Returns the corresponding [`AnnotationTool`] for this shape.
    #[must_use]
    pub const fn tool_kind(&self) -> AnnotationTool {
        match self {
            Self::Rectangle { .. } => AnnotationTool::Rectangle,
            Self::Ellipse { .. } => AnnotationTool::Ellipse,
            Self::Line { .. } => AnnotationTool::Line,
            Self::Arrow { .. } => AnnotationTool::Arrow,
            Self::Freehand { .. } => AnnotationTool::Pen,
            Self::Highlighter { .. } => AnnotationTool::Highlighter,
            Self::Numbered { .. } => AnnotationTool::Numbered,
            Self::Text { .. } => AnnotationTool::Text,
            Self::Mosaic { .. }
            | Self::MosaicBrush { .. }
            | Self::BlurRect { .. }
            | Self::BlurBrush { .. } => AnnotationTool::Mosaic,
            Self::Spotlight { .. } => AnnotationTool::Spotlight,
        }
    }

    /// Returns an axis-aligned display-local bounding box for selection chrome
    /// and coarse hit-testing.
    #[must_use]
    pub fn bounding_box(&self) -> Option<LogicalRect> {
        match self {
            Self::Arrow {
                start,
                end,
                stroke_width,
                ..
            }
            | Self::Line {
                start,
                end,
                stroke_width,
                ..
            } => {
                let pad = (*stroke_width * 0.5 + 4.0).max(5.0);
                let min_x = start.x.min(end.x) - pad;
                let min_y = start.y.min(end.y) - pad;
                let max_x = start.x.max(end.x) + pad;
                let max_y = start.y.max(end.y) + pad;
                Some(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            Self::Rectangle { rect, .. }
            | Self::Ellipse { rect, .. }
            | Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => Some(normalize_logical_rect(*rect)),
            Self::Freehand {
                points,
                stroke_width,
                ..
            }
            | Self::Highlighter {
                points,
                stroke_width,
                ..
            } => polyline_bounds(points, (*stroke_width * 0.5).max(3.0)),
            Self::MosaicBrush { points, radius, .. } | Self::BlurBrush { points, radius } => {
                polyline_bounds(points, (*radius).max(4.0))
            }
            Self::Numbered {
                center,
                target,
                radius,
                ..
            } => {
                let mut min_x = center.x - *radius;
                let mut min_y = center.y - *radius;
                let mut max_x = center.x + *radius;
                let mut max_y = center.y + *radius;
                if let Some(tip) = target {
                    min_x = min_x.min(tip.x - 4.0);
                    min_y = min_y.min(tip.y - 4.0);
                    max_x = max_x.max(tip.x + 4.0);
                    max_y = max_y.max(tip.y + 4.0);
                }
                Some(LogicalRect::new(min_x, min_y, max_x - min_x, max_y - min_y))
            }
            Self::Text {
                position,
                text,
                font_size,
                ..
            } => {
                let mut max_w = *font_size;
                let mut line_count = 0usize;
                for line in text.split('\n') {
                    line_count += 1;
                    let w: f64 = line
                        .chars()
                        .map(|ch| {
                            if ch.is_ascii() {
                                *font_size * 0.62
                            } else {
                                *font_size * 1.02
                            }
                        })
                        .sum();
                    max_w = max_w.max(w);
                }
                let lines = line_count.max(1) as f64;
                Some(LogicalRect::new(
                    position.x,
                    position.y,
                    max_w.max(20.0),
                    (lines * (*font_size) * 1.35).max(*font_size + 4.0),
                ))
            }
        }
    }

    /// Returns draggable endpoint handles (`Start` / `End`) for shapes that
    /// support endpoint repositioning (`Arrow`, `Line`, `Numbered` with leader).
    #[must_use]
    pub fn endpoint_handles(&self) -> Vec<(AnnotationHandle, LogicalPoint)> {
        match self {
            Self::Arrow { start, end, .. } | Self::Line { start, end, .. } => {
                vec![
                    (AnnotationHandle::Start, *start),
                    (AnnotationHandle::End, *end),
                ]
            }
            Self::Numbered {
                center,
                target: Some(tip),
                ..
            } => vec![
                (AnnotationHandle::Start, *center),
                (AnnotationHandle::End, *tip),
            ],
            Self::Spotlight { rect, .. } => vec![
                (AnnotationHandle::Start, LogicalPoint::new(rect.x, rect.y)),
                (
                    AnnotationHandle::End,
                    LogicalPoint::new(rect.max_x(), rect.max_y()),
                ),
            ],
            _ => Vec::new(),
        }
    }

    /// Hit-tests `pt` against this annotation within `tolerance` logical points.
    ///
    /// Endpoint handles take priority over whole-shape body hits.
    #[must_use]
    pub fn hit_test(&self, pt: LogicalPoint, tolerance: f64) -> Option<AnnotationHandle> {
        let handle_tol = tolerance.max(8.0);
        for (handle, anchor) in self.endpoint_handles() {
            if point_distance(pt, anchor) <= handle_tol {
                return Some(handle);
            }
        }

        match self {
            Self::Arrow {
                start,
                end,
                stroke_width,
                ..
            }
            | Self::Line {
                start,
                end,
                stroke_width,
                ..
            } => {
                let d = point_to_segment_distance(pt, *start, *end);
                (d <= (*stroke_width * 0.5 + tolerance).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::Rectangle {
                rect,
                stroke_width,
                fill_mode,
                ..
            } => {
                let rect = normalize_logical_rect(*rect);
                let edge_tol = (*stroke_width * 0.5 + tolerance).max(6.0);
                let expanded = LogicalRect::new(
                    rect.x - edge_tol,
                    rect.y - edge_tol,
                    rect.width + edge_tol * 2.0,
                    rect.height + edge_tol * 2.0,
                );
                if !expanded.contains_point(pt) {
                    return None;
                }
                if *fill_mode != ShapeFillMode::None {
                    return Some(AnnotationHandle::Body);
                }
                let inner_w = rect.width - edge_tol * 2.0;
                let inner_h = rect.height - edge_tol * 2.0;
                if inner_w > 0.0 && inner_h > 0.0 {
                    let inner =
                        LogicalRect::new(rect.x + edge_tol, rect.y + edge_tol, inner_w, inner_h);
                    if inner.contains_point(pt) {
                        return None;
                    }
                }
                Some(AnnotationHandle::Body)
            }
            Self::Ellipse {
                rect,
                stroke_width,
                fill_mode,
                ..
            } => {
                let rect = normalize_logical_rect(*rect);
                let rx = rect.width * 0.5;
                let ry = rect.height * 0.5;
                if rx < 0.5 || ry < 0.5 {
                    return None;
                }
                let cx = rect.x + rx;
                let cy = rect.y + ry;
                let dx = pt.x - cx;
                let dy = pt.y - cy;
                let edge_tol = (*stroke_width * 0.5 + tolerance).max(6.0);
                let outer_norm =
                    ((dx / (rx + edge_tol)).powi(2) + (dy / (ry + edge_tol)).powi(2)).sqrt();
                if outer_norm > 1.0 {
                    return None;
                }
                if *fill_mode != ShapeFillMode::None {
                    return Some(AnnotationHandle::Body);
                }
                let inner_rx = rx - edge_tol;
                let inner_ry = ry - edge_tol;
                if inner_rx > 0.5 && inner_ry > 0.5 {
                    let inner_norm = ((dx / inner_rx).powi(2) + (dy / inner_ry).powi(2)).sqrt();
                    if inner_norm < 1.0 {
                        return None;
                    }
                }
                Some(AnnotationHandle::Body)
            }
            Self::Freehand {
                points,
                stroke_width,
                ..
            }
            | Self::Highlighter {
                points,
                stroke_width,
                ..
            } => {
                if points.is_empty() {
                    return None;
                }
                let d = min_distance_to_logical_polyline(pt, points);
                (d <= (*stroke_width * 0.5 + tolerance).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::MosaicBrush { points, radius, .. } | Self::BlurBrush { points, radius } => {
                if points.is_empty() {
                    return None;
                }
                let d = min_distance_to_logical_polyline(pt, points);
                (d <= (*radius + tolerance * 0.5).max(6.0)).then_some(AnnotationHandle::Body)
            }
            Self::Numbered {
                center,
                target,
                radius,
                ..
            } => {
                if point_distance(pt, *center) <= *radius + tolerance.max(4.0) {
                    return Some(AnnotationHandle::Body);
                }
                if let Some(tip) = target
                    && point_to_segment_distance(pt, *center, *tip) <= tolerance.max(6.0)
                {
                    return Some(AnnotationHandle::Body);
                }
                None
            }
            Self::Text { .. } => {
                let b = self.bounding_box()?;
                let pad = tolerance.max(4.0);
                let hit = LogicalRect::new(
                    b.x - pad,
                    b.y - pad,
                    b.width + pad * 2.0,
                    b.height + pad * 2.0,
                );
                hit.contains_point(pt).then_some(AnnotationHandle::Body)
            }
            Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => {
                let rect = normalize_logical_rect(*rect);
                let pad = tolerance.min(4.0);
                let hit = LogicalRect::new(
                    rect.x - pad,
                    rect.y - pad,
                    rect.width + pad * 2.0,
                    rect.height + pad * 2.0,
                );
                hit.contains_point(pt).then_some(AnnotationHandle::Body)
            }
        }
    }

    /// Translates this annotation by `(dx, dy)` in display-local logical points.
    pub fn translate(&mut self, dx: f64, dy: f64) {
        match self {
            Self::Arrow { start, end, .. } | Self::Line { start, end, .. } => {
                start.x += dx;
                start.y += dy;
                end.x += dx;
                end.y += dy;
            }
            Self::Rectangle { rect, .. }
            | Self::Ellipse { rect, .. }
            | Self::Mosaic { rect, .. }
            | Self::BlurRect { rect, .. }
            | Self::Spotlight { rect, .. } => {
                rect.x += dx;
                rect.y += dy;
            }
            Self::Freehand { points, .. }
            | Self::Highlighter { points, .. }
            | Self::MosaicBrush { points, .. }
            | Self::BlurBrush { points, .. } => {
                for p in points {
                    p.x += dx;
                    p.y += dy;
                }
            }
            Self::Numbered { center, target, .. } => {
                center.x += dx;
                center.y += dy;
                if let Some(tip) = target {
                    tip.x += dx;
                    tip.y += dy;
                }
            }
            Self::Text { position, .. } => {
                position.x += dx;
                position.y += dy;
            }
        }
    }

    /// Repositions a single endpoint handle (`Start` or `End`) to `pt`.
    pub fn set_endpoint(&mut self, handle: AnnotationHandle, pt: LogicalPoint) -> bool {
        match (self, handle) {
            (Self::Arrow { start, .. } | Self::Line { start, .. }, AnnotationHandle::Start) => {
                *start = pt;
                true
            }
            (Self::Arrow { end, .. } | Self::Line { end, .. }, AnnotationHandle::End) => {
                *end = pt;
                true
            }
            (Self::Numbered { center, .. }, AnnotationHandle::Start) => {
                *center = pt;
                true
            }
            (Self::Numbered { target, .. }, AnnotationHandle::End) => {
                *target = Some(pt);
                true
            }
            (Self::Spotlight { rect, .. }, AnnotationHandle::Start) => {
                let br = LogicalPoint::new(rect.max_x(), rect.max_y());
                let next = LogicalRect::from_points(pt, br);
                if next.width >= 4.0 && next.height >= 4.0 {
                    *rect = next;
                    true
                } else {
                    false
                }
            }
            (Self::Spotlight { rect, .. }, AnnotationHandle::End) => {
                let tl = LogicalPoint::new(rect.x, rect.y);
                let next = LogicalRect::from_points(tl, pt);
                if next.width >= 4.0 && next.height >= 4.0 {
                    *rect = next;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    /// Updates this annotation's color, returning `true` if applicable.
    pub fn set_color(&mut self, new_color: RgbaColor) -> bool {
        match self {
            Self::Arrow { color, .. }
            | Self::Line { color, .. }
            | Self::Rectangle { color, .. }
            | Self::Ellipse { color, .. }
            | Self::Freehand { color, .. }
            | Self::Highlighter { color, .. }
            | Self::Numbered { color, .. }
            | Self::Text { color, .. } => {
                *color = new_color;
                true
            }
            Self::Mosaic { .. }
            | Self::MosaicBrush { .. }
            | Self::BlurRect { .. }
            | Self::BlurBrush { .. }
            | Self::Spotlight { .. } => false,
        }
    }

    /// Updates this annotation's stroke width (or numbered badge radius), returning `true` if applicable.
    pub fn set_stroke_width(&mut self, width: f64) -> bool {
        match self {
            Self::Arrow { stroke_width, .. }
            | Self::Line { stroke_width, .. }
            | Self::Rectangle { stroke_width, .. }
            | Self::Ellipse { stroke_width, .. }
            | Self::Freehand { stroke_width, .. } => {
                *stroke_width = width;
                true
            }
            Self::Numbered { radius, .. } => {
                *radius = if width < 2.5 {
                    11.0
                } else if width < 4.5 {
                    13.0
                } else {
                    16.0
                };
                true
            }
            _ => false,
        }
    }

    /// Updates a highlighter's stroke width, returning `true` if applicable.
    pub fn set_highlighter_width(&mut self, width: f64) -> bool {
        if let Self::Highlighter { stroke_width, .. } = self {
            *stroke_width = width;
            true
        } else {
            false
        }
    }

    /// Updates a text annotation's font size, returning `true` if applicable.
    pub fn set_font_size(&mut self, size: f64) -> bool {
        if let Self::Text { font_size, .. } = self {
            *font_size = size;
            true
        } else {
            false
        }
    }

    /// Updates a closed shape's fill mode, returning `true` if applicable.
    pub fn set_fill_mode(&mut self, mode: ShapeFillMode) -> bool {
        match self {
            Self::Rectangle { fill_mode, .. } | Self::Ellipse { fill_mode, .. } => {
                *fill_mode = mode;
                true
            }
            _ => false,
        }
    }

    /// Updates a spotlight annotation's background dim opacity, returning `true` if applicable.
    pub fn set_spotlight_dim(&mut self, dim: f64) -> bool {
        if let Self::Spotlight { dim_opacity, .. } = self {
            *dim_opacity = dim.clamp(0.15, 0.85);
            true
        } else {
            false
        }
    }

    /// Produces an [`AnnotationStyle`] overlaid with this shape's own visual
    /// attributes so the secondary toolbar reflects the selected shape.
    #[must_use]
    pub fn overlay_style(&self, base: AnnotationStyle) -> AnnotationStyle {
        let mut style = base;
        match self {
            Self::Arrow {
                color,
                stroke_width,
                ..
            }
            | Self::Line {
                color,
                stroke_width,
                ..
            }
            | Self::Freehand {
                color,
                stroke_width,
                ..
            } => {
                style.color = *color;
                style.stroke_width = *stroke_width;
            }
            Self::Rectangle {
                color,
                stroke_width,
                fill_mode,
                ..
            }
            | Self::Ellipse {
                color,
                stroke_width,
                fill_mode,
                ..
            } => {
                style.color = *color;
                style.stroke_width = *stroke_width;
                style.fill_mode = *fill_mode;
            }
            Self::Highlighter {
                color,
                stroke_width,
                ..
            } => {
                style.color = *color;
                style.highlighter_width = *stroke_width;
            }
            Self::Numbered { color, radius, .. } => {
                style.color = *color;
                style.stroke_width = if *radius < 12.0 {
                    2.0
                } else if *radius < 15.0 {
                    3.0
                } else {
                    5.0
                };
            }
            Self::Text {
                color, font_size, ..
            } => {
                style.color = *color;
                style.font_size = *font_size;
            }
            Self::Mosaic { block_size, .. } => {
                style.mosaic_style = MosaicStyle::Pixelate;
                style.mosaic_draw_mode = MosaicDrawMode::Area;
                style.mosaic_block_size = *block_size;
            }
            Self::MosaicBrush {
                block_size, radius, ..
            } => {
                style.mosaic_style = MosaicStyle::Pixelate;
                style.mosaic_draw_mode = MosaicDrawMode::Brush;
                style.mosaic_block_size = *block_size;
                style.brush_radius = *radius;
            }
            Self::BlurRect { blur_radius, .. } => {
                style.mosaic_style = MosaicStyle::GaussianBlur;
                style.mosaic_draw_mode = MosaicDrawMode::Area;
                style.mosaic_block_size = *blur_radius;
            }
            Self::BlurBrush { radius, .. } => {
                style.mosaic_style = MosaicStyle::GaussianBlur;
                style.mosaic_draw_mode = MosaicDrawMode::Brush;
                style.brush_radius = *radius;
            }
            Self::Spotlight { dim_opacity, .. } => {
                style.spotlight_dim = *dim_opacity;
            }
        }
        style
    }
}

fn polyline_bounds(points: &[LogicalPoint], pad: f64) -> Option<LogicalRect> {
    if points.is_empty() {
        return None;
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    Some(LogicalRect::new(
        min_x - pad,
        min_y - pad,
        (max_x - min_x) + pad * 2.0,
        (max_y - min_y) + pad * 2.0,
    ))
}

fn point_distance(a: LogicalPoint, b: LogicalPoint) -> f64 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

fn point_to_segment_distance(p: LogicalPoint, a: LogicalPoint, b: LogicalPoint) -> f64 {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 1e-6 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let proj = LogicalPoint::new(a.x + t * dx, a.y + t * dy);
    point_distance(p, proj)
}

/// Zero-allocation minimum Euclidean distance from `p` to a logical polyline.
fn min_distance_to_logical_polyline(p: LogicalPoint, points: &[LogicalPoint]) -> f64 {
    if points.len() == 1 {
        return point_distance(p, points[0]);
    }
    let mut best_sq = f64::INFINITY;
    for seg in points.windows(2) {
        let a = seg[0];
        let b = seg[1];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 1e-6 {
            (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj_x = a.x + t * dx;
        let proj_y = a.y + t * dy;
        let dist_sq = (p.x - proj_x).powi(2) + (p.y - proj_y).powi(2);
        if dist_sq < best_sq {
            best_sq = dist_sq;
        }
    }
    best_sq.sqrt()
}

/// Constrains a shape drag endpoint when `Shift` is held:
/// - `Rectangle`, `Ellipse`, `Mosaic`, `Spotlight`: locks width and height to
///   a square/circle bounding box using the larger axis delta.
/// - `Line`, `Arrow`: snaps the vector angle to the nearest 45-degree increment
///   while preserving length.
/// - All other tools return `end` unchanged.
#[must_use]
pub fn constrain_shape_end(
    tool: AnnotationTool,
    start: LogicalPoint,
    end: LogicalPoint,
) -> LogicalPoint {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    if !dx.is_finite() || !dy.is_finite() {
        return start;
    }

    match tool {
        AnnotationTool::Rectangle
        | AnnotationTool::Ellipse
        | AnnotationTool::Mosaic
        | AnnotationTool::Spotlight => {
            let side = dx.abs().max(dy.abs());
            let sx = if dx < 0.0 { -1.0 } else { 1.0 };
            let sy = if dy < 0.0 { -1.0 } else { 1.0 };
            LogicalPoint::new(start.x + side * sx, start.y + side * sy)
        }
        AnnotationTool::Line | AnnotationTool::Arrow => {
            let dist = dx.hypot(dy);
            if dist <= 1e-9 {
                return start;
            }
            let angle = dy.atan2(dx);
            let step = std::f64::consts::FRAC_PI_4;
            let snapped = (angle / step).round() * step;
            LogicalPoint::new(
                start.x + dist * snapped.cos(),
                start.y + dist * snapped.sin(),
            )
        }
        AnnotationTool::Select
        | AnnotationTool::Pen
        | AnnotationTool::Highlighter
        | AnnotationTool::Numbered
        | AnnotationTool::Text => end,
    }
}

/// Returns a rectangle with non-negative `width` and `height` so live draft
/// shapes dragged leftward or upward still produce valid bounding boxes.
#[must_use]
pub const fn normalize_logical_rect(rect: LogicalRect) -> LogicalRect {
    let x = if rect.width < 0.0 {
        rect.x + rect.width
    } else {
        rect.x
    };
    let y = if rect.height < 0.0 {
        rect.y + rect.height
    } else {
        rect.y
    };
    LogicalRect::new(x, y, rect.width.abs(), rect.height.abs())
}

/// Nudges a committed annotation by `(dx, dy)` logical points (ignoring
/// non-finite offsets).
pub fn nudge_shape(shape: &mut AnnotationShape, dx: f64, dy: f64) {
    if dx.is_finite() && dy.is_finite() {
        shape.translate(dx, dy);
    }
}

/// Computes the two wing points of an arrowhead at `end` pointing away from `start`.
#[must_use]
pub fn arrow_head_wings(
    start: LogicalPoint,
    end: LogicalPoint,
    stroke_width: f64,
) -> (LogicalPoint, LogicalPoint) {
    let dx = end.x - start.x;
    let dy = end.y - start.y;
    let len = (dx * dx + dy * dy).sqrt().max(1e-6);
    let ux = dx / len;
    let uy = dy / len;

    let head_len = (stroke_width * 4.2).clamp(11.0, 28.0);
    let head_half_w = head_len * 0.48;

    let base_x = end.x - ux * head_len;
    let base_y = end.y - uy * head_len;

    // Perpendicular unit vector (-uy, ux)
    let left = LogicalPoint::new(base_x - uy * head_half_w, base_y + ux * head_half_w);
    let right = LogicalPoint::new(base_x + uy * head_half_w, base_y - ux * head_half_w);
    (left, right)
}

/// Simplifies a freehand/brush polyline using the iterative
/// Ramer-Douglas-Peucker (RDP) algorithm with perpendicular distance tolerance
/// `epsilon` (logical points).
///
/// Guarantees that endpoints are preserved verbatim and every dropped vertex
/// lies within `<= epsilon` of the simplified polyline, cutting 120Hz mouse/
/// trackpad point counts by 70–85% with zero visible shape loss.
#[must_use]
pub fn simplify_polyline(points: &[LogicalPoint], epsilon: f64) -> Vec<LogicalPoint> {
    let n = points.len();
    if n <= 2 || !epsilon.is_finite() || epsilon <= 0.0 {
        return points.to_vec();
    }

    let eps_sq = epsilon * epsilon;
    let mut keep = vec![false; n];
    keep[0] = true;
    keep[n - 1] = true;

    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(64);
    stack.push((0, n - 1));

    while let Some((start, end)) = stack.pop() {
        if end <= start + 1 {
            continue;
        }
        let a = points[start];
        let b = points[end];
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let len_sq = dx * dx + dy * dy;

        let mut max_dist_sq = -1.0_f64;
        let mut farthest = start;

        for (i, &p) in points.iter().enumerate().take(end).skip(start + 1) {
            let d_sq = if len_sq > 1e-12 {
                let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0);
                let proj_x = a.x + t * dx;
                let proj_y = a.y + t * dy;
                (p.x - proj_x).powi(2) + (p.y - proj_y).powi(2)
            } else {
                (p.x - a.x).powi(2) + (p.y - a.y).powi(2)
            };
            if d_sq > max_dist_sq {
                max_dist_sq = d_sq;
                farthest = i;
            }
        }

        if max_dist_sq > eps_sq {
            keep[farthest] = true;
            stack.push((start, farthest));
            stack.push((farthest, end));
        }
    }

    points
        .iter()
        .enumerate()
        .filter_map(|(i, &p)| keep[i].then_some(p))
        .collect()
}
