//! Pre-rasterized 2x Retina monochrome icon alpha masks and dynamic tinting
//! helpers.
//!
//! All icons are rasterized from Lucide 24×24 SVG definitions at build time
//! (`build.rs`) into compact 1-channel alpha masks so `apus-app` does not link
//! `resvg` / `tiny-skia` / `roxmltree` into the shipping binary.

use nsh_core::element::ImageSrc;
use nsh_core::prelude::{AnyElement, Hsla, IntoElement, Styled, image, px};

#[allow(dead_code)]
mod generated_masks {
    include!(concat!(env!("OUT_DIR"), "/icon_masks.rs"));
}

/// A pre-rasterized 1-channel alpha mask for a monochrome UI icon.
#[derive(Debug, Clone, Copy)]
pub struct IconMask {
    /// Mask width in pixels (2x Retina).
    pub width: u32,
    /// Mask height in pixels (2x Retina).
    pub height: u32,
    /// Alpha coverage bytes (`width * height`, `0..=255`).
    pub alpha: &'static [u8],
}

impl IconMask {
    const fn icon_48(alpha: &'static [u8]) -> Self {
        Self {
            width: 48,
            height: 48,
            alpha,
        }
    }

    const fn icon_36(alpha: &'static [u8]) -> Self {
        Self {
            width: 36,
            height: 36,
            alpha,
        }
    }
}

