//! Shared semantic surface tokens, concentric nested radius geometry,
//! fast-out motion helpers, and NSH theme integration for Apus.
//!
//! Follows Apple / Linear / Raycast neutral monochrome restraint:
//! - Deep neutral graphite surfaces + 1px translucent hairline borders
//! - Zero saturated gradients or "AI purple/blue" chrome
//! - Exact concentric nested radii (`outer_radius = inner_radius + padding`)
//! - Fast-out 120-150ms animations for floating entrances; 0ms for high-frequency
//!   keyboard and scroll actions.

use apus_core::settings::ThemePreference;
use nsh_core::platform::Appearance;
use nsh_core::prelude::{BoxShadow, Hsla, px, rgba};

/// Resolved monochrome surface palette for Apus's floating macOS chrome,
/// adapting cleanly between Dark and Light system appearances.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SurfaceTheme {
    /// `true` when using the dark graphite palette.
    pub is_dark: bool,
    /// Primary frosted surface (`0xRRGGBBAA`).
    pub bg: u32,
    /// Subtle translucent trigger surface (`0xRRGGBBAA`).
    pub bg_subtle: u32,
    /// 1px outer hairline border (`0xRRGGBBAA`).
    pub hairline: u32,
    /// 1px inner active hairline border (`0xRRGGBBAA`).
    pub hairline_active: u32,
    /// 1px vertical toolbar divider (`0xRRGGBBAA`).
    pub divider: u32,
    /// Primary icon & label ink (`0xRRGGBBAA`).
    pub ink_primary: u32,
    /// High-contrast ink for active states (`0xRRGGBBAA`).
    pub ink_strong: u32,
    /// Secondary muted ink (`0xRRGGBBAA`).
    pub ink_muted: u32,
    /// Disabled icon ink (`0xRRGGBBAA`).
    pub ink_disabled: u32,
    /// Faint icon accent (e.g. checkerboard cells) (`0xRRGGBBAA`).
    pub icon_faint: u32,
    /// Subtle neutral hover fill (`0xRRGGBBAA`).
    pub hover_bg: u32,
    /// Tactile `:active` press fill (`0xRRGGBBAA`).
    pub press_bg: u32,
    /// Selected tool fill (`0xRRGGBBAA`).
    pub active_bg: u32,
    /// Restrained macOS system blue primary CTA surface (`0xRRGGBBAA`).
    pub cta_bg: u32,
    /// Primary CTA hover surface (`0xRRGGBBAA`).
    pub cta_hover_bg: u32,
    /// Primary CTA `:active` press surface (`0xRRGGBBAA`).
    pub cta_press_bg: u32,
    /// Primary CTA pure white ink (`0xRRGGBBAA`).
    pub cta_ink: u32,
    /// Neutral 1px Smart Pin outer hairline (`0xRRGGBBAA`).
    pub pin_border: u32,
}

impl SurfaceTheme {
    /// Deep neutral graphite floating chrome (`#18181B` @ 92% alpha).
    #[must_use]
    pub const fn dark() -> Self {
        Self {
            is_dark: true,
            bg: surface::BG,
            bg_subtle: surface::BG_SUBTLE,
            hairline: surface::HAIRLINE,
            hairline_active: surface::HAIRLINE_ACTIVE,
            divider: surface::DIVIDER,
            ink_primary: surface::INK_PRIMARY,
            ink_strong: surface::INK_STRONG,
            ink_muted: surface::INK_MUTED,
            ink_disabled: surface::INK_DISABLED,
            icon_faint: 0xF4F4F538,
            hover_bg: surface::HOVER_BG,
            press_bg: surface::PRESS_BG,
            active_bg: surface::ACTIVE_BG,
            cta_bg: surface::CTA_BG,
            cta_hover_bg: surface::CTA_HOVER_BG,
            cta_press_bg: surface::CTA_PRESS_BG,
            cta_ink: surface::CTA_INK,
            pin_border: surface::PIN_BORDER,
        }
    }

