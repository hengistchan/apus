use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::coords::{DisplayInfo, LogicalRect};
use apus_core::recording::{RecordingAudioConfig, RecordingOptions};
use apus_core::settings::{AppSettings, LanguagePreference};
use apus_platform::{ActiveRecording, PlatformError};
use nsh_base::button;
use nsh_core::element::ComponentBuilder;
use nsh_core::prelude::{
    Component, Interactive, IntoElement, NoEvent, Owner, ParentElement, Scope, Signal, Styled, px,
    signal, size, text, view,
};
use nsh_engine::EngineConfig;

use super::guide::region_guide_content;
use super::hud::{HUD_HEIGHT, HUD_WIDTH, compute_recording_hud_bounds, recording_hud_content};
use super::session::{
    CaptureStartContext, CountdownStep, ElapsedTracker, HudState, InstallOutcome,
    advance_countdown, install_started_handle, normalize_mic_level, sample_mic_level_or_hold,
};
use crate::bridge::{AppBridge, RecordingSession};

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
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError> {
        Ok(PathBuf::new())
    }

    fn cancel(self: Box<Self>) {}

    fn pause(&self) -> Result<(), PlatformError> {
        if self.pause_fails {
            return Err(PlatformError::Backend("pause failed".to_string()));
        }
        self.paused.store(true, Ordering::Release);
        Ok(())
    }

    fn resume(&self) -> Result<(), PlatformError> {
        if self.resume_fails {
            return Err(PlatformError::Backend("resume failed".to_string()));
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
fn toggle_pause_reverts_and_clears_active_flag_on_errors() -> Result<(), Box<dyn std::error::Error>>
{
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

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        ErrorStateFixture,
    >()))?;
    app.wait_for("id:error-state-ok")?;
    Ok(())
}
