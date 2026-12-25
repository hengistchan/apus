//! Fast progressive preview frame decoding for recorded `.mp4` and `.gif` files.

use std::path::Path;

use apus_core::coords::PhysicalSize;
use apus_core::image::resize_bgra_strided_to_rgba;
use apus_core::recording::{compute_gif_output_size, even_physical_dimensions};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAsset, AVAssetImageGenerator, AVAssetReader, AVAssetReaderTrackOutput, AVMediaTypeVideo,
    AVURLAsset,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGImage;
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString, NSURL};

use crate::error::PlatformError;
use crate::macos::av_compat;
use crate::macos::capture::cg_image_to_rgba;
use crate::traits::PreviewFrame;

/// invoking `on_frame` immediately as each frame is decoded.
pub fn load_recording_preview_stream(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    mut on_frame: impl FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    decode_mp4_preview_stream(path, max_width, max_frames, &mut on_frame)
}

/// Convenience wrapper collecting all decoded preview frames into a `Vec`.
pub fn load_recording_preview_frames(
    path: &Path,
    max_width: u32,
    max_frames: usize,
) -> Result<Vec<PreviewFrame>, PlatformError> {
    let mut frames = Vec::new();
    load_recording_preview_stream(path, max_width, max_frames, |frame| {
        frames.push(frame);
        true
    })?;
    Ok(frames)
}

fn decode_mp4_preview_stream(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    objc2::rc::autoreleasepool(|_| {
        decode_mp4_preview_stream_inner(path, max_width, max_frames, on_frame)
    })
}