    /// Bright translucent neutral white floating chrome (`#FFFFFF` @ 93% alpha)
    /// with crisp 1px dark hairline borders.
    #[must_use]
    pub const fn light() -> Self {
        Self {
            is_dark: false,
            bg: 0xFFFFFFED,
            bg_subtle: 0xFFFFFFCC,
            hairline: 0x0000001F,
            hairline_active: 0x0000002B,
            divider: 0x0000001A,
            ink_primary: 0x18181BFF,
            ink_strong: 0x09090BFF,
            ink_muted: 0x71717AFF,
            ink_disabled: 0x18181B3D,
            icon_faint: 0x18181B38,
            hover_bg: 0x0000000F,
            press_bg: 0x0000001F,
            active_bg: 0x00000017,
            cta_bg: 0x007AFFFF,
            cta_hover_bg: 0x1A85FFFF,
            cta_press_bg: 0x0062CCFF,
            cta_ink: 0xFFFFFFFF,
            pin_border: 0x00000026,
        }
    }

    /// Selects the dark or light palette directly from a boolean flag, honoring
    /// the system "Reduce transparency" / "Increase contrast" preference.
    #[must_use]
    pub fn from_is_dark(is_dark: bool) -> Self {
        let base = if is_dark { Self::dark() } else { Self::light() };
        base.with_reduced_transparency(reduced_transparency_enabled())
    }

    /// Returns a copy of this palette hardened for "Reduce transparency" /
    /// "Increase contrast" (100% opaque backgrounds and higher-contrast borders).
    #[must_use]
    pub const fn with_reduced_transparency(mut self, reduce_transparency: bool) -> Self {
        if !reduce_transparency {
            return self;
        }
        if self.is_dark {
            self.bg = 0x18181BFF;
            self.bg_subtle = 0x222226FF;
            self.hairline = 0xFFFFFF45;
            self.hairline_active = 0xFFFFFF66;
            self.divider = 0xFFFFFF33;
            self.pin_border = 0xFFFFFF4D;
        } else {
            self.bg = 0xFFFFFFFF;
            self.bg_subtle = 0xF4F4F5FF;
            self.hairline = 0x0000003D;
            self.hairline_active = 0x0000005C;
            self.divider = 0x0000002E;
            self.pin_border = 0x00000047;
        }
        self
    }

    /// Resolves a [`ThemePreference`] against the current host OS appearance
    /// and accessibility transparency settings.
    #[must_use]
    pub fn resolve(pref: ThemePreference) -> Self {
        let base = if resolve_is_dark(pref) {
            Self::dark()
        } else {
            Self::light()
        };
        base.with_reduced_transparency(reduced_transparency_enabled())
    }

    /// Converts a packed `0xRRGGBBAA` color token to an NSH [`Hsla`].
    #[must_use]
    pub fn hsla(packed: u32) -> Hsla {
        rgba(packed).into()
    }
}

/// Resolves whether dark mode should be active for a [`ThemePreference`].
///
/// When called inside a live NSH engine (app or headless test), `System`
/// subscribes reactively to [`nsh_core::prelude::dark()`] so open windows
/// repaint immediately on macOS Light/Dark appearance toggles.
#[must_use]
pub fn resolve_is_dark(pref: ThemePreference) -> bool {
    match pref {
        ThemePreference::Dark => true,
        ThemePreference::Light => false,
        ThemePreference::System => {
            if nsh_core::prelude::try_os().is_some() {
                nsh_core::prelude::dark()
            } else {
                apus_platform::services::system_prefers_dark_mode()
            }
        }
    }
}

/// Converts Apus's [`ThemePreference`] to NSH's [`Appearance`].
#[must_use]
pub const fn to_nsh_appearance(pref: ThemePreference) -> Appearance {
    match pref {
        ThemePreference::Dark => Appearance::Dark,
        ThemePreference::Light => Appearance::Light,
        ThemePreference::System => Appearance::System,
    }
}

