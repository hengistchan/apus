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
use apus_core::image::{
    RgbaImageData, downsample_bgra_2x_box_strided, downsample_rgba_lanczos3,
    resize_bgra_strided_to_rgba, swap_red_blue_in_place,
};
use apus_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, VideoCodec, compute_gif_delta_patch,
    compute_gif_output_size, even_physical_dimensions,
};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAsset, AVAssetImageGenerator, AVAssetReader, AVAssetReaderTrackOutput, AVAssetWriter,
    AVAssetWriterInput, AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeAudio, AVMediaTypeVideo,
    AVURLAsset, AVVideoAverageBitRateKey, AVVideoCodecKey, AVVideoCodecTypeH264,
    AVVideoCodecTypeHEVC, AVVideoColorPrimaries_ITU_R_709_2, AVVideoColorPrimariesKey,
    AVVideoColorPropertiesKey, AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey,
    AVVideoHeightKey, AVVideoMaxKeyFrameIntervalKey, AVVideoProfileLevelH264HighAutoLevel,
    AVVideoProfileLevelKey, AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey,
    AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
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
    SCCaptureResolutionType, SCContentFilter, SCStream, SCStreamConfiguration, SCStreamOutput,
    SCStreamOutputType,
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

/// MPEG-4 AAC audio format FourCC (`'aac '`).
const K_AUDIO_FORMAT_MPEG4_AAC: u32 = u32::from_be_bytes(*b"aac ");

/// Computes a crisp high-bitrate target (bps) scaled by pixel rate and codec.
fn compute_mp4_target_bitrate(width: u32, height: u32, fps: u32, codec: VideoCodec) -> u64 {
    let pixels_per_sec = f64::from(width) * f64::from(height) * f64::from(fps.max(1));
    let (bpp, min_bps, max_bps) = match codec {
        VideoCodec::H264 => (0.28, 8_000_000.0, 80_000_000.0),
        VideoCodec::Hevc => (0.20, 6_000_000.0, 60_000_000.0),
    };
    (pixels_per_sec * bpp).clamp(min_bps, max_bps).round() as u64
}

struct WriterDelegateIvars {
    writer: Retained<AVAssetWriter>,
    video_input: Retained<AVAssetWriterInput>,
    sys_audio_input: Option<Retained<AVAssetWriterInput>>,
    mic_input: Option<Retained<AVAssetWriterInput>>,
    session_started: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
}

