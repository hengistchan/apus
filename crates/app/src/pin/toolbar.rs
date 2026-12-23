//! Hover floating micro-toolbar and transient status toast for Smart Pin panels.
//!
//! Styled with Apus's neutral monochrome [`SurfaceTheme`] tokens and concentric
//! nested radii (`metrics::PIN_BAR_OUTER_RADIUS = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD`).

use apus_core::ocr::DetectedBarcode;
use nsh_base::button;
use nsh_core::element::ComponentBuilder;
use nsh_core::prelude::{
    AnyElement, Cursor, FontWeight, Interactive, IntoElement, ParentElement, PointerEvents,
    PressEvent, Styled, px, rgba, text, view,
};

use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_ARROW_UP_RIGHT, ICON_CLOSE, ICON_COPY, ICON_ELLIPSIS, ICON_OCR, ICON_ROTATE_CCW,
    ICON_SAVE, ICON_SQUARE_DASHED, IconMask, stroke_icon_sized,
};
use crate::pin::PinController;
use crate::pin::state::openable_barcode_url;
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics};

/// Minimum pin width before the click-through unlock pill expands to show text.
const UNLOCK_PILL_TEXT_MIN_W: f64 = 120.0;
/// Minimum pin width required to show the bottom-right QR/barcode action pill.
const QR_PILL_MIN_W: f64 = 180.0;
/// Minimum pin height required to show the bottom-right QR/barcode action pill.
const QR_PILL_MIN_H: f64 = 80.0;
/// Bottom offset for [`pin_toast_badge`] when no QR pill is visible.
const TOAST_BOTTOM_PX: f32 = 8.0;
/// Bottom offset for [`pin_toast_badge`] when stacked cleanly above `pin-qr-pill`.
const TOAST_BOTTOM_ABOVE_QR_PX: f32 = 44.0;

/// Returns whether a Smart Pin of `(pin_w, pin_h)` has room to render the
/// bottom-right QR/barcode pill without clipping or colliding with the toolbar.
#[must_use]
pub(super) const fn should_show_pin_qr_pill(pin_w: f64, pin_h: f64) -> bool {
    pin_w >= QR_PILL_MIN_W && pin_h >= QR_PILL_MIN_H
}

/// Button size (`24×24px`) used in compact single-row / vertical pin toolbars.
const COMPACT_BTN_SIZE: f32 = 24.0;
/// Inner padding (`3px`) paired with [`COMPACT_BTN_SIZE`].
const COMPACT_PAD: f32 = 3.0;
/// Inner corner radius (`5px`) paired with [`COMPACT_PAD`] (`5 + 3 = 8px` outer).
const COMPACT_INNER_RADIUS: f32 = 5.0;
/// Outer corner radius (`8px`) matching [`COMPACT_INNER_RADIUS`] + [`COMPACT_PAD`].
const COMPACT_OUTER_RADIUS: f32 = COMPACT_INNER_RADIUS + COMPACT_PAD;
/// Standard icon glyph size inside `28×28px` buttons.
const STANDARD_ICON_SIZE: f32 = 14.0;
/// Compact icon glyph size inside `24×24px` buttons.
const COMPACT_ICON_SIZE: f32 = 13.0;
/// Gap between adjacent toolbar buttons (`2px`).
const BTN_GAP: f32 = 2.0;
/// Horizontal width required for a full transformed bar with `| Reset 100%`.
const WIDE_TRANSFORMED_MIN_W: f64 = 226.0;

/// Responsive layout mode for [`pin_micro_toolbar`] so Smart Pins stay clean,
/// single-axis, and free of orphan dividers or cramped wrapping at any size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinToolbarLayout {
    /// Standard single horizontal row (`28px` buttons, full text reset badge when transformed).
    HorizontalFull,
    /// Standard single horizontal row (`28px` buttons, compact icon-only reset, no divider).
    HorizontalIconReset,
    /// Compact single horizontal row (`24px` buttons, icon-only reset).
    HorizontalCompact,
    /// Slim single vertical column (`24px` buttons, `32px` wide) for narrow tall pins.
    VerticalCompact,
    /// Single compact horizontal row (`24px` buttons) paging secondary actions via `⋯`.
    HorizontalPaged { max_slots: u8 },
}

