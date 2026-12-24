//! Audio playback synchronization, background frame stream decoding, and video
//! stage rendering for the post-recording Preview modal.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use apus_core::recording::{RecordingFormat, TrimRange};
use apus_platform::{PreviewAudioPlayer, load_recording_preview_stream};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, ParentElement, PressEvent, ReadSignal, ResizeMode,
    Signal, Styled, blocking, cleanup, computed, image, px, set_interval, signal, text, view, when,
};

use super::PreviewController;
use super::timeline::TrimDragTarget;
use crate::i18n::{resolve_language, strings};
use crate::theme::SurfaceTheme;

pub(super) const PREVIEW_DECODE_MAX_WIDTH: u32 = 960;
pub(super) const PREVIEW_DECODE_MAX_FRAMES: usize = 180;
/// Hard heap budget (40 MiB) for decoded RGBA8 preview frames so the compact
/// preview stage stays smooth while keeping memory tightly bounded (export
/// always reads the original full-res MP4 file directly).
const PREVIEW_MAX_MEMORY_BYTES: usize = 40 * 1024 * 1024;
const SEEK_SYNC_COOLDOWN: Duration = Duration::from_millis(180);
const AUDIO_STALL_TIMEOUT: Duration = Duration::from_millis(200);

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

#[derive(Clone, PartialEq)]
pub(super) struct DecodedPreviewFrame {
    pub(super) timestamp_ms: u64,
    pub(super) src: ImageSrc,
}

/// Filters raw audio clock samples so an unready, seeking, or stalled
/// `AVPlayer` clock never traps the UI playhead at `0` or a frozen timestamp.
#[derive(Debug, Default)]
struct AudioClockTracker {
    last_seek_at: Option<Instant>,
    last_sample: Option<(u64, Instant)>,
    has_advanced: bool,
}

impl AudioClockTracker {
    fn note_seek(&mut self, now: Instant) {
        self.last_seek_at = Some(now);
        self.last_sample = None;
        self.has_advanced = false;
    }

    fn note_pause(&mut self) {
        self.last_sample = None;
        self.has_advanced = false;
    }

    fn filter(&mut self, raw_ms: Option<u64>, now: Instant) -> Option<u64> {
        if self
            .last_seek_at
            .is_some_and(|t| now.saturating_duration_since(t) < SEEK_SYNC_COOLDOWN)
        {
            return None;
        }
        let ms = raw_ms?;
        match self.last_sample {
            Some((prev_ms, since)) => {
                if ms != prev_ms {
                    self.last_sample = Some((ms, now));
                    self.has_advanced = true;
                    Some(ms)
                } else if !self.has_advanced
                    || now.saturating_duration_since(since) > AUDIO_STALL_TIMEOUT
                {
                    None
                } else {
                    Some(ms)
                }
            }
            None => {
                self.last_sample = Some((ms, now));
                if ms == 0 {
                    // Wait until the audio clock visibly advances past 0 before
                    // allowing it to override the 30Hz UI playhead.
                    None
                } else {
                    self.has_advanced = true;
                    Some(ms)
                }
            }
        }
    }
}

/// Thread-safe handle wrapping [`PreviewAudioPlayer`] with seek cooldown and
/// stall tracking so async AVFoundation seeks never fight the 30Hz UI scrubber.
#[derive(Clone, Default)]
pub(super) struct AudioSyncController {
    player: Arc<Mutex<Option<PreviewAudioPlayer>>>,
    tracker: Arc<Mutex<AudioClockTracker>>,
}

