//! Click-through presentation effects overlay during active screen recording.
//!
//! Renders animated mouse-click highlight ripples via NSH [`canvas`] (`Painter`)
//! and a floating frosted-glass Keystroke HUD pill at the bottom of the
//! recording region, driven by `captr_platform::InputActivityMonitor`.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use captr_core::coords::{LogicalPoint, LogicalRect};
use captr_platform::{InputActivityEvent, InputMonitorGuard};
use nsh_core::desktop::{
    WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel, WindowPointerEvents,
    WindowPosition, Workspaces,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, FontWeight, IntoElement, Painter, ParentElement, Signal, Styled, canvas, cleanup,
    effect, point, px, rgba, set_interval, signal, size, text, view, when,
};

use crate::bridge::AppBridge;
use crate::theme::reduced_motion_enabled;

const RIPPLE_DURATION_MS: u128 = 420;
const KEYSTROKE_DURATION_MS: u128 = 1_800;
const KEYSTROKE_FADE_MS: f32 = 550.0;
const KEYSTROKE_PILL_MAX_ABS_W: f32 = 560.0;
const KEYSTROKE_PILL_REGION_RATIO: f32 = 0.80;
const KEYSTROKE_PILL_MIN_W: f32 = 120.0;
const KEYSTROKE_PILL_PAD_X: f32 = 14.0;
const KEYSTROKE_PILL_GAP: f32 = 8.0;
const MAX_KEYSTROKE_HISTORY: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq)]
struct ClickRipple {
    local_x: f32,
    local_y: f32,
    is_right: bool,
    created_at: Instant,
}

#[derive(Debug, Clone, PartialEq)]
struct KeystrokeEntry {
    label: String,
    created_at: Instant,
}

/// Computes the maximum logical width of the keystroke HUD pill:
/// bounded by both 80% of the recording region width and a fixed absolute cap.
#[must_use]
pub(crate) fn max_keystroke_pill_width(region_width: f32) -> f32 {
    let regional_cap = (region_width * KEYSTROKE_PILL_REGION_RATIO).max(0.0);
    if regional_cap <= KEYSTROKE_PILL_MIN_W {
        regional_cap.max(40.0)
    } else {
        regional_cap.min(KEYSTROKE_PILL_MAX_ABS_W)
    }
}

/// Conservative logical-pixel width estimate for one keystroke label at `text_sm` semibold.
#[must_use]
pub(crate) fn estimate_keystroke_width(label: &str) -> f32 {
    let chars = label.chars().count() as f32;
    (chars * 9.0 + 4.0).max(12.0)
}

/// Trims the oldest keystrokes from `entries` so the remaining sequence fits
/// inside the pill's available inner width (never exceeding `MAX_KEYSTROKE_HISTORY`).
pub(crate) fn trim_keystrokes_to_width(entries: &mut Vec<(String, Instant)>, region_width: f32) {
    if entries.len() > MAX_KEYSTROKE_HISTORY {
        let drain = entries.len() - MAX_KEYSTROKE_HISTORY;
        entries.drain(..drain);
    }
    let available = (max_keystroke_pill_width(region_width) - KEYSTROKE_PILL_PAD_X * 2.0).max(24.0);
    let mut used = 0.0_f32;
    let mut keep_from = entries.len();
    for (idx, (label, _)) in entries.iter().enumerate().rev() {
        let item_w = estimate_keystroke_width(label);
        let gap = if keep_from < entries.len() {
            KEYSTROKE_PILL_GAP
        } else {
            0.0
        };
        if keep_from < entries.len() && used + gap + item_w > available {
            break;
        }
        used += gap + item_w;
        keep_from = idx;
    }
    if keep_from > 0 {
        entries.drain(..keep_from);
    }
}

/// Smoothly maps a keystroke's elapsed time to a `[0.0, 1.0]` opacity factor.
#[must_use]
pub(crate) fn keystroke_opacity(elapsed_ms: f32, reduced_motion: bool) -> f32 {
    let total = KEYSTROKE_DURATION_MS as f32;
    if elapsed_ms >= total {
        return 0.0;
    }
    if reduced_motion {
        return 1.0;
    }
    let fade_start = total - KEYSTROKE_FADE_MS;
    if elapsed_ms <= fade_start {
        return 1.0;
    }
    let t = ((elapsed_ms - fade_start) / KEYSTROKE_FADE_MS).clamp(0.0, 1.0);
    let inv = 1.0 - t;
    inv * inv
}

