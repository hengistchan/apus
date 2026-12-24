//! Post-recording Preview modal window on NSH v0.11.0.
//!
//! Decodes preview frames off-thread via `apus_platform::load_recording_preview_stream`
//! into NSH `ImageSrc::rgba` and synchronizes audio playback with
//! [`apus_platform::PreviewAudioPlayer`] (zero direct `objc2` calls in
//! `apus-app`). Provides interactive Play/Pause, Mute, Playback Speed,
//! scrubbing, and `TrimRange` timeline handles, supports live MP4 / GIF
//! switching with FPS & quality presets, runs on-demand 2-pass MP4-to-GIF export
//! with live progress, and offers Save, Save As, Copy, Open, Reveal, and Discard
//! actions.

pub mod export;
pub mod player;
pub mod timeline;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use apus_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, TrimRange, format_recording_duration,
};
use nsh_base::{button, progress};
use nsh_core::desktop::{WindowAttributes, WindowKind, WindowPosition};
use nsh_core::element::KeyOptions;
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::keymap::OverFocused;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, FontWeight, Interactive, IntoElement, Owner, ParentElement,
    ReadSignal, Signal, Styled, effect, on_key, on_key_with, px, relative, rgba, signal, size,
    spawn, text, view, when,
};

use self::export::{GifExportState, PendingGifAction, TempFileRegistry, format_file_size};
use self::player::{
    AudioSyncController, DecodedPreviewFrame, build_video_stage, start_preview_playback,
};
use self::timeline::{TrimDragTarget, build_timeline_section};
use crate::bridge::AppBridge;
use crate::i18n::{Strings, resolve_language, strings};
use crate::theme::SurfaceTheme;

const PREVIEW_W: f32 = 740.0;
const PREVIEW_H: f32 = 540.0;
const PREVIEW_MIN_W: f32 = 580.0;
const PREVIEW_MIN_H: f32 = 440.0;

/// Supported GIF export frame rates.
const GIF_FPS_OPTIONS: [u32; 3] = [10, 15, 24];

/// Metadata for a finalized screen recording ready for Preview & Export.
#[derive(Debug, Clone, PartialEq)]
pub struct CompletedRecording {
    /// Session id matching [`crate::bridge::RecordingSession::id`].
    pub session_id: u64,
    /// Temporary hardware-encoded `.mp4` path produced by `ScreenRecorder`.
    pub temp_path: PathBuf,
    /// Initial output format (`MP4` or `GIF`).
    pub format: RecordingFormat,
    /// Approximate recorded duration in seconds (refined once decoded).
    pub duration_secs: u64,
    /// Originating display's backing scale factor for crisp GIF downscaling.
    pub scale_factor: f64,
    /// Optional non-fatal stream warning if recording was interrupted mid-session.
    pub warning: Option<String>,
}

/// GIF resolution/quality preset selectable in the Preview modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GifQualityPreset {
    /// Compact 720p cap (`1280px` max width).
    Compact,
    /// Balanced 1080p cap (`1920px` max width, default).
    #[default]
    Standard,
    /// Original recording width with no downscale cap.
    High,
}

impl GifQualityPreset {
    /// All presets in display order.
    #[must_use]
    pub const fn all() -> [Self; 3] {
        [Self::Compact, Self::Standard, Self::High]
    }

    /// Maximum output width in pixels.
    #[must_use]
    pub const fn max_width(self) -> u32 {
        match self {
            Self::Compact => 1_280,
            Self::Standard => DEFAULT_GIF_MAX_WIDTH,
            Self::High => u32::MAX,
        }
    }

    /// Compact English UI label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "720p",
            Self::Standard => "1080p",
            Self::High => "Orig",
        }
    }

    /// Localized UI label using [`Strings`].
    #[must_use]
    pub const fn localized_label(self, t: &'static Strings) -> &'static str {
        match self {
            Self::Compact => "720p",
            Self::Standard => "1080p",
            Self::High => t.preview_quality_orig,
        }
    }
}

