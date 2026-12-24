//! Screen Recording HUD, visual input effects overlay, and post-recording Preview modal.
//!
//! ## Module Contract
//! - Entrypoint: [`recording_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::recording_session`].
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
    AnyElement, FontWeight, Interactive, IntoElement, Owner, ParentElement, Signal, Styled,
    blocking, cleanup, effect, on_key, point, px, relative, rgba, set_interval, signal, size, text,
    timer, view, when,
};

use self::effects::recording_effects_window;
use self::preview::{CompletedRecording, recording_preview_window};
use crate::bridge::{AppBridge, RecordingSession};
use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_CLICK, ICON_CLOSE, ICON_KEYBOARD, ICON_PAUSE, ICON_PLAY, reactive_icon};
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_motion_enabled};

const HUD_WIDTH: f64 = 512.0;
const HUD_HEIGHT: f64 = 44.0;
const GUIDE_OUTSET: f64 = 2.0;
const MIC_METER_W: f32 = 24.0;
const MIC_METER_H: f32 = 4.0;
const HUD_TICK_INTERVAL: Duration = Duration::from_millis(125);
const PULSE_EVERY_TICKS: u32 = 4;

/// Clamps a raw microphone level sample into `[0.0, 1.0]`, replacing NaN or
/// non-finite values with `0.0`.
#[must_use]
fn normalize_mic_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Result of advancing an optional pre-recording countdown by one second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountdownStep {
    /// Countdown continues at the given remaining seconds (`>= 1`).
    Tick(u8),
    /// Countdown reached zero and recording capture should begin now.
    Ready,
    /// Countdown was cancelled or invalidated.
    Cancelled,
}

/// Pure state transition for one tick of the pre-recording countdown.
#[must_use]
fn advance_countdown(remaining: Option<u8>, cancelled: bool) -> CountdownStep {
    if cancelled {
        return CountdownStep::Cancelled;
    }
    match remaining {
        Some(n) if n > 1 => CountdownStep::Tick(n - 1),
        Some(_) => CountdownStep::Ready,
        None => CountdownStep::Cancelled,
    }
}

/// Monotonic elapsed-time tracker that excludes paused intervals.
#[derive(Debug, Default)]
struct ElapsedTracker {
    accumulated: Duration,
    running_since: Option<Instant>,
}

impl ElapsedTracker {
    fn start(&mut self, now: Instant) {
        self.accumulated = Duration::ZERO;
        self.running_since = Some(now);
    }

    fn pause(&mut self, now: Instant) {
        if let Some(since) = self.running_since.take() {
            self.accumulated = self
                .accumulated
                .saturating_add(now.saturating_duration_since(since));
        }
    }

    fn resume(&mut self, now: Instant) {
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
    }

    fn elapsed(&self, now: Instant) -> Duration {
        match self.running_since {
            Some(since) => self
                .accumulated
                .saturating_add(now.saturating_duration_since(since)),
            None => self.accumulated,
        }
    }

    fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.running_since = None;
    }
}

#[derive(Clone)]
struct CaptureStartContext {
    bridge: AppBridge,
    owner: Owner,
    active_session_id: Signal<Option<u64>>,
    is_paused: Signal<bool>,
    recording_error: Signal<Option<String>>,
    active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    startup_done: Arc<AtomicBool>,
    active_flag: Arc<AtomicBool>,
    elapsed_tracker: Arc<Mutex<ElapsedTracker>>,
    is_paused_flag: Arc<AtomicBool>,
}

enum InstallOutcome {
    Installed { pause_error: Option<String> },
    Inactive(Box<dyn ActiveRecording>),
    LockPoisoned(Box<dyn ActiveRecording>),
}

