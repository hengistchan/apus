//! Live macOS 15+ MP4 screen recording via `SCStream` + `AVAssetWriter`.

use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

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
    AVVideoColorPrimaries_P3_D65, AVVideoColorPrimariesKey, AVVideoColorPropertiesKey,
    AVVideoCompressionPropertiesKey, AVVideoExpectedSourceFrameRateKey, AVVideoHeightKey,
    AVVideoMaxKeyFrameIntervalKey, AVVideoProfileLevelH264HighAutoLevel, AVVideoProfileLevelKey,
    AVVideoQualityKey, AVVideoTransferFunction_IEC_sRGB, AVVideoTransferFunction_ITU_R_709_2,
    AVVideoTransferFunctionKey, AVVideoWidthKey, AVVideoYCbCrMatrix_ITU_R_709_2,
    AVVideoYCbCrMatrixKey,
};
use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{kCGColorSpaceDisplayP3, kCGColorSpaceSRGB};
use objc2_core_media::{
    CMAudioFormatDescriptionGetStreamBasicDescription, CMSampleBuffer, CMSampleTimingInfo, CMTime,
    CMTimeFlags,
};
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

/// CoreAudio Linear PCM format constants for lightweight mic level metering.
const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_BIG_ENDIAN: u32 = 1 << 1;
const K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER: u32 = 1 << 2;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;

/// Maximum bytes copied onto the stack per mic callback when computing RMS level.
const MIC_METER_MAX_BYTES: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaTrack {
    Video,
    SysAudio,
    Microphone,
}

#[derive(Debug, Default)]
struct PauseTracker {
    paused: bool,
    pause_started_at: Option<Instant>,
    total_paused_ns: i64,
    session_start_pts_ns: Option<i64>,
    last_video_pts_ns: Option<i64>,
    last_sys_audio_pts_ns: Option<i64>,
    last_sys_audio_end_pts_ns: Option<i64>,
    last_mic_pts_ns: Option<i64>,
    last_mic_end_pts_ns: Option<i64>,
}

impl PauseTracker {
    fn pause(&mut self, now: Instant) -> bool {
        if self.paused {
            return false;
        }
        self.paused = true;
        self.pause_started_at = Some(now);
        true
    }

    fn resume(&mut self, now: Instant, session_started: bool) -> bool {
        if !self.paused {
            return false;
        }
        self.paused = false;
        if let Some(started) = self.pause_started_at.take()
            && session_started
        {
            let delta_ns = i64::try_from(now.saturating_duration_since(started).as_nanos())
                .unwrap_or(i64::MAX);
            self.total_paused_ns = self.total_paused_ns.saturating_add(delta_ns);
        }
        true
    }

    fn snapshot(&self) -> (bool, i64) {
        (self.paused, self.total_paused_ns)
    }

    /// Returns whether an in-flight sample prepared with `expected_offset_ns`
    /// may still be committed without crossing a `pause()` / `resume()`
    /// transition or violating per-track PTS monotonicity.
    fn can_commit(
        &self,
        track: MediaTrack,
        expected_offset_ns: i64,
        adjusted_pts_ns: Option<i64>,
        check_monotonic: bool,
    ) -> bool {
        if self.paused || self.total_paused_ns != expected_offset_ns {
            return false;
        }
        if check_monotonic
            && let Some(adj_ns) = adjusted_pts_ns
            && !self.can_accept(track, adj_ns)
        {
            return false;
        }
        true
    }

    fn can_accept(&self, track: MediaTrack, adjusted_pts_ns: i64) -> bool {
        if track != MediaTrack::Video
            && let Some(start_ns) = self.session_start_pts_ns
            && adjusted_pts_ns < start_ns
        {
            return false;
        }
        let (prev_pts, prev_end) = match track {
            MediaTrack::Video => (self.last_video_pts_ns, None),
            MediaTrack::SysAudio => (self.last_sys_audio_pts_ns, self.last_sys_audio_end_pts_ns),
            MediaTrack::Microphone => (self.last_mic_pts_ns, self.last_mic_end_pts_ns),
        };
        if prev_pts.is_some_and(|p| adjusted_pts_ns <= p) {
            return false;
        }
        // Allow a 1 ms margin for host-clock drift or sub-microsecond rounding
        // jitter while still rejecting real pause/resume overlaps (10-21+ ms).
        const AUDIO_END_JITTER_MARGIN_NS: i64 = 1_000_000;
        prev_end.is_none_or(|end| adjusted_pts_ns >= end.saturating_sub(AUDIO_END_JITTER_MARGIN_NS))
    }

    fn record_session_start(&mut self, start_pts_ns: i64) {
        if self.session_start_pts_ns.is_none() {
            self.session_start_pts_ns = Some(start_pts_ns);
        }
    }

