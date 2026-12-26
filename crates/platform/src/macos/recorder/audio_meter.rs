//! Lightweight PCM microphone RMS level metering for live MP4 recordings.

use std::ptr::NonNull;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use objc2_core_media::{CMAudioFormatDescriptionGetStreamBasicDescription, CMSampleBuffer};

use super::pause::PauseTracker;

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
pub(super) unsafe fn compute_sample_buffer_mic_level(sample_buffer: &CMSampleBuffer) -> f32 {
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

pub(super) fn store_mic_level_if_active(
    stopped: &AtomicBool,
    pause_tracker: &Mutex<PauseTracker>,
    mic_level: &AtomicU32,
    level: f32,
) {
    // Hold `pause_tracker` across the paused check and store so a preempted
    // callback cannot overwrite the `0.0` written by `pause()`.
    if let Ok(tracker) = pause_tracker.lock()
        && !tracker.is_paused()
        && !stopped.load(Ordering::Acquire)
    {
        mic_level.store(level.to_bits(), Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::super::writer::K_AUDIO_FORMAT_MPEG4_AAC;
    use super::*;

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
