//! Build-time SVG-to-alpha-mask rasterizer for Captr's monochrome UI icons.
//!
//! Rasterizing the small catalog of static Lucide icons at build time lets
//! `captr-app` disable NSH's runtime `svg` (`resvg`, `tiny-skia`, `roxmltree`,
//! `simplecss`) feature completely while preserving identical 2x Retina
//! antialiased vector strokes and dynamic runtime tinting.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use resvg::{tiny_skia, usvg};

const STROKE_ICONS_24: &[(&str, &str)] = &[
    (
        "SCAN_TEXT",
        r##"<path d="M3 7V5a2 2 0 0 1 2-2h2"/><path d="M17 3h2a2 2 0 0 1 2 2v2"/><path d="M21 17v2a2 2 0 0 1-2 2h-2"/><path d="M7 21H5a2 2 0 0 1-2-2v-2"/><path d="M7 8h8"/><path d="M7 12h10"/><path d="M7 16h6"/>"##,
    ),
    (
        "COPY",
        r##"<rect width="14" height="14" x="8" y="8" rx="2" ry="2"/><path d="M4 16c-1.1 0-2-.9-2-2V4c0-1.1.9-2 2-2h10c1.1 0 2 .9 2 2"/>"##,
    ),
    (
        "DOWNLOAD",
        r##"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/>"##,
    ),
    ("CLOSE", r##"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"##),
    (
        "ELLIPSIS",
        r##"<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>"##,
    ),
    (
        "PIN",
        r##"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"##,
    ),
    (
        "PAUSE",
        r##"<rect x="6" y="4" width="4" height="16" rx="1"/><rect x="14" y="4" width="4" height="16" rx="1"/>"##,
    ),
    ("PLAY", r##"<polygon points="6 3 20 12 6 21 6 3"/>"##),
    (
        "SCROLL",
        r##"<path d="m7 6 5 5 5-5"/><path d="m7 13 5 5 5-5"/>"##,
    ),
    (
        "UNDO",
        r##"<path d="M9 14 4 9l5-5"/><path d="M4 9h10.5a5.5 5.5 0 0 1 5.5 5.5a5.5 5.5 0 0 1-5.5 5.5H11"/>"##,
    ),
    (
        "REDO",
        r##"<path d="m15 14 5-5-5-5"/><path d="M20 9H9.5A5.5 5.5 0 0 0 4 14.5A5.5 5.5 0 0 0 9.5 20H13"/>"##,
    ),
    (
        "ROTATE_CCW",
        r##"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"##,
    ),
    (
        "POINTER",
        r##"<path d="m4 4 7.07 17 2.51-7.39L21 11.07z"/>"##,
    ),
    (
        "SQUARE",
        r##"<rect width="18" height="18" x="3" y="3" rx="2"/>"##,
    ),
    ("CIRCLE", r##"<circle cx="12" cy="12" r="9.5"/>"##),
    ("SLASH", r##"<line x1="5" y1="19" x2="19" y2="5"/>"##),
    (
        "ARROW_UP_RIGHT",
        r##"<path d="M7 7h10v10"/><path d="M7 17 17 7"/>"##,
    ),
    (
        "PENCIL",
        r##"<path d="M21.174 6.812a1 1 0 0 0-3.986-3.987L3.842 16.174a2 2 0 0 0-.5.83l-1.321 4.352a.5.5 0 0 0 .623.622l4.353-1.32a2 2 0 0 0 .83-.497z"/><path d="m15 5 4 4"/>"##,
    ),
    (
        "HIGHLIGHTER",
        r##"<path d="m9 11-6 6v3h9l3-3"/><path d="m22 12-4.6 4.6a2 2 0 0 1-2.8 0l-5.2-5.2a2 2 0 0 1 0-2.8L14 4"/>"##,
    ),
    (
        "TYPE",
        r##"<polyline points="4 7 4 4 20 4 20 7"/><line x1="9" x2="15" y1="20" y2="20"/><line x1="12" x2="12" y1="4" y2="20"/>"##,
    ),
    (
        "CLICK",
        r##"<path d="M14 4.1 12 6"/><path d="m5.1 8-2.9-.8"/><path d="m6 12-1.9 2"/><path d="M7.2 2.2 8 5.1"/><path d="M9.037 9.69a.498.498 0 0 1 .653-.653l11 4.5a.5.5 0 0 1-.074.949l-4.349 1.041a1 1 0 0 0-.74.739l-1.04 4.35a.5.5 0 0 1-.95.074z"/>"##,
    ),
    (
        "KEYBOARD",
        r##"<path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/>"##,
    ),
    (
        "SLIDERS_HORIZONTAL",
        r##"<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>"##,
    ),
    (
        "PAINTBRUSH",
        r##"<path d="m14.622 17.897-10.68-2.913"/><path d="M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z"/><path d="M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15"/>"##,
    ),
    (
        "SHIELD_CHECK",
        r##"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>"##,
    ),
    (
        "FOLDER",
        r##"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"##,
    ),
    ("CHEVRON_UP", r##"<path d="m18 15-6-6-6 6"/>"##),
    ("CHEVRON_DOWN", r##"<path d="m6 9 6 6 6-6"/>"##),
    (
        "CIRCLE_CHECK",
        r##"<circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/>"##,
    ),
    (
        "NUMBERED_STEP",
        r##"<circle cx="12" cy="12" r="9"/><path d="M10.5 9.5 12.2 8v8"/><line x1="10.2" y1="16" x2="14.2" y2="16"/>"##,
    ),
    (
        "DROPLET",
        r##"<path d="M12 22a7 7 0 0 0 7-7c0-2-1-3.9-3-5.5s-3.5-4-4-6.5c-.5 2.5-2 4.9-4 6.5C6 11.1 5 13 5 15a7 7 0 0 0 7 7z"/>"##,
    ),
    (
        "SQUARE_DASHED",
        r##"<path d="M5 3a2 2 0 0 0-2 2"/><path d="M19 3a2 2 0 0 1 2 2"/><path d="M21 19a2 2 0 0 1-2 2"/><path d="M5 21a2 2 0 0 1-2-2"/><path d="M9 3h1"/><path d="M9 21h1"/><path d="M14 3h1"/><path d="M14 21h1"/><path d="M3 9v1"/><path d="M21 9v1"/><path d="M3 14v1"/><path d="M21 14v1"/>"##,
    ),
    (
        "VOLUME_ON",
        r##"<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><path d="M15.54 8.46a5 5 0 0 1 0 7.07"/><path d="M19.07 4.93a10 10 0 0 1 0 14.14"/>"##,
    ),
    (
        "VOLUME_OFF",
        r##"<polygon points="11 5 6 9 2 9 2 15 6 15 11 19 11 5"/><line x1="22" x2="16" y1="9" y2="15"/><line x1="16" x2="22" y1="9" y2="15"/>"##,
    ),
];

fn rasterize_alpha(svg_markup: &str, width: u32, height: u32) -> Result<Vec<u8>, String> {
    let opts = usvg::Options::default();
    let tree =
        usvg::Tree::from_str(svg_markup, &opts).map_err(|err| format!("invalid SVG: {err}"))?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| format!("invalid pixmap size {width}x{height}"))?;
    let size = tree.size();
    let scale_x = width as f32 / size.width();
    let scale_y = height as f32 / size.height();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale_x, scale_y),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap
        .data()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[3])
        .collect())
}

fn write_mask(
    masks_dir: &Path,
    code: &mut String,
    name: &str,
    width: u32,
    height: u32,
    svg_markup: &str,
) -> Result<(), String> {
    let alpha = rasterize_alpha(svg_markup, width, height)?;
    let filename = format!("{name}.alpha");
    let path = masks_dir.join(&filename);
    fs::write(&path, &alpha).map_err(|err| format!("write {}: {err}", path.display()))?;
    code.push_str(&format!(
        "pub const {name}: &[u8] = include_bytes!(concat!(env!(\"OUT_DIR\"), \"/icon_masks/{filename}\"));\n"
    ));
    Ok(())
}

fn build_mosaic_svg(even_cells: bool) -> String {
    let mut cells = String::new();
    for row in 0..3 {
        for col in 0..3 {
            if ((row + col) % 2 == 0) == even_cells {
                let x = 3 + col * 6;
                let y = 3 + row * 6;
                cells.push_str(&format!(
                    r##"<rect x="{x}" y="{y}" width="5" height="5" rx="1" fill="#FFFFFF"/>"##
                ));
            }
        }
    }
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">{cells}</svg>"##
    )
}

fn run() -> Result<(), String> {
    println!("cargo:rerun-if-changed=build.rs");

    let out_dir = PathBuf::from(env::var("OUT_DIR").map_err(|err| format!("OUT_DIR: {err}"))?);
    let masks_dir = out_dir.join("icon_masks");
    fs::create_dir_all(&masks_dir).map_err(|err| format!("create_dir_all: {err}"))?;

    let mut code = String::new();

    for &(name, body) in STROKE_ICONS_24 {
        let svg_markup = format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="#FFFFFF" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">{body}</svg>"##
        );
        write_mask(&masks_dir, &mut code, name, 48, 48, &svg_markup)?;
    }

    // Two-layer overlay icons (composited dynamically at runtime with ink + faint colors).
    write_mask(
        &masks_dir,
        &mut code,
        "MOSAIC_INK",
        48,
        48,
        &build_mosaic_svg(true),
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "MOSAIC_FAINT",
        48,
        48,
        &build_mosaic_svg(false),
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "SPOTLIGHT_INK",
        48,
        48,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><rect x="3" y="3" width="18" height="18" rx="3" stroke="#FFFFFF" stroke-width="1.75"/><circle cx="12" cy="12" r="4.5" stroke="#FFFFFF" stroke-width="2"/></svg>"##,
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "SPOTLIGHT_FAINT",
        48,
        48,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect x="3" y="3" width="18" height="18" rx="3" fill="#FFFFFF"/></svg>"##,
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "FILL_OUTLINE",
        48,
        48,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="none"><rect x="4" y="4" width="16" height="16" rx="3" stroke="#FFFFFF" stroke-width="2"/></svg>"##,
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "FILL_INTERIOR",
        48,
        48,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" rx="3" fill="#FFFFFF"/></svg>"##,
    )?;
    write_mask(
        &masks_dir,
        &mut code,
        "RECORD_DOT",
        48,
        48,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><circle cx="12" cy="12" r="9" fill="#FFFFFF"/></svg>"##,
    )?;

    // 18x18pt macOS menu bar tray icon rasterized at 2x Retina (36x36px).
    write_mask(
        &masks_dir,
        &mut code,
        "TRAY_VIEWFINDER",
        36,
        36,
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 18 18" fill="none" stroke="#FFFFFF" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"><path d="M2.5 6V3.5a1 1 0 0 1 1-1H6"/><path d="M12 2.5h2.5a1 1 0 0 1 1 1V6"/><path d="M15.5 12v2.5a1 1 0 0 1-1 1H12"/><path d="M6 15.5H3.5a1 1 0 0 1-1-1V12"/><path d="M9 7v4"/><path d="M7 9h4"/></svg>"##,
    )?;

    let out_rs = out_dir.join("icon_masks.rs");
    let mut file =
        fs::File::create(&out_rs).map_err(|err| format!("create icon_masks.rs: {err}"))?;
    file.write_all(code.as_bytes())
        .map_err(|err| format!("write icon_masks.rs: {err}"))?;
    Ok(())
}

fn main() {
    if let Err(err) = run() {
        panic!("captr-app build.rs failed: {err}");
    }
}
