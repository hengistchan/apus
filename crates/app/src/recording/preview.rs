//! Post-recording Preview modal window on NSH v0.9.0.
//!
//! Decodes preview frames off-thread via `captr_platform::load_recording_preview_stream`
//! into NSH `ImageSrc::rgba` (zero direct `objc2` calls in `captr-app`), provides
//! interactive Play/Pause, scrubbing, and `TrimRange` timeline handles, supports
//! live MP4 / GIF switching with FPS & quality presets, runs background 2-pass
//! MP4-to-GIF export with live progress, and offers Save, Save As, Copy, Open,
//! Reveal, and Discard actions.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, TrimRange, default_recording_filename,
    format_recording_duration, format_trim_time_ms,
};
use captr_platform::{
    GifExportOptions, export_mp4_to_gif, load_recording_preview_stream, open_file_in_default_app,
    trim_recording,
};
use nsh_base::{button, progress};
use nsh_core::desktop::{WindowAttributes, WindowKind, WindowPosition};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::element::{ImageSrc, KeyOptions};
use nsh_core::keymap::OverFocused;
use nsh_core::prelude::{
    AnyElement, Bounds, Cursor, FontWeight, Interactive, IntoElement, ParentElement, PointerEvents,
    Points, PressEvent, ResizeMode, ResponderEvent, Signal, Styled, TouchClaim, blocking, cleanup,
    image, on_key, on_key_with, open_path, px, relative, reveal_path, rgba, set_interval, signal,
    size, spawn, text, timer, view, when,
};

use crate::bridge::AppBridge;
use crate::i18n::{resolve_language, strings};
use crate::theme::SurfaceTheme;

const PREVIEW_W: f32 = 740.0;
const PREVIEW_H: f32 = 540.0;
const PREVIEW_MIN_W: f32 = 580.0;
const PREVIEW_MIN_H: f32 = 440.0;
const PREVIEW_DECODE_MAX_WIDTH: u32 = 640;
const PREVIEW_DECODE_MAX_FRAMES: usize = 60;
/// Hard heap budget (96 MiB) for decoded RGBA8 preview frames as a safety
/// backstop; `640×640×4 × 60 = 93.75 MiB` fits worst-case square recordings
/// across the full timeline without mid-video truncation.
const PREVIEW_MAX_MEMORY_BYTES: usize = 96 * 1024 * 1024;
const PREBAKE_INITIAL_DELAY: Duration = Duration::from_millis(1_500);
const PREBAKE_DEBOUNCE: Duration = Duration::from_millis(300);
const PREBAKE_MAX_DURATION_MS: u64 = 10_000;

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
}

/// GIF resolution/quality preset selectable in the Preview modal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum GifQualityPreset {
    /// Compact 720p cap (`1280px` max width).
    Compact,
    /// Balanced 1080p cap (`1920px` max width, default).
    #[default]
    Standard,
    /// High-resolution cap (`2560px` max width).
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
            Self::High => 2_560,
        }
    }

    /// Compact UI label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Compact => "720p",
            Self::Standard => "1080p",
            Self::High => "Orig",
        }
    }
}

/// Supported GIF export frame rates.
const GIF_FPS_OPTIONS: [u32; 3] = [10, 15, 24];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimDragTarget {
    Start,
    End,
    Scrub,
}

#[derive(Clone, PartialEq)]
struct DecodedPreviewFrame {
    timestamp_ms: u64,
    src: ImageSrc,
}

#[derive(Debug, Clone, PartialEq)]
enum PrebakedGifState {
    Idle,
    Running {
        seq: u64,
        range: TrimRange,
        fps: u32,
        max_width: u32,
        progress: f32,
    },
    Ready {
        range: TrimRange,
        fps: u32,
        max_width: u32,
        path: PathBuf,
        file_size_bytes: u64,
    },
    Failed(String),
}

#[derive(Debug, Clone, PartialEq)]
enum PendingGifAction {
    Save(PathBuf),
    Copy,
}

/// Formats a byte count into a compact human-readable file size string.
#[must_use]
pub(crate) fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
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

/// Maps a normalized `[0.0, 1.0]` track ratio to a clamped millisecond timestamp.
#[must_use]
pub(crate) fn ratio_to_ms(ratio: f32, total_ms: u64) -> u64 {
    ((f64::from(ratio.clamp(0.0, 1.0)) * total_ms as f64).round() as u64).min(total_ms)
}

/// Renders the centered post-recording Preview modal window.
pub fn recording_preview_window(
    session_id: u64,
    bridge: AppBridge,
    completed: Signal<Option<CompletedRecording>>,
    finalizing_error: Signal<Option<String>>,
) -> AnyElement {
    let settings_sig = bridge.settings;
    let bridge_close = bridge.clone();
    let bridge_content = bridge.clone();

    let mut attrs = WindowAttributes::default();
    attrs.min_size = Some(Some(size(px(PREVIEW_MIN_W), px(PREVIEW_MIN_H))));
    attrs.resizable = Some(true);

    desktop_window()
        .id(format!("captr-recording-preview-{session_id}"))
        .kind(WindowKind::Normal)
        .title(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).rec_preview_title.to_string()
        })
        .default_position(WindowPosition::Center)
        .default_size(size(px(PREVIEW_W), px(PREVIEW_H)))
        .attributes(attrs)
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_recording();
            }
        })
        .content(move || {
            let bridge_inner = bridge_content.clone();
            let bridge_placeholder = bridge_content.clone();
            let theme_pref = bridge_content.theme_pref;
            view()
                .size_full()
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg))
                .child(when(
                    move || completed.get().is_some(),
                    move || {
                        let Some(rec) = completed.get_untracked() else {
                            return view().into_element();
                        };
                        preview_loaded_content(rec, bridge_inner.clone())
                    },
                ))
                .child(when(
                    move || completed.get().is_none(),
                    move || finalizing_placeholder(bridge_placeholder.clone(), finalizing_error),
                ))
        })
        .into_element()
}

