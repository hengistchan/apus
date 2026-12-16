//! Captr desktop application library powered by NSH v0.9.0 (Pure Rust mode).
//!
//! ## Architecture
//! - [`bridge::AppBridge`]: centralized command, state, and reactive signal
//!   controller wrapping `captr-core` + `captr-platform` (structured cleanly for
//!   future `#[native_module]` TSX bindings).
//! - [`theme`]: semantic monochrome surface tokens, concentric radii, and NSH
//!   appearance helpers.
//! - [`i18n`]: English & Simplified Chinese string catalog.
//! - [`diagnostics`]: privacy-respecting Sentry + rolling local log writer.
//! - Feature window hosts mounted under [`CaptrApp`]:
//!   - [`overlay::overlay_host`] (`WindowKind::Overlay` per display)
//!   - [`pin::pin_host`] (`WindowKind::Panel` floating Smart Pins)
//!   - [`scroll::scroll_host`] (Scroll Capture guide + HUD)
//!   - [`recording::recording_host`] (Recording HUD + Effects + Preview)
//!   - [`settings::preferences_host`] (Preferences window)

pub mod bridge;
pub mod diagnostics;
pub mod i18n;
pub mod overlay;
pub mod pin;
pub mod recording;
pub mod scroll;
pub mod settings;
pub mod theme;
pub mod window_presets;

use nsh_core::desktop::QuitMode;
use nsh_core::element::desktop::set_quit_mode;
use nsh_core::prelude::{
    Component, IntoElement, NoEvent, ParentElement, Scope, provide_context, view,
};
use nsh_engine::Root;

use crate::bridge::AppBridge;

/// Root NSH component for the standalone Captr desktop application.
///
/// Runs as a macOS menu-bar Accessory app with explicit quit lifecycle and
/// mounts all reactive window hosts (overlay, pins, scroll, recording,
/// preferences) in a single shared reactive graph.
pub struct CaptrApp;

impl Component for CaptrApp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        set_quit_mode(QuitMode::Explicit);

        let bridge = AppBridge::new();
        bridge.bootstrap_shell();
        provide_context(bridge.clone());

        view()
            .child(overlay::overlay_host(bridge.clone()))
            .child(pin::pin_host(bridge.clone()))
            .child(scroll::scroll_host(bridge.clone()))
            .child(recording::recording_host(bridge.clone()))
            .child(settings::preferences_host(bridge))
    }
}

/// Builds the NSH [`Root`] for [`CaptrApp`] with Captr's app id and capabilities.
#[must_use]
pub fn captr_root() -> Root {
    Root::new::<CaptrApp>(|| ()).app_id("com.captr.app")
}
