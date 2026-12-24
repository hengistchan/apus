//! Shared frosted-glass capsule primitives and interactive button builders for
//! the capture overlay toolbar and its secondary strips.

use nsh_base::button;
use nsh_core::GlassEffect;
use nsh_core::element::{ComponentBuilder, ImageSrc};
use nsh_core::prelude::{
    AnyElement, Cursor, Interactive, IntoElement, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, Memo, ParentElement, Styled, image, os_version, px,
    rgba, text, try_os, view,
};

use crate::theme::{
    SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_transparency_enabled,
};
use crate::ui::{tooltip_pill, tooltip_pill_reactive};

pub(super) const CAPSULE_ITEM_GAP: f64 = 2.0;
pub(super) const DIVIDER_OUTER_WIDTH: f64 = 7.0; // 1px line + 3px horizontal margin on each side
pub(super) const SWATCH_BTN_SIZE: f32 = 24.0;
pub(super) const SIZE_DOT_DIAMETERS: [f32; 3] = [5.0, 8.0, 11.0];

/// Builds a frosted macOS capsule container with concentric outer radius and
/// drop shadow.
pub(super) fn capsule_container(theme: SurfaceTheme) -> nsh_core::prelude::View {
    let mut box_view = view()
        .flex_row()
        .items_center()
        .gap(px(CAPSULE_ITEM_GAP as f32))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark));

    if !reduced_transparency_enabled() {
        let macos_major = if try_os().is_some() {
            os_version().0
        } else {
            15
        };
        if macos_major >= 26 {
            // Liquid Glass on macOS 26+; backdropFilter is the fallback on older hosts.
            box_view = box_view
                .glass_effect(GlassEffect::Regular)
                .backdrop_blur(px(24.0));
        } else {
            let mut backdrop = MacOsBackdrop::default();
            backdrop.material = MacOsBackdropMaterial::HudWindow;
            backdrop.blending = MacOsBackdropBlending::WithinWindow;
            backdrop.state = MacOsBackdropState::Active;
            box_view = box_view.macos_backdrop(backdrop);
        }
    }
    box_view
}

/// Interactive state flags for a toolbar button.
#[derive(Clone, Copy, Default)]
pub(super) struct ButtonState {
    pub(super) active: bool,
    pub(super) disabled: bool,
}

impl ButtonState {
    pub(super) const NORMAL: Self = Self {
        active: false,
        disabled: false,
    };

    pub(super) const fn active(active: bool) -> Self {
        Self {
            active,
            disabled: false,
        }
    }

    pub(super) const fn disabled(disabled: bool) -> Self {
        Self {
            active: false,
            disabled,
        }
    }
}

/// Square icon-only toolbar button (`30×30px`) with hover & `:active` feedback.
pub(super) fn icon_button(
    test_id: &'static str,
    icon_src: ImageSrc,
    icon_size: f32,
    tooltip: &str,
    state: ButtonState,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let ButtonState { active, disabled } = state;
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };

    let hover_bg = if active {
        theme.active_bg
    } else {
        theme.hover_bg
    };
    let press_bg = theme.press_bg;
    button()
        .test_id(test_id)
        .disabled(disabled)
        .accessibility_label(Some(tooltip.to_string().into()))
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .tooltip(tooltip_pill(tooltip, theme))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .on_press(move |_: &()| on_press())
        .child(image(icon_src).w(px(icon_size)).h(px(icon_size)))
        .into_element()
}

/// Icon + compact label toolbar button (e.g. OCR) with hover & `:active` feedback.
pub(super) fn icon_label_button(
    test_id: &'static str,
    icon_src: ImageSrc,
    label: &str,
    tooltip: &str,
    active: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let ink = if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };
    let hover_bg = if active {
        theme.active_bg
    } else {
        theme.hover_bg
    };
    let press_bg = theme.press_bg;

    button()
        .test_id(test_id)
        .accessibility_label(Some(tooltip.to_string().into()))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &()| on_press())
        .child(image(icon_src).w(px(14.0)).h(px(14.0)))
        .child(
            text(label.to_string())
                .text_size(px(12.0))
                .text_color(rgba(ink)),
        )
        .into_element()
}

/// Reactive variant of [`icon_label_button`] that updates active highlight,
/// border, and icon/label ink in place without remounting the toolbar capsule.
pub(super) fn icon_label_button_reactive(
    test_id: &'static str,
    icons: (ImageSrc, ImageSrc),
    label: &str,
    tooltip: &str,
    active: Memo<bool>,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let (icon_inactive, icon_active) = icons;
    let press_bg = theme.press_bg;
    let active_bg = theme.active_bg;
    let hover_bg = theme.hover_bg;
    let hairline_active = theme.hairline_active;
    let ink_strong = theme.ink_strong;
    let ink_primary = theme.ink_primary;

    button()
        .test_id(test_id)
        .accessibility_label(Some(tooltip.to_string().into()))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(move || rgba(if active.get() { active_bg } else { 0x00000000 }))
        .border_1()
        .border_color(move || {
            rgba(if active.get() {
                hairline_active
            } else {
                0x00000000
            })
        })
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(if active.get() { active_bg } else { hover_bg })))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(hairline_active)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &()| on_press())
        .child(
            image(move || {
                if active.get() {
                    icon_active.clone()
                } else {
                    icon_inactive.clone()
                }
            })
            .w(px(14.0))
            .h(px(14.0)),
        )
        .child(
            text(label.to_string())
                .text_size(px(12.0))
                .text_color(move || {
                    rgba(if active.get() {
                        ink_strong
                    } else {
                        ink_primary
                    })
                }),
        )
        .into_element()
}

