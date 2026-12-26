//! Native hardware-decoded video preview stage (`AVPlayer` / `AVPlayerLayer`)
//! for the post-recording Preview modal.
//!
//! Renders the recorded `.mp4` directly via NSH's native [`video`] element so
//! playback stays pixel-sharp at full Retina resolution, streams smoothly for
//! recordings of any length without freezing, and avoids decoding RGBA frame
//! buffers into the app heap.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::recording::{RecordingFormat, TrimRange};
use nsh_core::prelude::{
    AnyElement, Element, ElementRef, Interactive, IntoElement, Owner, ParentElement, PressEvent,
    ReadSignal, Signal, Styled, VideoInfo, VideoProgress, cleanup, element_ref, px, signal, text,
    video, view, when,
};

use super::PreviewController;
use super::timeline::TrimDragTarget;
use crate::i18n::{resolve_language, strings};
use crate::theme::SurfaceTheme;

/// Ignore stale `on_progress` ticks briefly after an imperative seek so the
/// scrubber never snaps back to the pre-seek timestamp.
const SEEK_SYNC_COOLDOWN: Duration = Duration::from_millis(180);

/// Supported preview playback speed presets.
pub(crate) const PLAYBACK_RATES: [f32; 4] = [0.5, 1.0, 1.5, 2.0];

/// Returns the next playback rate preset after `current`.
#[must_use]
pub(crate) fn next_playback_rate(current: f32) -> f32 {
    let idx = PLAYBACK_RATES
        .iter()
        .position(|&r| (r - current).abs() < 0.05)
        .unwrap_or(1);
    PLAYBACK_RATES[(idx + 1) % PLAYBACK_RATES.len()]
}

/// Formats a playback speed multiplier as a compact pill label (e.g. `"1×"`, `"1.5×"`).
#[must_use]
pub(crate) fn format_playback_rate(rate: f32) -> String {
    if (rate - rate.round()).abs() < 0.01 {
        format!("{}×", rate.round() as u32)
    } else {
        format!("{rate:.1}×")
    }
}

/// Converts a finite, non-negative playback position in seconds to milliseconds.
#[must_use]
pub(crate) fn secs_to_ms(secs: f32) -> Option<u64> {
    if secs.is_finite() && secs >= 0.0 {
        Some((f64::from(secs) * 1_000.0).round() as u64)
    } else {
        None
    }
}

/// Decides how a native `on_progress` tick should update the playhead and
/// whether playback should loop back to `trim.start_ms`.
#[must_use]
pub(crate) fn apply_progress_tick(cur_ms: u64, trim: TrimRange) -> (u64, bool) {
    if trim.duration_ms() == 0 {
        return (cur_ms.clamp(trim.start_ms, trim.end_ms), false);
    }
    if cur_ms >= trim.end_ms.saturating_sub(25) || cur_ms < trim.start_ms.saturating_sub(150) {
        (trim.start_ms, true)
    } else {
        (cur_ms.clamp(trim.start_ms, trim.end_ms), false)
    }
}

/// Filters `on_progress` timestamps during the seek cooldown window so an
/// in-flight pre-seek callback cannot fight the UI scrubber.
#[derive(Debug, Default)]
struct SeekCooldownTracker {
    last_seek_at: Option<Instant>,
}

impl SeekCooldownTracker {
    fn note_seek(&mut self, now: Instant) {
        self.last_seek_at = Some(now);
    }

    fn allows_progress(&self, now: Instant) -> bool {
        self.last_seek_at
            .is_none_or(|t| now.saturating_duration_since(t) >= SEEK_SYNC_COOLDOWN)
    }
}

/// Handle controlling NSH's native `AVPlayer`-backed [`video`] preview element.
#[derive(Clone)]
pub(super) struct VideoStageController {
    owner: Owner,
    video_ref: ElementRef,
    source_url: Signal<String>,
    closed: Arc<AtomicBool>,
    tracker: Arc<Mutex<SeekCooldownTracker>>,
}

impl VideoStageController {
    pub(super) fn new(owner: Owner, source_path: &std::path::Path) -> Self {
        Self {
            owner,
            video_ref: element_ref(),
            source_url: signal(source_path.to_string_lossy().into_owned()),
            closed: Arc::new(AtomicBool::new(false)),
            tracker: Arc::new(Mutex::new(SeekCooldownTracker::default())),
        }
    }

    pub(super) fn seek_ms(&self, ms: u64) {
        if self.closed.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.note_seek(Instant::now());
        }
        self.video_ref.seek(ms as f64 / 1_000.0);
    }

    pub(super) fn allows_progress(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
            && self
                .tracker
                .lock()
                .is_ok_and(|t| t.allows_progress(Instant::now()))
    }

    /// Clears the video source so `AVPlayer` stops and releases its file handle
    /// before moving or deleting the underlying recording.
    pub(super) fn close(&self) {
        if self.closed.swap(true, Ordering::AcqRel) {
            return;
        }
        if self.owner.is_live() {
            self.source_url.set(String::new());
        }
    }
}

