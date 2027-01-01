//! Offline 2-Pass MP4-to-GIF transcoding via `AVAssetReader`, Lanczos-3
//! downsampling, and Oklab/Wu global + local-fallback palette quantization.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use apus_core::coords::PhysicalSize;
use apus_core::gif_quant::{
    GIF_PALETTE_DRIFT_OKLAB_THRESHOLD, GIF_TRANSPARENT_INDEX, GifHistogramAccumulator,
    GifPaletteQuantizer,
};
use apus_core::image::{
    RgbaImageData, downsample_bgra_2x_box_strided, downsample_rgba_lanczos3,
    resize_bgra_strided_to_rgba, swap_red_blue_in_place,
};
use apus_core::recording::{
    compute_gif_delta_patch_into, compute_gif_output_size, even_physical_dimensions,
};
use objc2::runtime::AnyObject;
use objc2_av_foundation::{
    AVAsset, AVAssetReader, AVAssetReaderTrackOutput, AVMediaTypeVideo, AVURLAsset,
};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags, CMTimeRange};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferPixelFormatTypeKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{NSDictionary, NSNumber, NSString};

use crate::GifExportOptions;
use crate::error::PlatformError;
use crate::macos::av_compat;

/// Per-channel RGB `abs_diff` threshold for skipping visually identical GIF
/// pixels during delta-patch extraction. A value of `2` suppresses ±1/±2
/// H.264/VideoToolbox compression and chroma rounding noise while still
/// emitting tight patches for `>= 3`-level UI/border updates.
const GIF_DELTA_THRESHOLD: u8 = 2;

/// Frame cache limits for skipping the Pass-2 MP4 decode on small-region or
/// very short clips. High-resolution captures (e.g. 1920x963 RGBA ~ 7.4 MiB/frame)
/// intentionally exceed the 24 MiB budget and re-decode in Pass 2 so peak RAM
/// stays tightly bounded.
const GIF_PASS_CACHE_MAX_FRAMES: usize = 90;
const GIF_PASS_CACHE_MAX_BYTES: usize = 24 * 1024 * 1024;

/// Maps an RGBA8 keyframe or delta patch onto `global_quant` in `O(1)` per
/// pixel via its 256 KB 6-bit 3D Oklab LUT. If a scene change causes mean
/// squared Oklab error to exceed [`GIF_PALETTE_DRIFT_OKLAB_THRESHOLD`], falls
/// back to a fresh local palette for that frame so colors remain accurate.
pub(super) fn build_quantized_gif_frame(
    global_quant: &GifPaletteQuantizer,
    rgba: &[u8],
    width: u16,
    height: u16,
    left: u16,
    top: u16,
) -> gif::Frame<'static> {
    let mapped = global_quant.map_rgba(rgba, width, height);
    let (indices, local_palette, has_trans) =
        if mapped.mean_oklab_sq_error > GIF_PALETTE_DRIFT_OKLAB_THRESHOLD {
            let local = GifPaletteQuantizer::from_rgba(rgba);
            let remapped = local.map_rgba(rgba, width, height);
            (
                remapped.indices,
                Some(local.palette_rgb().to_vec()),
                remapped.has_transparency,
            )
        } else {
            (mapped.indices, None, mapped.has_transparency)
        };

    let transparent = has_trans.then_some(GIF_TRANSPARENT_INDEX);
    let mut frame = gif::Frame::from_indexed_pixels(width, height, indices, transparent);
    frame.left = left;
    frame.top = top;
    frame.palette = local_palette;
    frame.dispose = gif::DisposalMethod::Keep;
    frame
}