/// Stores a newly started recording handle under `active_handle`, reconciling
/// any pause toggle that raced with asynchronous startup inside the same lock.
fn install_started_handle(
    active_handle: &Mutex<Option<Box<dyn ActiveRecording>>>,
    active_flag: &AtomicBool,
    is_paused_flag: &AtomicBool,
    elapsed_tracker: &Mutex<ElapsedTracker>,
    handle: Box<dyn ActiveRecording>,
) -> InstallOutcome {
    let Ok(mut guard) = active_handle.lock() else {
        return InstallOutcome::LockPoisoned(handle);
    };
    if !active_flag.load(Ordering::Acquire) {
        return InstallOutcome::Inactive(handle);
    }
    let mut pause_error = None;
    if is_paused_flag.load(Ordering::Acquire)
        && let Err(err) = handle.pause()
    {
        is_paused_flag.store(false, Ordering::Release);
        if let Ok(mut tracker) = elapsed_tracker.lock() {
            tracker.resume(Instant::now());
        }
        pause_error = Some(err.to_string());
    }
    *guard = Some(handle);
    InstallOutcome::Installed { pause_error }
}

/// Reads the live microphone level without dropping to `0.0` on mutex contention.
fn sample_mic_level_or_hold(
    active_handle: &Mutex<Option<Box<dyn ActiveRecording>>>,
    prev_level: f32,
) -> f32 {
    let raw = match active_handle.try_lock() {
        Ok(guard) => guard.as_ref().map(|rec| rec.mic_level()).unwrap_or(0.0),
        Err(std::sync::TryLockError::WouldBlock) => prev_level,
        Err(std::sync::TryLockError::Poisoned(_)) => 0.0,
    };
    normalize_mic_level(raw)
}

impl CaptureStartContext {
    fn begin(&self, session: RecordingSession) {
        self.startup_done.store(false, Ordering::Release);
        self.active_flag.store(true, Ordering::SeqCst);
        self.is_paused_flag.store(false, Ordering::Release);
        if let Ok(mut tracker) = self.elapsed_tracker.lock() {
            tracker.start(Instant::now());
        }

        let Some(services) = self.bridge.services.clone() else {
            self.active_flag.store(false, Ordering::Release);
            if let Ok(mut tracker) = self.elapsed_tracker.lock() {
                tracker.reset();
            }
            self.startup_done.store(true, Ordering::Release);
            if self.owner.is_live() && self.active_session_id.get_untracked() == Some(session.id) {
                self.recording_error
                    .set(Some("platform services unavailable".to_string()));
            }
            return;
        };

        let scale = session.display.scale_factor.max(1.0);
        let phys_rect = display_local_to_physical(session.region, scale).unwrap_or(PhysicalRect {
            x: 0,
            y: 0,
            width: (session.region.width.max(16.0) * scale).round() as u32,
            height: (session.region.height.max(16.0) * scale).round() as u32,
        });

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let output_path =
            std::env::temp_dir().join(format!("apus-recording-{ts}-{}.mp4", session.id));
        let request = RecordingRequest {
            display_id: session.display.id,
            phys_rect,
            scale_factor: scale,
            options: session.options,
            output_path,
            exclude_pid: Some(std::process::id() as i32),
        };

        let recorder = Arc::clone(&services.recorder);
        let ctx = self.clone();
        let my_session_id = session.id;

        self.bridge.spawn_detached(async move {
            let started = blocking(move || recorder.start_recording(request)).await;
            match started {
                Ok(Ok(handle)) => {
                    if ctx.owner.is_live()
                        && ctx.active_session_id.get_untracked() == Some(my_session_id)
                    {
                        match install_started_handle(
                            &ctx.active_handle,
                            &ctx.active_flag,
                            &ctx.is_paused_flag,
                            &ctx.elapsed_tracker,
                            handle,
                        ) {
                            InstallOutcome::Installed { pause_error } => {
                                if let Some(err) = pause_error {
                                    tracing::warn!(error = %err, "failed to pause newly started recording");
                                    ctx.is_paused.set(false);
                                    ctx.recording_error.set(Some(err));
                                }
                            }
                            InstallOutcome::Inactive(h) => {
                                let _ = blocking(move || h.cancel()).await;
                            }
                            InstallOutcome::LockPoisoned(h) => {
                                tracing::error!("recording handle mutex poisoned during startup");
                                if ctx.active_session_id.get_untracked() == Some(my_session_id) {
                                    ctx.active_flag.store(false, Ordering::Release);
                                    if let Ok(mut tracker) = ctx.elapsed_tracker.lock() {
                                        tracker.reset();
                                    }
                                    ctx.recording_error
                                        .set(Some("recording state lock poisoned".to_string()));
                                }
                                let _ = blocking(move || h.cancel()).await;
                            }
                        }
                    } else {
                        let _ = blocking(move || handle.cancel()).await;
                    }
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to start screen recording");
                    if ctx.owner.is_live()
                        && ctx.active_session_id.get_untracked() == Some(my_session_id)
                    {
                        ctx.active_flag.store(false, Ordering::Release);
                        if let Ok(mut tracker) = ctx.elapsed_tracker.lock() {
                            tracker.reset();
                        }
                        ctx.recording_error.set(Some(err.to_string()));
                    } else if !ctx.owner.is_live() {
                        ctx.active_flag.store(false, Ordering::Release);
                    }
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "recording startup task failed");
                    if ctx.owner.is_live()
                        && ctx.active_session_id.get_untracked() == Some(my_session_id)
                    {
                        ctx.active_flag.store(false, Ordering::Release);
                        if let Ok(mut tracker) = ctx.elapsed_tracker.lock() {
                            tracker.reset();
                        }
                        ctx.recording_error.set(Some(join_err.to_string()));
                    } else if !ctx.owner.is_live() {
                        ctx.active_flag.store(false, Ordering::Release);
                    }
                }
            }
            ctx.startup_done.store(true, Ordering::Release);
        });
    }
}

