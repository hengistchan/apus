//! Native macOS 15+ screen recording via `ScreenCaptureKit` (`SCStream` +
//! `AVAssetWriter`), progressive preview decoding, offline 2-Pass MP4-to-GIF
//! transcoding, and lossless MP4 trimming.

mod gif;
mod preview;
mod trim;
mod writer;

use std::sync::Arc;

use crate::error::PlatformError;
use crate::macos::capture::{
    MacScreenCapturer, build_display_content_filter, compute_display_signature,
};
use crate::traits::{ActiveRecording, RecordingRequest, ScreenCapturer, ScreenRecorder};

pub use gif::export_mp4_to_gif;
pub use preview::{load_recording_preview_frames, load_recording_preview_stream};
pub use trim::trim_recording;

use writer::start_mp4_recording;

/// Writes a synthetic H.264 `.mp4` fixture using `AVAssetWriter` for E2E tests and benchmarks.
#[doc(hidden)]
#[allow(clippy::too_many_lines)]
pub fn write_synthetic_mp4_fixture(
    path: &std::path::Path,
    width: u32,
    height: u32,
    frames: u32,
    fps: i32,
) -> Result<(), PlatformError> {
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2_av_foundation::{
        AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor,
        AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeVideo, AVVideoCodecKey,
        AVVideoCodecTypeH264, AVVideoHeightKey, AVVideoWidthKey,
    };
    use objc2_core_foundation::CFRetained;
    use objc2_core_media::{CMTime, CMTimeFlags};
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
        CVPixelBufferLockFlags, CVPixelBufferPool, CVPixelBufferUnlockBaseAddress,
        kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey,
        kCVPixelFormatType_32BGRA,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);

    // SAFETY: Standard `AVAssetWriter` setup on a worker thread with valid
    // output settings and `CVPixelBufferPool` buffers.
    unsafe {
        let file_type = AVFileTypeMPEG4
            .ok_or_else(|| PlatformError::Backend("AVFileTypeMPEG4 unavailable".to_string()))?;
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type)
            .map_err(|err| PlatformError::Backend(format!("AVAssetWriter init failed: {err}")))?;

        let codec_key = AVVideoCodecKey
            .ok_or_else(|| PlatformError::Backend("AVVideoCodecKey unavailable".to_string()))?;
        let width_key = AVVideoWidthKey
            .ok_or_else(|| PlatformError::Backend("AVVideoWidthKey unavailable".to_string()))?;
        let height_key = AVVideoHeightKey
            .ok_or_else(|| PlatformError::Backend("AVVideoHeightKey unavailable".to_string()))?;
        let codec_str = AVVideoCodecTypeH264.ok_or_else(|| {
            PlatformError::Backend("AVVideoCodecTypeH264 unavailable".to_string())
        })?;
        let media_video = AVMediaTypeVideo
            .ok_or_else(|| PlatformError::Backend("AVMediaTypeVideo unavailable".to_string()))?;

        let w_num = NSNumber::new_u32(width);
        let h_num = NSNumber::new_u32(height);
        let codec_val: &AnyObject = codec_str;
        let w_val: &AnyObject = &w_num;
        let h_val: &AnyObject = &h_num;
        let output_settings = NSDictionary::from_slices(
            &[codec_key, width_key, height_key],
            &[codec_val, w_val, h_val],
        );

        let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            media_video,
            Some(&output_settings),
        );
        input.setExpectsMediaDataInRealTime(false);

        let px_key: &NSString = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
        let w_pb_key: &NSString = &*(kCVPixelBufferWidthKey as *const _ as *const NSString);
        let h_pb_key: &NSString = &*(kCVPixelBufferHeightKey as *const _ as *const NSString);
        let fmt_num = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let pb_vals: [&AnyObject; 3] = [&fmt_num, &w_num, &h_num];
        let pb_attrs = NSDictionary::from_slices(&[px_key, w_pb_key, h_pb_key], &pb_vals);
        let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
            &input,
            Some(&pb_attrs),
        );

        if !writer.canAddInput(&input) {
            return Err(PlatformError::Backend(
                "AVAssetWriter cannot add video input".to_string(),
            ));
        }
        writer.addInput(&input);
        if !writer.startWriting() {
            return Err(PlatformError::Backend(
                "AVAssetWriter startWriting failed".to_string(),
            ));
        }
        writer.startSessionAtSourceTime(CMTime {
            value: 0,
            timescale: fps,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });

        let pool = adaptor
            .pixelBufferPool()
            .ok_or_else(|| PlatformError::Backend("pixelBufferPool unavailable".to_string()))?;
        for frame_idx in 0..frames {
            while !input.isReadyForMoreMediaData() {
                std::thread::sleep(Duration::from_millis(2));
            }
            let mut pb_ptr: *mut objc2_core_video::CVBuffer = std::ptr::null_mut();
            let rc = CVPixelBufferPool::create_pixel_buffer(
                None,
                &pool,
                std::ptr::NonNull::from(&mut pb_ptr),
            );
            let pb_nonnull = std::ptr::NonNull::new(pb_ptr).ok_or_else(|| {
                PlatformError::Backend(format!(
                    "CVPixelBufferPool::create_pixel_buffer failed: {rc}"
                ))
            })?;
            let pb = CFRetained::from_raw(pb_nonnull);

            if CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0)) != 0 {
                return Err(PlatformError::Backend(
                    "CVPixelBufferLockBaseAddress failed".to_string(),
                ));
            }
            let stride = CVPixelBufferGetBytesPerRow(&pb);
            let base = CVPixelBufferGetBaseAddress(&pb).cast::<u8>();
            let bar_x = ((frame_idx * 32) % width.max(1)) as usize;
            for y in 0..height as usize {
                let row = std::slice::from_raw_parts_mut(base.add(y * stride), width as usize * 4);
                for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let in_bar = x >= bar_x && x < (bar_x + 96).min(width as usize);
                    let checker = ((x / 32) + (y / 32)) % 2 == 0;
                    if in_bar {
                        px[0] = 240;
                        px[1] = 120;
                        px[2] = 40;
                    } else if checker {
                        px[0] = 36;
                        px[1] = 38;
                        px[2] = 42;
                    } else {
                        px[0] = 200;
                        px[1] = 204;
                        px[2] = 210;
                    }
                    px[3] = 255;
                }
            }
            let _ = CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags(0));

            let pts = CMTime {
                value: i64::from(frame_idx),
                timescale: fps,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            if !adaptor.appendPixelBuffer_withPresentationTime(&pb, pts) {
                return Err(PlatformError::Backend(
                    "appendPixelBuffer_withPresentationTime failed".to_string(),
                ));
            }
        }

        input.markAsFinished();
        let (tx, rx) = mpsc::sync_channel::<()>(1);
        let tx_slot = Mutex::new(Some(tx));
        let block = RcBlock::new(move || {
            if let Ok(mut g) = tx_slot.lock()
                && let Some(sender) = g.take()
            {
                let _ = sender.send(());
            }
        });
        writer.finishWritingWithCompletionHandler(&block);
        rx.recv_timeout(Duration::from_secs(15)).map_err(|_| {
            PlatformError::Backend("AVAssetWriter finishWriting timed out".to_string())
        })?;
        if writer.status() != AVAssetWriterStatus::Completed {
            return Err(PlatformError::Backend(format!(
                "AVAssetWriter failed: {:?}",
                writer.error()
            )));
        }
    }
    Ok(())
}