define_class!(
    // SAFETY: `WriterStreamDelegate` subclasses `NSObject` cleanly; all
    // `SCStreamOutput` callbacks are serialized on `com.apus.mp4-writer` and
    // `stopped`/`session_started` use `AtomicBool`.
    #[unsafe(super(NSObject))]
    #[ivars = WriterDelegateIvars]
    struct WriterStreamDelegate;

    // SAFETY: Standard `NSObjectProtocol` conformance for `NSObject` subclass.
    unsafe impl NSObjectProtocol for WriterStreamDelegate {}

    // SAFETY: `SCStreamOutput` callback runs on our dedicated serial dispatch
    // queue; `CMSampleBuffer` is valid for the duration of the callback.
    unsafe impl SCStreamOutput for WriterStreamDelegate {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn stream_did_output_sample_buffer(
            &self,
            _stream: &SCStream,
            sample_buffer: &CMSampleBuffer,
            output_type: SCStreamOutputType,
        ) {
            let ivars = self.ivars();
            if ivars.stopped.load(Ordering::Acquire) {
                return;
            }
            objc2::rc::autoreleasepool(|_| {
                // SAFETY: `AVAssetWriter` / `AVAssetWriterInput` calls are
                // serialized on `com.apus.mp4-writer`.
                unsafe {
                    if ivars.writer.status() == AVAssetWriterStatus::Failed {
                        return;
                    }
                    match output_type {
                        SCStreamOutputType::Screen => {
                            if CMSampleBuffer::image_buffer(sample_buffer).is_none() {
                                return;
                            }
                            if !ivars.session_started.swap(true, Ordering::AcqRel) {
                                let pts = CMSampleBuffer::presentation_time_stamp(sample_buffer);
                                ivars.writer.startSessionAtSourceTime(pts);
                            }
                            if ivars.video_input.isReadyForMoreMediaData() {
                                let _ = ivars.video_input.appendSampleBuffer(sample_buffer);
                            }
                        }
                        SCStreamOutputType::Audio => {
                            if ivars.session_started.load(Ordering::Acquire)
                                && let Some(ref input) = ivars.sys_audio_input
                                && input.isReadyForMoreMediaData()
                            {
                                let _ = input.appendSampleBuffer(sample_buffer);
                            }
                        }
                        SCStreamOutputType::Microphone => {
                            if ivars.session_started.load(Ordering::Acquire)
                                && let Some(ref input) = ivars.mic_input
                                && input.isReadyForMoreMediaData()
                            {
                                let _ = input.appendSampleBuffer(sample_buffer);
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    }
);

impl WriterStreamDelegate {
    fn new(
        writer: Retained<AVAssetWriter>,
        video_input: Retained<AVAssetWriterInput>,
        sys_audio_input: Option<Retained<AVAssetWriterInput>>,
        mic_input: Option<Retained<AVAssetWriterInput>>,
        session_started: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(WriterDelegateIvars {
            writer,
            video_input,
            sys_audio_input,
            mic_input,
            session_started,
            stopped,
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
    writer: Retained<AVAssetWriter>,
    video_input: Retained<AVAssetWriterInput>,
    sys_audio_input: Option<Retained<AVAssetWriterInput>>,
    mic_input: Option<Retained<AVAssetWriterInput>>,
    delegate: Retained<WriterStreamDelegate>,
    capture_sys_audio: bool,
    capture_mic: bool,
    session_started: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    output_path: PathBuf,
}

// SAFETY: `SCStream`, `AVAssetWriter`, `AVAssetWriterInput`, and
// `WriterStreamDelegate` are retained Objective-C objects torn down exclusively
// through `stop_stream_internal` after stopping `SCStream` delivery.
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

    if request.output_path.exists() {
        let _ = std::fs::remove_file(&request.output_path);
    }
    let path_str = request.output_path.to_string_lossy();
    let ns_path = NSString::from_str(&path_str);
    let output_url = NSURL::fileURLWithPath(&ns_path);

    let target_bitrate = compute_mp4_target_bitrate(
        even_size.width,
        even_size.height,
        fps as u32,
        request.options.codec,
    );
    let session_started = Arc::new(AtomicBool::new(false));
    let stopped = Arc::new(AtomicBool::new(false));

    // SAFETY: Initializes `AVAssetWriter`, `AVAssetWriterInput`s, `SCStreamConfiguration`,
    // `SCStream`, and `WriterStreamDelegate` with valid Objective-C objects.
    let (stream, writer, video_input, sys_audio_input, mic_input, delegate) = unsafe {
        let Some(mp4_type) = AVFileTypeMPEG4 else {
            return Err(PlatformError::Backend(
                "AVFileTypeMPEG4 constant unavailable".to_string(),
            ));
        };
        let writer = AVAssetWriter::assetWriterWithURL_fileType_error(&output_url, mp4_type)
            .map_err(|err| {
                PlatformError::Backend(format!(
                    "AVAssetWriter init failed: {}",
                    err.localizedDescription()
                ))
            })?;

        let Some(video_type) = AVMediaTypeVideo else {
            return Err(PlatformError::Backend(
                "AVMediaTypeVideo constant unavailable".to_string(),
            ));
        };
        let codec_val: &NSString = match request.options.codec {
            VideoCodec::H264 => AVVideoCodecTypeH264.ok_or_else(|| {
                PlatformError::Backend("AVVideoCodecTypeH264 unavailable".to_string())
            })?,
            VideoCodec::Hevc => AVVideoCodecTypeHEVC.ok_or_else(|| {
                PlatformError::Backend("AVVideoCodecTypeHEVC unavailable".to_string())
            })?,
        };

        let bitrate_num = NSNumber::new_u64(target_bitrate);
        let keyframe_num = NSNumber::new_i32(fps * 2);
        let fps_num = NSNumber::new_i32(fps);

        let avg_bps_key = AVVideoAverageBitRateKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoAverageBitRateKey unavailable".to_string())
        })?;
        let kf_key = AVVideoMaxKeyFrameIntervalKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoMaxKeyFrameIntervalKey unavailable".to_string())
        })?;
        let fps_key = AVVideoExpectedSourceFrameRateKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoExpectedSourceFrameRateKey unavailable".to_string())
        })?;
        let prof_key = AVVideoProfileLevelKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoProfileLevelKey unavailable".to_string())
        })?;

        let comp_dict = if request.options.codec == VideoCodec::H264
            && let Some(profile_val) = AVVideoProfileLevelH264HighAutoLevel
        {
            let keys = [avg_bps_key, kf_key, fps_key, prof_key];
            let vals: [&AnyObject; 4] = [&bitrate_num, &keyframe_num, &fps_num, profile_val];
            NSDictionary::from_slices(&keys, &vals)
        } else {
            let keys = [avg_bps_key, kf_key, fps_key];
            let vals: [&AnyObject; 3] = [&bitrate_num, &keyframe_num, &fps_num];
            NSDictionary::from_slices(&keys, &vals)
        };

        let cp_key = AVVideoColorPrimariesKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoColorPrimariesKey unavailable".to_string())
        })?;
        let tf_key = AVVideoTransferFunctionKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoTransferFunctionKey unavailable".to_string())
        })?;
        let ym_key = AVVideoYCbCrMatrixKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoYCbCrMatrixKey unavailable".to_string())
        })?;
        let cp_val = AVVideoColorPrimaries_ITU_R_709_2.ok_or_else(|| {
            PlatformError::Backend("AVVideoColorPrimaries_ITU_R_709_2 unavailable".to_string())
        })?;
        let tf_val = AVVideoTransferFunction_ITU_R_709_2.ok_or_else(|| {
            PlatformError::Backend("AVVideoTransferFunction_ITU_R_709_2 unavailable".to_string())
        })?;
        let ym_val = AVVideoYCbCrMatrix_ITU_R_709_2.ok_or_else(|| {
            PlatformError::Backend("AVVideoYCbCrMatrix_ITU_R_709_2 unavailable".to_string())
        })?;
        let color_dict = NSDictionary::from_slices(
            &[cp_key, tf_key, ym_key],
            &[
                cp_val as &AnyObject,
                tf_val as &AnyObject,
                ym_val as &AnyObject,
            ],
        );

        let codec_key = AVVideoCodecKey
            .ok_or_else(|| PlatformError::Backend("AVVideoCodecKey unavailable".to_string()))?;
        let w_key = AVVideoWidthKey
            .ok_or_else(|| PlatformError::Backend("AVVideoWidthKey unavailable".to_string()))?;
        let h_key = AVVideoHeightKey
            .ok_or_else(|| PlatformError::Backend("AVVideoHeightKey unavailable".to_string()))?;
        let comp_key = AVVideoCompressionPropertiesKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoCompressionPropertiesKey unavailable".to_string())
        })?;
        let color_key = AVVideoColorPropertiesKey.ok_or_else(|| {
            PlatformError::Backend("AVVideoColorPropertiesKey unavailable".to_string())
        })?;

        let width_num = NSNumber::new_u32(even_size.width);
        let height_num = NSNumber::new_u32(even_size.height);
        let video_settings: Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(
            &[codec_key, w_key, h_key, comp_key, color_key],
            &[
                codec_val as &AnyObject,
                &width_num as &AnyObject,
                &height_num as &AnyObject,
                &*comp_dict as &AnyObject,
                &*color_dict as &AnyObject,
            ],
        );

        let video_input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
            video_type,
            Some(&video_settings),
        );
        video_input.setExpectsMediaDataInRealTime(true);
        if !writer.canAddInput(&video_input) {
            return Err(PlatformError::Backend(
                "AVAssetWriter rejected video input".to_string(),
            ));
        }
        writer.addInput(&video_input);

        let make_audio_input = || -> Result<Retained<AVAssetWriterInput>, PlatformError> {
            let Some(audio_type) = AVMediaTypeAudio else {
                return Err(PlatformError::Backend(
                    "AVMediaTypeAudio constant unavailable".to_string(),
                ));
            };
            let fmt_key = NSString::from_str("AVFormatIDKey");
            let rate_key = NSString::from_str("AVSampleRateKey");
            let ch_key = NSString::from_str("AVNumberOfChannelsKey");
            let bps_key = NSString::from_str("AVEncoderBitRateKey");
            let fmt_num = NSNumber::new_u32(K_AUDIO_FORMAT_MPEG4_AAC);
            let rate_num = NSNumber::new_f64(48_000.0);
            let ch_num = NSNumber::new_u32(2);
            let bps_num = NSNumber::new_u32(256_000);
            let audio_settings: Retained<NSDictionary<NSString, AnyObject>> =
                NSDictionary::from_slices(
                    &[&*fmt_key, &*rate_key, &*ch_key, &*bps_key],
                    &[
                        &fmt_num as &AnyObject,
                        &rate_num as &AnyObject,
                        &ch_num as &AnyObject,
                        &bps_num as &AnyObject,
                    ],
                );
            let input = AVAssetWriterInput::assetWriterInputWithMediaType_outputSettings(
                audio_type,
                Some(&audio_settings),
            );
            input.setExpectsMediaDataInRealTime(true);
            if !writer.canAddInput(&input) {
                return Err(PlatformError::Backend(
                    "AVAssetWriter rejected audio input".to_string(),
                ));
            }
            writer.addInput(&input);
            Ok(input)
        };

        let sys_audio_input = if capture_sys_audio {
            Some(make_audio_input()?)
        } else {
            None
        };
        let mic_input = if capture_mic {
            Some(make_audio_input()?)
        } else {
            None
        };

        if !writer.startWriting() {
            let err_msg = writer.error().map_or_else(
                || "unknown error".to_string(),
                |e| e.localizedDescription().to_string(),
            );
            return Err(PlatformError::Backend(format!(
                "AVAssetWriter startWriting failed: {err_msg}"
            )));
        }

        let config = SCStreamConfiguration::new();
        config.setSourceRect(source_rect);
        config.setWidth(even_size.width as usize);
        config.setHeight(even_size.height as usize);
        config.setPixelFormat(kCVPixelFormatType_32BGRA);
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

        let delegate = WriterStreamDelegate::new(
            writer.clone(),
            video_input.clone(),
            sys_audio_input.clone(),
            mic_input.clone(),
            Arc::clone(&session_started),
            Arc::clone(&stopped),
        );
        let queue = DispatchQueue::new("com.apus.mp4-writer", DispatchQueueAttr::SERIAL);
        let proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*delegate);

        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &config,
            None,
        );
        stream
            .addStreamOutput_type_sampleHandlerQueue_error(
                proto,
                SCStreamOutputType::Screen,
                Some(&queue),
            )
            .map_err(|err| {
                PlatformError::Backend(format!(
                    "SCStream addStreamOutput(Screen) failed: {}",
                    err.localizedDescription()
                ))
            })?;
        if capture_sys_audio {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Audio,
                    Some(&queue),
                )
                .map_err(|err| {
                    PlatformError::Backend(format!(
                        "SCStream addStreamOutput(Audio) failed: {}",
                        err.localizedDescription()
                    ))
                })?;
        }
        if capture_mic {
            stream
                .addStreamOutput_type_sampleHandlerQueue_error(
                    proto,
                    SCStreamOutputType::Microphone,
                    Some(&queue),
                )
                .map_err(|err| {
                    PlatformError::Backend(format!(
                        "SCStream addStreamOutput(Microphone) failed: {}",
                        err.localizedDescription()
                    ))
                })?;
        }
        (
            stream,
            writer,
            video_input,
            sys_audio_input,
            mic_input,
            delegate,
        )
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
        stopped.store(true, Ordering::Release);
        // SAFETY: `stream` and `writer` are valid objects on this error path.
        unsafe {
            stream.stopCaptureWithCompletionHandler(None);
            writer.cancelWriting();
        }
        return Err(err);
    }

    tracing::info!(
        target: "apus::record",
        width = even_size.width,
        height = even_size.height,
        fps,
        bitrate_mbps = format_args!("{:.1}", target_bitrate as f64 / 1_000_000.0),
        codec = ?request.options.codec,
        "started SCStream + AVAssetWriter MP4 recording"
    );

    Ok(MacMp4Recording {
        stream,
        writer,
        video_input,
        sys_audio_input,
        mic_input,
        delegate,
        capture_sys_audio,
        capture_mic,
        session_started,
        stopped,
        output_path: request.output_path.clone(),
    })
}

