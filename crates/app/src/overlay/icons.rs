//! Crisp monochrome inline SVG icons for the Capture Overlay inline toolbar
//! and secondary options subbar.
//!
//! All icons use a 24×24 coordinate grid matching Lucide's 2px rounded stroke
//! grammar, plus custom monochrome vector icons for Mosaic, Spotlight,
//! Numbered Step, and Shape Fill modes.

use captr_core::annotation::{AnnotationTool, ShapeFillMode};
use nsh_core::element::ImageSrc;

/// Formats a packed `0xRRGGBBAA` color token into `#RRGGBB` and an opacity
/// string (`0.00..=1.00`) for inline SVG attributes.
#[must_use]
fn hex_rgb_and_alpha(packed_rgba: u32) -> (String, f32) {
    let r = (packed_rgba >> 24) & 0xFF;
    let g = (packed_rgba >> 16) & 0xFF;
    let b = (packed_rgba >> 8) & 0xFF;
    let a = (packed_rgba & 0xFF) as f32 / 255.0;
    (format!("#{r:02X}{g:02X}{b:02X}"), a)
}

/// Wraps stroke-based 24×24 SVG body primitives in an `<svg>` document.
#[must_use]
pub fn stroke_icon(body: &str, color_rgba: u32, size_px: u32) -> ImageSrc {
    let (hex, alpha) = hex_rgb_and_alpha(color_rgba);
    let opacity_attr = if alpha < 0.995 {
        format!(" stroke-opacity=\"{alpha:.2}\"")
    } else {
        String::new()
    };
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size_px}\" height=\"{size_px}\" \
         viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"{hex}\"{opacity_attr} stroke-width=\"2\" \
         stroke-linecap=\"round\" stroke-linejoin=\"round\">{body}</svg>"
    );
    ImageSrc::svg_markup(&markup)
}

/// Builds the crisp monochrome SVG icon for an [`AnnotationTool`].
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
        AnnotationTool::Mosaic => mosaic_checkerboard_icon(ink_rgba, faint_rgba, size_px),
        AnnotationTool::Spotlight => spotlight_icon(ink_rgba, faint_rgba, size_px),
        AnnotationTool::Numbered => numbered_step_icon(ink_rgba, size_px),
        AnnotationTool::Text => stroke_icon(ICON_TYPE, ink_rgba, size_px),
    }
}

/// Builds a crisp 3×3 checkerboard SVG icon for the Mosaic tool.
#[must_use]
fn mosaic_checkerboard_icon(ink_rgba: u32, faint_rgba: u32, size_px: u32) -> ImageSrc {
    let (ink_hex, ink_a) = hex_rgb_and_alpha(ink_rgba);
    let (faint_hex, faint_a) = hex_rgb_and_alpha(faint_rgba);
    let mut cells = String::new();
    for row in 0..3 {
        for col in 0..3 {
            let x = 3 + col * 6;
            let y = 3 + row * 6;
            let (hex, alpha) = if (row + col) % 2 == 0 {
                (ink_hex.as_str(), ink_a)
            } else {
                (faint_hex.as_str(), faint_a)
            };
            cells.push_str(&format!(
                "<rect x=\"{x}\" y=\"{y}\" width=\"5\" height=\"5\" rx=\"1\" \
                 fill=\"{hex}\" fill-opacity=\"{alpha:.2}\"/>"
            ));
        }
    }
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size_px}\" height=\"{size_px}\" \
         viewBox=\"0 0 24 24\">{cells}</svg>"
    );
    ImageSrc::svg_markup(&markup)
}

/// Builds a crisp Spotlight icon (dimmed outer frame with bright inner cutout).
#[must_use]
fn spotlight_icon(ink_rgba: u32, faint_rgba: u32, size_px: u32) -> ImageSrc {
    let (ink_hex, ink_a) = hex_rgb_and_alpha(ink_rgba);
    let (faint_hex, faint_a) = hex_rgb_and_alpha(faint_rgba);
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size_px}\" height=\"{size_px}\" \
         viewBox=\"0 0 24 24\" fill=\"none\">\
         <rect x=\"3\" y=\"3\" width=\"18\" height=\"18\" rx=\"3\" \
         fill=\"{faint_hex}\" fill-opacity=\"{faint_a:.2}\" \
         stroke=\"{ink_hex}\" stroke-opacity=\"{ink_a:.2}\" stroke-width=\"1.75\"/>\
         <circle cx=\"12\" cy=\"12\" r=\"4.5\" \
         fill=\"none\" stroke=\"{ink_hex}\" stroke-opacity=\"{ink_a:.2}\" stroke-width=\"2\"/>\
         </svg>"
    );
    ImageSrc::svg_markup(&markup)
}