/// Converts an NSH [`Hsla`] color into a packed `0xRRGGBBAA` token.
#[must_use]
pub fn hsla_to_rgba_u32(color: Hsla) -> u32 {
    let rgb = color.to_rgb();
    let r = (rgb.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (rgb.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (rgb.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    let a = (rgb.a.clamp(0.0, 1.0) * 255.0).round() as u32;
    (r << 24) | (g << 16) | (b << 8) | a
}

/// Tints a single-layer [`IconMask`] with `color_rgba` (`0xRRGGBBAA`) into a
/// straight-alpha [`ImageSrc::rgba`] buffer.
#[must_use]
pub fn tint_mask(mask: IconMask, color_rgba: u32) -> ImageSrc {
    let r = ((color_rgba >> 24) & 0xFF) as u8;
    let g = ((color_rgba >> 16) & 0xFF) as u8;
    let b = ((color_rgba >> 8) & 0xFF) as u8;
    let a_scale = (color_rgba & 0xFF) as u16;

    let mut pixels = vec![0u8; mask.alpha.len() * 4];
    for (&cov, dst) in mask
        .alpha
        .iter()
        .zip(pixels.as_chunks_mut::<4>().0.iter_mut())
    {
        if cov != 0 {
            let a = ((u16::from(cov) * a_scale + 127) / 255) as u8;
            if a != 0 {
                dst[0] = r;
                dst[1] = g;
                dst[2] = b;
                dst[3] = a;
            }
        }
    }
    ImageSrc::rgba(mask.width, mask.height, pixels)
}

/// Composites a two-layer monochrome icon (`ink_mask` over `faint_mask`) using
/// Porter-Duff source-over blending into a straight-alpha [`ImageSrc::rgba`].
#[must_use]
pub fn tint_dual_mask(
    ink_mask: IconMask,
    ink_rgba: u32,
    faint_mask: IconMask,
    faint_rgba: u32,
) -> ImageSrc {
    let sr = ((ink_rgba >> 24) & 0xFF) as f32;
    let sg = ((ink_rgba >> 16) & 0xFF) as f32;
    let sb = ((ink_rgba >> 8) & 0xFF) as f32;
    let sa_scale = (ink_rgba & 0xFF) as f32 / 255.0;

    let dr = ((faint_rgba >> 24) & 0xFF) as f32;
    let dg = ((faint_rgba >> 16) & 0xFF) as f32;
    let db = ((faint_rgba >> 8) & 0xFF) as f32;
    let da_scale = (faint_rgba & 0xFF) as f32 / 255.0;

    let pixel_count = ink_mask.alpha.len().min(faint_mask.alpha.len());
    let mut pixels = vec![0u8; pixel_count * 4];
    for ((&ink_cov, &faint_cov), dst) in ink_mask
        .alpha
        .iter()
        .zip(faint_mask.alpha.iter())
        .zip(pixels.as_chunks_mut::<4>().0.iter_mut())
    {
        let sa = (f32::from(ink_cov) / 255.0) * sa_scale;
        let da = (f32::from(faint_cov) / 255.0) * da_scale;
        let out_a = sa + da * (1.0 - sa);
        if out_a > 1e-4 {
            let inv = 1.0 / out_a;
            dst[0] = ((sr * sa + dr * da * (1.0 - sa)) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[1] = ((sg * sa + dg * da * (1.0 - sa)) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[2] = ((sb * sa + db * da * (1.0 - sa)) * inv)
                .round()
                .clamp(0.0, 255.0) as u8;
            dst[3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    ImageSrc::rgba(ink_mask.width, ink_mask.height, pixels)
}

/// Tints a pre-rasterized 24×24 Lucide stroke icon into a colored [`ImageSrc`].
#[must_use]
pub fn stroke_icon(icon: IconMask, color_rgba: u32, _size_px: u32) -> ImageSrc {
    tint_mask(icon, color_rgba)
}

/// Renders a crisp pre-rasterized Lucide stroke icon element at `size_px`
/// tinted with `ink_rgba` (`0xRRGGBBAA`).
#[must_use]
pub fn stroke_icon_sized(icon: IconMask, size_px: f32, ink_rgba: u32) -> AnyElement {
    image(tint_mask(icon, ink_rgba))
        .w(px(size_px))
        .h(px(size_px))
        .into_element()
}

/// Renders a crisp pre-rasterized Lucide stroke icon element at `size_px`
/// driven by a reactive [`Hsla`] color closure.
#[must_use]
pub fn reactive_icon(
    icon: IconMask,
    size_px: f32,
    color: impl Fn() -> Hsla + 'static,
) -> AnyElement {
    image(move || tint_mask(icon, hsla_to_rgba_u32(color())))
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .into_element()
}

// ---------------------------------------------------------------------------
// Pre-rasterized Lucide 24×24 (@2x = 48×48px) icon masks
// ---------------------------------------------------------------------------

/// OCR / text scan icon (`scan-text`).
pub const ICON_SCAN_TEXT: IconMask = IconMask::icon_48(generated_masks::SCAN_TEXT);
/// Alias for [`ICON_SCAN_TEXT`] used by Smart Pin controls.
pub const ICON_OCR: IconMask = ICON_SCAN_TEXT;
/// Copy to clipboard icon (`copy`).
pub const ICON_COPY: IconMask = IconMask::icon_48(generated_masks::COPY);
/// Save / download icon (`download`).
pub const ICON_DOWNLOAD: IconMask = IconMask::icon_48(generated_masks::DOWNLOAD);
/// Alias for [`ICON_DOWNLOAD`] used by Smart Pin and Scroll Capture controls.
pub const ICON_SAVE: IconMask = ICON_DOWNLOAD;
/// Close / dismiss icon (`x`).
pub const ICON_CLOSE: IconMask = IconMask::icon_48(generated_masks::CLOSE);
/// Ellipsis trigger icon (`ellipsis`).
pub const ICON_ELLIPSIS: IconMask = IconMask::icon_48(generated_masks::ELLIPSIS);
/// Push-pin icon (`pin`).
pub const ICON_PIN: IconMask = IconMask::icon_48(generated_masks::PIN);
/// Pause icon (`pause`).
pub const ICON_PAUSE: IconMask = IconMask::icon_48(generated_masks::PAUSE);
/// Play icon (`play`).
pub const ICON_PLAY: IconMask = IconMask::icon_48(generated_masks::PLAY);
/// Scroll capture icon (`chevrons-down`).
pub const ICON_SCROLL: IconMask = IconMask::icon_48(generated_masks::SCROLL);
/// Undo icon (`undo-2`).
pub const ICON_UNDO: IconMask = IconMask::icon_48(generated_masks::UNDO);
/// Redo icon (`redo-2`).
pub const ICON_REDO: IconMask = IconMask::icon_48(generated_masks::REDO);
/// Reset transform icon (`rotate-ccw`).
pub const ICON_ROTATE_CCW: IconMask = IconMask::icon_48(generated_masks::ROTATE_CCW);
/// Select / pointer icon (`mouse-pointer`).
pub const ICON_POINTER: IconMask = IconMask::icon_48(generated_masks::POINTER);
/// Rectangle icon (`square`).
pub const ICON_SQUARE: IconMask = IconMask::icon_48(generated_masks::SQUARE);
/// Ellipse icon (`circle`).
pub const ICON_CIRCLE: IconMask = IconMask::icon_48(generated_masks::CIRCLE);
/// Line icon.
pub const ICON_SLASH: IconMask = IconMask::icon_48(generated_masks::SLASH);
/// Arrow icon (`arrow-up-right`).
pub const ICON_ARROW_UP_RIGHT: IconMask = IconMask::icon_48(generated_masks::ARROW_UP_RIGHT);
/// Pen icon (`pencil`).
pub const ICON_PENCIL: IconMask = IconMask::icon_48(generated_masks::PENCIL);
/// Highlighter icon (`highlighter`).
pub const ICON_HIGHLIGHTER: IconMask = IconMask::icon_48(generated_masks::HIGHLIGHTER);
/// Text tool icon (`type`).
pub const ICON_TYPE: IconMask = IconMask::icon_48(generated_masks::TYPE);
/// Pointer click icon (`mouse-pointer-click`).
pub const ICON_CLICK: IconMask = IconMask::icon_48(generated_masks::CLICK);
/// Keyboard icon (`keyboard`).
pub const ICON_KEYBOARD: IconMask = IconMask::icon_48(generated_masks::KEYBOARD);
/// Sliders horizontal icon (`sliders-horizontal`).
pub const ICON_SLIDERS_HORIZONTAL: IconMask =
    IconMask::icon_48(generated_masks::SLIDERS_HORIZONTAL);
/// Paintbrush icon (`paintbrush`).
pub const ICON_PAINTBRUSH: IconMask = IconMask::icon_48(generated_masks::PAINTBRUSH);
/// Shield check icon (`shield-check`).
pub const ICON_SHIELD_CHECK: IconMask = IconMask::icon_48(generated_masks::SHIELD_CHECK);
/// Folder icon (`folder`).
pub const ICON_FOLDER: IconMask = IconMask::icon_48(generated_masks::FOLDER);
/// Chevron up icon (`chevron-up`).
pub const ICON_CHEVRON_UP: IconMask = IconMask::icon_48(generated_masks::CHEVRON_UP);
/// Chevron down icon (`chevron-down`).
pub const ICON_CHEVRON_DOWN: IconMask = IconMask::icon_48(generated_masks::CHEVRON_DOWN);
/// Circle check icon (`circle-check`).
pub const ICON_CIRCLE_CHECK: IconMask = IconMask::icon_48(generated_masks::CIRCLE_CHECK);
/// Numbered step badge icon (circled `1`).
pub const ICON_NUMBERED_STEP: IconMask = IconMask::icon_48(generated_masks::NUMBERED_STEP);
/// Mosaic checkerboard primary cells mask.
pub const ICON_MOSAIC_INK: IconMask = IconMask::icon_48(generated_masks::MOSAIC_INK);
/// Mosaic checkerboard secondary cells mask.
pub const ICON_MOSAIC_FAINT: IconMask = IconMask::icon_48(generated_masks::MOSAIC_FAINT);
/// Spotlight outer frame + inner cutout stroke mask.
pub const ICON_SPOTLIGHT_INK: IconMask = IconMask::icon_48(generated_masks::SPOTLIGHT_INK);
/// Spotlight dimmed outer fill mask.
pub const ICON_SPOTLIGHT_FAINT: IconMask = IconMask::icon_48(generated_masks::SPOTLIGHT_FAINT);
/// Fill-mode outer rounded rectangle stroke mask.
pub const ICON_FILL_OUTLINE: IconMask = IconMask::icon_48(generated_masks::FILL_OUTLINE);
/// Fill-mode interior rounded rectangle fill mask.
pub const ICON_FILL_INTERIOR: IconMask = IconMask::icon_48(generated_masks::FILL_INTERIOR);
/// Blur droplet stroke mask (`droplet`).
pub const ICON_DROPLET: IconMask = IconMask::icon_48(generated_masks::DROPLET);
/// Dashed area selection stroke mask (`square-dashed`).
pub const ICON_SQUARE_DASHED: IconMask = IconMask::icon_48(generated_masks::SQUARE_DASHED);
/// Unmuted speaker icon (`volume-2`).
pub const ICON_VOLUME_ON: IconMask = IconMask::icon_48(generated_masks::VOLUME_ON);
/// Muted speaker icon (`volume-x`).
pub const ICON_VOLUME_OFF: IconMask = IconMask::icon_48(generated_masks::VOLUME_OFF);
/// Solid circular record dot mask.
pub const ICON_RECORD_DOT: IconMask = IconMask::icon_48(generated_masks::RECORD_DOT);
/// 18×18pt macOS menu bar tray swift (`Apus`) pre-rasterized mask (`@2x` = 36×36px).
pub const ICON_TRAY_VIEWFINDER: IconMask = IconMask::icon_36(generated_masks::TRAY_VIEWFINDER);
/// True vector SVG markup for the macOS menu bar tray swift (`Apus`) icon.
///
/// Loaded through `ImageSrc::svg_markup` with NSH's `svg` feature enabled so
/// `nsh-platform-macos` marks it as `Natural::Vector` (`NSImage.setTemplate(true)`),
/// automatically scaling cleanly at `@1x`/`@2x` and adapting to macOS Light/Dark
/// mode and desktop wallpaper vibrancy.
pub const TRAY_APUS_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="18" viewBox="0 0 18 18"><path fill="#000000" d="M16.4 6.6C14.8 5.5 13 5.3 11.4 5.8C9.2 3.2 6.4 1.9 3.8 1.8C6.2 3.8 7.4 6 7.4 8.1C5 8.8 3 9.6 1.6 10.4L4.8 11.3L2.5 13.8C4.6 12.7 6.4 11.8 7.9 11.3C9.2 13.2 9.8 14.8 10.2 16.2C12 13.8 12.8 11 12.6 8.6C14 8.2 15.3 7.5 16.4 6.6Z"/></svg>"##;