#[derive(Clone)]
struct HudState {
    bridge: AppBridge,
    initial_options: RecordingOptions,
    elapsed_secs: Signal<u64>,
    pulse_on: Signal<bool>,
    is_paused: Signal<bool>,
    mic_level: Signal<f32>,
    countdown_remaining: Signal<Option<u8>>,
    recording_error: Signal<Option<String>>,
    options_sig: Signal<RecordingOptions>,
    show_click_highlight: Signal<bool>,
    show_keystrokes: Signal<bool>,
    active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    elapsed_tracker: Arc<Mutex<ElapsedTracker>>,
    is_paused_flag: Arc<AtomicBool>,
}

impl HudState {
    fn toggle_pause(&self) {
        if self.countdown_remaining.get_untracked().is_some() {
            return;
        }
        let prev_paused = self.is_paused.get_untracked();
        let target_paused = !prev_paused;
        let now = Instant::now();
        let outcome: Result<Option<u64>, String> = match self.active_handle.lock() {
            Ok(guard) => {
                let op_res = match guard.as_ref() {
                    Some(rec) => {
                        if target_paused {
                            rec.pause()
                        } else {
                            rec.resume()
                        }
                    }
                    None => Ok(()),
                };
                match op_res {
                    Ok(()) => {
                        let secs = self.elapsed_tracker.lock().ok().map(|mut tracker| {
                            if target_paused {
                                tracker.pause(now);
                            } else {
                                tracker.resume(now);
                            }
                            tracker.elapsed(now).as_secs()
                        });
                        self.is_paused_flag.store(target_paused, Ordering::Release);
                        Ok(secs)
                    }
                    Err(err) => {
                        self.is_paused_flag.store(prev_paused, Ordering::Release);
                        if let Ok(mut tracker) = self.elapsed_tracker.lock() {
                            if prev_paused {
                                tracker.pause(now);
                            } else {
                                tracker.resume(now);
                            }
                        }
                        Err(err.to_string())
                    }
                }
            }
            Err(_) => {
                self.is_paused_flag.store(prev_paused, Ordering::Release);
                Err("recording state lock poisoned".to_string())
            }
        };

        match outcome {
            Ok(secs) => {
                if let Some(secs) = secs
                    && self.elapsed_secs.get_untracked() != secs
                {
                    self.elapsed_secs.set(secs);
                }
                self.is_paused.set(target_paused);
                if target_paused {
                    self.mic_level.set(0.0);
                }
            }
            Err(err) => {
                tracing::warn!(error = %err, paused = target_paused, "failed to toggle recording pause");
                self.is_paused.set(prev_paused);
                if let Ok(tracker) = self.elapsed_tracker.lock() {
                    let secs = tracker.elapsed(now).as_secs();
                    if self.elapsed_secs.get_untracked() != secs {
                        self.elapsed_secs.set(secs);
                    }
                }
                self.recording_error.set(Some(err));
            }
        }
    }
}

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
    let countdown_seq = Arc::new(std::sync::atomic::AtomicU64::new(0));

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
        let pulse_tick = std::sync::atomic::AtomicU32::new(0);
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