fn read_mp4_frames_in_range(
    src_mp4: &Path,
    options: GifExportOptions,
    cancel: &AtomicBool,
    mut on_frame: impl FnMut(Vec<u8>, PhysicalSize, u64, f32) -> Result<(), PlatformError>,
) -> Result<Option<PhysicalSize>, PlatformError> {
    objc2::rc::autoreleasepool(|_| {
        let start_ms = options.start_ms;
        let end_ms = options.end_ms;
        let max_width = options.max_width.max(64);
        let scale_factor = options.scale_factor;
        let url = crate::macos::file_url_from_path(src_mp4);
        let fps = options.fps.clamp(4, 30);
        let step_ms = (1_000.0 / f64::from(fps)).max(16.0);
        let span_ms = end_ms.saturating_sub(start_ms).max(1) as f64;

        // SAFETY: Standard AVFoundation `AVAssetReader` + `AVAssetReaderTrackOutput`
        // sequential hardware video decoding on a background thread.
        unsafe {
            let asset = AVURLAsset::URLAssetWithURL_options(&url, None);
            let asset_ref: &AVAsset = &asset;
            let Some(video_type) = AVMediaTypeVideo else {
                return Err(PlatformError::Backend(
                    "AVMediaTypeVideo constant unavailable".into(),
                ));
            };
            let tracks = av_compat::asset_tracks_with_media_type(asset_ref, video_type);
            let Some(video_track) = tracks.firstObject() else {
                return Err(PlatformError::Backend(
                    "no video track found in MP4 for GIF export".into(),
                ));
            };

            let reader = AVAssetReader::assetReaderWithAsset_error(asset_ref).map_err(|e| {
                PlatformError::Backend(format!(
                    "failed to create AVAssetReader: {}",
                    e.localizedDescription()
                ))
            })?;

            let start_cm = CMTime {
                value: (start_ms as i64) * 600 / 1_000,
                timescale: 600,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            let dur_cm = CMTime {
                value: (end_ms.saturating_sub(start_ms) as i64) * 600 / 1_000,
                timescale: 600,
                flags: CMTimeFlags::Valid,
                epoch: 0,
            };
            reader.setTimeRange(CMTimeRange {
                start: start_cm,
                duration: dur_cm,
            });

            let (rot_w, rot_h) = av_compat::video_track_display_size(&video_track);
            let nat_w = rot_w.round() as u32;
            let nat_h = rot_h.round() as u32;
            let hw_target = (nat_w > 0 && nat_h > 0).then(|| {
                even_physical_dimensions(compute_gif_output_size(
                    PhysicalSize::new(nat_w, nat_h),
                    scale_factor,
                    max_width,
                ))
            });

            let px_key: &NSString =
                &*(kCVPixelBufferPixelFormatTypeKey as *const _ as *const NSString);
            let px_val = NSNumber::new_u32(kCVPixelFormatType_32BGRA);
            // Decode at native resolution and perform 2x box + Lanczos-3 downscaling
            // in software so GIF UI text stays sharp instead of using hardware bilinear.
            let keys = [px_key];
            let vals: [&AnyObject; 1] = [&px_val];
            let output_settings = NSDictionary::from_slices(&keys, &vals);

            let track_output =
                AVAssetReaderTrackOutput::assetReaderTrackOutputWithTrack_outputSettings(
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
                    "AVAssetReader failed to start: {err_msg}"
                )));
            }

            let mut next_target_ms = start_ms as f64;
            let mut resolved_out_size: Option<PhysicalSize> = None;

            loop {
                if cancel.load(Ordering::Relaxed) {
                    reader.cancelReading();
                    return Err(PlatformError::Backend("GIF export cancelled".into()));
                }

                let step_result = objc2::rc::autoreleasepool(|_| -> Result<bool, PlatformError> {
                    let Some(sample_buf) = track_output.copyNextSampleBuffer() else {
                        return Ok(false);
                    };

                    let pts = CMSampleBuffer::presentation_time_stamp(&sample_buf);
                    let pts_ms = if pts.timescale > 0 && pts.value >= 0 {
                        (pts.value as f64 / f64::from(pts.timescale)) * 1_000.0
                    } else {
                        next_target_ms
                    };

                    if pts_ms + 2.0 < next_target_ms {
                        return Ok(true);
                    }
                    while next_target_ms <= pts_ms + 2.0 {
                        next_target_ms += step_ms;
                    }

                    let Some(img_buf) = CMSampleBuffer::image_buffer(&sample_buf) else {
                        return Ok(true);
                    };

                    let converted =
                        if CVPixelBufferLockBaseAddress(&img_buf, CVPixelBufferLockFlags::ReadOnly)
                            == 0
                        {
                            let src_w = CVPixelBufferGetWidth(&img_buf) as u32;
                            let src_h = CVPixelBufferGetHeight(&img_buf) as u32;
                            let bpr = CVPixelBufferGetBytesPerRow(&img_buf);
                            let base = CVPixelBufferGetBaseAddress(&img_buf);

                            let frame = if !base.is_null()
                                && src_w > 0
                                && src_h > 0
                                && bpr >= (src_w as usize) * 4
                            {
                                let out_size = *resolved_out_size.get_or_insert_with(|| {
                                    let target = hw_target.unwrap_or_else(|| {
                                        even_physical_dimensions(compute_gif_output_size(
                                            PhysicalSize::new(src_w, src_h),
                                            scale_factor,
                                            max_width,
                                        ))
                                    });
                                    let hw_scaled = src_w == target.width && src_h == target.height;
                                    tracing::info!(
                                        src_w,
                                        src_h,
                                        target_w = target.width,
                                        target_h = target.height,
                                        hw_scaled,
                                        "AVAssetReader GIF decode dimensions"
                                    );
                                    target
                                });
                                let total_len = bpr.saturating_mul(src_h as usize);
                                let src_slice =
                                    std::slice::from_raw_parts(base.cast::<u8>(), total_len);
                                convert_bgra_strided_to_lanczos3_rgba(
                                    src_slice,
                                    PhysicalSize::new(src_w, src_h),
                                    bpr,
                                    out_size,
                                )
                            } else {
                                None
                            };
                            CVPixelBufferUnlockBaseAddress(
                                &img_buf,
                                CVPixelBufferLockFlags::ReadOnly,
                            );
                            frame
                        } else {
                            None
                        };

                    if let Some(img) = converted {
                        let rel = ((pts_ms - start_ms as f64) / span_ms).clamp(0.0, 1.0) as f32;
                        on_frame(img.rgba, img.size, pts_ms.round().max(0.0) as u64, rel)?;
                    }
                    Ok(true)
                });

                match step_result {
                    Ok(true) => continue,
                    Ok(false) => break,
                    Err(err) => {
                        reader.cancelReading();
                        return Err(err);
                    }
                }
            }

            Ok(resolved_out_size)
        }
    })
}