    fn record_written(
        &mut self,
        track: MediaTrack,
        adjusted_pts_ns: i64,
        duration_ns: Option<i64>,
    ) {
        if track == MediaTrack::Video {
            self.record_session_start(adjusted_pts_ns);
        }
        let (pts_slot, end_slot) = match track {
            MediaTrack::Video => (&mut self.last_video_pts_ns, None),
            MediaTrack::SysAudio => (
                &mut self.last_sys_audio_pts_ns,
                Some(&mut self.last_sys_audio_end_pts_ns),
            ),
            MediaTrack::Microphone => (
                &mut self.last_mic_pts_ns,
                Some(&mut self.last_mic_end_pts_ns),
            ),
        };
        *pts_slot = Some(adjusted_pts_ns);
        if let Some(end_slot) = end_slot {
            *end_slot = duration_ns
                .filter(|&d| d > 0)
                .map(|d| adjusted_pts_ns.saturating_add(d));
        }
    }
}

fn is_numeric_cmtime(time: CMTime) -> bool {
    time.timescale > 0
        && time.flags.contains(CMTimeFlags::Valid)
        && !time.flags.intersects(CMTimeFlags::ImpliedValueFlagsMask)
}

fn cmtime_to_ns(time: CMTime) -> Option<i64> {
    if !is_numeric_cmtime(time) {
        return None;
    }
    let ns = (i128::from(time.value) * 1_000_000_000i128) / i128::from(time.timescale);
    Some(ns.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64)
}

fn subtract_ns_from_cmtime(time: CMTime, offset_ns: i64) -> CMTime {
    if offset_ns == 0 || !is_numeric_cmtime(time) {
        return time;
    }
    let offset_value = ((i128::from(offset_ns) * i128::from(time.timescale)) / 1_000_000_000i128)
        .clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64;
    CMTime {
        value: time.value.saturating_sub(offset_value),
        timescale: time.timescale,
        flags: time.flags,
        epoch: time.epoch,
    }
}

fn validated_timing_count(actual: isize, capacity: usize) -> Option<usize> {
    if actual <= 0 {
        return None;
    }
    let count = usize::try_from(actual).ok()?;
    (count <= capacity).then_some(count)
}