/// Renders the centered post-recording Preview modal window.
pub fn recording_preview_window(
    session_id: u64,
    bridge: AppBridge,
    completed: Signal<Option<CompletedRecording>>,
    finalizing_error: Signal<Option<String>>,
) -> AnyElement {
    let settings_sig = bridge.settings_signal();
    let bridge_on_close_press = bridge.clone();
    let bridge_close = bridge.clone();
    let bridge_content = bridge.clone();
    let close_seq = signal(0u64);

    let mut attrs = WindowAttributes::default();
    attrs.min_size = Some(Some(size(px(PREVIEW_MIN_W), px(PREVIEW_MIN_H))));
    attrs.resizable = Some(true);
    attrs.close_on_press = Some(false);

    desktop_window()
        .id(format!("apus-recording-preview-{session_id}"))
        .kind(WindowKind::Normal)
        .title(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).rec_preview_title.to_string()
        })
        .default_position(WindowPosition::Center)
        .default_size(size(px(PREVIEW_W), px(PREVIEW_H)))
        .attributes(attrs)
        .on_close_press(move |_| {
            handle_preview_close_press(
                completed.get_untracked().is_some(),
                close_seq,
                &bridge_on_close_press,
            );
        })
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_recording();
            }
        })
        .content(move || {
            current_window().focus();
            let bridge_inner = bridge_content.clone();
            let bridge_placeholder = bridge_content.clone();
            let theme_pref = bridge_content.theme_pref_signal();
            view()
                .size_full()
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg))
                .child(when(
                    move || completed.get().is_some(),
                    move || {
                        let Some(rec) = completed.get_untracked() else {
                            return view().into_element();
                        };
                        recording_preview_content_with_close(rec, bridge_inner.clone(), close_seq)
                    },
                ))
                .child(when(
                    move || completed.get().is_none(),
                    move || finalizing_placeholder(bridge_placeholder.clone(), finalizing_error),
                ))
        })
        .into_element()
}

fn handle_preview_close_press(completed_ready: bool, close_seq: Signal<u64>, bridge: &AppBridge) {
    if completed_ready {
        close_seq.update(|seq| *seq = seq.wrapping_add(1));
    } else {
        // While finalizing (or showing a finalization error), the preview
        // content mounting the `close_seq` effect is not active yet.
        bridge.close_recording();
    }
}

fn finalizing_placeholder(
    bridge: AppBridge,
    finalizing_error: Signal<Option<String>>,
) -> AnyElement {
    let settings_sig = bridge.settings_signal();
    let theme_pref = bridge.theme_pref_signal();
    let bridge_close = bridge.clone();

    view()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(24.0))
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if let Some(err) = finalizing_error.get() {
                    format!("{}: {err}", t.rec_error_prefix)
                } else {
                    t.rec_saving.to_string()
                }
            })
            .text_sm()
            .text_color(move || {
                if finalizing_error.get().is_some() {
                    SurfaceTheme::hsla(0xF87171FF)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                }
            }),
        )
        .child(when(
            move || finalizing_error.get().is_some(),
            move || {
                let b = bridge_close.clone();
                let s = settings_sig;
                button()
                    .on_press(move || b.close_recording())
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgba(0x27272AFF))
                    .child(text(move || {
                        let lang = resolve_language(s.get().language);
                        strings(lang).rec_discard
                    }))
            },
        ))
        .into_element()
}

#[derive(Clone)]
struct PreviewController {
    /// Window-root NSH [`Owner`] so on-demand GIF export tasks survive `when`/`dynamic` reruns.
    owner: Owner,
    bridge: AppBridge,
    temp_path: PathBuf,
    scale_factor: f64,
    mp4_size_bytes: u64,
    format: Signal<RecordingFormat>,
    gif_fps: Signal<u32>,
    gif_quality: Signal<GifQualityPreset>,
    total_ms: Signal<u64>,
    trim: Signal<TrimRange>,
    playhead_ms: Signal<u64>,
    playing: Signal<bool>,
    audio_muted: Signal<bool>,
    playback_rate: Signal<f32>,
    audio: AudioSyncController,
    decoding: Signal<bool>,
    exporting: Signal<bool>,
    status_note: Signal<Option<String>>,
    gif_export_state: Signal<GifExportState>,
    pending_gif_action: Signal<Option<PendingGifAction>>,
    gif_export_seq: Arc<AtomicU64>,
    gif_export_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    share_export_cancels: Arc<Mutex<Vec<Arc<AtomicBool>>>>,
    alive: Arc<AtomicBool>,
    temp_files: TempFileRegistry,
    saved_output_path: Signal<Option<PathBuf>>,
    discard_confirm: Signal<bool>,
}