fn finalizing_placeholder(
    bridge: AppBridge,
    finalizing_error: Signal<Option<String>>,
) -> AnyElement {
    let settings_sig = bridge.settings;
    let theme_pref = bridge.theme_pref;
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

/// Tracks temporary recording/export files owned by a Preview session so
/// retaining one file (e.g. a trimmed MP4 copied to the clipboard) never leaks
/// sibling temp files (such as the untrimmed original recording).
#[derive(Clone, Default)]
struct TempFileRegistry {
    inner: Arc<Mutex<TempFileRegistryInner>>,
}

#[derive(Default)]
struct TempFileRegistryInner {
    owned: Vec<PathBuf>,
    retained: HashSet<PathBuf>,
}

impl TempFileRegistry {
    fn track(&self, path: PathBuf) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.owned.contains(&path) {
            guard.owned.push(path);
        }
    }

    fn retain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.insert(path.to_path_buf());
    }

    fn unretain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.remove(path);
    }

    fn remove_unretained(&self, path: &Path) {
        let should_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.owned.retain(|p| p != path);
            !guard.retained.contains(path)
        };
        if should_delete {
            let _ = std::fs::remove_file(path);
        }
    }

    fn cleanup_all(&self) {
        let to_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let retained = &guard.retained;
            let doomed: Vec<PathBuf> = guard
                .owned
                .iter()
                .filter(|p| !retained.contains(*p))
                .cloned()
                .collect();
            guard.owned.clear();
            doomed
        };
        for path in to_delete {
            let _ = std::fs::remove_file(path);
        }
    }

    fn discard_all(&self) {
        let to_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retained.clear();
            std::mem::take(&mut guard.owned)
        };
        for path in to_delete {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Clone)]
struct PreviewController {
    /// Window-root NSH [`Owner`] so prebake/export tasks survive `when`/`dynamic` reruns.
    owner: nsh_core::prelude::Owner,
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
    decoding: Signal<bool>,
    exporting: Signal<bool>,
    status_note: Signal<Option<String>>,
    prebaked_gif: Signal<PrebakedGifState>,
    pending_gif_action: Signal<Option<PendingGifAction>>,
    prebake_seq: Arc<AtomicU64>,
    prebake_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>>,
    alive: Arc<AtomicBool>,
    temp_files: TempFileRegistry,
    saved_output_path: Signal<Option<PathBuf>>,
}

