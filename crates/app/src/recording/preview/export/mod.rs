//! On-demand GIF export pipeline, MP4/GIF trimming & export, clipboard copy,
//! file dialogs, and temp-file ownership tracking for the Preview modal.

mod gif_job;
mod temp_files;

pub(crate) use temp_files::format_file_size;
use temp_files::publish_recording_file;
pub(in crate::recording::preview) use temp_files::{RecordingSaveTarget, TempFileRegistry};

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use apus_core::recording::{RecordingFormat, TrimRange, default_recording_filename};
use apus_platform::{
    GifExportOptions, PlatformError, export_mp4_to_gif, open_file_in_default_app,
    trim_recording_with_gif_options,
};
use nsh_core::prelude::{blocking, open_path, reveal_path};

use super::PreviewController;
use crate::i18n::strings;

#[derive(Debug, Clone, PartialEq)]
pub(in crate::recording::preview) enum GifExportState {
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
// Pure state-consistency predicate extracted from async completion closure for direct unit testing across all 8 conditions.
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

#[derive(Debug, Clone, PartialEq)]
pub(in crate::recording::preview) enum PendingGifAction {
    Save(RecordingSaveTarget),
    Copy,
}

impl PreviewController {
    pub(super) fn finalize_copy_file(&self, path: &Path) {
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
mod tests;
