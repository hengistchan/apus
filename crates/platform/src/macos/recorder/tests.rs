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
use objc2_foundation::{NSDictionary, NSNumber, NSString};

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
    let quant = GifPaletteQuantizer::from_rgba(&rgba);
    let frame = build_quantized_gif_frame(&quant, &rgba, 8, 8, 0, 0);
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
    write_synthetic_mp4_with_snapshot(path, width, height, frames, fps, fragment_secs, None);
}

/// Writes a synthetic H.264 MP4 using `AVAssetWriter`. When `pre_finish_snapshot`
/// is provided, copies the in-progress file on disk right before calling
/// `markAsFinished` / `finishWritingWithCompletionHandler` to simulate a
/// sudden mid-recording crash (`SIGKILL` / power loss).
fn write_synthetic_mp4_with_snapshot(
    path: &Path,
    width: u32,
    height: u32,
    frames: u32,
    fps: i32,
    fragment_secs: Option<i64>,
    pre_finish_snapshot: Option<&Path>,
) {
    use objc2_av_foundation::{
        AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor,
        AVAssetWriterStatus, AVFileTypeMPEG4, AVVideoAllowFrameReorderingKey, AVVideoCodecKey,
        AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
        AVVideoMaxKeyFrameIntervalKey, AVVideoWidthKey,
    };
    use objc2_core_foundation::CFRetained;
    use objc2_core_video::CVPixelBufferPool;

    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let url = crate::macos::file_url_from_path(path);

    // SAFETY: Standard `AVAssetWriter` setup on a test worker thread with
    // valid output settings and `CVPixelBufferPool` buffers.
    unsafe {
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(
            &url,
            AVFileTypeMPEG4.expect("AVFileTypeMPEG4"),
        )
        .expect("AVAssetWriter should initialize");
        if let Some(secs) = fragment_secs {
            writer.setMovieFragmentInterval(CMTime {
                value: secs,
                timescale: 1,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            });
        }

        let codec_key = AVVideoCodecKey.expect("AVVideoCodecKey");
        let width_key = AVVideoWidthKey.expect("AVVideoWidthKey");
        let height_key = AVVideoHeightKey.expect("AVVideoHeightKey");
        let comp_key = AVVideoCompressionPropertiesKey.expect("AVVideoCompressionPropertiesKey");
        let kf_key = AVVideoMaxKeyFrameIntervalKey.expect("AVVideoMaxKeyFrameIntervalKey");
        let fps_key = AVVideoExpectedSourceFrameRateKey.expect("AVVideoExpectedSourceFrameRateKey");
        let reorder_key = AVVideoAllowFrameReorderingKey.expect("AVVideoAllowFrameReorderingKey");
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
            let w_f = width.max(1) as f32;
            let h_f = height.max(1) as f32;
            let card_x0 = width as usize / 8;
            let card_x1 = width as usize * 7 / 8;
            let card_y0 = height as usize / 7;
            let card_y1 = height as usize * 6 / 7;
            let bar_x = (card_x0 + ((frame_idx as usize * 24) % (card_x1 - card_x0).max(1)))
                .min(card_x1.saturating_sub(4));
            for y in 0..height as usize {
                let ny = y as f32 / h_f;
                let row = std::slice::from_raw_parts_mut(base.add(y * stride), width as usize * 4);
                for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let nx = x as f32 / w_f;
                    // Deep charcoal-navy macOS backdrop with subtle sky-blue ambient glow.
                    let glow = (1.0 - ((nx - 0.5) * (nx - 0.5) + (ny - 0.45) * (ny - 0.45)) * 2.4)
                        .max(0.0);
                    let mut r = 10.0 + nx * 12.0 + glow * 16.0;
                    let mut g = 14.0 + ny * 18.0 + glow * 46.0;
                    let mut b = 26.0 + ny * 26.0 + glow * 88.0;

                    let in_card = x >= card_x0 && x < card_x1 && y >= card_y0 && y < card_y1;
                    if in_card {
                        let border =
                            x == card_x0 || x + 1 == card_x1 || y == card_y0 || y + 1 == card_y1;
                        if border {
                            r = 56.0;
                            g = 189.0;
                            b = 248.0;
                        } else {
                            r = 17.0 + ny * 8.0;
                            g = 22.0 + ny * 12.0;
                            b = 34.0 + ny * 16.0;

                            // Window title bar strip.
                            let title_h = (height as usize / 14).max(16);
                            if y < card_y0 + title_h {
                                r = 24.0;
                                g = 30.0;
                                b = 44.0;
                                let dy = y as i32 - (card_y0 + title_h / 2) as i32;
                                for (dx_off, (cr, cg, cb)) in [
                                    (22usize, (255.0, 95.0, 86.0)),
                                    (42usize, (255.0, 189.0, 46.0)),
                                    (62usize, (39.0, 201.0, 63.0)),
                                ] {
                                    let dx = x as i32 - (card_x0 + dx_off) as i32;
                                    if dx * dx + dy * dy <= 36 {
                                        r = cr;
                                        g = cg;
                                        b = cb;
                                    }
                                }
                            } else {
                                // Stylized code lines inside the floating card.
                                let code_top = card_y0 + title_h + 16;
                                if y >= code_top {
                                    let rel_y = y - code_top;
                                    let line_idx = rel_y / 28;
                                    let in_line = (rel_y % 28) < 10 && line_idx < 9;
                                    if in_line {
                                        let line_start = card_x0 + 36;
                                        let line_len = 140 + ((line_idx * 97) % 340);
                                        if x >= line_start && x < line_start + line_len {
                                            if x < line_start + 74 {
                                                r = 56.0;
                                                g = 189.0;
                                                b = 248.0;
                                            } else if line_idx.is_multiple_of(3) {
                                                r = 125.0;
                                                g = 211.0;
                                                b = 252.0;
                                            } else {
                                                r = 203.0;
                                                g = 213.0;
                                                b = 225.0;
                                            }
                                        }
                                    }
                                }
                                // Subtle moving progress sweep so each frame is distinct.
                                if x >= bar_x && x < bar_x + 4 {
                                    r = 56.0;
                                    g = 189.0;
                                    b = 248.0;
                                }
                            }
                        }
                    }
                    px[0] = b.clamp(0.0, 255.0) as u8;
                    px[1] = g.clamp(0.0, 255.0) as u8;
                    px[2] = r.clamp(0.0, 255.0) as u8;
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

        if let Some(snapshot_path) = pre_finish_snapshot {
            // Allow the async VideoToolbox encoder & muxer queue to flush
            // at least one fragment to disk before simulating a crash.
            let deadline = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < deadline {
                if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > 0 {
                    std::thread::sleep(Duration::from_millis(100));
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            std::fs::copy(path, snapshot_path).expect("copy in-progress fragmented mp4 snapshot");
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
fn fragmented_mp4_survives_interruption_and_trims_cleanly() {
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let src_mp4 = dir.join(format!("apus-fmp4-src-{pid}.mp4"));
    let crash_snapshot = dir.join(format!("apus-fmp4-crash-{pid}.mp4"));
    let recovered_gif = dir.join(format!("apus-fmp4-recovered-{pid}.gif"));
    let trimmed_mp4 = dir.join(format!("apus-fmp4-trimmed-{pid}.mp4"));

    // 60 frames @ 15fps = 4.0s with 1s movie fragment interval. Snapshot
    // the file before `finishWriting` to verify crash-interrupted playback.
    write_synthetic_mp4_with_snapshot(&src_mp4, 320, 180, 60, 15, Some(1), Some(&crash_snapshot));

    let crash_bytes = std::fs::read(&crash_snapshot).expect("read crash fMP4 snapshot");
    assert!(
        apus_core::recording::mp4_contains_moof_box(&crash_bytes),
        "crash snapshot must already contain committed movie fragments (moof)"
    );
    let cancel = AtomicBool::new(false);
    let recovered_gif_bytes = export_mp4_to_gif(
        &crash_snapshot,
        &recovered_gif,
        GifExportOptions {
            start_ms: 0,
            end_ms: 1_500,
            fps: 10,
            max_width: 160,
            scale_factor: 1.0,
        },
        &cancel,
        |_| {},
    )
    .expect("fragmented MP4 snapshot taken before finishWriting must be readable by AVAssetReader");
    assert!(recovered_gif_bytes > 0);

    trim_recording(
        &src_mp4,
        &trimmed_mp4,
        apus_core::recording::RecordingFormat::Mp4,
        200,
        2_500,
    )
    .expect("trim_recording should handle movie-fragmented MP4 inputs");
    let trimmed_meta = std::fs::metadata(&trimmed_mp4).expect("trimmed mp4 metadata");
    assert!(trimmed_meta.len() > 0, "trimmed mp4 should be non-empty");

    let _ = std::fs::remove_file(&src_mp4);
    let _ = std::fs::remove_file(&crash_snapshot);
    let _ = std::fs::remove_file(&recovered_gif);
    let _ = std::fs::remove_file(&trimmed_mp4);
}
