//! Apus desktop application library powered by NSH v0.11.0 (Pure Rust mode).
//!
//! ## Architecture
//! - [`bridge::AppBridge`]: centralized command, state, and reactive signal
//!   controller wrapping `apus-core` + `apus-platform` (structured cleanly for
//!   future `#[native_module]` TSX bindings).
//! - [`theme`]: semantic monochrome surface tokens, concentric radii, and NSH
//!   appearance helpers.
//! - [`i18n`]: English & Simplified Chinese string catalog.
//! - [`diagnostics`]: privacy-respecting Sentry + rolling local log writer.
//! - Feature window hosts mounted under [`ApusApp`]:
//!   - [`overlay::overlay_host`] (`WindowKind::Overlay` per display)
//!   - [`pin::pin_host`] (`WindowKind::Panel` floating Smart Pins)
//!   - [`scroll::scroll_host`] (Scroll Capture guide + HUD)
//!   - [`recording::recording_host`] (Recording HUD + Effects + Preview)
//!   - [`settings::preferences_host`] (Preferences window)

pub mod bridge;
pub mod diagnostics;
pub mod i18n;
pub mod icons;
pub mod overlay;
pub mod pin;
pub mod recording;
pub mod scroll;
pub mod settings;
pub mod theme;
pub mod ui;
pub mod window_presets;

use nsh_core::access::Capabilities;
use nsh_core::desktop::{QuitMode, WindowLevel};
use nsh_core::element::desktop::set_quit_mode;
use nsh_core::prelude::{
    Component, IntoElement, NoEvent, ParentElement, Scope, provide_context, view,
};
use nsh_engine::Root;

use crate::bridge::AppBridge;

/// Root NSH component for the standalone Apus desktop application.
///
/// Runs as a macOS menu-bar Accessory app with explicit quit lifecycle and
/// mounts all reactive window hosts (overlay, pins, scroll, recording,
/// preferences) in a single shared reactive graph.
pub struct ApusApp;

/// Hard cap (64 MiB instead of NSH's default 256 MiB) for NSH's process-wide
/// decoded image `MemoryCache` so closed overlays, pins, and previews cannot
/// leave hundreds of megabytes of `CGImage`/CA backing stores resident.
const APUS_IMAGE_CACHE_LIMIT_BYTES: usize = 64 * 1024 * 1024;

impl Component for ApusApp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        set_quit_mode(QuitMode::Explicit);
        nsh_core::image::budget().set_limit(APUS_IMAGE_CACHE_LIMIT_BYTES);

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

/// Builds the NSH [`Root`] for [`ApusApp`] with Apus's app id and capabilities.
#[must_use]
pub fn apus_root() -> Root {
    let mut capabilities = Capabilities::all();
    if let Some(windows) = capabilities.windows.as_mut() {
        windows.overlay = true;
        windows.levels = vec![
            WindowLevel::Normal,
            WindowLevel::Floating,
            WindowLevel::AboveDock,
            WindowLevel::ScreenSaver,
        ];
    }
    Root::new::<ApusApp>(|| ())
        .app_id("com.apus.app")
        .capabilities(capabilities)
}

#[cfg(test)]
mod tests {
    use nsh_core::access::Access;
    use nsh_core::desktop::{WindowKind, WindowLevel};

    use super::apus_root;

    #[test]
    fn apus_root_grants_overlay_and_desktop_capabilities() {
        let root = apus_root();
        let caps = root
            .capabilities_ref()
            .expect("apus_root must explicitly declare capabilities")
            .clone();
        let access = Access {
            declared: caps,
            granted: None,
        };
        assert!(access.allows_application());
        assert!(access.allows_clipboard());
        assert!(access.allows_picker());
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::interactive_overlay(true),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::passive_hud_overlay(WindowLevel::AboveDock),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::passive_hud_overlay(WindowLevel::ScreenSaver),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Panel,
                    &crate::window_presets::floating_panel(true),
                    0,
                )
                .is_ok()
        );
    }
}