/// Renders the inner region guide border and optional centered countdown numeral.
fn region_guide_content(countdown_remaining: Signal<Option<u8>>) -> AnyElement {
    view()
        .size_full()
        .border_2()
        .border_color(rgba(0xEF4444FF))
        .rounded(px(2.0))
        .flex()
        .items_center()
        .justify_center()
        .child(when(
            move || countdown_remaining.get().is_some(),
            move || {
                view()
                    .test_id("rec-countdown-badge")
                    .w(px(72.0))
                    .h(px(72.0))
                    .rounded(px(36.0))
                    .bg(rgba(0x18181BD9))
                    .border_1()
                    .border_color(rgba(0xFFFFFF2E))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        text(move || {
                            countdown_remaining
                                .get()
                                .map_or_else(String::new, |n| n.to_string())
                        })
                        .text_size(px(36.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(rgba(0xFFFFFFFF)),
                    )
            },
        ))
        .into_element()
}

/// Renders the click-through red-accent recording region guide frame.
fn region_guide_window(
    session_id: u64,
    global_region: LogicalRect,
    countdown_remaining: Signal<Option<u8>>,
) -> AnyElement {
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
        .content(move || region_guide_content(countdown_remaining))
        .into_element()
}

/// Renders the draggable borderless Floating Control Capsule (`WindowKind::Panel`).
fn floating_hud_window(session: &RecordingSession, state: HudState) -> AnyElement {
    let hud_bounds = compute_recording_hud_bounds(session.display.bounds, session.region);

    let mut attrs = crate::window_presets::floating_panel(false);
    let focus_for_countdown = state.countdown_remaining.get_untracked().is_some();
    if focus_for_countdown {
        // Activate and focus during the pre-recording countdown so `Esc` can
        // cancel cleanly even while Apus runs in `ActivationPolicy::Accessory`.
        attrs.activate = Some(true);
    }

    let bridge_close = state.bridge.clone();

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
            if focus_for_countdown {
                nsh_core::element::desktop::current_window().focus();
            }
            hud_capsule_content(state.clone())
        })
        .into_element()
}

/// Renders the floating Recording HUD capsule content (directly mountable in headless tests).
#[must_use]
pub fn recording_hud_content(bridge: AppBridge, initial_options: RecordingOptions) -> AnyElement {
    let state = HudState {
        bridge,
        initial_options,
        elapsed_secs: signal(0u64),
        pulse_on: signal(true),
        is_paused: signal(false),
        mic_level: signal(0.0_f32),
        countdown_remaining: signal(None),
        recording_error: signal(None),
        options_sig: signal(initial_options),
        show_click_highlight: signal(initial_options.show_click_highlight),
        show_keystrokes: signal(initial_options.show_keystrokes),
        active_handle: Arc::new(Mutex::new(None)),
        elapsed_tracker: Arc::new(Mutex::new(ElapsedTracker::default())),
        is_paused_flag: Arc::new(AtomicBool::new(false)),
    };
    hud_capsule_content(state)
}

