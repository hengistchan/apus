//! Compact clickable floating pill rendered when Apple Vision detects one or
//! more QR codes or barcodes inside the active selection.

use apus_core::ocr::DetectedBarcode;
use nsh_core::prelude::{
    AnyElement, Cursor, Interactive, IntoElement, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, ParentElement, PointerEvents, PressEvent, Styled,
    dynamic, image, px, rgba, text, view,
};

use super::state::OverlayController;
use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_ARROW_UP_RIGHT, ICON_CLOSE, ICON_COPY, stroke_icon};
use crate::theme::{floating_capsule_shadow_for, metrics, reduced_transparency_enabled};
use crate::ui::tooltip_pill;

const MAX_VISIBLE_BARCODES: usize = 3;
const MAX_PAYLOAD_PREVIEW_CHARS: usize = 44;
const COPY_TEST_IDS: [&str; MAX_VISIBLE_BARCODES] =
    ["barcode-copy-0", "barcode-copy-1", "barcode-copy-2"];
const OPEN_TEST_IDS: [&str; MAX_VISIBLE_BARCODES] =
    ["barcode-open-0", "barcode-open-1", "barcode-open-2"];

/// Truncates a barcode payload to a single-line preview with an ellipsis.
#[must_use]
fn truncate_payload(payload: &str) -> String {
    let single_line: String = payload
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect();
    let trimmed = single_line.trim();
    if trimmed.chars().count() <= MAX_PAYLOAD_PREVIEW_CHARS {
        return trimmed.to_string();
    }
    let prefix: String = trimmed
        .chars()
        .take(MAX_PAYLOAD_PREVIEW_CHARS.saturating_sub(1))
        .collect();
    format!("{prefix}…")
}

/// Returns a human-readable badge label for a detected barcode symbology.
#[must_use]
fn barcode_kind_badge(kind: &str) -> &str {
    let trimmed = kind.trim();
    if trimmed.is_empty() { "Code" } else { trimmed }
}

/// Renders a clickable floating pill near the bottom center of the display
/// whenever [`OverlayController::barcodes`] is non-empty.
pub fn overlay_barcode_pill(ctrl: OverlayController) -> AnyElement {
    let barcodes_sig = ctrl.barcodes;
    let bottom_offset = (ctrl.safe_area_insets().bottom as f32) + 20.0;

    dynamic(move || {
        let items = barcodes_sig.get();
        if items.is_empty() {
            return view().into_element();
        }
        let theme = ctrl.bridge.surface_theme();
        let settings = ctrl.bridge.settings_signal().get_untracked();
        let s = strings(resolve_language(settings.language));

        let mut container = view()
            .test_id("overlay-barcode-pill")
            .flex_col()
            .gap(px(4.0))
            .p(px(metrics::CAPSULE_PAD))
            .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
            .bg(rgba(theme.bg))
            .border_1()
            .border_color(rgba(theme.hairline))
            .shadow(floating_capsule_shadow_for(theme.is_dark))
            .pointer_events(PointerEvents::Auto);

        if !reduced_transparency_enabled() {
            let mut backdrop = MacOsBackdrop::default();
            backdrop.material = MacOsBackdropMaterial::HudWindow;
            backdrop.blending = MacOsBackdropBlending::WithinWindow;
            backdrop.state = MacOsBackdropState::Active;
            container = container.macos_backdrop(backdrop);
        }

        for (idx, barcode) in items.iter().take(MAX_VISIBLE_BARCODES).enumerate() {
            container = container.child(barcode_row(
                &ctrl,
                idx,
                barcode,
                s.tb_copy,
                s.pin_qr_open,
                theme,
            ));
        }

        let ctrl_dismiss = ctrl.clone();
        let hover_bg = theme.hover_bg;
        let press_bg = theme.press_bg;
        let dismiss_row = view()
            .test_id("barcode-dismiss")
            .w(px(24.0))
            .h(px(24.0))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .cursor(Cursor::Pointer)
            .hover(move |st| st.bg(rgba(hover_bg)))
            .active(move |st| st.bg(rgba(press_bg)))
            .tooltip(tooltip_pill(s.exit_ocr_tip, theme))
            .on_press(move |_: &PressEvent| {
                ctrl_dismiss.barcodes.set(Vec::new());
            })
            .child(
                image(stroke_icon(ICON_CLOSE, theme.ink_muted, 12))
                    .w(px(12.0))
                    .h(px(12.0)),
            );

        view()
            .absolute()
            .bottom(px(bottom_offset))
            .left(px(0.0))
            .right(px(0.0))
            .flex()
            .justify_center()
            .pointer_events(PointerEvents::None)
            .z_index(58)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .pointer_events(PointerEvents::Auto)
                    .child(container)
                    .child(
                        view()
                            .p(px(2.0))
                            .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
                            .bg(rgba(theme.bg))
                            .border_1()
                            .border_color(rgba(theme.hairline))
                            .shadow(floating_capsule_shadow_for(theme.is_dark))
                            .child(dismiss_row),
                    ),
            )
            .into_element()
    })
}