fn decode_mp4_preview_stream_inner(
    path: &Path,
    max_width: u32,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<u64, PlatformError> {
    let ns_path = NSString::from_str(&path.to_string_lossy());
    let url = NSURL::fileURLWithPath(&ns_path);
    let max_dim = f64::from(max_width.max(320));

    // SAFETY: `AVURLAsset` is a standard thread-safe AVFoundation class.
    let duration_secs = unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
        let asset_ref: &AVAsset = &asset;
        let duration_cm = av_compat::asset_duration(asset_ref);
        if duration_cm.timescale > 0 {
            (duration_cm.value as f64 / f64::from(duration_cm.timescale)).max(0.1)
        } else {
            1.0
        }
    };
    let duration_ms = (duration_secs * 1_000.0).round().max(1.0) as u64;

    if let Ok(emitted) = decode_mp4_preview_stream_via_reader(
        &url,
        duration_secs,
        max_width.max(320),
        max_frames.max(1),
        on_frame,
    ) && emitted > 0
    {
        return Ok(duration_ms);
    }

    // Fallback: `AVAssetImageGenerator` with relaxed tolerance when `AVAssetReader`
    // is unavailable for an exotic container.
    // SAFETY: `AVURLAsset` and `AVAssetImageGenerator` are standard thread-safe
    // AVFoundation classes; `copyCGImageAtTime_actualTime_error` returns a
    // retained `CGImage` when successful.
    unsafe {
        let asset = AVURLAsset::assetWithURL(&url);
        let asset_ref: &AVAsset = &asset;
        let generator = AVAssetImageGenerator::assetImageGeneratorWithAsset(asset_ref);
        generator.setAppliesPreferredTrackTransform(true);
        generator.setMaximumSize(CGSize::new(max_dim, max_dim));
        let tolerance = CMTime {
            value: 200, // ±333ms so sparse-keyframe VFR recordings still yield frames
            timescale: 600,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        generator.setRequestedTimeToleranceBefore(tolerance);
        generator.setRequestedTimeToleranceAfter(tolerance);

        let target_count = ((duration_secs * 15.0).ceil() as usize).clamp(1, max_frames.max(1));
        let step_secs = if target_count > 1 {
            duration_secs / (target_count as f64)
        } else {
            duration_secs
        };
        let delay_ms = ((step_secs * 1000.0).round() as u64).max(16);

        for i in 0..target_count {
            let t_secs = (i as f64) * step_secs;
            let req_time = CMTime {
                value: (t_secs * 600.0).round() as i64,
                timescale: 600,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            let keep_going = objc2::rc::autoreleasepool(|_| {
                let cg_res = av_compat::generator_copy_cg_image(&generator, req_time);
                let Ok(cg_img) = cg_res else {
                    return true;
                };
                let w = CGImage::width(Some(&cg_img)) as u32;
                let h = CGImage::height(Some(&cg_img)) as u32;
                if w == 0 || h == 0 {
                    return true;
                }
                let phys = PhysicalSize::new(w, h);
                if let Ok((pixels, _)) = cg_image_to_rgba(&cg_img, phys) {
                    return on_frame(PreviewFrame {
                        size: phys,
                        rgba: pixels,
                        delay_ms,
                    });
                }
                true
            });
            if !keep_going {
                break;
            }
        }
        Ok(duration_ms)
    }
}

/// Sequential single-pass `AVAssetReader` preview decoder that handles
/// variable-frame-rate `SCRecordingOutput` MP4s without `AVAssetImageGenerator`
/// keyframe/tolerance misses.
fn decode_mp4_preview_stream_via_reader(
    url: &NSURL,
    duration_secs: f64,
    max_width: u32,
    max_frames: usize,
    on_frame: &mut dyn FnMut(PreviewFrame) -> bool,
) -> Result<usize, PlatformError> {
    // SAFETY: Standard AVFoundation `AVAssetReader` + `AVAssetReaderTrackOutput`
    // sequential video decoding and `CVPixelBuffer` locking on a background thread.
    objc2::rc::autoreleasepool(|_| unsafe {
        let asset = AVURLAsset::URLAssetWithURL_options(url, None);
        let asset_ref: &AVAsset = &asset;
        let Some(video_type) = AVMediaTypeVideo else {
            return Err(PlatformError::Backend(
                "AVMediaTypeVideo constant unavailable".into(),
            ));
        };
        let tracks = av_compat::asset_tracks_with_media_type(asset_ref, video_type);
        let Some(video_track) = tracks.firstObject() else {
            return Err(PlatformError::Backend(
                "no video track found in MP4 for preview".into(),
            ));
        };

        let reader = AVAssetReader::assetReaderWithAsset_error(asset_ref).map_err(|e| {
            PlatformError::Backend(format!(
                "failed to create preview AVAssetReader: {}",
                e.localizedDescription()
            ))
        })?;

        let (rot_w, rot_h) = av_compat::video_track_display_size(&video_track);
        let nat_w = rot_w.round() as u32;
        let nat_h = rot_h.round() as u32;
        let hw_target = (nat_w > 0 && nat_h > 0).then(|| {
            even_physical_dimensions(compute_gif_output_size(
                PhysicalSize::new(nat_w, nat_h),
                1.0,
                max_width,
            ))
        });

        let px_key: &NSString = &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
        let px_val = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
        let output_settings = if let Some(target) = hw_target {
            let w_key: &NSString = &*(kCVPixelBufferWidthKey as *const _ as *const NSString);
            let h_key: &NSString = &*(kCVPixelBufferHeightKey as *const _ as *const NSString);
            let w_val = NSNumber::new_u32(target.width);
            let h_val = NSNumber::new_u32(target.height);
            let keys = [px_key, w_key, h_key];
            let vals: [&AnyObject; 3] = [&px_val, &w_val, &h_val];
            NSDictionary::from_slices(&keys, &vals)
        } else {
            let keys = [px_key];
            let vals: [&AnyObject; 1] = [&px_val];
            NSDictionary::from_slices(&keys, &vals)
        };

        let track_output = AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
            &video_track,
            Some(&output_settings),
        );
        track_output.setAlwaysCopiesSampleData(false);
        reader.addOutput(&track_output);

        if !reader.startReading() {
            let err_msg = reader.error().map_or_else(
                || "unknown error".into(),
                |e| e.localizedDescription().to_string(),
            );
            return Err(PlatformError::Backend(format!(
                "preview AVAssetReader failed to start: {err_msg}"
            )));
        }

        let target_count = ((duration_secs * 15.0).ceil() as usize).clamp(1, max_frames.max(1));
        let step_ms = ((duration_secs * 1_000.0) / (target_count as f64)).max(16.0);
        let mut next_target_ms = 0.0_f64;
        let mut emitted = 0_usize;
        let mut pending: Option<(u64, PhysicalSize, Vec<u8>)> = None;
        let mut keep_going = true;

        while keep_going {
            let cont = objc2::rc::autoreleasepool(|_| -> bool {
                let Some(sample_buf) = track_output.copyNextSampleBuffer() else {
                    return false;
                };
                let pts = CMSampleBuffer::presentation_time_stamp(&sample_buf);
                let pts_ms = if pts.timescale > 0 && pts.value >= 0 {
                    ((pts.value as f64 / f64::from(pts.timescale)) * 1_000.0).max(0.0)
                } else {
                    next_target_ms
                };
                if emitted > 0 && pts_ms + 2.0 < next_target_ms {
                    return true;
                }
                while next_target_ms <= pts_ms + 2.0 {
                    next_target_ms += step_ms;
                }

                let Some(img_buf) = CMSampleBuffer::image_buffer(&sample_buf) else {
                    return true;
                };
                let mut extracted: Option<(PhysicalSize, Vec<u8>)> = None;
                if CVPixelBufferLockBaseAddress(&img_buf, CVPixelBufferLockFlags::ReadOnly) == 0 {
                    let w = CVPixelBufferGetWidth(&img_buf) as u32;
                    let h = CVPixelBufferGetHeight(&img_buf) as u32;
                    let stride = CVPixelBufferGetBytesPerRow(&img_buf);
                    let base = CVPixelBufferGetBaseAddress(&img_buf).cast::<u8>();
                    if !base.is_null() && w > 0 && h > 0 && stride >= (w as usize) * 4 {
                        let out_size = hw_target.unwrap_or_else(|| {
                            even_physical_dimensions(compute_gif_output_size(
                                PhysicalSize::new(w, h),
                                1.0,
                                max_width,
                            ))
                        });
                        let src_bytes =
                            std::slice::from_raw_parts(base, stride.saturating_mul(h as usize));
                        let src_size = PhysicalSize::new(w, h);
                        if let Some(resized) =
                            resize_bgra_strided_to_rgba(src_bytes, src_size, stride, out_size)
                        {
                            extracted = Some((resized.size, resized.rgba));
                        }
                    }
                    let _ =
                        CVPixelBufferUnlockBaseAddress(&img_buf, CVPixelBufferLockFlags::ReadOnly);
                }

                let Some((out_size, rgba)) = extracted else {
                    return true;
                };
                let cur_ms = pts_ms.round() as u64;
                if let Some((prev_ms, prev_size, prev_rgba)) = pending.take() {
                    let delay_ms = cur_ms.saturating_sub(prev_ms).max(16);
                    emitted += 1;
                    if !on_frame(PreviewFrame {
                        size: prev_size,
                        rgba: prev_rgba,
                        delay_ms,
                    }) {
                        return false;
                    }
                }
                pending = Some((cur_ms, out_size, rgba));
                true
            });
            if !cont {
                keep_going = false;
            }
        }

        if keep_going && let Some((prev_ms, prev_size, prev_rgba)) = pending.take() {
            let tail_ms = ((duration_secs * 1_000.0).round() as u64)
                .saturating_sub(prev_ms)
                .max(step_ms.round() as u64);
            emitted += 1;
            let _ = on_frame(PreviewFrame {
                size: prev_size,
                rgba: prev_rgba,
                delay_ms: tail_ms.max(16),
            });
        }

        reader.cancelReading();
        Ok(emitted)
    })
}
