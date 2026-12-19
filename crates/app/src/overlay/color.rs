//! Pixel loupe color formatting (`HEX`, `RGB`, `HSL`) and RGBA8 backdrop helpers.

use std::sync::Arc;

use apus_core::image::{PixelFormat, RgbaColor, bgra_to_rgba_vec};
use apus_platform::CapturedFrame;

/// Display format for the pixel loupe color readout (`Shift` cycles).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ColorFormat {
    /// Uppercase `#RRGGBB`.
    #[default]
    Hex,
    /// `rgb(R, G, B)`.
    Rgb,
    /// `hsl(H, S%, L%)`.
    Hsl,
}

impl ColorFormat {
    /// Cycles `Hex -> Rgb -> Hsl -> Hex`.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Hex => Self::Rgb,
            Self::Rgb => Self::Hsl,
            Self::Hsl => Self::Hex,
        }
    }

    /// Formats `color` according to this readout format.
    #[must_use]
    pub fn format(self, color: RgbaColor) -> String {
        match self {
            Self::Hex => color.to_hex(),
            Self::Rgb => color.to_rgb_string(),
            Self::Hsl => format_hsl(color),
        }
    }

    /// Short uppercase format tag shown in the loupe pill.
    #[must_use]
    pub const fn tag(self) -> &'static str {
        match self {
            Self::Hex => "HEX",
            Self::Rgb => "RGB",
            Self::Hsl => "HSL",
        }
    }
}

/// Formats an [`RgbaColor`] as `hsl(H, S%, L%)`.
#[must_use]
pub fn format_hsl(color: RgbaColor) -> String {
    let r = f64::from(color.r) / 255.0;
    let g = f64::from(color.g) / 255.0;
    let b = f64::from(color.b) / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let delta = max - min;
    let l = (max + min) * 0.5;

    let (h, s) = if delta < 1e-9 {
        (0.0, 0.0)
    } else {
        let s = delta / (1.0 - (2.0 * l - 1.0).abs()).max(1e-9);
        let h_raw = if (max - r).abs() < 1e-9 {
            ((g - b) / delta).rem_euclid(6.0)
        } else if (max - g).abs() < 1e-9 {
            (b - r) / delta + 2.0
        } else {
            (r - g) / delta + 4.0
        };
        (h_raw * 60.0, s)
    };

    format!(
        "hsl({}, {}%, {}%)",
        h.round() as u32 % 360,
        (s * 100.0).round() as u32,
        (l * 100.0).round() as u32
    )
}

/// Converts a [`CapturedFrame`] into tightly packed straight RGBA8 bytes
/// suitable for `nsh_core::element::ImageSrc::rgba`.
///
/// Reuses `PixelFormat::Rgba8` bytes directly without a swizzle pass, and
/// delegates `PixelFormat::Bgra8` conversion to `apus_core`'s parallel
/// swizzle helper.
#[must_use]
pub fn frame_to_rgba_arc(frame: &CapturedFrame) -> Arc<[u8]> {
    match frame.format {
        PixelFormat::Rgba8 => Arc::clone(&frame.pixels),
        PixelFormat::Bgra8 => Arc::from(bgra_to_rgba_vec(&frame.pixels)),
    }
}