/// Registers unmount cleanup for the preview player, background exports, and
/// untracked temporary recording files.
pub(super) fn register_preview_cleanup(ctrl: &PreviewController) {
    let ctrl_cleanup = ctrl.clone();
    let alive_cleanup = Arc::clone(&ctrl.alive);
    cleanup(move || {
        alive_cleanup.store(false, Ordering::SeqCst);
        ctrl_cleanup.player.close();
        ctrl_cleanup.cancel_gif_export_background_only();
        ctrl_cleanup.cancel_share_gif_exports();
        ctrl_cleanup.temp_files.cleanup_all();
    });
}

/// Renders the native hardware-decoded video preview stage (`AVPlayerLayer`
/// with full Retina sharpness, synchronized audio, and click-to-play/pause).
pub(super) fn build_video_stage(
    ctrl: &PreviewController,
    drag_target: Signal<Option<TrimDragTarget>>,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let playing = ctrl.playing;
    let audio_muted = ctrl.audio_muted;
    let playback_rate = ctrl.playback_rate;
    let format = ctrl.format;
    let decoding = ctrl.decoding;
    let source_url = ctrl.player.source_url;
    let video_ref = ctrl.player.video_ref;
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let video_ready = signal(false);

    let c_click = ctrl.clone();
    let c_load = ctrl.clone();
    let c_progress = ctrl.clone();
    let c_end = ctrl.clone();
    let c_error = ctrl.clone();

    let native_stage = video(move || source_url.get())
        .test_id("preview-video-stage")
        .element_ref(&video_ref)
        .w_full()
        .h_full()
        .controls(false)
        .paused(move || !playing.get() || drag_target.get().is_some())
        .muted(move || audio_muted.get() || format.get() == RecordingFormat::Gif)
        .rate(move || playback_rate.get())
        .repeat(false)
        .progress_interval(33.0)
        .on_load(move |info: &VideoInfo| {
            if !c_load.alive.load(Ordering::Acquire) {
                return;
            }
            c_load.decoding.set(false);
            video_ready.set(true);
            if let Some(media_ms) = secs_to_ms(info.duration)
                && media_ms > 200
            {
                let old_total = c_load.total_ms.get_untracked();
                let prev_trim = c_load.trim.get_untracked();
                c_load.total_ms.set(media_ms);
                if !prev_trim.is_trimmed(old_total) {
                    c_load.trim.set(TrimRange::full(media_ms));
                } else {
                    c_load.trim.update(|t| {
                        t.end_ms = t.end_ms.min(media_ms);
                        t.start_ms = t.start_ms.min(t.end_ms);
                    });
                }
                let updated_trim = c_load.trim.get_untracked();
                if updated_trim.start_ms > 0 {
                    c_load.seek_playhead_ms(updated_trim.start_ms);
                }
                if updated_trim != prev_trim
                    && !c_load.exporting.get_untracked()
                    && c_load.format.get_untracked() == RecordingFormat::Gif
                {
                    c_load.invalidate_gif_export();
                }
            }
            tracing::info!(
                target: "apus::mem",
                video_w = info.size.width.0,
                video_h = info.size.height.0,
                duration_secs = info.duration,
                "recording_preview_native_video_loaded"
            );
        })
        .on_progress(move |p: &VideoProgress| {
            if !c_progress.alive.load(Ordering::Acquire)
                || drag_target.get_untracked().is_some()
                || !c_progress.player.allows_progress()
            {
                return;
            }
            let Some(cur_ms) = secs_to_ms(p.current_time) else {
                return;
            };
            let trim = c_progress.trim.get_untracked();
            let (next_ms, looped) = apply_progress_tick(cur_ms, trim);
            c_progress.playhead_ms.set(next_ms);
            if looped {
                c_progress.player.seek_ms(next_ms);
            }
        })
        .on_end(move || {
            if !c_end.alive.load(Ordering::Acquire) {
                return;
            }
            let start_ms = c_end.trim.get_untracked().start_ms;
            c_end.seek_playhead_ms(start_ms);
        })
        .on_error(move |msg: &str| {
            if !c_error.alive.load(Ordering::Acquire) {
                return;
            }
            c_error.decoding.set(false);
            tracing::warn!(error = %msg, "native recording preview video error");
            if c_error.status_note.get_untracked().is_none() {
                c_error.status_note.set(Some(msg.to_string()));
            }
        });

    let loading_placeholder = when(
        move || !video_ready.get(),
        move || {
            view()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    text(move || {
                        let lang = resolve_language(settings_sig.get().language);
                        let t = strings(lang);
                        if decoding.get() {
                            t.rec_preview_loading
                        } else {
                            t.rec_preview_ready
                        }
                    })
                    .text_sm()
                    .text_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                    }),
                )
        },
    );

    view()
        .flex_1()
        .w_full()
        .min_h_0()
        .relative()
        .rounded(px(8.0))
        .overflow_hidden()
        .bg(move || {
            if SurfaceTheme::resolve(theme_pref.get()).is_dark {
                SurfaceTheme::hsla(0x09090BFF)
            } else {
                SurfaceTheme::hsla(0xE4E4E7FF)
            }
        })
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .on_press(move |_: &PressEvent| c_click.toggle_play())
        .child(native_stage)
        .child(loading_placeholder)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_rate_cycles_and_formats_cleanly() {
        assert!((next_playback_rate(0.5) - 1.0).abs() < 0.01);
        assert!((next_playback_rate(1.0) - 1.5).abs() < 0.01);
        assert!((next_playback_rate(1.5) - 2.0).abs() < 0.01);
        assert!((next_playback_rate(2.0) - 0.5).abs() < 0.01);
        assert_eq!(format_playback_rate(1.0), "1×");
        assert_eq!(format_playback_rate(1.5), "1.5×");
        assert_eq!(format_playback_rate(0.5), "0.5×");
    }

    #[test]
    fn secs_to_ms_rejects_non_finite_and_negative_values() {
        assert_eq!(secs_to_ms(0.0), Some(0));
        assert_eq!(secs_to_ms(1.2345), Some(1_235));
        assert_eq!(secs_to_ms(-0.1), None);
        assert_eq!(secs_to_ms(f32::NAN), None);
        assert_eq!(secs_to_ms(f32::INFINITY), None);
    }

    #[test]
    fn apply_progress_tick_clamps_and_loops_on_trim_bounds() {
        let trim = TrimRange {
            start_ms: 1_000,
            end_ms: 3_000,
        };
        assert_eq!(apply_progress_tick(1_500, trim), (1_500, false));
        assert_eq!(apply_progress_tick(2_980, trim), (1_000, true));
        assert_eq!(apply_progress_tick(3_200, trim), (1_000, true));
        assert_eq!(apply_progress_tick(500, trim), (1_000, true));
        assert_eq!(apply_progress_tick(900, trim), (1_000, false));
    }

    #[test]
    fn seek_cooldown_suppresses_stale_progress_updates() {
        let mut tracker = SeekCooldownTracker::default();
        let t0 = Instant::now();
        assert!(tracker.allows_progress(t0));

        tracker.note_seek(t0);
        assert!(!tracker.allows_progress(t0 + Duration::from_millis(80)));
        assert!(tracker.allows_progress(t0 + Duration::from_millis(200)));
    }

    #[test]
    fn headless_native_video_stage_mounts_and_toggles_play_state()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::AtomicU64;

        use apus_core::settings::{AppSettings, LanguagePreference};
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::{EngineConfig, Root};

        use super::super::export::{GifExportState, TempFileRegistry};
        use super::super::timeline::build_timeline_section;
        use crate::bridge::AppBridge;

        struct NativeStageFixture;
        impl Component for NativeStageFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let owner = Owner::current();
                let temp_path = std::path::PathBuf::from("/tmp/apus-stage-test.mp4");
                let ctrl = PreviewController {
                    owner,
                    bridge: bridge.clone(),
                    temp_path: temp_path.clone(),
                    scale_factor: 2.0,
                    mp4_size_bytes: 1024,
                    format: signal(RecordingFormat::Mp4),
                    gif_fps: signal(15u32),
                    gif_quality: signal(super::super::GifQualityPreset::default()),
                    total_ms: signal(10_000u64),
                    trim: signal(TrimRange::full(10_000)),
                    playhead_ms: signal(0u64),
                    playing: signal(true),
                    audio_muted: signal(false),
                    playback_rate: signal(1.0_f32),
                    player: VideoStageController::new(owner, &temp_path),
                    decoding: signal(true),
                    exporting: signal(false),
                    status_note: signal(None),
                    gif_export_state: signal(GifExportState::Idle),
                    pending_gif_action: signal(None),
                    gif_export_seq: Arc::new(AtomicU64::new(0)),
                    gif_export_cancel: Arc::new(Mutex::new(None)),
                    share_export_cancels: Arc::new(Mutex::new(Vec::new())),
                    alive: Arc::new(AtomicBool::new(true)),
                    temp_files: TempFileRegistry::default(),
                    saved_output_path: signal(None),
                    discard_confirm: signal(false),
                };

                let track_width = signal(480.0_f32);
                let drag_target = signal(None);
                let drag_initial_trim = signal(None);
                register_preview_cleanup(&ctrl);

                let settings_sig = bridge.settings_signal();
                view()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(build_video_stage(&ctrl, drag_target, settings_sig))
                    .child(build_timeline_section(
                        &ctrl,
                        settings_sig,
                        track_width,
                        drag_target,
                        drag_initial_trim,
                    ))
            }
        }

        let mut app = nsh_testing::Headless::start(EngineConfig::new(Root::new::<
            NativeStageFixture,
        >(|| ())))?;
        app.wait_for("id:preview-video-stage")?;
        app.wait_for("Pause")?;

        app.press("id:preview-play-btn")?;
        app.wait_for("Play")?;

        app.press("id:preview-play-btn")?;
        app.wait_for("Pause")?;
        Ok(())
    }
}
