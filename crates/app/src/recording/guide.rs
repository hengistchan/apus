//! Click-through recording region guide border and optional pre-recording
//! countdown overlay window.

use apus_core::coords::LogicalRect;
use nsh_core::desktop::{WindowKind, WindowLevel, WindowPosition};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, FontWeight, Interactive, IntoElement, ParentElement, Signal, Styled, point, px,
    rgba, size, text, view, when,
};

const GUIDE_OUTSET: f64 = 2.0;

/// Renders the inner region guide border and optional centered countdown numeral.
pub(super) fn region_guide_content(countdown_remaining: Signal<Option<u8>>) -> AnyElement {
    view()
        .size_full()
        .border_2()
        .border_color(rgba(0xEF4444FF))
        .rounded(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .child(when(
            move || countdown_remaining.get().is_some(),
            move || {
                view()
                    .test_id("rec-countdown-badge")
                    .w(px(72.0))
                    .h(px(72.0))
                    .rounded(px(36.0))
                    .bg(rgba(0x18181BD9))
                    .border_1()
                    .border_color(rgba(0xFFFFFF2E))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        text(move || {
                            countdown_remaining
                                .get()
                                .map_or_else(String::new, |n| n.to_string())
                        })
                        .text_size(px(36.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(0xFFFFFFFF)),
                    )
            },
        ))
        .into_element()
}

/// Renders the click-through red-accent recording region guide frame.
pub(super) fn region_guide_window(
    session_id: u64,
    global_region: LogicalRect,
    countdown_remaining: Signal<Option<u8>>,
) -> AnyElement {
    let attrs = crate::window_presets::passive_hud_overlay(WindowLevel::Floating);

    let x = (global_region.x - GUIDE_OUTSET) as f32;
    let y = (global_region.y - GUIDE_OUTSET) as f32;
    let w = (global_region.width + GUIDE_OUTSET * 2.0).max(4.0) as f32;
    let h = (global_region.height + GUIDE_OUTSET * 2.0).max(4.0) as f32;

    desktop_window()
        .id(format!("apus-recording-guide-{session_id}"))
        .kind(WindowKind::Overlay)
        .default_position(WindowPosition::At(point(px(x), px(y))))
        .default_size(size(px(w), px(h)))
        .attributes(attrs)
        .content(move || region_guide_content(countdown_remaining))
        .into_element()
}