impl PreviewController {
    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        self.owner.run(|| {
            drop(spawn(future));
        });
    }

    fn cancel_and_cleanup_prebaked_gif(&self) {
        self.prebake_seq.fetch_add(1, Ordering::SeqCst);
        self.pending_gif_action.set(None);
        if let Ok(mut slot) = self.prebake_cancel.lock()
            && let Some(flag) = slot.take()
        {
            flag.store(true, Ordering::SeqCst);
        }
        let prev = self.prebaked_gif.get_untracked();
        self.prebaked_gif.set(PrebakedGifState::Idle);
        if let PrebakedGifState::Ready { path, .. } = prev {
            self.temp_files.remove_unretained(&path);
        }
    }

    fn is_eligible_for_speculative_prebake(&self) -> bool {
        self.format.get_untracked() == RecordingFormat::Gif
            && self.trim.get_untracked().duration_ms() <= PREBAKE_MAX_DURATION_MS
    }

    fn schedule_speculative_prebake(&self, delay: Duration) {
        if self.exporting.get_untracked() {
            return;
        }
        self.cancel_and_cleanup_prebaked_gif();
        if !self.is_eligible_for_speculative_prebake() {
            return;
        }
        let my_seq = self.prebake_seq.load(Ordering::SeqCst);
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            timer(delay).await;
            if ctrl.alive.load(Ordering::Acquire)
                && ctrl.prebake_seq.load(Ordering::SeqCst) == my_seq
                && ctrl.is_eligible_for_speculative_prebake()
                && !ctrl.exporting.get_untracked()
            {
                ctrl.start_prebake_gif();
            }
        });
    }

    fn start_prebake_gif(&self) {
        self.cancel_and_cleanup_prebaked_gif();
        let seq = self.prebake_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let range = self.trim.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = self.prebake_cancel.lock() {
            *slot = Some(Arc::clone(&cancel));
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let pid = std::process::id();
        let dst = std::env::temp_dir().join(format!("captr-prebaked-{pid}-{ts}-{seq}.gif"));

        self.prebaked_gif.set(PrebakedGifState::Running {
            seq,
            range,
            fps,
            max_width,
            progress: 0.0,
        });

        let progress_shared = Arc::new(Mutex::new(0.0_f32));
        let progress_for_bg = Arc::clone(&progress_shared);
        let done_flag = Arc::new(AtomicBool::new(false));
        let done_for_poll = Arc::clone(&done_flag);

        let src = self.temp_path.clone();
        let dst_bg = dst.clone();
        let cancel_bg = Arc::clone(&cancel);
        let opts = GifExportOptions {
            start_ms: range.start_ms,
            end_ms: range.end_ms,
            fps,
            max_width,
            scale_factor: self.scale_factor,
        };

        let ctrl_poll = self.clone();
        self.spawn_in_window(async move {
            while !done_for_poll.load(Ordering::Acquire) && ctrl_poll.alive.load(Ordering::Acquire)
            {
                timer(Duration::from_millis(80)).await;
                if ctrl_poll.prebake_seq.load(Ordering::SeqCst) != seq {
                    break;
                }
                let p = progress_shared.lock().map(|g| *g).unwrap_or(0.0);
                ctrl_poll.prebaked_gif.update(|state| {
                    if let PrebakedGifState::Running {
                        seq: cur_seq,
                        progress,
                        ..
                    } = state
                        && *cur_seq == seq
                    {
                        *progress = p;
                    }
                });
            }
        });

        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let dst_inner = dst_bg.clone();
            let res = blocking(move || {
                export_mp4_to_gif(&src, &dst_inner, opts, &cancel_bg, |p| {
                    if let Ok(mut guard) = progress_for_bg.lock() {
                        *guard = p;
                    }
                })
            })
            .await;

            done_flag.store(true, Ordering::Release);

            if cancel.load(Ordering::Acquire)
                || !ctrl.alive.load(Ordering::Acquire)
                || ctrl.prebake_seq.load(Ordering::SeqCst) != seq
            {
                let _ = std::fs::remove_file(&dst_bg);
                return;
            }

            match res {
                Ok(Ok(file_size_bytes)) => {
                    ctrl.temp_files.track(dst_bg.clone());
                    ctrl.prebaked_gif.set(PrebakedGifState::Ready {
                        range,
                        fps,
                        max_width,
                        path: dst_bg.clone(),
                        file_size_bytes,
                    });
                    if let Some(action) = ctrl.pending_gif_action.get_untracked() {
                        ctrl.pending_gif_action.set(None);
                        ctrl.exporting.set(false);
                        match action {
                            PendingGifAction::Save(dest) => {
                                ctrl.finalize_save_prebaked_gif(dst_bg, dest);
                            }
                            PendingGifAction::Copy => {
                                ctrl.finalize_copy_file(&dst_bg);
                            }
                        }
                    }
                }
                Ok(Err(err)) => {
                    let _ = std::fs::remove_file(&dst_bg);
                    ctrl.exporting.set(false);
                    ctrl.pending_gif_action.set(None);
                    let msg = err.to_string();
                    ctrl.status_note.set(Some(msg.clone()));
                    ctrl.prebaked_gif.set(PrebakedGifState::Failed(msg));
                }
                Err(join_err) => {
                    let _ = std::fs::remove_file(&dst_bg);
                    ctrl.exporting.set(false);
                    ctrl.pending_gif_action.set(None);
                    let msg = join_err.to_string();
                    ctrl.status_note.set(Some(msg.clone()));
                    ctrl.prebaked_gif.set(PrebakedGifState::Failed(msg));
                }
            }
        });
    }

    fn set_export_format(&self, next: RecordingFormat) {
        if self.format.get_untracked() == next || self.exporting.get_untracked() {
            return;
        }
        self.format.set(next);
        self.status_note.set(None);
        match next {
            RecordingFormat::Mp4 => self.cancel_and_cleanup_prebaked_gif(),
            RecordingFormat::Gif => self.schedule_speculative_prebake(PREBAKE_DEBOUNCE),
        }
    }

    fn set_gif_fps(&self, fps: u32) {
        if self.gif_fps.get_untracked() == fps || self.exporting.get_untracked() {
            return;
        }
        self.gif_fps.set(fps);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
        }
    }

    fn set_gif_quality(&self, quality: GifQualityPreset) {
        if self.gif_quality.get_untracked() == quality || self.exporting.get_untracked() {
            return;
        }
        self.gif_quality.set(quality);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
        }
    }

    fn toggle_play(&self) {
        let next = !self.playing.get_untracked();
        if next {
            let trim = self.trim.get_untracked();
            let pos = self.playhead_ms.get_untracked();
            if pos >= trim.end_ms.saturating_sub(25) || pos < trim.start_ms {
                self.playhead_ms.set(trim.start_ms);
            }
        }
        self.playing.set(next);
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
        self.playhead_ms.set(next);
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
                self.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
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
        self.playhead_ms.set(0);
        if changed && self.format.get_untracked() == RecordingFormat::Gif {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
        }
    }

    fn finalize_save_prebaked_gif(&self, gif_path: PathBuf, dest: PathBuf) {
        if std::fs::rename(&gif_path, &dest).is_ok() {
            tracing::info!(path = %dest.display(), "saved prebaked GIF to disk");
            self.temp_files.retain(&gif_path);
            self.saved_output_path.set(Some(dest));
            self.bridge.close_recording();
            return;
        }
        self.exporting.set(true);
        self.temp_files.retain(&gif_path);
        let gif_path_err = gif_path.clone();
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let dst_bg = dest.clone();
            let res = blocking(move || {
                std::fs::copy(&gif_path, &dst_bg)?;
                let _ = std::fs::remove_file(&gif_path);
                Ok::<_, std::io::Error>(())
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    tracing::info!(path = %dest.display(), "saved prebaked GIF across volumes");
                    ctrl.exporting.set(false);
                    ctrl.saved_output_path.set(Some(dest));
                    ctrl.bridge.close_recording();
                }
                Ok(Err(err)) => {
                    ctrl.exporting.set(false);
                    ctrl.temp_files.unretain(&gif_path_err);
                    ctrl.status_note.set(Some(err.to_string()));
                }
                Err(err) => {
                    ctrl.exporting.set(false);
                    ctrl.temp_files.unretain(&gif_path_err);
                    ctrl.status_note.set(Some(err.to_string()));
                }
            }
        });
    }

    fn finalize_copy_file(&self, path: &Path) {
        let copy_res = if let Some(services) = self.bridge.services.as_ref() {
            services
                .clipboard
                .write_file_url(path)
                .map_err(|e| e.to_string())
        } else {
            self.bridge.copy_text(path.display().to_string());
            Ok(())
        };

        match copy_res {
            Ok(()) => {
                self.temp_files.retain(path);
                self.bridge.close_recording();
            }
            Err(err) => {
                self.status_note.set(Some(err));
            }
        }
    }

    fn save_to_path(&self, dest: PathBuf) {
        if self.exporting.get_untracked() {
            return;
        }
        if let Some(parent) = dest.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            self.status_note.set(Some(err.to_string()));
            return;
        }

        let format = self.format.get_untracked();
        let trim = self.trim.get_untracked();
        let total_ms = self.total_ms.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        if format == RecordingFormat::Gif {
            match self.prebaked_gif.get_untracked() {
                PrebakedGifState::Ready {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    path,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.finalize_save_prebaked_gif(path, dest);
                    return;
                }
                PrebakedGifState::Running {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.exporting.set(true);
                    self.pending_gif_action
                        .set(Some(PendingGifAction::Save(dest)));
                    return;
                }
                _ => {
                    self.exporting.set(true);
                    self.start_prebake_gif();
                    self.pending_gif_action
                        .set(Some(PendingGifAction::Save(dest)));
                    return;
                }
            }
        }

        // MP4 save path
        if !trim.is_trimmed(total_ms) {
            if std::fs::rename(&self.temp_path, &dest).is_ok() {
                self.temp_files.retain(&self.temp_path);
                self.saved_output_path.set(Some(dest));
                self.bridge.close_recording();
                return;
            }
            self.exporting.set(true);
            self.temp_files.retain(&self.temp_path);
            let src = self.temp_path.clone();
            let ctrl = self.clone();
            self.spawn_in_window(async move {
                let dst_bg = dest.clone();
                let res = blocking(move || {
                    std::fs::copy(&src, &dst_bg)?;
                    let _ = std::fs::remove_file(&src);
                    Ok::<_, std::io::Error>(())
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        ctrl.exporting.set(false);
                        ctrl.saved_output_path.set(Some(dest));
                        ctrl.bridge.close_recording();
                    }
                    Ok(Err(err)) => {
                        ctrl.exporting.set(false);
                        ctrl.temp_files.unretain(&ctrl.temp_path);
                        ctrl.status_note.set(Some(err.to_string()));
                    }
                    Err(err) => {
                        ctrl.exporting.set(false);
                        ctrl.temp_files.unretain(&ctrl.temp_path);
                        ctrl.status_note.set(Some(err.to_string()));
                    }
                }
            });
            return;
        }

        // Trimmed MP4 save path
        self.exporting.set(true);
        let lang = resolve_language(self.bridge.settings.get_untracked().language);
        self.status_note
            .set(Some(strings(lang).rec_trimming.to_string()));
        let src = self.temp_path.clone();
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let dst_bg = dest.clone();
            let res = blocking(move || {
                trim_recording(
                    &src,
                    &dst_bg,
                    RecordingFormat::Mp4,
                    trim.start_ms,
                    trim.end_ms,
                )
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    ctrl.exporting.set(false);
                    ctrl.saved_output_path.set(Some(dest));
                    ctrl.bridge.close_recording();
                }
                Ok(Err(err)) => {
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err.to_string()));
                }
                Err(err) => {
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err.to_string()));
                }
            }
        });
    }

    fn save_to_default_dir(&self) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let format = self.format.get_untracked();
        let dir = self.bridge.shared_settings.save_directory();
        let dest = dir.join(default_recording_filename(format, ts));
        self.save_to_path(dest);
    }

    fn save_as_dialog(&self) {
        if self.exporting.get_untracked() {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let format = self.format.get_untracked();
        let default_name = default_recording_filename(format, ts);
        let filter_name = format.label();
        let ext = format.extension();
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            match ctrl
                .bridge
                .prompt_save_file(&default_name, filter_name, &[ext])
                .await
            {
                Ok(Some(dest)) => ctrl.save_to_path(dest),
                Ok(None) => {}
                Err(err) => ctrl.status_note.set(Some(err)),
            }
        });
    }

    fn copy_to_clipboard(&self) {
        if self.exporting.get_untracked() {
            return;
        }
        let format = self.format.get_untracked();
        let trim = self.trim.get_untracked();
        let total_ms = self.total_ms.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        if format == RecordingFormat::Gif {
            match self.prebaked_gif.get_untracked() {
                PrebakedGifState::Ready {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    path,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.finalize_copy_file(&path);
                    return;
                }
                PrebakedGifState::Running {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.exporting.set(true);
                    self.pending_gif_action.set(Some(PendingGifAction::Copy));
                    return;
                }
                _ => {
                    self.exporting.set(true);
                    self.start_prebake_gif();
                    self.pending_gif_action.set(Some(PendingGifAction::Copy));
                    return;
                }
            }
        }

        if !trim.is_trimmed(total_ms) {
            self.finalize_copy_file(&self.temp_path);
            return;
        }

        self.exporting.set(true);
        let lang = resolve_language(self.bridge.settings.get_untracked().language);
        self.status_note
            .set(Some(strings(lang).rec_trimming.to_string()));
        let src = self.temp_path.clone();
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trimmed_path = std::env::temp_dir().join(format!("captr-trimmed-{ts}.mp4"));
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let trimmed_bg = trimmed_path.clone();
            let res = blocking(move || {
                trim_recording(
                    &src,
                    &trimmed_bg,
                    RecordingFormat::Mp4,
                    trim.start_ms,
                    trim.end_ms,
                )
            })
            .await;
            match res {
                Ok(Ok(())) => {
                    ctrl.exporting.set(false);
                    if !ctrl.alive.load(Ordering::Acquire) {
                        let _ = std::fs::remove_file(&trimmed_path);
                        return;
                    }
                    ctrl.temp_files.track(trimmed_path.clone());
                    ctrl.finalize_copy_file(&trimmed_path);
                }
                Ok(Err(err)) => {
                    let _ = std::fs::remove_file(&trimmed_path);
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err.to_string()));
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&trimmed_path);
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err.to_string()));
                }
            }
        });
    }

    fn current_preview_file(&self) -> PathBuf {
        if let Some(saved) = self.saved_output_path.get_untracked() {
            return saved;
        }
        let current_trim = self.trim.get_untracked();
        if self.format.get_untracked() == RecordingFormat::Gif
            && let PrebakedGifState::Ready { path, range, .. } = self.prebaked_gif.get_untracked()
            && range == current_trim
        {
            return path;
        }
        self.temp_path.clone()
    }

    fn open_in_player(&self) {
        let target = self.current_preview_file();
        if open_file_in_default_app(&target).is_err() {
            let path_fallback = target.clone();
            self.spawn_in_window(async move {
                let _ = open_path(path_fallback).await;
            });
        }
    }

    fn reveal_in_finder(&self) {
        let target = self.current_preview_file();
        self.spawn_in_window(async move {
            let _ = reveal_path(target).await;
        });
    }

    fn discard_and_close(&self) {
        self.cancel_and_cleanup_prebaked_gif();
        self.temp_files.discard_all();
        self.bridge.close_recording();
    }
}

