//! Centralized NSH [`WindowAttributes`] presets for Captr's `Accessory` app.
//!
//! Because Captr runs with `ActivationPolicy::Accessory` (menu-bar-only, no
//! Dock icon), window activation, focusability, click-through behavior, and
//! Spaces participation must be chosen deliberately per window role:
//!
//! - [`interactive_overlay`]: Full-display capture/recording selection overlay
//!   that must accept keyboard shortcuts (`Esc`, `Cmd+C`, tool hotkeys) even
//!   when triggered while another application is active.
//! - [`passive_hud_overlay`]: Non-activating, non-focusable, click-through
//!   visual guides and presentation overlays (recording border, scroll guide,
//!   click ripples / keystroke HUD).
//! - [`floating_panel`]: Borderless floating utility panels (Smart Pins,
//!   Recording HUD, Scroll HUD) that float across all Spaces without stealing
//!   taskbar/Dock slots.

use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowLevel, WindowPointerEvents, Workspaces,
};

/// Borderless, transparent, full-display interactive capture overlay.
///
/// Pass `activate = true` for the primary overlay window so macOS activates
/// this `Accessory` app and routes keyboard shortcuts directly to the overlay;
/// pass `activate = false` for secondary display windows in the same session.
#[must_use]
pub fn interactive_overlay(activate: bool) -> WindowAttributes {
    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.level = Some(WindowLevel::ScreenSaver);
    attrs.workspaces = Some(Workspaces::All);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.activate = Some(activate);
    attrs.focusable = Some(true);
    attrs.taskbar = Some(false);
    attrs.resizable = Some(false);
    attrs.movable = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);
    // Escape is handled inside the overlay so it first exits inline text
    // editing, OCR, or active annotation tools before dismissing the session.
    attrs.close_on_escape = Some(false);
    attrs
}

/// Borderless, click-through, non-activating passive HUD or guide overlay.
#[must_use]
pub fn passive_hud_overlay(level: WindowLevel) -> WindowAttributes {
    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.level = Some(level);
    attrs.workspaces = Some(Workspaces::All);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.activate = Some(false);
    attrs.focusable = Some(false);
    attrs.taskbar = Some(false);
    attrs.resizable = Some(false);
    attrs.movable = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::None);
    attrs
}

/// Borderless floating utility panel (`WindowKind::Panel`) visible across all Spaces.
#[must_use]
pub fn floating_panel(resizable: bool) -> WindowAttributes {
    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.level = Some(WindowLevel::Floating);
    attrs.workspaces = Some(Workspaces::All);
    attrs.transparent = Some(true);
    attrs.shadow = Some(true);
    attrs.focusable = Some(true);
    attrs.taskbar = Some(false);
    attrs.resizable = Some(resizable);
    attrs.movable = Some(true);
    attrs.pointer_events = Some(WindowPointerEvents::Auto);
    attrs
}
