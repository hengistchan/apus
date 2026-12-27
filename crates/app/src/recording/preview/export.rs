//! On-demand GIF export pipeline, MP4/GIF trimming & export, clipboard copy,
//! file dialogs, and temp-file ownership tracking for the Preview modal.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apus_core::capture::{RecentCapture, RecentCaptureKind};
use apus_core::recording::{RecordingFormat, TrimRange, default_recording_filename};
use apus_platform::{
    GifExportOptions, PlatformError, export_mp4_to_gif, open_file_in_default_app,
    trim_recording_with_gif_options,
};
use nsh_core::prelude::{blocking, open_path, reveal_path, timer};

use super::{GifQualityPreset, PreviewController};
use crate::i18n::strings;

#[derive(Debug, Clone, PartialEq)]
pub(super) enum GifExportState {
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

/// Builds [`GifExportOptions`] from the active preview trim range, selected
/// GIF frame rate, quality max width, and originating display scale factor.
#[must_use]
pub(super) fn build_gif_export_options(
    range: TrimRange,
    fps: u32,
    max_width: u32,
    scale_factor: f64,
) -> GifExportOptions {
    GifExportOptions {
        start_ms: range.start_ms,
        end_ms: range.end_ms,
        fps,
        max_width,
        scale_factor: scale_factor.max(1.0),
    }
}

/// Engine-thread snapshot of preview share state for background Open/Reveal.
#[derive(Clone)]
struct PreviewShareSnapshot {
    temp_path: PathBuf,
    scale_factor: f64,
    target: PreviewShareTarget,
    trim: TrimRange,
    fps: u32,
    max_width: u32,
    expected_gif_seq: u64,
    share_seq: u64,
}

/// File chosen for Open / Reveal in Finder from the Preview modal.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewShareTarget {
    Saved(PathBuf),
    ReadyGif(PathBuf),
    OriginalMp4,
    ExportTrimmedMp4,
    ExportGif,
}

/// Decides which file Open / Reveal should present for the current preview.
#[must_use]
fn plan_preview_share_target(
    format: RecordingFormat,
    trim: TrimRange,
    total_ms: u64,
    ready_gif: Option<(PathBuf, TrimRange, u32, u32)>,
    fps: u32,
    max_width: u32,
    saved: Option<PathBuf>,
) -> PreviewShareTarget {
    if let Some(saved) = saved {
        return PreviewShareTarget::Saved(saved);
    }
    if format == RecordingFormat::Gif {
        if let Some((path, range, ready_fps, ready_width)) = ready_gif
            && range == trim
            && ready_fps == fps
            && ready_width == max_width
        {
            return PreviewShareTarget::ReadyGif(path);
        }
        return PreviewShareTarget::ExportGif;
    }
    if trim.is_trimmed(total_ms) {
        PreviewShareTarget::ExportTrimmedMp4
    } else {
        PreviewShareTarget::OriginalMp4
    }
}

/// Resolves the optional [`GifExportOptions`] forwarded to
/// [`trim_recording_with_gif_options`].
#[must_use]
fn resolve_forwarded_gif_options(
    format: RecordingFormat,
    gif_options: GifExportOptions,
) -> Option<GifExportOptions> {
    (format == RecordingFormat::Gif).then_some(gif_options)
}

static TRIM_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
static SHARE_TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Unique Open/Reveal temp-file sequence that does not cancel GIF exports.
#[must_use]
fn next_preview_share_seq() -> u64 {
    SHARE_TEMP_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// Cancelled GIF exports must clear Save/Copy wait state while Preview is open.
#[must_use]
fn cancelled_gif_export_should_reset_ui(alive: bool) -> bool {
    alive
}

/// Guards against a background Open/Reveal GIF export clobbering `gif_export_state`
/// after the user changed preview parameters, started another export, or closed.
#[allow(clippy::too_many_arguments)]
#[must_use]
fn should_publish_share_gif_ready(
    alive: bool,
    cancelled: bool,
    current_format: RecordingFormat,
    current_trim: TrimRange,
    current_fps: u32,
    current_max_width: u32,
    current_gif_seq: u64,
    current_state: &GifExportState,
    snapshot_trim: TrimRange,
    snapshot_fps: u32,
    snapshot_max_width: u32,
    expected_gif_seq: u64,
) -> bool {
    alive
        && !cancelled
        && current_format == RecordingFormat::Gif
        && current_trim == snapshot_trim
        && current_fps == snapshot_fps
        && current_max_width == snapshot_max_width
        && current_gif_seq == expected_gif_seq
        && !matches!(current_state, GifExportState::Running { .. })
}

#[must_use]
fn trimmed_temp_path(ts: u64) -> PathBuf {
    let pid = std::process::id();
    let seq = TRIM_TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("apus-trimmed-{pid}-{ts}-{seq}.mp4"))
}