/// Returns a shallow copy of `sample_buffer` with PTS (and valid DTS) shifted
/// earlier by `offset_ns`, without copying underlying pixel or audio memory.
///
/// # Safety
/// `sample_buffer` must be a valid `CMSampleBuffer` reference.
unsafe fn shift_sample_buffer_timing(
    sample_buffer: &CMSampleBuffer,
    offset_ns: i64,
) -> Option<CFRetained<CMSampleBuffer>> {
    if offset_ns <= 0 {
        return None;
    }
    let mut needed: isize = 0;
    // SAFETY: Querying timing entry count with null output array.
    let status =
        unsafe { sample_buffer.sample_timing_info_array(0, std::ptr::null_mut(), &mut needed) };
    if status != 0 || needed <= 0 {
        return None;
    }
    let count = usize::try_from(needed).ok()?;
    let zero_time = CMTime {
        value: 0,
        timescale: 1,
        flags: CMTimeFlags::empty(),
        epoch: 0,
    };
    let mut timings = vec![
        CMSampleTimingInfo {
            duration: zero_time,
            presentationTimeStamp: zero_time,
            decodeTimeStamp: zero_time,
        };
        count
    ];
    let mut actual: isize = 0;
    // SAFETY: `timings` has capacity and length for `needed` `CMSampleTimingInfo` entries.
    let fill_status = unsafe {
        sample_buffer.sample_timing_info_array(needed, timings.as_mut_ptr(), &mut actual)
    };
    if fill_status != 0 {
        return None;
    }
    let actual_count = validated_timing_count(actual, timings.len())?;
    for entry in &mut timings[..actual_count] {
        entry.presentationTimeStamp =
            subtract_ns_from_cmtime(entry.presentationTimeStamp, offset_ns);
        if is_numeric_cmtime(entry.decodeTimeStamp) {
            entry.decodeTimeStamp = subtract_ns_from_cmtime(entry.decodeTimeStamp, offset_ns);
        }
    }

    let mut out_ptr: *mut CMSampleBuffer = std::ptr::null_mut();
    // SAFETY: `actual_count <= timings.len()`, `timings[..actual_count]` holds valid timing entries, and `out_ptr` is non-null.
    let copy_status = unsafe {
        CMSampleBuffer::create_copy_with_new_timing(
            None,
            sample_buffer,
            actual_count as isize,
            timings.as_ptr(),
            NonNull::from(&mut out_ptr),
        )
    };
    if copy_status != 0 {
        return None;
    }
    let non_null = NonNull::new(out_ptr)?;
    // SAFETY: `CMSampleBufferCreateCopyWithNewTiming` follows CoreFoundation Create Rule (+1 retained).
    Some(unsafe { CFRetained::from_raw(non_null) })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PcmSampleFormat {
    Float32Le,
    Float32Be,
    Int16Le,
    Int16Be,
}

fn classify_pcm_format(
    format_id: u32,
    format_flags: u32,
    bits_per_channel: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
) -> Option<PcmSampleFormat> {
    if format_id != K_AUDIO_FORMAT_LINEAR_PCM || channels_per_frame == 0 {
        return None;
    }
    let is_packed = (format_flags & K_AUDIO_FORMAT_FLAG_IS_PACKED) != 0;
    if !is_packed {
        return None;
    }
    let is_non_interleaved = (format_flags & K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED) != 0;
    // Non-interleaved multi-channel buffers store separate channel planes; reject
    // them so the meter never silently reads only channel 0.
    if is_non_interleaved && channels_per_frame > 1 {
        return None;
    }
    let is_float = (format_flags & K_AUDIO_FORMAT_FLAG_IS_FLOAT) != 0;
    let is_signed_int = (format_flags & K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER) != 0;
    let is_big_endian = (format_flags & K_AUDIO_FORMAT_FLAG_IS_BIG_ENDIAN) != 0;
    let format = match (is_float, is_signed_int, bits_per_channel, is_big_endian) {
        (true, _, 32, false) => PcmSampleFormat::Float32Le,
        (true, _, 32, true) => PcmSampleFormat::Float32Be,
        (false, true, 16, false) => PcmSampleFormat::Int16Le,
        (false, true, 16, true) => PcmSampleFormat::Int16Be,
        _ => return None,
    };
    let sample_bytes = bits_per_channel / 8;
    let expected_bytes_per_frame = if is_non_interleaved {
        sample_bytes
    } else {
        sample_bytes.checked_mul(channels_per_frame)?
    };
    if bytes_per_frame != expected_bytes_per_frame {
        return None;
    }
    Some(format)
}

fn compute_pcm_rms_level(bytes: &[u8], format: PcmSampleFormat) -> f32 {
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    match format {
        PcmSampleFormat::Float32Le | PcmSampleFormat::Float32Be => {
            for &raw in bytes.as_chunks::<4>().0 {
                let sample = if format == PcmSampleFormat::Float32Le {
                    f32::from_le_bytes(raw)
                } else {
                    f32::from_be_bytes(raw)
                };
                if sample.is_finite() {
                    let clamped = f64::from(sample.clamp(-1.0, 1.0));
                    sum_sq += clamped * clamped;
                    count += 1;
                }
            }
        }
        PcmSampleFormat::Int16Le | PcmSampleFormat::Int16Be => {
            for &raw in bytes.as_chunks::<2>().0 {
                let sample = if format == PcmSampleFormat::Int16Le {
                    i16::from_le_bytes(raw)
                } else {
                    i16::from_be_bytes(raw)
                };
                let normalized = f64::from(sample) / f64::from(i16::MAX);
                sum_sq += normalized * normalized;
                count += 1;
            }
        }
    }
    if count == 0 {
        return 0.0;
    }
    (sum_sq / count as f64).sqrt().clamp(0.0, 1.0) as f32
}

/// Computes a normalized RMS input level in `[0.0, 1.0]` from a microphone
/// `CMSampleBuffer`, returning `0.0` for unexpected or compressed formats.
///
/// # Safety
/// `sample_buffer` must be a valid `CMSampleBuffer` reference.
unsafe fn compute_sample_buffer_mic_level(sample_buffer: &CMSampleBuffer) -> f32 {
    // SAFETY: Read-only getter on a valid `CMSampleBuffer`.
    let Some(fmt_desc) = (unsafe { sample_buffer.format_description() }) else {
        return 0.0;
    };
    // SAFETY: Returns null for non-audio format descriptions.
    let asbd_ptr = unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(&fmt_desc) };
    if asbd_ptr.is_null() {
        return 0.0;
    }
    // SAFETY: `asbd_ptr` is non-null and owned by the retained `fmt_desc`.
    let (format_id, format_flags, bits_per_channel, bytes_per_frame, channels_per_frame) = unsafe {
        let asbd = &*asbd_ptr;
        (
            asbd.mFormatID,
            asbd.mFormatFlags,
            asbd.mBitsPerChannel,
            asbd.mBytesPerFrame,
            asbd.mChannelsPerFrame,
        )
    };
    let Some(pcm_fmt) = classify_pcm_format(
        format_id,
        format_flags,
        bits_per_channel,
        bytes_per_frame,
        channels_per_frame,
    ) else {
        return 0.0;
    };

    // SAFETY: Read-only getter on a valid `CMSampleBuffer`.
    let Some(block_buf) = (unsafe { sample_buffer.data_buffer() }) else {
        return 0.0;
    };
    // SAFETY: Read-only byte length query on a valid `CMBlockBuffer`.
    let total_len = unsafe { block_buf.data_length() };
    let sample_width = match pcm_fmt {
        PcmSampleFormat::Float32Le | PcmSampleFormat::Float32Be => 4usize,
        PcmSampleFormat::Int16Le | PcmSampleFormat::Int16Be => 2usize,
    };
    let copy_len = total_len.min(MIC_METER_MAX_BYTES) / sample_width * sample_width;
    if copy_len == 0 {
        return 0.0;
    }
    let mut scratch = [0u8; MIC_METER_MAX_BYTES];
    let dst = NonNull::from(&mut scratch[..copy_len]).cast();
    // SAFETY: `dst` covers the full writable `scratch[..copy_len]` slice and `copy_len <= total_len`.
    let status = unsafe { block_buf.copy_data_bytes(0, copy_len, dst) };
    if status != 0 {
        return 0.0;
    }
    compute_pcm_rms_level(&scratch[..copy_len], pcm_fmt)
}

