//! Compact floating toast pill displayed over the capture overlay (OCR status,
//! copied color feedback, permission reminders).

use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, PointerEvents, Styled, dynamic, px, view,
};

use super::state::{OverlayController, ToastKind};
use crate::ui::{ToastTone, status_toast_pill};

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
        let tone = match toast.kind {
            ToastKind::Info => ToastTone::Status {
                dot_rgba: Some(0x0A84FFFF),
            },
            ToastKind::Success => ToastTone::Status {
                dot_rgba: Some(0x22C55EFF),
            },
            ToastKind::Error => ToastTone::Alert {
                dot_rgba: 0xEF4444FF,
            },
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
            .child(status_toast_pill(toast.message, tone, false, theme))
            .into_element()
    })
}
