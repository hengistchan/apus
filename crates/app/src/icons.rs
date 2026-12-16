//! Shared inline Lucide-style 24×24 vector SVG icon catalog and helpers.
//!
//! All icon body constants use a 24×24 coordinate grid with Lucide's 2px rounded
//! stroke grammar so `pin/`, `scroll/`, `overlay/`, `recording/`, and
//! `settings/` can share one crisp, DPI-independent icon source.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::{AnyElement, IntoElement, Styled, px, rgba, svg};

/// Formats a packed `0xRRGGBBAA` color token into `#RRGGBB` and an opacity
/// factor (`0.00..=1.00`) for inline SVG attributes.
#[must_use]
fn hex_rgb_and_alpha(packed_rgba: u32) -> (String, f32) {
    let r = (packed_rgba >> 24) & 0xFF;
    let g = (packed_rgba >> 16) & 0xFF;
    let b = (packed_rgba >> 8) & 0xFF;
    let a = (packed_rgba & 0xFF) as f32 / 255.0;
    (format!("#{r:02X}{g:02X}{b:02X}"), a)
}

/// Wraps stroke-based 24×24 SVG body primitives in a colored `<svg>` [`ImageSrc`].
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

/// Renders a crisp 24×24 Lucide stroke icon element at `size_px` tinted with
/// `ink_rgba` (`0xRRGGBBAA`).
#[must_use]
pub fn stroke_icon_sized(body: &str, size_px: f32, ink_rgba: u32) -> AnyElement {
    let markup = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\" fill=\"none\" \
         stroke=\"currentColor\" stroke-width=\"2\" stroke-linecap=\"round\" \
         stroke-linejoin=\"round\">{body}</svg>"
    );
    svg(ImageSrc::svg_markup(&markup))
        .w(px(size_px))
        .h(px(size_px))
        .text_color(rgba(ink_rgba))
        .into_element()
}

// ---------------------------------------------------------------------------
// Shared Lucide 24×24 stroke path bodies
// ---------------------------------------------------------------------------

/// OCR / text scan icon (`scan-text`).
pub const ICON_SCAN_TEXT: &str = "<path d=\"M3 7V5a2 2 0 0 1 2-2h2\"/><path d=\"M17 3h2a2 2 0 0 1 2 2v2\"/><path d=\"M21 17v2a2 2 0 0 1-2 2h-2\"/><path d=\"M7 21H5a2 2 0 0 1-2-2v-2\"/><path d=\"M7 8h8\"/><path d=\"M7 12h10\"/><path d=\"M7 16h6\"/>";
/// Alias for [`ICON_SCAN_TEXT`] used by Smart Pin controls.
pub const ICON_OCR: &str = ICON_SCAN_TEXT;

/// Copy to clipboard icon (`copy`).
pub const ICON_COPY: &str = "<rect width=\"14\" height=\"14\" x=\"8\" y=\"8\" rx=\"2\" ry=\"2\"/><path d=\"M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2\"/>";

/// Save / download icon (`download`).
pub const ICON_DOWNLOAD: &str = "<path d=\"M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4\"/><polyline points=\"7 10 12 15 17 10\"/><line x1=\"12\" x2=\"12\" y1=\"15\" y2=\"3\"/>";
/// Alias for [`ICON_DOWNLOAD`] used by Smart Pin and Scroll Capture controls.
pub const ICON_SAVE: &str = ICON_DOWNLOAD;

/// Close / dismiss icon (`x`).
pub const ICON_CLOSE: &str = "<path d=\"M18 6 6 18\"/><path d=\"m6 6 12 12\"/>";

/// Ellipsis trigger icon (`ellipsis`).
pub const ICON_ELLIPSIS: &str = "<circle cx=\"12\" cy=\"12\" r=\"1\"/><circle cx=\"19\" cy=\"12\" r=\"1\"/><circle cx=\"5\" cy=\"12\" r=\"1\"/>";

/// Push-pin icon (`pin`).
pub const ICON_PIN: &str = "<path d=\"M12 17v5\"/><path d=\"M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z\"/>";

/// Pause icon (`pause`).
pub const ICON_PAUSE: &str = "<rect x=\"6\" y=\"4\" width=\"4\" height=\"16\" rx=\"1\"/><rect x=\"14\" y=\"4\" width=\"4\" height=\"16\" rx=\"1\"/>";

/// Play icon (`play`).
pub const ICON_PLAY: &str = "<polygon points=\"6 3 20 12 6 21 6 3\"/>";

/// Scroll capture icon (`chevrons-down`).
pub const ICON_SCROLL: &str = "<path d=\"m7 6 5 5 5-5\"/><path d=\"m7 13 5 5 5-5\"/>";

/// Undo icon (`undo-2`).
pub const ICON_UNDO: &str = "<path d=\"M9 14 4 9l5-5\"/><path d=\"M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11\"/>";

/// Redo icon (`redo-2`).
pub const ICON_REDO: &str = "<path d=\"m15 14 5-5-5-5\"/><path d=\"M20 9H9.5A5.5 5.5 0 0 0 4 14.5A5.5 5.5 0 0 0 9.5 20H13\"/>";