/// Converts a strided BGRA8 pixel buffer into a sharp RGBA8 image at `dst_size`.
///
/// Uses an exact 2:1 integer box-average pass first when downscaling >= 2x (cutting
/// pixel count 4x while eliminating high-frequency shimmer), followed by
/// separable Lanczos-3 resampling for crisp Retina UI text in GIFs.
fn convert_bgra_strided_to_lanczos3_rgba(
    src_bgra: &[u8],
    src_size: PhysicalSize,
    src_bytes_per_row: usize,
    dst_size: PhysicalSize,
) -> Option<RgbaImageData> {
    if src_size == dst_size {
        return resize_bgra_strided_to_rgba(src_bgra, src_size, src_bytes_per_row, dst_size);
    }
    if src_size.width >= dst_size.width.saturating_mul(2)
        && src_size.height >= dst_size.height.saturating_mul(2)
        && let Some(half) = downsample_bgra_2x_box_strided(src_bgra, src_size, src_bytes_per_row)
    {
        if half.size == dst_size {
            return Some(half);
        }
        return downsample_rgba_lanczos3(&half.rgba, half.size, dst_size).or_else(|| {
            resize_bgra_strided_to_rgba(src_bgra, src_size, src_bytes_per_row, dst_size)
        });
    }

    let sw = src_size.width as usize;
    let sh = src_size.height as usize;
    let min_row_bytes = sw.checked_mul(4)?;
    if sw == 0 || sh == 0 || src_bytes_per_row < min_row_bytes {
        return None;
    }
    let required = (sh - 1)
        .checked_mul(src_bytes_per_row)?
        .checked_add(min_row_bytes)?;
    if src_bgra.len() < required {
        return None;
    }
    let mut rgba = Vec::with_capacity(min_row_bytes.checked_mul(sh)?);
    for y in 0..sh {
        let off = y * src_bytes_per_row;
        rgba.extend_from_slice(&src_bgra[off..off + min_row_bytes]);
    }
    swap_red_blue_in_place(&mut rgba);
    downsample_rgba_lanczos3(&rgba, src_size, dst_size)
        .or_else(|| resize_bgra_strided_to_rgba(src_bgra, src_size, src_bytes_per_row, dst_size))
}

