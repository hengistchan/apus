//! Scroll Capture guide border and floating HUD module.
//!
//! ## Module Contract
//! - Entrypoint: [`scroll_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::scroll_session`].
//! - When active, renders:
//!   1. Click-through region guide border (`WindowKind::Overlay`, `WindowPointerEvents::None`).
//!   2. Floating Scroll HUD (`WindowKind::Panel`) with live stitched preview, frame counter,
//!      Done / Cancel / Copy / Save / Pin actions wired to `captr_core::scroll` and [`AppBridge`].

use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel, WindowPointerEvents, Workspaces,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, px, size, view, when};

use crate::bridge::AppBridge;

/// Reactive host for the active Scroll Capture guide and floating HUD.
pub fn scroll_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.scroll_session;
    let bridge_for_hud = bridge.clone();

    view()
        .child(when(
            move || session_sig.get().is_some(),
            move || {
                let bridge_close = bridge_for_hud.clone();
                let mut attrs = WindowAttributes::default();
                attrs.frame = Some(WindowFrameStyle::None);
                attrs.level = Some(WindowLevel::Floating);
                attrs.workspaces = Some(Workspaces::All);
                attrs.transparent = Some(true);
                attrs.taskbar = Some(false);
                attrs.pointer_events = Some(WindowPointerEvents::Auto);

                desktop_window()
                    .id("captr-scroll-hud")
                    .kind(WindowKind::Panel)
                    .default_size(size(px(280.0), px(120.0)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_scroll();
                        }
                    })
                    .content(move || {
                        // Foundation stub: click-through scroll guide + live stitched HUD
                        // will be implemented in this module.
                        view().size_full()
                    })
            },
        ))
        .into_element()
}
