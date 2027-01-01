//! Asynchronous 2-pass MP4-to-GIF transcode job lifecycle and cancellation for [`PreviewController`].

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use apus_core::capture::{RecentCapture, RecentCaptureKind};
use apus_core::recording::RecordingFormat;
use apus_platform::export_mp4_to_gif;
use nsh_core::prelude::{blocking, timer};

use super::super::{GifQualityPreset, PreviewController};
use super::temp_files::{RecordingSaveTarget, publish_recording_file};
use super::{
    GifExportState, PendingGifAction, build_gif_export_options,
    cancelled_gif_export_should_reset_ui,
};

impl PreviewController {
    pub(in crate::recording::preview) fn cancel_gif_export_background_only(&self) {
        self.gif_export_seq.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut slot) = self.gif_export_cancel.lock()
            && let Some(flag) = slot.take()
        {
            flag.store(true, Ordering::SeqCst);
        }
    }

    pub(in crate::recording::preview) fn cancel_share_gif_exports(&self) {
        if let Ok(mut list) = self.share_export_cancels.lock() {
            for flag in list.drain(..) {
                flag.store(true, Ordering::SeqCst);
            }
        }
    }

    pub(in crate::recording::preview) fn cancel_and_cleanup_gif_export(&self) {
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

    pub(in crate::recording::preview) fn invalidate_gif_export(&self) {
        // On-demand GIF export defers encoding until Save or Copy so previewing
        // a recording never allocates Pass-1 palette memory speculatively, while
        // still clearing stale exports on trim/FPS/quality changes.
        self.cancel_and_cleanup_gif_export();
    }

    pub(in crate::recording::preview) fn start_gif_export(&self) {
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

    pub(in crate::recording::preview) fn set_export_format(&self, next: RecordingFormat) {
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

    pub(in crate::recording::preview) fn set_gif_fps(&self, fps: u32) {
        if self.gif_fps.get_untracked() == fps || self.exporting.get_untracked() {
            return;
        }
        self.gif_fps.set(fps);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.invalidate_gif_export();
        }
    }

    pub(in crate::recording::preview) fn set_gif_quality(&self, quality: GifQualityPreset) {
        if self.gif_quality.get_untracked() == quality || self.exporting.get_untracked() {
            return;
        }
        self.gif_quality.set(quality);
        if self.format.get_untracked() == RecordingFormat::Gif {
            self.invalidate_gif_export();
        }
    }

    pub(in crate::recording::preview) fn record_saved_recording(&self, path: &Path) {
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

    pub(super) fn finalize_save_exported_gif(
        &self,
        gif_path: PathBuf,
        target: RecordingSaveTarget,
    ) {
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
}
