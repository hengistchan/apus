//! Screen Recording HUD, visual input effects overlay, and post-recording Preview modal.
//!
//! ## Module Contract
//! - Entrypoint: [`recording_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`crate::bridge::AppBridge::recording_session_signal`].
//! - When `session.is_recording == true`: starts `services.recorder` off-thread
//!   and renders up to 3 borderless NSH windows:
//!   1. **Region Guide** (`WindowKind::Overlay`, click-through, red 2px frame
//!      with optional 3→2→1 pre-recording countdown badge)
//!   2. **Effects Overlay** (`WindowKind::Overlay`, click-through, animated
//!      click ripples + live Keystroke HUD badges)
//!   3. **Floating Control Capsule** (`WindowKind::Panel`, draggable, pulsing
//!      recording dot, elapsed `MM:SS` timer, format/audio/effects indicators,
//!      optional mic input level meter, Pause/Resume, Stop and Cancel buttons)
//! - When `session.is_recording == false`: finalizes the active recording off-thread
//!   and renders the centered post-recording Preview modal ([`preview`]).

pub mod effects;
mod guide;
mod hud;
pub mod preview;
mod session;

#[cfg(test)]
mod tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::recording::RecordingOptions;
use apus_platform::{ActiveRecording, PermissionStatus};
use nsh_core::prelude::{
    AnyElement, IntoElement, Owner, ParentElement, Signal, blocking, cleanup, effect, set_interval,
    signal, timer, view, when,
};

use self::effects::recording_effects_window;
use self::guide::region_guide_window;
use self::hud::floating_hud_window;
pub use self::hud::{compute_recording_hud_bounds, recording_hud_content};
use self::preview::{CompletedRecording, recording_preview_window};
use self::session::{
    CaptureStartContext, CountdownStep, ElapsedTracker, HudState, advance_countdown,
    sample_mic_level_or_hold, session_global_region,
};
use crate::bridge::AppBridge;
use crate::theme::reduced_motion_enabled;

const HUD_TICK_INTERVAL: Duration = Duration::from_millis(125);
const PULSE_EVERY_TICKS: u32 = 4;

