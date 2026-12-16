//! Hover floating micro-toolbar and transient status toast for Smart Pin panels.
//!
//! Styled with Captr's neutral monochrome [`SurfaceTheme`] tokens and concentric
//! nested radii (`metrics::PIN_BAR_OUTER_RADIUS = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD`).

use nsh_core::prelude::{
    AnyElement, Cursor, Interactive, IntoElement, ParentElement, PointerEvents, Styled, px, rgba,
    text, view,
};

use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_CLOSE, ICON_COPY, ICON_ELLIPSIS, ICON_OCR, ICON_SAVE, IconMask, stroke_icon_sized,
};
use crate::pin::PinController;
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics};

/// Compact tooltip pill element for Smart Pin toolbar controls.
fn tooltip_pill(label: &'static str, theme: SurfaceTheme) -> AnyElement {
    view()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .child(
            text(label)
                .text_size(px(11.0))
                .text_color(rgba(theme.ink_primary)),
        )
        .into_element()
}

/// Renders the unobtrusive `26×26px` circular `⋯` hover trigger pill in the
/// top-right corner of a Smart Pin panel.
///
/// Clicking the pill (or right-clicking anywhere on the pin) expands the full
/// [`pin_micro_toolbar`].
#[must_use]
pub fn pin_hover_trigger(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let lang = resolve_language(ctrl.bridge.settings.get().language);
    let t = strings(lang);
    let pin_w = ctrl
        .live_size
        .get()
        .width
        .max(ctrl.pin_state.get().current_size().width);
    let edge_inset = if pin_w < 56.0 { 4.0 } else { 6.0 };

    let trigger = view()
        .test_id("pin-menu-trigger")
        .window_drag(false)
        .cursor(Cursor::Pointer)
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
        .tooltip(tooltip_pill(t.sc_pin_menu, theme))
        .on_press(move || {
            ctrl.menu_pinned.set(true);
        })
        .child(stroke_icon_sized(ICON_ELLIPSIS, 13.0, theme.ink_primary));

    view()
        .absolute()
        .top(px(edge_inset as f32))
        .right(px(edge_inset as f32))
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
/// - **Save PNG**: auto-saves the pinned image to the configured folder (`⌘S`).
/// - **Reset 100%**: shown conditionally when zoomed or translucent; resets scale
///   and opacity back to `100%`.
/// - **Close**: dismisses the Smart Pin panel.
#[must_use]
pub fn pin_micro_toolbar(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let lang = resolve_language(ctrl.bridge.settings.get().language);
    let t = strings(lang);
    let state = ctrl.pin_state.get();
    let pin_w = ctrl.live_size.get().width.max(state.current_size().width);
    let ocr_active = state.is_ocr_active();
    let ocr_loading = ctrl.ocr_loading.get();
    let opacity_pct = state.opacity_percent();
    let is_transformed = state.scale_percent() != 100 || opacity_pct != 100;

    let edge_inset = if pin_w < 56.0 { 4.0 } else { 6.0 };
    let avail_w = (pin_w - edge_inset * 2.0).max(38.0) as f32;
    let needs_wrap = avail_w < if is_transformed { 216.0 } else { 134.0 };
    let compact_reset = avail_w < 110.0;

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
        .shadow(floating_capsule_shadow_for(theme.is_dark));

    if needs_wrap {
        bar = bar.max_w(px(avail_w)).flex_wrap().justify_end();
    }

    bar = bar
        .child(pin_toolbar_button(
            "pin-btn-ocr",
            ICON_OCR,
            t.tip_ocr,
            ocr_active,
            ocr_loading,
            theme,
            move || ctrl_ocr.toggle_ocr(),
        ))
        .child(pin_toolbar_button(
            "pin-btn-copy",
            ICON_COPY,
            t.tip_copy,
            false,
            false,
            theme,
            move || ctrl_copy.copy_action(),
        ))
        .child(pin_toolbar_button(
            "pin-btn-save",
            ICON_SAVE,
            t.tip_save,
            false,
            false,
            theme,
            move || ctrl_save.save_png_action(),
        ));

    if is_transformed {
        if !compact_reset {
            bar = bar.child(
                view()
                    .w(px(1.0))
                    .h(px(14.0))
                    .mx(px(2.0))
                    .bg(rgba(theme.divider)),
            );
        }
        bar = bar.child(reset_transform_badge(
            if compact_reset {
                "100%"
            } else {
                t.pin_reset_transform
            },
            t.sc_pin_reset,
            theme,
            move || ctrl_reset.reset_transform(),
        ));
    }

    bar = bar.child(pin_toolbar_button(
        "pin-btn-close",
        ICON_CLOSE,
        t.sc_exit,
        false,
        false,
        theme,
        move || ctrl_close.close_with_reason("close_button"),
    ));

    view()
        .absolute()
        .top(px(edge_inset as f32))
        .right(px(edge_inset as f32))
        .window_drag(false)
        .child(bar)
        .into_element()
}

/// Renders a single square icon button inside the Smart Pin micro-toolbar.
fn pin_toolbar_button(
    test_id: &'static str,
    icon_body: IconMask,
    tooltip_text: &'static str,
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
        .tooltip(tooltip_pill(tooltip_text, theme))
        .on_press(move || {
            if !disabled {
                on_press();
            }
        })
        .child(stroke_icon_sized(icon_body, 14.0, ink));

    if !disabled {
        btn = btn
            .cursor(Cursor::Pointer)
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)));
    }

    btn.into_element()
}

/// Renders the conditional `Reset 100%` badge inside the micro-toolbar when
/// the pin is zoomed or translucent.
fn reset_transform_badge(
    label: &'static str,
    tooltip_text: &'static str,
    theme: SurfaceTheme,
    on_reset: impl Fn() + 'static,
) -> AnyElement {
    view()
        .test_id("pin-opacity-indicator")
        .window_drag(false)
        .cursor(Cursor::Pointer)
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .px(px(6.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(rgba(theme.active_bg))
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .tooltip(tooltip_pill(tooltip_text, theme))
        .on_press(on_reset)
        .child(text(label).text_xs().text_color(rgba(theme.ink_strong)))
        .into_element()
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
