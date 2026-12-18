//! Native macOS 15+ screen recording via `ScreenCaptureKit` (`SCStream` +
//! `SCRecordingOutput`) and offline 2-Pass MP4-to-GIF transcoding via
//! `AVAssetReader` + Oklab/Wu quantization.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use apus_core::coords::PhysicalSize;
use apus_core::gif_quant::{
    GIF_PALETTE_DRIFT_OKLAB_THRESHOLD, GIF_TRANSPARENT_INDEX, GifHistogramAccumulator,
    GifPaletteQuantizer,
};
use apus_core::image::resize_bgra_strided_to_rgba;
use apus_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, VideoCodec, compute_gif_delta_patch,
    compute_gif_output_size, even_physical_dimensions,
};
use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAsset, AVAssetImageGenerator, AVAssetReader, AVAssetReaderTrackOutput, AVMediaTypeVideo,
    AVURLAsset, AVVideoCodecTypeH264, AVVideoCodecTypeHEVC,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGImage, kCGColorSpaceSRGB};
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags, CMTimeRange};
use objc2_core_video::{
    CVPixelBufferGetBaseAddress, CVPixelBufferGetBytesPerRow, CVPixelBufferGetHeight,
    CVPixelBufferGetWidth, CVPixelBufferLockBaseAddress, CVPixelBufferLockFlags,
    CVPixelBufferUnlockBaseAddress, kCVPixelBufferHeightKey, kCVPixelBufferPixelFormatTypeKey,
    kCVPixelBufferWidthKey, kCVPixelFormatType_32BGRA,
};
use objc2_foundation::{
    NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCRecordingOutput, SCRecordingOutputConfiguration,
    SCRecordingOutputDelegate, SCStream, SCStreamConfiguration,
};

use crate::GifExportOptions;
use crate::error::PlatformError;
use crate::macos::capture::{
    MacScreenCapturer, build_display_content_filter, cg_image_to_rgba, compute_display_signature,
};
use crate::traits::{
    ActiveRecording, PreviewFrame, RecordingRequest, ScreenCapturer, ScreenRecorder,
};

/// Per-channel delta threshold for skipping visually identical GIF pixels.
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
fn build_quantized_gif_frame(
    global_quant: &mut GifPaletteQuantizer,
    rgba: &[u8],
    width: u16,
    height: u16,
    left: u16,
    top: u16,
) -> gif::Frame<'static> {
    let mapped = global_quant.map_rgba(rgba, width, height);
    let (indices, local_palette, has_trans) =
        if mapped.mean_oklab_sq_error > GIF_PALETTE_DRIFT_OKLAB_THRESHOLD {
            let mut local = GifPaletteQuantizer::from_rgba(rgba);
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

struct RecordingDelegateIvars {
    finished_tx: Mutex<Option<mpsc::Sender<Result<(), String>>>>,
}

define_class!(
    // SAFETY: `RecordingOutputDelegate` subclasses `NSObject` cleanly and only
    // accesses a `Mutex`-protected Rust channel from ScreenCaptureKit's delegate
    // callbacks.
    #[unsafe(super(NSObject))]
    #[ivars = RecordingDelegateIvars]
    struct RecordingOutputDelegate;

    // SAFETY: Standard `NSObjectProtocol` conformance for `NSObject` subclass.
    unsafe impl NSObjectProtocol for RecordingOutputDelegate {}

    // SAFETY: `SCRecordingOutputDelegate` callbacks receive valid Objective-C
    // references for the duration of each callback.
    unsafe impl SCRecordingOutputDelegate for RecordingOutputDelegate {
        #[unsafe(method(recordingOutputDidStartRecording:))]
        fn recording_output_did_start(&self, _output: &SCRecordingOutput) {
            tracing::info!(target: "apus::record", "SCRecordingOutput started recording");
        }

        #[unsafe(method(recordingOutputDidFinishRecording:))]
        fn recording_output_did_finish(&self, _output: &SCRecordingOutput) {
            tracing::info!(target: "apus::record", "SCRecordingOutput finished flushing MP4");
            if let Ok(mut guard) = self.ivars().finished_tx.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(Ok(()));
            }
        }

        #[unsafe(method(recordingOutput:didFailWithError:))]
        fn recording_output_did_fail(&self, _output: &SCRecordingOutput, error: &NSError) {
            let msg = error.localizedDescription().to_string();
            tracing::error!(target: "apus::record", error = %msg, "SCRecordingOutput failed");
            if let Ok(mut guard) = self.ivars().finished_tx.lock()
                && let Some(tx) = guard.take()
            {
                let _ = tx.send(Err(msg));
            }
        }
    }
);