/// Reactive host for active Screen Recording HUD, Effects Overlay, Region Guide,
/// and post-recording Preview modal windows.
pub fn recording_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.recording_session_signal();

    let active_session_id: Signal<Option<u64>> = signal(None);
    let elapsed_secs: Signal<u64> = signal(0);
    let pulse_on: Signal<bool> = signal(true);
    let is_paused: Signal<bool> = signal(false);
    let mic_level: Signal<f32> = signal(0.0);
    let initial_session = session_sig.get_untracked();
    let initial_countdown = initial_session
        .as_ref()
        .filter(|s| s.is_recording)
        .and_then(|_| {
            let secs = bridge.settings_snapshot().recording_countdown_secs;
            (secs > 0).then_some(secs)
        });
    let countdown_remaining: Signal<Option<u8>> = signal(initial_countdown);
    let recording_error: Signal<Option<String>> = signal(None);
    let finalizing_error: Signal<Option<String>> = signal(None);
    let completed_recording: Signal<Option<CompletedRecording>> = signal(None);

    // Initialize recording options & interactive effect toggles from the active
    // session when present, falling back to Accessibility-aware defaults.
    let initial_keys_enabled = bridge
        .services
        .as_ref()
        .is_some_and(|svc| svc.permissions.accessibility_status() == PermissionStatus::Granted);
    let initial_options = initial_session.map_or_else(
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
    let is_paused_flag = Arc::new(AtomicBool::new(false));
    let elapsed_tracker: Arc<Mutex<ElapsedTracker>> =
        Arc::new(Mutex::new(ElapsedTracker::default()));
    let countdown_seq = Arc::new(AtomicU64::new(0));

    let host_owner = Owner::current();

    let capture_ctx = CaptureStartContext {
        bridge: bridge.clone(),
        owner: host_owner,
        active_session_id,
        is_paused,
        recording_error,
        active_handle: Arc::clone(&active_handle),
        startup_done: Arc::clone(&startup_done),
        active_flag: Arc::clone(&active_flag),
        elapsed_tracker: Arc::clone(&elapsed_tracker),
        is_paused_flag: Arc::clone(&is_paused_flag),
    };

    // Synchronize platform `ScreenRecorder` lifecycle with `bridge.recording_session_signal()`.
    {
        let bridge_eff = bridge.clone();
        let capture_eff = capture_ctx.clone();
        let handle_eff = Arc::clone(&active_handle);
        let startup_eff = Arc::clone(&startup_done);
        let active_eff = Arc::clone(&active_flag);
        let paused_eff = Arc::clone(&is_paused_flag);
        let elapsed_eff = Arc::clone(&elapsed_tracker);
        let cd_seq_eff = Arc::clone(&countdown_seq);

        effect(move || {
            let session_opt = session_sig.get();
            match session_opt {
                Some(session) if session.is_recording => {
                    if active_session_id.get_untracked() == Some(session.id) {
                        return;
                    }

                    // Invalidate any previous countdown and cancel any stale handle.
                    let my_cd_seq = cd_seq_eff.fetch_add(1, Ordering::SeqCst) + 1;
                    if let Ok(mut guard) = handle_eff.lock()
                        && let Some(prev) = guard.take()
                    {
                        bridge_eff.spawn_detached(async move {
                            let _ = blocking(move || prev.cancel()).await;
                        });
                    }

                    options_sig.set(session.options);
                    show_click_highlight.set(session.options.show_click_highlight);
                    show_keystrokes.set(session.options.show_keystrokes);
                    elapsed_secs.set(0);
                    is_paused.set(false);
                    paused_eff.store(false, Ordering::Release);
                    mic_level.set(0.0);
                    recording_error.set(None);
                    finalizing_error.set(None);
                    completed_recording.set(None);
                    if let Ok(mut tracker) = elapsed_eff.lock() {
                        tracker.reset();
                    }

                    // Set `countdown_remaining` before `active_session_id` so the
                    // HUD and Effects windows never mount with a stale countdown.
                    let countdown_secs = bridge_eff.settings_snapshot().recording_countdown_secs;
                    if countdown_secs == 0 {
                        countdown_remaining.set(None);
                        active_session_id.set(Some(session.id));
                        capture_eff.begin(session);
                        return;
                    }

                    active_eff.store(false, Ordering::SeqCst);
                    startup_eff.store(false, Ordering::Release);
                    countdown_remaining.set(Some(countdown_secs));
                    active_session_id.set(Some(session.id));

                    let cd_seq_bg = Arc::clone(&cd_seq_eff);
                    let capture_bg = capture_eff.clone();
                    let my_session_id = session.id;
                    let session_for_start = session;

                    bridge_eff.spawn_detached(async move {
                        let mut remaining = Some(countdown_secs);
                        while let Some(secs) = remaining {
                            if !host_owner.is_live()
                                || cd_seq_bg.load(Ordering::Acquire) != my_cd_seq
                                || active_session_id.get_untracked() != Some(my_session_id)
                            {
                                return;
                            }
                            countdown_remaining.set(Some(secs));
                            timer(Duration::from_secs(1)).await;
                            let cancelled = !host_owner.is_live()
                                || cd_seq_bg.load(Ordering::Acquire) != my_cd_seq
                                || active_session_id.get_untracked() != Some(my_session_id);
                            match advance_countdown(Some(secs), cancelled) {
                                CountdownStep::Tick(next) => remaining = Some(next),
                                CountdownStep::Ready => remaining = None,
                                CountdownStep::Cancelled => return,
                            }
                        }
                        if !host_owner.is_live()
                            || cd_seq_bg.load(Ordering::Acquire) != my_cd_seq
                            || active_session_id.get_untracked() != Some(my_session_id)
                        {
                            return;
                        }
                        countdown_remaining.set(None);
                        capture_bg.begin(session_for_start);
                    });
                }
                Some(session) => {
                    // `is_recording == false`: transition from Active -> Preview.
                    if active_session_id.get_untracked() != Some(session.id) {
                        return;
                    }

                    // Stopping during the pre-recording countdown cancels cleanly
                    // without creating an empty preview modal.
                    if countdown_remaining.get_untracked().is_some() {
                        cd_seq_eff.fetch_add(1, Ordering::SeqCst);
                        countdown_remaining.set(None);
                        active_eff.store(false, Ordering::SeqCst);
                        paused_eff.store(false, Ordering::Release);
                        is_paused.set(false);
                        mic_level.set(0.0);
                        active_session_id.set(None);
                        if let Ok(mut tracker) = elapsed_eff.lock() {
                            tracker.reset();
                        }
                        bridge_eff.close_recording();
                        return;
                    }

                    if !active_eff.swap(false, Ordering::SeqCst) {
                        return;
                    }

                    let rec_slot = Arc::clone(&handle_eff);
                    let startup_wait = Arc::clone(&startup_eff);
                    let duration_secs = elapsed_eff
                        .lock()
                        .ok()
                        .map_or(1, |t| t.elapsed(Instant::now()).as_secs().max(1));
                    let format = options_sig.get_untracked().format;
                    let scale_factor = session.display.scale_factor.max(1.0);
                    let my_session_id = session.id;
                    let bridge_fin = bridge_eff.clone();

                    bridge_eff.spawn_detached(async move {
                        let wait_start = Instant::now();
                        // Exceeds `SCStream::startCapture`'s 4s timeout in `apus-platform`.
                        while !startup_wait.load(Ordering::Acquire)
                            && wait_start.elapsed() < Duration::from_secs(5)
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
                        cd_seq_eff.fetch_add(1, Ordering::SeqCst);
                        countdown_remaining.set(None);
                        active_session_id.set(None);
                        active_eff.store(false, Ordering::SeqCst);
                        paused_eff.store(false, Ordering::Release);
                        is_paused.set(false);
                        mic_level.set(0.0);
                        completed_recording.set(None);
                        recording_error.set(None);
                        finalizing_error.set(None);
                        if let Ok(mut tracker) = elapsed_eff.lock() {
                            tracker.reset();
                        }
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

    // Periodic timer updating elapsed duration, recording pulse dot (500ms),
    // and normalized microphone input level while active and unpaused.
    {
        let active_tick = Arc::clone(&active_flag);
        let paused_tick = Arc::clone(&is_paused_flag);
        let elapsed_tick = Arc::clone(&elapsed_tracker);
        let handle_tick = Arc::clone(&active_handle);
        let pulse_tick = AtomicU32::new(0);
        let tick_task = set_interval(HUD_TICK_INTERVAL, move || {
            if !host_owner.is_live() || !active_tick.load(Ordering::Acquire) {
                return;
            }
            if paused_tick.load(Ordering::Acquire) {
                if mic_level.get_untracked() != 0.0 {
                    mic_level.set(0.0);
                }
                return;
            }
            if let Ok(tracker) = elapsed_tick.lock() {
                let secs = tracker.elapsed(Instant::now()).as_secs();
                if elapsed_secs.get_untracked() != secs {
                    elapsed_secs.set(secs);
                }
            }
            if options_sig
                .get_untracked()
                .effective_audio()
                .capture_microphone
            {
                let prev = mic_level.get_untracked();
                let lvl = sample_mic_level_or_hold(&handle_tick, prev);
                if (prev - lvl).abs() > 0.02 || (lvl == 0.0 && prev != 0.0) {
                    mic_level.set(lvl);
                }
            } else if mic_level.get_untracked() != 0.0 {
                mic_level.set(0.0);
            }
            let tick = pulse_tick.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
            if tick.is_multiple_of(PULSE_EVERY_TICKS) && !reduced_motion_enabled() {
                pulse_on.update(|p| *p = !*p);
            }
        });
        cleanup(move || tick_task.cancel());
    }

    // Cancel any active countdown or recording handle if the host itself unmounts.
    {
        let handle_cleanup = Arc::clone(&active_handle);
        let active_cleanup = Arc::clone(&active_flag);
        let cd_seq_cleanup = Arc::clone(&countdown_seq);
        cleanup(move || {
            cd_seq_cleanup.fetch_add(1, Ordering::SeqCst);
            active_cleanup.store(false, Ordering::SeqCst);
            if let Ok(mut guard) = handle_cleanup.lock()
                && let Some(rec) = guard.take()
            {
                rec.cancel();
            }
        });
    }

    let bridge_effects = bridge.clone();
    let bridge_hud = bridge.clone();
    let bridge_preview = bridge.clone();
    let handle_hud = Arc::clone(&active_handle);
    let elapsed_hud = Arc::clone(&elapsed_tracker);
    let paused_hud = Arc::clone(&is_paused_flag);

    view()
        // 1. Active Recording: Click-through Region Guide Border (`WindowKind::Overlay`)
        .child(when(
            move || {
                session_sig
                    .get()
                    .is_some_and(|s| s.is_recording && active_session_id.get() == Some(s.id))
            },
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                region_guide_window(
                    session.id,
                    session_global_region(&session),
                    countdown_remaining,
                )
            },
        ))
        // 2. Active Recording: Click-through Effects Overlay (Ripples + Keystroke HUD)
        .child(when(
            move || {
                session_sig
                    .get()
                    .is_some_and(|s| s.is_recording && active_session_id.get() == Some(s.id))
                    && countdown_remaining.get().is_none()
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
            move || {
                session_sig
                    .get()
                    .is_some_and(|s| s.is_recording && active_session_id.get() == Some(s.id))
            },
            move || {
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                let state = HudState {
                    bridge: bridge_hud.clone(),
                    initial_options: session.options,
                    elapsed_secs,
                    pulse_on,
                    is_paused,
                    mic_level,
                    countdown_remaining,
                    recording_error,
                    options_sig,
                    show_click_highlight,
                    show_keystrokes,
                    active_handle: Arc::clone(&handle_hud),
                    elapsed_tracker: Arc::clone(&elapsed_hud),
                    is_paused_flag: Arc::clone(&paused_hud),
                };
                floating_hud_window(&session, state)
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
