//! Compact clickable floating pill rendered when Apple Vision detects one or
//! more QR codes or barcodes inside the active selection.

use apus_core::annotation::{AnnotationTool, ToolbarPlacement, compute_toolbar_layout_with_insets};
use apus_core::capture::CapturePhase;
use apus_core::coords::{LogicalRect, LogicalSize, SafeAreaInsets};
use apus_core::ocr::DetectedBarcode;
use nsh_core::prelude::{
    AnyElement, Cursor, Interactive, IntoElement, MacOsBackdrop, MacOsBackdropBlending,
    MacOsBackdropMaterial, MacOsBackdropState, ParentElement, PointerEvents, PressEvent, Styled,
    computed, dynamic, image, px, rgba, text, view,
};

use super::state::{OcrUiState, OverlayController, ToastKind};
use crate::bridge::OverlayMode;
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

/// Returns `true` only when `barcode`'s trimmed payload passes
/// [`apus_core::ocr::is_safe_https_url`] (matching `DetectedBarcode::is_url()`
/// and `open_url_in_browser`).
#[must_use]
pub(super) fn is_openable_barcode_url(barcode: &DetectedBarcode) -> bool {
    apus_core::ocr::is_safe_https_url(barcode.payload.trim())
}

/// Computes the bottom offset (in logical points) for the floating barcode pill,
/// lifting it cleanly above the inline toolbar band and bottom resize handles
/// whenever the active selection/toolbar occupies the bottom edge.
#[must_use]
pub(super) fn compute_barcode_pill_bottom_offset(
    display_size: LogicalSize,
    safe_area: SafeAreaInsets,
    sel_rect: Option<LogicalRect>,
    has_secondary_bar: bool,
    visible_rows: usize,
) -> f32 {
    let base_bottom = safe_area.bottom + 20.0;
    let Some(sel_rect) = sel_rect else {
        return base_bottom as f32;
    };
    let rows = visible_rows.clamp(1, MAX_VISIBLE_BARCODES);
    let capsule_chrome = f64::from(metrics::CAPSULE_PAD * 2.0 + 2.0);
    let pill_h = capsule_chrome + (rows as f64) * 28.0 + (rows.saturating_sub(1) as f64) * 4.0;

    let toolbar_h = f64::from(metrics::CAPSULE_BTN_SIZE + metrics::CAPSULE_PAD * 2.0 + 2.0);
    let secondary_h = if has_secondary_bar { toolbar_h } else { 0.0 };
    let layout = compute_toolbar_layout_with_insets(
        sel_rect,
        display_size,
        LogicalSize::new(0.0, toolbar_h),
        LogicalSize::new(0.0, secondary_h),
        safe_area,
    );

    let toolbar_top = if has_secondary_bar {
        layout.primary.y.min(layout.secondary.y)
    } else {
        layout.primary.y
    };
    let toolbar_bottom = if has_secondary_bar {
        layout.primary.max_y().max(layout.secondary.max_y())
    } else {
        layout.primary.max_y()
    };

    let pill_bottom_y = display_size.height - base_bottom;
    let pill_top_y = pill_bottom_y - pill_h;
    let clearance = 8.0;

    let overlaps_toolbar =
        pill_top_y < toolbar_bottom + clearance && pill_bottom_y > toolbar_top - clearance;
    let overlaps_bottom_handle = matches!(layout.placement, ToolbarPlacement::BelowSelection)
        && pill_top_y < sel_rect.max_y() + clearance
        && pill_bottom_y > sel_rect.max_y() - clearance;

    if !overlaps_toolbar && !overlaps_bottom_handle {
        return base_bottom as f32;
    }

    let avoid_top = match layout.placement {
        ToolbarPlacement::BelowSelection => toolbar_top.min(sel_rect.max_y()),
        ToolbarPlacement::InsideBottom | ToolbarPlacement::AboveSelection => toolbar_top,
    };
    let lifted_bottom = (display_size.height - avoid_top) + 12.0;
    let max_bottom = (display_size.height - safe_area.top - 8.0 - pill_h).max(base_bottom);
    lifted_bottom.clamp(base_bottom, max_bottom) as f32
}