fn barcode_row(
    ctrl: &OverlayController,
    idx: usize,
    barcode: &DetectedBarcode,
    copy_label: &'static str,
    open_label: &'static str,
    theme: crate::theme::SurfaceTheme,
) -> AnyElement {
    let payload_for_copy = barcode.payload.clone();
    let ctrl_copy = ctrl.clone();
    let hover_bg = theme.hover_bg;
    let press_bg = theme.press_bg;
    let copy_id = COPY_TEST_IDS.get(idx).copied().unwrap_or("barcode-copy-0");

    let mut row = view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .px(px(6.0))
        .py(px(2.0))
        .child(
            view()
                .px(px(5.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(rgba(theme.active_bg))
                .child(
                    text(barcode_kind_badge(&barcode.kind).to_string())
                        .text_size(px(10.0))
                        .text_color(rgba(theme.ink_strong)),
                ),
        )
        .child(
            text(truncate_payload(&barcode.payload))
                .text_size(px(12.0))
                .text_color(rgba(theme.ink_primary)),
        )
        .child(
            view()
                .test_id(copy_id)
                .h(px(24.0))
                .px(px(8.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .bg(rgba(theme.hover_bg))
                .cursor(Cursor::Pointer)
                .hover(move |st| st.bg(rgba(hover_bg)))
                .active(move |st| st.bg(rgba(press_bg)))
                .tooltip(tooltip_pill(copy_label, theme))
                .on_press(move |_: &PressEvent| {
                    ctrl_copy.copy_barcode_payload(payload_for_copy.clone());
                })
                .child(
                    image(stroke_icon(ICON_COPY, theme.ink_primary, 12))
                        .w(px(12.0))
                        .h(px(12.0)),
                )
                .child(
                    text(copy_label.to_string())
                        .text_size(px(11.0))
                        .text_color(rgba(theme.ink_primary)),
                ),
        );

    if barcode.is_url() {
        let barcode_for_open = barcode.clone();
        let ctrl_open = ctrl.clone();
        let cta_bg = theme.cta_bg;
        let cta_hover = theme.cta_hover_bg;
        let cta_press = theme.cta_press_bg;
        let open_id = OPEN_TEST_IDS.get(idx).copied().unwrap_or("barcode-open-0");

        row = row.child(
            view()
                .test_id(open_id)
                .h(px(24.0))
                .px(px(8.0))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .bg(rgba(cta_bg))
                .cursor(Cursor::Pointer)
                .hover(move |st| st.bg(rgba(cta_hover)))
                .active(move |st| st.bg(rgba(cta_press)))
                .tooltip(tooltip_pill(&barcode.payload, theme))
                .on_press(move |_: &PressEvent| {
                    let _ = ctrl_open.open_barcode_url(&barcode_for_open);
                })
                .child(
                    image(stroke_icon(ICON_ARROW_UP_RIGHT, theme.cta_ink, 12))
                        .w(px(12.0))
                        .h(px(12.0)),
                )
                .child(
                    text(open_label.to_string())
                        .text_size(px(11.0))
                        .text_color(rgba(theme.cta_ink)),
                ),
        );
    }

    row.into_element()
}
