//! Isolated GPUI `Entity` for floating status toasts inside the capture overlay.
//!
//! Showing or auto-dismissing a toast notifies only this entity, avoiding a full
//! `CaptureOverlayView` / canvas / toolbar rebuild.

use std::time::Duration;

use gpui_kit::{
    AnimationExt, Context, InteractiveElement, IntoElement, ParentElement, Render, Styled, Window,
    div, px, rgba,
};

use crate::tokens::{
    SurfaceTheme, fast_out_animation, floating_capsule_shadow_for, motion, reduced_motion_enabled,
};

const TOAST_AUTO_DISMISS_MS: u64 = 1800;

/// Lightweight entity owning the transient capture-overlay status toast.
pub(super) struct OverlayToastView {
    message: Option<String>,
    seq: u64,
    theme: SurfaceTheme,
    top_inset: f32,
}

impl OverlayToastView {
    #[must_use]
    pub(super) fn new(theme: SurfaceTheme, top_inset: f32) -> Self {
        Self {
            message: None,
            seq: 0,
            theme,
            top_inset,
        }
    }

    pub(super) fn set_theme(
        &mut self,
        theme: SurfaceTheme,
        top_inset: f32,
        cx: &mut Context<Self>,
    ) {
        if self.theme.is_dark != theme.is_dark || (self.top_inset - top_inset).abs() > 0.5 {
            self.theme = theme;
            self.top_inset = top_inset;
            if self.message.is_some() {
                cx.notify();
            }
        }
    }

    pub(super) fn show_persistent(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.seq = self.seq.wrapping_add(1);
        self.message = Some(message.into());
        cx.notify();
    }

    pub(super) fn show(&mut self, message: impl Into<String>, cx: &mut Context<Self>) {
        self.seq = self.seq.wrapping_add(1);
        let seq = self.seq;
        self.message = Some(message.into());
        cx.notify();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(TOAST_AUTO_DISMISS_MS))
                .await;
            let _ = this.update(cx, |toast, cx| {
                if toast.seq == seq && toast.message.is_some() {
                    toast.message = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        self.seq = self.seq.wrapping_add(1);
        if self.message.take().is_some() {
            cx.notify();
        }
    }
}

impl Render for OverlayToastView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let Some(message) = &self.message else {
            return div();
        };
        let theme = self.theme;
        let reduced = reduced_motion_enabled();
        let pill = div()
            .id(("captr-overlay-toast", self.seq as usize))
            .px(px(14.0))
            .py(px(6.0))
            .rounded(px(999.0))
            .bg(rgba(theme.bg))
            .border_1()
            .border_color(rgba(theme.hairline))
            .text_color(rgba(theme.ink_primary))
            .text_sm()
            .shadow(floating_capsule_shadow_for(theme.is_dark))
            .child(message.clone())
            .with_animation(
                ("captr-toast-enter", self.seq as usize),
                fast_out_animation(motion::SUBBAR_ENTER_MS),
                move |el, delta| {
                    if reduced {
                        el
                    } else {
                        el.opacity(0.2 + 0.8 * delta)
                    }
                },
            );
        div()
            .absolute()
            .top(px(18.0 + self.top_inset))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(pill)
    }
}
