//! Screen Recording HUD, visual input effects overlay, and post-recording Preview modal.
//!
//! ## Module Contract
//! - Entrypoint: [`recording_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::recording_session`].
//! - When `session.is_recording == true`: starts `services.recorder` off-thread
//!   and renders up to 3 borderless NSH windows:
//!   1. **Region Guide** (`WindowKind::Overlay`, click-through, red 2px frame)
//!   2. **Effects Overlay** (`WindowKind::Overlay`, click-through, animated
//!      click ripples + live Keystroke HUD badges)
//!   3. **Floating Control Capsule** (`WindowKind::Panel`, draggable, pulsing
//!      recording dot, elapsed `MM:SS` timer, format/audio/effects indicators,
//!      Stop and Cancel buttons)
//! - When `session.is_recording == false`: finalizes the active recording off-thread
//!   and renders the centered post-recording Preview modal ([`preview`]).

pub mod effects;
pub mod preview;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apus_core::coords::{LogicalRect, PhysicalRect, display_local_to_physical};
use apus_core::recording::{RecordingOptions, format_recording_duration};
use apus_platform::{ActiveRecording, PermissionStatus, RecordingRequest};
use nsh_base::button;
use nsh_core::desktop::{WindowKind, WindowLevel, WindowPosition};
use nsh_core::element::ComponentBuilder;
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, FontWeight, Interactive, IntoElement, ParentElement, Signal, Styled, blocking,
    cleanup, effect, on_key, point, px, rgba, set_interval, signal, size, text, timer, view, when,
};

use self::effects::recording_effects_window;
use self::preview::{CompletedRecording, recording_preview_window};
use crate::bridge::{AppBridge, RecordingSession};
use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_CLICK, ICON_CLOSE, ICON_KEYBOARD, reactive_icon};
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_motion_enabled};

const HUD_WIDTH: f64 = 460.0;
const HUD_HEIGHT: f64 = 44.0;
const GUIDE_OUTSET: f64 = 2.0;

/// Computes the global top-left rectangle for the floating Recording HUD
/// positioned cleanly beneath (or above) the recorded selection.
#[must_use]
pub fn compute_recording_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let local_x = (sel_rect.x + sel_rect.width * 0.5 - HUD_WIDTH * 0.5)
        .clamp(8.0, (display_bounds.width - HUD_WIDTH - 8.0).max(8.0));
    let below_y = sel_rect.max_y() + 10.0;
    let local_y = if below_y + HUD_HEIGHT + 8.0 <= display_bounds.height {
        below_y
    } else if sel_rect.y - HUD_HEIGHT - 10.0 >= 8.0 {
        sel_rect.y - HUD_HEIGHT - 10.0
    } else {
        (display_bounds.height - HUD_HEIGHT - 16.0).max(8.0)
    };
    LogicalRect::new(
        display_bounds.x + local_x,
        display_bounds.y + local_y,
        HUD_WIDTH,
        HUD_HEIGHT,
    )
}

/// Computes the global logical bounds of a recording session's region.
#[must_use]
fn session_global_region(session: &RecordingSession) -> LogicalRect {
    LogicalRect::new(
        session.display.bounds.x + session.region.x,
        session.display.bounds.y + session.region.y,
        session.region.width,
        session.region.height,
    )
}