/// Renders a clickable floating pill near the bottom center of the display
/// whenever [`OverlayController::barcodes`] is non-empty.
pub fn overlay_barcode_pill(ctrl: OverlayController) -> AnyElement {
    let barcodes_sig = ctrl.barcodes;
    let session_sig = ctrl.session;
    let ocr_sig = ctrl.ocr;
    let tool_sig = ctrl.active_tool;
    let display_size = LogicalSize::new(ctrl.display.bounds.width, ctrl.display.bounds.height);
    let safe_area = ctrl.safe_area_insets();
    let selected_rect = computed(move || {
        let session = session_sig.get();
        if session.phase() != CapturePhase::Selected {
            return None;
        }
        session.selection().map(|sel| sel.rect())
    });

    dynamic(move || {
        let items = barcodes_sig.get();
        if items.is_empty() {
            return view().into_element();
        }
        let sel_rect = selected_rect.get();
        let has_secondary_bar = if ctrl.mode == OverlayMode::Record {
            false
        } else if matches!(ocr_sig.get(), OcrUiState::Ready(_)) {
            true
        } else {
            let active_tool = tool_sig.get();
            let subbar_tool = if active_tool == AnnotationTool::Select {
                ctrl.selected_shape_tool().unwrap_or(AnnotationTool::Select)
            } else {
                active_tool
            };
            subbar_tool != AnnotationTool::Select
        };
        let bottom_offset = compute_barcode_pill_bottom_offset(
            display_size,
            safe_area,
            sel_rect,
            has_secondary_bar,
            items.len(),
        );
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
            .tooltip(tooltip_pill(s.barcode_dismiss_tip, theme))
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

    if is_openable_barcode_url(barcode) {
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
                .tooltip(tooltip_pill(barcode.payload.trim(), theme))
                .on_press(move |_: &PressEvent| {
                    if !ctrl_open.open_barcode_url(&barcode_for_open) {
                        let lang = ctrl_open.bridge.current_language();
                        ctrl_open.show_toast(
                            strings(lang).pin_qr_open_failed,
                            ToastKind::Error,
                            2200,
                        );
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openable_barcode_url_requires_trimmed_lowercase_https() {
        let mk = |payload: &str| DetectedBarcode {
            payload: payload.to_string(),
            kind: "QR".to_string(),
            normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
        };
        assert!(is_openable_barcode_url(&mk("https://example.com/ok")));
        assert!(is_openable_barcode_url(&mk("  https://example.com/trim  ")));
        assert!(!is_openable_barcode_url(&mk("http://example.com/plain")));
        assert!(!is_openable_barcode_url(&mk("HTTPS://example.com/upper")));
        assert!(!is_openable_barcode_url(&mk("javascript:alert(1)")));
        assert!(!is_openable_barcode_url(&mk("PLAIN-TEXT")));
    }

    #[test]
    fn barcode_pill_lifts_above_bottom_toolbar_and_handles() {
        let display = LogicalSize::new(960.0, 600.0);
        let insets = SafeAreaInsets {
            top: 38.0,
            bottom: 12.0,
            left: 0.0,
            right: 0.0,
        };
        let base = (insets.bottom + 20.0) as f32;

        // Selection well above bottom edge: stays at default base offset.
        let mid_sel = LogicalRect::new(100.0, 100.0, 400.0, 250.0);
        let mid_offset =
            compute_barcode_pill_bottom_offset(display, insets, Some(mid_sel), true, 1);
        assert!((mid_offset - base).abs() < f32::EPSILON);

        // Full-screen selection (InsideBottom toolbar): lifts above primary + secondary bar.
        let full_sel = LogicalRect::new(0.0, 0.0, 960.0, 600.0);
        let full_offset =
            compute_barcode_pill_bottom_offset(display, insets, Some(full_sel), true, 1);
        assert!(
            full_offset > 100.0,
            "expected lifted pill above InsideBottom toolbar stack, got {full_offset}"
        );

        // Selection near bottom edge (BelowSelection primary overlaps default pill):
        // lifts cleanly above sel_rect.max_y() to clear both toolbar and resize handles.
        let low_sel = LogicalRect::new(100.0, 200.0, 400.0, 300.0);
        let low_offset =
            compute_barcode_pill_bottom_offset(display, insets, Some(low_sel), false, 1);
        let pill_bottom_y = f64::from(display.height as f32 - low_offset);
        assert!(
            pill_bottom_y <= low_sel.max_y() - 10.0,
            "expected pill bottom ({pill_bottom_y}) above selection bottom edge ({})",
            low_sel.max_y()
        );
    }
}