/// Reset transform icon (`rotate-ccw`).
pub const ICON_ROTATE_CCW: &str =
    "<path d=\"M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8\"/><path d=\"M3 3v5h5\"/>";

/// Select / pointer icon (`mouse-pointer`).
pub const ICON_POINTER: &str = "<path d=\"m4 4 7.07 17 2.51-7.39L21 11.07z\"/>";
/// Rectangle icon (`square`).
pub const ICON_SQUARE: &str = "<rect width=\"18\" height=\"18\" x=\"3\" y=\"3\" rx=\"2\"/>";
/// Ellipse icon (`circle`).
pub const ICON_CIRCLE: &str = "<circle cx=\"12\" cy=\"12\" r=\"9.5\"/>";
/// Line icon.
pub const ICON_SLASH: &str = "<line x1=\"5\" y1=\"19\" x2=\"19\" y2=\"5\"/>";
/// Arrow icon (`arrow-up-right`).
pub const ICON_ARROW_UP_RIGHT: &str = "<path d=\"M7 7h10v10\"/><path d=\"M7 17 17 7\"/>";
/// Pen icon (`pencil`).
pub const ICON_PENCIL: &str = "<path d=\"M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z\"/><path d=\"m15 5 4 4\"/>";
/// Highlighter icon (`highlighter`).
pub const ICON_HIGHLIGHTER: &str = "<path d=\"m9 11-6 6v3h9l3-3\"/><path d=\"m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4\"/>";
/// Text tool icon (`type`).
pub const ICON_TYPE: &str = "<polyline points=\"4 7 4 4 20 4 20 7\"/><line x1=\"9\" x2=\"15\" y1=\"20\" y2=\"20\"/><line x1=\"12\" x2=\"12\" y1=\"4\" y2=\"20\"/>";

/// Pointer click icon (`mouse-pointer-click`).
pub const ICON_CLICK: &str = "<path d=\"M14 4.1 12 6\"/><path d=\"m5.1 8-2.9-.8\"/><path d=\"m6 12-1.9 2\"/><path d=\"M7.2 2.2 8 5.1\"/><path d=\"M9.037 9.69a.498.498 0 0 1 .653-.653l11 4.5a.5.5 0 0 1-.074.949l-4.349 1.041a1 1 0 0 0-.74.739l-1.04 4.35a.5.5 0 0 1-.95.074z\"/>";
/// Keyboard icon (`keyboard`).
pub const ICON_KEYBOARD: &str = "<path d=\"M10 8h.01\"/><path d=\"M12 12h.01\"/><path d=\"M14 8h.01\"/><path d=\"M16 12h.01\"/><path d=\"M18 8h.01\"/><path d=\"M6 8h.01\"/><path d=\"M7 16h10\"/><path d=\"M8 12h.01\"/><rect width=\"20\" height=\"16\" x=\"2\" y=\"4\" rx=\"2\"/>";
/// Sliders horizontal icon (`sliders-horizontal`).
pub const ICON_SLIDERS_HORIZONTAL: &str = "<line x1=\"21\" x2=\"14\" y1=\"4\" y2=\"4\"/><line x1=\"10\" x2=\"3\" y1=\"4\" y2=\"4\"/><line x1=\"21\" x2=\"12\" y1=\"12\" y2=\"12\"/><line x1=\"8\" x2=\"3\" y1=\"12\" y2=\"12\"/><line x1=\"21\" x2=\"16\" y1=\"20\" y2=\"20\"/><line x1=\"12\" x2=\"3\" y1=\"20\" y2=\"20\"/><line x1=\"14\" x2=\"14\" y1=\"2\" y2=\"6\"/><line x1=\"8\" x2=\"8\" y1=\"10\" y2=\"14\"/><line x1=\"16\" x2=\"16\" y1=\"18\" y2=\"22\"/>";
/// Paintbrush icon (`paintbrush`).
pub const ICON_PAINTBRUSH: &str = "<path d=\"m14.622 17.897-10.68-2.913\"/><path d=\"M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z\"/><path d=\"M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15\"/>";
/// Shield check icon (`shield-check`).
pub const ICON_SHIELD_CHECK: &str = "<path d=\"M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z\"/><path d=\"m9 12 2 2 4-4\"/>";
/// Folder icon (`folder`).
pub const ICON_FOLDER: &str = "<path d=\"M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z\"/>";
/// Chevron up icon (`chevron-up`).
pub const ICON_CHEVRON_UP: &str = "<path d=\"m18 15-6-6-6 6\"/>";
/// Chevron down icon (`chevron-down`).
pub const ICON_CHEVRON_DOWN: &str = "<path d=\"m6 9 6 6 6-6\"/>";
/// Circle check icon (`circle-check`).
pub const ICON_CIRCLE_CHECK: &str =
    "<circle cx=\"12\" cy=\"12\" r=\"10\"/><path d=\"m9 12 2 2 4-4\"/>";
