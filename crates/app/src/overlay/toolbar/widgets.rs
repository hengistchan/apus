//! Reusable frosted-glass capsule button, divider, shell, and delayed tooltip
//! widgets shared across the primary capture toolbar and its detached subbars.

use captr_core::annotation::ShapeFillMode;
use gpui_kit::{
    AnimationExt, App, ClickEvent, InteractiveElement, IntoElement, MouseButton, ParentElement,
    StatefulInteractiveElement, Styled, Window, div, px, rgba, svg,
};

use super::CAPSULE_ITEM_GAP;
use crate::tokens::{
    SurfaceTheme, fast_out_animation, floating_capsule_shadow_for, metrics, motion,
    reduced_motion_enabled,
};

/// Shared visual chrome and optional hover tooltip configuration for a toolbar button.
#[derive(Clone, Copy)]
pub(super) struct BtnChrome {
    pub tip: Option<&'static str>,
    pub tip_below: bool,
    pub tip_instant: bool,
    pub theme: SurfaceTheme,
}

impl BtnChrome {
    #[must_use]
    pub(super) const fn new(
        tip: Option<&'static str>,
        tip_below: bool,
        tip_instant: bool,
        theme: SurfaceTheme,
    ) -> Self {
        Self {
            tip,
            tip_below,
            tip_instant,
            theme,
        }
    }
}

pub(super) fn subbar_shell(
    id: &'static str,
    theme: SurfaceTheme,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(CAPSULE_ITEM_GAP as f32))
        .p(px(metrics::CAPSULE_PAD))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
}

pub(super) fn wrap_with_tooltip(
    el: gpui_kit::Stateful<gpui_kit::Div>,
    chrome: BtnChrome,
) -> gpui_kit::Stateful<gpui_kit::Div> {
    let Some(label) = chrome.tip else {
        return el;
    };
    let theme = chrome.theme;
    let mut anchor = div().absolute().left_0().right_0().flex().justify_center();
    anchor = if chrome.tip_below {
        anchor.top(px(metrics::CAPSULE_BTN_SIZE + 8.0))
    } else {
        anchor.bottom(px(metrics::CAPSULE_BTN_SIZE + 8.0))
    };
    let no_anim = chrome.tip_instant || reduced_motion_enabled();
    el.relative().child(
        anchor.child(
            div()
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(rgba(theme.bg))
                .border_1()
                .border_color(rgba(theme.hairline))
                .shadow(floating_capsule_shadow_for(theme.is_dark))
                .text_color(rgba(theme.ink_primary))
                .text_size(px(11.0))
                .whitespace_nowrap()
                .child(label)
                .with_animation(
                    "captr-toolbar-tip-anim",
                    fast_out_animation(motion::SUBBAR_ENTER_MS),
                    move |tip, delta| {
                        if no_anim {
                            tip
                        } else {
                            tip.opacity(0.15 + 0.85 * delta)
                        }
                    },
                ),
        ),
    )
}

pub(super) fn size_dot_btn(
    id: &'static str,
    dot_diameter: f32,
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let dot_color = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(dot_diameter))
                .h(px(dot_diameter))
                .rounded_full()
                .bg(dot_color),
        );

    wrap_with_tooltip(el, chrome)
}

pub(super) fn fill_mode_btn(
    id: &'static str,
    mode: ShapeFillMode,
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let ink = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let fill_bg = match mode {
        ShapeFillMode::None => rgba(0x00000000),
        ShapeFillMode::Translucent => rgba(theme.icon_faint),
        ShapeFillMode::Solid => ink,
    };

    let el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(12.0))
                .h(px(12.0))
                .rounded(px(2.5))
                .bg(fill_bg)
                .border_1()
                .border_color(ink),
        );

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_numbered_btn(
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id("tool-numbered")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(
            div()
                .w(px(16.0))
                .h(px(16.0))
                .rounded_full()
                .border_1()
                .border_color(fg)
                .flex()
                .items_center()
                .justify_center()
                .text_color(fg)
                .text_size(px(10.0))
                .child("1"),
        );

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_mosaic_btn(
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let solid = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let faint = rgba(theme.icon_faint);

    // Classic 3x3 checkerboard mosaic icon (14x14px: three 4px cells + two 1px gaps).
    let mut grid = div().w(px(14.0)).h(px(14.0)).flex().flex_col().gap(px(1.0));
    for row in 0..3 {
        let mut r = div().flex().gap(px(1.0));
        for col in 0..3 {
            let color = if (row + col) % 2 == 0 { solid } else { faint };
            r = r.child(div().w(px(4.0)).h(px(4.0)).rounded(px(0.75)).bg(color));
        }
        grid = grid.child(r);
    }

    let el = div()
        .id("tool-mosaic")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(grid);

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_spotlight_btn(
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let ink = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let frame = div()
        .w(px(15.0))
        .h(px(15.0))
        .rounded(px(3.5))
        .border_1()
        .border_color(ink)
        .bg(rgba(theme.icon_faint))
        .flex()
        .items_center()
        .justify_center()
        .child(div().w(px(7.0)).h(px(7.0)).rounded(px(2.0)).bg(ink));

    let el = div()
        .id("tool-spotlight")
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(frame);

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_spotlight_dim_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };
    let el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .on_hover(on_hover)
        .on_click(on_click)
        .child(label);

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_icon_btn(
    id: &'static str,
    icon_path: &'static str,
    active: bool,
    enabled: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(theme.ink_disabled)
    } else if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let mut el = div()
        .id(id)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .on_hover(on_hover)
        .child(svg().path(icon_path).size(px(15.0)).text_color(fg));

    if enabled {
        el = el
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .on_click(on_click);
    }
    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_icon_label_btn(
    id: &'static str,
    icon_path: &'static str,
    label: &'static str,
    active: bool,
    chrome: BtnChrome,
    on_hover: impl Fn(&bool, &mut Window, &mut App) + 'static,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let theme = chrome.theme;
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .text_color(fg)
        .text_xs()
        .on_hover(on_hover)
        .on_click(on_click)
        .child(svg().path(icon_path).size(px(14.0)).text_color(fg))
        .child(label);

    wrap_with_tooltip(el, chrome)
}

pub(super) fn toolbar_text_btn(
    id: &'static str,
    label: &'static str,
    active: bool,
    enabled: bool,
    theme: SurfaceTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let bg = if active {
        rgba(theme.active_bg)
    } else {
        rgba(0x00000000)
    };
    let fg = if !enabled {
        rgba(theme.ink_disabled)
    } else if active {
        rgba(theme.ink_strong)
    } else {
        rgba(theme.ink_primary)
    };

    let mut el = div()
        .id(id)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(9.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(bg)
        .text_color(fg)
        .text_xs()
        .child(label);

    if enabled {
        el = el
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .on_click(on_click);
    }
    el
}

pub(super) fn toolbar_divider(theme: SurfaceTheme) -> impl IntoElement {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .bg(rgba(theme.divider))
}