impl RecordingOutputDelegate {
    fn new(tx: mpsc::Sender<Result<(), String>>) -> Retained<Self> {
        let this = Self::alloc().set_ivars(RecordingDelegateIvars {
            finished_tx: Mutex::new(Some(tx)),
        });
        // SAFETY: `NSObject::init` on a freshly allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

/// macOS 15+ [`ScreenRecorder`] backed by `ScreenCaptureKit`.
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

struct MacMp4Recording {
    stream: Retained<SCStream>,
    _output: Retained<SCRecordingOutput>,
    _delegate: Retained<RecordingOutputDelegate>,
    finished_rx: mpsc::Receiver<Result<(), String>>,
    output_path: PathBuf,
    stopped: bool,
}

// SAFETY: `SCStream` and `SCRecordingOutput` are retained Objective-C objects
// stopped on demand; `MacMp4Recording` has exclusive ownership (`Box<Self>`).
unsafe impl Send for MacMp4Recording {}

fn start_mp4_recording(
    filter: &SCContentFilter,
    request: &RecordingRequest,
    scale_factor: f64,
) -> Result<MacMp4Recording, PlatformError> {
    let scale = scale_factor.max(1.0);
    let source_rect = CGRect::new(
        CGPoint::new(
            f64::from(request.phys_rect.x) / scale,
            f64::from(request.phys_rect.y) / scale,
        ),
        CGSize::new(
            f64::from(request.phys_rect.width) / scale,
            f64::from(request.phys_rect.height) / scale,
        ),
    );
    let even_size = even_physical_dimensions(PhysicalSize::new(
        request.phys_rect.width,
        request.phys_rect.height,
    ));
    let is_gif_mode = request.options.format == RecordingFormat::Gif;
    let fps = if is_gif_mode {
        request.options.fps.clamp(15, 30) as i32
    } else {
        request.options.fps.clamp(15, 60) as i32
    };
    let audio = request.options.effective_audio();
    let capture_sys_audio = !is_gif_mode && audio.capture_system_audio;
    let capture_mic = !is_gif_mode && audio.capture_microphone;

    let (finished_tx, finished_rx) = mpsc::channel::<Result<(), String>>();
    let delegate = RecordingOutputDelegate::new(finished_tx);

    let path_str = request.output_path.to_string_lossy();
    let ns_path = NSString::from_str(&path_str);
    let output_url = NSURL::fileURLWithPath(&ns_path);

    // SAFETY: Initializes `SCContentFilter`, `SCStreamConfiguration`,
    // `SCRecordingOutputConfiguration`, `SCRecordingOutput`, and `SCStream`
    // with valid Objective-C objects and positive even pixel dimensions.
    let (stream, recording_output) = unsafe {
        let config = SCStreamConfiguration::new();
        config.setSourceRect(source_rect);
        config.setWidth(even_size.width as usize);
        config.setHeight(even_size.height as usize);
        config.setScalesToFit(false);
        config.setCaptureResolution(SCCaptureResolutionType::Best);
        config.setShowsCursor(request.options.shows_cursor);
        config.setCapturesAudio(capture_sys_audio);
        config.setExcludesCurrentProcessAudio(true);
        config.setCaptureMicrophone(capture_mic);
        config.setColorSpaceName(kCGColorSpaceSRGB);
        config.setQueueDepth(6);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: fps,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });

        let rec_cfg = SCRecordingOutputConfiguration::new();
        rec_cfg.setOutputURL(&output_url);
        let codec_opt = match request.options.codec {
            VideoCodec::H264 => AVVideoCodecTypeH264,
            VideoCodec::Hevc => AVVideoCodecTypeHEVC,
        };
        if let Some(codec) = codec_opt {
            rec_cfg.setVideoCodecType(codec);
        }

        let proto: &ProtocolObject<dyn SCRecordingOutputDelegate> =
            ProtocolObject::from_ref(&*delegate);
        let rec_out = SCRecordingOutput::initWithConfiguration_delegate(
            SCRecordingOutput::alloc(),
            &rec_cfg,
            proto,
        );

        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &config,
            None,
        );
        stream.addRecordingOutput_error(&rec_out).map_err(|err| {
            PlatformError::Backend(format!(
                "SCStream addRecordingOutput failed: {}",
                err.localizedDescription()
            ))
        })?;
        (stream, rec_out)
    };

    let (start_tx, start_rx) = mpsc::channel::<Result<(), String>>();
    let start_block = RcBlock::new(move |error: *mut NSError| {
        let res = if error.is_null() {
            Ok(())
        } else {
            // SAFETY: `error` is non-null and valid for this completion callback.
            let err_ref = unsafe { &*error };
            Err(err_ref.localizedDescription().to_string())
        };
        let _ = start_tx.send(res);
    });

    // SAFETY: `stream` and `start_block` are valid for the async start call.
    unsafe {
        stream.startCaptureWithCompletionHandler(Some(&start_block));
    }

    let start_res = start_rx
        .recv_timeout(Duration::from_secs(4))
        .map_err(|_| PlatformError::Backend("MP4 recording startCapture timed out".to_string()))
        .and_then(|res| {
            res.map_err(|msg| {
                PlatformError::Backend(format!("MP4 recording startCapture failed: {msg}"))
            })
        });
    if let Err(err) = start_res {
        // Ensure a late-starting `SCStream` cannot remain orphaned and keep
        // recording to disk after timeout or failure.
        // SAFETY: `stream` is a valid `SCStream`; passing `None` requests async stop.
        unsafe {
            stream.stopCaptureWithCompletionHandler(None);
        }
        return Err(err);
    }

    Ok(MacMp4Recording {
        stream,
        _output: recording_output,
        _delegate: delegate,
        finished_rx,
        output_path: request.output_path.clone(),
        stopped: false,
    })
}

