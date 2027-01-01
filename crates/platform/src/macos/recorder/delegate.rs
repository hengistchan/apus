//! `SCStreamOutput` / `SCStreamDelegate` sample-buffer writer delegate, PTS
//! pause-offset retiming, and target bitrate heuristics for MP4 screen recording.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use apus_core::recording::VideoCodec;
use objc2::rc::Retained;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_av_foundation::{AVAssetWriter, AVAssetWriterInput, AVAssetWriterStatus};
use objc2_core_media::CMSampleBuffer;
use objc2_foundation::{NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{SCStream, SCStreamDelegate, SCStreamOutput, SCStreamOutputType};

use super::audio_meter::{compute_sample_buffer_mic_level, store_mic_level_if_active};
use super::pause::{MediaTrack, PauseTracker, cmtime_to_ns, shift_sample_buffer_timing};

/// Computes a crisp high-bitrate target (bps) scaled by pixel rate and codec
/// so dense Retina UI text stays sharp even during rapid scrolling.
pub(super) fn compute_mp4_target_bitrate(
    width: u32,
    height: u32,
    fps: u32,
    codec: VideoCodec,
) -> u64 {
    let pixels_per_sec = f64::from(width) * f64::from(height) * f64::from(fps.max(1));
    let (bpp, min_bps, max_bps) = match codec {
        VideoCodec::H264 => (0.35, 12_000_000.0, 250_000_000.0),
        VideoCodec::Hevc => (0.25, 10_000_000.0, 180_000_000.0),
    };
    (pixels_per_sec * bpp).clamp(min_bps, max_bps).round() as u64
}

pub(super) struct WriterDelegateIvars {
    pub(super) writer: Retained<AVAssetWriter>,
    pub(super) video_input: Retained<AVAssetWriterInput>,
    pub(super) sys_audio_input: Option<Retained<AVAssetWriterInput>>,
    pub(super) mic_input: Option<Retained<AVAssetWriterInput>>,
    pub(super) session_started: Arc<AtomicBool>,
    pub(super) stopped: Arc<AtomicBool>,
    pub(super) pause_tracker: Arc<Mutex<PauseTracker>>,
    pub(super) mic_level: Arc<AtomicU32>,
    pub(super) stream_error: Arc<Mutex<Option<String>>>,
    pub(super) written_video_frames: Arc<AtomicU64>,
    pub(super) dropped_video_frames: Arc<AtomicU64>,
    pub(super) dropped_audio_samples: Arc<AtomicU64>,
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
    pub(super) struct WriterStreamDelegate;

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
    pub(super) fn new(ivars: WriterDelegateIvars) -> Retained<Self> {
        let this = Self::alloc().set_ivars(ivars);
        // SAFETY: `NSObject::init` on a freshly allocated subclass instance.
        unsafe { msg_send![super(this), init] }
    }
}

pub(super) struct SendWriter(Retained<AVAssetWriter>);

// SAFETY: `SendWriter` is only used to transfer an `AVAssetWriter` onto the
// dedicated serial `com.apus.mp4-writer` dispatch queue after `stopped` is set,
// serializing `cancelWriting` after any in-flight `SCStreamOutput` callback.
unsafe impl Send for SendWriter {}

impl SendWriter {
    pub(super) const fn new(writer: Retained<AVAssetWriter>) -> Self {
        Self(writer)
    }

    /// Cancels writing on the owning serial queue without exposing the inner
    /// `!Send` field to Rust 2021+ disjoint closure capture.
    pub(super) unsafe fn cancel(self) {
        // SAFETY: Caller guarantees execution is serialized on `com.apus.mp4-writer`
        // after `stopped` is set.
        unsafe {
            self.0.cancelWriting();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
