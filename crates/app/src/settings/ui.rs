//! Reusable `nsh-base` controls and semantic palette tokens for Preferences.

use apus_core::settings::ThemePreference;
use nsh_base::{button, link, switch};
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, FontWeight, Hsla, IntoElement, ParentElement, ReadSignal,
    SharedString, Styled, px, rgba, text, view,
};

use crate::theme::{SurfaceTheme, reduced_transparency_enabled};

pub(crate) use crate::icons::{
    ICON_CIRCLE_CHECK, ICON_KEYBOARD, ICON_PAINTBRUSH, ICON_SHIELD_CHECK, ICON_SLIDERS_HORIZONTAL,
    IconMask,
};

/// Renders a crisp pre-rasterized icon at `size_px` with a reactive color closure.
pub(crate) fn svg_icon(
    icon: IconMask,
    size_px: f32,
    color: impl Fn() -> Hsla + 'static,
) -> AnyElement {
    crate::icons::reactive_icon(icon, size_px, color)
}

/// Resolved monochrome desktop palette for the Preferences window, reacting
/// immediately to [`ThemePreference`] and accessibility transparency changes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PrefsPalette {
    pub background: Hsla,
    pub title_bar: Hsla,
    pub title_bar_border: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub muted_foreground: Hsla,
    pub border: Hsla,
    pub accent: Hsla,
    pub accent_foreground: Hsla,
    pub secondary: Hsla,
    pub secondary_hover: Hsla,
    pub secondary_active: Hsla,
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    pub primary_tint: Hsla,
    pub primary_border: Hsla,
    pub link: Hsla,
    pub info: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub switch_track_off: Hsla,
    pub switch_thumb: Hsla,
}

impl PrefsPalette {
    /// Resolves the Preferences palette from `pref` via [`SurfaceTheme`] while
    /// honoring system "Reduce transparency" / "Increase contrast" preferences.
    #[must_use]
    pub(crate) fn resolve(pref: ThemePreference) -> Self {
        let surface = SurfaceTheme::resolve(pref);
        Self::from_surface(surface, reduced_transparency_enabled())
    }