impl PreviewController {
    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        if !self.owner.is_live() {
            return;
        }
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    fn toggle_play(&self) {
        let next = !self.playing.get_untracked();
        if next {
            let trim = self.trim.get_untracked();
            let pos = self.playhead_ms.get_untracked();
            if pos >= trim.end_ms.saturating_sub(25) || pos < trim.start_ms {
                self.seek_playhead_ms(trim.start_ms);
            }
            self.playing.set(true);
            self.audio.set_rate(self.playback_rate.get_untracked());
            self.audio.play();
        } else {
            self.playing.set(false);
            self.audio.pause();
        }
    }

    fn seek_playhead_ms(&self, pos_ms: u64) {
        self.playhead_ms.set(pos_ms);
        self.audio.seek_ms(pos_ms);
    }

    fn step_playhead_by_ms(&self, delta_ms: i64) {
        if self.exporting.get_untracked() {
            return;
        }
        let trim = self.trim.get_untracked();
        let cur = self.playhead_ms.get_untracked();
        let next = if delta_ms >= 0 {
            cur.saturating_add(delta_ms as u64)
        } else {
            cur.saturating_sub((-delta_ms) as u64)
        }
        .clamp(trim.start_ms, trim.end_ms);
        self.playing.set(false);
        self.audio.pause();
        self.seek_playhead_ms(next);
    }

    fn toggle_mute(&self) {
        let next = !self.audio_muted.get_untracked();
        self.audio_muted.set(next);
        self.sync_audio_mute();
    }

    fn sync_audio_mute(&self) {
        let effective_muted =
            self.audio_muted.get_untracked() || self.format.get_untracked() == RecordingFormat::Gif;
        self.audio.set_muted(effective_muted);
    }

    fn cycle_playback_rate(&self) {
        let next = player::next_playback_rate(self.playback_rate.get_untracked());
        self.playback_rate.set(next);
        self.audio.set_rate(next);
    }

    fn set_trim_bound_at_playhead(&self, is_start: bool) {
        if self.exporting.get_untracked() {
            return;
        }
        let total = self.total_ms.get_untracked();
        let pos = self.playhead_ms.get_untracked();
        let prev = self.trim.get_untracked();
        let mut next = prev;
        if is_start {
            next.set_start_ms(pos, total);
        } else {
            next.set_end_ms(pos, total);
        }
        if next != prev {
            self.trim.set(next);
            if self.format.get_untracked() == RecordingFormat::Gif {
                self.invalidate_gif_export();
            }
        }
    }

    fn reset_trim(&self) {
        if self.exporting.get_untracked() {
            return;
        }
        let total = self.total_ms.get_untracked();
        let full = TrimRange::full(total);
        let changed = self.trim.get_untracked() != full;
        self.trim.set(full);
        self.seek_playhead_ms(0);
        if changed && self.format.get_untracked() == RecordingFormat::Gif {
            self.invalidate_gif_export();
        }
    }
}

/// Inner content of the post-recording Preview modal (directly mountable in headless tests).
#[must_use]
pub fn recording_preview_content(rec: CompletedRecording, bridge: AppBridge) -> AnyElement {
    recording_preview_content_with_close(rec, bridge, signal(0))
}

fn recording_preview_content_with_close(
    rec: CompletedRecording,
    bridge: AppBridge,
    close_seq: Signal<u64>,
) -> AnyElement {
    recording_preview_content_inner(rec, bridge, close_seq, None)
}