impl MacMp4Recording {
    fn stop_stream_internal(&mut self) -> Result<(), PlatformError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        let (stop_tx, stop_rx) = mpsc::channel::<Result<(), String>>();
        let stop_block = RcBlock::new(move |error: *mut NSError| {
            let res = if error.is_null() {
                Ok(())
            } else {
                // SAFETY: `error` is non-null and valid for this completion callback.
                let err_ref = unsafe { &*error };
                Err(err_ref.localizedDescription().to_string())
            };
            let _ = stop_tx.send(res);
        });
        // SAFETY: `stream` and `stop_block` are valid for the async stop call.
        unsafe {
            self.stream
                .stopCaptureWithCompletionHandler(Some(&stop_block));
        }
        let stop_succeeded = matches!(stop_rx.recv_timeout(Duration::from_secs(3)), Ok(Ok(())));
        // Wait for `SCRecordingOutputDelegate::recordingOutputDidFinishRecording:`
        // so the MP4 moov atom is completely flushed to disk. When `stopCapture`
        // already reported an error (e.g. stream terminated by sleep or TCC),
        // wait only briefly so teardown never stalls for 20s on a dead stream.
        let flush_timeout = if stop_succeeded {
            Duration::from_secs(20)
        } else {
            Duration::from_secs(1)
        };
        match self.finished_rx.recv_timeout(flush_timeout) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => Err(PlatformError::Backend(format!(
                "MP4 recording failed to finalize: {msg}"
            ))),
            Err(_) => Err(PlatformError::Backend(
                "MP4 recording timed out while flushing moov atom to disk".to_string(),
            )),
        }
    }
}

impl ActiveRecording for MacMp4Recording {
    fn stop(mut self: Box<Self>) -> Result<PathBuf, PlatformError> {
        self.stop_stream_internal()?;
        Ok(self.output_path.clone())
    }

    fn cancel(mut self: Box<Self>) {
        let _ = self.stop_stream_internal();
        let _ = std::fs::remove_file(&self.output_path);
    }
}

impl Drop for MacMp4Recording {
    fn drop(&mut self) {
        if !self.stopped {
            if objc2::MainThreadMarker::new().is_some() {
                // Never block the macOS main thread for up to 23s in `Drop`;
                // issue an asynchronous stop instead.
                self.stopped = true;
                // SAFETY: `self.stream` is a valid `SCStream`.
                unsafe {
                    self.stream.stopCaptureWithCompletionHandler(None);
                }
            } else {
                let _ = self.stop_stream_internal();
            }
        }
    }
}

