//! Post-recording Preview modal window on NSH v0.11.0.
//!
//! Renders the recorded `.mp4` natively via NSH's `video()` element (`AVPlayer`
//! / `AVPlayerLayer`) for full-resolution Retina playback with synchronized
//! audio and zero RGBA frame-buffer heap bloat. Provides interactive
//! Play/Pause, Mute, Playback Speed, scrubbing, and `TrimRange` timeline
//! handles, supports live MP4 / GIF switching with FPS & quality presets, runs
//! on-demand 2-pass MP4-to-GIF export with live progress, and offers Save, Save
//! As, Copy, Open, Reveal, and Discard actions.

pub mod export;
pub mod player;
pub mod timeline;
mod view;

pub use view::recording_preview_content;
#[cfg(test)]
use view::recording_preview_content_inner;
use view::{finalizing_placeholder, recording_preview_content_with_close};

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use apus_core::recording::{DEFAULT_GIF_MAX_WIDTH, RecordingFormat, TrimRange};
use nsh_core::desktop::{WindowAttributes, WindowKind, WindowPosition};
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::prelude::{
    AnyElement, IntoElement, Owner, ParentElement, Signal, Styled, px, signal, size, view, when,
};
#[cfg(test)]
use nsh_core::prelude::{Interactive, effect, text};

use self::export::{GifExportState, PendingGifAction, TempFileRegistry};
use self::player::VideoStageController;
use crate::bridge::AppBridge;
use crate::i18n::{Strings, resolve_language, strings};
use crate::theme::SurfaceTheme;

const PREVIEW_W: f32 = 740.0;
const PREVIEW_H: f32 = 540.0;
const PREVIEW_MIN_W: f32 = 580.0;
const PREVIEW_MIN_H: f32 = 440.0;

/// Supported GIF export frame rates.
pub(super) const GIF_FPS_OPTIONS: [u32; 3] = [10, 15, 24];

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
    player: VideoStageController,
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
    pub(super) fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        crate::ui::spawn_if_live(self.owner, future);
    }

    pub(super) fn toggle_play(&self) {
        let next = !self.playing.get_untracked();
        if next {
            let trim = self.trim.get_untracked();
            let pos = self.playhead_ms.get_untracked();
            if pos >= trim.end_ms.saturating_sub(25) || pos < trim.start_ms {
                self.seek_playhead_ms(trim.start_ms);
            }
            self.playing.set(true);
        } else {
            self.playing.set(false);
        }
    }

    pub(super) fn seek_playhead_ms(&self, pos_ms: u64) {
        self.playhead_ms.set(pos_ms);
        self.player.seek_ms(pos_ms);
    }

    pub(super) fn step_playhead_by_ms(&self, delta_ms: i64) {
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
        self.seek_playhead_ms(next);
    }

    pub(super) fn toggle_mute(&self) {
        let next = !self.audio_muted.get_untracked();
        self.audio_muted.set(next);
    }

    pub(super) fn cycle_playback_rate(&self) {
        let next = player::next_playback_rate(self.playback_rate.get_untracked());
        self.playback_rate.set(next);
    }

    pub(super) fn set_trim_bound_at_playhead(&self, is_start: bool) {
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

    pub(super) fn reset_trim(&self) {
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