/// Compact text pill toolbar button (e.g. `35%`, `MP4`, `Pixel`, `All`) with
/// hover & `:active` feedback.
pub(super) fn tool_button(
    test_id: &'static str,
    label: &str,
    tooltip: &str,
    active: bool,
    disabled: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let ink = if disabled {
        theme.ink_disabled
    } else if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };

    let mut btn = button()
        .test_id(test_id)
        .disabled(disabled)
        .accessibility_label(Some(tooltip.to_string().into()))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .min_w(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .tooltip(tooltip_pill(tooltip, theme))
        .child(
            text(label.to_string())
                .text_size(px(12.0))
                .text_color(rgba(ink)),
        );

    if !disabled {
        let hover_bg = if active {
            theme.active_bg
        } else {
            theme.hover_bg
        };
        let press_bg = theme.press_bg;
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(move |s| s.bg(rgba(hover_bg)))
            .active(move |s| s.bg(rgba(press_bg)))
            .on_press(move |_: &()| on_press());
    }

    btn.into_element()
}

/// Reactive variant of [`tool_button`] that updates active highlight, label,
/// tooltip, and text color in place without remounting its parent capsule.
pub(super) fn tool_button_reactive(
    test_id: &'static str,
    label_fn: impl Fn() -> &'static str + 'static,
    tooltip_fn: impl Fn() -> &'static str + 'static,
    active: Memo<bool>,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let active_bg = theme.active_bg;
    let hover_bg = theme.hover_bg;
    let press_bg = theme.press_bg;
    let hairline_active = theme.hairline_active;
    let ink_strong = theme.ink_strong;
    let ink_primary = theme.ink_primary;
    let tooltip_fn = std::rc::Rc::new(tooltip_fn);
    let tooltip_a11y = std::rc::Rc::clone(&tooltip_fn);
    let tooltip_view = std::rc::Rc::clone(&tooltip_fn);

    button()
        .test_id(test_id)
        .accessibility_label(move || nsh_core::prelude::SharedString::from(tooltip_a11y()))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .min_w(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(move || rgba(if active.get() { active_bg } else { 0x00000000 }))
        .border_1()
        .border_color(move || {
            rgba(if active.get() {
                hairline_active
            } else {
                0x00000000
            })
        })
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(if active.get() { active_bg } else { hover_bg })))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(hairline_active)))
        .tooltip(tooltip_pill_reactive(move || tooltip_view(), theme))
        .on_press(move |_: &()| on_press())
        .child(text(label_fn).text_size(px(12.0)).text_color(move || {
            rgba(if active.get() {
                ink_strong
            } else {
                ink_primary
            })
        }))
        .into_element()
}

/// Proportional dot button (`5px / 8px / 11px`) for stroke, brush, font, and
/// mosaic block size presets.
pub(super) fn size_dot_button(
    test_id: &'static str,
    dot_diameter: f32,
    tooltip: &str,
    active: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg_color = if active { theme.active_bg } else { 0x00000000 };
    let border = if active {
        theme.hairline_active
    } else {
        0x00000000
    };
    let dot_color = if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };
    let hover_bg = if active {
        theme.active_bg
    } else {
        theme.hover_bg
    };
    let press_bg = theme.press_bg;

    button()
        .test_id(test_id)
        .accessibility_label(Some(tooltip.to_string().into()))
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .border_1()
        .border_color(rgba(border))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &()| on_press())
        .child(
            view()
                .w(px(dot_diameter))
                .h(px(dot_diameter))
                .rounded(px(dot_diameter * 0.5))
                .bg(rgba(dot_color)),
        )
        .into_element()
}

/// Primary CTA button (Copy / Copy Text / Start Recording) with optional icon,
/// hover, and `:active` feedback.
pub(super) fn cta_button(
    test_id: &'static str,
    icon_src: Option<ImageSrc>,
    label: &str,
    tooltip: &str,
    theme: SurfaceTheme,
    accent_override: Option<(u32, u32, u32)>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let (bg_color, hover_bg, press_bg) =
        accent_override.unwrap_or((theme.cta_bg, theme.cta_hover_bg, theme.cta_press_bg));

    let mut btn = button()
        .test_id(test_id)
        .accessibility_label(Some(tooltip.to_string().into()))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(rgba(bg_color))
        .cursor(Cursor::Pointer)
        .hover(move |s| s.bg(rgba(hover_bg)))
        .active(move |s| s.bg(rgba(press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .tooltip(tooltip_pill(tooltip, theme))
        .on_press(move |_: &()| on_press());

    if let Some(src) = icon_src {
        btn = btn.child(image(src).w(px(13.0)).h(px(13.0)));
    }

    btn.child(
        text(label.to_string())
            .text_size(px(12.0))
            .text_color(rgba(theme.cta_ink)),
    )
    .into_element()
}

/// 1px vertical hairline divider inside a toolbar capsule.
pub(super) fn divider(theme: SurfaceTheme) -> AnyElement {
    view()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(theme.divider))
        .into_element()
}