#[derive(Debug, Clone, Copy)]
struct ToolbarMetrics {
    btn_size: f32,
    icon_size: f32,
    pad: f32,
    inner_radius: f32,
    outer_radius: f32,
}

impl ToolbarMetrics {
    const STANDARD: Self = Self {
        btn_size: metrics::PIN_BAR_BTN_SIZE,
        icon_size: STANDARD_ICON_SIZE,
        pad: metrics::PIN_BAR_PAD,
        inner_radius: metrics::PIN_BAR_INNER_RADIUS,
        outer_radius: metrics::PIN_BAR_OUTER_RADIUS,
    };

    const COMPACT: Self = Self {
        btn_size: COMPACT_BTN_SIZE,
        icon_size: COMPACT_ICON_SIZE,
        pad: COMPACT_PAD,
        inner_radius: COMPACT_INNER_RADIUS,
        outer_radius: COMPACT_OUTER_RADIUS,
    };
}

/// Computes the edge inset (`4px` for tiny pins, `6px` otherwise) and usable
/// inner `(avail_w, avail_h)` inside a Smart Pin of `(pin_w, pin_h)`.
fn pin_inner_space(pin_w: f64, pin_h: f64) -> (f32, f64, f64) {
    let edge_inset = if pin_w < 56.0 || pin_h < 56.0 {
        4.0
    } else {
        6.0
    };
    let avail_w = (pin_w - edge_inset * 2.0).max(32.0);
    let avail_h = (pin_h - edge_inset * 2.0).max(32.0);
    (edge_inset as f32, avail_w, avail_h)
}

/// Exact pixel span of `count` square buttons along one axis with `metrics`.
const fn axis_span(count: usize, m: ToolbarMetrics) -> f64 {
    let gaps = count.saturating_sub(1) as f64 * (BTN_GAP as f64);
    let chrome = ((m.pad + 1.0) * 2.0) as f64;
    (count as f64) * (m.btn_size as f64) + gaps + chrome
}

/// Chooses the cleanest non-wrapping [`PinToolbarLayout`] that fits inside
/// `(pin_w, pin_h)` without orphan dividers or vertical clipping.
#[must_use]
pub(crate) fn select_pin_toolbar_layout(
    pin_w: f64,
    pin_h: f64,
    is_transformed: bool,
) -> PinToolbarLayout {
    let (_, avail_w, avail_h) = pin_inner_space(pin_w, pin_h);
    let icon_count = if is_transformed { 6 } else { 5 };

    let full_min_w = if is_transformed {
        WIDE_TRANSFORMED_MIN_W
    } else {
        axis_span(5, ToolbarMetrics::STANDARD)
    };
    if avail_w >= full_min_w {
        return PinToolbarLayout::HorizontalFull;
    }

    if is_transformed && avail_w >= axis_span(6, ToolbarMetrics::STANDARD) {
        return PinToolbarLayout::HorizontalIconReset;
    }

    if avail_w >= axis_span(icon_count, ToolbarMetrics::COMPACT) {
        return PinToolbarLayout::HorizontalCompact;
    }

    if avail_h >= axis_span(icon_count, ToolbarMetrics::COMPACT) {
        return PinToolbarLayout::VerticalCompact;
    }

    let max_slots = if avail_w >= axis_span(3, ToolbarMetrics::COMPACT) {
        3
    } else if avail_w >= axis_span(2, ToolbarMetrics::COMPACT) {
        2
    } else {
        1
    };
    PinToolbarLayout::HorizontalPaged { max_slots }
}

use crate::ui::{ToastTone, status_toast_pill, tooltip_pill};

