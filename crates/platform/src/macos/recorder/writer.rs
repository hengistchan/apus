//! Live macOS 15+ MP4 screen recording via `SCStream` + `AVAssetWriter`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use apus_core::coords::PhysicalSize;
use apus_core::recording::{
    DEFAULT_MP4_FRAGMENT_INTERVAL_SECS, RecordingFormat, VideoCodec, even_physical_dimensions,
    recommended_stream_queue_depth,
};
use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{
    AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus, AVFileTypeMPEG4, AVMediaTypeAudio,
    AVMediaTypeVideo, AVVideoAllowFrameReorderingKey, AVVideoAverageBitRateKey, AVVideoCodecKey,
    AVVideoCodecTypeH264, AVVideoCodecTypeHEVC, AVVideoColorPrimaries_ITU_R_709_2,
    AVVideoColorPrimariesKey, AVVideoColorPropertiesKey, AVVideoCompressionPropertiesKey,
    AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey, AVVideoMaxKeyFrameIntervalKey,
    AVVideoProfileLevelH264HighAutoLevel, AVVideoProfileLevelKey, AVVideoQualityKey,
    AVVideoTransferFunction_ITU_R_709_2, AVVideoTransferFunctionKey, AVVideoWidthKey,
    AVVideoYCbCrMatrix_ITU_R_709_2, AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::kCGColorSpaceSRGB;
use objc2_core_media::{CMSampleBuffer, CMTime, CMTimeFlags};
use objc2_core_video::kCVPixelFormatType_32BGRA;
use objc2_foundation::{
    NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString, NSURL,
};
use objc2_screen_capture_kit::{
    SCCaptureResolutionType, SCContentFilter, SCStream, SCStreamConfiguration, SCStreamDelegate,
    SCStreamOutput, SCStreamOutputType,
};

use crate::error::PlatformError;
use crate::traits::{ActiveRecording, RecordingRequest};

/// MPEG-4 AAC audio format FourCC (`'aac '`).
const K_AUDIO_FORMAT_MPEG4_AAC: u32 = u32::from_be_bytes(*b"aac ");

/// Computes a crisp high-bitrate target (bps) scaled by pixel rate and codec
/// so dense Retina UI text stays sharp even during rapid scrolling.
fn compute_mp4_target_bitrate(width: u32, height: u32, fps: u32, codec: VideoCodec) -> u64 {
    let pixels_per_sec = f64::from(width) * f64::from(height) * f64::from(fps.max(1));
    let (bpp, min_bps, max_bps) = match codec {
        VideoCodec::H264 => (0.35, 12_000_000.0, 100_000_000.0),
        VideoCodec::Hevc => (0.25, 10_000_000.0, 80_000_000.0),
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
    stream_error: Arc<Mutex<Option<String>>>,
    written_video_frames: Arc<AtomicU64>,
    dropped_video_frames: Arc<AtomicU64>,
    dropped_audio_samples: Arc<AtomicU64>,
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
                            if ivars.video_input.isReadyForMoreMediaData()
                                && ivars.video_input.appendSampleBuffer(sample_buffer)
                            {
                                ivars.written_video_frames.fetch_add(1, Ordering::Relaxed);
                            } else {
                                ivars.dropped_video_frames.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        SCStreamOutputType::Audio => {
                            if ivars.session_started.load(Ordering::Acquire)
                                && let Some(ref input) = ivars.sys_audio_input
                                && (!input.isReadyForMoreMediaData()
                                    || !input.appendSampleBuffer(sample_buffer))
                            {
                                ivars.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        SCStreamOutputType::Microphone => {
                            if ivars.session_started.load(Ordering::Acquire)
                                && let Some(ref input) = ivars.mic_input
                                && (!input.isReadyForMoreMediaData()
                                    || !input.appendSampleBuffer(sample_buffer))
                            {
                                ivars.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        _ => {}
                    }
                }
            });
        }
    }

    // SAFETY: `SCStreamDelegate::stream:didStopWithError:` may fire on an
    // arbitrary ScreenCaptureKit internal queue; `stream_error` is guarded by a
    // `Mutex` and wrapped in an `autoreleasepool`.
    unsafe impl SCStreamDelegate for WriterStreamDelegate {
        #[unsafe(method(stream:didStopWithError:))]
        fn stream_did_stop_with_error(&self, _stream: &SCStream, error: &NSError) {
            objc2::rc::autoreleasepool(|_| {
                let msg = error.localizedDescription().to_string();
                tracing::error!(
                    target: "apus::record",
                    error = %msg,
                    "SCStream stopped unexpectedly with error"
                );
                if let Ok(mut guard) = self.ivars().stream_error.lock()
                    && guard.is_none()
                {
                    *guard = Some(msg);
                }
            });
        }
    }
);

impl WriterStreamDelegate {
    #[allow(clippy::too_many_arguments)]
    fn new(
        writer: Retained<AVAssetWriter>,
        video_input: Retained<AVAssetWriterInput>,
        sys_audio_input: Option<Retained<AVAssetWriterInput>>,
        mic_input: Option<Retained<AVAssetWriterInput>>,
        session_started: Arc<AtomicBool>,
        stopped: Arc<AtomicBool>,
        stream_error: Arc<Mutex<Option<String>>>,
        written_video_frames: Arc<AtomicU64>,
        dropped_video_frames: Arc<AtomicU64>,
        dropped_audio_samples: Arc<AtomicU64>,
    ) -> Retained<Self> {
        let this = Self::alloc().set_ivars(WriterDelegateIvars {
            writer,
            video_input,
            sys_audio_input,
            mic_input,
            session_started,
            stopped,
            stream_error,
            written_video_frames,
            dropped_video_frames,
            dropped_audio_samples,
        });
        // SAFETY: `NSObject::init` on a freshly allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

struct SendWriter(Retained<AVAssetWriter>);

// SAFETY: `SendWriter` is only used to transfer an `AVAssetWriter` onto the
// dedicated serial `com.apus.mp4-writer` dispatch queue after `stopped` is set,
// serializing `cancelWriting` after any in-flight `SCStreamOutput` callback.
unsafe impl Send for SendWriter {}

impl SendWriter {
    /// Cancels writing on the owning serial queue without exposing the inner
    /// `!Send` field to Rust 2021+ disjoint closure capture.
    unsafe fn cancel(self) {
        // SAFETY: Caller guarantees execution is serialized on `com.apus.mp4-writer`
        // after `stopped` is set.
        unsafe {
            self.0.cancelWriting();
        }
    }
}

pub(super) struct MacMp4Recording {
    stream: Retained<SCStream>,
    writer: Retained<AVAssetWriter>,
    video_input: Retained<AVAssetWriterInput>,
    sys_audio_input: Option<Retained<AVAssetWriterInput>>,
    mic_input: Option<Retained<AVAssetWriterInput>>,
    delegate: Retained<WriterStreamDelegate>,
    queue: DispatchRetained<DispatchQueue>,
    capture_sys_audio: bool,
    capture_mic: bool,
    session_started: Arc<AtomicBool>,
    stopped: Arc<AtomicBool>,
    stream_error: Arc<Mutex<Option<String>>>,
    written_video_frames: Arc<AtomicU64>,
    dropped_video_frames: Arc<AtomicU64>,
    dropped_audio_samples: Arc<AtomicU64>,
    output_path: PathBuf,
}

// SAFETY: `SCStream`, `AVAssetWriter`, `AVAssetWriterInput`,
// `WriterStreamDelegate`, and `DispatchQueue` are retained Objective-C/GCD
// objects; all `AVAssetWriter` mutations are serialized via `self.queue`.
unsafe impl Send for MacMp4Recording {}

pub(super) fn start_mp4_recording(
    filter: &SCContentFilter,
    request: &RecordingRequest,
    scale_factor: f64,
) -> Result<MacMp4Recording, PlatformError> {
    let scale = scale_factor.max(1.0);
    let even_size = even_physical_dimensions(PhysicalSize::new(
        request.phys_rect.width,
        request.phys_rect.height,
    ));
    // Size `source_rect` from `even_size` (not the unrounded `phys_rect`) so
    // `source_rect * scale == (even_size.width, even_size.height)` holds 1:1
    // with zero fractional resampling blur when a selection has odd pixels.
    let source_rect = CGRect::new(
        CGPoint::new(
            f64::from(request.phys_rect.x) / scale,
            f64::from(request.phys_rect.y) / scale,
        ),
        CGSize::new(
            f64::from(even_size.width) / scale,
            f64::from(even_size.height) / scale,
        ),
    );
    let is_gif_mode = request.options.format == RecordingFormat::Gif;
    let fps = if is_gif_mode {
        request.options.fps.clamp(15, 30) as i32
    } else {
        request.options.fps.clamp(15, 120) as i32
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
    let stream_error = Arc::new(Mutex::new(None));
    let written_video_frames = Arc::new(AtomicU64::new(0));
    let dropped_video_frames = Arc::new(AtomicU64::new(0));
    let dropped_audio_samples = Arc::new(AtomicU64::new(0));

    // SAFETY: Initializes `AVAssetWriter`, `AVAssetWriterInput`s, `SCStreamConfiguration`,
    // `SCStream`, and `WriterStreamDelegate` with valid Objective-C objects.
    let (stream, writer, video_input, sys_audio_input, mic_input, delegate, queue) = unsafe {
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
        // Flush movie fragments periodically so completed segments remain
        // playable if the process crashes or is unexpectedly killed
        // mid-recording before `finishWritingWithCompletionHandler` runs.
        writer.setMovieFragmentInterval(CMTime {
            value: DEFAULT_MP4_FRAGMENT_INTERVAL_SECS,
            timescale: 1,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });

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
        let no_reorder = NSNumber::new_bool(false);
        let hevc_quality = NSNumber::new_f64(0.85);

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

        let comp_dict = match request.options.codec {
            VideoCodec::H264 => {
                if let (Some(profile_val), Some(reorder_key)) = (
                    AVVideoProfileLevelH264HighAutoLevel,
                    AVVideoAllowFrameReorderingKey,
                ) {
                    let keys = [avg_bps_key, kf_key, fps_key, prof_key, reorder_key];
                    let vals: [&AnyObject; 5] = [
                        &bitrate_num,
                        &keyframe_num,
                        &fps_num,
                        profile_val,
                        &no_reorder,
                    ];
                    NSDictionary::from_slices(&keys, &vals)
                } else if let Some(profile_val) = AVVideoProfileLevelH264HighAutoLevel {
                    let keys = [avg_bps_key, kf_key, fps_key, prof_key];
                    let vals: [&AnyObject; 4] =
                        [&bitrate_num, &keyframe_num, &fps_num, profile_val];
                    NSDictionary::from_slices(&keys, &vals)
                } else {
                    let keys = [avg_bps_key, kf_key, fps_key];
                    let vals: [&AnyObject; 3] = [&bitrate_num, &keyframe_num, &fps_num];
                    NSDictionary::from_slices(&keys, &vals)
                }
            }
            VideoCodec::Hevc => {
                if let (Some(reorder_key), Some(quality_key)) =
                    (AVVideoAllowFrameReorderingKey, AVVideoQualityKey)
                {
                    let keys = [avg_bps_key, kf_key, fps_key, reorder_key, quality_key];
                    let vals: [&AnyObject; 5] = [
                        &bitrate_num,
                        &keyframe_num,
                        &fps_num,
                        &no_reorder,
                        &hevc_quality,
                    ];
                    NSDictionary::from_slices(&keys, &vals)
                } else {
                    let keys = [avg_bps_key, kf_key, fps_key];
                    let vals: [&AnyObject; 3] = [&bitrate_num, &keyframe_num, &fps_num];
                    NSDictionary::from_slices(&keys, &vals)
                }
            }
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
        let queue_depth = recommended_stream_queue_depth(even_size.width, even_size.height, fps as u32);
        config.setQueueDepth(queue_depth as isize);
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
            Arc::clone(&stream_error),
            Arc::clone(&written_video_frames),
            Arc::clone(&dropped_video_frames),
            Arc::clone(&dropped_audio_samples),
        );
        let queue = DispatchQueue::new("com.apus.mp4-writer", DispatchQueueAttr::SERIAL);
        let proto: &ProtocolObject<dyn SCStreamOutput> = ProtocolObject::from_ref(&*delegate);
        let stream_delegate: &ProtocolObject<dyn SCStreamDelegate> =
            ProtocolObject::from_ref(&*delegate);

        let stream = SCStream::initWithFilter_configuration_delegate(
            SCStream::alloc(),
            filter,
            &config,
            Some(stream_delegate),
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
        if !writer.startWriting() {
            let err_msg = writer.error().map_or_else(
                || "unknown error".to_string(),
                |e| e.localizedDescription().to_string(),
            );
            return Err(PlatformError::Backend(format!(
                "AVAssetWriter startWriting failed: {err_msg}"
            )));
        }
        (
            stream,
            writer,
            video_input,
            sys_audio_input,
            mic_input,
            delegate,
            queue,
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
        // SAFETY: `stream` is valid on this error path.
        unsafe {
            stream.stopCaptureWithCompletionHandler(None);
        }
        // Drain any callback already executing on `com.apus.mp4-writer` before
        // touching the non-thread-safe `AVAssetWriter`.
        queue.exec_sync(|| {});
        // SAFETY: No callback is running on `com.apus.mp4-writer` and `stopped` is `true`.
        unsafe {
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
        fragment_interval_secs = DEFAULT_MP4_FRAGMENT_INTERVAL_SECS,
        "started SCStream + AVAssetWriter fMP4 recording"
    );

    Ok(MacMp4Recording {
        stream,
        writer,
        video_input,
        sys_audio_input,
        mic_input,
        delegate,
        queue,
        capture_sys_audio,
        capture_mic,
        session_started,
        stopped,
        stream_error,
        written_video_frames,
        dropped_video_frames,
        dropped_audio_samples,
        output_path: request.output_path.clone(),
    })
}

impl MacMp4Recording {
    fn stop_stream_internal(&mut self) -> Result<Option<String>, PlatformError> {
        if self.stopped.swap(true, Ordering::AcqRel) {
            return Ok(None);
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

        // Drain any `SCStreamOutput` callback already dispatched to
        // `com.apus.mp4-writer` before touching `AVAssetWriter` / inputs.
        self.queue.exec_sync(|| {});

        let recorded_stream_err = self.stream_error.lock().ok().and_then(|g| g.clone());
        let written_video = self.written_video_frames.load(Ordering::Relaxed);
        let dropped_video = self.dropped_video_frames.load(Ordering::Relaxed);
        let dropped_audio = self.dropped_audio_samples.load(Ordering::Relaxed);

        if !self.session_started.load(Ordering::Acquire) {
            // SAFETY: No frame arrived before stop; cancel cleanly instead of
            // finalizing an empty MP4 session.
            unsafe {
                self.writer.cancelWriting();
            }
            if let Some(err_msg) = recorded_stream_err {
                return Err(PlatformError::Backend(format!(
                    "MP4 recording stream stopped: {err_msg}"
                )));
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
            Duration::from_secs(10)
        };
        if done_rx.recv_timeout(flush_timeout).is_err() {
            return Err(PlatformError::Backend(
                "MP4 recording timed out while flushing fMP4 trailer to disk".to_string(),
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
        let warning = if let Some(ref err_msg) = recorded_stream_err {
            tracing::warn!(
                target: "apus::record",
                written_video_frames = written_video,
                dropped_video_frames = dropped_video,
                dropped_audio_samples = dropped_audio,
                stream_error = %err_msg,
                "finalized SCStream + AVAssetWriter fMP4 recording with stream error"
            );
            Some(format!("Recording interrupted: {err_msg}"))
        } else {
            tracing::info!(
                target: "apus::record",
                written_video_frames = written_video,
                dropped_video_frames = dropped_video,
                dropped_audio_samples = dropped_audio,
                stream_error = "none",
                "finalized SCStream + AVAssetWriter fMP4 recording"
            );
            None
        };
        Ok(warning)
    }
}

impl ActiveRecording for MacMp4Recording {
    fn stop(mut self: Box<Self>) -> Result<PathBuf, PlatformError> {
        let _ = self.stop_stream_internal()?;
        Ok(self.output_path.clone())
    }

    fn stop_with_warning(mut self: Box<Self>) -> Result<(PathBuf, Option<String>), PlatformError> {
        let warning = self.stop_stream_internal()?;
        Ok((self.output_path.clone(), warning))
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
                // Never block the macOS main thread in `Drop`; issue async stop
                // and serialize `cancelWriting` on `com.apus.mp4-writer` after
                // any in-flight `SCStreamOutput` callback finishes.
                self.stopped.store(true, Ordering::Release);
                let writer = SendWriter(self.writer.clone());
                // SAFETY: `self.stream` is a valid Objective-C object.
                unsafe {
                    self.stream.stopCaptureWithCompletionHandler(None);
                }
                self.queue.exec_async(move || {
                    // SAFETY: Serialized on `com.apus.mp4-writer` after any
                    // in-flight callback, and `stopped` is `true`.
                    unsafe {
                        writer.cancel();
                    }
                });
            } else {
                let _ = self.stop_stream_internal();
            }
        }
    }
}