    /// Resolves the Preferences palette from `surface` and `reduce_transparency`.
    #[must_use]
    pub(crate) fn from_surface(surface: SurfaceTheme, reduce_transparency: bool) -> Self {
        if surface.is_dark {
            if reduce_transparency {
                Self {
                    background: rgba(0x141416FF).into(),
                    title_bar: rgba(0x18181BFF).into(),
                    title_bar_border: rgba(0xFFFFFF33).into(),
                    foreground: rgba(0xF4F4F5FF).into(),
                    muted: rgba(0x222226FF).into(),
                    muted_foreground: rgba(0xD4D4D8FF).into(),
                    border: rgba(0xFFFFFF45).into(),
                    accent: rgba(0x323236FF).into(),
                    accent_foreground: rgba(0xFFFFFFFF).into(),
                    secondary: rgba(0x27272AFF).into(),
                    secondary_hover: rgba(0x323236FF).into(),
                    secondary_active: rgba(0x3F3F46FF).into(),
                    primary: rgba(0x0A84FFFF).into(),
                    primary_hover: rgba(0x2292FFFF).into(),
                    primary_active: rgba(0x0071E3FF).into(),
                    primary_foreground: rgba(0xFFFFFFFF).into(),
                    primary_tint: rgba(0x0A84FF3D).into(),
                    primary_border: rgba(0x0A84FFFF).into(),
                    link: rgba(0x409CFFFF).into(),
                    info: rgba(0x38BDF8FF).into(),
                    success: rgba(0x4ADE80FF).into(),
                    warning: rgba(0xF59E0BFF).into(),
                    danger: rgba(0xF87171FF).into(),
                    switch_track_off: rgba(0x52525BFF).into(),
                    switch_thumb: rgba(0xFFFFFFFF).into(),
                }
            } else {
                Self {
                    background: rgba(0x141416FF).into(),
                    title_bar: rgba(0x18181BFF).into(),
                    title_bar_border: rgba(0xFFFFFF0D).into(),
                    foreground: rgba(0xF4F4F5EB).into(),
                    muted: rgba(0xFFFFFF0A).into(),
                    muted_foreground: rgba(0xFFFFFF9E).into(),
                    border: rgba(0xFFFFFF1A).into(),
                    accent: rgba(0xFFFFFF17).into(),
                    accent_foreground: rgba(0xFFFFFFFF).into(),
                    secondary: rgba(0xFFFFFF14).into(),
                    secondary_hover: rgba(0xFFFFFF1F).into(),
                    secondary_active: rgba(0xFFFFFF29).into(),
                    primary: rgba(0x0A84FFFF).into(),
                    primary_hover: rgba(0x2292FFFF).into(),
                    primary_active: rgba(0x0071E3FF).into(),
                    primary_foreground: rgba(0xFFFFFFFF).into(),
                    primary_tint: rgba(0x0A84FF24).into(),
                    primary_border: rgba(0x0A84FF61).into(),
                    link: rgba(0x409CFFFF).into(),
                    info: rgba(0x38BDF8FF).into(),
                    success: rgba(0x4ADE80D9).into(),
                    warning: rgba(0xF59E0BD9).into(),
                    danger: rgba(0xF87171FF).into(),
                    switch_track_off: rgba(0xFFFFFF24).into(),
                    switch_thumb: rgba(0xFFFFFFFF).into(),
                }
            }
        } else if reduce_transparency {
            Self {
                background: rgba(0xFFFFFFFF).into(),
                title_bar: rgba(0xF4F4F5FF).into(),
                title_bar_border: rgba(0x0000002E).into(),
                foreground: rgba(0x18181BFF).into(),
                muted: rgba(0xF4F4F5FF).into(),
                muted_foreground: rgba(0x3F3F46FF).into(),
                border: rgba(0x0000003D).into(),
                accent: rgba(0xE4E4E7FF).into(),
                accent_foreground: rgba(0x09090BFF).into(),
                secondary: rgba(0xF4F4F5FF).into(),
                secondary_hover: rgba(0xE4E4E7FF).into(),
                secondary_active: rgba(0xD4D4D8FF).into(),
                primary: rgba(0x007AFFFF).into(),
                primary_hover: rgba(0x1A85FFFF).into(),
                primary_active: rgba(0x0062CCFF).into(),
                primary_foreground: rgba(0xFFFFFFFF).into(),
                primary_tint: rgba(0x007AFF33).into(),
                primary_border: rgba(0x007AFFFF).into(),
                link: rgba(0x0066D6FF).into(),
                info: rgba(0x0284C7FF).into(),
                success: rgba(0x15803DFF).into(),
                warning: rgba(0xB45309FF).into(),
                danger: rgba(0xDC2626FF).into(),
                switch_track_off: rgba(0xA1A1AAFF).into(),
                switch_thumb: rgba(0xFFFFFFFF).into(),
            }
        } else {
            Self {
                background: rgba(0xFAFAFAFF).into(),
                title_bar: rgba(0xF4F4F5FF).into(),
                title_bar_border: rgba(0x18181B0F).into(),
                foreground: rgba(0x18181BFF).into(),
                muted: rgba(0x18181B0B).into(),
                muted_foreground: rgba(0x18181BA6).into(),
                border: rgba(0x18181B1A).into(),
                accent: rgba(0x18181B12).into(),
                accent_foreground: rgba(0x18181BFF).into(),
                secondary: rgba(0x18181B0D).into(),
                secondary_hover: rgba(0x18181B17).into(),
                secondary_active: rgba(0x18181B22).into(),
                primary: rgba(0x007AFFFF).into(),
                primary_hover: rgba(0x1A85FFFF).into(),
                primary_active: rgba(0x0062CCFF).into(),
                primary_foreground: rgba(0xFFFFFFFF).into(),
                primary_tint: rgba(0x007AFF1F).into(),
                primary_border: rgba(0x007AFF5C).into(),
                link: rgba(0x0066D6FF).into(),
                info: rgba(0x0284C7FF).into(),
                success: rgba(0x15803DE6).into(),
                warning: rgba(0xB45309E6).into(),
                danger: rgba(0xDC2626FF).into(),
                switch_track_off: rgba(0x18181B24).into(),
                switch_thumb: rgba(0xFFFFFFFF).into(),
            }
        }
    }
}