impl AudioSyncController {
    pub(super) fn attach(
        &self,
        player: PreviewAudioPlayer,
        playing: bool,
        pos_ms: u64,
        muted: bool,
        rate: f32,
    ) {
        player.set_muted(muted);
        player.set_rate(rate);
        player.seek_ms(pos_ms);
        if playing {
            player.play();
        } else {
            player.pause();
        }
        if let Ok(mut slot) = self.player.lock() {
            *slot = Some(player);
        }
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.note_seek(Instant::now());
        }
    }

    pub(super) fn play(&self) {
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.note_pause();
        }
        if let Ok(guard) = self.player.lock()
            && let Some(player) = guard.as_ref()
        {
            player.play();
        }
    }

    pub(super) fn pause(&self) {
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.note_pause();
        }
        if let Ok(guard) = self.player.lock()
            && let Some(player) = guard.as_ref()
        {
            player.pause();
        }
    }

    pub(super) fn seek_ms(&self, ms: u64) {
        if let Ok(mut tracker) = self.tracker.lock() {
            tracker.note_seek(Instant::now());
        }
        if let Ok(guard) = self.player.lock()
            && let Some(player) = guard.as_ref()
        {
            player.seek_ms(ms);
        }
    }

    pub(super) fn set_muted(&self, muted: bool) {
        if let Ok(guard) = self.player.lock()
            && let Some(player) = guard.as_ref()
        {
            player.set_muted(muted);
        }
    }

    pub(super) fn set_rate(&self, rate: f32) {
        if let Ok(guard) = self.player.lock()
            && let Some(player) = guard.as_ref()
        {
            player.set_rate(rate);
        }
    }

    pub(super) fn current_time_ms_if_settled(&self) -> Option<u64> {
        let now = Instant::now();
        let raw_ms = {
            let guard = self.player.lock().ok()?;
            guard.as_ref()?.current_time_ms()
        };
        self.tracker.lock().ok()?.filter(raw_ms, now)
    }

    pub(super) fn close(&self) {
        if let Ok(mut guard) = self.player.lock()
            && let Some(player) = guard.take()
        {
            player.pause();
            drop(player);
        }
    }
}

/// Binary-searches `timestamps_ms` (sorted ascending) for the frame index active at `pos_ms`.
#[must_use]
pub(crate) fn frame_index_for_time(timestamps_ms: &[u64], pos_ms: u64) -> Option<usize> {
    if timestamps_ms.is_empty() {
        return None;
    }
    let idx = timestamps_ms.partition_point(|&ts| ts <= pos_ms);
    Some(idx.saturating_sub(1))
}

/// Advances the playhead by `dt_ms * rate`, keeping it within `trim` and
/// reconciling drift against an optional live audio clock (`audio_ms`).
/// Returns `(next_pos_ms, looped_to_start)`.
#[must_use]
pub(crate) fn advance_playhead_step(
    current_ms: u64,
    dt_ms: u64,
    rate: f32,
    trim: TrimRange,
    audio_ms: Option<u64>,
) -> (u64, bool) {
    if trim.duration_ms() == 0 {
        return (current_ms, false);
    }
    if let Some(a_ms) = audio_ms {
        if a_ms >= trim.end_ms.saturating_sub(15) || a_ms < trim.start_ms.saturating_sub(150) {
            return (trim.start_ms, true);
        }
        if (a_ms as i64 - current_ms as i64).abs() > 140 && a_ms >= trim.start_ms {
            return (a_ms.clamp(trim.start_ms, trim.end_ms), false);
        }
    }
    let scaled_dt = ((dt_ms as f64) * f64::from(rate.clamp(0.25, 4.0))).round() as u64;
    let next = current_ms.saturating_add(scaled_dt.max(1));
    if next >= trim.end_ms || next < trim.start_ms {
        (trim.start_ms, true)
    } else {
        (next, false)
    }
}