fn preview_loaded_content(rec: CompletedRecording, bridge: AppBridge) -> AnyElement {
    let mp4_size_bytes = std::fs::metadata(&rec.temp_path).map_or(0, |m| m.len());
    let fallback_ms = (rec.duration_secs.max(1) * 1_000).max(200);

    let total_ms = signal(fallback_ms);
    let trim = signal(TrimRange::full(fallback_ms));
    let playhead_ms = signal(0u64);
    let playing = signal(true);
    let decoding = signal(true);
    let exporting = signal(false);
    let status_note: Signal<Option<String>> = signal(None);
    let format = signal(rec.format);
    let gif_fps = signal(15u32);
    let gif_quality = signal(GifQualityPreset::default());
    let prebaked_gif = signal(PrebakedGifState::Idle);
    let pending_gif_action: Signal<Option<PendingGifAction>> = signal(None);
    let saved_output_path: Signal<Option<PathBuf>> = signal(None);

    let alive = Arc::new(AtomicBool::new(true));
    let temp_files = TempFileRegistry::default();
    temp_files.track(rec.temp_path.clone());
    let prebake_seq = Arc::new(AtomicU64::new(0));
    let prebake_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));

    let ctrl = PreviewController {
        owner: nsh_core::prelude::Owner::current(),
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
        decoding,
        exporting,
        status_note,
        prebaked_gif,
        pending_gif_action,
        prebake_seq,
        prebake_cancel,
        alive: Arc::clone(&alive),
        temp_files,
        saved_output_path,
    };

    // Decoded preview frames streamed from `captr_platform::load_recording_preview_stream`.
    let frames: Signal<Vec<DecodedPreviewFrame>> = signal(Vec::new());
    let frame_timestamps: Signal<Vec<u64>> = signal(Vec::new());
    let incoming_frames: Arc<Mutex<Vec<DecodedPreviewFrame>>> = Arc::new(Mutex::new(Vec::new()));

    {
        let path_bg = rec.temp_path.clone();
        let alive_bg = Arc::clone(&alive);
        let queue_bg = Arc::clone(&incoming_frames);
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

            decoding.set(false);
            if let Ok(Ok(media_ms)) = res
                && media_ms > 200
            {
                let old_total = total_ms.get_untracked();
                let prev_trim = trim.get_untracked();
                total_ms.set(media_ms);
                if !prev_trim.is_trimmed(old_total) {
                    trim.set(TrimRange::full(media_ms));
                } else {
                    trim.update(|t| {
                        t.end_ms = t.end_ms.min(media_ms);
                        t.start_ms = t.start_ms.min(t.end_ms);
                    });
                }
                if trim.get_untracked() != prev_trim
                    && !ctrl_decode.exporting.get_untracked()
                    && ctrl_decode.format.get_untracked() == RecordingFormat::Gif
                {
                    ctrl_decode.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
                }
            }
        });
    }

    // Speculative GIF prebake if initially in GIF mode.
    if rec.format == RecordingFormat::Gif {
        ctrl.schedule_speculative_prebake(PREBAKE_INITIAL_DELAY);
    }

    // Drag & layout state for the interactive timeline trim scrubber.
    let track_width = signal(480.0_f32);
    let drag_target: Signal<Option<TrimDragTarget>> = signal(None);
    let drag_initial_trim: Signal<Option<TrimRange>> = signal(None);

    // 30Hz playback & streamed-frame ingestion loop.
    let last_tick = Arc::new(Mutex::new(Instant::now()));
    let queue_for_tick = Arc::clone(&incoming_frames);
    let tick_task = set_interval(Duration::from_millis(33), move || {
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

        if playing.get_untracked() && drag_target.get_untracked().is_none() {
            let cur_trim = trim.get_untracked();
            if cur_trim.duration_ms() > 0 {
                let next = playhead_ms.get_untracked().saturating_add(dt_ms);
                if next >= cur_trim.end_ms || next < cur_trim.start_ms {
                    playhead_ms.set(cur_trim.start_ms);
                } else {
                    playhead_ms.set(next);
                }
            }
        }
    });

    // Cleanup timers, in-flight transcodes, and temp files on unmount.
    let ctrl_cleanup = ctrl.clone();
    cleanup(move || {
        tick_task.cancel();
        ctrl_cleanup.alive.store(false, Ordering::SeqCst);
        ctrl_cleanup.cancel_and_cleanup_prebaked_gif();
        ctrl_cleanup.temp_files.cleanup_all();
    });

    // Window-scoped keyboard shortcuts matching the previous Preview modal.
    {
        let c = ctrl.clone();
        on_key("escape", move |_| c.discard_and_close());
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

    let settings_sig = bridge.settings;

    // 1. Header: Format switcher (MP4 / GIF), metadata badge, Open & Reveal buttons.
    let header = build_header(&ctrl, settings_sig);

    // 2. Optional GIF FPS & Quality strip when GIF format is active.
    let gif_options_bar = when(move || format.get() == RecordingFormat::Gif, {
        let c = ctrl.clone();
        move || build_gif_options_bar(&c)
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
        move || matches!(prebaked_gif.get(), PrebakedGifState::Running { .. }) || exporting.get(),
        {
            let b = bridge.clone();
            move || {
                let b_track = b.clone();
                let b_ind = b.clone();
                let pct_sig = move || match prebaked_gif.get() {
                    PrebakedGifState::Running { progress: p, .. } => (p * 100.0).clamp(0.0, 100.0),
                    _ => 50.0,
                };
                let is_indet =
                    move || !matches!(prebaked_gif.get(), PrebakedGifState::Running { .. });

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
    settings_sig: Signal<captr_core::settings::AppSettings>,
) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref;
    let format = ctrl.format;
    let trim = ctrl.trim;
    let total_ms = ctrl.total_ms;
    let prebaked_gif = ctrl.prebaked_gif;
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
                            RecordingFormat::Gif => match prebaked_gif.get() {
                                PrebakedGifState::Ready {
                                    file_size_bytes, ..
                                } => format!(
                                    "GIF · {dur_label} · {}",
                                    format_file_size(file_size_bytes)
                                ),
                                PrebakedGifState::Running { progress: p, .. } => {
                                    let pct = (p * 100.0).round().clamp(0.0, 99.0) as u32;
                                    format!("GIF · {dur_label} · {pct}%")
                                }
                                PrebakedGifState::Idle | PrebakedGifState::Failed(_) => {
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
                        .child(text("Reveal").text_xs().text_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                        })),
                )
                .child(
                    button()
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

fn build_gif_options_bar(ctrl: &PreviewController) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref;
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
        text("Quality").text_xs().text_color(move || {
            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
        }),
    );

    for preset in GifQualityPreset::all() {
        let c = ctrl.clone();
        quality_row = quality_row.child(
            button()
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
                .child(text(preset.label()).text_xs().text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_quality.get() == preset {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                })),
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

fn build_video_stage(
    ctrl: &PreviewController,
    frames: Signal<Vec<DecodedPreviewFrame>>,
    frame_timestamps: Signal<Vec<u64>>,
    settings_sig: Signal<captr_core::settings::AppSettings>,
) -> AnyElement {
    let playhead_ms = ctrl.playhead_ms;
    let decoding = ctrl.decoding;
    let c_click = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref;

    let has_frames = move || !frames.get().is_empty();

    let frame_view = when(has_frames, move || {
        image(move || {
            let list = frames.get();
            let ts = frame_timestamps.get();
            let pos = playhead_ms.get();
            if let Some(idx) = frame_index_for_time(&ts, pos)
                && let Some(frame) = list.get(idx)
            {
                return frame.src.clone();
            }
            if let Some(first) = list.first() {
                return first.src.clone();
            }
            ImageSrc::rgba(1, 1, vec![0, 0, 0, 0])
        })
        .size_full()
        .object_fit(ResizeMode::Contain)
    });

    let loading_placeholder = when(
        move || frames.get().is_empty(),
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

fn build_timeline_section(
    ctrl: &PreviewController,
    settings_sig: Signal<captr_core::settings::AppSettings>,
    track_width: Signal<f32>,
    drag_target: Signal<Option<TrimDragTarget>>,
    drag_initial_trim: Signal<Option<TrimRange>>,
) -> AnyElement {
    let playing = ctrl.playing;
    let playhead_ms = ctrl.playhead_ms;
    let trim = ctrl.trim;
    let total_ms = ctrl.total_ms;
    let exporting = ctrl.exporting;

    let c_play = ctrl.clone();
    let c_reset = ctrl.clone();
    let c_down = ctrl.clone();
    let c_move = ctrl.clone();
    let c_up = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref;

    let apply_ratio = move |ctrl_ref: &PreviewController, target: TrimDragTarget, rel: f32| {
        let tot = ctrl_ref.total_ms.get_untracked();
        let ms = ratio_to_ms(rel, tot);
        match target {
            TrimDragTarget::Start => {
                let prev = ctrl_ref.trim.get_untracked();
                let mut next = prev;
                next.set_start_ms(ms, tot);
                if next != prev {
                    ctrl_ref.trim.set(next);
                    if ctrl_ref.format.get_untracked() == RecordingFormat::Gif {
                        ctrl_ref.cancel_and_cleanup_prebaked_gif();
                    }
                }
                ctrl_ref.playhead_ms.set(next.start_ms);
            }
            TrimDragTarget::End => {
                let prev = ctrl_ref.trim.get_untracked();
                let mut next = prev;
                next.set_end_ms(ms, tot);
                if next != prev {
                    ctrl_ref.trim.set(next);
                    if ctrl_ref.format.get_untracked() == RecordingFormat::Gif {
                        ctrl_ref.cancel_and_cleanup_prebaked_gif();
                    }
                }
                ctrl_ref.playhead_ms.set(next.end_ms);
            }
            TrimDragTarget::Scrub => {
                let cur = ctrl_ref.trim.get_untracked();
                ctrl_ref.playhead_ms.set(cur.clamp_ms(ms));
            }
        }
    };

    let scrubber_track = view()
        .relative()
        .flex_1()
        .h(px(28.0))
        .rounded(px(6.0))
        .overflow_hidden()
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .cursor(Cursor::Pointer)
        .on_layout(move |bounds: &Bounds<Points>| {
            track_width.set(bounds.size.width.0.max(1.0));
        })
        .claim_touches(TouchClaim::on_start())
        .on_responder_grant(move |e: &ResponderEvent| {
            if c_down.exporting.get_untracked() {
                return;
            }
            let w = track_width.get_untracked().max(1.0);
            let rel = (e.location.x.0 / w).clamp(0.0, 1.0);
            let cur_trim = c_down.trim.get_untracked();
            let tot = c_down.total_ms.get_untracked().max(1) as f32;
            let start_rel = cur_trim.start_ms as f32 / tot;
            let end_rel = cur_trim.end_ms as f32 / tot;
            let dist_start = (rel - start_rel).abs() * w;
            let dist_end = (rel - end_rel).abs() * w;

            let target = if dist_start <= 12.0 && dist_start <= dist_end {
                TrimDragTarget::Start
            } else if dist_end <= 12.0 {
                TrimDragTarget::End
            } else {
                TrimDragTarget::Scrub
            };

            drag_target.set(Some(target));
            if matches!(target, TrimDragTarget::Start | TrimDragTarget::End) {
                drag_initial_trim.set(Some(cur_trim));
                c_down.playing.set(false);
            }
            apply_ratio(&c_down, target, rel);
        })
        .on_responder_move(move |e: &ResponderEvent| {
            if c_move.exporting.get_untracked() {
                drag_target.set(None);
                drag_initial_trim.set(None);
                return;
            }
            if let Some(target) = drag_target.get_untracked() {
                let w = track_width.get_untracked().max(1.0);
                let rel = (e.location.x.0 / w).clamp(0.0, 1.0);
                apply_ratio(&c_move, target, rel);
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            let prev = drag_target.get_untracked();
            let init = drag_initial_trim.get_untracked();
            drag_target.set(None);
            drag_initial_trim.set(None);
            if !c_up.exporting.get_untracked()
                && matches!(prev, Some(TrimDragTarget::Start | TrimDragTarget::End))
                && init != Some(c_up.trim.get_untracked())
                && c_up.format.get_untracked() == RecordingFormat::Gif
            {
                c_up.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            drag_target.set(None);
            drag_initial_trim.set(None);
        })
        // Active trim range highlight
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    relative(trim.get().start_ms as f32 / tot)
                })
                .w(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let t = trim.get();
                    relative((t.duration_ms() as f32 / tot).clamp(0.0, 1.0))
                })
                .bg(rgba(0x0A84FF38))
                .border_2()
                .border_color(rgba(0x0A84FFFF))
                .rounded(px(4.0))
                .pointer_events(PointerEvents::None),
        )
        // Left trim handle indicator
        .child(
            view()
                .absolute()
                .top(px(4.0))
                .bottom(px(4.0))
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (trim.get().start_ms as f32 / tot) * w;
                    px((x - 3.0).max(0.0))
                })
                .w(px(6.0))
                .rounded(px(3.0))
                .bg(rgba(0x0A84FFFF))
                .pointer_events(PointerEvents::None),
        )
        // Right trim handle indicator
        .child(
            view()
                .absolute()
                .top(px(4.0))
                .bottom(px(4.0))
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (trim.get().end_ms as f32 / tot) * w;
                    px((x - 3.0).clamp(0.0, (w - 6.0).max(0.0)))
                })
                .w(px(6.0))
                .rounded(px(3.0))
                .bg(rgba(0x0A84FFFF))
                .pointer_events(PointerEvents::None),
        )
        // Playhead needle
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (playhead_ms.get() as f32 / tot) * w;
                    px((x - 1.0).clamp(0.0, (w - 2.0).max(0.0)))
                })
                .w(px(2.0))
                .bg(rgba(0xFFFFFFFF))
                .pointer_events(PointerEvents::None),
        );

    view()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            view()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(
                    button()
                        .on_press(move || c_play.toggle_play())
                        .px(px(10.0))
                        .py(px(5.0))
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
                                let t = strings(lang);
                                if playing.get() {
                                    t.rec_pause
                                } else {
                                    t.rec_play
                                }
                            })
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(scrubber_track),
        )
        .child(
            // Time & trim readout row
            view()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(move || {
                        let pos = format_trim_time_ms(playhead_ms.get());
                        let t = trim.get();
                        let start = format_trim_time_ms(t.start_ms);
                        let end = format_trim_time_ms(t.end_ms);
                        let span = format_trim_time_ms(t.duration_ms());
                        format!("{pos}  ·  {start} – {end} ({span})")
                    })
                    .text_xs()
                    .text_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                    }),
                )
                .child(when(
                    move || trim.get().is_trimmed(total_ms.get()),
                    move || {
                        let cr = c_reset.clone();
                        button()
                            .disabled(exporting)
                            .on_press(move || cr.reset_trim())
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).bg_subtle,
                                )
                            })
                            .border_1()
                            .border_color(move || {
                                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                            })
                            .child(
                                text(move || {
                                    let lang = resolve_language(settings_sig.get().language);
                                    strings(lang).rec_trim_reset
                                })
                                .text_xs()
                                .text_color(move || {
                                    SurfaceTheme::hsla(
                                        SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                    )
                                }),
                            )
                    },
                )),
        )
        .into_element()
}