/// Computes `(radius, stroke_alpha, fill_alpha)` for a click ripple at `elapsed_ms`.
#[must_use]
fn ripple_visuals(elapsed_ms: f32, reduced_motion: bool) -> (f32, u32, u32) {
    let t = (elapsed_ms / RIPPLE_DURATION_MS as f32).clamp(0.0, 1.0);
    if reduced_motion {
        (24.0, 210, 48)
    } else {
        let eased = 1.0 - (1.0 - t).powi(3);
        (
            10.0 + eased * 32.0,
            ((1.0 - t) * 235.0) as u32,
            ((1.0 - t) * 70.0) as u32,
        )
    }
}

/// Renders the click-through `WindowKind::Overlay` window for animated click
/// ripples and live Keystroke HUD badges aligned to `global_region`.
pub fn recording_effects_window(
    session_id: u64,
    global_region: LogicalRect,
    capture_clicks: Signal<bool>,
    capture_keys: Signal<bool>,
    bridge: AppBridge,
) -> AnyElement {
    let mut attrs = WindowAttributes::default();
    attrs.frame = Some(WindowFrameStyle::None);
    attrs.level = Some(WindowLevel::Floating);
    attrs.workspaces = Some(Workspaces::All);
    attrs.transparent = Some(true);
    attrs.shadow = Some(false);
    attrs.activate = Some(false);
    attrs.focusable = Some(false);
    attrs.taskbar = Some(false);
    attrs.resizable = Some(false);
    attrs.movable = Some(false);
    attrs.pointer_events = Some(WindowPointerEvents::None);

    let region_origin = LogicalPoint::new(global_region.x, global_region.y);
    let region_w = global_region.width.max(1.0) as f32;
    let region_h = global_region.height.max(1.0) as f32;

    desktop_window()
        .id(format!("captr-recording-effects-{session_id}"))
        .kind(WindowKind::Overlay)
        .default_position(WindowPosition::At(point(
            px(global_region.x as f32),
            px(global_region.y as f32),
        )))
        .default_size(size(px(region_w), px(region_h)))
        .attributes(attrs)
        .content(move || {
            effects_overlay_content(
                region_origin,
                region_w,
                region_h,
                capture_clicks,
                capture_keys,
                bridge.clone(),
            )
        })
        .into_element()
}