pub struct MacScreenRecorder {
    capturer: Arc<MacScreenCapturer>,
}

impl MacScreenRecorder {
    /// Creates a new macOS screen recorder sharing display metadata with `capturer`.
    #[must_use]
    pub fn new(capturer: Arc<MacScreenCapturer>) -> Self {
        Self { capturer }
    }
}

impl ScreenRecorder for MacScreenRecorder {
    fn start_recording(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        objc2::rc::autoreleasepool(|_| self.start_recording_inner(request))
    }
}

impl MacScreenRecorder {
    fn start_recording_inner(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        if request.phys_rect.width < 4 || request.phys_rect.height < 4 {
            return Err(PlatformError::Backend(
                "recording region is too small".to_string(),
            ));
        }
        if let Some(parent) = request.output_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                PlatformError::Backend(format!(
                    "failed to create recording directory {}: {e}",
                    parent.display()
                ))
            })?;
        }

        let displays = self.capturer.list_displays()?;
        let info = displays
            .iter()
            .find(|d| d.id == request.display_id)
            .copied()
            .ok_or_else(|| {
                PlatformError::Backend(format!("display {} not found", request.display_id))
            })?;
        // Force a fresh shareable snapshot so newly spawned Recording HUD and
        // border windows owned by `exclude_pid` are present in `windows()`.
        let signature = compute_display_signature(&displays)?;
        let (shareable, _) = self.capturer.get_or_fetch_shareable(&signature, true)?;

        // SAFETY: `SCShareableContent::displays` returns a valid `NSArray<SCDisplay>`.
        let sc_displays = unsafe { shareable.displays() };
        let sc_display = sc_displays
            .iter()
            // SAFETY: `SCDisplay::displayID` is a read-only getter.
            .find(|d| unsafe { d.displayID() } == request.display_id)
            .ok_or_else(|| {
                PlatformError::Backend(format!("SCDisplay {} not found", request.display_id))
            })?;

        let filter =
            build_display_content_filter(&sc_display, &shareable, request.exclude_pid, true);

        // Unified hardware MP4 capture for both MP4 and GIF modes:
        // GIF mode disables audio and caps capture FPS at 30 so the temporary
        // MP4 stays lightweight, previews natively at 60fps in `AVPlayerLayer`,
        // and exports via offline 2-Pass Oklab/Wu `AVAssetReader` transcoding.
        let rec = start_mp4_recording(&filter, &request, info.scale_factor)?;
        Ok(Box::new(rec))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::path::Path;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Mutex, mpsc};
    use std::time::Duration;

    use apus_core::gif_quant::GifPaletteQuantizer;
    use block2::RcBlock;
    use objc2::runtime::AnyObject;
    use objc2_av_foundation::{AVMediaTypeVideo, AVVideoCodecTypeH264};
    use objc2_core_media::{CMTime, CMTimeFlags};
    use objc2_core_video::{
        CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferLockBaseAddress,
        CVPixelBufferLockFlags, CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey,
        kCVPixelBufferPixelFormatTypeKey, kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
    };
    use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

    use super::gif::build_quantized_gif_frame;
    use super::*;
    use crate::GifExportOptions;

    #[test]
    fn export_mp4_to_gif_rejects_invalid_range_and_respects_cancel() {
        let dir = std::env::temp_dir();
        let pid = std::process::id();
        let src = dir.join(format!("apus-test-nonexistent-{pid}.mp4"));
        let dst = dir.join(format!("apus-test-cancel-{pid}.gif"));

        // 1. Invalid trim range (end <= start) fails immediately.
        let cancel_false = AtomicBool::new(false);
        let invalid = export_mp4_to_gif(
            &src,
            &dst,
            GifExportOptions {
                start_ms: 1_000,
                end_ms: 500,
                ..GifExportOptions::default()
            },
            &cancel_false,
            |_| {},
        );
        assert!(invalid.is_err());
        assert!(!dst.exists());

        // 2. Pre-cancelled export aborts immediately and leaves no temp file.
        let cancel_true = AtomicBool::new(true);
        let cancelled = export_mp4_to_gif(
            &src,
            &dst,
            GifExportOptions {
                start_ms: 0,
                end_ms: 1_000,
                ..GifExportOptions::default()
            },
            &cancel_true,
            |_| {},
        );
        assert!(cancelled.is_err());
        assert!(!dst.exists());
    }

    #[test]
    fn quantized_gif_frame_round_trips_exact_dark_ui_colors() {
        let mut rgba = Vec::with_capacity(8 * 8 * 4);
        for y in 0..8 {
            for _ in 0..8 {
                if y < 4 {
                    rgba.extend_from_slice(&[0x1E, 0x1F, 0x20, 255]);
                } else {
                    rgba.extend_from_slice(&[0x28, 0x2A, 0x2C, 255]);
                }
            }
        }
        let mut quant = GifPaletteQuantizer::from_rgba(&rgba);
        let frame = build_quantized_gif_frame(&mut quant, &rgba, 8, 8, 0, 0);
        assert!(frame.palette.is_none());
        assert!(frame.transparent.is_none());
        assert_eq!(frame.buffer.len(), 64);
    }

    pub(crate) fn write_synthetic_mp4(path: &Path, width: u32, height: u32, frames: u32, fps: i32) {
        write_synthetic_mp4_with_fragment_secs(path, width, height, frames, fps, None);
    }

    pub(crate) fn write_synthetic_mp4_with_fragment_secs(
        path: &Path,
        width: u32,
        height: u32,
        frames: u32,
        fps: i32,
        fragment_secs: Option<i64>,
    ) {
        write_synthetic_video_opts(
            path,
            width,
            height,
            frames,
            fps,
            fragment_secs,
            false,
            false,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn write_synthetic_video_opts(
        path: &Path,
        width: u32,
        height: u32,
        frames: u32,
        fps: i32,
        fragment_secs: Option<i64>,
        use_mov: bool,
        realtime: bool,
    ) {
        use objc2_av_foundation::{
            AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor,
            AVAssetWriterStatus, AVFileTypeMPEG4, AVFileTypeQuickTimeMovie,
            AVVideoAllowFrameReorderingKey, AVVideoCodecKey, AVVideoCompressionPropertiesKey,
            AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey, AVVideoMaxKeyFrameIntervalKey,
            AVVideoWidthKey,
        };
        use objc2_core_foundation::CFRetained;
        use objc2_core_video::CVPixelBufferPool;

        if path.exists() {
            let _ = std::fs::remove_file(path);
        }
        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);

        // SAFETY: Standard `AVAssetWriter` setup on a test worker thread with
        // valid output settings and `CVPixelBufferPool` buffers.
        unsafe {
            let file_type = if use_mov {
                AVFileTypeQuickTimeMovie.expect("AVFileTypeQuickTimeMovie")
            } else {
                AVFileTypeMPEG4.expect("AVFileTypeMPEG4")
            };
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&url, file_type)
                .expect("AVAssetWriter should initialize");
            if let Some(secs) = fragment_secs {
                let frag = CMTime {
                    value: secs,
                    timescale: 1,
                    flags: CMTimeFlags::Valid,
                    epoch: 0,
                };
                writer.setMovieFragmentInterval(frag);
                writer.setInitialMovieFragmentInterval(frag);
            }

            let codec_key = AVVideoCodecKey.expect("AVVideoCodecKey");
            let width_key = AVVideoWidthKey.expect("AVVideoWidthKey");
            let height_key = AVVideoHeightKey.expect("AVVideoHeightKey");
            let comp_key =
                AVVideoCompressionPropertiesKey.expect("AVVideoCompressionPropertiesKey");
            let kf_key = AVVideoMaxKeyFrameIntervalKey.expect("AVVideoMaxKeyFrameIntervalKey");
            let fps_key =
                AVVideoExpectedSourceFrameRateKey.expect("AVVideoExpectedSourceFrameRateKey");
            let reorder_key =
                AVVideoAllowFrameReorderingKey.expect("AVVideoAllowFrameReorderingKey");
            let w_num = NSNumber::new_u32(width);
            let h_num = NSNumber::new_u32(height);
            let kf_num = NSNumber::new_i32(fps.max(1));
            let fps_num = NSNumber::new_i32(fps.max(1));
            let no_reorder = NSNumber::new_bool(false);
            let comp_dict = NSDictionary::from_slices(
                &[kf_key, fps_key, reorder_key],
                &[
                    &kf_num as &AnyObject,
                    &fps_num as &AnyObject,
                    &no_reorder as &AnyObject,
                ],
            );
            let codec_str = AVVideoCodecTypeH264.expect("AVVideoCodecTypeH264");
            let codec_val: &AnyObject = codec_str;
            let w_val: &AnyObject = &w_num;
            let h_val: &AnyObject = &h_num;
            let comp_val: &AnyObject = &comp_dict;
            let output_settings = NSDictionary::from_slices(
                &[codec_key, width_key, height_key, comp_key],
                &[codec_val, w_val, h_val, comp_val],
            );

            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeVideo.expect("AVMediaTypeVideo"),
                Some(&output_settings),
            );
            input.setExpectsMediaDataInRealTime(realtime);

            let px_key: &NSString =
                &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
            let w_pb_key: &NSString = &*(kCVPixelBufferWidthKey as *const _ as *const NSString);
            let h_pb_key: &NSString = &*(kCVPixelBufferHeightKey as *const _ as *const NSString);
            let fmt_num = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
            let pb_vals: [&AnyObject; 3] = [&fmt_num, &w_num, &h_num];
            let pb_attrs = NSDictionary::from_slices(&[px_key, w_pb_key, h_pb_key], &pb_vals);
            let adaptor = AVAssetWriterInputPixelBufferAdaptor::assetWriterInputPixelBufferAdaptorWithAssetWriterInput_sourcePixelBufferAttributes(
                &input,
                Some(&pb_attrs),
            );

            assert!(writer.canAddInput(&input));
            writer.addInput(&input);
            assert!(writer.startWriting());
            writer.startSessionAtSourceTime(CMTime {
                value: 0,
                timescale: fps,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });

            let pool = adaptor.pixelBufferPool().expect("pixelBufferPool");
            for frame_idx in 0..frames {
                while !input.isReadyForMoreMediaData() {
                    std::thread::sleep(Duration::from_millis(2));
                }
                let mut pb_ptr: *mut objc2_core_video::CVBuffer = std::ptr::null_mut();
                let rc = CVPixelBufferPool::create_pixel_buffer(
                    None,
                    &pool,
                    std::ptr::NonNull::from(&mut pb_ptr),
                );
                assert_eq!(rc, 0, "CVPixelBufferPool::create_pixel_buffer failed: {rc}");
                let pb = CFRetained::from_raw(
                    std::ptr::NonNull::new(pb_ptr).expect("non-null CVPixelBuffer"),
                );

                assert_eq!(
                    CVPixelBufferLockBaseAddress(&pb, CVPixelBufferLockFlags(0)),
                    0
                );
                let stride = CVPixelBufferGetBytesPerRow(&pb);
                let base = CVPixelBufferGetBaseAddress(&pb).cast::<u8>();
                let bar_x = ((frame_idx * 32) % width) as usize;
                for y in 0..height as usize {
                    let row =
                        std::slice::from_raw_parts_mut(base.add(y * stride), width as usize * 4);
                    for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                        let in_bar = x >= bar_x && x < (bar_x + 96).min(width as usize);
                        let checker = ((x / 32) + (y / 32)) % 2 == 0;
                        if in_bar {
                            px[0] = 240;
                            px[1] = 120;
                            px[2] = 40;
                        } else if checker {
                            px[0] = 36;
                            px[1] = 38;
                            px[2] = 42;
                        } else {
                            px[0] = 200;
                            px[1] = 204;
                            px[2] = 210;
                        }
                        px[3] = 255;
                    }
                }
                let _ = CVPixelBufferUnlockBaseAddress(&pb, CVPixelBufferLockFlags(0));

                let pts = CMTime {
                    value: i64::from(frame_idx),
                    timescale: fps,
                    flags: CMTimeFlags::Valid,
                    epoch: 0,
                };
                assert!(adaptor.appendPixelBuffer_withPresentationTime(&pb, pts));
            }

            input.markAsFinished();
            let (tx, rx) = mpsc::sync_channel::<()>(1);
            let tx_slot = Mutex::new(Some(tx));
            let block = RcBlock::new(move || {
                if let Ok(mut g) = tx_slot.lock()
                    && let Some(sender) = g.take()
                {
                    let _ = sender.send(());
                }
            });
            writer.finishWritingWithCompletionHandler(&block);
            rx.recv_timeout(Duration::from_secs(15))
                .expect("AVAssetWriter finishWriting timed out");
            assert_eq!(
                writer.status(),
                AVAssetWriterStatus::Completed,
                "AVAssetWriter failed: {:?}",
                writer.error()
            );
        }
    }

    #[test]
    #[ignore = "run in --release to benchmark 2-pass MP4-to-GIF export"]
    fn perf_export_mp4_to_gif() {
        let pid = std::process::id();
        let dir = std::env::temp_dir();
        let src_mp4 = dir.join(format!("apus-perf-src-{pid}.mp4"));
        let dst_gif = dir.join(format!("apus-perf-dst-{pid}.gif"));

        // 30 frames @ 15fps = 2.0s synthetic 1280x720 MP4.
        write_synthetic_mp4(&src_mp4, 1280, 720, 30, 15);

        let cancel = AtomicBool::new(false);
        let opts = GifExportOptions {
            start_ms: 0,
            end_ms: 2_000,
            fps: 15,
            max_width: 1280,
            scale_factor: 1.0,
        };

        let t = std::time::Instant::now();
        let gif_bytes = export_mp4_to_gif(&src_mp4, &dst_gif, opts, &cancel, |_| {})
            .expect("export_mp4_to_gif should succeed");
        let elapsed_ms = t.elapsed().as_secs_f64() * 1000.0;

        let _ = std::fs::remove_file(&src_mp4);
        let _ = std::fs::remove_file(&dst_gif);

        assert!(gif_bytes > 0);
        eprintln!(
            "[Perf] export_mp4_to_gif (30f 1280x720 @ 15fps): elapsed={elapsed_ms:.2} ms, gif_bytes={gif_bytes}"
        );
    }

    #[test]
    fn load_recording_preview_stream_decodes_distinct_frames_across_mp4() {
        let pid = std::process::id();
        let dir = std::env::temp_dir();
        let src_mp4 = dir.join(format!("apus-preview-stream-{pid}.mp4"));

        // 24 frames @ 12fps = 2.0s synthetic 640x360 MP4 with moving bar.
        write_synthetic_mp4(&src_mp4, 640, 360, 24, 12);

        let mut frames = Vec::new();
        let duration_ms = load_recording_preview_stream(&src_mp4, 640, 60, |frame| {
            frames.push(frame);
            true
        })
        .expect("load_recording_preview_stream should succeed");

        let _ = std::fs::remove_file(&src_mp4);

        assert!(
            duration_ms >= 1_800,
            "expected ~2000ms duration, got {duration_ms}"
        );
        assert!(
            frames.len() >= 8,
            "expected >= 8 distinct preview frames across 2.0s MP4, got {}",
            frames.len()
        );
        let first_bytes = &frames[0].rgba;
        let has_different_frame = frames
            .iter()
            .skip(1)
            .any(|f| f.rgba.as_slice() != first_bytes.as_slice());
        assert!(
            has_different_frame,
            "expected preview stream frames to change visually over time"
        );
    }

    fn top_level_mp4_boxes(bytes: &[u8]) -> Vec<String> {
        let mut boxes = Vec::new();
        let mut offset = 0usize;
        while let Some(header) = bytes.get(offset..offset.saturating_add(8)) {
            let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
            let fourcc = String::from_utf8_lossy(&header[4..8]).into_owned();
            boxes.push(format!("{fourcc}({size32})"));
            let next = match size32 {
                0 => bytes.len(),
                1 => {
                    let Some(ext) = bytes.get(offset + 8..offset + 16) else {
                        break;
                    };
                    let size64 = u64::from_be_bytes([
                        ext[0], ext[1], ext[2], ext[3], ext[4], ext[5], ext[6], ext[7],
                    ]);
                    let Ok(len) = usize::try_from(size64) else {
                        break;
                    };
                    if len < 16 {
                        break;
                    }
                    let Some(end) = offset.checked_add(len) else {
                        break;
                    };
                    if end > bytes.len() {
                        break;
                    }
                    end
                }
                n if n < 8 => break,
                n => {
                    let Some(end) = offset.checked_add(n as usize) else {
                        break;
                    };
                    if end > bytes.len() {
                        break;
                    }
                    end
                }
            };
            offset = next;
        }
        boxes
    }

    #[test]
    fn fragmented_mp4_contains_moof_and_trims_cleanly() {
        let pid = std::process::id();
        let dir = std::env::temp_dir();
        let src_mp4 = dir.join(format!("apus-fmp4-src-{pid}.mp4"));
        let trimmed_mp4 = dir.join(format!("apus-fmp4-trimmed-{pid}.mp4"));

        // 45 frames @ 15fps = 3.0s with 1s keyframes and 1s movie fragment interval.
        write_synthetic_video_opts(&src_mp4, 320, 180, 45, 15, Some(1), false, false);
        let bytes = std::fs::read(&src_mp4).expect("read fragmented mp4");
        if !apus_core::recording::mp4_contains_moof_box(&bytes) {
            let rt_mp4 = dir.join(format!("apus-fmp4-rt-{pid}.mp4"));
            let mov_file = dir.join(format!("apus-fmp4-mov-{pid}.mov"));
            write_synthetic_video_opts(&rt_mp4, 320, 180, 45, 15, Some(1), false, true);
            write_synthetic_video_opts(&mov_file, 320, 180, 45, 15, Some(1), true, false);
            let rt_bytes = std::fs::read(&rt_mp4).expect("read rt mp4");
            let mov_bytes = std::fs::read(&mov_file).expect("read mov");
            let _ = std::fs::remove_file(&rt_mp4);
            let _ = std::fs::remove_file(&mov_file);
            panic!(
                "mp4(init+frag)={:?}, mp4(rt)={:?}, mov(init+frag)={:?}",
                top_level_mp4_boxes(&bytes),
                top_level_mp4_boxes(&rt_bytes),
                top_level_mp4_boxes(&mov_bytes),
            );
        }

        trim_recording(
            &src_mp4,
            &trimmed_mp4,
            apus_core::recording::RecordingFormat::Mp4,
            200,
            1_800,
        )
        .expect("trim_recording should handle fragmented MP4 inputs");
        let trimmed_meta = std::fs::metadata(&trimmed_mp4).expect("trimmed mp4 metadata");
        assert!(trimmed_meta.len() > 0, "trimmed mp4 should be non-empty");

        let _ = std::fs::remove_file(&src_mp4);
        let _ = std::fs::remove_file(&trimmed_mp4);
    }
}
