//! Shared, styled NSH UI primitives used across Apus windows (Capture Overlay,
//! Smart Pin, Scroll Capture HUD, and Recording Preview).
//!
//! Aligned with NSH's official Coding Guides (`src/ui/` layer): shared visual
//! building blocks live here once so feature views never duplicate tooltip
//! pills, image-source helpers, or surface styling literals.

use std::sync::Arc;

use apus_core::image::RgbaImageData;
use nsh_base::toast;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{
    AccessibilityRole, AnyElement, IntoElement, ParentElement, PointerEvents, SharedString, Styled,
    px, rgba, text, view,
};

use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics};

/// Compact frosted tooltip pill element shared by floating toolbars
/// (Capture Overlay and Smart Pin).
#[must_use]
pub fn tooltip_pill(label: &str, theme: SurfaceTheme) -> AnyElement {
    view()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .child(
            text(SharedString::from(label.to_owned()))
                .text_size(px(11.0))
                .text_color(rgba(theme.ink_primary)),
        )
        .into_element()
}

/// Reactive variant of [`tooltip_pill`] whose label updates in place without
/// remounting its owning button.
#[must_use]
pub fn tooltip_pill_reactive(
    label_fn: impl Fn() -> &'static str + 'static,
    theme: SurfaceTheme,
) -> AnyElement {
    view()
        .px(px(7.0))
        .py(px(3.0))
        .rounded(px(5.0))
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .child(
            text(label_fn)
                .text_size(px(11.0))
                .text_color(rgba(theme.ink_primary)),
        )
        .into_element()
}

/// Semantic tone for a floating status toast rendered via [`status_toast_pill`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastTone {
    /// Advisory status update (`AccessibilityRole::Status`), optionally with an accent dot.
    Status { dot_rgba: Option<u32> },
    /// Urgent failure or error notice (`AccessibilityRole::Alert`) with a red accent dot.
    Alert { dot_rgba: u32 },
}

/// Non-interactive frosted status toast pill backed by `nsh_base::toast::toast`
/// so VoiceOver/screen-reader announcements and ARIA roles work automatically
/// across Capture Overlay and Smart Pin windows.
#[must_use]
pub fn status_toast_pill(
    message: String,
    tone: ToastTone,
    compact: bool,
    theme: SurfaceTheme,
) -> AnyElement {
    let (role, dot_rgba) = match tone {
        ToastTone::Status { dot_rgba } => (AccessibilityRole::Status, dot_rgba),
        ToastTone::Alert { dot_rgba } => (AccessibilityRole::Alert, Some(dot_rgba)),
    };
    let label = SharedString::from(message.clone());

    let mut pill = view()
        .flex_row()
        .items_center()
        .pointer_events(PointerEvents::None)
        .bg(rgba(theme.bg))
        .border_1()
        .border_color(rgba(theme.hairline))
        .shadow(floating_capsule_shadow_for(theme.is_dark));

    pill = if compact {
        pill.gap(px(6.0))
            .px(px(8.0))
            .py(px(3.0))
            .rounded(px(metrics::PIN_BAR_INNER_RADIUS))
    } else {
        pill.gap(px(8.0))
            .px(px(12.0))
            .py(px(7.0))
            .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
    };

    if let Some(dot_color) = dot_rgba {
        pill = pill.child(
            view()
                .w(px(7.0))
                .h(px(7.0))
                .rounded(px(4.0))
                .bg(rgba(dot_color)),
        );
    }

    let text_el = if compact {
        text(message).text_xs().text_color(rgba(theme.ink_primary))
    } else {
        text(message)
            .text_size(px(12.0))
            .text_color(rgba(theme.ink_primary))
    };

    toast()
        .role(Some(role))
        .accessibility_label(Some(label))
        .swipe_direction(None)
        .child(pill.child(text_el))
        .into_element()
}

/// Converts an owned [`RgbaImageData`] frame into an NSH [`ImageSrc`],
/// returning `None` if the frame is empty.
#[must_use]
pub fn rgba_preview_src(preview: RgbaImageData) -> Option<ImageSrc> {
    if preview.size.width == 0 || preview.size.height == 0 || preview.rgba.is_empty() {
        return None;
    }
    Some(ImageSrc::rgba(
        preview.size.width,
        preview.size.height,
        Arc::from(preview.rgba),
    ))
}

/// Returns a 1×1 transparent placeholder [`ImageSrc`] so reactive `image(...)`
/// elements can update pixels in place without remounting.
#[must_use]
pub fn transparent_1x1_src() -> ImageSrc {
    ImageSrc::rgba(1, 1, Arc::from([0_u8, 0, 0, 0]))
}