/// Streams video frames in `[start_ms, end_ms]` from `src_mp4` using macOS
/// `AVAssetReader` + `AVAssetReaderTrackOutput` (`kCVPixelFormatType_32BGRA`),
/// subsampling to `target_fps` and invoking `on_frame(rgba, size, pts_ms, progress)`.
///
/// Wraps every decoded `CMSampleBuffer` in an inner `objc2::rc::autoreleasepool`
/// so multi-second 4K/Retina exports keep RSS completely flat.
#[allow(clippy::too_many_arguments)]
fn read_mp4_frames_in_range(
    src_mp4: &Path,
    start_ms: u64,
    end_ms: u64,
    target_fps: u32,
    max_width: u32,
    scale_factor: f64,
    cancel: &AtomicBool,
    mut on_frame: impl FnMut(Vec<u8>, PhysicalSize, u64, f32) -> Result<(), PlatformError>,
) -> Result<Option<PhysicalSize>, PlatformError> {
    objc2::rc::autoreleasepool(|_| {
        let ns_path = NSString::from_str(&src_mp4.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);
        let fps = target_fps.clamp(4, 30);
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
            #[allow(deprecated)]
            let tracks = asset_ref.tracksWithMediaType(video_type);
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

            #[allow(deprecated)]
            let nat = video_track.naturalSize();
            #[allow(deprecated)]
            let xform = video_track.preferredTransform();
            let rot_w = (nat.width * xform.a + nat.height * xform.c).abs();
            let rot_h = (nat.width * xform.b + nat.height * xform.d).abs();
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
                                resize_bgra_strided_to_rgba(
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

    let out_size_opt = read_mp4_frames_in_range(
        src_mp4,
        options.start_ms,
        options.end_ms,
        fps,
        max_width,
        options.scale_factor,
        cancel,
        |rgba, _size, pts_ms, rel| {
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
        },
    )?;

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

    let mut global_quant = acc.build_quantizer();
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

        let mut push_frame = |rgba: Vec<u8>, pts_ms: u64, rel: f32| -> Result<(), PlatformError> {
            if cancel.load(Ordering::Relaxed) {
                return Err(PlatformError::Backend("GIF export cancelled".into()));
            }
            if let Some(ref prev) = prev_full {
                let Some(patch) = compute_gif_delta_patch(
                    prev,
                    &rgba,
                    u32::from(out_w),
                    u32::from(out_h),
                    GIF_DELTA_THRESHOLD,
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
                    &mut global_quant,
                    &patch.rgba,
                    patch.width,
                    patch.height,
                    patch.left,
                    patch.top,
                );
                prev_full = Some(rgba);
                pending = Some((next_frame, pts_ms));
            } else {
                let first_frame =
                    build_quantized_gif_frame(&mut global_quant, &rgba, out_w, out_h, 0, 0);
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
            read_mp4_frames_in_range(
                src_mp4,
                options.start_ms,
                options.end_ms,
                fps,
                max_width,
                options.scale_factor,
                cancel,
                |rgba, _size, pts_ms, rel| push_frame(rgba, pts_ms, rel),
            )?;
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

/// Decodes up to `max_frames` RGBA8 preview frames from a recorded `.mp4` file,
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
        #[allow(deprecated)]
        let duration_cm = asset_ref.duration();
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

        let target_count = ((duration_secs * 8.0).ceil() as usize).clamp(1, max_frames.max(1));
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
                #[allow(deprecated)]
                let cg_res =
                    generator.copyCGImageAtTime_actualTime_error(req_time, std::ptr::null_mut());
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
        #[allow(deprecated)]
        let tracks = asset_ref.tracksWithMediaType(video_type);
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

        #[allow(deprecated)]
        let nat = video_track.naturalSize();
        #[allow(deprecated)]
        let xform = video_track.preferredTransform();
        let rot_w = (nat.width * xform.a + nat.height * xform.c).abs();
        let rot_h = (nat.width * xform.b + nat.height * xform.d).abs();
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

        let target_count = ((duration_secs * 8.0).ceil() as usize).clamp(1, max_frames.max(1));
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

        if let Some((prev_ms, prev_size, prev_rgba)) = pending.take() {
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

/// Trims a recorded `.mp4` or `.gif` file to `[start_ms, end_ms]` and writes
/// the result to `dst_path`.
///
/// - **MP4**: Uses `AVAssetExportSession` with `AVAssetExportPresetPassthrough`
///   for near-instant, lossless remux trimming (falling back to
///   `AVAssetExportPresetHighestQuality` if needed).
/// - **GIF**: Composites full canvas frames so delta-encoded GIFs never corrupt
///   at cut boundaries, then re-encodes frames overlapping `[start_ms, end_ms]`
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
            #[allow(deprecated)]
            session.exportAsynchronouslyWithCompletionHandler(&block);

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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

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
        use objc2_av_foundation::{
            AVAssetWriter, AVAssetWriterInput, AVAssetWriterInputPixelBufferAdaptor,
            AVAssetWriterStatus, AVFileTypeMPEG4, AVVideoCodecKey, AVVideoHeightKey,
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
            let writer = AVAssetWriter::assetWriterWithURL_fileType_error(
                &url,
                AVFileTypeMPEG4.expect("AVFileTypeMPEG4"),
            )
            .expect("AVAssetWriter should initialize");

            let codec_key = AVVideoCodecKey.expect("AVVideoCodecKey");
            let width_key = AVVideoWidthKey.expect("AVVideoWidthKey");
            let height_key = AVVideoHeightKey.expect("AVVideoHeightKey");
            let w_num = NSNumber::new_u32(width);
            let h_num = NSNumber::new_u32(height);
            let codec_str = AVVideoCodecTypeH264.expect("AVVideoCodecTypeH264");
            let codec_val: &AnyObject = codec_str;
            let w_val: &AnyObject = &w_num;
            let h_val: &AnyObject = &h_num;
            let output_settings = NSDictionary::from_slices(
                &[codec_key, width_key, height_key],
                &[codec_val, w_val, h_val],
            );

            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                AVMediaTypeVideo.expect("AVMediaTypeVideo"),
                Some(&output_settings),
            );
            input.setExpectsMediaDataInRealTime(false);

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
}
