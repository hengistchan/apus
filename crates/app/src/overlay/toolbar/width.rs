//! Dynamic capsule width estimators used by
//! `apus_core::annotation::compute_toolbar_layout_with_insets` so the primary
//! toolbar and secondary strips never overflow or jump.

use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};

use super::components::{CAPSULE_ITEM_GAP, DIVIDER_OUTER_WIDTH, SWATCH_BTN_SIZE};
use crate::i18n::Strings;
use crate::overlay::state::COLOR_PALETTE;
use crate::theme::metrics;

/// Estimates horizontal text width for ASCII and CJK labels in 12px system font.
#[must_use]
pub(super) fn estimate_label_width(label: &str) -> f64 {
    label
        .chars()
        .map(|ch| if ch.is_ascii() { 7.0 } else { 12.0 })
        .sum()
}

#[must_use]
pub(super) fn estimate_icon_label_btn_width(label: &str) -> f64 {
    18.0 + 14.0 + 5.0 + estimate_label_width(label)
}

#[must_use]
pub(super) fn estimate_text_btn_width(label: &str) -> f64 {
    18.0 + estimate_label_width(label)
}

#[must_use]
pub(super) fn estimate_capsule_width(item_widths: &[f64]) -> f64 {
    let outer_chrome = f64::from(metrics::CAPSULE_PAD * 2.0 + 2.0);
    let gaps = CAPSULE_ITEM_GAP * item_widths.len().saturating_sub(1) as f64;
    let items: f64 = item_widths.iter().sum();
    (outer_chrome + gaps + items).ceil()
}

#[must_use]
pub(super) fn estimate_primary_toolbar_width(
    visible_tool_count: usize,
    ocr_label: &str,
    copy_label: &str,
) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut items = Vec::with_capacity(visible_tool_count + 10);
    items.resize(visible_tool_count, icon);
    if visible_tool_count > 0 {
        items.push(DIVIDER_OUTER_WIDTH);
    }
    items.extend([
        icon, // undo
        icon, // redo
        DIVIDER_OUTER_WIDTH,
        estimate_icon_label_btn_width(ocr_label),
        icon, // scroll
        icon, // pin
        icon, // save
        estimate_icon_label_btn_width(copy_label),
        icon, // close
    ]);
    estimate_capsule_width(&items)
}

#[must_use]
pub(super) fn estimate_style_subbar_width(show_fill_modes: bool) -> f64 {
    let swatch = f64::from(SWATCH_BTN_SIZE);
    let btn = f64::from(metrics::CAPSULE_BTN_SIZE);
    let mut widths = Vec::with_capacity(COLOR_PALETTE.len() + 8);
    widths.resize(COLOR_PALETTE.len(), swatch);
    widths.push(DIVIDER_OUTER_WIDTH);
    widths.extend([btn, btn, btn]);
    if show_fill_modes {
        widths.push(DIVIDER_OUTER_WIDTH);
        widths.extend([btn, btn, btn]);
    }
    estimate_capsule_width(&widths)
}

#[must_use]
pub(super) fn estimate_mosaic_subbar_width(
    pixel_label: &str,
    blur_label: &str,
    area_label: &str,
    brush_label: &str,
) -> f64 {
    let dot = f64::from(metrics::CAPSULE_BTN_SIZE);
    estimate_capsule_width(&[
        estimate_text_btn_width(pixel_label),
        estimate_icon_label_btn_width(blur_label),
        DIVIDER_OUTER_WIDTH,
        estimate_icon_label_btn_width(area_label),
        estimate_icon_label_btn_width(brush_label),
        DIVIDER_OUTER_WIDTH,
        dot,
        dot,
        dot,
    ])
}

#[must_use]
pub(super) fn estimate_spotlight_subbar_width() -> f64 {
    estimate_capsule_width(&[
        estimate_text_btn_width("35%"),
        estimate_text_btn_width("55%"),
        estimate_text_btn_width("75%"),
    ])
}

#[must_use]
pub(super) fn estimate_ocr_subbar_width(
    count_label: &str,
    all_label: &str,
    copy_text_label: &str,
) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    estimate_capsule_width(&[
        12.0 + estimate_label_width(count_label),
        estimate_text_btn_width(all_label),
        estimate_icon_label_btn_width(copy_text_label),
        icon,
    ])
}

#[must_use]
pub(super) fn estimate_recording_bar_width(opts: RecordingOptions, s: &Strings) -> f64 {
    let icon = f64::from(metrics::CAPSULE_BTN_SIZE);
    let fps_label = format!("{}fps", opts.fps);
    let mut items = vec![
        estimate_text_btn_width("MP4"),
        estimate_text_btn_width("GIF"),
        DIVIDER_OUTER_WIDTH,
        estimate_text_btn_width(&fps_label),
    ];
    if opts.format == RecordingFormat::Mp4 {
        let codec_label = match opts.codec {
            VideoCodec::H264 => "H.264",
            VideoCodec::Hevc => "HEVC",
        };
        items.push(estimate_text_btn_width(codec_label));
        items.push(DIVIDER_OUTER_WIDTH);
        items.push(estimate_text_btn_width(s.rec_sys_audio));
        items.push(estimate_text_btn_width(s.rec_mic));
    }
    items.push(DIVIDER_OUTER_WIDTH);
    items.push(estimate_text_btn_width(s.rec_click_highlight));
    items.push(estimate_text_btn_width(s.rec_keystrokes));
    items.push(DIVIDER_OUTER_WIDTH);
    items.push(icon); // cancel
    items.push(estimate_icon_label_btn_width(s.rec_start));
    estimate_capsule_width(&items)
}