fn effects_overlay_content(
    region_origin: LogicalPoint,
    region_w: f32,
    region_h: f32,
    capture_clicks: Signal<bool>,
    capture_keys: Signal<bool>,
    bridge: AppBridge,
) -> AnyElement {
    let ripples: Signal<Vec<ClickRipple>> = signal(Vec::new());
    let keystrokes: Signal<Vec<KeystrokeEntry>> = signal(Vec::new());
    let frame_tick: Signal<u64> = signal(0);

    let pending_events: Arc<Mutex<Vec<InputActivityEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let monitor_slot: Arc<Mutex<Option<Box<dyn InputMonitorGuard>>>> = Arc::new(Mutex::new(None));

    // Re-subscribe to platform `InputActivityMonitor` whenever click/keystroke toggles change.
    let pending_for_monitor = Arc::clone(&pending_events);
    let monitor_for_effect = Arc::clone(&monitor_slot);
    let services_opt = bridge.services.clone();
    effect(move || {
        let clicks = capture_clicks.get();
        let keys = capture_keys.get();

        // Drop any previous monitor guard before starting a fresh one.
        if let Ok(mut guard) = monitor_for_effect.lock() {
            *guard = None;
        }

        if (clicks || keys)
            && let Some(services) = services_opt.as_ref()
        {
            let queue = Arc::clone(&pending_for_monitor);
            match services.input_monitor.start(
                clicks,
                keys,
                Arc::new(move |ev| {
                    if let Ok(mut buf) = queue.lock() {
                        buf.push(ev);
                    }
                }),
            ) {
                Ok(guard) => {
                    if let Ok(mut slot) = monitor_for_effect.lock() {
                        *slot = Some(guard);
                    }
                }
                Err(err) => {
                    tracing::warn!(error = %err, "failed to start recording input activity monitor");
                }
            }
        }
    });

    // Drop the input monitor guard cleanly when the effects window unmounts.
    let monitor_for_cleanup = Arc::clone(&monitor_slot);
    cleanup(move || {
        if let Ok(mut slot) = monitor_for_cleanup.lock() {
            *slot = None;
        }
    });

    // Drain incoming OS input events and drive smooth ripple / keystroke fade ticks.
    let tick_ms = if reduced_motion_enabled() { 150 } else { 16 };
    let queue_for_tick = Arc::clone(&pending_events);
    let tick_task = set_interval(Duration::from_millis(tick_ms), move || {
        let incoming: Vec<InputActivityEvent> = queue_for_tick
            .lock()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default();

        let now = Instant::now();
        let mut changed = false;

        if !incoming.is_empty() {
            let mut new_ripples = Vec::new();
            let mut new_keys = Vec::new();
            for ev in incoming {
                match ev {
                    InputActivityEvent::MouseDown {
                        global_x,
                        global_y,
                        is_right,
                    } => {
                        let lx = (global_x - region_origin.x) as f32;
                        let ly = (global_y - region_origin.y) as f32;
                        if lx >= 0.0 && ly >= 0.0 && lx <= region_w && ly <= region_h {
                            new_ripples.push(ClickRipple {
                                local_x: lx,
                                local_y: ly,
                                is_right,
                                created_at: now,
                            });
                        }
                    }
                    InputActivityEvent::KeyDown { label } => {
                        new_keys.push((label, now));
                    }
                }
            }

            if !new_ripples.is_empty() {
                ripples.update(|list| list.extend(new_ripples));
                changed = true;
            }
            if !new_keys.is_empty() {
                keystrokes.update(|list| {
                    let mut pairs: Vec<(String, Instant)> = list
                        .drain(..)
                        .map(|e| (e.label, e.created_at))
                        .chain(new_keys)
                        .collect();
                    trim_keystrokes_to_width(&mut pairs, region_w);
                    *list = pairs
                        .into_iter()
                        .map(|(label, created_at)| KeystrokeEntry { label, created_at })
                        .collect();
                });
                changed = true;
            }
        }

        // Prune expired ripples and keystrokes, and bump frame tick only while active.
        let had_ripples = !ripples.get_untracked().is_empty();
        if had_ripples {
            ripples.update(|list| {
                list.retain(|r| now.duration_since(r.created_at).as_millis() < RIPPLE_DURATION_MS);
            });
            changed = true;
        }

        let had_keys = !keystrokes.get_untracked().is_empty();
        if had_keys {
            keystrokes.update(|list| {
                list.retain(|k| {
                    now.duration_since(k.created_at).as_millis() < KEYSTROKE_DURATION_MS
                });
            });
            changed = true;
        }

        if changed {
            frame_tick.update(|n| *n = n.wrapping_add(1));
        }
    });
    cleanup(move || tick_task.cancel());

    // Canvas layer painting animated mouse-click ripples.
    let ripples_canvas = canvas(move || {
        let _tick = frame_tick.get();
        let active_ripples = ripples.get();
        let now = Instant::now();
        let reduced = reduced_motion_enabled();
        let mut painter = Painter::new();

        for ripple in active_ripples {
            let elapsed = now.duration_since(ripple.created_at).as_millis() as f32;
            let (radius, stroke_alpha, fill_alpha) = ripple_visuals(elapsed, reduced);
            let rgb_base: u32 = if ripple.is_right { 0xF43F5E } else { 0x38BDF8 };
            let ring_color = (rgb_base << 8) | stroke_alpha;
            let fill_color = (rgb_base << 8) | fill_alpha;

            painter = painter
                .begin_path()
                .arc(
                    ripple.local_x,
                    ripple.local_y,
                    radius,
                    0.0_f32,
                    std::f32::consts::TAU,
                )
                .fill_color(rgba(fill_color))
                .fill()
                .stroke_color(rgba(ring_color))
                .line_width(2.0_f32)
                .stroke();
        }
        painter
    })
    .size_full();

    // Keystroke HUD badge pill anchored near the bottom center of the region.
    let keystroke_hud = when(
        move || {
            let _tick = frame_tick.get();
            !keystrokes.get().is_empty()
        },
        move || {
            let _tick = frame_tick.get();
            let entries = keystrokes.get();
            let now = Instant::now();
            let reduced = reduced_motion_enabled();

            let max_pill_w = max_keystroke_pill_width(region_w);
            let available_w = (max_pill_w - KEYSTROKE_PILL_PAD_X * 2.0).max(24.0);

            let newest_alpha = entries
                .last()
                .map_or(0.0, |entry| {
                    let elapsed = now.duration_since(entry.created_at).as_millis() as f32;
                    keystroke_opacity(elapsed, reduced)
                })
                .clamp(0.0, 1.0);

            let bg_alpha = (newest_alpha * 0xE8 as f32).round() as u32;
            let border_alpha = (newest_alpha * 0x2E as f32).round() as u32;
            let pill_bg = 0x18181B00 | bg_alpha;
            let pill_border = 0xFFFFFF00 | border_alpha;

            let total_est_w: f32 = entries
                .iter()
                .enumerate()
                .map(|(i, entry)| {
                    estimate_keystroke_width(&entry.label)
                        + if i > 0 { KEYSTROKE_PILL_GAP } else { 0.0 }
                })
                .sum();
            let near_capacity = entries.len() >= 5 && total_est_w > available_w * 0.72;

            let mut pill = view()
                .max_w(px(max_pill_w))
                .overflow_hidden()
                .px(px(KEYSTROKE_PILL_PAD_X))
                .py(px(7.0))
                .rounded(px(10.0))
                .bg(rgba(pill_bg))
                .border_1()
                .border_color(rgba(pill_border))
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(KEYSTROKE_PILL_GAP));

            for (idx, entry) in entries.iter().enumerate() {
                let elapsed = now.duration_since(entry.created_at).as_millis() as f32;
                let time_alpha = keystroke_opacity(elapsed, reduced);
                let edge_factor = if near_capacity {
                    match idx {
                        0 => 0.42,
                        1 => 0.72,
                        _ => 1.0,
                    }
                } else {
                    1.0
                };
                let ink_alpha = ((time_alpha * edge_factor).clamp(0.0, 1.0) * 255.0).round() as u32;
                let ink = 0xFAFAFA00 | ink_alpha;

                pill = pill.child(
                    text(entry.label.clone())
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(ink))
                        .whitespace_nowrap(),
                );
            }

            view()
                .absolute()
                .bottom(px(22.0))
                .left_0()
                .right_0()
                .flex()
                .flex_row()
                .justify_center()
                .child(pill)
        },
    );

    view()
        .relative()
        .size_full()
        .overflow_hidden()
        .child(ripples_canvas)
        .child(keystroke_hud)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystroke_pill_width_respects_region_ratio_and_absolute_cap() {
        assert!((max_keystroke_pill_width(1440.0) - KEYSTROKE_PILL_MAX_ABS_W).abs() < f32::EPSILON);
        assert!((max_keystroke_pill_width(500.0) - 400.0).abs() < f32::EPSILON);
        assert!((max_keystroke_pill_width(100.0) - 80.0).abs() < f32::EPSILON);
    }

    #[test]
    fn trim_keystrokes_keeps_more_than_three_and_fits_width_budget() {
        let now = Instant::now();
        let mut keys: Vec<(String, Instant)> = (0..30).map(|i| (format!("K{i}"), now)).collect();
        trim_keystrokes_to_width(&mut keys, 1280.0);
        assert!(keys.len() > 8);
        assert_eq!(keys.last().map(|(s, _)| s.as_str()), Some("K29"));

        let mut narrow_keys: Vec<(String, Instant)> =
            (0..20).map(|i| (format!("⌘{i}"), now)).collect();
        trim_keystrokes_to_width(&mut narrow_keys, 240.0);
        assert!(narrow_keys.len() < keys.len());
        assert_eq!(narrow_keys.last().map(|(s, _)| s.as_str()), Some("⌘19"));
    }

    #[test]
    fn keystroke_opacity_fades_smoothly_to_zero() {
        assert!((keystroke_opacity(0.0, false) - 1.0).abs() < f32::EPSILON);
        assert!((keystroke_opacity(1_200.0, false) - 1.0).abs() < f32::EPSILON);
        let mid = keystroke_opacity(1_525.0, false);
        assert!(mid > 0.0 && mid < 1.0);
        assert!((keystroke_opacity(1_800.0, false) - 0.0).abs() < f32::EPSILON);
        assert!((keystroke_opacity(1_525.0, true) - 1.0).abs() < f32::EPSILON);
    }

    #[test]
    fn ripple_visuals_expand_and_fade_out() {
        let (r0, a0, f0) = ripple_visuals(0.0, false);
        let (r1, a1, f1) = ripple_visuals(210.0, false);
        let (r2, a2, f2) = ripple_visuals(420.0, false);
        assert!(r0 < r1 && r1 < r2);
        assert!(a0 > a1 && a1 > a2);
        assert!(f0 > f1 && f1 > f2);
        assert_eq!(a2, 0);
        assert_eq!(f2, 0);
    }
}