/// Right-aligned two-column macOS Preferences form row.
pub(crate) fn form_row(
    label: impl Into<SharedString>,
    content: AnyElement,
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    let label = label.into();
    view()
        .w_full()
        .flex_row()
        .items_start()
        .gap(px(14.0))
        .child(
            view()
                .w(px(136.0))
                .flex_shrink_0()
                .pt(px(5.0))
                .flex_row()
                .justify_end()
                .child(
                    text(label)
                        .text_sm()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        )
        .child(view().flex_1().min_w(px(0.0)).child(content))
        .into_element()
}

/// Secondary muted caption text under a form control.
pub(crate) fn caption_text(
    label: impl Into<SharedString>,
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    text(label.into())
        .text_xs()
        .text_color(move || PrefsPalette::resolve(theme_sig.get()).muted_foreground)
        .into_element()
}

/// Secondary outline button built on `nsh_base::button`.
pub(crate) fn outline_button(
    id: &str,
    label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: ReadSignal<ThemePreference>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let label = label.into();
    button()
        .test_id(id)
        .disabled(disabled)
        .h(px(28.0))
        .px(px(10.0))
        .rounded_md()
        .border_1()
        .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
        .bg(move || PrefsPalette::resolve(theme_sig.get()).secondary)
        .hover(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_hover))
        .active(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_active))
        .disabled_style(|s| s.opacity(0.45))
        .flex_row()
        .items_center()
        .justify_center()
        .on_press(move |_: &()| on_press())
        .child(
            text(label)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
        )
        .into_element()
}

/// Secondary outline button with a leading monochrome SVG icon.
pub(crate) fn outline_icon_button(
    id: &str,
    icon_markup: IconMask,
    label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: ReadSignal<ThemePreference>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let label = label.into();
    button()
        .test_id(id)
        .disabled(disabled)
        .h(px(28.0))
        .px(px(10.0))
        .rounded_md()
        .border_1()
        .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
        .bg(move || PrefsPalette::resolve(theme_sig.get()).secondary)
        .hover(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_hover))
        .active(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_active))
        .disabled_style(|s| s.opacity(0.45))
        .flex_row()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .on_press(move |_: &()| on_press())
        .child(svg_icon(icon_markup, 14.0, move || {
            PrefsPalette::resolve(theme_sig.get()).foreground
        }))
        .child(
            text(label)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
        )
        .into_element()
}

/// Compact square icon-only outline button built on `nsh_base::button`.
pub(crate) fn icon_button(
    id: &str,
    icon_markup: IconMask,
    accessibility_label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: ReadSignal<ThemePreference>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    button()
        .test_id(id)
        .disabled(disabled)
        .accessibility_label(Some(accessibility_label.into()))
        .w(px(26.0))
        .h(px(26.0))
        .rounded_md()
        .border_1()
        .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
        .bg(move || PrefsPalette::resolve(theme_sig.get()).secondary)
        .hover(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_hover))
        .active(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).secondary_active))
        .disabled_style(|s| s.opacity(0.4))
        .flex_row()
        .items_center()
        .justify_center()
        .on_press(move |_: &()| on_press())
        .child(svg_icon(icon_markup, 14.0, move || {
            PrefsPalette::resolve(theme_sig.get()).foreground
        }))
        .into_element()
}

/// Primary CTA button built on `nsh_base::button`.
pub(crate) fn primary_button(
    id: &'static str,
    label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: ReadSignal<ThemePreference>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let label = label.into();
    button()
        .test_id(id)
        .disabled(disabled)
        .h(px(28.0))
        .px(px(12.0))
        .rounded_md()
        .bg(move || PrefsPalette::resolve(theme_sig.get()).primary)
        .hover(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).primary_hover))
        .active(move |s| s.bg(move || PrefsPalette::resolve(theme_sig.get()).primary_active))
        .disabled_style(|s| s.opacity(0.45))
        .flex_row()
        .items_center()
        .justify_center()
        .on_press(move |_: &()| on_press())
        .child(
            text(label)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).primary_foreground),
        )
        .into_element()
}