fn build_footer(
    ctrl: &PreviewController,
    settings_sig: Signal<captr_core::settings::AppSettings>,
) -> AnyElement {
    let exporting = ctrl.exporting;
    let status_note = ctrl.status_note;

    let c_discard = ctrl.clone();
    let c_copy = ctrl.clone();
    let c_save_as = ctrl.clone();
    let c_save = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref;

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
        .child(
            button()
                .on_press(move || c_discard.discard_and_close())
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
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
                ),
        )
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
                        .child(text("Save As… (⇧⌘S)").text_xs().text_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                        })),
                )
                .child(
                    button()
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

    #[test]
    fn file_size_formatting_covers_bytes_kb_and_mb() {
        assert_eq!(format_file_size(512), "512 B");
        assert_eq!(format_file_size(2_048), "2 KB");
        assert_eq!(format_file_size(3 * 1024 * 1024), "3.0 MB");
    }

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
    fn ratio_to_ms_clamps_to_bounds() {
        assert_eq!(ratio_to_ms(-0.5, 10_000), 0);
        assert_eq!(ratio_to_ms(0.5, 10_000), 5_000);
        assert_eq!(ratio_to_ms(1.5, 10_000), 10_000);
    }

    #[test]
    fn gif_quality_presets_have_ordered_widths() {
        assert!(GifQualityPreset::Compact.max_width() < GifQualityPreset::Standard.max_width());
        assert!(GifQualityPreset::Standard.max_width() < GifQualityPreset::High.max_width());
    }

    #[test]
    fn temp_file_registry_retains_trimmed_copy_and_cleans_original() {
        let dir = std::env::temp_dir().join(format!("captr-test-reg-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let original = dir.join("orig.mp4");
        let trimmed = dir.join("trimmed.mp4");
        let _ = std::fs::write(&original, b"orig");
        let _ = std::fs::write(&trimmed, b"trim");

        let reg = TempFileRegistry::default();
        reg.track(original.clone());
        reg.track(trimmed.clone());
        reg.retain(&trimmed);
        reg.cleanup_all();

        assert!(
            !original.exists(),
            "unretained original temp MP4 should be deleted"
        );
        assert!(
            trimmed.exists(),
            "retained trimmed copy should remain for clipboard"
        );
        let _ = std::fs::remove_file(&trimmed);
        let _ = std::fs::remove_dir(&dir);
    }
}
