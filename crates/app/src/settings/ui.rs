//! Reusable `nsh-base` controls and semantic palette tokens for Preferences.

use captr_core::settings::ThemePreference;
use nsh_base::{button, link, switch};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, FontWeight, Hsla, IntoElement, ParentElement, SharedString,
    Signal, Styled, px, rgba, svg, text, view,
};

use crate::theme::SurfaceTheme;

/// Inline Lucide-style monochrome SVG icons for Preferences tabs and controls.
/// All icons use `stroke="currentColor"` so NSH renders them crisply at any
/// scale factor while inheriting reactive [`PrefsPalette`] ink colors.
pub(crate) const ICON_SLIDERS_HORIZONTAL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/></svg>"##;

pub(crate) const ICON_PAINTBRUSH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m14.622 17.897-10.68-2.913"/><path d="M18.376 2.622a1 1 0 1 1 3.002 3.002L17.36 9.643a.5.5 0 0 0 0 .707l.944.944a2.41 2.41 0 0 1 0 3.408l-.944.944a.5.5 0 0 1-.707 0L8.354 7.348a.5.5 0 0 1 0-.707l.944-.944a2.41 2.41 0 0 1 3.408 0l.944.944a.5.5 0 0 0 .707 0z"/><path d="M9 8c-1.804 2.71-3.97 3.46-6.583 3.948a.507.507 0 0 0-.302.819l7.32 8.883a1 1 0 0 0 1.185.204C12.735 20.405 16 16.792 16 15"/></svg>"##;

pub(crate) const ICON_SHIELD_CHECK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/></svg>"##;

pub(crate) const ICON_KEYBOARD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M10 8h.01"/><path d="M12 12h.01"/><path d="M14 8h.01"/><path d="M16 12h.01"/><path d="M18 8h.01"/><path d="M6 8h.01"/><path d="M7 16h10"/><path d="M8 12h.01"/><rect width="20" height="16" x="2" y="4" rx="2"/></svg>"##;

pub(crate) const ICON_FOLDER: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/></svg>"##;

pub(crate) const ICON_CHEVRON_UP: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m18 15-6-6-6 6"/></svg>"##;

pub(crate) const ICON_CHEVRON_DOWN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m6 9 6 6 6-6"/></svg>"##;

pub(crate) const ICON_CIRCLE_CHECK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/></svg>"##;

/// Renders a crisp inline vector icon at `size_px` with a reactive color closure.
pub(crate) fn svg_icon(
    markup: &'static str,
    size_px: f32,
    color: impl Fn() -> Hsla + 'static,
) -> AnyElement {
    svg(ImageSrc::svg_markup(markup))
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .text_color(color)
        .into_element()
}

/// Resolved monochrome desktop palette for the Preferences window, reacting
/// immediately to [`ThemePreference`] changes.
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
    /// Resolves the Preferences palette from `pref` via [`SurfaceTheme`].
    #[must_use]
    pub(crate) fn resolve(pref: ThemePreference) -> Self {
        let surface = SurfaceTheme::resolve(pref);
        if surface.is_dark {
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    icon_markup: &'static str,
    label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: Signal<ThemePreference>,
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
    icon_markup: &'static str,
    accessibility_label: impl Into<SharedString>,
    disabled: bool,
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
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
    theme_sig: Signal<ThemePreference>,
) -> AnyElement {
    let href_for_open = href.clone();
    link()
        .test_id(id)
        .href(Some(SharedString::from(href)))
        .open_with(nsh_base::LinkOpenWith::App)
        .on_open(move |_: &SharedString| {
            let _ = captr_platform::open_url_in_browser(&href_for_open);
        })
        .child(
            text(label)
                .text_xs()
                .text_color(move || PrefsPalette::resolve(theme_sig.get()).link),
        )
        .into_element()
}
