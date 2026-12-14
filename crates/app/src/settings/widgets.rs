//! Reusable layout primitives and formatting helpers for Preferences tabs.

use captr_core::settings::{AppSettings, ResolvedLanguage, SaveLocation};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::theme::ActiveTheme;
use gpui_kit::{
    App, BoxShadow, ClickEvent, Context, FocusHandle, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, StatefulInteractiveElement, Styled, Window, div, point, px, rems,
    svg,
};

use crate::i18n::Strings;

use super::PreferencesView;

/// Configuration for a single top-toolbar tab button.
pub(super) struct TabButtonSpec<'a> {
    pub(super) id: &'static str,
    pub(super) icon_path: &'static str,
    pub(super) label: &'static str,
    pub(super) active: bool,
    pub(super) focus_handle: &'a FocusHandle,
}

pub(super) fn format_preset_label(
    loc: SaveLocation,
    lang: ResolvedLanguage,
    t: &'static Strings,
) -> String {
    match lang {
        ResolvedLanguage::ZhCn => {
            format!("~/{} ({})", loc.home_subdir(), t.save_location_label(loc))
        }
        ResolvedLanguage::En => format!("~/{}", loc.home_subdir()),
    }
}

pub(super) fn format_save_display(
    current: &AppSettings,
    lang: ResolvedLanguage,
    t: &'static Strings,
) -> String {
    if let Some(custom) = &current.custom_save_dir {
        shorten_home_path(custom)
    } else {
        format_preset_label(current.save_location, lang, t)
    }
}

pub(super) fn shorten_home_path(raw: &str) -> String {
    if let Ok(home) = std::env::var("HOME")
        && let Some(rest) = raw.strip_prefix(&home)
    {
        if rest.is_empty() {
            return "~".to_string();
        }
        return format!("~{rest}");
    }
    raw.to_string()
}

pub(super) fn caption_text(text: &'static str, cx: &Context<PreferencesView>) -> impl IntoElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
}

pub(super) fn toolbar_tab(
    spec: TabButtonSpec<'_>,
    cx: &Context<PreferencesView>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    on_key_down: impl Fn(&KeyDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = cx.theme();
    let active = spec.active;
    let fg = if active {
        theme.accent_foreground
    } else {
        theme.muted_foreground
    };
    let hover_bg = theme.accent;
    let active_bg = theme.accent;
    let press_bg = theme.secondary_active;
    let ring = theme.ring;
    div()
        .id(spec.id)
        .track_focus(spec.focus_handle)
        .min_w_20()
        .px_3()
        .py_1p5()
        .rounded_md()
        .bg(if active {
            active_bg
        } else {
            gpui_kit::transparent_black()
        })
        .hover(move |s| if active { s } else { s.bg(hover_bg) })
        .active(move |s| s.bg(press_bg))
        .focus_visible(move |s| {
            s.shadow(vec![BoxShadow {
                color: ring,
                offset: point(px(0.0), px(0.0)),
                blur_radius: px(0.0),
                spread_radius: px(2.0),
                inset: true,
            }])
        })
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .on_key_down(on_key_down)
        .on_click(on_click)
        .child(svg().path(spec.icon_path).size_4().text_color(fg))
        .child(div().text_xs().text_color(fg).child(spec.label))
}

pub(super) fn form_row(
    label: &'static str,
    colon: &'static str,
    content: impl IntoElement,
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let label_text = if label.is_empty() {
        String::new()
    } else {
        format!("{label}{colon}")
    };
    div()
        .w_full()
        .flex()
        .items_start()
        .gap_3p5()
        .child(
            div()
                .w(rems(8.5))
                .flex_shrink_0()
                .pt_1()
                .flex()
                .justify_end()
                .text_sm()
                .text_color(cx.theme().foreground)
                .child(label_text),
        )
        .child(div().flex_1().min_w_0().child(content))
}

pub(super) fn status_dot_row(
    label: &'static str,
    ok: bool,
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let theme = cx.theme();
    let dot_color = if ok {
        theme.success
    } else {
        theme.muted_foreground.opacity(0.5)
    };
    let text_color = if ok {
        theme.success
    } else {
        theme.muted_foreground
    };
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .child(div().size_2().rounded_full().bg(dot_color))
        .child(div().text_sm().text_color(text_color).child(label))
}

pub(super) fn shortcut_item(
    label: &'static str,
    keys: &[&'static str],
    cx: &Context<PreferencesView>,
) -> impl IntoElement {
    let mut keycaps = div().flex().items_center().gap_1();
    for &key in keys {
        keycaps = keycaps.child(Kbd::label(key));
    }

    div()
        .w_full()
        .py_0p5()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().foreground)
                .child(label),
        )
        .child(keycaps)
}