/// Applies Apus's [`ThemePreference`] to the NSH engine color scheme.
pub fn apply_theme_preference(pref: ThemePreference) {
    nsh_core::prelude::set_color_scheme(to_nsh_appearance(pref));
}

/// Neutral monochrome surface palette for floating dark macOS chrome.
pub mod surface {
    /// Primary frosted dark graphite surface (`#18181B` @ 92% alpha).
    pub const BG: u32 = 0x18181BEB;
    /// Subtle translucent trigger surface (`#18181B` @ 72% alpha).
    pub const BG_SUBTLE: u32 = 0x18181BB8;
    /// 1px outer hairline highlight (`white` @ 14% alpha).
    pub const HAIRLINE: u32 = 0xFFFFFF24;
    /// 1px inner active hairline (`white` @ 16% alpha).
    pub const HAIRLINE_ACTIVE: u32 = 0xFFFFFF29;
    /// 1px vertical toolbar divider (`white` @ 12% alpha).
    pub const DIVIDER: u32 = 0xFFFFFF1F;

    /// Primary icon & label ink (`#F4F4F5`).
    pub const INK_PRIMARY: u32 = 0xF4F4F5FF;
    /// Pure white ink for active states.
    pub const INK_STRONG: u32 = 0xFFFFFFFF;
    /// Secondary muted ink (`#A1A1AA`).
    pub const INK_MUTED: u32 = 0xA1A1AAFF;
    /// Disabled icon ink (`white` @ 24% alpha).
    pub const INK_DISABLED: u32 = 0xFFFFFF3D;

    /// Subtle neutral hover fill (`white` @ 9% alpha).
    pub const HOVER_BG: u32 = 0xFFFFFF17;
    /// Tactile `:active` press fill (`white` @ 18% alpha).
    pub const PRESS_BG: u32 = 0xFFFFFF2E;
    /// Selected tool fill (`white` @ 16% alpha).
    pub const ACTIVE_BG: u32 = 0xFFFFFF29;

    /// Restrained macOS system blue primary CTA surface (`#0A84FF`).
    pub const CTA_BG: u32 = 0x0A84FFFF;
    /// Primary CTA hover surface (`#2292FF`).
    pub const CTA_HOVER_BG: u32 = 0x2292FFFF;
    /// Primary CTA `:active` press surface (`#0071E3`).
    pub const CTA_PRESS_BG: u32 = 0x0071E3FF;
    /// Primary CTA pure white ink (`#FFFFFF`).
    pub const CTA_INK: u32 = 0xFFFFFFFF;

    /// Neutral 1px Smart Pin outer hairline (`white` @ 16% alpha).
    pub const PIN_BORDER: u32 = 0xFFFFFF29;
}

/// Exact concentric nested radius and compact desktop density constants.
pub mod metrics {
    /// Capture capsule inner padding (`4px`).
    pub const CAPSULE_PAD: f32 = 4.0;
    /// Capture capsule inner button radius (`6px`).
    pub const CAPSULE_INNER_RADIUS: f32 = 6.0;
    /// Capture capsule outer radius (`6 + 4 = 10px`).
    pub const CAPSULE_OUTER_RADIUS: f32 = CAPSULE_INNER_RADIUS + CAPSULE_PAD;
    /// Capture capsule desktop button size (`30x30px`, within 28-32px range).
    pub const CAPSULE_BTN_SIZE: f32 = 30.0;

    /// Smart Pin floating window outer radius (`10px`).
    pub const PIN_WINDOW_RADIUS: f32 = 10.0;
    /// Smart Pin micro-toolbar inner padding (`4px`).
    pub const PIN_BAR_PAD: f32 = 4.0;
    /// Smart Pin micro-toolbar inner button radius (`6px`).
    pub const PIN_BAR_INNER_RADIUS: f32 = 6.0;
    /// Smart Pin micro-toolbar outer radius (`6 + 4 = 10px`).
    pub const PIN_BAR_OUTER_RADIUS: f32 = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD;
    /// Smart Pin micro-toolbar button size (`28x28px`).
    pub const PIN_BAR_BTN_SIZE: f32 = 28.0;
    /// Smart Pin hover `...` trigger diameter (`26x26px`).
    pub const PIN_TRIGGER_SIZE: f32 = 26.0;
}