fn hud_capsule_content(state: HudState) -> AnyElement {
    let bridge = state.bridge.clone();
    let elapsed_secs = state.elapsed_secs;
    let pulse_on = state.pulse_on;
    let is_paused = state.is_paused;
    let mic_level = state.mic_level;
    let countdown_remaining = state.countdown_remaining;
    let recording_error = state.recording_error;
    let options_sig = state.options_sig;
    let show_click_highlight = state.show_click_highlight;
    let show_keystrokes = state.show_keystrokes;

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
    let state_pause = state.clone();
    let owner = Owner::current();

    let audio = state.initial_options.effective_audio();

    // Left cluster: status dot (pulsing red or steady amber pause bars) + elapsed
    // MM:SS timer & format + audio badges (with monochrome mic level meter).
    let status_dot = view()
        .test_id("rec-hud-status-dot")
        .w(px(8.0))
        .h(px(8.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .child(when(
            move || !is_paused.get(),
            move || {
                view().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(move || {
                    if pulse_on.get() || reduced_motion_enabled() {
                        SurfaceTheme::hsla(0xEF4444FF)
                    } else {
                        SurfaceTheme::hsla(0xEF444466)
                    }
                })
            },
        ))
        .child(when(
            move || is_paused.get(),
            move || {
                view()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        view()
                            .w(px(2.5))
                            .h(px(8.0))
                            .rounded(px(1.0))
                            .bg(rgba(0xF59E0BFF)),
                    )
                    .child(
                        view()
                            .w(px(2.5))
                            .h(px(8.0))
                            .rounded(px(1.0))
                            .bg(rgba(0xF59E0BFF)),
                    )
            },
        ));

    let mut left_cluster = view()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden()
        .child(status_dot)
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
                } else if hud_notice.get().is_some() || is_paused.get() {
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
                .flex_shrink_0()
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
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
                .child(text("MIC").text_xs().text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                }))
                .child(
                    view()
                        .test_id("rec-hud-mic-meter")
                        .w(px(MIC_METER_W))
                        .h(px(MIC_METER_H))
                        .flex_shrink_0()
                        .rounded(px(2.0))
                        .overflow_hidden()
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider)
                        })
                        .child(
                            view()
                                .h_full()
                                .rounded(px(2.0))
                                .w(move || {
                                    let lvl = if is_paused.get() {
                                        0.0
                                    } else {
                                        normalize_mic_level(mic_level.get())
                                    };
                                    relative(lvl)
                                })
                                .bg(move || {
                                    SurfaceTheme::hsla(
                                        SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                    )
                                }),
                        ),
                ),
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

    // Pause / Resume, Cancel & Stop action buttons
    let pause_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-pause")
            .selected(is_paused)
            .disabled(move || countdown_remaining.get().is_some())
            .accessibility_label(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                Some(nsh_core::prelude::SharedString::from(if is_paused.get() {
                    t.rec_play
                } else {
                    t.rec_pause
                }))
            })
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if is_paused.get() {
                    t.rec_play
                } else {
                    t.rec_pause
                }
            }))
            .on_press(move || state_pause.toggle_pause())
            .w(px(metrics::CAPSULE_BTN_SIZE))
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                if is_paused.get() {
                    SurfaceTheme::hsla(0xF59E0B29)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg)
                }
            })
            .flex()
            .items_center()
            .justify_center()
            .child(when(
                move || !is_paused.get(),
                move || {
                    reactive_icon(ICON_PAUSE, 13.0, move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                    })
                },
            ))
            .child(when(
                move || is_paused.get(),
                move || reactive_icon(ICON_PLAY, 13.0, || SurfaceTheme::hsla(0xF59E0BFF)),
            )),
    );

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
                .child(pause_btn)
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

    #[test]
    fn normalize_mic_level_clamps_and_sanitizes_non_finite_values() {
        assert!((normalize_mic_level(-0.4) - 0.0).abs() < f32::EPSILON);
        assert!((normalize_mic_level(0.0) - 0.0).abs() < f32::EPSILON);
        assert!((normalize_mic_level(0.65) - 0.65).abs() < f32::EPSILON);
        assert!((normalize_mic_level(1.8) - 1.0).abs() < f32::EPSILON);
        assert!((normalize_mic_level(f32::NAN) - 0.0).abs() < f32::EPSILON);
        assert!((normalize_mic_level(f32::INFINITY) - 0.0).abs() < f32::EPSILON);
    }

    #[test]
    fn countdown_progresses_to_ready_and_honors_cancellation() {
        assert_eq!(advance_countdown(Some(3), false), CountdownStep::Tick(2));
        assert_eq!(advance_countdown(Some(2), false), CountdownStep::Tick(1));
        assert_eq!(advance_countdown(Some(1), false), CountdownStep::Ready);
        assert_eq!(advance_countdown(Some(3), true), CountdownStep::Cancelled);
        assert_eq!(advance_countdown(None, false), CountdownStep::Cancelled);
    }

    #[test]
    fn elapsed_tracker_excludes_paused_intervals() {
        let t0 = Instant::now();
        let mut tracker = ElapsedTracker::default();
        tracker.start(t0);
        assert_eq!(
            tracker.elapsed(t0 + Duration::from_secs(2)),
            Duration::from_secs(2)
        );
        tracker.pause(t0 + Duration::from_secs(2));
        assert_eq!(
            tracker.elapsed(t0 + Duration::from_secs(7)),
            Duration::from_secs(2)
        );
        tracker.resume(t0 + Duration::from_secs(7));
        assert_eq!(
            tracker.elapsed(t0 + Duration::from_secs(10)),
            Duration::from_secs(5)
        );
        tracker.reset();
        assert_eq!(
            tracker.elapsed(t0 + Duration::from_secs(12)),
            Duration::ZERO
        );
    }

    #[test]
    fn headless_hud_pause_resume_and_mic_meter_states() -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::recording::RecordingAudioConfig;
        use apus_core::settings::{AppSettings, LanguagePreference};
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::EngineConfig;

        struct PauseHudFixture;
        impl Component for PauseHudFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let options = RecordingOptions {
                    audio: RecordingAudioConfig {
                        capture_system_audio: false,
                        capture_microphone: true,
                    },
                    ..RecordingOptions::default()
                };
                recording_hud_content(bridge, options)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<PauseHudFixture>());
        cfg.viewport = size(px(520.0), px(64.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("00:00 · MP4 · 60fps")?;
        assert!(app.screen().matches("id:rec-hud-mic-meter")?);
        assert!(app.screen().matches("id:rec-hud-pause")?);
        assert!(app.screen().matches("id:rec-hud-status-dot")?);
        assert!(app.screen().matches("Pause")?);

        // Toggle pause -> button switches accessibility label to Play.
        app.press("id:rec-hud-pause")?;
        app.wait_for("Play")?;
        assert!(app.screen().matches("id:rec-hud-pause")?);
        assert!(app.shows("00:00 · MP4 · 60fps"));

        // Toggle resume back cleanly.
        app.press("id:rec-hud-pause")?;
        app.wait_for("Pause")?;
        assert!(app.screen().matches("id:rec-hud-pause")?);

        // Without microphone capture enabled, the meter is not mounted.
        struct NoMicHudFixture;
        impl Component for NoMicHudFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let options = RecordingOptions {
                    audio: RecordingAudioConfig {
                        capture_system_audio: false,
                        capture_microphone: false,
                    },
                    ..RecordingOptions::default()
                };
                recording_hud_content(bridge, options)
            }
        }
        let mut cfg_no_mic = EngineConfig::new(nsh_testing::windowed_root::<NoMicHudFixture>());
        cfg_no_mic.viewport = size(px(520.0), px(64.0));
        let mut app_no_mic = nsh_testing::Headless::start(cfg_no_mic)?;
        app_no_mic.wait_for("00:00 · MP4 · 60fps")?;
        assert!(!app_no_mic.screen().matches("id:rec-hud-mic-meter")?);
        Ok(())
    }

    #[test]
    fn headless_region_guide_renders_and_clears_countdown_badge()
    -> Result<(), Box<dyn std::error::Error>> {
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::EngineConfig;

        struct CountdownFixture;
        impl Component for CountdownFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let cd: Signal<Option<u8>> = signal(Some(3));
                view()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(view().flex_1().w_full().child(region_guide_content(cd)))
                    .child(
                        view()
                            .flex()
                            .flex_row()
                            .gap(px(8.0))
                            .p(px(8.0))
                            .child(
                                button()
                                    .test_id("cd-tick")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .on_press(move || {
                                        match advance_countdown(cd.get_untracked(), false) {
                                            CountdownStep::Tick(n) => cd.set(Some(n)),
                                            CountdownStep::Ready | CountdownStep::Cancelled => {
                                                cd.set(None)
                                            }
                                        }
                                    })
                                    .child(text("tick")),
                            )
                            .child(
                                button()
                                    .test_id("cd-cancel")
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .on_press(move || cd.set(None))
                                    .child(text("cancel")),
                            ),
                    )
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<CountdownFixture>());
        cfg.viewport = size(px(320.0), px(200.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("3")?;
        assert!(app.screen().matches("id:rec-countdown-badge")?);

        app.press("id:cd-tick")?;
        app.wait_for("2")?;

        app.press("id:cd-cancel")?;
        app.settle();
        assert!(!app.screen().matches("id:rec-countdown-badge")?);
        Ok(())
    }

    struct StubRecording {
        paused: AtomicBool,
        pause_fails: bool,
        resume_fails: bool,
        mic: f32,
    }

    impl ActiveRecording for StubRecording {
        fn stop(self: Box<Self>) -> Result<PathBuf, apus_platform::PlatformError> {
            Ok(PathBuf::new())
        }

        fn cancel(self: Box<Self>) {}

        fn pause(&self) -> Result<(), apus_platform::PlatformError> {
            if self.pause_fails {
                return Err(apus_platform::PlatformError::Backend(
                    "pause failed".to_string(),
                ));
            }
            self.paused.store(true, Ordering::Release);
            Ok(())
        }

        fn resume(&self) -> Result<(), apus_platform::PlatformError> {
            if self.resume_fails {
                return Err(apus_platform::PlatformError::Backend(
                    "resume failed".to_string(),
                ));
            }
            self.paused.store(false, Ordering::Release);
            Ok(())
        }

        fn is_paused(&self) -> bool {
            self.paused.load(Ordering::Acquire)
        }

        fn mic_level(&self) -> f32 {
            self.mic
        }
    }

    #[test]
    fn install_started_handle_reconciles_pause_race_and_handles_errors() {
        let active_handle: Mutex<Option<Box<dyn ActiveRecording>>> = Mutex::new(None);
        let active_flag = AtomicBool::new(true);
        let is_paused_flag = AtomicBool::new(true);
        let elapsed_tracker = Mutex::new(ElapsedTracker::default());
        elapsed_tracker
            .lock()
            .expect("tracker lock")
            .pause(Instant::now());

        let ok_stub = Box::new(StubRecording {
            paused: AtomicBool::new(false),
            pause_fails: false,
            resume_fails: false,
            mic: 0.4,
        });
        match install_started_handle(
            &active_handle,
            &active_flag,
            &is_paused_flag,
            &elapsed_tracker,
            ok_stub,
        ) {
            InstallOutcome::Installed { pause_error } => assert!(pause_error.is_none()),
            _ => panic!("expected Installed outcome"),
        }
        assert!(
            active_handle
                .lock()
                .expect("lock")
                .as_ref()
                .expect("handle")
                .is_paused()
        );

        // When pause() fails during startup reconciliation, state reverts to unpaused.
        let active_handle_err: Mutex<Option<Box<dyn ActiveRecording>>> = Mutex::new(None);
        let is_paused_flag_err = AtomicBool::new(true);
        let elapsed_err = Mutex::new(ElapsedTracker::default());
        let fail_stub = Box::new(StubRecording {
            paused: AtomicBool::new(false),
            pause_fails: true,
            resume_fails: false,
            mic: 0.0,
        });
        match install_started_handle(
            &active_handle_err,
            &active_flag,
            &is_paused_flag_err,
            &elapsed_err,
            fail_stub,
        ) {
            InstallOutcome::Installed { pause_error } => {
                assert_eq!(
                    pause_error.as_deref(),
                    Some("platform backend error: pause failed")
                );
            }
            _ => panic!("expected Installed outcome with pause error"),
        }
        assert!(!is_paused_flag_err.load(Ordering::Acquire));
        assert!(
            elapsed_err
                .lock()
                .expect("tracker lock")
                .running_since
                .is_some()
        );

        // When active_flag turned false before locking, handle is returned as Inactive.
        active_flag.store(false, Ordering::Release);
        let inactive_stub = Box::new(StubRecording {
            paused: AtomicBool::new(false),
            pause_fails: false,
            resume_fails: false,
            mic: 0.0,
        });
        assert!(matches!(
            install_started_handle(
                &active_handle_err,
                &active_flag,
                &is_paused_flag_err,
                &elapsed_err,
                inactive_stub,
            ),
            InstallOutcome::Inactive(_)
        ));
    }

    #[test]
    fn sample_mic_level_holds_previous_value_on_contention() {
        let handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>> =
            Arc::new(Mutex::new(Some(Box::new(StubRecording {
                paused: AtomicBool::new(false),
                pause_fails: false,
                resume_fails: false,
                mic: 0.72,
            }))));

        assert!((sample_mic_level_or_hold(&handle, 0.3) - 0.72).abs() < 1e-6);

        let guard = handle.lock().expect("hold lock to simulate contention");
        assert!((sample_mic_level_or_hold(&handle, 0.55) - 0.55).abs() < 1e-6);
        drop(guard);
    }

    #[test]
    fn toggle_pause_reverts_and_clears_active_flag_on_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::coords::DisplayInfo;
        use apus_core::settings::AppSettings;
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::EngineConfig;

        struct ErrorStateFixture;
        impl Component for ErrorStateFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let active_session_id = signal(Some(1_u64));
                let is_paused = signal(false);
                let recording_error = signal(None);
                let active_flag = Arc::new(AtomicBool::new(true));
                let startup_done = Arc::new(AtomicBool::new(false));
                let is_paused_flag = Arc::new(AtomicBool::new(false));
                let elapsed_tracker = Arc::new(Mutex::new(ElapsedTracker::default()));
                let active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>> =
                    Arc::new(Mutex::new(Some(Box::new(StubRecording {
                        paused: AtomicBool::new(false),
                        pause_fails: true,
                        resume_fails: false,
                        mic: 0.0,
                    }))));

                // 1. Failing pause() reverts UI/flag and records error.
                let hud = HudState {
                    bridge: bridge.clone(),
                    initial_options: RecordingOptions::default(),
                    elapsed_secs: signal(0),
                    pulse_on: signal(true),
                    is_paused,
                    mic_level: signal(0.0),
                    countdown_remaining: signal(None),
                    recording_error,
                    options_sig: signal(RecordingOptions::default()),
                    show_click_highlight: signal(false),
                    show_keystrokes: signal(false),
                    active_handle: Arc::clone(&active_handle),
                    elapsed_tracker: Arc::clone(&elapsed_tracker),
                    is_paused_flag: Arc::clone(&is_paused_flag),
                };
                hud.toggle_pause();
                assert!(!is_paused.get_untracked());
                assert!(!is_paused_flag.load(Ordering::Acquire));
                assert_eq!(
                    recording_error.get_untracked().as_deref(),
                    Some("platform backend error: pause failed")
                );

                // 2. Startup with missing platform services clears active_flag.
                recording_error.set(None);
                let ctx = CaptureStartContext {
                    bridge,
                    owner: Owner::current(),
                    active_session_id,
                    is_paused,
                    recording_error,
                    active_handle,
                    startup_done: Arc::clone(&startup_done),
                    active_flag: Arc::clone(&active_flag),
                    elapsed_tracker,
                    is_paused_flag,
                };
                let session = RecordingSession {
                    id: 1,
                    display: DisplayInfo {
                        id: 1,
                        bounds: LogicalRect::new(0.0, 0.0, 400.0, 300.0),
                        scale_factor: 1.0,
                        is_primary: true,
                    },
                    region: LogicalRect::new(0.0, 0.0, 200.0, 150.0),
                    options: RecordingOptions::default(),
                    is_recording: true,
                };
                ctx.begin(session);
                assert!(!active_flag.load(Ordering::Acquire));
                assert!(startup_done.load(Ordering::Acquire));
                assert_eq!(
                    recording_error.get_untracked().as_deref(),
                    Some("platform services unavailable")
                );
                view()
                    .test_id("error-state-ok")
                    .w(px(64.0))
                    .h(px(24.0))
                    .child(text("ok"))
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                ErrorStateFixture,
            >()))?;
        app.wait_for("id:error-state-ok")?;
        Ok(())
    }
}
