//! Recording session lifecycle state, countdown transitions, elapsed timing,
//! startup handle reconciliation, and microphone level sampling.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apus_core::coords::{LogicalRect, PhysicalRect, display_local_to_physical};
use apus_core::recording::RecordingOptions;
use apus_platform::{ActiveRecording, RecordingRequest};
use nsh_core::prelude::{Owner, Signal, blocking};

use crate::bridge::{AppBridge, RecordingSession};

/// Clamps a raw microphone level sample into `[0.0, 1.0]`, replacing NaN or
/// non-finite values with `0.0`.
#[must_use]
pub(super) fn normalize_mic_level(level: f32) -> f32 {
    if level.is_finite() {
        level.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Result of advancing an optional pre-recording countdown by one second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CountdownStep {
    /// Countdown continues at the given remaining seconds (`>= 1`).
    Tick(u8),
    /// Countdown reached zero and recording capture should begin now.
    Ready,
    /// Countdown was cancelled or invalidated.
    Cancelled,
}

/// Pure state transition for one tick of the pre-recording countdown.
#[must_use]
pub(super) fn advance_countdown(remaining: Option<u8>, cancelled: bool) -> CountdownStep {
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
pub(super) struct ElapsedTracker {
    accumulated: Duration,
    pub(super) running_since: Option<Instant>,
}

impl ElapsedTracker {
    pub(super) fn start(&mut self, now: Instant) {
        self.accumulated = Duration::ZERO;
        self.running_since = Some(now);
    }

    pub(super) fn pause(&mut self, now: Instant) {
        if let Some(since) = self.running_since.take() {
            self.accumulated = self
                .accumulated
                .saturating_add(now.saturating_duration_since(since));
        }
    }

    pub(super) fn resume(&mut self, now: Instant) {
        if self.running_since.is_none() {
            self.running_since = Some(now);
        }
    }

    pub(super) fn elapsed(&self, now: Instant) -> Duration {
        match self.running_since {
            Some(since) => self
                .accumulated
                .saturating_add(now.saturating_duration_since(since)),
            None => self.accumulated,
        }
    }

    pub(super) fn reset(&mut self) {
        self.accumulated = Duration::ZERO;
        self.running_since = None;
    }
}

#[derive(Clone)]
pub(super) struct CaptureStartContext {
    pub(super) bridge: AppBridge,
    pub(super) owner: Owner,
    pub(super) active_session_id: Signal<Option<u64>>,
    pub(super) is_paused: Signal<bool>,
    pub(super) recording_error: Signal<Option<String>>,
    pub(super) active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    pub(super) startup_done: Arc<AtomicBool>,
    pub(super) active_flag: Arc<AtomicBool>,
    pub(super) elapsed_tracker: Arc<Mutex<ElapsedTracker>>,
    pub(super) is_paused_flag: Arc<AtomicBool>,
}

pub(super) enum InstallOutcome {
    Installed { pause_error: Option<String> },
    Inactive(Box<dyn ActiveRecording>),
    LockPoisoned(Box<dyn ActiveRecording>),
}

/// Stores a newly started recording handle under `active_handle`, reconciling
/// any pause toggle that raced with asynchronous startup inside the same lock.
pub(super) fn install_started_handle(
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
pub(super) fn sample_mic_level_or_hold(
    active_handle: &Mutex<Option<Box<dyn ActiveRecording>>>,
    prev_level: f32,
) -> f32 {
    let raw = match active_handle.try_lock() {
        Ok(guard) => guard.as_ref().map(|rec| rec.mic_level()).unwrap_or(0.0),
        Err(TryLockError::WouldBlock) => prev_level,
        Err(TryLockError::Poisoned(_)) => 0.0,
    };
    normalize_mic_level(raw)
}

impl CaptureStartContext {
    pub(super) fn begin(&self, session: RecordingSession) {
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
pub(super) struct HudState {
    pub(super) bridge: AppBridge,
    pub(super) initial_options: RecordingOptions,
    pub(super) elapsed_secs: Signal<u64>,
    pub(super) pulse_on: Signal<bool>,
    pub(super) is_paused: Signal<bool>,
    pub(super) mic_level: Signal<f32>,
    pub(super) countdown_remaining: Signal<Option<u8>>,
    pub(super) recording_error: Signal<Option<String>>,
    pub(super) options_sig: Signal<RecordingOptions>,
    pub(super) show_click_highlight: Signal<bool>,
    pub(super) show_keystrokes: Signal<bool>,
    pub(super) active_handle: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    pub(super) elapsed_tracker: Arc<Mutex<ElapsedTracker>>,
    pub(super) is_paused_flag: Arc<AtomicBool>,
}

impl HudState {
    pub(super) fn toggle_pause(&self) {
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

/// Computes the global logical bounds of a recording session's region.
#[must_use]
pub(super) fn session_global_region(session: &RecordingSession) -> LogicalRect {
    LogicalRect::new(
        session.display.bounds.x + session.region.x,
        session.display.bounds.y + session.region.y,
        session.region.width,
        session.region.height,
    )
}
