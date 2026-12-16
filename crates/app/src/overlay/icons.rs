//! Crisp monochrome icons for the Capture Overlay inline toolbar and secondary
//! options subbar, backed by build-time pre-rasterized 2x Retina alpha masks.

use captr_core::annotation::{AnnotationTool, ShapeFillMode};
use nsh_core::element::ImageSrc;

use crate::icons::{
    ICON_ARROW_UP_RIGHT, ICON_CIRCLE, ICON_FILL_INTERIOR, ICON_FILL_OUTLINE, ICON_HIGHLIGHTER,
    ICON_MOSAIC_FAINT, ICON_MOSAIC_INK, ICON_NUMBERED_STEP, ICON_PENCIL, ICON_POINTER,
    ICON_RECORD_DOT, ICON_SLASH, ICON_SPOTLIGHT_FAINT, ICON_SPOTLIGHT_INK, ICON_SQUARE, ICON_TYPE,
    tint_dual_mask, tint_mask,
};
pub use crate::icons::{
    ICON_CLOSE, ICON_COPY, ICON_DOWNLOAD, ICON_DROPLET, ICON_PIN, ICON_REDO, ICON_SCAN_TEXT,
    ICON_SCROLL, ICON_SQUARE_DASHED, ICON_UNDO, stroke_icon,
};

/// Builds a crisp circular record dot icon for the Recording Setup Bar CTA.
#[must_use]
pub fn record_dot_icon(color_rgba: u32, _size_px: u32) -> ImageSrc {
    tint_mask(ICON_RECORD_DOT, color_rgba)
}

/// Builds the crisp monochrome icon for an [`AnnotationTool`].
#[must_use]
pub fn annotation_tool_icon(
    tool: AnnotationTool,
    ink_rgba: u32,
    faint_rgba: u32,
    size_px: u32,
) -> ImageSrc {
    match tool {
        AnnotationTool::Select => stroke_icon(ICON_POINTER, ink_rgba, size_px),
        AnnotationTool::Rectangle => stroke_icon(ICON_SQUARE, ink_rgba, size_px),
        AnnotationTool::Ellipse => stroke_icon(ICON_CIRCLE, ink_rgba, size_px),
        AnnotationTool::Line => stroke_icon(ICON_SLASH, ink_rgba, size_px),
        AnnotationTool::Arrow => stroke_icon(ICON_ARROW_UP_RIGHT, ink_rgba, size_px),
        AnnotationTool::Pen => stroke_icon(ICON_PENCIL, ink_rgba, size_px),
        AnnotationTool::Highlighter => stroke_icon(ICON_HIGHLIGHTER, ink_rgba, size_px),
        AnnotationTool::Mosaic => {
            tint_dual_mask(ICON_MOSAIC_INK, ink_rgba, ICON_MOSAIC_FAINT, faint_rgba)
        }
        AnnotationTool::Spotlight => tint_dual_mask(
            ICON_SPOTLIGHT_INK,
            ink_rgba,
            ICON_SPOTLIGHT_FAINT,
            faint_rgba,
        ),
        AnnotationTool::Numbered => tint_mask(ICON_NUMBERED_STEP, ink_rgba),
        AnnotationTool::Text => stroke_icon(ICON_TYPE, ink_rgba, size_px),
    }
}

/// Builds a crisp fill-mode icon (`None`, `Translucent`, `Solid`).
#[must_use]
pub fn fill_mode_icon(
    mode: ShapeFillMode,
    ink_rgba: u32,
    faint_rgba: u32,
    _size_px: u32,
) -> ImageSrc {
    match mode {
        ShapeFillMode::None => tint_mask(ICON_FILL_OUTLINE, ink_rgba),
        ShapeFillMode::Translucent => {
            tint_dual_mask(ICON_FILL_OUTLINE, ink_rgba, ICON_FILL_INTERIOR, faint_rgba)
        }
        ShapeFillMode::Solid => {
            tint_dual_mask(ICON_FILL_OUTLINE, ink_rgba, ICON_FILL_INTERIOR, ink_rgba)
        }
    }
}