/// Trims a recorded file via [`trim_recording_with_gif_options`].
///
/// Production export flows currently pass [`RecordingFormat::Mp4`] here
/// (because GIF export runs through [`export_mp4_to_gif`]); the
/// [`RecordingFormat::Gif`] branch is intentionally preserved so direct callers
/// and tests forward GIF FPS, `max_width`, and `scale_factor` consistently.
pub(super) fn trim_recording_with_options(
    src: &Path,
    dst: &Path,
    format: RecordingFormat,
    range: TrimRange,
    gif_options: GifExportOptions,
) -> Result<(), PlatformError> {
    trim_recording_with_gif_options(
        src,
        dst,
        format,
        range.start_ms,
        range.end_ms,
        resolve_forwarded_gif_options(format, gif_options),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RecordingSaveTarget {
    /// Explicit path picked via OS Save As dialog (user confirmed replacing).
    Chosen(PathBuf),
    /// Automatic save in `dir` keeping a [`crate::bridge::SavePathReservation`]
    /// alive across async export/trim/copy and retrying on external collisions.
    Reserved {
        reservation: Arc<crate::bridge::SavePathReservation>,
        dir: PathBuf,
        filename: String,
        ext: &'static str,
    },
}

impl RecordingSaveTarget {
    fn ensure_parent_dir(&self) -> Result<(), std::io::Error> {
        match self {
            Self::Chosen(dest) => {
                if let Some(parent) = dest.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(())
            }
            Self::Reserved { dir, .. } => std::fs::create_dir_all(dir),
        }
    }
}

fn publish_recording_file(src: &Path, target: RecordingSaveTarget) -> Result<PathBuf, String> {
    match target {
        RecordingSaveTarget::Chosen(dest) => crate::bridge::publish_file_chosen(src, &dest),
        RecordingSaveTarget::Reserved {
            reservation,
            dir,
            filename,
            ext,
        } => crate::bridge::publish_file_no_overwrite(src, &dir, &filename, ext, Some(reservation)),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum PendingGifAction {
    Save(RecordingSaveTarget),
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

/// Tracks temporary recording/export files owned by a Preview session so
/// retaining one file (e.g. a trimmed MP4 copied to the clipboard) never leaks
/// sibling temp files (such as the untrimmed original recording).
#[derive(Clone, Default)]
pub(super) struct TempFileRegistry {
    inner: Arc<Mutex<TempFileRegistryInner>>,
}

#[derive(Default)]
struct TempFileRegistryInner {
    owned: Vec<PathBuf>,
    retained: HashSet<PathBuf>,
}

impl TempFileRegistry {
    pub(super) fn track(&self, path: PathBuf) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.owned.contains(&path) {
            guard.owned.push(path);
        }
    }

    pub(super) fn retain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.insert(path.to_path_buf());
    }

    pub(super) fn unretain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.remove(path);
    }

    pub(super) fn remove_unretained(&self, path: &Path) {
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

    pub(super) fn cleanup_all(&self) {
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

    pub(super) fn discard_all(&self) {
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

impl PreviewController {
    pub(super) fn cancel_gif_export_background_only(&self) {
        self.gif_export_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut slot) = self.gif_export_cancel.lock()
            && let Some(flag) = slot.take()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn cancel_share_gif_exports(&self) {
        if let Ok(mut list) = self.share_export_cancels.lock() {
            for flag in list.drain(..) {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub(super) fn cancel_and_cleanup_gif_export(&self) {
        self.cancel_gif_export_background_only();
        self.cancel_share_gif_exports();
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        self.pending_gif_action.set(None);
        let prev = self.gif_export_state.get_untracked();
        self.gif_export_state.set(GifExportState::Idle);
        if let GifExportState::Ready { path, .. } = prev {
            self.temp_files.remove_unretained(&path);
        }
    }

    pub(super) fn invalidate_gif_export(&self) {
        // On-demand GIF export defers encoding until Save or Copy so previewing
        // a recording never allocates Pass-1 palette memory speculatively, while
        // still clearing stale exports on trim/FPS/quality changes.
        self.cancel_and_cleanup_gif_export();
    }

    pub(super) fn start_gif_export(&self) {
        self.cancel_and_cleanup_gif_export();
        let seq = self.gif_export_seq.fetch_add(1, Ordering::SeqCst) + 1;
        let range = self.trim.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        let cancel = Arc::new(AtomicBool::new(false));
        if let Ok(mut slot) = self.gif_export_cancel.lock() {
            *slot = Some(Arc::clone(&cancel));
        }

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let pid = std::process::id();
        let dst = std::env::temp_dir().join(format!("apus-gif-export-{pid}-{ts}-{seq}.gif"));

        self.gif_export_state.set(GifExportState::Running {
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
        let opts = build_gif_export_options(range, fps, max_width, self.scale_factor);

        let ctrl_poll = self.clone();
        self.spawn_in_window(async move {
            while !done_for_poll.load(Ordering::Acquire) && ctrl_poll.alive.load(Ordering::Acquire)
            {
                timer(Duration::from_millis(80)).await;
                if !ctrl_poll.alive.load(Ordering::Acquire)
                    || ctrl_poll.gif_export_seq.load(Ordering::SeqCst) != seq
                {
                    break;
                }
                let p = progress_shared.lock().map(|g| *g).unwrap_or(0.0);
                ctrl_poll.gif_export_state.update(|state| {
                    if let GifExportState::Running {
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
                || ctrl.gif_export_seq.load(Ordering::SeqCst) != seq
            {
                let _ = std::fs::remove_file(&dst_bg);
                if cancelled_gif_export_should_reset_ui(ctrl.alive.load(Ordering::Acquire)) {
                    ctrl.exporting.set(false);
                    ctrl.pending_gif_action.set(None);
                    if matches!(
                        ctrl.gif_export_state.get_untracked(),
                        GifExportState::Running { seq: cur, .. } if cur == seq
                    ) {
                        ctrl.gif_export_state.set(GifExportState::Idle);
                    }
                }
                return;
            }

            match res {
                Ok(Ok(file_size_bytes)) => {
                    ctrl.temp_files.track(dst_bg.clone());
                    ctrl.gif_export_state.set(GifExportState::Ready {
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
                                ctrl.finalize_save_exported_gif(dst_bg, dest);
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
                    ctrl.gif_export_state.set(GifExportState::Failed(msg));
                }
                Err(join_err) => {
                    let _ = std::fs::remove_file(&dst_bg);
                    ctrl.exporting.set(false);
                    ctrl.pending_gif_action.set(None);
                    let msg = join_err.to_string();
                    ctrl.status_note.set(Some(msg.clone()));
                    ctrl.gif_export_state.set(GifExportState::Failed(msg));
                }
            }
        });
    }

    pub(super) fn set_export_format(&self, next: RecordingFormat) {
        if self.format.get_untracked() == next || self.exporting.get_untracked() {
            return;
        }
        self.format.set(next);
        self.status_note.set(None);
        match next {
            RecordingFormat::Mp4 => self.cancel_and_cleanup_gif_export(),
            RecordingFormat::Gif => self.invalidate_gif_export(),
        }
    }

    pub(super) fn set_gif_fps(&self, fps: u32) {
        if self.gif_fps.get_untracked() == fps || self.exporting.get_untracked() {
            return;
        }
        self.gif_fps.set(fps);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.invalidate_gif_export();
        }
    }

    pub(super) fn set_gif_quality(&self, quality: GifQualityPreset) {
        if self.gif_quality.get_untracked() == quality || self.exporting.get_untracked() {
            return;
        }
        self.gif_quality.set(quality);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.invalidate_gif_export();
        }
    }

    fn record_saved_recording(&self, path: &Path) {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.bridge.record_recent_capture(RecentCapture {
            path: path.to_string_lossy().into_owned(),
            kind: RecentCaptureKind::Recording,
            timestamp_unix_secs: ts,
            width: 0,
            height: 0,
        });
    }

    fn finalize_save_exported_gif(&self, gif_path: PathBuf, target: RecordingSaveTarget) {
        self.exporting.set(true);
        self.temp_files.retain(&gif_path);
        let gif_path_err = gif_path.clone();
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let res = blocking(move || publish_recording_file(&gif_path, target)).await;
            if !ctrl.alive.load(Ordering::Acquire) {
                return;
            }
            match res {
                Ok(Ok(saved_path)) => {
                    tracing::info!(path = %saved_path.display(), "saved exported GIF to disk");
                    ctrl.player.close();
                    ctrl.exporting.set(false);
                    ctrl.record_saved_recording(&saved_path);
                    ctrl.saved_output_path.set(Some(saved_path));
                    ctrl.bridge.close_recording();
                }
                Ok(Err(err)) => {
                    ctrl.exporting.set(false);
                    ctrl.temp_files.unretain(&gif_path_err);
                    ctrl.status_note.set(Some(err));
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
                self.player.close();
                self.temp_files.retain(path);
                self.bridge.close_recording();
            }
            Err(err) => {
                self.status_note.set(Some(err));
            }
        }
    }

    pub(super) fn save_to_target(&self, target: RecordingSaveTarget) {
        if self.exporting.get_untracked() {
            return;
        }
        if let Err(err) = target.ensure_parent_dir() {
            self.status_note.set(Some(err.to_string()));
            return;
        }

        let format = self.format.get_untracked();
        let trim = self.trim.get_untracked();
        let total_ms = self.total_ms.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        if format == RecordingFormat::Gif {
            match self.gif_export_state.get_untracked() {
                GifExportState::Ready {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    path,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.finalize_save_exported_gif(path, target);
                    return;
                }
                GifExportState::Running {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.exporting.set(true);
                    self.pending_gif_action
                        .set(Some(PendingGifAction::Save(target)));
                    return;
                }
                _ => {
                    self.exporting.set(true);
                    self.start_gif_export();
                    self.pending_gif_action
                        .set(Some(PendingGifAction::Save(target)));
                    return;
                }
            }
        }

        // MP4 save path
        if !trim.is_trimmed(total_ms) {
            self.exporting.set(true);
            self.temp_files.retain(&self.temp_path);
            let src = self.temp_path.clone();
            let ctrl = self.clone();
            self.spawn_in_window(async move {
                let res = blocking(move || publish_recording_file(&src, target)).await;
                if !ctrl.alive.load(Ordering::Acquire) {
                    return;
                }
                match res {
                    Ok(Ok(saved_path)) => {
                        ctrl.player.close();
                        ctrl.exporting.set(false);
                        ctrl.record_saved_recording(&saved_path);
                        ctrl.saved_output_path.set(Some(saved_path));
                        ctrl.bridge.close_recording();
                    }
                    Ok(Err(err)) => {
                        ctrl.exporting.set(false);
                        ctrl.temp_files.unretain(&ctrl.temp_path);
                        ctrl.status_note.set(Some(err));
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
        let lang = self.bridge.current_language();
        self.status_note
            .set(Some(strings(lang).rec_trimming.to_string()));
        let src = self.temp_path.clone();
        let gif_opts = build_gif_export_options(trim, fps, max_width, self.scale_factor);
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let res = blocking(move || match target {
                RecordingSaveTarget::Chosen(dest) => {
                    trim_recording_with_options(&src, &dest, RecordingFormat::Mp4, trim, gif_opts)
                        .map(|()| dest)
                        .map_err(|e| e.to_string())
                }
                RecordingSaveTarget::Reserved {
                    reservation,
                    dir,
                    filename,
                    ext,
                } => {
                    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
                    let stage =
                        crate::bridge::next_staging_temp_path(&dir, ".apus-trim-stage", ext);
                    let trim_res = trim_recording_with_options(
                        &src,
                        &stage,
                        RecordingFormat::Mp4,
                        trim,
                        gif_opts,
                    );
                    if let Err(err) = trim_res {
                        let _ = std::fs::remove_file(&stage);
                        return Err(err.to_string());
                    }
                    let pub_res = crate::bridge::publish_file_no_overwrite(
                        &stage,
                        &dir,
                        &filename,
                        ext,
                        Some(reservation),
                    );
                    if pub_res.is_err() {
                        let _ = std::fs::remove_file(&stage);
                    }
                    pub_res
                }
            })
            .await;
            if !ctrl.alive.load(Ordering::Acquire) {
                return;
            }
            match res {
                Ok(Ok(saved_path)) => {
                    ctrl.player.close();
                    ctrl.exporting.set(false);
                    ctrl.record_saved_recording(&saved_path);
                    ctrl.saved_output_path.set(Some(saved_path));
                    ctrl.bridge.close_recording();
                }
                Ok(Err(err)) => {
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err));
                }
                Err(err) => {
                    ctrl.exporting.set(false);
                    ctrl.status_note.set(Some(err.to_string()));
                }
            }
        });
    }

    pub(super) fn save_to_default_dir(&self) {
        if self.exporting.get_untracked() {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let format = self.format.get_untracked();
        let dir = self.bridge.shared_settings.save_directory();
        let filename = default_recording_filename(format, ts);
        let ext = format.extension();
        let reservation = Arc::new(crate::bridge::reserve_unique_path(&dir, &filename, ext));
        self.save_to_target(RecordingSaveTarget::Reserved {
            reservation,
            dir,
            filename,
            ext,
        });
    }

    pub(super) fn save_as_dialog(&self) {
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
            let prompt_res = ctrl
                .bridge
                .prompt_save_file(&default_name, filter_name, &[ext])
                .await;
            if !ctrl.alive.load(Ordering::Acquire) {
                return;
            }
            match prompt_res {
                Ok(Some(dest)) => ctrl.save_to_target(RecordingSaveTarget::Chosen(dest)),
                Ok(None) => {}
                Err(err) => ctrl.status_note.set(Some(err)),
            }
        });
    }

    pub(super) fn copy_to_clipboard(&self) {
        if self.exporting.get_untracked() {
            return;
        }
        let format = self.format.get_untracked();
        let trim = self.trim.get_untracked();
        let total_ms = self.total_ms.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();

        if format == RecordingFormat::Gif {
            match self.gif_export_state.get_untracked() {
                GifExportState::Ready {
                    range,
                    fps: p_fps,
                    max_width: p_w,
                    path,
                    ..
                } if range == trim && p_fps == fps && p_w == max_width => {
                    self.finalize_copy_file(&path);
                    return;
                }
                GifExportState::Running {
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
                    self.start_gif_export();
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
        let lang = self.bridge.current_language();
        self.status_note
            .set(Some(strings(lang).rec_trimming.to_string()));
        let src = self.temp_path.clone();
        let gif_opts = build_gif_export_options(trim, fps, max_width, self.scale_factor);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trimmed_path = trimmed_temp_path(ts);
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let trimmed_bg = trimmed_path.clone();
            let res = blocking(move || {
                trim_recording_with_options(&src, &trimmed_bg, RecordingFormat::Mp4, trim, gif_opts)
            })
            .await;
            if !ctrl.alive.load(Ordering::Acquire) {
                let _ = std::fs::remove_file(&trimmed_path);
                return;
            }
            match res {
                Ok(Ok(())) => {
                    ctrl.exporting.set(false);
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

    fn snapshot_preview_share(&self) -> PreviewShareSnapshot {
        let trim = self.trim.get_untracked();
        let fps = self.gif_fps.get_untracked();
        let max_width = self.gif_quality.get_untracked().max_width();
        let ready_gif = match self.gif_export_state.get_untracked() {
            GifExportState::Ready {
                path,
                range,
                fps: ready_fps,
                max_width: ready_width,
                ..
            } => Some((path, range, ready_fps, ready_width)),
            _ => None,
        };
        PreviewShareSnapshot {
            temp_path: self.temp_path.clone(),
            scale_factor: self.scale_factor,
            target: plan_preview_share_target(
                self.format.get_untracked(),
                trim,
                self.total_ms.get_untracked(),
                ready_gif,
                fps,
                max_width,
                self.saved_output_path.get_untracked(),
            ),
            trim,
            fps,
            max_width,
            expected_gif_seq: self.gif_export_seq.load(Ordering::SeqCst),
            share_seq: next_preview_share_seq(),
        }
    }

    fn export_trimmed_preview_file(
        snapshot: &PreviewShareSnapshot,
        cancel: &AtomicBool,
    ) -> Result<(PathBuf, Option<(u64, PathBuf)>), String> {
        match &snapshot.target {
            PreviewShareTarget::Saved(path) | PreviewShareTarget::ReadyGif(path) => {
                Ok((path.clone(), None))
            }
            PreviewShareTarget::OriginalMp4 => Ok((snapshot.temp_path.clone(), None)),
            PreviewShareTarget::ExportTrimmedMp4 => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let trimmed_path = trimmed_temp_path(ts);
                let gif_opts = build_gif_export_options(
                    snapshot.trim,
                    snapshot.fps,
                    snapshot.max_width,
                    snapshot.scale_factor,
                );
                trim_recording_with_options(
                    &snapshot.temp_path,
                    &trimmed_path,
                    RecordingFormat::Mp4,
                    snapshot.trim,
                    gif_opts,
                )
                .map_err(|err| err.to_string())?;
                Ok((trimmed_path, None))
            }
            PreviewShareTarget::ExportGif => {
                let ts = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let pid = std::process::id();
                let dst = std::env::temp_dir().join(format!(
                    "apus-gif-share-{pid}-{ts}-{}.gif",
                    snapshot.share_seq
                ));
                let opts = build_gif_export_options(
                    snapshot.trim,
                    snapshot.fps,
                    snapshot.max_width,
                    snapshot.scale_factor,
                );
                export_mp4_to_gif(&snapshot.temp_path, &dst, opts, cancel, |_| {})
                    .map_err(|err| err.to_string())?;
                let size = std::fs::metadata(&dst).map_or(0, |m| m.len());
                Ok((dst.clone(), Some((size, dst))))
            }
        }
    }

    fn share_preview_file(&self, reveal: bool) {
        let snapshot = self.snapshot_preview_share();
        let cancel = Arc::new(AtomicBool::new(false));
        if matches!(snapshot.target, PreviewShareTarget::ExportGif)
            && let Ok(mut list) = self.share_export_cancels.lock()
        {
            list.push(Arc::clone(&cancel));
        }
        let ctrl = self.clone();
        self.spawn_in_window(async move {
            let exported = blocking({
                let snapshot = snapshot.clone();
                let cancel = Arc::clone(&cancel);
                move || Self::export_trimmed_preview_file(&snapshot, &cancel)
            })
            .await;
            if let Ok(mut list) = ctrl.share_export_cancels.lock() {
                list.retain(|entry| !Arc::ptr_eq(entry, &cancel));
            }
            let was_cancelled = cancel.load(Ordering::Acquire);
            if was_cancelled || !ctrl.alive.load(Ordering::Acquire) {
                if let Ok(Ok((target, gif_ready))) = exported {
                    if matches!(
                        snapshot.target,
                        PreviewShareTarget::ExportTrimmedMp4 | PreviewShareTarget::ExportGif
                    ) {
                        let _ = std::fs::remove_file(&target);
                    }
                    if let Some((_, path)) = gif_ready {
                        let _ = std::fs::remove_file(path);
                    }
                }
                return;
            }
            match exported {
                Ok(Ok((target, gif_ready))) => {
                    if let PreviewShareTarget::ExportTrimmedMp4 = snapshot.target {
                        ctrl.temp_files.track(target.clone());
                    }
                    if let Some((file_size_bytes, path)) = gif_ready {
                        ctrl.temp_files.track(path.clone());
                        let current_state = ctrl.gif_export_state.get_untracked();
                        if should_publish_share_gif_ready(
                            ctrl.alive.load(Ordering::Acquire),
                            was_cancelled,
                            ctrl.format.get_untracked(),
                            ctrl.trim.get_untracked(),
                            ctrl.gif_fps.get_untracked(),
                            ctrl.gif_quality.get_untracked().max_width(),
                            ctrl.gif_export_seq.load(Ordering::SeqCst),
                            &current_state,
                            snapshot.trim,
                            snapshot.fps,
                            snapshot.max_width,
                            snapshot.expected_gif_seq,
                        ) {
                            ctrl.gif_export_state.set(GifExportState::Ready {
                                range: snapshot.trim,
                                fps: snapshot.fps,
                                max_width: snapshot.max_width,
                                path,
                                file_size_bytes,
                            });
                        }
                    }
                    if reveal {
                        let _ = reveal_path(target).await;
                    } else if open_path(target.clone()).await.is_err() {
                        let _ = open_file_in_default_app(&target);
                    }
                }
                Ok(Err(err)) => {
                    ctrl.status_note.set(Some(err));
                }
                Err(err) => {
                    ctrl.status_note.set(Some(err.to_string()));
                }
            }
        });
    }

    pub(super) fn open_in_player(&self) {
        self.share_preview_file(false);
    }

    pub(super) fn reveal_in_finder(&self) {
        self.share_preview_file(true);
    }

    pub(super) fn request_discard_confirm(&self) {
        if self.discard_confirm.get_untracked() {
            self.confirm_discard();
            return;
        }
        self.discard_confirm.set(true);
    }

    /// Handles the preview window close button / close shortcut.
    ///
    /// Unsaved recordings stay open and ask for confirmation. A recording
    /// that was already saved closes immediately.
    pub(super) fn request_preview_close(&self) {
        if self.saved_output_path.get_untracked().is_some() {
            self.player.close();
            self.cancel_and_cleanup_gif_export();
            self.alive.store(false, Ordering::SeqCst);
            self.bridge.close_recording();
            return;
        }
        self.request_discard_confirm();
    }

    pub(super) fn cancel_discard_confirm(&self) {
        self.discard_confirm.set(false);
    }

    pub(super) fn confirm_discard(&self) {
        self.discard_confirm.set(false);
        self.player.close();
        self.cancel_and_cleanup_gif_export();
        self.alive.store(false, Ordering::SeqCst);
        self.temp_files.discard_all();
        self.bridge.close_recording();
    }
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
    fn temp_file_registry_retains_trimmed_copy_and_cleans_original() {
        let dir = std::env::temp_dir().join(format!("apus-test-reg-{}", std::process::id()));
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

    #[test]
    fn gif_export_options_preserve_user_fps_width_scale_and_range() {
        let range = TrimRange {
            start_ms: 500,
            end_ms: 3_250,
        };
        let opts = build_gif_export_options(range, 24, 1_280, 1.5);
        assert_eq!(opts.start_ms, 500);
        assert_eq!(opts.end_ms, 3_250);
        assert_eq!(opts.fps, 24);
        assert_eq!(opts.max_width, 1_280);
        assert!((opts.scale_factor - 1.5).abs() < f64::EPSILON);

        let clamped = build_gif_export_options(range, 10, 2_560, 0.5);
        assert!((clamped.scale_factor - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn trim_options_forwarding_sends_gif_options_only_for_gif_format() {
        let range = TrimRange {
            start_ms: 200,
            end_ms: 1_800,
        };
        let opts = build_gif_export_options(range, 24, 1_280, 1.0);
        assert!(resolve_forwarded_gif_options(RecordingFormat::Mp4, opts).is_none());
        let forwarded = resolve_forwarded_gif_options(RecordingFormat::Gif, opts);
        assert_eq!(forwarded, Some(opts));
    }

    #[test]
    fn trim_recording_with_options_delegates_validation_to_platform() {
        let bad_range = TrimRange {
            start_ms: 1_000,
            end_ms: 500,
        };
        let opts = build_gif_export_options(bad_range, 24, 1_280, 1.0);
        let res = trim_recording_with_options(
            Path::new("/tmp/apus-nonexistent-src.mp4"),
            Path::new("/tmp/apus-nonexistent-dst.gif"),
            RecordingFormat::Gif,
            bad_range,
            opts,
        );
        assert!(res.is_err());
    }

    #[test]
    fn trimmed_temp_path_includes_pid_and_monotonic_seq() {
        let p1 = trimmed_temp_path(1_700_000_000);
        let p2 = trimmed_temp_path(1_700_000_000);
        assert_ne!(p1, p2);
        let pid_prefix = format!("apus-trimmed-{}-1700000000-", std::process::id());
        let name1 = p1.file_name().and_then(|n| n.to_str()).expect("file name");
        let name2 = p2.file_name().and_then(|n| n.to_str()).expect("file name");
        assert!(name1.starts_with(&pid_prefix) && name1.ends_with(".mp4"));
        assert!(name2.starts_with(&pid_prefix) && name2.ends_with(".mp4"));
    }

    #[test]
    fn gif_open_reveal_exports_when_trimmed_gif_is_not_ready() {
        let trim = TrimRange {
            start_ms: 400,
            end_ms: 1_800,
        };
        let plan =
            plan_preview_share_target(RecordingFormat::Gif, trim, 3_000, None, 15, 1_920, None);
        assert_eq!(plan, PreviewShareTarget::ExportGif);
    }

    #[test]
    fn gif_open_reveal_exports_gif_even_when_untrimmed() {
        let plan = plan_preview_share_target(
            RecordingFormat::Gif,
            TrimRange::full(3_000),
            3_000,
            None,
            15,
            1_920,
            None,
        );
        assert_eq!(plan, PreviewShareTarget::ExportGif);
    }

    #[test]
    fn open_reveal_share_seq_does_not_advance_gif_export_generation() {
        let gif_export_seq = AtomicU64::new(4);
        let before = gif_export_seq.load(Ordering::SeqCst);
        let share_seq = next_preview_share_seq();
        assert_ne!(share_seq, 0);
        assert_eq!(
            gif_export_seq.load(Ordering::SeqCst),
            before,
            "Open/Reveal must not bump the GIF export cancellation generation"
        );
    }

    #[test]
    fn cancelled_gif_export_resets_pending_save_when_preview_is_alive() {
        assert!(cancelled_gif_export_should_reset_ui(true));
        assert!(!cancelled_gif_export_should_reset_ui(false));
    }

    #[test]
    fn gif_open_reveal_reuses_ready_gif_for_matching_trim() {
        let trim = TrimRange {
            start_ms: 400,
            end_ms: 1_800,
        };
        let ready = PathBuf::from("/tmp/ready.gif");
        let plan = plan_preview_share_target(
            RecordingFormat::Gif,
            trim,
            3_000,
            Some((ready.clone(), trim, 15, 1_920)),
            15,
            1_920,
            None,
        );
        assert_eq!(plan, PreviewShareTarget::ReadyGif(ready));
    }

    #[test]
    fn share_gif_ready_guard_rejects_stale_or_conflicting_state() {
        let trim = TrimRange {
            start_ms: 200,
            end_ms: 2_000,
        };
        let other_trim = TrimRange {
            start_ms: 0,
            end_ms: 2_000,
        };
        let idle = GifExportState::Idle;
        let running = GifExportState::Running {
            seq: 8,
            range: trim,
            fps: 15,
            max_width: 1_920,
            progress: 0.4,
        };

        assert!(should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            trim,
            15,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        // Dead preview or cancelled export.
        assert!(!should_publish_share_gif_ready(
            false,
            false,
            RecordingFormat::Gif,
            trim,
            15,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        assert!(!should_publish_share_gif_ready(
            true,
            true,
            RecordingFormat::Gif,
            trim,
            15,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        // Format switched to MP4.
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Mp4,
            trim,
            15,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        // Trim, FPS, width, or seq changed.
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            other_trim,
            15,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            trim,
            24,
            1_920,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            trim,
            15,
            1_280,
            7,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            trim,
            15,
            1_920,
            8,
            &idle,
            trim,
            15,
            1_920,
            7,
        ));
        // Another Save/Copy GIF export is currently running.
        assert!(!should_publish_share_gif_ready(
            true,
            false,
            RecordingFormat::Gif,
            trim,
            15,
            1_920,
            7,
            &running,
            trim,
            15,
            1_920,
            7,
        ));
    }
}