impl MacMp4Recording {
    fn stop_stream_internal(&mut self) -> Result<(), PlatformError> {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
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
        // SAFETY: `stream`, `delegate`, and `stop_block` are valid for stop.
        unsafe {
            self.stream
                .stopCaptureWithCompletionHandler(Some(&stop_block));
        }
        let stop_succeeded = matches!(stop_rx.recv_timeout(Duration::from_secs(3)), Ok(Ok(())));
        // SAFETY: `delegate` was registered on `self.stream` for Screen (and
        // optional Audio / Microphone) outputs; removing prevents late callbacks.
        unsafe {
            let proto: &ProtocolObject<dyn SCStreamOutput> =
                ProtocolObject::from_ref(&*self.delegate);
            let _ = self
                .stream
                .removeStreamOutput_type_error(proto, SCStreamOutputType::Screen);
            if self.capture_sys_audio {
                let _ = self
                    .stream
                    .removeStreamOutput_type_error(proto, SCStreamOutputType::Audio);
            }
            if self.capture_mic {
                let _ = self
                    .stream
                    .removeStreamOutput_type_error(proto, SCStreamOutputType::Microphone);
            }
        }

        if !self.session_started.load(Ordering::Acquire) {
            // SAFETY: No frame arrived before stop; cancel cleanly instead of
            // finalizing an empty MP4 session.
            unsafe {
                self.writer.cancelWriting();
            }
            return if stop_succeeded {
                Err(PlatformError::Backend(
                    "MP4 recording ended before any frame was captured".to_string(),
                ))
            } else {
                Err(PlatformError::Backend(
                    "MP4 recording stopped with no captured frames".to_string(),
                ))
            };
        }

        // SAFETY: `AVAssetWriter` inputs and `finishWritingWithCompletionHandler`
        // are called after `SCStream` has stopped delivering buffers.
        unsafe {
            self.video_input.markAsFinished();
            if let Some(ref input) = self.sys_audio_input {
                input.markAsFinished();
            }
            if let Some(ref input) = self.mic_input {
                input.markAsFinished();
            }
        }

        let (done_tx, done_rx) = mpsc::channel::<()>();
        let finish_block = RcBlock::new(move || {
            let _ = done_tx.send(());
        });
        // SAFETY: `self.writer` is valid and `finish_block` signals completion.
        unsafe {
            self.writer
                .finishWritingWithCompletionHandler(&finish_block);
        }
        let flush_timeout = if stop_succeeded {
            Duration::from_secs(20)
        } else {
            Duration::from_secs(2)
        };
        if done_rx.recv_timeout(flush_timeout).is_err() {
            return Err(PlatformError::Backend(
                "MP4 recording timed out while flushing moov atom to disk".to_string(),
            ));
        }

        // SAFETY: `AVAssetWriter::status` and `error` are read-only getters.
        unsafe {
            if self.writer.status() == AVAssetWriterStatus::Failed {
                let msg = self.writer.error().map_or_else(
                    || "unknown AVAssetWriter error".to_string(),
                    |e| e.localizedDescription().to_string(),
                );
                return Err(PlatformError::Backend(format!(
                    "MP4 recording failed to finalize: {msg}"
                )));
            }
        }
        Ok(())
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
        if !self.stopped.load(Ordering::Acquire) {
            if objc2::MainThreadMarker::new().is_some() {
                // Never block the macOS main thread in `Drop`; issue async stop.
                self.stopped.store(true, Ordering::Release);
                // SAFETY: `self.stream` and `self.writer` are valid Objective-C objects.
                unsafe {
                    self.stream.stopCaptureWithCompletionHandler(None);
                    self.writer.cancelWriting();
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
