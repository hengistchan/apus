//! Screen Recording HUD, visual input effects overlay, and post-recording Preview modal.
//!
//! ## Module Contract
//! - Entrypoint: [`recording_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::recording_session`].
//! - When `session.is_recording == true`: renders the recording region guide border,
//!   optional click-ripple / keystroke HUD effects overlay, and floating control capsule
//!   (elapsed timer, audio/format badges, Stop / Cancel).
//! - When `session.is_recording == false`: renders the post-recording Preview window
//!   (video playback, timeline trim scrubber, MP4/GIF switcher, background 2-pass GIF
//!   quantization, Save / Copy / Open / Delete).

use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel, WindowPosition, Workspaces,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{AnyElement, IntoElement, ParentElement, Styled, px, size, view, when};

use crate::bridge::AppBridge;

/// Reactive host for active Screen Recording HUD and post-recording Preview windows.
pub fn recording_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.recording_session;
    let bridge_for_view = bridge.clone();

    view()
        .child(when(
            move || session_sig.get().is_some(),
            move || {
                let is_recording = session_sig.get_untracked().is_some_and(|s| s.is_recording);
                let bridge_close = bridge_for_view.clone();

                let mut attrs = WindowAttributes::default();
                if is_recording {
                    attrs.frame = Some(WindowFrameStyle::None);
                    attrs.level = Some(WindowLevel::Floating);
                    attrs.workspaces = Some(Workspaces::All);
                    attrs.transparent = Some(true);
                    attrs.taskbar = Some(false);
                }

                desktop_window()
                    .id(if is_recording {
                        "captr-recording-hud"
                    } else {
                        "captr-recording-preview"
                    })
                    .kind(if is_recording {
                        WindowKind::Panel
                    } else {
                        WindowKind::Normal
                    })
                    .title("Captr Recording")
                    .default_position(WindowPosition::Center)
                    .default_size(if is_recording {
                        size(px(260.0), px(44.0))
                    } else {
                        size(px(760.0), px(520.0))
                    })
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_recording();
                        }
                    })
                    .content(move || {
                        // Foundation stub: live recording HUD + effects + Preview modal
                        // will be implemented in this module.
                        view().size_full()
                    })
            },
        ))
        .into_element()
}
