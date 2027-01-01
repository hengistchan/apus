//! Native macOS 15+ screen recording via `ScreenCaptureKit` (`SCStream` +
//! `AVAssetWriter`), offline 2-Pass MP4-to-GIF transcoding, and lossless MP4 trimming.

mod audio_meter;
mod delegate;
mod gif;
mod pause;
mod trim;
mod writer;

use std::sync::Arc;

use crate::error::PlatformError;
use crate::macos::capture::{
    MacScreenCapturer, build_display_content_filter, compute_display_signature,
};
use crate::traits::{ActiveRecording, RecordingRequest, ScreenCapturer, ScreenRecorder};

pub use gif::export_mp4_to_gif;
pub use trim::{trim_recording, trim_recording_with_gif_options};

use writer::start_mp4_recording;

/// Writes a synthetic H.264 `.mp4` fixture using `AVAssetWriter` for E2E tests and benchmarks.
///
/// Only compiled when the `test-helpers` Cargo feature is enabled.
#[cfg(feature = "test-helpers")]
#[doc(hidden)]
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
    use objc2_foundation::{NSDictionary, NSNumber, NSString};

    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    let url = crate::macos::file_url_from_path(path);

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
            fill_synthetic_frame_bgra(base, stride, width, height, frame_idx);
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

#[cfg(feature = "test-helpers")]
struct SyntheticCardBounds {
    x0: usize,
    x1: usize,
    y0: usize,
    y1: usize,
    height: u32,
    bar_x: usize,
}

/// Renders one synthetic BGRA8 frame into a locked `CVPixelBuffer`.
///
/// # Safety
/// `base` must point to a locked, writable buffer of at least `height * stride` bytes
/// where `stride >= width * 4`.
#[cfg(feature = "test-helpers")]
unsafe fn fill_synthetic_frame_bgra(
    base: *mut u8,
    stride: usize,
    width: u32,
    height: u32,
    frame_idx: u32,
) {
    let w_f = width.max(1) as f32;
    let h_f = height.max(1) as f32;
    let x0 = width as usize / 8;
    let x1 = width as usize * 7 / 8;
    let card = SyntheticCardBounds {
        x0,
        x1,
        y0: height as usize / 7,
        y1: height as usize * 6 / 7,
        height,
        bar_x: (x0 + ((frame_idx as usize * 24) % (x1 - x0).max(1))).min(x1.saturating_sub(4)),
    };
    for y in 0..height as usize {
        let ny = y as f32 / h_f;
        // SAFETY: Caller guarantees `base` is valid for `height * stride` bytes and `stride >= width * 4`.
        let row =
            unsafe { std::slice::from_raw_parts_mut(base.add(y * stride), width as usize * 4) };
        for (x, px) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (r, g, b) = synthetic_pixel_rgb(x, y, w_f, ny, &card);
            px[0] = b.clamp(0.0, 255.0) as u8;
            px[1] = g.clamp(0.0, 255.0) as u8;
            px[2] = r.clamp(0.0, 255.0) as u8;
            px[3] = 255;
        }
    }
}

#[cfg(feature = "test-helpers")]
fn synthetic_pixel_rgb(
    x: usize,
    y: usize,
    w_f: f32,
    ny: f32,
    card: &SyntheticCardBounds,
) -> (f32, f32, f32) {
    let nx = x as f32 / w_f;
    let glow = (1.0 - ((nx - 0.5) * (nx - 0.5) + (ny - 0.45) * (ny - 0.45)) * 2.4).max(0.0);
    let mut r = 10.0 + nx * 12.0 + glow * 16.0;
    let mut g = 14.0 + ny * 18.0 + glow * 46.0;
    let mut b = 26.0 + ny * 26.0 + glow * 88.0;

    let in_card = x >= card.x0 && x < card.x1 && y >= card.y0 && y < card.y1;
    if !in_card {
        return (r, g, b);
    }
    if x == card.x0 || x + 1 == card.x1 || y == card.y0 || y + 1 == card.y1 {
        return (56.0, 189.0, 248.0);
    }
    r = 17.0 + ny * 8.0;
    g = 22.0 + ny * 12.0;
    b = 34.0 + ny * 16.0;
    let title_h = (card.height as usize / 14).max(16);
    if y < card.y0 + title_h {
        r = 24.0;
        g = 30.0;
        b = 44.0;
        let dy = y as i32 - (card.y0 + title_h / 2) as i32;
        for (dx_off, (cr, cg, cb)) in [
            (22usize, (255.0, 95.0, 86.0)),
            (42usize, (255.0, 189.0, 46.0)),
            (62usize, (39.0, 201.0, 63.0)),
        ] {
            let dx = x as i32 - (card.x0 + dx_off) as i32;
            if dx * dx + dy * dy <= 36 {
                return (cr, cg, cb);
            }
        }
        return (r, g, b);
    }
    let code_top = card.y0 + title_h + 16;
    if y >= code_top {
        let rel_y = y - code_top;
        let line_idx = rel_y / 28;
        let in_line = (rel_y % 28) < 10 && line_idx < 9;
        if in_line {
            let line_start = card.x0 + 36;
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
    if x >= card.bar_x && x < card.bar_x + 4 {
        return (56.0, 189.0, 248.0);
    }
    (r, g, b)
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
        let rec = start_mp4_recording(
            &filter,
            &request,
            info.scale_factor,
            self.capturer.uses_display_p3(),
        )?;
        Ok(Box::new(rec))
    }
}

#[cfg(test)]
pub(crate) mod tests;
