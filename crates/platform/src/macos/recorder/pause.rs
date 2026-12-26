//! Pause/resume timeline tracking and `CMTime` offset helpers for MP4 recording.

use std::ptr::NonNull;
use std::time::Instant;

use objc2_core_foundation::CFRetained;
use objc2_core_media::{CMSampleBuffer, CMSampleTimingInfo, CMTime, CMTimeFlags};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MediaTrack {
    Video,
    SysAudio,
    Microphone,
}

#[derive(Debug, Default)]
pub(super) struct PauseTracker {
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
    pub(super) fn pause(&mut self, now: Instant) -> bool {
        if self.paused {
            return false;
        }
        self.paused = true;
        self.pause_started_at = Some(now);
        true
    }

    pub(super) fn resume(&mut self, now: Instant, session_started: bool) -> bool {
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

    pub(super) fn is_paused(&self) -> bool {
        self.paused
    }

    pub(super) fn snapshot(&self) -> (bool, i64) {
        (self.paused, self.total_paused_ns)
    }

    /// Returns whether an in-flight sample prepared with `expected_offset_ns`
    /// may still be committed without crossing a `pause()` / `resume()`
    /// transition or violating per-track PTS monotonicity.
    pub(super) fn can_commit(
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

    pub(super) fn can_accept(&self, track: MediaTrack, adjusted_pts_ns: i64) -> bool {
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

    pub(super) fn record_session_start(&mut self, start_pts_ns: i64) {
        if self.session_start_pts_ns.is_none() {
            self.session_start_pts_ns = Some(start_pts_ns);
        }
    }

    pub(super) fn record_written(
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

pub(super) fn cmtime_to_ns(time: CMTime) -> Option<i64> {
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
pub(super) unsafe fn shift_sample_buffer_timing(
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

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
}