fn store_mic_level_if_active(
    stopped: &AtomicBool,
    pause_tracker: &Mutex<PauseTracker>,
    mic_level: &AtomicU32,
    level: f32,
) {
    // Hold `pause_tracker` across the paused check and store so a preempted
    // callback cannot overwrite the `0.0` written by `pause()`.
    if let Ok(tracker) = pause_tracker.lock()
        && !tracker.paused
        && !stopped.load(Ordering::Acquire)
    {
        mic_level.store(level.to_bits(), Ordering::Release);
    }
}

/// Computes a crisp high-bitrate target (bps) scaled by pixel rate and codec
/// so dense Retina UI text stays sharp even during rapid scrolling.
fn compute_mp4_target_bitrate(width: u32, height: u32, fps: u32, codec: VideoCodec) -> u64 {
    let pixels_per_sec = f64::from(width) * f64::from(height) * f64::from(fps.max(1));
    let (bpp, min_bps, max_bps) = match codec {
        VideoCodec::H264 => (0.35, 12_000_000.0, 250_000_000.0),
        VideoCodec::Hevc => (0.25, 10_000_000.0, 180_000_000.0),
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
    pause_tracker: Arc<Mutex<PauseTracker>>,
    mic_level: Arc<AtomicU32>,
    stream_error: Arc<Mutex<Option<String>>>,
    written_video_frames: Arc<AtomicU64>,
    dropped_video_frames: Arc<AtomicU64>,
    dropped_audio_samples: Arc<AtomicU64>,
}

impl WriterDelegateIvars {
    /// Appends an audio or microphone sample buffer with pause-offset timing
    /// adjustment and per-track monotonicity checks.
    ///
    /// # Safety
    /// Caller must run serialized on `com.apus.mp4-writer`.
    unsafe fn append_audio_sample(
        &self,
        track: MediaTrack,
        input: &AVAssetWriterInput,
        sample_buffer: &CMSampleBuffer,
        offset_ns: i64,
    ) {
        if !self.session_started.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: `presentation_time_stamp` is a read-only getter.
        let raw_pts = unsafe { CMSampleBuffer::presentation_time_stamp(sample_buffer) };
        let adjusted_pts_ns = cmtime_to_ns(raw_pts).map(|ns| ns.saturating_sub(offset_ns));
        if let Some(adj_ns) = adjusted_pts_ns
            && let Ok(tracker) = self.pause_tracker.lock()
            && !tracker.can_accept(track, adj_ns)
        {
            self.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
            return;
        }
        // SAFETY: `isReadyForMoreMediaData` is called on the owning serial queue.
        if !unsafe { input.isReadyForMoreMediaData() } {
            self.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let shifted = if offset_ns > 0 {
            // SAFETY: `sample_buffer` is valid for the duration of this callback.
            let Some(buf) = (unsafe { shift_sample_buffer_timing(sample_buffer, offset_ns) })
            else {
                self.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
                return;
            };
            Some(buf)
        } else {
            None
        };
        let to_append = shifted.as_deref().unwrap_or(sample_buffer);
        // SAFETY: `duration` is a read-only getter on a valid `CMSampleBuffer`.
        let duration_ns = cmtime_to_ns(unsafe { CMSampleBuffer::duration(to_append) });
        // Hold `pause_tracker` across the final pause/offset validation,
        // `appendSampleBuffer`, and `record_written` so a concurrent
        // `pause()` + `resume()` cannot advance `total_paused_ns` while a
        // pre-pause sample writes a stale watermark into the tracker.
        let Ok(mut tracker) = self.pause_tracker.lock() else {
            return;
        };
        if self.stopped.load(Ordering::Acquire)
            || !self.session_started.load(Ordering::Acquire)
            || !tracker.can_commit(track, offset_ns, adjusted_pts_ns, true)
        {
            return;
        }
        // SAFETY: Serialized on `com.apus.mp4-writer`.
        if unsafe { input.appendSampleBuffer(to_append) } {
            if let Some(adj_ns) = adjusted_pts_ns {
                tracker.record_written(track, adj_ns, duration_ns);
            }
        } else {
            self.dropped_audio_samples.fetch_add(1, Ordering::Relaxed);
        }
    }
}

define_class!(
    // SAFETY: `WriterStreamDelegate` subclasses `NSObject` cleanly; all
    // `SCStreamOutput` callbacks are serialized on `com.apus.mp4-writer` and
    // `stopped`/`session_started`/`mic_level` use atomics.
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
            let (is_paused, offset_ns) = ivars
                .pause_tracker
                .lock()
                .map_or((false, 0), |t| t.snapshot());
            if is_paused {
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
                            let raw_pts = CMSampleBuffer::presentation_time_stamp(sample_buffer);
                            let adjusted_pts_ns =
                                cmtime_to_ns(raw_pts).map(|ns| ns.saturating_sub(offset_ns));
                            let started = ivars.session_started.load(Ordering::Acquire);
                            if started
                                && let Some(adj_ns) = adjusted_pts_ns
                                && let Ok(tracker) = ivars.pause_tracker.lock()
                                && !tracker.can_accept(MediaTrack::Video, adj_ns)
                            {
                                return;
                            }
                            if !ivars.video_input.isReadyForMoreMediaData() {
                                ivars.dropped_video_frames.fetch_add(1, Ordering::Relaxed);
                                return;
                            }
                            let shifted = if offset_ns > 0 {
                                let Some(buf) =
                                    shift_sample_buffer_timing(sample_buffer, offset_ns)
                                else {
                                    ivars.dropped_video_frames.fetch_add(1, Ordering::Relaxed);
                                    return;
                                };
                                Some(buf)
                            } else {
                                None
                            };
                            let to_append = shifted.as_deref().unwrap_or(sample_buffer);
                            let session_pts = CMSampleBuffer::presentation_time_stamp(to_append);
                            // Hold `pause_tracker` across final validation,
                            // optional session start, `appendSampleBuffer`, and
                            // `record_written` so a concurrent `pause()` +
                            // `resume()` cannot poison `last_video_pts_ns`.
                            let Ok(mut tracker) = ivars.pause_tracker.lock() else {
                                return;
                            };
                            let started_now = ivars.session_started.load(Ordering::Acquire);
                            if ivars.stopped.load(Ordering::Acquire)
                                || !tracker.can_commit(
                                    MediaTrack::Video,
                                    offset_ns,
                                    adjusted_pts_ns,
                                    started_now,
                                )
                            {
                                return;
                            }
                            if !ivars.session_started.swap(true, Ordering::AcqRel) {
                                ivars.writer.startSessionAtSourceTime(session_pts);
                                if let Some(start_ns) = cmtime_to_ns(session_pts) {
                                    tracker.record_session_start(start_ns);
                                }
                            }
                            if ivars.video_input.appendSampleBuffer(to_append) {
                                ivars.written_video_frames.fetch_add(1, Ordering::Relaxed);
                                if let Some(adj_ns) = adjusted_pts_ns {
                                    tracker.record_written(MediaTrack::Video, adj_ns, None);
                                }
                            } else {
                                ivars.dropped_video_frames.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        SCStreamOutputType::Audio => {
                            if let Some(ref input) = ivars.sys_audio_input {
                                ivars.append_audio_sample(
                                    MediaTrack::SysAudio,
                                    input,
                                    sample_buffer,
                                    offset_ns,
                                );
                            }
                        }
                        SCStreamOutputType::Microphone => {
                            let level = compute_sample_buffer_mic_level(sample_buffer);
                            store_mic_level_if_active(
                                &ivars.stopped,
                                &ivars.pause_tracker,
                                &ivars.mic_level,
                                level,
                            );
                            if let Some(ref input) = ivars.mic_input {
                                ivars.append_audio_sample(
                                    MediaTrack::Microphone,
                                    input,
                                    sample_buffer,
                                    offset_ns,
                                );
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
    fn new(ivars: WriterDelegateIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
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
    paused: Arc<AtomicBool>,
    pause_tracker: Arc<Mutex<PauseTracker>>,
    mic_level: Arc<AtomicU32>,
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
    use_display_p3: bool,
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
    let paused = Arc::new(AtomicBool::new(false));
    let pause_tracker = Arc::new(Mutex::new(PauseTracker::default()));
    let mic_level = Arc::new(AtomicU32::new(0.0f32.to_bits()));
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
        let cp_val = if use_display_p3 {
            AVVideoColorPrimaries_P3_D65.ok_or_else(|| {
                PlatformError::Backend("AVVideoColorPrimaries_P3_D65 unavailable".to_string())
            })?
        } else {
            AVVideoColorPrimaries_ITU_R_709_2.ok_or_else(|| {
                PlatformError::Backend("AVVideoColorPrimaries_ITU_R_709_2 unavailable".to_string())
            })?
        };
        let tf_val = if use_display_p3 {
            AVVideoTransferFunction_IEC_sRGB.ok_or_else(|| {
                PlatformError::Backend("AVVideoTransferFunction_IEC_sRGB unavailable".to_string())
            })?
        } else {
            AVVideoTransferFunction_ITU_R_709_2.ok_or_else(|| {
                PlatformError::Backend(
                    "AVVideoTransferFunction_ITU_R_709_2 unavailable".to_string(),
                )
            })?
        };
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
        config.setColorSpaceName(if use_display_p3 {
            kCGColorSpaceDisplayP3
        } else {
            kCGColorSpaceSRGB
        });
        let queue_depth =
            recommended_stream_queue_depth(even_size.width, even_size.height, fps as u32);
        config.setQueueDepth(queue_depth as isize);
        config.setMinimumFrameInterval(CMTime {
            value: 1,
            timescale: fps,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        });

        let delegate = WriterStreamDelegate::new(WriterDelegateIvars {
            writer: writer.clone(),
            video_input: video_input.clone(),
            sys_audio_input: sys_audio_input.clone(),
            mic_input: mic_input.clone(),
            session_started: Arc::clone(&session_started),
            stopped: Arc::clone(&stopped),
            pause_tracker: Arc::clone(&pause_tracker),
            mic_level: Arc::clone(&mic_level),
            stream_error: Arc::clone(&stream_error),
            written_video_frames: Arc::clone(&written_video_frames),
            dropped_video_frames: Arc::clone(&dropped_video_frames),
            dropped_audio_samples: Arc::clone(&dropped_audio_samples),
        });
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
        paused,
        pause_tracker,
        mic_level,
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
        self.mic_level.store(0.0f32.to_bits(), Ordering::Release);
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

    fn pause(&self) -> Result<(), PlatformError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(PlatformError::Backend(
                "cannot pause a stopped recording".to_string(),
            ));
        }
        if let Ok(mut tracker) = self.pause_tracker.lock() {
            tracker.pause(Instant::now());
            self.paused.store(true, Ordering::Release);
            self.mic_level.store(0.0f32.to_bits(), Ordering::Release);
        }
        Ok(())
    }

    fn resume(&self) -> Result<(), PlatformError> {
        if self.stopped.load(Ordering::Acquire) {
            return Err(PlatformError::Backend(
                "cannot resume a stopped recording".to_string(),
            ));
        }
        if let Ok(mut tracker) = self.pause_tracker.lock() {
            tracker.resume(Instant::now(), self.session_started.load(Ordering::Acquire));
            self.paused.store(false, Ordering::Release);
        }
        Ok(())
    }

    fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    fn mic_level(&self) -> f32 {
        f32::from_bits(self.mic_level.load(Ordering::Acquire)).clamp(0.0, 1.0)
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

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_cmtime(value: i64, timescale: i32) -> CMTime {
        CMTime {
            value,
            timescale,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        }
    }

    #[test]
    fn mp4_bitrate_keeps_5k60_text_above_legacy_100mbps_cap() {
        let hd = compute_mp4_target_bitrate(1920, 1080, 60, VideoCodec::H264);
        assert!(
            hd < 100_000_000,
            "1080p60 should stay below the old 100 Mbps ceiling, got {hd}"
        );
        let five_k = compute_mp4_target_bitrate(5120, 2880, 60, VideoCodec::H264);
        assert!(
            five_k > 100_000_000,
            "5K60 H.264 must not stay clamped at 100 Mbps, got {five_k}"
        );
        let five_k_hevc = compute_mp4_target_bitrate(5120, 2880, 60, VideoCodec::Hevc);
        assert!(
            five_k_hevc > 80_000_000,
            "5K60 HEVC must not stay clamped at 80 Mbps, got {five_k_hevc}"
        );
    }

    #[test]
    fn pause_tracker_accumulates_offset_and_ignores_pause_before_session() {
        let t0 = Instant::now();
        let mut tracker = PauseTracker::default();

        // Pause/resume before first video frame does not shift timestamps.
        assert!(tracker.pause(t0));
        assert!(!tracker.pause(t0 + Duration::from_millis(50)));
        assert_eq!(tracker.snapshot(), (true, 0));
        assert!(tracker.resume(t0 + Duration::from_millis(500), false));
        assert!(!tracker.resume(t0 + Duration::from_millis(600), false));
        assert_eq!(tracker.snapshot(), (false, 0));

        // Multiple pause/resume cycles after session starts accumulate cleanly.
        tracker.record_written(MediaTrack::Video, 1_000_000_000, None);
        assert!(tracker.pause(t0 + Duration::from_secs(1)));
        assert!(tracker.resume(t0 + Duration::from_secs(3), true));
        assert_eq!(tracker.snapshot(), (false, 2_000_000_000));

        assert!(tracker.pause(t0 + Duration::from_secs(5)));
        assert!(tracker.resume(t0 + Duration::from_millis(5_250), true));
        assert_eq!(tracker.snapshot(), (false, 2_250_000_000));
    }

    #[test]
    fn pause_tracker_enforces_monotonic_pts_and_session_start() {
        let mut tracker = PauseTracker::default();
        tracker.record_written(MediaTrack::Video, 500_000_000, None);
        assert!(!tracker.can_accept(MediaTrack::Video, 500_000_000));
        assert!(!tracker.can_accept(MediaTrack::Video, 499_999_999));
        assert!(tracker.can_accept(MediaTrack::Video, 516_666_667));

        // Audio earlier than video session start is rejected.
        assert!(!tracker.can_accept(MediaTrack::SysAudio, 499_000_000));
        assert!(tracker.can_accept(MediaTrack::SysAudio, 500_000_000));
        tracker.record_written(MediaTrack::SysAudio, 500_000_000, Some(20_000_000));
        // Duplicate PTS and 10 ms overlap inside previous duration are rejected.
        assert!(!tracker.can_accept(MediaTrack::SysAudio, 500_000_000));
        assert!(!tracker.can_accept(MediaTrack::SysAudio, 510_000_000));
        assert!(!tracker.can_accept(MediaTrack::SysAudio, 518_999_999));
        // Sub-millisecond drift/jitter (1 ns and exact 1 ms margin) is accepted.
        assert!(tracker.can_accept(MediaTrack::SysAudio, 519_000_000));
        assert!(tracker.can_accept(MediaTrack::SysAudio, 519_999_999));
        // Contiguous buffer starting at previous end PTS is accepted.
        assert!(tracker.can_accept(MediaTrack::SysAudio, 520_000_000));
        // Missing/zero duration clears the previous end-time bound.
        tracker.record_written(MediaTrack::SysAudio, 520_000_000, None);
        assert!(tracker.can_accept(MediaTrack::SysAudio, 521_000_000));

        // Microphone track is tracked independently of system audio.
        assert!(tracker.can_accept(MediaTrack::Microphone, 500_000_000));
        tracker.record_written(MediaTrack::Microphone, 500_000_000, Some(10_000_000));
        assert!(!tracker.can_accept(MediaTrack::Microphone, 505_000_000));
        assert!(tracker.can_accept(MediaTrack::Microphone, 510_000_000));
    }

    #[test]
    fn pause_tracker_record_session_start_gates_audio_without_advancing_video_pts() {
        let mut tracker = PauseTracker::default();
        tracker.record_session_start(1_000_000_000);
        // Subsequent call does not overwrite the initial session start.
        tracker.record_session_start(2_000_000_000);
        assert!(!tracker.can_accept(MediaTrack::SysAudio, 999_999_999));
        assert!(tracker.can_accept(MediaTrack::SysAudio, 1_000_000_000));
        // First frame retry remains allowed when only session start was latched.
        assert!(tracker.can_accept(MediaTrack::Video, 1_000_000_000));
    }

    #[test]
    fn pause_tracker_can_commit_rejects_stale_snapshot_after_pause_resume() {
        let t0 = Instant::now();
        let mut tracker = PauseTracker::default();
        tracker.record_written(MediaTrack::Video, 0, None);
        tracker.record_written(MediaTrack::SysAudio, 0, Some(20_000_000));

        // Callback snapshots active state before pause/resume advances offset.
        let (paused, stale_offset_ns) = tracker.snapshot();
        assert!(!paused);
        assert_eq!(stale_offset_ns, 0);

        // Concurrent pause for 500ms while callback is in flight.
        assert!(tracker.pause(t0 + Duration::from_millis(100)));
        assert!(!tracker.can_commit(MediaTrack::Video, stale_offset_ns, Some(100_000_000), true));

        assert!(tracker.resume(t0 + Duration::from_millis(600), true));
        let (_, new_offset_ns) = tracker.snapshot();
        assert_eq!(new_offset_ns, 500_000_000);

        // Stale pre-pause video and audio samples MUST be rejected so they
        // cannot push `last_*_pts_ns` 500ms ahead of the post-resume timeline.
        assert!(!tracker.can_commit(MediaTrack::Video, stale_offset_ns, Some(100_000_000), true,));
        assert!(!tracker.can_commit(
            MediaTrack::SysAudio,
            stale_offset_ns,
            Some(100_000_000),
            true,
        ));

        // Post-resume samples carrying the updated offset are accepted.
        assert!(tracker.can_commit(MediaTrack::Video, new_offset_ns, Some(110_000_000), true,));
        assert!(tracker.can_commit(MediaTrack::SysAudio, new_offset_ns, Some(110_000_000), true,));
    }

    #[test]
    fn validated_timing_count_rejects_out_of_bounds_counts() {
        assert_eq!(validated_timing_count(0, 4), None);
        assert_eq!(validated_timing_count(-1, 4), None);
        assert_eq!(validated_timing_count(1, 4), Some(1));
        assert_eq!(validated_timing_count(4, 4), Some(4));
        assert_eq!(validated_timing_count(5, 4), None);
    }

    #[test]
    fn store_mic_level_if_active_respects_paused_and_stopped_states() {
        let stopped = AtomicBool::new(false);
        let pause_tracker = Mutex::new(PauseTracker::default());
        let mic_level = AtomicU32::new(0.0f32.to_bits());

        store_mic_level_if_active(&stopped, &pause_tracker, &mic_level, 0.75);
        assert_eq!(f32::from_bits(mic_level.load(Ordering::Acquire)), 0.75);

        if let Ok(mut tracker) = pause_tracker.lock() {
            tracker.pause(Instant::now());
            mic_level.store(0.0f32.to_bits(), Ordering::Release);
        }
        store_mic_level_if_active(&stopped, &pause_tracker, &mic_level, 0.9);
        assert_eq!(f32::from_bits(mic_level.load(Ordering::Acquire)), 0.0);

        if let Ok(mut tracker) = pause_tracker.lock() {
            tracker.resume(Instant::now(), true);
        }
        stopped.store(true, Ordering::Release);
        store_mic_level_if_active(&stopped, &pause_tracker, &mic_level, 0.5);
        assert_eq!(f32::from_bits(mic_level.load(Ordering::Acquire)), 0.0);
    }

    #[test]
    fn cmtime_offset_math_handles_video_audio_and_special_flags() {
        let video_pts = valid_cmtime(3_500_000_000, 1_000_000_000);
        assert_eq!(cmtime_to_ns(video_pts), Some(3_500_000_000));
        let shifted_video = subtract_ns_from_cmtime(video_pts, 2_000_000_000);
        let shifted_video_value = shifted_video.value;
        assert_eq!(shifted_video_value, 1_500_000_000);
        assert_eq!(shifted_video.timescale, 1_000_000_000);

        let audio_pts = valid_cmtime(48_000 * 4, 48_000);
        assert_eq!(cmtime_to_ns(audio_pts), Some(4_000_000_000));
        let shifted_audio = subtract_ns_from_cmtime(audio_pts, 1_500_000_000);
        let shifted_audio_value = shifted_audio.value;
        assert_eq!(shifted_audio_value, 48_000 * 2 + 24_000);
        assert_eq!(shifted_audio.timescale, 48_000);

        let invalid = CMTime {
            value: 0,
            timescale: 0,
            flags: CMTimeFlags::empty(),
            epoch: 0,
        };
        assert_eq!(cmtime_to_ns(invalid), None);
        let invalid_shifted_value = subtract_ns_from_cmtime(invalid, 1_000).value;
        assert_eq!(invalid_shifted_value, 0);

        let indefinite = CMTime {
            value: 0,
            timescale: 1,
            flags: CMTimeFlags::Valid | CMTimeFlags::Indefinite,
            epoch: 0,
        };
        assert_eq!(cmtime_to_ns(indefinite), None);
    }

    #[test]
    fn pcm_format_classification_and_rms_computation() {
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                32,
                8,
                2
            ),
            Some(PcmSampleFormat::Float32Le)
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT
                    | K_AUDIO_FORMAT_FLAG_IS_BIG_ENDIAN
                    | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                32,
                4,
                1
            ),
            Some(PcmSampleFormat::Float32Be)
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                16,
                4,
                2
            ),
            Some(PcmSampleFormat::Int16Le)
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_SIGNED_INTEGER
                    | K_AUDIO_FORMAT_FLAG_IS_BIG_ENDIAN
                    | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                16,
                2,
                1
            ),
            Some(PcmSampleFormat::Int16Be)
        );
        // Mono non-interleaved packed PCM has all samples in one contiguous buffer.
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT
                    | K_AUDIO_FORMAT_FLAG_IS_PACKED
                    | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
                32,
                4,
                1
            ),
            Some(PcmSampleFormat::Float32Le)
        );
        // Reject unpacked, padded stride, zero channels, and multi-channel non-interleaved.
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT,
                32,
                4,
                1
            ),
            None
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                32,
                12,
                2
            ),
            None
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                32,
                4,
                0
            ),
            None
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT
                    | K_AUDIO_FORMAT_FLAG_IS_PACKED
                    | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
                32,
                4,
                2
            ),
            None
        );
        // Compressed AAC or unsupported bit depths return None.
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_MPEG4_AAC,
                K_AUDIO_FORMAT_FLAG_IS_PACKED,
                16,
                4,
                2
            ),
            None
        );
        assert_eq!(
            classify_pcm_format(
                K_AUDIO_FORMAT_LINEAR_PCM,
                K_AUDIO_FORMAT_FLAG_IS_FLOAT | K_AUDIO_FORMAT_FLAG_IS_PACKED,
                24,
                6,
                2
            ),
            None
        );

        // Silence is 0.0; half-scale constant float32 is 0.5; NaN/Inf ignored; trailing byte ignored.
        let mut f32_bytes = Vec::new();
        for s in [0.5f32, -0.5f32, f32::NAN, f32::INFINITY] {
            f32_bytes.extend_from_slice(&s.to_le_bytes());
        }
        f32_bytes.push(0xFF);
        let rms_f32 = compute_pcm_rms_level(&f32_bytes, PcmSampleFormat::Float32Le);
        assert!((rms_f32 - 0.5).abs() < 1e-5, "got {rms_f32}");

        // Full-scale big-endian int16 is ~1.0.
        let mut i16_be_bytes = Vec::new();
        i16_be_bytes.extend_from_slice(&i16::MAX.to_be_bytes());
        i16_be_bytes.extend_from_slice(&(-i16::MAX).to_be_bytes());
        let rms_i16 = compute_pcm_rms_level(&i16_be_bytes, PcmSampleFormat::Int16Be);
        assert!((rms_i16 - 1.0).abs() < 1e-4, "got {rms_i16}");

        assert_eq!(compute_pcm_rms_level(&[], PcmSampleFormat::Int16Le), 0.0);
    }
}
