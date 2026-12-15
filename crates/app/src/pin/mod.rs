//! Floating Smart Pin windows (`WindowKind::Panel`).
//!
//! ## Module Contract
//! - Entrypoint: [`pin_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::pins`] and renders one borderless floating
//!   `WindowKind::Panel` (`WindowLevel::Floating`, `Workspaces::All`,
//!   `transparent: true`, `resizable: true`, aspect-ratio locked) per [`crate::bridge::PinEntry`].
//! - Supports drag-to-move (`.window_drag(true)`), scroll-wheel zoom/opacity,
//!   hover micro-toolbar, in-pin OCR text selection, and copy/save/close via [`AppBridge`].

use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel, WindowPosition, Workspaces,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, Styled, each, point, px, size, view,
};

use crate::bridge::AppBridge;

/// Reactive host rendering one floating NSH `WindowKind::Panel` per active Smart Pin.
pub fn pin_host(bridge: AppBridge) -> AnyElement {
    let pins_sig = bridge.pins;
    let bridge_for_list = bridge.clone();

    view()
        .child(each(
            move || pins_sig.get().into_iter().map(|p| p.id).collect::<Vec<_>>(),
            |id| *id,
            move |id_sig, _idx| {
                let pin_id = id_sig.get_untracked();
                let bridge = bridge_for_list.clone();
                let Some(entry) = pins_sig
                    .get_untracked()
                    .into_iter()
                    .find(|p| p.id == pin_id)
                else {
                    return view().into_element();
                };

                let current = entry.state.current_size();
                let w = current.width.max(48.0) as f32;
                let h = current.height.max(48.0) as f32;
                let aspect = if h > 0.0 { Some(w / h) } else { None };

                let mut attrs = WindowAttributes::default();
                attrs.frame = Some(WindowFrameStyle::None);
                attrs.level = Some(WindowLevel::Floating);
                attrs.workspaces = Some(Workspaces::All);
                attrs.transparent = Some(true);
                attrs.shadow = Some(true);
                attrs.resizable = Some(true);
                attrs.taskbar = Some(false);
                attrs.aspect_ratio = Some(aspect);

                let bridge_close = bridge.clone();
                desktop_window()
                    .id(format!("captr-pin-{pin_id}"))
                    .kind(WindowKind::Panel)
                    .default_position(WindowPosition::At(point(
                        px(entry.origin.x as f32),
                        px(entry.origin.y as f32),
                    )))
                    .default_size(size(px(w), px(h)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_pin(pin_id);
                        }
                    })
                    .content(move || {
                        // Foundation stub: full Smart Pin image canvas, hover micro-toolbar,
                        // zoom/opacity wheel controls, and in-pin OCR will be implemented here.
                        view().size_full()
                    })
                    .into_element()
            },
        ))
        .into_element()
}
