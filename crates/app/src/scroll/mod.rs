//! Scroll Capture guide border and floating HUD module.
//!
//! ## Module Contract
//! - Entrypoint: [`scroll_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`crate::bridge::AppBridge::scroll_session_signal`].
//! - When active, renders two borderless NSH windows:
//!   1. Click-through region guide border (`WindowKind::Overlay`,
//!      `WindowLevel::AboveDock`, `Workspaces::All`, `WindowPointerEvents::None`).
//!   2. Floating Scroll HUD (`WindowKind::Panel`, `WindowLevel::Floating`,
//!      `Workspaces::All`, `.window_drag(true)`) rendered by [`scroll_hud_content`].

mod hud;
pub mod pipeline;
mod state;

pub use hud::scroll_hud_content;
pub use state::ScrollHudState;

#[cfg(test)]
use hud::*;

use std::time::Duration;

use apus_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, display_local_to_physical};
use nsh_core::desktop::{WindowKind, WindowLevel, WindowPosition};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, IntoElement, ParentElement, Styled, cleanup, each, point, px, set_interval, size,
    view,
};

use crate::bridge::{AppBridge, ScrollSession};
use crate::scroll::pipeline::{
    ScrollPhase, ScrollPipeline, compute_scroll_guide_bounds, compute_scroll_hud_bounds,
};
use crate::theme::{SurfaceTheme, reduced_motion_enabled};

/// Interval at which the UI thread drains coalesced stitcher progress updates.
const UI_POLL_INTERVAL: Duration = Duration::from_millis(60);

/// Number of UI poll ticks per guide-border accent pulse half-cycle (~600ms).
const GUIDE_PULSE_TICKS: u32 = 10;

/// Reactive host for the active Scroll Capture guide border and floating HUD.
pub fn scroll_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.scroll_session_signal();
    let bridge_for_session = bridge.clone();

    view()
        .child(each(
            move || {
                session_sig
                    .get()
                    .map(|session| vec![session.id])
                    .unwrap_or_default()
            },
            |id| *id,
            move |id_sig, _idx| {
                let session_id = id_sig.get_untracked();
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                if session.id != session_id {
                    return view().into_element();
                }
                mount_scroll_session(bridge_for_session.clone(), session)
            },
        ))
        .into_element()
}

fn mount_scroll_session(bridge: AppBridge, session: ScrollSession) -> AnyElement {
    let scale = session.display.scale_factor.max(1.0);
    let phys_rect = display_local_to_physical(session.region, scale).unwrap_or_else(|_| {
        PhysicalRect::new(
            (session.region.x * scale).round() as i32,
            (session.region.y * scale).round() as i32,
            (session.region.width * scale).round().max(1.0) as u32,
            (session.region.height * scale).round().max(1.0) as u32,
        )
    });
    let global_origin = LogicalPoint::new(
        session.display.bounds.x + session.region.x,
        session.display.bounds.y + session.region.y,
    );
    let guide_bounds = compute_scroll_guide_bounds(session.display.bounds, session.region);
    let hud_bounds = compute_scroll_hud_bounds(session.display.bounds, session.region);

    let seed_frame = session.seed_frame;
    let pipeline = match bridge.services.clone() {
        Some(services) => ScrollPipeline::start_with_seed(
            services,
            session.display.id,
            phys_rect,
            scale,
            seed_frame,
        ),
        None => match seed_frame {
            Some(seed) => ScrollPipeline::with_seed_frame(seed),
            None => ScrollPipeline::idle(),
        },
    };

    let mut state = ScrollHudState::new(pipeline.clone(), scale, global_origin);
    state.max_pin_height = (session.display.bounds.height * 0.85).clamp(720.0, 1080.0);
    if let Some(progress) = state.pipeline.take_latest_progress() {
        state.apply_progress(progress);
    } else if let Some(snapshot) = state.pipeline.snapshot_preview(scale) {
        state.apply_progress(snapshot);
    }

    // Ensure the background capture stream always stops when this session unmounts.
    let pipeline_cleanup = pipeline.clone();
    cleanup(move || {
        pipeline_cleanup.stop();
    });

    // Periodically drain coalesced progress updates from the background stitcher
    // onto the NSH reactive graph and drive the subtle capturing border pulse.
    let state_poll = state.clone();
    let reduce_motion = reduced_motion_enabled();
    let tick_counter = std::cell::Cell::new(0_u32);
    drop(set_interval(UI_POLL_INTERVAL, move || {
        if state_poll.phase.get_untracked() != ScrollPhase::Completed
            && let Some(progress) = state_poll.pipeline.take_latest_progress()
        {
            state_poll.apply_progress(progress);
        }
        if !reduce_motion && state_poll.phase.get_untracked() == ScrollPhase::Capturing {
            let next = tick_counter.get().wrapping_add(1);
            tick_counter.set(next);
            if next.is_multiple_of(GUIDE_PULSE_TICKS) {
                state_poll.guide_pulse.update(|v| *v = !*v);
            }
        }
    }));

    view()
        .child(build_guide_window(session.id, guide_bounds, state.clone()))
        .child(build_hud_window(session.id, hud_bounds, bridge, state))
        .into_element()
}

/// Builds the click-through borderless overlay window framing the scroll region.
fn build_guide_window(session_id: u64, bounds: LogicalRect, state: ScrollHudState) -> AnyElement {
    let attrs = crate::window_presets::passive_hud_overlay(WindowLevel::AboveDock);

    let phase_sig = state.phase;
    let mismatch_sig = state.last_mismatch;
    let pulse_sig = state.guide_pulse;

    desktop_window()
        .id(format!("apus-scroll-guide-{session_id}"))
        .kind(WindowKind::Overlay)
        .default_position(WindowPosition::At(point(
            px(bounds.x as f32),
            px(bounds.y as f32),
        )))
        .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
        .attributes(attrs)
        .content(move || {
            view()
                .size_full()
                .border_2()
                .rounded(px(2.0))
                .border_color(move || {
                    let color = match phase_sig.get() {
                        ScrollPhase::Completed => 0x34C759D9,
                        ScrollPhase::Paused => 0xF59E0BD9,
                        ScrollPhase::Capturing => {
                            if mismatch_sig.get() {
                                0xEF4444FF
                            } else if pulse_sig.get() {
                                0x3898FFFF
                            } else {
                                0x0A84FFFF
                            }
                        }
                    };
                    SurfaceTheme::hsla(color)
                })
        })
        .into_element()
}

/// Builds the floating draggable Scroll HUD panel window.
fn build_hud_window(
    session_id: u64,
    bounds: LogicalRect,
    bridge: AppBridge,
    state: ScrollHudState,
) -> AnyElement {
    let mut attrs = crate::window_presets::floating_panel(false);
    attrs.close_on_escape = Some(false);

    let bridge_close = bridge.clone();
    let state_close = state.clone();
    let bridge_content = bridge;
    let state_content = state;

    desktop_window()
        .id(format!("apus-scroll-hud-{session_id}"))
        .kind(WindowKind::Panel)
        .default_position(WindowPosition::At(point(
            px(bounds.x as f32),
            px(bounds.y as f32),
        )))
        .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
        .attributes(attrs)
        .on_open_change(move |e| {
            if !e.open {
                state_close.cancel_and_close(&bridge_close);
            }
        })
        .content(move || scroll_hud_content(bridge_content.clone(), state_content.clone()))
        .into_element()
}

#[cfg(test)]
mod tests;