/// Reactive host for active Screen Recording HUD, Effects Overlay, Region Guide,
/// and post-recording Preview modal windows.
pub fn recording_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.recording_session_signal();

    let active_session_id: Signal<Option<u64>> = signal(None);
    let elapsed_secs: Signal<u64> = signal(0);
    let pulse_on: Signal<bool> = signal(true);
    let recording_error: Signal<Option<String>> = signal(None);
    let finalizing_error: Signal<Option<String>> = signal(None);
    let completed_recording: Signal<Option<CompletedRecording>> = signal(None);

    // Initialize recording options & interactive effect toggles from the active
    // session when present, falling back to Accessibility-aware defaults.
    let initial_keys_enabled = bridge
        .services
        .as_ref()
        .is_some_and(|svc| svc.permissions.accessibility_status() == PermissionStatus::Granted);
    let initial_options = session_sig.get_untracked().map_or_else(
        || RecordingOptions {
            show_click_highlight: true,
            show_keystrokes: initial_keys_enabled,
            ..RecordingOptions::default()
        },
        |s| s.options,
    );
    let show_click_highlight: Signal<bool> = signal(initial_options.show_click_highlight);
    let show_keystrokes: Signal<bool> = signal(initial_options.show_keystrokes);
    let options_sig: Signal<RecordingOptions> = signal(initial_options);

    let active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>> = Arc::new(Mutex::new(None));
    let startup_done = Arc::new(AtomicBool::new(false));
    let active_flag = Arc::new(AtomicBool::new(false));
    let started_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

    let host_owner = nsh_core::prelude::Owner::current();

    // Synchronize platform `ScreenRecorder` lifecycle with `bridge.recording_session_signal()`.
    {
        let bridge_eff = bridge.clone();
        let handle_eff = Arc::clone(&active_handle);
        let startup_eff = Arc::clone(&startup_done);
        let active_eff = Arc::clone(&active_flag);
        let started_eff = Arc::clone(&started_at);

        effect(move || {
            let session_opt = session_sig.get();
            match session_opt {
                Some(session) if session.is_recording => {
                    if active_session_id.get_untracked() == Some(session.id) {
                        return;
                    }

                    // Cancel any stale handle before starting a fresh session.
                    if let Ok(mut guard) = handle_eff.lock()
                        && let Some(prev) = guard.take()
                    {
                        bridge_eff.spawn_detached(async move {
                            let _ = blocking(move || prev.cancel()).await;
                        });
                    }

                    active_session_id.set(Some(session.id));
                    options_sig.set(session.options);
                    show_click_highlight.set(session.options.show_click_highlight);
                    show_keystrokes.set(session.options.show_keystrokes);
                    elapsed_secs.set(0);
                    recording_error.set(None);
                    finalizing_error.set(None);
                    completed_recording.set(None);
                    startup_eff.store(false, Ordering::Release);
                    active_eff.store(true, Ordering::SeqCst);
                    if let Ok(mut slot) = started_eff.lock() {
                        *slot = Some(Instant::now());
                    }

                    let Some(services) = bridge_eff.services.clone() else {
                        startup_eff.store(true, Ordering::Release);
                        recording_error.set(Some("platform services unavailable".to_string()));
                        return;
                    };

                    let scale = session.display.scale_factor.max(1.0);
                    let phys_rect =
                        display_local_to_physical(session.region, scale).unwrap_or(PhysicalRect {
                            x: 0,
                            y: 0,
                            width: (session.region.width.max(16.0) * scale).round() as u32,
                            height: (session.region.height.max(16.0) * scale).round() as u32,
                        });

                    let ts = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs());
                    let output_path = std::env::temp_dir()
                        .join(format!("apus-recording-{ts}-{}.mp4", session.id));
                    let options = session.options;
                    let request = RecordingRequest {
                        display_id: session.display.id,
                        phys_rect,
                        scale_factor: scale,
                        options,
                        output_path,
                        exclude_pid: Some(std::process::id() as i32),
                    };

                    let recorder = Arc::clone(&services.recorder);
                    let rec_slot = Arc::clone(&handle_eff);
                    let active_bg = Arc::clone(&active_eff);
                    let startup_bg = Arc::clone(&startup_eff);
                    let my_session_id = session.id;

                    bridge_eff.spawn_detached(async move {
                        let started = blocking(move || recorder.start_recording(request)).await;
                        match started {
                            Ok(Ok(handle)) => {
                                if host_owner.is_live()
                                    && active_bg.load(Ordering::Acquire)
                                    && active_session_id.get_untracked() == Some(my_session_id)
                                {
                                    if let Ok(mut guard) = rec_slot.lock() {
                                        *guard = Some(handle);
                                    }
                                } else {
                                    let _ = blocking(move || handle.cancel()).await;
                                }
                            }
                            Ok(Err(err)) => {
                                tracing::error!(error = %err, "failed to start screen recording");
                                if host_owner.is_live()
                                    && active_session_id.get_untracked() == Some(my_session_id)
                                {
                                    recording_error.set(Some(err.to_string()));
                                }
                            }
                            Err(join_err) => {
                                tracing::error!(error = %join_err, "recording startup task failed");
                                if host_owner.is_live()
                                    && active_session_id.get_untracked() == Some(my_session_id)
                                {
                                    recording_error.set(Some(join_err.to_string()));
                                }
                            }
                        }
                        startup_bg.store(true, Ordering::Release);
                    });
                }
                Some(session) => {
                    // `is_recording == false`: transition from Active -> Preview.
                    if active_session_id.get_untracked() != Some(session.id) {
                        return;
                    }
                    if !active_eff.swap(false, Ordering::SeqCst) {
                        return;
                    }

                    let rec_slot = Arc::clone(&handle_eff);
                    let startup_wait = Arc::clone(&startup_eff);
                    let duration_secs = started_eff
                        .lock()
                        .ok()
                        .and_then(|g| *g)
                        .map_or(1, |t| t.elapsed().as_secs().max(1));
                    let format = options_sig.get_untracked().format;
                    let scale_factor = session.display.scale_factor.max(1.0);
                    let my_session_id = session.id;
                    let bridge_fin = bridge_eff.clone();

                    bridge_eff.spawn_detached(async move {
                        let wait_start = Instant::now();
                        while !startup_wait.load(Ordering::Acquire)
                            && wait_start.elapsed() < Duration::from_secs(3)
                        {
                            timer(Duration::from_millis(40)).await;
                        }

                        let result = blocking(move || {
                            let handle = rec_slot.lock().ok().and_then(|mut g| g.take());
                            match handle {
                                Some(rec) => rec.stop_with_warning(),
                                None => Ok((PathBuf::new(), None)),
                            }
                        })
                        .await;

                        if !host_owner.is_live()
                            || active_session_id.get_untracked() != Some(my_session_id)
                        {
                            if let Ok(Ok((orphan, _))) = result
                                && !orphan.as_os_str().is_empty()
                            {
                                let _ = std::fs::remove_file(orphan);
                            }
                            return;
                        }

                        match result {
                            Ok(Ok((path, warning))) if !path.as_os_str().is_empty() => {
                                if let Some(ref msg) = warning {
                                    tracing::warn!(
                                        path = %path.display(),
                                        error = %msg,
                                        "screen recording finalized with warning; opening salvaged NSH preview"
                                    );
                                } else {
                                    tracing::info!(
                                        path = %path.display(),
                                        "screen recording finalized; opening NSH preview"
                                    );
                                }
                                completed_recording.set(Some(CompletedRecording {
                                    session_id: my_session_id,
                                    temp_path: path,
                                    format,
                                    duration_secs,
                                    scale_factor,
                                    warning,
                                }));
                            }
                            Ok(Ok(_)) => {
                                bridge_fin.close_recording();
                            }
                            Ok(Err(err)) => {
                                tracing::error!(error = %err, "failed to finalize screen recording");
                                finalizing_error.set(Some(err.to_string()));
                            }
                            Err(join_err) => {
                                tracing::error!(error = %join_err, "finalize recording task failed");
                                finalizing_error.set(Some(join_err.to_string()));
                            }
                        }
                    });
                }
                None => {
                    if active_session_id.get_untracked().is_some() {
                        active_session_id.set(None);
                        active_eff.store(false, Ordering::SeqCst);
                        completed_recording.set(None);
                        recording_error.set(None);
                        finalizing_error.set(None);
                        if let Ok(mut guard) = handle_eff.lock()
                            && let Some(rec) = guard.take()
                        {
                            bridge_eff.spawn_detached(async move {
                                let _ = blocking(move || rec.cancel()).await;
                            });
                        }
                    }
                }
            }
        });
    }

    // 1-second timer updating elapsed duration & recording pulse dot while active.
    {
        let active_tick = Arc::clone(&active_flag);
        let started_tick = Arc::clone(&started_at);
        let tick_task = set_interval(Duration::from_millis(500), move || {
            if !active_tick.load(Ordering::Acquire) {
                return;
            }
            if let Ok(guard) = started_tick.lock()
                && let Some(start) = *guard
            {
                let secs = start.elapsed().as_secs();
                if elapsed_secs.get_untracked() != secs {
                    elapsed_secs.set(secs);
                }
            }
            if !reduced_motion_enabled() {
                pulse_on.update(|p| *p = !*p);
            }
        });
        cleanup(move || tick_task.cancel());
    }

    // Cancel any active recording handle if the host itself unmounts.
    {
        let handle_cleanup = Arc::clone(&active_handle);
        let active_cleanup = Arc::clone(&active_flag);
        cleanup(move || {
            active_cleanup.store(false, Ordering::SeqCst);
            if let Ok(mut guard) = handle_cleanup.lock()
                && let Some(rec) = guard.take()
            {
                rec.cancel();
            }
        });
    }

    let bridge_guide = bridge.clone();
    let bridge_effects = bridge.clone();
    let bridge_hud = bridge.clone();
    let bridge_preview = bridge.clone();

    view()
        // 1. Active Recording: Click-through Region Guide Border (`WindowKind::Overlay`)
        .child(when(
            move || session_sig.get().is_some_and(|s| s.is_recording),
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                let _ = &bridge_guide;
                region_guide_window(session.id, session_global_region(&session))
            },
        ))
        // 2. Active Recording: Click-through Effects Overlay (Ripples + Keystroke HUD)
        .child(when(
            move || {
                session_sig.get().is_some_and(|s| s.is_recording)
                    && (show_click_highlight.get() || show_keystrokes.get())
            },
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                recording_effects_window(
                    session.id,
                    session_global_region(&session),
                    show_click_highlight,
                    show_keystrokes,
                    bridge_effects.clone(),
                )
            },
        ))
        // 3. Active Recording: Draggable Floating Control Capsule (`WindowKind::Panel`)
        .child(when(
            move || session_sig.get().is_some_and(|s| s.is_recording),
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                floating_hud_window(
                    &session,
                    bridge_hud.clone(),
                    elapsed_secs,
                    pulse_on,
                    recording_error,
                    options_sig,
                    show_click_highlight,
                    show_keystrokes,
                )
            },
        ))
        // 4. Post-Recording Preview Modal (`WindowKind::Normal`)
        .child(when(
            move || session_sig.get().is_some_and(|s| !s.is_recording),
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                recording_preview_window(
                    session.id,
                    bridge_preview.clone(),
                    completed_recording,
                    finalizing_error,
                )
            },
        ))
        .into_element()
}

