//! Shared, styled NSH UI primitives used across Apus windows (Capture Overlay,
//! Smart Pin, Scroll Capture HUD, and Recording Preview).
//!
//! Aligned with NSH's official Coding Guides (`src/ui/` layer): shared visual
//! building blocks live here once so feature views never duplicate tooltip
//! pills, image-source helpers, or surface styling literals.

use std::future::Future;
use std::path::Path;
use std::sync::Arc;

use apus_core::image::RgbaImageData;
use apus_core::ocr::{DetectedBarcode, is_safe_https_url};
use apus_core::settings::ImageExportFormat;
use nsh_base::toast;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{
    AccessibilityRole, AnyElement, IntoElement, Owner, ParentElement, PointerEvents, SharedString,
    Styled, px, rgba, spawn, text, view,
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

/// Spawns a future scoped to `owner` when `owner` is still live.
///
/// Tasks started from `dynamic` or `effect` UI callbacks survive subtree reruns
/// and cancel cleanly when the owning window closes.
pub(crate) fn spawn_if_live(owner: Owner, future: impl Future<Output = ()> + 'static) {
    if !owner.is_live() {
        return;
    }
    owner.run(|| {
        drop(spawn(future));
    });
}

/// Returns the trimmed canonical `https://` payload when `barcode` is safe and
/// supported by `apus_platform::open_url_in_browser`, or `None` otherwise.
#[must_use]
pub(crate) fn openable_barcode_url(barcode: &DetectedBarcode) -> Option<String> {
    let trimmed = barcode.payload.trim();
    is_safe_https_url(trimmed).then(|| trimmed.to_string())
}

/// Returns the native Save Dialog filter label and allowed extensions for `format`.
#[must_use]
pub(crate) const fn save_dialog_filter(
    format: ImageExportFormat,
) -> (&'static str, &'static [&'static str]) {
    match format {
        ImageExportFormat::Png => ("PNG Image", &["png"]),
        ImageExportFormat::Jpeg => ("JPEG Image", &["jpg", "jpeg"]),
        ImageExportFormat::Webp => ("WebP Image", &["webp"]),
    }
}

/// Resolves the effective [`ImageExportFormat`] for a save path, honoring an
/// explicit recognized extension and falling back to `fallback`.
#[must_use]
pub(crate) fn resolve_save_format_for_path(
    path: &Path,
    fallback: ImageExportFormat,
) -> ImageExportFormat {
    path.extension()
        .and_then(|ext| ext.to_str())
        .and_then(ImageExportFormat::from_id)
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use apus_core::coords::LogicalRect;

    use super::*;

    #[test]
    fn openable_barcode_url_trims_and_matches_https_only_policy() {
        let make = |payload: &str| DetectedBarcode {
            payload: payload.to_string(),
            kind: "QR".to_string(),
            normalized_bounds: LogicalRect::new(0.0, 0.0, 0.2, 0.2),
        };
        assert_eq!(
            openable_barcode_url(&make("  https://example.com/path  ")).as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(openable_barcode_url(&make("http://example.com")), None);
        assert_eq!(openable_barcode_url(&make("HTTPS://example.com")), None);
        assert_eq!(openable_barcode_url(&make("javascript:alert(1)")), None);
        assert_eq!(openable_barcode_url(&make("PLAIN-TEXT")), None);
    }

    #[test]
    fn resolve_save_format_for_path_prefers_recognized_extension() {
        assert_eq!(
            resolve_save_format_for_path(Path::new("/tmp/a.jpg"), ImageExportFormat::Png),
            ImageExportFormat::Jpeg
        );
        assert_eq!(
            resolve_save_format_for_path(Path::new("/tmp/a.jpeg"), ImageExportFormat::Png),
            ImageExportFormat::Jpeg
        );
        assert_eq!(
            resolve_save_format_for_path(Path::new("/tmp/a.WEBP"), ImageExportFormat::Png),
            ImageExportFormat::Webp
        );
        assert_eq!(
            resolve_save_format_for_path(Path::new("/tmp/a.png"), ImageExportFormat::Jpeg),
            ImageExportFormat::Png
        );
        assert_eq!(
            resolve_save_format_for_path(Path::new("/tmp/noext"), ImageExportFormat::Webp),
            ImageExportFormat::Webp
        );
    }

    #[test]
    fn save_dialog_filter_matches_export_formats() {
        assert_eq!(
            save_dialog_filter(ImageExportFormat::Png),
            ("PNG Image", &["png"][..])
        );
        assert_eq!(
            save_dialog_filter(ImageExportFormat::Jpeg),
            ("JPEG Image", &["jpg", "jpeg"][..])
        );
        assert_eq!(
            save_dialog_filter(ImageExportFormat::Webp),
            ("WebP Image", &["webp"][..])
        );
    }
}