/// Starts off-thread video frame decoding, `PreviewAudioPlayer` initialization,
/// and the 30Hz playback & frame-ingestion tick loop.
pub(super) fn start_preview_playback(
    ctrl: &PreviewController,
    frames: Signal<Vec<DecodedPreviewFrame>>,
    frame_timestamps: Signal<Vec<u64>>,
    drag_target: Signal<Option<TrimDragTarget>>,
) {
    let incoming_frames: Arc<Mutex<Vec<DecodedPreviewFrame>>> = Arc::new(Mutex::new(Vec::new()));

    // Off-thread streaming video frame decoder.
    {
        let path_bg = ctrl.temp_path.clone();
        let alive_bg = Arc::clone(&ctrl.alive);
        let queue_bg = Arc::clone(&incoming_frames);
        let decoded_count = Arc::new(AtomicUsize::new(0));
        let decoded_count_bg = Arc::clone(&decoded_count);
        let decoded_bytes_total = Arc::new(AtomicUsize::new(0));
        let decoded_bytes_bg = Arc::clone(&decoded_bytes_total);
        let ctrl_decode = ctrl.clone();
        ctrl.spawn_in_window(async move {
            let res = blocking(move || {
                let mut cursor_ms = 0u64;
                let mut decoded_bytes: usize = 0;
                load_recording_preview_stream(
                    &path_bg,
                    PREVIEW_DECODE_MAX_WIDTH,
                    PREVIEW_DECODE_MAX_FRAMES,
                    |pf| {
                        if !alive_bg.load(Ordering::Acquire) {
                            return false;
                        }
                        let expected = usize::try_from(pf.size.width).ok().and_then(|w| {
                            usize::try_from(pf.size.height)
                                .ok()
                                .and_then(|h| w.checked_mul(h)?.checked_mul(4))
                        });
                        if pf.size.width > 0
                            && pf.size.height > 0
                            && expected == Some(pf.rgba.len())
                        {
                            if decoded_bytes.saturating_add(pf.rgba.len())
                                > PREVIEW_MAX_MEMORY_BYTES
                            {
                                return false;
                            }
                            decoded_bytes = decoded_bytes.saturating_add(pf.rgba.len());
                            decoded_bytes_bg.store(decoded_bytes, Ordering::Relaxed);
                            decoded_count_bg.fetch_add(1, Ordering::Relaxed);
                            let src = ImageSrc::rgba(pf.size.width, pf.size.height, pf.rgba);
                            if let Ok(mut buf) = queue_bg.lock() {
                                buf.push(DecodedPreviewFrame {
                                    timestamp_ms: cursor_ms,
                                    src,
                                });
                            }
                        }
                        cursor_ms = cursor_ms.saturating_add(pf.delay_ms.max(16));
                        true
                    },
                )
            })
            .await;

            if !ctrl_decode.alive.load(Ordering::Acquire) {
                return;
            }
            ctrl_decode.decoding.set(false);
            let mem = apus_platform::process_memory_snapshot();
            let frame_count = decoded_count.load(Ordering::Relaxed);
            let decoded_mb = decoded_bytes_total.load(Ordering::Relaxed) as f64 / (1024.0 * 1024.0);
            tracing::info!(
                target: "apus::mem",
                decoded_frames = frame_count,
                decoded_mb = format_args!("{decoded_mb:.1}"),
                phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                resident_mb = format_args!("{:.1}", mem.resident_mb),
                "recording_preview_decoded"
            );
            if let Ok(Ok(media_ms)) = res
                && media_ms > 200
            {
                let old_total = ctrl_decode.total_ms.get_untracked();
                let prev_trim = ctrl_decode.trim.get_untracked();
                ctrl_decode.total_ms.set(media_ms);
                if !prev_trim.is_trimmed(old_total) {
                    ctrl_decode.trim.set(TrimRange::full(media_ms));
                } else {
                    ctrl_decode.trim.update(|t| {
                        t.end_ms = t.end_ms.min(media_ms);
                        t.start_ms = t.start_ms.min(t.end_ms);
                    });
                }
                if ctrl_decode.trim.get_untracked() != prev_trim
                    && !ctrl_decode.exporting.get_untracked()
                    && ctrl_decode.format.get_untracked() == RecordingFormat::Gif
                {
                    ctrl_decode.invalidate_gif_export();
                }
            }
        });
    }

    // Off-thread `PreviewAudioPlayer` initialization synced to controller state.
    {
        let path_audio: PathBuf = ctrl.temp_path.clone();
        let ctrl_audio = ctrl.clone();
        let alive_audio = Arc::clone(&ctrl.alive);
        ctrl.spawn_in_window(async move {
            let res = blocking(move || PreviewAudioPlayer::open(&path_audio)).await;
            if !alive_audio.load(Ordering::Acquire) {
                return;
            }
            match res {
                Ok(Ok(player)) => {
                    let is_playing =
                        ctrl_audio.playing.get_untracked() && drag_target.get_untracked().is_none();
                    let pos_ms = ctrl_audio.playhead_ms.get_untracked();
                    let muted = ctrl_audio.audio_muted.get_untracked()
                        || ctrl_audio.format.get_untracked() == RecordingFormat::Gif;
                    let rate = ctrl_audio.playback_rate.get_untracked();
                    ctrl_audio
                        .audio
                        .attach(player, is_playing, pos_ms, muted, rate);
                }
                Ok(Err(err)) => {
                    tracing::debug!(error = %err, "preview audio player unavailable");
                }
                Err(err) => {
                    tracing::debug!(error = %err, "preview audio init task failed");
                }
            }
        });
    }

    // 30Hz playback & streamed-frame ingestion loop.
    let last_tick = Arc::new(Mutex::new(Instant::now()));
    let queue_for_tick = Arc::clone(&incoming_frames);
    let ctrl_tick = ctrl.clone();
    let tick_task = set_interval(Duration::from_millis(33), move || {
        if !ctrl_tick.alive.load(Ordering::Acquire) {
            return;
        }
        // Drain newly decoded preview frames so Frame 0 displays immediately.
        let batch: Vec<DecodedPreviewFrame> = queue_for_tick
            .lock()
            .map(|mut buf| std::mem::take(&mut *buf))
            .unwrap_or_default();
        if !batch.is_empty() {
            let new_ts: Vec<u64> = batch.iter().map(|f| f.timestamp_ms).collect();
            frames.update(|list| list.extend(batch));
            frame_timestamps.update(|ts| ts.extend(new_ts));
        }

        let now = Instant::now();
        let dt_ms = last_tick
            .lock()
            .map(|mut prev| {
                let dt = now.duration_since(*prev).as_millis() as u64;
                *prev = now;
                dt.min(120)
            })
            .unwrap_or(33);

        if ctrl_tick.playing.get_untracked() && drag_target.get_untracked().is_none() {
            let cur_trim = ctrl_tick.trim.get_untracked();
            if cur_trim.duration_ms() > 0 {
                let rate = ctrl_tick.playback_rate.get_untracked();
                let audio_ms = ctrl_tick.audio.current_time_ms_if_settled();
                let cur_pos = ctrl_tick.playhead_ms.get_untracked();
                let (next, looped) =
                    advance_playhead_step(cur_pos, dt_ms, rate, cur_trim, audio_ms);
                ctrl_tick.playhead_ms.set(next);
                if looped {
                    ctrl_tick.audio.seek_ms(next);
                    ctrl_tick.audio.play();
                }
            }
        }
    });

    // Cleanup timers, audio player, queued decode buffers, in-flight transcodes, and temp files on unmount.
    let ctrl_cleanup = ctrl.clone();
    let alive_cleanup = Arc::clone(&ctrl.alive);
    let queue_cleanup = Arc::clone(&incoming_frames);
    cleanup(move || {
        alive_cleanup.store(false, Ordering::SeqCst);
        tick_task.cancel();
        ctrl_cleanup.audio.close();
        ctrl_cleanup.cancel_gif_export_background_only();
        if let Ok(mut buf) = queue_cleanup.lock() {
            buf.clear();
            buf.shrink_to_fit();
        }
        ctrl_cleanup.temp_files.cleanup_all();
    });
}

