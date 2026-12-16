//! Compact floating toast pill displayed over the capture overlay (OCR status,
//! copied color feedback, permission reminders).

use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, PointerEvents, Styled, dynamic, px, rgba, text, view,
};

use super::state::{OverlayController, ToastKind};
use crate::theme::{floating_capsule_shadow_for, metrics};

/// Renders a non-interactive floating status pill centered near the top of the
/// display whenever [`OverlayController::toast`] is `Some`.
pub fn overlay_toast(ctrl: OverlayController) -> AnyElement {
    let toast_sig = ctrl.toast;
    let bridge = ctrl.bridge.clone();
    let top_offset = (ctrl.safe_area_insets().top as f32) + 18.0;

    dynamic(move || {
        let Some(toast) = toast_sig.get() else {
            return view().into_element();
        };
        let theme = bridge.surface_theme();
        let dot_color = match toast.kind {
            ToastKind::Info => 0x0A84FFFF,
            ToastKind::Success => 0x22C55EFF,
            ToastKind::Error => 0xEF4444FF,
        };

        view()
            .absolute()
            .top(px(top_offset))
            .left(px(0.0))
            .right(px(0.0))
            .flex()
            .justify_center()
            .pointer_events(PointerEvents::None)
            .z_index(60)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
                    .bg(rgba(theme.bg))
                    .border_1()
                    .border_color(rgba(theme.hairline))
                    .shadow(floating_capsule_shadow_for(theme.is_dark))
                    .child(
                        view()
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded(px(4.0))
                            .bg(rgba(dot_color)),
                    )
                    .child(
                        text(toast.message)
                            .text_size(px(12.0))
                            .text_color(rgba(theme.ink_primary)),
                    ),
            )
            .into_element()
    })
}
