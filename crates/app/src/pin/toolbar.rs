//! Hover floating micro-toolbar and transient status toast for Smart Pin panels.
//!
//! Styled with Captr's neutral monochrome [`SurfaceTheme`] tokens and concentric
//! nested radii (`metrics::PIN_BAR_OUTER_RADIUS = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD`).

use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, ParentElement, PointerEvents, Styled, px, rgba, text,
    view,
};

use crate::pin::PinController;
use crate::pin::icons::{ICON_CLOSE, ICON_COPY, ICON_ELLIPSIS, ICON_OCR, ICON_SAVE, pin_svg_icon};
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics};

/// Renders the unobtrusive `26×26px` circular `⋯` hover trigger pill in the
/// top-right corner of a Smart Pin panel.
///
/// Clicking the pill (or right-clicking anywhere on the pin) expands the full
/// 5-button [`pin_micro_toolbar`].
#[must_use]
pub fn pin_hover_trigger(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();

    let trigger = view()
        .test_id("pin-menu-trigger")
        .window_drag(false)
        .w(px(metrics::PIN_TRIGGER_SIZE))
        .h(px(metrics::PIN_TRIGGER_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_TRIGGER_SIZE * 0.5))
        .bg(rgba(theme.bg_subtle))
        .hover(move |s| s.bg(rgba(theme.bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .border_1()
        .border_color(rgba(theme.hairline))
        .on_press(move || {
            ctrl.menu_pinned.set(true);
        })
        .child(pin_svg_icon(ICON_ELLIPSIS, 13.0, theme.ink_primary));

    view()
        .absolute()
        .top(px(6.0))
        .right(px(6.0))
        .window_drag(false)
        .child(trigger)
        .into_element()
}

/// Renders the hover floating micro-toolbar positioned in the top-right corner
/// of a Smart Pin panel.
///
/// Controls:
/// - **OCR toggle**: runs offline Apple Vision OCR and toggles the text overlay.
/// - **Copy**: copies selected OCR text when selected, or the full RGBA image.
/// - **Save PNG**: saves the pinned image via the native Save Dialog (or default folder).
/// - **Opacity indicator**: shows the live opacity percentage (`20%`–`100%`); clicking
///   resets scale & opacity back to `100%` when transformed.
/// - **Close**: dismisses the Smart Pin panel.
#[must_use]
pub fn pin_micro_toolbar(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let state = ctrl.pin_state.get();
    let ocr_active = state.is_ocr_active();
    let ocr_loading = ctrl.ocr_loading.get();
    let opacity_pct = state.opacity_percent();
    let is_transformed = state.scale_percent() != 100 || opacity_pct != 100;

    let ctrl_ocr = ctrl.clone();
    let ctrl_copy = ctrl.clone();
    let ctrl_save = ctrl.clone();
    let ctrl_reset = ctrl.clone();
    let ctrl_close = ctrl;

    let mut bar = view()
        .test_id("pin-micro-toolbar")
        .window_drag(false)
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(metrics::PIN_BAR_PAD))
        .rounded(px(metrics::PIN_BAR_OUTER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .child(pin_toolbar_button(
            "pin-btn-ocr",
            ICON_OCR,
            ocr_active,
            ocr_loading,
            theme,
            move || ctrl_ocr.toggle_ocr(),
        ))
        .child(pin_toolbar_button(
            "pin-btn-copy",
            ICON_COPY,
            false,
            false,
            theme,
            move || ctrl_copy.copy_action(),
        ))
        .child(pin_toolbar_button(
            "pin-btn-save",
            ICON_SAVE,
            false,
            false,
            theme,
            move || ctrl_save.save_png_action(),
        ))
        .child(
            view()
                .w(px(1.0))
                .h(px(14.0))
                .mx(px(2.0))
                .bg(rgba(theme.divider)),
        )
        .child(opacity_badge(
            opacity_pct,
            is_transformed,
            theme,
            move || ctrl_reset.reset_transform(),
        ));

    bar = bar.child(pin_toolbar_button(
        "pin-btn-close",
        ICON_CLOSE,
        false,
        false,
        theme,
        move || ctrl_close.close(),
    ));

    view()
        .absolute()
        .top(px(6.0))
        .right(px(6.0))
        .window_drag(false)
        .child(bar)
        .into_element()
}

/// Renders a single square icon button inside the Smart Pin micro-toolbar.
fn pin_toolbar_button(
    test_id: &'static str,
    icon_markup: &'static str,
    active: bool,
    disabled: bool,
    theme: SurfaceTheme,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    let bg = if active { theme.active_bg } else { 0x0000_0000 };
    let border = if active {
        theme.hairline_active
    } else {
        0x0000_0000
    };
    let ink = if disabled {
        theme.ink_disabled
    } else if active {
        theme.ink_strong
    } else {
        theme.ink_primary
    };

    let mut btn = view()
        .test_id(test_id)
        .window_drag(false)
        .w(px(metrics::PIN_BAR_BTN_SIZE))
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(rgba(bg))
        .border_1()
        .border_color(rgba(border))
        .on_press(move || {
            if !disabled {
                on_press();
            }
        })
        .child(pin_svg_icon(icon_markup, 14.0, ink));

    if !disabled {
        btn = btn
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)));
    }

    btn.into_element()
}

/// Renders the compact opacity indicator pill inside the micro-toolbar.
///
/// Clicking the pill when the pin is zoomed or translucent resets scale and
/// opacity back to `100%`.
fn opacity_badge(
    opacity_pct: u32,
    is_transformed: bool,
    theme: SurfaceTheme,
    on_reset: impl Fn() + 'static,
) -> AnyElement {
    let label = format!("{opacity_pct}%");
    let bg = if is_transformed {
        theme.active_bg
    } else {
        0x0000_0000
    };
    let ink = if is_transformed {
        theme.ink_strong
    } else {
        theme.ink_muted
    };

    let mut pill = view()
        .test_id("pin-opacity-indicator")
        .window_drag(false)
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .px(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(rgba(bg))
        .on_press(move || {
            if is_transformed {
                on_reset();
            }
        })
        .child(text(label).text_xs().text_color(rgba(ink)));

    if is_transformed {
        pill = pill
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)));
    }

    pill.into_element()
}

/// Renders the subtle transient toast badge in the bottom-left corner of the pin.
#[must_use]
pub fn pin_toast_badge(message: String, theme: SurfaceTheme) -> AnyElement {
    view()
        .test_id("pin-toast-badge")
        .absolute()
        .bottom(px(8.0))
        .left(px(8.0))
        .pointer_events(PointerEvents::None)
        .px(px(8.0))
        .py(px(3.0))
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .child(text(message).text_xs().text_color(rgba(theme.ink_primary)))
        .into_element()
}