/// Renders the click-through red-accent recording region guide frame.
fn region_guide_window(session_id: u64, global_region: LogicalRect) -> AnyElement {
    let attrs = crate::window_presets::passive_hud_overlay(WindowLevel::Floating);

    let x = (global_region.x - GUIDE_OUTSET) as f32;
    let y = (global_region.y - GUIDE_OUTSET) as f32;
    let w = (global_region.width + GUIDE_OUTSET * 2.0).max(4.0) as f32;
    let h = (global_region.height + GUIDE_OUTSET * 2.0).max(4.0) as f32;

    desktop_window()
        .id(format!("apus-recording-guide-{session_id}"))
        .kind(WindowKind::Overlay)
        .default_position(WindowPosition::At(point(px(x), px(y))))
        .default_size(size(px(w), px(h)))
        .attributes(attrs)
        .content(move || {
            view()
                .size_full()
                .border_2()
                .border_color(rgba(0xEF4444FF))
                .rounded(px(2.0))
        })
        .into_element()
}

/// Renders the draggable borderless Floating Control Capsule (`WindowKind::Panel`).
#[allow(clippy::too_many_arguments)]
fn floating_hud_window(
    session: &RecordingSession,
    bridge: AppBridge,
    elapsed_secs: Signal<u64>,
    pulse_on: Signal<bool>,
    recording_error: Signal<Option<String>>,
    options_sig: Signal<RecordingOptions>,
    show_click_highlight: Signal<bool>,
    show_keystrokes: Signal<bool>,
) -> AnyElement {
    let hud_bounds = compute_recording_hud_bounds(session.display.bounds, session.region);

    let attrs = crate::window_presets::floating_panel(false);

    let initial_options = session.options;
    let bridge_close = bridge.clone();
    let bridge_content = bridge.clone();

    desktop_window()
        .id(format!("apus-recording-hud-{}", session.id))
        .kind(WindowKind::Panel)
        .default_position(WindowPosition::At(point(
            px(hud_bounds.x as f32),
            px(hud_bounds.y as f32),
        )))
        .default_size(size(
            px(hud_bounds.width as f32),
            px(hud_bounds.height as f32),
        ))
        .attributes(attrs)
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_recording();
            }
        })
        .content(move || {
            hud_capsule_content(
                bridge_content.clone(),
                initial_options,
                elapsed_secs,
                pulse_on,
                recording_error,
                options_sig,
                show_click_highlight,
                show_keystrokes,
            )
        })
        .into_element()
}