/// Segmented option button built on `nsh_base::button`.
pub(crate) fn segment_button(
    id: String,
    label: impl Into<SharedString>,
    selected: bool,
    theme_sig: ReadSignal<ThemePreference>,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let label = label.into();
    button()
        .test_id(&id)
        .selected(selected)
        .h(px(26.0))
        .px(px(10.0))
        .rounded_md()
        .border_1()
        .border_color(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if selected { p.primary_border } else { p.border }
        })
        .bg(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if selected {
                p.primary_tint
            } else {
                p.secondary
            }
        })
        .hover(move |s| {
            s.bg(move || {
                let p = PrefsPalette::resolve(theme_sig.get());
                if selected {
                    p.primary_tint
                } else {
                    p.secondary_hover
                }
            })
        })
        .flex_row()
        .items_center()
        .justify_center()
        .on_press(move |_: &()| on_press())
        .child(
            text(label)
                .text_xs()
                .font_weight(if selected {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(move || {
                    let p = PrefsPalette::resolve(theme_sig.get());
                    if selected { p.primary } else { p.foreground }
                }),
        )
        .into_element()
}

/// Styled on/off toggle built on `nsh_base::switch`.
pub(crate) fn styled_switch(
    id: &str,
    checked: bool,
    accessibility_label: impl Into<SharedString>,
    theme_sig: ReadSignal<ThemePreference>,
    on_change: impl Fn(bool) + 'static,
) -> AnyElement {
    switch()
        .test_id(id)
        .checked(checked)
        .accessibility_label(Some(accessibility_label.into()))
        .track_style(move |s| {
            s.w(px(34.0))
                .h(px(20.0))
                .rounded_full()
                .p(px(2.0))
                .flex_row()
                .items_center()
                .bg(move || {
                    let p = PrefsPalette::resolve(theme_sig.get());
                    if checked {
                        p.primary
                    } else {
                        p.switch_track_off
                    }
                })
        })
        .thumb_style(move |s| {
            s.w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .bg(move || PrefsPalette::resolve(theme_sig.get()).switch_thumb)
                .ml(if checked { px(14.0) } else { px(0.0) })
        })
        .on_change(move |next: &bool| on_change(*next))
        .into_element()
}

/// Live permission status dot + label badge.
pub(crate) fn status_dot_row(
    label: &'static str,
    ok: bool,
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(view().w(px(8.0)).h(px(8.0)).rounded_full().bg(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if ok { p.success } else { p.muted_foreground }
        }))
        .child(text(label).text_sm().text_color(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if ok { p.success } else { p.muted_foreground }
        }))
        .into_element()
}

/// Visual keycap badge for shortcuts.
pub(crate) fn keycap(
    label: impl Into<SharedString>,
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    view()
        .px(px(6.0))
        .py(px(2.0))
        .rounded_sm()
        .border_1()
        .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
        .bg(move || PrefsPalette::resolve(theme_sig.get()).secondary)
        .child(
            text(label.into())
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
        )
        .into_element()
}

/// External HTTPS release link built on `nsh_base::link`.
pub(crate) fn external_link(
    id: &'static str,
    href: String,
    label: &'static str,
    theme_sig: ReadSignal<ThemePreference>,
) -> AnyElement {
    let href_for_open = href.clone();
    link()
        .test_id(id)
        .href(Some(SharedString::from(href)))
        .open_with(nsh_base::LinkOpenWith::App)
        .on_open(move |_: &SharedString| {
            let url = href_for_open.clone();
            nsh_core::prelude::spawn(async move {
                let _ = nsh_core::prelude::open_url(url).await;
            });
        })
        .child(
            text(label)
                .text_xs()
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).link),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduced_transparency_hardens_prefs_palette_alphas() {
        let dark_std = PrefsPalette::from_surface(SurfaceTheme::dark(), false);
        let dark_solid = PrefsPalette::from_surface(SurfaceTheme::dark(), true);
        assert!(dark_solid.foreground.a > dark_std.foreground.a);
        assert!((dark_solid.foreground.a - 1.0).abs() < 0.01);
        assert!((dark_solid.muted.a - 1.0).abs() < 0.01);
        assert!(dark_solid.border.a > dark_std.border.a);

        let light_std = PrefsPalette::from_surface(SurfaceTheme::light(), false);
        let light_solid = PrefsPalette::from_surface(SurfaceTheme::light(), true);
        assert!((light_solid.background.a - 1.0).abs() < 0.01);
        assert!((light_solid.muted.a - 1.0).abs() < 0.01);
        assert!(light_solid.border.a > light_std.border.a);
    }
}