/// Transcodes `[options.start_ms, options.end_ms]` of `src_mp4` into an
/// optimized 2-Pass Oklab/Wu animated GIF at `dst_gif`.
pub fn export_mp4_to_gif(
    src_mp4: &Path,
    dst_gif: &Path,
    options: GifExportOptions,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(f32),
) -> Result<u64, PlatformError> {
    if options.end_ms <= options.start_ms {
        return Err(PlatformError::Backend(
            "invalid GIF export range: end must exceed start".into(),
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(PlatformError::Backend("GIF export cancelled".into()));
    }

    let fps = options.fps.clamp(4, 30);
    let max_width = options.max_width.max(64);
    let default_delay_cs = ((100.0 / f64::from(fps)).round() as u16).clamp(3, 50);

    // Pass 1: Build global multi-frame histogram (and cache short clips).
    let mut acc = GifHistogramAccumulator::new();
    let mut cached: Option<Vec<(Vec<u8>, u64)>> = Some(Vec::with_capacity(64));
    let mut cached_bytes = 0_usize;
    let mut frame_count = 0_usize;

    let clamped_opts = GifExportOptions {
        fps,
        max_width,
        ..options
    };
    let out_size_opt =
        read_mp4_frames_in_range(src_mp4, clamped_opts, cancel, |rgba, _size, pts_ms, rel| {
            acc.add_frame_sampled(&rgba, 4);
            frame_count += 1;
            if let Some(buf) = cached.as_mut() {
                if buf.len() < GIF_PASS_CACHE_MAX_FRAMES
                    && cached_bytes.saturating_add(rgba.len()) <= GIF_PASS_CACHE_MAX_BYTES
                {
                    cached_bytes += rgba.len();
                    buf.push((rgba, pts_ms));
                } else {
                    cached = None;
                }
            }
            on_progress((rel * 0.35).clamp(0.0, 0.35));
            Ok(())
        })?;

    if cancel.load(Ordering::Relaxed) {
        return Err(PlatformError::Backend("GIF export cancelled".into()));
    }

    let Some(out_size) = out_size_opt else {
        return Err(PlatformError::Backend(
            "no video frames decoded in selected range".into(),
        ));
    };
    if frame_count == 0 {
        return Err(PlatformError::Backend(
            "no video frames decoded in selected range".into(),
        ));
    }

    let global_quant = acc.build_quantizer();
    let out_w = out_size.width as u16;
    let out_h = out_size.height as u16;

    // Pass 2: Encode delta-compressed GIF with global Oklab/Wu palette.
    let write_res: Result<(), PlatformError> = (|| {
        let file = File::create(dst_gif).map_err(|e| {
            PlatformError::Backend(format!("failed to create {}: {e}", dst_gif.display()))
        })?;
        let mut encoder = gif::Encoder::new(
            BufWriter::new(file),
            out_w,
            out_h,
            global_quant.palette_rgb(),
        )
        .map_err(|e| PlatformError::Backend(format!("failed to init GIF encoder: {e}")))?;
        encoder
            .set_repeat(gif::Repeat::Infinite)
            .map_err(|e| PlatformError::Backend(format!("failed to set GIF repeat: {e}")))?;

        let mut prev_full: Option<Vec<u8>> = None;
        let mut pending: Option<(gif::Frame<'static>, u64)> = None;
        let mut delta_rgba: Vec<u8> = Vec::new();

        let mut push_frame = |rgba: Vec<u8>, pts_ms: u64, rel: f32| -> Result<(), PlatformError> {
            if cancel.load(Ordering::Relaxed) {
                return Err(PlatformError::Backend("GIF export cancelled".into()));
            }
            if let Some(ref prev) = prev_full {
                let Some((patch_left, patch_top, patch_w, patch_h)) = compute_gif_delta_patch_into(
                    prev,
                    &rgba,
                    u32::from(out_w),
                    u32::from(out_h),
                    GIF_DELTA_THRESHOLD,
                    &mut delta_rgba,
                ) else {
                    on_progress((0.35 + rel * 0.65).clamp(0.35, 0.99));
                    return Ok(());
                };
                if let Some((mut prev_frame, prev_pts)) = pending.take() {
                    let dt_cs = ((pts_ms.saturating_sub(prev_pts)) / 10).clamp(2, 6_000) as u16;
                    prev_frame.delay = dt_cs;
                    encoder.write_frame(&prev_frame).map_err(|e| {
                        PlatformError::Backend(format!("GIF frame write failed: {e}"))
                    })?;
                }
                let next_frame = build_quantized_gif_frame(
                    &global_quant,
                    &delta_rgba,
                    patch_w,
                    patch_h,
                    patch_left,
                    patch_top,
                );
                prev_full = Some(rgba);
                pending = Some((next_frame, pts_ms));
            } else {
                let first_frame =
                    build_quantized_gif_frame(&global_quant, &rgba, out_w, out_h, 0, 0);
                prev_full = Some(rgba);
                pending = Some((first_frame, pts_ms));
            }
            on_progress((0.35 + rel * 0.65).clamp(0.35, 0.99));
            Ok(())
        };

        if let Some(frames) = cached {
            let total = frames.len().max(1) as f32;
            for (idx, (rgba, pts_ms)) in frames.into_iter().enumerate() {
                push_frame(rgba, pts_ms, (idx + 1) as f32 / total)?;
            }
        } else {
            read_mp4_frames_in_range(src_mp4, clamped_opts, cancel, |rgba, _size, pts_ms, rel| {
                push_frame(rgba, pts_ms, rel)
            })?;
        }

        if let Some((mut last_frame, last_pts)) = pending.take() {
            let tail_cs = ((options.end_ms.saturating_sub(last_pts)) / 10)
                .max(u64::from(default_delay_cs))
                .clamp(3, 6_000) as u16;
            last_frame.delay = tail_cs;
            encoder
                .write_frame(&last_frame)
                .map_err(|e| PlatformError::Backend(format!("GIF final write failed: {e}")))?;
        }

        let mut writer = encoder
            .into_inner()
            .map_err(|e| PlatformError::Backend(format!("GIF finish failed: {e}")))?;
        writer
            .flush()
            .map_err(|e| PlatformError::Backend(format!("GIF flush failed: {e}")))?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(dst_gif);
        return Err(err);
    }
    if cancel.load(Ordering::Relaxed) {
        let _ = std::fs::remove_file(dst_gif);
        return Err(PlatformError::Backend("GIF export cancelled".into()));
    }

    on_progress(1.0);
    let size = std::fs::metadata(dst_gif).map_or(0, |m| m.len());
    Ok(size)
}

#[cfg(test)]
mod tests {
    use apus_core::gif_quant::{oklab_sq_dist, srgb_to_oklab};
    use apus_core::recording::compute_gif_delta_patch;

    use super::*;

    fn mean_and_max_oklab_de(src_rgba: &[u8], indices: &[u8], palette_rgb: &[u8]) -> (f64, f64) {
        let mut sum = 0.0_f64;
        let mut max_de = 0.0_f64;
        let mut count = 0_usize;
        for (px, &idx) in src_rgba.as_chunks::<4>().0.iter().zip(indices.iter()) {
            if px[3] < 128 {
                continue;
            }
            let pr = palette_rgb[usize::from(idx) * 3];
            let pg = palette_rgb[usize::from(idx) * 3 + 1];
            let pb = palette_rgb[usize::from(idx) * 3 + 2];
            let de = f64::from(oklab_sq_dist(
                srgb_to_oklab(px[0], px[1], px[2]),
                srgb_to_oklab(pr, pg, pb),
            ))
            .sqrt();
            sum += de;
            max_de = max_de.max(de);
            count += 1;
        }
        (sum / count.max(1) as f64, max_de)
    }

    fn make_dark_ui_frame(w: u16, h: u16) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for y in 0..h {
            for x in 0..w {
                if y < h / 3 {
                    rgba.extend_from_slice(&[0x1E, 0x1F, 0x20, 255]);
                } else if y < (h * 2) / 3 {
                    if x == 1 || x == w - 2 {
                        rgba.extend_from_slice(&[0x3E, 0x41, 0x45, 255]);
                    } else {
                        rgba.extend_from_slice(&[0x28, 0x2A, 0x2C, 255]);
                    }
                } else if x < w / 4 {
                    rgba.extend_from_slice(&[34, 197, 94, 255]);
                } else {
                    rgba.extend_from_slice(&[0x33, 0x35, 0x37, 255]);
                }
            }
        }
        rgba
    }

    fn make_warm_scene_frame(w: u16, h: u16) -> Vec<u8> {
        let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
        for y in 0..h {
            for x in 0..w {
                let r = 240_u8;
                let g = (100 + (u32::from(y) * 110 / u32::from(h.max(1)))) as u8;
                let b = (20 + (u32::from(x) * 40 / u32::from(w.max(1)))) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
        rgba
    }

    #[test]
    fn gif_frame_scene_change_rebuilds_local_palette_accurately() {
        let (w, h) = (64_u16, 48_u16);
        let dark = make_dark_ui_frame(w, h);
        let warm = make_warm_scene_frame(w, h);

        let global_quant = GifPaletteQuantizer::from_rgba(&dark);
        let global_pal = global_quant.palette_rgb().to_vec();

        // Dark frame fits global palette with zero local rebuild.
        let dark_frame = build_quantized_gif_frame(&global_quant, &dark, w, h, 0, 0);
        assert!(dark_frame.palette.is_none());
        let (dark_mean, dark_max) = mean_and_max_oklab_de(&dark, &dark_frame.buffer, &global_pal);
        assert!(dark_mean < 1e-6, "dark frame mean dE={dark_mean}");
        assert!(dark_max < 1e-6, "dark frame max dE={dark_max}");

        // Sudden warm scene triggers local palette rebuild with tight color fidelity.
        let warm_frame = build_quantized_gif_frame(&global_quant, &warm, w, h, 0, 0);
        let local_pal = warm_frame
            .palette
            .as_deref()
            .expect("scene change must emit a local palette");
        let (warm_mean, warm_max) = mean_and_max_oklab_de(&warm, &warm_frame.buffer, local_pal);
        eprintln!(
            "recorder::gif scene_change: dark_mean_dE={dark_mean:.6} warm_local_mean_dE={warm_mean:.6} warm_local_max_dE={warm_max:.6}"
        );
        assert!(warm_mean < 0.015, "warm local mean dE={warm_mean}");
        assert!(warm_max < 0.05, "warm local max dE={warm_max}");
    }

    #[test]
    fn gif_delta_threshold_suppresses_noise_and_emits_transparent_patch() {
        let (w, h) = (64_u16, 48_u16);
        let base = make_dark_ui_frame(w, h);
        let quant = GifPaletteQuantizer::from_rgba(&base);

        // Identical frame is skipped.
        assert!(
            compute_gif_delta_patch(
                &base,
                &base,
                u32::from(w),
                u32::from(h),
                GIF_DELTA_THRESHOLD
            )
            .is_none()
        );

        // ±1 and ±2 noise across the whole frame are suppressed by GIF_DELTA_THRESHOLD = 2.
        for amp in [1_i16, 2_i16] {
            let mut noisy = base.clone();
            for (i, px) in noisy.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let d = if i % 2 == 0 { amp } else { -amp };
                px[0] = (i16::from(px[0]) + d).clamp(0, 255) as u8;
                px[1] = (i16::from(px[1]) - d).clamp(0, 255) as u8;
                px[2] = (i16::from(px[2]) + d).clamp(0, 255) as u8;
            }
            assert!(
                compute_gif_delta_patch(
                    &base,
                    &noisy,
                    u32::from(w),
                    u32::from(h),
                    GIF_DELTA_THRESHOLD
                )
                .is_none(),
                "±{amp} noise must be suppressed by GIF_DELTA_THRESHOLD={GIF_DELTA_THRESHOLD}"
            );
        }

        // Real UI change (4×4 badge update, Δ >= 3) emits tight delta patch with transparency.
        let mut updated = base.clone();
        for y in 10..14_usize {
            for x in 12..16_usize {
                if (x + y) % 2 == 0 {
                    let off = (y * usize::from(w) + x) * 4;
                    updated[off] = 0x1E + 3;
                }
            }
        }
        let patch = compute_gif_delta_patch(
            &base,
            &updated,
            u32::from(w),
            u32::from(h),
            GIF_DELTA_THRESHOLD,
        )
        .expect("±3 badge update must emit a delta patch");
        assert_eq!(
            (patch.left, patch.top, patch.width, patch.height),
            (12, 10, 4, 4)
        );
        let frame = build_quantized_gif_frame(
            &quant,
            &patch.rgba,
            patch.width,
            patch.height,
            patch.left,
            patch.top,
        );
        assert_eq!(frame.transparent, Some(GIF_TRANSPARENT_INDEX));
        assert!(
            frame.buffer.contains(&GIF_TRANSPARENT_INDEX),
            "unchanged pixels inside delta patch must stay transparent"
        );
        assert_eq!(frame.dispose, gif::DisposalMethod::Keep);
    }

    #[test]
    fn gif_quantized_dark_ui_frame_preserves_exact_neutral_grays() {
        let (w, h) = (64_u16, 48_u16);
        let dark = make_dark_ui_frame(w, h);
        let quant = GifPaletteQuantizer::from_rgba(&dark);
        let frame = build_quantized_gif_frame(&quant, &dark, w, h, 0, 0);
        let pal = quant.palette_rgb();
        assert!(frame.palette.is_none());
        assert!(frame.transparent.is_none());

        for (px, &idx) in dark.as_chunks::<4>().0.iter().zip(frame.buffer.iter()) {
            let got = [
                pal[usize::from(idx) * 3],
                pal[usize::from(idx) * 3 + 1],
                pal[usize::from(idx) * 3 + 2],
            ];
            assert_eq!(got, [px[0], px[1], px[2]]);
        }
    }
}