/// Renders the video preview stage (`ImageSrc::rgba` frame stream with click-to-play/pause).
pub(super) fn build_video_stage(
    ctrl: &PreviewController,
    frames: Signal<Vec<DecodedPreviewFrame>>,
    frame_timestamps: Signal<Vec<u64>>,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let playhead_ms = ctrl.playhead_ms;
    let decoding = ctrl.decoding;
    let c_click = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let alive = Arc::clone(&ctrl.alive);

    let has_frames = move || !frames.with(Vec::is_empty);
    let active_frame = computed(move || {
        let pos = playhead_ms.get();
        let idx = frame_timestamps.with(|ts| frame_index_for_time(ts, pos));
        frames.with(|list| {
            idx.and_then(|i| list.get(i))
                .or_else(|| list.first())
                .cloned()
        })
    });
    let settled_frame: Signal<Option<DecodedPreviewFrame>> = signal(None);

    let frame_view = when(has_frames, move || {
        let alive_load = Arc::clone(&alive);
        view()
            .size_full()
            .relative()
            .child(
                image(move || {
                    settled_frame
                        .get()
                        .map_or_else(|| ImageSrc::rgba(1, 1, vec![0, 0, 0, 0]), |f| f.src)
                })
                .test_id("preview-stage-settled-frame")
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ResizeMode::Contain),
            )
            .child(
                image(move || {
                    active_frame
                        .get()
                        .map_or_else(|| ImageSrc::rgba(1, 1, vec![0, 0, 0, 0]), |f| f.src)
                })
                .test_id("preview-stage-active-frame")
                .absolute()
                .inset_0()
                .size_full()
                .object_fit(ResizeMode::Contain)
                .on_load(
                    move |_: &nsh_core::geometry::Size<nsh_core::geometry::DevicePixels>| {
                        if !alive_load.load(Ordering::Acquire) {
                            return;
                        }
                        if let Some(cur) = active_frame.get_untracked() {
                            settled_frame.set(Some(cur));
                        }
                    },
                ),
            )
    });

    let loading_placeholder = when(
        move || frames.with(Vec::is_empty),
        move || {
            view()
                .size_full()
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
        .child(frame_view)
        .child(loading_placeholder)
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_index_lookup_selects_latest_frame_at_or_before_timestamp() {
        assert_eq!(frame_index_for_time(&[], 100), None);
        let ts = [0, 66, 132, 200, 300];
        assert_eq!(frame_index_for_time(&ts, 0), Some(0));
        assert_eq!(frame_index_for_time(&ts, 65), Some(0));
        assert_eq!(frame_index_for_time(&ts, 66), Some(1));
        assert_eq!(frame_index_for_time(&ts, 199), Some(2));
        assert_eq!(frame_index_for_time(&ts, 500), Some(4));
    }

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
    fn advance_playhead_respects_rate_and_loops_on_trim_bounds() {
        let trim = TrimRange {
            start_ms: 1_000,
            end_ms: 3_000,
        };
        let (pos, looped) = advance_playhead_step(1_200, 33, 2.0, trim, None);
        assert_eq!(pos, 1_266);
        assert!(!looped);

        let (pos_wrap, looped_wrap) = advance_playhead_step(2_980, 33, 1.0, trim, None);
        assert_eq!(pos_wrap, 1_000);
        assert!(looped_wrap);

        // Audio clock reaching trim end triggers wrap back to trim start.
        let (pos_audio_end, looped_audio) =
            advance_playhead_step(2_800, 33, 1.0, trim, Some(2_990));
        assert_eq!(pos_audio_end, 1_000);
        assert!(looped_audio);

        // Audio drift > 140ms reconciles playhead smoothly.
        let (pos_reconcile, looped_reconcile) =
            advance_playhead_step(1_200, 33, 1.0, trim, Some(1_550));
        assert_eq!(pos_reconcile, 1_550);
        assert!(!looped_reconcile);
    }

    #[test]
    fn audio_clock_tracker_ignores_stalled_zero_and_cooldown_then_tracks_live_clock() {
        let mut tracker = AudioClockTracker::default();
        let t0 = Instant::now();
        tracker.note_seek(t0);

        // Inside SEEK_SYNC_COOLDOWN (180ms), any sample is ignored.
        assert_eq!(
            tracker.filter(Some(500), t0 + Duration::from_millis(80)),
            None
        );

        // After cooldown, an initial `0` (e.g. AVPlayer not yet advancing) must
        // not snap the UI playhead back to 0.
        assert_eq!(
            tracker.filter(Some(0), t0 + Duration::from_millis(200)),
            None
        );
        assert_eq!(
            tracker.filter(Some(0), t0 + Duration::from_millis(300)),
            None
        );
        assert_eq!(
            tracker.filter(Some(0), t0 + Duration::from_millis(500)),
            None
        );

        // Once the audio clock advances, samples are forwarded.
        assert_eq!(
            tracker.filter(Some(42), t0 + Duration::from_millis(540)),
            Some(42)
        );
        assert_eq!(
            tracker.filter(Some(75), t0 + Duration::from_millis(575)),
            Some(75)
        );

        // If the clock stalls at the same timestamp past AUDIO_STALL_TIMEOUT,
        // stop trusting it so the 30Hz UI timer continues animating smoothly.
        assert_eq!(
            tracker.filter(Some(75), t0 + Duration::from_millis(800)),
            None
        );
    }

    #[test]
    fn headless_video_stage_advances_frames_and_playhead_without_audio()
    -> Result<(), Box<dyn std::error::Error>> {
        use std::sync::atomic::{AtomicBool, AtomicU64};

        use apus_core::recording::RecordingFormat;
        use apus_core::settings::{AppSettings, LanguagePreference};
        use nsh_core::prelude::{Component, IntoElement, NoEvent, Owner, Scope, view};
        use nsh_engine::{EngineConfig, Root};

        use super::super::export::{GifExportState, TempFileRegistry};
        use super::super::timeline::build_timeline_section;
        use crate::bridge::AppBridge;

        fn solid_frame(ts_ms: u64, r: u8, g: u8, b: u8) -> DecodedPreviewFrame {
            let mut rgba = Vec::with_capacity(4 * 4 * 4);
            for _ in 0..16 {
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
            DecodedPreviewFrame {
                timestamp_ms: ts_ms,
                src: ImageSrc::rgba(4, 4, rgba),
            }
        }

        struct VideoStageFixture;
        impl Component for VideoStageFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let total_ms = signal(480u64);
                let trim = signal(TrimRange::full(480));
                let playhead_ms = signal(0u64);
                let playing = signal(true);
                let audio_muted = signal(false);
                let playback_rate = signal(1.0_f32);
                let decoding = signal(false);
                let exporting = signal(false);
                let status_note = signal(None);
                let format = signal(RecordingFormat::Mp4);
                let gif_fps = signal(15u32);
                let gif_quality = signal(super::super::GifQualityPreset::default());
                let gif_export_state = signal(GifExportState::Idle);
                let pending_gif_action = signal(None);
                let saved_output_path = signal(None);
                let alive = Arc::new(AtomicBool::new(true));

                let ctrl = PreviewController {
                    owner: Owner::current(),
                    bridge: bridge.clone(),
                    temp_path: PathBuf::from("/tmp/apus-stage-test.mp4"),
                    scale_factor: 2.0,
                    mp4_size_bytes: 1024,
                    format,
                    gif_fps,
                    gif_quality,
                    total_ms,
                    trim,
                    playhead_ms,
                    playing,
                    audio_muted,
                    playback_rate,
                    audio: AudioSyncController::default(),
                    decoding,
                    exporting,
                    status_note,
                    gif_export_state,
                    pending_gif_action,
                    gif_export_seq: Arc::new(AtomicU64::new(0)),
                    gif_export_cancel: Arc::new(Mutex::new(None)),
                    share_export_cancels: Arc::new(Mutex::new(Vec::new())),
                    alive,
                    temp_files: TempFileRegistry::default(),
                    saved_output_path,
                    discard_confirm: signal(false),
                };

                let sample_frames = vec![
                    solid_frame(0, 255, 0, 0),
                    solid_frame(120, 0, 255, 0),
                    solid_frame(240, 0, 0, 255),
                    solid_frame(360, 255, 255, 0),
                ];
                let frames = signal(sample_frames);
                let frame_timestamps = signal(vec![0, 120, 240, 360]);
                let track_width = signal(480.0_f32);
                let drag_target = signal(None);
                let drag_initial_trim = signal(None);

                // Drive the same 30Hz playback tick used by `start_preview_playback`.
                let ctrl_tick = ctrl.clone();
                let tick_task = set_interval(Duration::from_millis(33), move || {
                    if !ctrl_tick.alive.load(Ordering::Acquire) {
                        return;
                    }
                    if ctrl_tick.playing.get_untracked() && drag_target.get_untracked().is_none() {
                        let cur_trim = ctrl_tick.trim.get_untracked();
                        let rate = ctrl_tick.playback_rate.get_untracked();
                        let audio_ms = ctrl_tick.audio.current_time_ms_if_settled();
                        let cur_pos = ctrl_tick.playhead_ms.get_untracked();
                        let (next, _) =
                            advance_playhead_step(cur_pos, 33, rate, cur_trim, audio_ms);
                        ctrl_tick.playhead_ms.set(next);
                    }
                });
                let alive_cleanup = Arc::clone(&ctrl.alive);
                cleanup(move || {
                    alive_cleanup.store(false, Ordering::SeqCst);
                    tick_task.cancel();
                });

                let settings_sig = bridge.settings_signal();
                view()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(build_video_stage(
                        &ctrl,
                        frames,
                        frame_timestamps,
                        settings_sig,
                    ))
                    .child(build_timeline_section(
                        &ctrl,
                        settings_sig,
                        track_width,
                        drag_target,
                        drag_initial_trim,
                    ))
            }
        }

        let observed_uris: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let uris_cb = Arc::clone(&observed_uris);

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(Root::new::<VideoStageFixture>(|| ())))?;
        app.wait_for("id:preview-stage-active-frame")?;
        let stage_id = app.screen().id("id:preview-stage-active-frame")?;

        app.observe(move |_phase, batch| {
            for item in &batch.items {
                if let nsh_core::MountItem::Image {
                    id,
                    source: Some(src),
                    ..
                } = item
                    && *id == stage_id
                    && let Ok(mut g) = uris_cb.lock()
                    && g.last().map(String::as_str) != Some(&*src.uri)
                {
                    g.push(src.uri.to_string());
                }
            }
        });

        for _ in 0..24 {
            app.wait(Duration::from_millis(50))?;
            let seen = observed_uris
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len();
            if seen >= 3 {
                break;
            }
        }

        let uris = observed_uris
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(
            uris.len() >= 3,
            "expected video stage to cycle through multiple frame URIs during playback, got {uris:?}"
        );
        // Playhead time readout should also have moved past 00:00.0.
        assert!(
            !app.shows("00:00.0  ·"),
            "expected timeline playhead readout to advance past 00:00.0, texts={:?}",
            app.screen().texts()
        );

        // Pausing stops further frame changes.
        app.press("id:preview-play-btn")?;
        app.wait_for("Play")?;
        let count_at_pause = observed_uris
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        app.wait(Duration::from_millis(200))?;
        let count_after_pause = observed_uris
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(
            count_at_pause, count_after_pause,
            "paused video stage must not advance frames"
        );

        Ok(())
    }
}
