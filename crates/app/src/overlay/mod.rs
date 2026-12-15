//! Per-display capture overlay module (Smart Snap, pixel loupe & color picker,
//! dimension ruler, inline frosted-glass toolbar, vector annotations, OCR).
//!
//! ## Module Contract
//! - Entrypoint: [`overlay_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::overlay_session`] and spawns one borderless
//!   `WindowKind::Overlay` window per captured display (`WindowLevel::AboveDock`,
//!   `Workspaces::All`, `transparent: true`, `shadow: false`, `activate: false`,
//!   `focusable: true`, `WindowPointerEvents::Auto`).
//! - All capture actions (Copy, Save, Pin, Scroll, Record, Cancel) dispatch back
//!   through [`AppBridge`].

use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel, WindowPointerEvents,
    WindowPosition, Workspaces,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, Styled, each, point, px, size, view,
};

use crate::bridge::AppBridge;

/// Reactive host rendering one borderless NSH `WindowKind::Overlay` per display
/// whenever [`AppBridge::overlay_session`] is active.
pub fn overlay_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.overlay_session;
    let bridge_for_list = bridge.clone();

    view()
        .child(each(
            move || {
                session_sig
                    .get()
                    .map(|session| {
                        (0..session.frames.len())
                            .map(|idx| (session.id, idx))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            },
            |key| *key,
            move |key_sig, _idx| {
                let (session_id, idx) = key_sig.get_untracked();
                let bridge = bridge_for_list.clone();
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                let Some(frame) = session.frames.get(idx) else {
                    return view().into_element();
                };
                let bounds = frame.display.bounds;
                let mut attrs = WindowAttributes::default();
                attrs.frame = Some(WindowFrameStyle::None);
                attrs.level = Some(WindowLevel::AboveDock);
                attrs.workspaces = Some(Workspaces::All);
                attrs.transparent = Some(true);
                attrs.shadow = Some(false);
                attrs.activate = Some(false);
                attrs.focusable = Some(true);
                attrs.taskbar = Some(false);
                attrs.resizable = Some(false);
                attrs.movable = Some(false);
                attrs.pointer_events = Some(WindowPointerEvents::Auto);
                attrs.close_on_escape = Some(true);

                let bridge_close = bridge.clone();
                desktop_window()
                    .id(format!("captr-overlay-{session_id}-{}", frame.display.id))
                    .kind(WindowKind::Overlay)
                    .default_position(WindowPosition::At(point(
                        px(bounds.x as f32),
                        px(bounds.y as f32),
                    )))
                    .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_overlay();
                        }
                    })
                    .content(move || {
                        // Foundation stub: full frozen backdrop, Smart Snap, loupe,
                        // inline toolbar, vector annotations, and OCR layer will be
                        // implemented in this module.
                        view().size_full()
                    })
                    .into_element()
            },
        ))
        .into_element()
}