/// Builds a crisp Numbered Step badge icon (circled `1`).
#[must_use]
fn numbered_step_icon(ink_rgba: u32, size_px: u32) -> ImageSrc {
    let (ink_hex, ink_a) = hex_rgb_and_alpha(ink_rgba);
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size_px}\" height=\"{size_px}\" \
         viewBox=\"0 0 24 24\" fill=\"none\" stroke=\"{ink_hex}\" stroke-opacity=\"{ink_a:.2}\" \
         stroke-width=\"2\" stroke-linecap=\"round\" stroke-linejoin=\"round\">\
         <circle cx=\"12\" cy=\"12\" r=\"9\"/>\
         <path d=\"M10.5 9.5 12.2 8v8\"/>\
         <line x1=\"10.2\" y1=\"16\" x2=\"14.2\" y2=\"16\"/>\
         </svg>"
    );
    ImageSrc::svg_markup(&markup)
}

/// Builds a crisp vector fill-mode icon (`None`, `Translucent`, `Solid`).
#[must_use]
pub fn fill_mode_icon(
    mode: ShapeFillMode,
    ink_rgba: u32,
    faint_rgba: u32,
    size_px: u32,
) -> ImageSrc {
    let (ink_hex, ink_a) = hex_rgb_and_alpha(ink_rgba);
    let (faint_hex, faint_a) = hex_rgb_and_alpha(faint_rgba);
    let fill_attr = match mode {
        ShapeFillMode::None => "fill=\"none\"".to_string(),
        ShapeFillMode::Translucent => {
            format!("fill=\"{faint_hex}\" fill-opacity=\"{faint_a:.2}\"")
        }
        ShapeFillMode::Solid => format!("fill=\"{ink_hex}\" fill-opacity=\"{ink_a:.2}\""),
    };
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{size_px}\" height=\"{size_px}\" \
         viewBox=\"0 0 24 24\">\
         <rect x=\"4\" y=\"4\" width=\"16\" height=\"16\" rx=\"3\" {fill_attr} \
         stroke=\"{ink_hex}\" stroke-opacity=\"{ink_a:.2}\" stroke-width=\"2\"/>\
         </svg>"
    );
    ImageSrc::svg_markup(&markup)
}

// Lucide-compatible 24×24 stroke primitives.
const ICON_POINTER: &str = "<path d=\"m4 4 7.07 17 2.51-7.39L21 11.07z\"/>";
const ICON_SQUARE: &str = "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/>";
const ICON_CIRCLE: &str = "<circle cx=\"12\" cy=\"12\" r=\"9.5\"/>";
const ICON_SLASH: &str = "<line x1=\"5\" y1=\"19\" x2=\"19\" y2=\"5\"/>";
const ICON_ARROW_UP_RIGHT: &str = "<path d=\"M7 7h10v10\"/><path d=\"M7 17 17 7\"/>";
const ICON_PENCIL: &str = "<path d=\"M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z\"/><path d=\"m15 5 4 4\"/>";
const ICON_HIGHLIGHTER: &str = "<path d=\"m9 11-6 6v3h9l3-3\"/><path d=\"m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4\"/>";
const ICON_TYPE: &str = "<polyline points=\"4 7 4 4 20 4 20 7\"/><line x1=\"9\" x2=\"15\" y1=\"20\" y2=\"20\"/><line x1=\"12\" x2=\"12\" y1=\"4\" y2=\"20\"/>";

/// Action button icon primitives (24×24 stroke).
pub const ICON_UNDO: &str = "<path d=\"M9 14 4 9l5-5\"/><path d=\"M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11\"/>";
pub const ICON_REDO: &str = "<path d=\"m15 14 5-5-5-5\"/><path d=\"M20 9H9.5A5.5 5.5 0 0 0 4 14.5A5.5 5.5 0 0 0 9.5 20H13\"/>";
pub const ICON_SCAN_TEXT: &str = "<path d=\"M3 7V5a2 2 0 0 1 2-2h2\"/><path d=\"M17 3h2a2 2 0 0 1 2 2v2\"/><path d=\"M21 17v2a2 2 0 0 1-2 2h-2\"/><path d=\"M7 21H5a2 2 0 0 1-2-2v-2\"/><path d=\"M7 8h8\"/><path d=\"M7 12h10\"/><path d=\"M7 16h6\"/>";
pub const ICON_SCROLL: &str = "<path d=\"m7 6 5 5 5-5\"/><path d=\"m7 13 5 5 5-5\"/>";
pub const ICON_PIN: &str = "<path d=\"M12 17v5\"/><path d=\"M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z\"/>";
pub const ICON_DOWNLOAD: &str = "<path d=\"M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4\"/><polyline points=\"7 10 12 15 17 10\"/><line x1=\"12\" x2=\"12\" y1=\"15\" y2=\"3\"/>";
pub const ICON_COPY: &str = "<rect width=\"14\" height=\"14\" x=\"8\" y=\"8\" rx=\"2\" ry=\"2\"/><path d=\"M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2\"/>";
pub const ICON_CLOSE: &str = "<path d=\"M18 6 6 18\"/><path d=\"m6 6 12 12\"/>";