fn recording_preview_content_inner(
    rec: CompletedRecording,
    bridge: AppBridge,
    close_seq: Signal<u64>,
    initial_saved_path: Option<PathBuf>,
) -> AnyElement {
    let mp4_size_bytes = std::fs::metadata(&rec.temp_path).map_or(0, |m| m.len());
    let fallback_ms = (rec.duration_secs.max(1) * 1_000).max(200);

    let total_ms = signal(fallback_ms);
    let trim = signal(TrimRange::full(fallback_ms));
    let playhead_ms = signal(0u64);
    let playing = signal(true);
    let audio_muted = signal(false);
    let playback_rate = signal(1.0_f32);
    let decoding = signal(true);
    let exporting = signal(false);
    let status_note: Signal<Option<String>> = signal(rec.warning.clone());
    let format = signal(rec.format);
    let gif_fps = signal(15u32);
    let gif_quality = signal(GifQualityPreset::default());
    let gif_export_state = signal(GifExportState::Idle);
    let pending_gif_action: Signal<Option<PendingGifAction>> = signal(None);
    let saved_output_path: Signal<Option<PathBuf>> = signal(initial_saved_path);

    let alive = Arc::new(AtomicBool::new(true));
    let temp_files = TempFileRegistry::default();
    temp_files.track(rec.temp_path.clone());
    let gif_export_seq = Arc::new(AtomicU64::new(0));
    let gif_export_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
    let share_export_cancels: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));

    let ctrl = PreviewController {
        owner: Owner::current(),
        bridge: bridge.clone(),
        temp_path: rec.temp_path.clone(),
        scale_factor: rec.scale_factor.max(1.0),
        mp4_size_bytes,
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
        gif_export_seq,
        gif_export_cancel,
        share_export_cancels,
        alive,
        temp_files,
        saved_output_path,
        discard_confirm: signal(false),
    };

    let frames: Signal<Vec<DecodedPreviewFrame>> = signal(Vec::new());
    let frame_timestamps: Signal<Vec<u64>> = signal(Vec::new());
    let track_width = signal(480.0_f32);
    let drag_target: Signal<Option<TrimDragTarget>> = signal(None);
    let drag_initial_trim: Signal<Option<TrimRange>> = signal(None);

    start_preview_playback(&ctrl, frames, frame_timestamps, drag_target);

    // Clear any stale GIF export state if opened in GIF mode; encoding itself
    // runs on demand when Save or Copy is triggered.
    if rec.format == RecordingFormat::Gif {
        ctrl.invalidate_gif_export();
    }

    // Window-scoped keyboard shortcuts.
    {
        let c = ctrl.clone();
        on_key("escape", move |_| c.request_preview_close());
    }
    {
        let c = ctrl.clone();
        let handled = signal(0u64);
        effect(move || {
            let seq = close_seq.get();
            if seq != handled.get_untracked() {
                handled.set(seq);
                if seq > 0 {
                    c.request_preview_close();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        on_key_with(
            "space",
            KeyOptions {
                over_focused: OverFocused::Pointer,
                ..KeyOptions::default()
            },
            move |_| c.toggle_play(),
        );
    }
    {
        let c = ctrl.clone();
        on_key("left", move |_| c.step_playhead_by_ms(-100));
    }
    {
        let c = ctrl.clone();
        on_key("right", move |_| c.step_playhead_by_ms(100));
    }
    {
        let c = ctrl.clone();
        on_key("shift+left", move |_| c.step_playhead_by_ms(-1_000));
    }
    {
        let c = ctrl.clone();
        on_key("shift+right", move |_| c.step_playhead_by_ms(1_000));
    }
    {
        let c = ctrl.clone();
        on_key("[", move |_| c.set_trim_bound_at_playhead(true));
    }
    {
        let c = ctrl.clone();
        on_key("]", move |_| c.set_trim_bound_at_playhead(false));
    }
    {
        let c = ctrl.clone();
        on_key("m", move |_| c.toggle_mute());
    }
    {
        let c = ctrl.clone();
        on_key("mod+c", move |_| c.copy_to_clipboard());
    }
    {
        let c = ctrl.clone();
        on_key("mod+s", move |_| c.save_to_default_dir());
    }
    {
        let c = ctrl.clone();
        on_key("mod+shift+s", move |_| c.save_as_dialog());
    }
    {
        let c = ctrl.clone();
        on_key_with(
            "enter",
            KeyOptions {
                over_focused: OverFocused::Pointer,
                ..KeyOptions::default()
            },
            move |_| c.save_to_default_dir(),
        );
    }

    let settings_sig = bridge.settings_signal();

    // 1. Header: Format switcher (MP4 / GIF), metadata badge, Reveal & Open buttons.
    let header = build_header(&ctrl, settings_sig);

    // 2. Optional GIF FPS & Quality strip when GIF format is active.
    let gif_options_bar = when(move || format.get() == RecordingFormat::Gif, {
        let c = ctrl.clone();
        move || build_gif_options_bar(&c, settings_sig)
    });

    // 3. Video preview stage (`ImageSrc::rgba` frame stream with Play/Pause click).
    let stage = build_video_stage(&ctrl, frames, frame_timestamps, settings_sig);

    // 4. Playback controls & interactive timeline trim scrubber.
    let timeline = build_timeline_section(
        &ctrl,
        settings_sig,
        track_width,
        drag_target,
        drag_initial_trim,
    );

    // 5. GIF transcode / export progress bar (shown while running).
    let progress_bar = when(
        move || matches!(gif_export_state.get(), GifExportState::Running { .. }) || exporting.get(),
        {
            let b = bridge.clone();
            move || {
                let b_track = b.clone();
                let b_ind = b.clone();
                let pct_sig = move || match gif_export_state.get() {
                    GifExportState::Running { progress: p, .. } => (p * 100.0).clamp(0.0, 100.0),
                    _ => 50.0,
                };
                let is_indet =
                    move || !matches!(gif_export_state.get(), GifExportState::Running { .. });

                view().w_full().px(px(16.0)).pb(px(6.0)).child(
                    progress()
                        .value(pct_sig)
                        .indeterminate(is_indet)
                        .w_full()
                        .track_style(move |s| {
                            s.w_full()
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(move || SurfaceTheme::hsla(b_track.surface_theme().hover_bg))
                                .overflow_hidden()
                        })
                        .indicator_style(move |s| {
                            let base = s
                                .h_full()
                                .rounded(px(2.0))
                                .bg(move || SurfaceTheme::hsla(b_ind.surface_theme().cta_bg));
                            base.style_with(
                                move |st| {
                                    if is_indet() { st.w(relative(0.35)) } else { st }
                                },
                            )
                        }),
                )
            }
        },
    );

    // 6. Footer: Discard (Esc), status note, Copy (⌘C), Save As… (⇧⌘S), Save (⌘S).
    let footer = build_footer(&ctrl, settings_sig);

    let b_root = bridge.clone();
    view()
        .test_id("apus-preview-root")
        .size_full()
        .flex()
        .flex_col()
        .bg(move || SurfaceTheme::hsla(b_root.surface_theme().bg))
        .child(header)
        .child(gif_options_bar)
        .child(
            view()
                .flex_1()
                .w_full()
                .min_h_0()
                .px(px(16.0))
                .py(px(12.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(stage)
                .child(timeline),
        )
        .child(progress_bar)
        .child(footer)
        .into_element()
}

fn build_header(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let format = ctrl.format;
    let trim = ctrl.trim;
    let total_ms = ctrl.total_ms;
    let gif_export_state = ctrl.gif_export_state;
    let mp4_size = ctrl.mp4_size_bytes;

    let c_mp4 = ctrl.clone();
    let c_gif = ctrl.clone();
    let c_open = ctrl.clone();
    let c_reveal = ctrl.clone();

    view()
        .w_full()
        .h(px(44.0))
        .px(px(16.0))
        .border_b_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            // Format segmented switcher (MP4 / GIF)
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    button()
                        .test_id("preview-format-mp4")
                        .selected(move || format.get() == RecordingFormat::Mp4)
                        .disabled(ctrl.exporting)
                        .on_press(move || c_mp4.set_export_format(RecordingFormat::Mp4))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            let t = SurfaceTheme::resolve(theme_pref.get());
                            if format.get() == RecordingFormat::Mp4 {
                                SurfaceTheme::hsla(t.active_bg)
                            } else {
                                SurfaceTheme::hsla(t.bg_subtle)
                            }
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text("MP4")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    let t = SurfaceTheme::resolve(theme_pref.get());
                                    if format.get() == RecordingFormat::Mp4 {
                                        SurfaceTheme::hsla(t.ink_strong)
                                    } else {
                                        SurfaceTheme::hsla(t.ink_muted)
                                    }
                                }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-format-gif")
                        .selected(move || format.get() == RecordingFormat::Gif)
                        .disabled(ctrl.exporting)
                        .on_press(move || c_gif.set_export_format(RecordingFormat::Gif))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            let t = SurfaceTheme::resolve(theme_pref.get());
                            if format.get() == RecordingFormat::Gif {
                                SurfaceTheme::hsla(t.active_bg)
                            } else {
                                SurfaceTheme::hsla(t.bg_subtle)
                            }
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text("GIF")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    let t = SurfaceTheme::resolve(theme_pref.get());
                                    if format.get() == RecordingFormat::Gif {
                                        SurfaceTheme::hsla(t.ink_strong)
                                    } else {
                                        SurfaceTheme::hsla(t.ink_muted)
                                    }
                                }),
                        ),
                ),
        )
        .child(
            // Metadata badge (Format · Duration · File Size / Progress)
            view()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(
                    text(move || {
                        let t_range = trim.get();
                        let tot = total_ms.get();
                        let is_trimmed = t_range.is_trimmed(tot);
                        let trimmed_ms = t_range.duration_ms();
                        let eff_secs = ((trimmed_ms + 500) / 1_000).max(1);
                        let dur_label = format_recording_duration(eff_secs);

                        match format.get() {
                            RecordingFormat::Mp4 => {
                                let size_label = if is_trimmed && tot > 0 {
                                    let est = ((mp4_size as f64) * (trimmed_ms as f64 / tot as f64))
                                        .round()
                                        as u64;
                                    format!("~{}", format_file_size(est.max(1)))
                                } else {
                                    format_file_size(mp4_size)
                                };
                                format!("MP4 · {dur_label} · {size_label}")
                            }
                            RecordingFormat::Gif => match gif_export_state.get() {
                                GifExportState::Ready {
                                    file_size_bytes, ..
                                } => format!(
                                    "GIF · {dur_label} · {}",
                                    format_file_size(file_size_bytes)
                                ),
                                GifExportState::Running { progress: p, .. } => {
                                    let pct = (p * 100.0).round().clamp(0.0, 99.0) as u32;
                                    format!("GIF · {dur_label} · {pct}%")
                                }
                                GifExportState::Idle | GifExportState::Failed(_) => {
                                    format!("GIF · {dur_label}")
                                }
                            },
                        }
                    })
                    .text_xs()
                    .text_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                    })
                    .whitespace_nowrap(),
                ),
        )
        .child(
            // Open in Player & Reveal in Finder
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    button()
                        .test_id("preview-reveal-btn")
                        .on_press(move || c_reveal.reveal_in_finder())
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).preview_reveal
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-open-btn")
                        .on_press(move || c_open.open_in_player())
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_open_player
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                ),
        )
        .into_element()
}