/// Motion timing constants (strictly within 120-180ms fast-out budget).
pub mod motion {
    /// Inline capture capsule entrance duration (`150ms`).
    pub const TOOLBAR_ENTER_MS: u64 = 150;
    /// Secondary attribute strip (colors / mosaic modes) reveal duration (`120ms`).
    pub const SUBBAR_ENTER_MS: u64 = 120;
    /// Smart Pin micro-toolbar entrance duration (`140ms`).
    pub const PIN_MENU_ENTER_MS: u64 = 140;
}

/// Soft diffused drop shadow giving floating capsules crisp depth over light or dark wallpapers.
#[must_use]
pub fn floating_capsule_shadow_for(is_dark: bool) -> Vec<BoxShadow> {
    let (primary_alpha, secondary_alpha) = if is_dark {
        (0x00000073, 0x00000040)
    } else {
        (0x0000002E, 0x00000018)
    };
    vec![
        BoxShadow {
            offset_x: px(0.0),
            offset_y: px(8.0),
            blur: px(20.0),
            spread: px(0.0),
            color: rgba(primary_alpha).into(),
            inset: false,
        },
        BoxShadow {
            offset_x: px(0.0),
            offset_y: px(2.0),
            blur: px(6.0),
            spread: px(0.0),
            color: rgba(secondary_alpha).into(),
            inset: false,
        },
    ]
}

/// Soft diffused dark drop shadow giving floating capsules crisp depth over dark wallpapers.
#[must_use]
pub fn floating_capsule_shadow() -> Vec<BoxShadow> {
    floating_capsule_shadow_for(true)
}

/// Strong quartic fast-out easing curve approximating `cubic-bezier(0.23, 1, 0.32, 1)`.
#[must_use]
pub fn fast_out_ease(t: f32) -> f32 {
    let inv = 1.0 - t.clamp(0.0, 1.0);
    1.0 - inv * inv * inv * inv
}

/// Returns `true` when the system "Reduce motion" accessibility preference is enabled.
///
/// Inside a live NSH engine (app or headless test), subscribes reactively to
/// [`nsh_core::prelude::reduce_motion()`] so animated components respond
/// immediately to OS accessibility toggles.
#[must_use]
pub fn reduced_motion_enabled() -> bool {
    if nsh_core::prelude::try_os().is_some() {
        nsh_core::prelude::reduce_motion()
    } else {
        apus_platform::prefers_reduced_motion()
    }
}

/// Returns `true` when the system "Reduce transparency" or "Increase contrast"
/// accessibility preference is enabled.
#[must_use]
pub fn reduced_transparency_enabled() -> bool {
    apus_platform::prefers_reduced_transparency()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_transparency_enforces_opaque_backgrounds_and_stronger_borders() {
        let dark_trans = SurfaceTheme::dark();
        let dark_solid = dark_trans.with_reduced_transparency(true);
        assert_eq!(dark_solid.bg & 0xFF, 0xFF);
        assert_eq!(dark_solid.bg_subtle & 0xFF, 0xFF);
        assert!((dark_solid.hairline & 0xFF) > (dark_trans.hairline & 0xFF));

        let light_trans = SurfaceTheme::light();
        let light_solid = light_trans.with_reduced_transparency(true);
        assert_eq!(light_solid.bg & 0xFF, 0xFF);
        assert_eq!(light_solid.bg_subtle & 0xFF, 0xFF);
        assert!((light_solid.hairline & 0xFF) > (light_trans.hairline & 0xFF));
    }

    #[test]
    fn fast_out_ease_is_bounded() {
        assert!((fast_out_ease(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((fast_out_ease(1.0) - 1.0).abs() < f32::EPSILON);
        assert!(fast_out_ease(0.5) > 0.9);
    }
}
