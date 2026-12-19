//! Lossless passthrough (with hardware re-encode fallback) MP4 trimming.

use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc;
use std::time::Duration;

use apus_core::recording::{DEFAULT_GIF_MAX_WIDTH, RecordingFormat};
use block2::RcBlock;
use objc2_foundation::{NSString, NSURL};

use super::gif::export_mp4_to_gif;
use crate::GifExportOptions;
use crate::error::PlatformError;
use crate::macos::av_compat;

///   using `compute_gif_delta_patch`.
pub fn trim_recording(
    src_path: &Path,
    dst_path: &Path,
    format: RecordingFormat,
    start_ms: u64,
    end_ms: u64,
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
            let opts = GifExportOptions {
                start_ms,
                end_ms,
                fps: 15,
                max_width: DEFAULT_GIF_MAX_WIDTH,
                scale_factor: 2.0,
            };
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
    let dst_ns = NSString::from_str(&dst_path.to_string_lossy());
    let dst_url = NSURL::fileURLWithPath(&dst_ns);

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
        if dst_path.exists() {
            let _ = std::fs::remove_file(dst_path);
        }
        // SAFETY: Standard AVFoundation `AVAssetExportSession` usage on a
        // background thread; completion block signals via `sync_channel`.
        unsafe {
            let session =
                AVAssetExportSession::exportSessionWithAsset_presetName(asset_ref, preset)
                    .ok_or_else(|| {
                        PlatformError::Backend(
                            "failed to create AVAssetExportSession for MP4 trim".into(),
                        )
                    })?;

            session.setOutputURL(Some(&dst_url));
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
                return Err(PlatformError::Backend("MP4 trim export timed out".into()));
            }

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