fn build_gif_options_bar(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let gif_fps = ctrl.gif_fps;
    let gif_quality = ctrl.gif_quality;
    let exporting = ctrl.exporting;

    let mut fps_row = view().flex().flex_row().items_center().gap(px(4.0)).child(
        text("FPS").text_xs().text_color(move || {
            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
        }),
    );

    for fps_val in GIF_FPS_OPTIONS {
        let c = ctrl.clone();
        fps_row = fps_row.child(
            button()
                .test_id(&format!("preview-gif-fps-{fps_val}"))
                .selected(move || gif_fps.get() == fps_val)
                .disabled(exporting)
                .on_press(move || c.set_gif_fps(fps_val))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_fps.get() == fps_val {
                        SurfaceTheme::hsla(t.active_bg)
                    } else {
                        SurfaceTheme::hsla(t.bg_subtle)
                    }
                })
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(text(format!("{fps_val}")).text_xs().text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_fps.get() == fps_val {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                })),
        );
    }

    let mut quality_row = view().flex().flex_row().items_center().gap(px(4.0)).child(
        text(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).preview_quality
        })
        .text_xs()
        .text_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)),
    );

    for preset in GifQualityPreset::all() {
        let c = ctrl.clone();
        let test_id = match preset {
            GifQualityPreset::Compact => "preview-gif-q-720p",
            GifQualityPreset::Standard => "preview-gif-q-1080p",
            GifQualityPreset::High => "preview-gif-q-orig",
        };
        quality_row = quality_row.child(
            button()
                .test_id(test_id)
                .selected(move || gif_quality.get() == preset)
                .disabled(exporting)
                .on_press(move || c.set_gif_quality(preset))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_quality.get() == preset {
                        SurfaceTheme::hsla(t.active_bg)
                    } else {
                        SurfaceTheme::hsla(t.bg_subtle)
                    }
                })
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(
                    text(move || {
                        let lang = resolve_language(settings_sig.get().language);
                        preset.localized_label(strings(lang))
                    })
                    .text_xs()
                    .text_color(move || {
                        let t = SurfaceTheme::resolve(theme_pref.get());
                        if gif_quality.get() == preset {
                            SurfaceTheme::hsla(t.ink_strong)
                        } else {
                            SurfaceTheme::hsla(t.ink_muted)
                        }
                    }),
                ),
        );
    }

    view()
        .w_full()
        .px(px(16.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(fps_row)
        .child(quality_row)
        .into_element()
}

fn build_footer(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let exporting = ctrl.exporting;
    let status_note = ctrl.status_note;

    let c_discard = ctrl.clone();
    let c_keep = ctrl.clone();
    let c_confirm = ctrl.clone();
    let c_copy = ctrl.clone();
    let c_save_as = ctrl.clone();
    let c_save = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let discard_confirm = ctrl.discard_confirm;

    view()
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .border_t_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(when(move || discard_confirm.get(), {
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text(move || {
                            let lang = resolve_language(settings_sig.get().language);
                            strings(lang).rec_discard_confirm_title
                        })
                        .text_xs(),
                    )
                    .child(
                        button()
                            .test_id("preview-discard-keep-btn")
                            .on_press({
                                let c_keep = c_keep.clone();
                                move || c_keep.cancel_discard_confirm()
                            })
                            .child(text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_discard_confirm_cancel
                            })),
                    )
                    .child(
                        button()
                            .test_id("preview-discard-confirm-btn")
                            .on_press({
                                let c_confirm = c_confirm.clone();
                                move || c_confirm.confirm_discard()
                            })
                            .child(text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_discard
                            })),
                    )
                    .into_element()
            }
        }))
        .child(when(
            move || !discard_confirm.get(),
            move || {
                button()
                    .test_id("preview-discard-btn")
                    .on_press({
                        let c_discard = c_discard.clone();
                        move || c_discard.request_discard_confirm()
                    })
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                    })
                    .border_1()
                    .border_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                    })
                    .child(
                        text(move || {
                            let lang = resolve_language(settings_sig.get().language);
                            format!("{} (Esc)", strings(lang).rec_discard)
                        })
                        .text_xs()
                        .text_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                        }),
                    )
                    .into_element()
            },
        ))
        .child(when(
            move || status_note.get().is_some(),
            move || {
                text(move || status_note.get().unwrap_or_default())
                    .text_xs()
                    .text_color(rgba(0xF59E0BFF))
            },
        ))
        .child(
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("preview-copy-btn")
                        .disabled(exporting)
                        .on_press(move || c_copy.copy_to_clipboard())
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                format!("{} (⌘C)", strings(lang).rec_copy_file)
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-save-as-btn")
                        .disabled(exporting)
                        .on_press(move || c_save_as.save_as_dialog())
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).preview_save_as
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-save-btn")
                        .disabled(exporting)
                        .busy(exporting)
                        .on_press(move || c_save.save_to_default_dir())
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).cta_bg)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                format!("{} (⌘S)", strings(lang).rec_save_local)
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).cta_ink)
                            }),
                        ),
                ),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::settings::ResolvedLanguage;

    #[test]
    fn preview_close_press_closes_during_finalizing_and_signals_when_ready()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::coords::{DisplayInfo, LogicalRect};
        use apus_core::settings::AppSettings;
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::EngineConfig;

        struct ClosePressHarness;
        impl Component for ClosePressHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let _rec_id = bridge.start_recording(
                    DisplayInfo {
                        id: 1,
                        bounds: LogicalRect::new(0.0, 0.0, 1280.0, 720.0),
                        scale_factor: 1.0,
                        is_primary: true,
                    },
                    LogicalRect::new(0.0, 0.0, 640.0, 360.0),
                );
                let close_seq = signal(0u64);

                // Once preview content is mounted, close press delegates to `close_seq`.
                handle_preview_close_press(true, close_seq, &bridge);
                assert_eq!(close_seq.get_untracked(), 1);
                assert!(bridge.recording_session_signal().get_untracked().is_some());

                // While finalizing (or showing a finalization error), close press closes directly.
                handle_preview_close_press(false, close_seq, &bridge);
                assert_eq!(close_seq.get_untracked(), 1);
                assert!(bridge.recording_session_signal().get_untracked().is_none());

                view().test_id("close-press-ok").child(text("ok"))
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                ClosePressHarness,
            >()))?;
        app.wait_for("id:close-press-ok")?;
        Ok(())
    }

    #[test]
    fn gif_quality_presets_have_ordered_widths_and_localized_labels() {
        assert!(GifQualityPreset::Compact.max_width() < GifQualityPreset::Standard.max_width());
        assert!(GifQualityPreset::Standard.max_width() < GifQualityPreset::High.max_width());
        assert_eq!(
            GifQualityPreset::High.localized_label(strings(ResolvedLanguage::En)),
            "Orig"
        );
        assert_eq!(
            GifQualityPreset::High.localized_label(strings(ResolvedLanguage::ZhCn)),
            "原画"
        );
    }

    #[test]
    fn escape_confirms_unsaved_recording_and_closes_saved_immediately()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::coords::{DisplayInfo, LogicalRect};
        use apus_core::settings::AppSettings;
        use nsh_core::prelude::{Component, NoEvent, Scope};
        use nsh_engine::EngineConfig;

        struct UnsavedHarness;
        impl Component for UnsavedHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: apus_core::settings::LanguagePreference::English,
                    ..AppSettings::default()
                });
                let rec = CompletedRecording {
                    session_id: 1,
                    temp_path: PathBuf::from("/tmp/apus-esc-unsaved-nonexistent.mp4"),
                    format: RecordingFormat::Mp4,
                    duration_secs: 2,
                    scale_factor: 1.0,
                    warning: None,
                };
                recording_preview_content_inner(rec, bridge, signal(0), None)
            }
        }

        let mut unsaved_cfg = EngineConfig::new(nsh_testing::windowed_root::<UnsavedHarness>());
        unsaved_cfg.viewport = size(px(PREVIEW_W), px(PREVIEW_H));
        let mut unsaved_app = nsh_testing::Headless::start(unsaved_cfg)?;
        unsaved_app.wait_for("id:preview-save-btn")?;
        unsaved_app.press_key("escape")?;
        unsaved_app.wait_for("id:preview-discard-confirm-btn")?;

        struct SavedHarness;
        impl Component for SavedHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let rec_id = bridge.start_recording(
                    DisplayInfo {
                        id: 1,
                        bounds: LogicalRect::new(0.0, 0.0, 1280.0, 720.0),
                        scale_factor: 1.0,
                        is_primary: true,
                    },
                    LogicalRect::new(0.0, 0.0, 640.0, 360.0),
                );
                let rec_sig = bridge.recording_session_signal();
                let closed = signal(false);
                effect(move || {
                    if rec_sig.get().is_none() {
                        closed.set(true);
                    }
                });
                let rec = CompletedRecording {
                    session_id: rec_id,
                    temp_path: PathBuf::from("/tmp/apus-esc-saved-nonexistent.mp4"),
                    format: RecordingFormat::Mp4,
                    duration_secs: 2,
                    scale_factor: 1.0,
                    warning: None,
                };
                view()
                    .relative()
                    .size_full()
                    .child(recording_preview_content_inner(
                        rec,
                        bridge,
                        signal(0),
                        Some(PathBuf::from("/tmp/apus-already-saved.mp4")),
                    ))
                    .child(when(
                        move || closed.get(),
                        || {
                            view()
                                .absolute()
                                .top(px(0.0))
                                .left(px(0.0))
                                .w(px(40.0))
                                .h(px(24.0))
                                .test_id("preview-saved-closed")
                                .child(text("Closed"))
                        },
                    ))
            }
        }

        let mut saved_cfg = EngineConfig::new(nsh_testing::windowed_root::<SavedHarness>());
        saved_cfg.viewport = size(px(PREVIEW_W), px(PREVIEW_H));
        let mut saved_app = nsh_testing::Headless::start(saved_cfg)?;
        saved_app.wait_for("id:preview-save-btn")?;
        saved_app.press_key("escape")?;
        saved_app.wait_for("id:preview-saved-closed")?;
        assert!(
            saved_app
                .screen()
                .id("id:preview-discard-confirm-btn")
                .is_err(),
            "saved recording Escape must not open discard confirmation"
        );
        Ok(())
    }
}