/// Renders the unobtrusive `26×26px` circular `⋯` hover trigger pill in the
/// top-right corner of a Smart Pin panel.
///
/// Clicking the pill (or right-clicking anywhere on the pin) expands the full
/// [`pin_micro_toolbar`].
#[must_use]
pub fn pin_hover_trigger(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let lang = resolve_language(ctrl.bridge.settings_signal().get().language);
    let t = strings(lang);
    let live = ctrl.live_size.get();
    let current = ctrl.pin_state.get().current_size();
    let pin_w = live.width.max(current.width);
    let pin_h = live.height.max(current.height);
    let (edge_inset, _, _) = pin_inner_space(pin_w, pin_h);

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
            ctrl.set_menu_pinned(true);
        })
        .child(stroke_icon_sized(ICON_ELLIPSIS, 13.0, theme.ink_primary));

    view()
        .absolute()
        .top(px(edge_inset))
        .right(px(edge_inset))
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
    let lang = resolve_language(ctrl.bridge.settings_signal().get().language);
    let t = strings(lang);
    let state = ctrl.pin_state.get();
    let live = ctrl.live_size.get();
    let current = state.current_size();
    let pin_w = if live.width > 1.0 {
        live.width
    } else {
        current.width
    };
    let pin_h = if live.height > 1.0 {
        live.height
    } else {
        current.height
    };
    let ocr_active = state.is_ocr_active();
    let ocr_loading = ctrl.ocr_loading.get();
    let click_through = ctrl.click_through.get();
    let opacity_pct = state.opacity_percent();
    let is_transformed = state.scale_percent() != 100 || opacity_pct != 100;
    let page = ctrl.toolbar_page.get();

    let (edge_inset, _, _) = pin_inner_space(pin_w, pin_h);
    let layout = select_pin_toolbar_layout(pin_w, pin_h, is_transformed);
    let m = match layout {
        PinToolbarLayout::HorizontalFull | PinToolbarLayout::HorizontalIconReset => {
            ToolbarMetrics::STANDARD
        }
        PinToolbarLayout::HorizontalCompact
        | PinToolbarLayout::VerticalCompact
        | PinToolbarLayout::HorizontalPaged { .. } => ToolbarMetrics::COMPACT,
    };

    let ctx = PinToolbarCtx { metrics: m, theme };

    let make_ocr = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-ocr",
            ICON_OCR,
            t.tip_ocr,
            ocr_active,
            ocr_loading,
            move || c.toggle_ocr(),
        )
    };
    let make_copy = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-copy",
            ICON_COPY,
            t.tip_copy,
            false,
            false,
            move || c.copy_action(),
        )
    };
    let make_save = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-save",
            ICON_SAVE,
            t.tip_save,
            false,
            false,
            move || c.save_png_action(),
        )
    };
    let make_click_through = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-click-through",
            ICON_SQUARE_DASHED,
            t.pin_click_through_tip,
            click_through,
            false,
            move || c.toggle_click_through(),
        )
    };
    let make_reset_icon = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-opacity-indicator",
            ICON_ROTATE_CCW,
            t.sc_pin_reset,
            true,
            false,
            move || c.reset_transform(),
        )
    };
    let make_close = || {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-close",
            ICON_CLOSE,
            t.sc_exit,
            false,
            false,
            move || c.close_with_reason("close_button"),
        )
    };
    let make_more = |page_count: u8| {
        let c = ctrl.clone();
        ctx.button(
            "pin-btn-more",
            ICON_ELLIPSIS,
            t.sc_pin_menu,
            false,
            false,
            move || c.cycle_toolbar_page(page_count),
        )
    };

    let mut bar = view()
        .test_id("pin-micro-toolbar")
        .window_drag(false)
        // Swallow background capsule clicks so hitting 2px padding never
        // bubbles to the pin root and accidentally closes/double-clicks it.
        .on_press(|_: &PressEvent| {})
        .flex()
        .items_center()
        .gap(px(BTN_GAP))
        .p(px(m.pad))
        .rounded(px(m.outer_radius))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark));

    bar = match layout {
        PinToolbarLayout::VerticalCompact => bar.flex_col(),
        PinToolbarLayout::HorizontalFull
        | PinToolbarLayout::HorizontalIconReset
        | PinToolbarLayout::HorizontalCompact
        | PinToolbarLayout::HorizontalPaged { .. } => bar.flex_row(),
    };

    bar = match layout {
        PinToolbarLayout::HorizontalFull => {
            let mut b = bar
                .child(make_ocr())
                .child(make_copy())
                .child(make_save())
                .child(make_click_through());
            if is_transformed {
                let c_reset = ctrl.clone();
                b = b
                    .child(
                        view()
                            .w(px(1.0))
                            .h(px(14.0))
                            .mx(px(1.0))
                            .bg(rgba(theme.divider)),
                    )
                    .child(reset_transform_badge(
                        t.pin_reset_transform,
                        t.sc_pin_reset,
                        theme,
                        move || c_reset.reset_transform(),
                    ));
            }
            b.child(make_close())
        }
        PinToolbarLayout::HorizontalIconReset
        | PinToolbarLayout::HorizontalCompact
        | PinToolbarLayout::VerticalCompact => {
            let mut b = bar
                .child(make_ocr())
                .child(make_copy())
                .child(make_save())
                .child(make_click_through());
            if is_transformed {
                b = b.child(make_reset_icon());
            }
            b.child(make_close())
        }
        PinToolbarLayout::HorizontalPaged { max_slots: 3 } => {
            let page_count = if is_transformed { 3 } else { 2 };
            match page % page_count {
                0 => bar
                    .child(make_copy())
                    .child(make_more(page_count))
                    .child(make_close()),
                1 => bar
                    .child(make_ocr())
                    .child(make_save())
                    .child(make_more(page_count)),
                _ => bar
                    .child(make_click_through())
                    .child(make_reset_icon())
                    .child(make_more(page_count)),
            }
        }
        PinToolbarLayout::HorizontalPaged { max_slots: 2 } => {
            let page_count = if is_transformed { 6 } else { 5 };
            match page % page_count {
                0 => bar.child(make_more(page_count)).child(make_close()),
                1 => bar.child(make_copy()).child(make_more(page_count)),
                2 => bar.child(make_ocr()).child(make_more(page_count)),
                3 => bar.child(make_save()).child(make_more(page_count)),
                4 => bar.child(make_click_through()).child(make_more(page_count)),
                _ => bar.child(make_reset_icon()).child(make_more(page_count)),
            }
        }
        PinToolbarLayout::HorizontalPaged { .. } => bar.child(make_close()),
    };

    view()
        .absolute()
        .top(px(edge_inset))
        .right(px(edge_inset))
        .window_drag(false)
        .child(bar)
        .into_element()
}

