//! Lossless passthrough (with hardware re-encode fallback) MP4 trimming.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

static TRIM_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

use apus_core::recording::RecordingFormat;
use block2::RcBlock;
use objc2_foundation::{NSString, NSURL};

use super::gif::export_mp4_to_gif;
use crate::GifExportOptions;
use crate::error::PlatformError;
use crate::macos::av_compat;

fn resolve_gif_trim_options(
    start_ms: u64,
    end_ms: u64,
    gif_options: Option<GifExportOptions>,
) -> GifExportOptions {
    let mut opts = gif_options.unwrap_or_default();
    opts.start_ms = start_ms;
    opts.end_ms = end_ms;
    opts
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
///
/// For MP4 output, attempts lossless passthrough export first and falls back to
/// hardware-accelerated `HighestQuality` re-encoding if passthrough fails. For
/// GIF output, delegates to [`export_mp4_to_gif`] using default export options.
/// Use [`trim_recording_with_gif_options`] to preserve user-selected FPS,
/// `max_width`, and `scale_factor`.
pub fn trim_recording(
    src_path: &Path,
    dst_path: &Path,
    format: RecordingFormat,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    trim_recording_with_gif_options(src_path, dst_path, format, start_ms, end_ms, None)
}

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`, applying `gif_options` when `format` is
/// [`RecordingFormat::Gif`].
///
/// The explicit `start_ms` and `end_ms` parameters override
/// `gif_options.start_ms` / `gif_options.end_ms`, while preserving `fps`,
/// `max_width`, and `scale_factor`.
pub fn trim_recording_with_gif_options(
    src_path: &Path,
    dst_path: &Path,
    format: RecordingFormat,
    start_ms: u64,
    end_ms: u64,
    gif_options: Option<GifExportOptions>,
) -> Result<(), PlatformError> {
    if end_ms <= start_ms {
        return Err(PlatformError::Backend(
            "invalid trim range: end must exceed start".into(),
        ));
    }
    match format {
        RecordingFormat::Mp4 => trim_mp4(src_path, dst_path, start_ms, end_ms),
        RecordingFormat::Gif => {
            let cancel = AtomicBool::new(false);
            let opts = resolve_gif_trim_options(start_ms, end_ms, gif_options);
            export_mp4_to_gif(src_path, dst_path, opts, &cancel, |_| {}).map(|_| ())
        }
    }
}

fn trim_mp4(
    src_path: &Path,
    dst_path: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    objc2::rc::autoreleasepool(|_| trim_mp4_inner(src_path, dst_path, start_ms, end_ms))
}

fn trim_mp4_inner(
    src_path: &Path,
    dst_path: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), PlatformError> {
    use objc2_av_foundation::{
        AVAsset, AVAssetExportPresetHighestQuality, AVAssetExportPresetPassthrough,
        AVAssetExportSession, AVAssetExportSessionStatus, AVFileTypeMPEG4, AVURLAsset,
    };
    use objc2_core_media::{CMTime, CMTimeFlags, CMTimeRange};

    let src_ns = NSString::from_str(&src_path.to_string_lossy());
    let src_url = NSURL::fileURLWithPath(&src_ns);

    let start = CMTime {
        value: (start_ms as i64) * 600 / 1000,
        timescale: 600,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    };
    let duration = CMTime {
        value: ((end_ms - start_ms) as i64) * 600 / 1000,
        timescale: 600,
        flags: CMTimeFlags::Valid,
        epoch: 0,
    };
    let range = CMTimeRange { start, duration };

    let run_export = |asset_ref: &AVAsset, preset: &NSString| -> Result<(), PlatformError> {
        let parent = dst_path.parent().unwrap_or_else(|| Path::new("."));
        let stem = dst_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("trim.mp4");
        let seq = TRIM_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_path = parent.join(format!(
            ".{stem}.apus-trim-{}-{seq}.mp4",
            std::process::id()
        ));
        if tmp_path.exists() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        let tmp_ns = NSString::from_str(&tmp_path.to_string_lossy());
        let tmp_url = NSURL::fileURLWithPath(&tmp_ns);
        // SAFETY: Standard AVFoundation `AVAssetExportSession` usage on a
        // background thread; completion block signals via `sync_channel`.
        let export_res = unsafe {
            let session =
                AVAssetExportSession::exportSessionWithAsset_presetName(asset_ref, preset)
                    .ok_or_else(|| {
                        PlatformError::Backend(
                            "failed to create AVAssetExportSession for MP4 trim".into(),
                        )
                    })?;

            session.setOutputURL(Some(&tmp_url));
            session.setOutputFileType(AVFileTypeMPEG4);
            session.setShouldOptimizeForNetworkUse(true);
            session.setTimeRange(range);

            let (tx, rx) = mpsc::sync_channel::<()>(1);
            let tx_slot = Mutex::new(Some(tx));
            let block = RcBlock::new(move || {
                if let Ok(mut guard) = tx_slot.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(());
                }
            });
            av_compat::export_session_run(&session, &block);

            if rx.recv_timeout(Duration::from_secs(60)).is_err() {
                session.cancelExport();
                Err(PlatformError::Backend("MP4 trim export timed out".into()))
            } else {
                let status = session.status();
                if status == AVAssetExportSessionStatus::Completed {
                    Ok(())
                } else {
                    let reason = session
                        .error()
                        .map_or_else(|| format!("status {:?}", status), |e| e.to_string());
                    Err(PlatformError::Backend(format!("MP4 trim failed: {reason}")))
                }
            }
        };
        match export_res {
            Ok(()) => std::fs::rename(&tmp_path, dst_path).map_err(|err| {
                let _ = std::fs::remove_file(&tmp_path);
                PlatformError::Backend(format!("failed to finalize trimmed MP4: {err}"))
            }),
            Err(err) => {
                let _ = std::fs::remove_file(&tmp_path);
                Err(err)
            }
        }
    };

    // SAFETY: `AVURLAsset` creation is safe on a background thread.
    let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&src_url, None) };
    let asset_ref: &AVAsset = &asset;

    // Try fast lossless Passthrough first; if async export fails at runtime,
    // fall back to hardware-accelerated re-encoding (`HighestQuality`).
    // SAFETY: `AVAssetExportPreset*` are immutable AVFoundation string constants.
    let (passthrough, highest) = unsafe {
        (
            AVAssetExportPresetPassthrough,
            AVAssetExportPresetHighestQuality,
        )
    };
    match run_export(asset_ref, passthrough) {
        Ok(()) => Ok(()),
        Err(first_err) => {
            tracing::warn!(
                error = %first_err,
                "MP4 passthrough trim failed; falling back to HighestQuality re-encode"
            );
            run_export(asset_ref, highest)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_gif_trim_options_preserves_custom_params_and_overrides_range() {
        let custom = GifExportOptions {
            start_ms: 0,
            end_ms: 10_000,
            fps: 12,
            max_width: 960,
            scale_factor: 1.5,
        };
        let resolved = resolve_gif_trim_options(500, 2_500, Some(custom));
        assert_eq!(resolved.start_ms, 500);
        assert_eq!(resolved.end_ms, 2_500);
        assert_eq!(resolved.fps, 12);
        assert_eq!(resolved.max_width, 960);
        assert_eq!(resolved.scale_factor, 1.5);
    }

    #[test]
    fn resolve_gif_trim_options_uses_defaults_when_none() {
        let resolved = resolve_gif_trim_options(100, 900, None);
        let defaults = GifExportOptions::default();
        assert_eq!(resolved.start_ms, 100);
        assert_eq!(resolved.end_ms, 900);
        assert_eq!(resolved.fps, defaults.fps);
        assert_eq!(resolved.max_width, defaults.max_width);
        assert_eq!(resolved.scale_factor, defaults.scale_factor);
    }

    #[test]
    fn trim_recording_with_gif_options_rejects_invalid_range() {
        let src = Path::new("/tmp/apus-trim-missing.mp4");
        let dst = Path::new("/tmp/apus-trim-out.gif");
        let opts = GifExportOptions {
            start_ms: 0,
            end_ms: 0,
            fps: 10,
            max_width: 640,
            scale_factor: 1.0,
        };
        assert!(
            trim_recording_with_gif_options(
                src,
                dst,
                RecordingFormat::Gif,
                1_000,
                1_000,
                Some(opts)
            )
            .is_err()
        );
        assert!(
            trim_recording_with_gif_options(
                src,
                dst,
                RecordingFormat::Gif,
                2_000,
                1_000,
                Some(opts)
            )
            .is_err()
        );
    }
}