/// Renders the floating Recording HUD capsule content (directly mountable in headless tests).
#[must_use]
pub fn recording_hud_content(bridge: AppBridge, initial_options: RecordingOptions) -> AnyElement {
    let elapsed_secs = signal(0u64);
    let pulse_on = signal(true);
    let recording_error: Signal<Option<String>> = signal(None);
    let options_sig = signal(initial_options);
    let show_click_highlight = signal(initial_options.show_click_highlight);
    let show_keystrokes = signal(initial_options.show_keystrokes);
    hud_capsule_content(
        bridge,
        initial_options,
        elapsed_secs,
        pulse_on,
        recording_error,
        options_sig,
        show_click_highlight,
        show_keystrokes,
    )
}

#[allow(clippy::too_many_arguments)]
fn hud_capsule_content(
    bridge: AppBridge,
    initial_options: RecordingOptions,
    elapsed_secs: Signal<u64>,
    pulse_on: Signal<bool>,
    recording_error: Signal<Option<String>>,
    options_sig: Signal<RecordingOptions>,
    show_click_highlight: Signal<bool>,
    show_keystrokes: Signal<bool>,
) -> AnyElement {
    // Window-scoped keyboard shortcuts for the active HUD.
    {
        let b = bridge.clone();
        on_key("escape", move |_| b.close_recording());
    }
    {
        let b = bridge.clone();
        on_key("enter", move |_| b.stop_recording());
    }
    {
        let b = bridge.clone();
        on_key("mod+s", move |_| b.stop_recording());
    }

    let settings_sig = bridge.settings_signal();
    let theme_pref = bridge.theme_pref_signal();
    let hud_notice: Signal<Option<String>> = signal(None);
    let b_keys = bridge.clone();
    let b_cancel_btn = bridge.clone();
    let b_stop = bridge.clone();
    let owner = nsh_core::prelude::Owner::current();

    let audio = initial_options.effective_audio();

    // Left cluster: red pulse dot + elapsed MM:SS timer & format + audio badges.
    let mut left_cluster = view()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden()
        .child(view().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(move || {
            if pulse_on.get() || reduced_motion_enabled() {
                SurfaceTheme::hsla(0xEF4444FF)
            } else {
                SurfaceTheme::hsla(0xEF444466)
            }
        }))
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if let Some(err) = recording_error.get() {
                    format!("{}: {err}", t.rec_error_prefix)
                } else if let Some(note) = hud_notice.get() {
                    note
                } else {
                    let opts = options_sig.get();
                    format!(
                        "{} · {} · {}fps",
                        format_recording_duration(elapsed_secs.get()),
                        opts.format.label(),
                        opts.fps
                    )
                }
            })
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                if recording_error.get().is_some() {
                    SurfaceTheme::hsla(0xF87171FF)
                } else if hud_notice.get().is_some() {
                    SurfaceTheme::hsla(0xF59E0BFF)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                }
            })
            .whitespace_nowrap(),
        );

    if audio.capture_system_audio {
        left_cluster = left_cluster.child(
            view()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
                .child(text("SYS").text_xs().text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                })),
        );
    }

    if audio.capture_microphone {
        left_cluster = left_cluster.child(
            view()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
                .child(text("MIC").text_xs().text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                })),
        );
    }

    // Effects quick-toggles (Click Ripples / Keystroke HUD)
    let clicks_toggle = view().window_drag(false).child(
        button()
            .test_id("rec-hud-clicks")
            .selected(show_click_highlight)
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_click_highlight
            }))
            .on_press(move || {
                let next = !show_click_highlight.get_untracked();
                show_click_highlight.set(next);
                options_sig.update(|o| o.show_click_highlight = next);
            })
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(7.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_click_highlight.get() {
                    SurfaceTheme::hsla(t.active_bg)
                } else {
                    SurfaceTheme::hsla(t.hover_bg)
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(reactive_icon(ICON_CLICK, 12.0, move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_click_highlight.get() {
                    SurfaceTheme::hsla(t.ink_strong)
                } else {
                    SurfaceTheme::hsla(t.ink_muted)
                }
            }))
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_click_highlight
                })
                .text_xs()
                .text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if show_click_highlight.get() {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                }),
            ),
    );

    let b_keys_tip = b_keys.clone();
    let keys_toggle = view().window_drag(false).child(
        button()
            .test_id("rec-hud-keys")
            .selected(show_keystrokes)
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                let ax_ok = b_keys_tip.services.as_ref().is_none_or(|svc| {
                    svc.permissions.accessibility_status() == PermissionStatus::Granted
                });
                if ax_ok {
                    t.rec_keystrokes
                } else {
                    t.rec_keystrokes_denied
                }
            }))
            .on_press(move || {
                if show_keystrokes.get_untracked() {
                    show_keystrokes.set(false);
                    options_sig.update(|o| o.show_keystrokes = false);
                    hud_notice.set(None);
                    return;
                }
                if let Some(services) = b_keys.services.clone()
                    && services.permissions.accessibility_status() != PermissionStatus::Granted
                {
                    let lang = resolve_language(settings_sig.get_untracked().language);
                    hud_notice.set(Some(strings(lang).rec_keystrokes_denied.to_string()));
                    let services_bg = Arc::clone(&services.permissions);
                    b_keys.spawn_detached(async move {
                        let res = blocking(move || services_bg.request_accessibility()).await;
                        if owner.is_live() && matches!(res, Ok(Ok(()))) {
                            show_keystrokes.set(true);
                            options_sig.update(|o| o.show_keystrokes = true);
                            hud_notice.set(None);
                        } else {
                            timer(Duration::from_secs(4)).await;
                            if owner.is_live() {
                                hud_notice.set(None);
                            }
                        }
                    });
                    return;
                }
                show_keystrokes.set(true);
                options_sig.update(|o| o.show_keystrokes = true);
                hud_notice.set(None);
            })
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(7.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_keystrokes.get() {
                    SurfaceTheme::hsla(t.active_bg)
                } else {
                    SurfaceTheme::hsla(t.hover_bg)
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(reactive_icon(ICON_KEYBOARD, 12.0, move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_keystrokes.get() {
                    SurfaceTheme::hsla(t.ink_strong)
                } else {
                    SurfaceTheme::hsla(t.ink_muted)
                }
            }))
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_keystrokes
                })
                .text_xs()
                .text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if show_keystrokes.get() {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                }),
            ),
    );

    // Cancel & Stop action buttons
    let cancel_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-cancel")
            .accessibility_label(move || {
                let lang = resolve_language(settings_sig.get().language);
                Some(nsh_core::prelude::SharedString::from(
                    strings(lang).rec_cancel,
                ))
            })
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_cancel
            }))
            .on_press(move || b_cancel_btn.close_recording())
            .w(px(metrics::CAPSULE_BTN_SIZE))
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(reactive_icon(ICON_CLOSE, 14.0, move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
            })),
    );

    let stop_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-stop")
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_stop
            }))
            .on_press(move || b_stop.stop_recording())
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(10.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(rgba(0xDC2626FF))
            .hover(|s| s.bg(rgba(0xEF4444FF)))
            .active(|s| s.bg(rgba(0xB91C1CFF)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .child(
                view()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded(px(1.5))
                    .bg(rgba(0xFFFFFFFF)),
            )
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_stop
                })
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(0xFFFFFFFF)),
            ),
    );

    view()
        .size_full()
        .window_drag(true)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .gap(px(8.0))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .overflow_hidden()
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .style_with(move |s| {
            s.shadow(floating_capsule_shadow_for(
                SurfaceTheme::resolve(theme_pref.get()).is_dark,
            ))
        })
        .child(left_cluster)
        .child(
            view()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(clicks_toggle)
                .child(keys_toggle)
                .child(cancel_btn)
                .child(stop_btn),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_bounds_prefer_below_selection_and_stay_within_display() {
        let display = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
        let sel = LogicalRect::new(200.0, 150.0, 600.0, 400.0);
        let hud = compute_recording_hud_bounds(display, sel);
        assert!((hud.width - HUD_WIDTH).abs() < f64::EPSILON);
        assert!((hud.height - HUD_HEIGHT).abs() < f64::EPSILON);
        assert!((hud.y - (sel.max_y() + 10.0)).abs() < f64::EPSILON);
        assert!(hud.x >= 8.0 && hud.max_x() <= display.width - 8.0);
    }

    #[test]
    fn hud_bounds_flip_above_selection_when_near_bottom_edge() {
        let display = LogicalRect::new(100.0, 50.0, 1440.0, 900.0);
        let sel = LogicalRect::new(200.0, 600.0, 600.0, 280.0);
        let hud = compute_recording_hud_bounds(display, sel);
        assert!((hud.y - (display.y + sel.y - HUD_HEIGHT - 10.0)).abs() < f64::EPSILON);
    }
}