/// Shared styling and sizing context for buttons inside a Smart Pin micro-toolbar.
#[derive(Clone, Copy)]
struct PinToolbarCtx {
    metrics: ToolbarMetrics,
    theme: SurfaceTheme,
}

impl PinToolbarCtx {
    /// Renders a single square icon button inside the Smart Pin micro-toolbar.
    fn button(
        self,
        test_id: &'static str,
        icon_body: IconMask,
        tooltip_text: &'static str,
        active: bool,
        disabled: bool,
        on_press: impl Fn() + 'static,
    ) -> AnyElement {
        let m = self.metrics;
        let theme = self.theme;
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

        let mut btn = button()
            .test_id(test_id)
            .disabled(disabled)
            .accessibility_label(Some(tooltip_text.to_string().into()))
            .w(px(m.btn_size))
            .h(px(m.btn_size))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(m.inner_radius))
            .bg(rgba(bg))
            .border_1()
            .border_color(rgba(border))
            .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
            .tooltip(tooltip_pill(tooltip_text, theme))
            .on_press(move |_: &()| {
                if !disabled {
                    on_press();
                }
            })
            .child(stroke_icon_sized(icon_body, m.icon_size, ink));

        if !disabled {
            btn = btn
                .cursor(Cursor::Pointer)
                .hover(move |s| s.bg(rgba(theme.hover_bg)))
                .active(move |s| s.bg(rgba(theme.press_bg)));
        }

        btn.into_element()
    }
}

/// Renders the conditional `Reset 100%` badge inside the micro-toolbar when
/// the pin is zoomed or translucent on a wide enough panel.
fn reset_transform_badge(
    label: &'static str,
    tooltip_text: &'static str,
    theme: SurfaceTheme,
    on_reset: impl Fn() + 'static,
) -> AnyElement {
    button()
        .test_id("pin-opacity-indicator")
        .accessibility_label(Some(tooltip_text.to_string().into()))
        .cursor(Cursor::Pointer)
        .h(px(metrics::PIN_BAR_BTN_SIZE))
        .px(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
        .bg(rgba(theme.active_bg))
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .tooltip(tooltip_pill(tooltip_text, theme))
        .on_press(move |_: &()| on_reset())
        .child(
            text(label)
                .text_size(px(10.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(theme.ink_strong)),
        )
        .into_element()
}

/// Renders the compact unlock pill kept interactive while click-through mode is
/// active (`WindowPointerEvents::BoxNone`), so users can always restore normal
/// interaction with a single click.
#[must_use]
pub fn pin_click_through_unlock_pill(ctrl: PinController) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let lang = resolve_language(ctrl.bridge.settings_signal().get().language);
    let t = strings(lang);
    let live = ctrl.live_size.get();
    let current = ctrl.pin_state.get().current_size();
    let pin_w = if live.width > 1.0 {
        live.width
    } else {
        current.width
    };
    let pin_h = if live.height > 1.0 {
        live.height
    } else {
        current.height
    };
    let (edge_inset, _, _) = pin_inner_space(pin_w, pin_h);
    let show_label = pin_w >= UNLOCK_PILL_TEXT_MIN_W;

    let mut pill = button()
        .test_id("pin-click-through-unlock")
        .accessibility_label(Some(t.pin_click_through_tip.to_string().into()))
        .pointer_events(PointerEvents::Auto)
        .cursor(Cursor::Pointer)
        .h(px(24.0))
        .flex_row()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(rgba(theme.bg))
        .hover(move |s| s.bg(rgba(theme.hover_bg)))
        .active(move |s| s.bg(rgba(theme.press_bg)))
        .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
        .border_1()
        .border_color(rgba(theme.hairline_active))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .tooltip(tooltip_pill(t.pin_click_through_tip, theme))
        .on_press(move |_: &()| {
            ctrl.set_click_through(false);
        })
        .child(stroke_icon_sized(
            ICON_SQUARE_DASHED,
            12.0,
            theme.ink_strong,
        ));

    if show_label {
        pill = pill.px(px(8.0)).gap(px(5.0)).child(
            text(t.pin_click_through_unlock)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(rgba(theme.ink_strong)),
        );
    } else {
        pill = pill.w(px(24.0));
    }

    view()
        .absolute()
        .top(px(edge_inset))
        .right(px(edge_inset))
        .pointer_events(PointerEvents::BoxNone)
        .window_drag(false)
        .child(pill)
        .into_element()
}

/// Renders a compact floating action pill for a detected QR code or barcode
/// on the Smart Pin panel (copy payload, open validated URL, or dismiss).
#[must_use]
pub fn pin_barcode_action_pill(
    ctrl: PinController,
    barcode: DetectedBarcode,
    extra_count: usize,
) -> AnyElement {
    let theme = ctrl.bridge.surface_theme();
    let lang = resolve_language(ctrl.bridge.settings_signal().get().language);
    let t = strings(lang);
    let open_url = openable_barcode_url(&barcode);
    let payload_for_copy = barcode.payload;
    let summary = if extra_count > 0 {
        format!("{} (+{extra_count})", t.pin_qr_copy)
    } else {
        t.pin_qr_copy.to_string()
    };

    let ctrl_copy = ctrl.clone();
    let ctrl_open = ctrl.clone();
    let ctrl_close = ctrl;

    let mut pill = view()
        .test_id("pin-qr-pill")
        .window_drag(false)
        .on_press(|_: &PressEvent| {})
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .p(px(3.0))
        .rounded(px(8.0))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark))
        .child(
            button()
                .test_id("pin-qr-copy")
                .accessibility_label(Some(t.pin_qr_copy.to_string().into()))
                .cursor(Cursor::Pointer)
                .h(px(22.0))
                .px(px(6.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .rounded(px(5.0))
                .hover(move |s| s.bg(rgba(theme.hover_bg)))
                .active(move |s| s.bg(rgba(theme.press_bg)))
                .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
                .on_press(move |_: &()| ctrl_copy.copy_barcode(payload_for_copy.clone()))
                .child(stroke_icon_sized(ICON_COPY, 12.0, theme.ink_primary))
                .child(
                    text(summary)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba(theme.ink_primary)),
                ),
        );

    if let Some(trimmed_url) = open_url {
        pill = pill.child(
            button()
                .test_id("pin-qr-open")
                .accessibility_label(Some(t.pin_qr_open.to_string().into()))
                .cursor(Cursor::Pointer)
                .h(px(22.0))
                .px(px(6.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .rounded(px(5.0))
                .bg(rgba(theme.active_bg))
                .hover(move |s| s.bg(rgba(theme.hover_bg)))
                .active(move |s| s.bg(rgba(theme.press_bg)))
                .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
                .on_press(move |_: &()| ctrl_open.open_barcode_url(trimmed_url.clone()))
                .child(stroke_icon_sized(
                    ICON_ARROW_UP_RIGHT,
                    12.0,
                    theme.ink_strong,
                ))
                .child(
                    text(t.pin_qr_open)
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(rgba(theme.ink_strong)),
                ),
        );
    }

    pill = pill.child(
        button()
            .test_id("pin-qr-dismiss")
            .accessibility_label(Some(t.barcode_dismiss_tip.to_string().into()))
            .cursor(Cursor::Pointer)
            .w(px(20.0))
            .h(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .hover(move |s| s.bg(rgba(theme.hover_bg)))
            .active(move |s| s.bg(rgba(theme.press_bg)))
            .focus_visible(|s| s.border_color(rgba(theme.hairline_active)))
            .on_press(move |_: &()| ctrl_close.dismiss_barcodes())
            .child(stroke_icon_sized(ICON_CLOSE, 11.0, theme.ink_muted)),
    );

    view()
        .absolute()
        .bottom(px(8.0))
        .right(px(8.0))
        .window_drag(false)
        .child(pill)
        .into_element()
}

/// Renders the subtle transient toast badge in the bottom-left corner of the pin,
/// stacked cleanly above `pin-qr-pill` when barcodes are present.
#[must_use]
pub fn pin_toast_badge(message: String, stack_above_qr: bool, theme: SurfaceTheme) -> AnyElement {
    let bottom_px = if stack_above_qr {
        TOAST_BOTTOM_ABOVE_QR_PX
    } else {
        TOAST_BOTTOM_PX
    };
    view()
        .test_id("pin-toast-badge")
        .absolute()
        .bottom(px(bottom_px))
        .left(px(8.0))
        .pointer_events(PointerEvents::None)
        .child(status_toast_pill(
            message,
            ToastTone::Status { dot_rgba: None },
            true,
            theme,
        ))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_pin_toolbar_layout_avoids_wrapping_and_orphan_dividers() {
        // Wide transformed pin keeps full text reset badge on a single row.
        assert_eq!(
            select_pin_toolbar_layout(240.0, 160.0, true),
            PinToolbarLayout::HorizontalFull
        );
        // Medium-narrow transformed pin (like ~180px screenshot) switches to
        // compact single-row icon reset instead of wrapping "Reset 100%".
        assert_eq!(
            select_pin_toolbar_layout(180.0, 100.0, true),
            PinToolbarLayout::HorizontalCompact
        );
        // Slightly narrower non-transformed pin uses 24px compact single row.
        assert_eq!(
            select_pin_toolbar_layout(150.0, 90.0, false),
            PinToolbarLayout::HorizontalCompact
        );
        // Tall narrow scroll pin (72x720) switches to slim 32px vertical column.
        assert_eq!(
            select_pin_toolbar_layout(72.0, 720.0, false),
            PinToolbarLayout::VerticalCompact
        );
        assert_eq!(
            select_pin_toolbar_layout(72.0, 720.0, true),
            PinToolbarLayout::VerticalCompact
        );
        // Narrow AND short pins stay single-row paged without vertical clipping.
        assert_eq!(
            select_pin_toolbar_layout(96.0, 64.0, true),
            PinToolbarLayout::HorizontalPaged { max_slots: 3 }
        );
        assert_eq!(
            select_pin_toolbar_layout(72.0, 64.0, false),
            PinToolbarLayout::HorizontalPaged { max_slots: 2 }
        );
        assert_eq!(
            select_pin_toolbar_layout(48.0, 48.0, true),
            PinToolbarLayout::HorizontalPaged { max_slots: 1 }
        );
    }

    #[test]
    fn qr_pill_visibility_threshold_guards_tiny_pins() {
        assert!(!should_show_pin_qr_pill(179.0, 120.0));
        assert!(!should_show_pin_qr_pill(240.0, 79.0));
        assert!(should_show_pin_qr_pill(180.0, 80.0));
        assert!(should_show_pin_qr_pill(320.0, 180.0));
    }
}
