//! Lightweight macOS `AVPlayer` audio playback synchronized with the recording
//! preview scrubber (no `NSView` or `AVPlayerLayer` required).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2::{ClassType, msg_send, rc::Retained};
use objc2_av_foundation::{
    AVAsset, AVMediaTypeAudio, AVPlayer, AVPlayerActionAtItemEnd, AVPlayerItem, AVPlayerItemStatus,
    AVPlayerStatus, AVPlayerTimeControlStatus, AVURLAsset,
};
use objc2_core_media::{CMTime, CMTimeFlags};
use objc2_foundation::{NSString, NSURL};

use crate::error::PlatformError;

struct SendAVPlayer(Retained<AVPlayer>);

// SAFETY: Apple guarantees `AVPlayer` is safe for cross-thread access on
// macOS 13+ (Apus targets macOS 15+), and all calls are serialized by `Mutex`.
unsafe impl Send for SendAVPlayer {}
// SAFETY: All accesses to `SendAVPlayer` go through `Mutex` serialization.
unsafe impl Sync for SendAVPlayer {}

/// macOS `AVPlayer` audio-only player for synchronized preview playback.
pub struct MacPreviewAudioPlayer {
    player: Mutex<Option<SendAVPlayer>>,
    duration_ms: u64,
    has_audio: bool,
    seek_seq: Arc<AtomicU64>,
    seeking: Arc<AtomicBool>,
}

impl std::fmt::Debug for MacPreviewAudioPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MacPreviewAudioPlayer")
            .field("duration_ms", &self.duration_ms)
            .field("has_audio", &self.has_audio)
            .finish_non_exhaustive()
    }
}

impl MacPreviewAudioPlayer {
    /// Opens a local media file (e.g. `.mp4`) for synchronized audio playback.
    ///
    /// Video-only recordings (without an audio track) succeed cleanly without
    /// spawning an `AVPlayer` so [`Self::current_time_ms`] returns `None` and
    /// never stalls the preview playhead at `0`.
    pub fn open(path: &Path) -> Result<Self, PlatformError> {
        let meta = std::fs::metadata(path).map_err(|err| {
            PlatformError::Backend(format!(
                "cannot open preview audio '{}': {err}",
                path.display()
            ))
        })?;
        if meta.len() == 0 {
            return Err(PlatformError::Backend(format!(
                "preview audio file '{}' is empty",
                path.display()
            )));
        }

        let ns_path = NSString::from_str(&path.to_string_lossy());
        let url = NSURL::fileURLWithPath(&ns_path);

        objc2::rc::autoreleasepool(|_| {
            // SAFETY: `AVURLAsset::URLAssetWithURL_options` is safe on any thread.
            let asset = unsafe { AVURLAsset::URLAssetWithURL_options(&url, None) };
            let asset_ref: &AVAsset = &asset;
            #[allow(deprecated)]
            // SAFETY: `AVAsset::duration` is a read-only getter returning `CMTime`.
            let duration_cm = unsafe { asset_ref.duration() };
            let duration_ms = cmtime_to_ms(duration_cm);

            // SAFETY: `AVMediaTypeAudio` is a static AVFoundation media-type constant
            // and `tracksWithMediaType:` returns an `NSArray<AVAssetTrack>`.
            let has_audio = unsafe {
                AVMediaTypeAudio.is_some_and(|audio_type| {
                    #[allow(deprecated)]
                    let tracks = asset_ref.tracksWithMediaType(audio_type);
                    tracks.count() > 0
                })
            };

            if !has_audio {
                return Ok(Self {
                    player: Mutex::new(None),
                    duration_ms,
                    has_audio: false,
                    seek_seq: Arc::new(AtomicU64::new(0)),
                    seeking: Arc::new(AtomicBool::new(false)),
                });
            }

            // SAFETY: On macOS 15+, `AVPlayerItem::playerItemWithAsset:` and
            // `AVPlayer::playerWithPlayerItem:` are thread-safe; we check for
            // null and failed status before returning.
            let item: Option<Retained<AVPlayerItem>> =
                unsafe { msg_send![AVPlayerItem::class(), playerItemWithAsset: asset_ref] };
            let item = item.ok_or_else(|| {
                PlatformError::Backend("failed to create AVPlayerItem for preview audio".into())
            })?;

            // SAFETY: `item` is a freshly created `AVPlayerItem`.
            let player: Option<Retained<AVPlayer>> =
                unsafe { msg_send![AVPlayer::class(), playerWithPlayerItem: &*item] };
            let player = player.ok_or_else(|| {
                PlatformError::Backend("failed to create AVPlayer for preview audio".into())
            })?;

            // SAFETY: `player` is a valid `AVPlayer` instance; `Pause` matches
            // our scrubber model, disabling stall-waiting avoids unnecessary
            // `WaitingToPlayAtSpecifiedRate` pauses on local files, and
            // `status()` checks for immediate failures.
            unsafe {
                player.setActionAtItemEnd(AVPlayerActionAtItemEnd::Pause);
                player.setAutomaticallyWaitsToMinimizeStalling(false);
                if player.status() == AVPlayerStatus::Failed {
                    let reason = player
                        .error()
                        .map_or_else(|| "unknown AVPlayer failure".to_string(), |e| e.to_string());
                    return Err(PlatformError::Backend(format!(
                        "AVPlayer failed to load '{}': {reason}",
                        path.display()
                    )));
                }
            }

            Ok(Self {
                player: Mutex::new(Some(SendAVPlayer(player))),
                duration_ms,
                has_audio: true,
                seek_seq: Arc::new(AtomicU64::new(0)),
                seeking: Arc::new(AtomicBool::new(false)),
            })
        })
    }

    /// Returns whether the opened media contains at least one audio track.
    #[must_use]
    pub fn has_audio(&self) -> bool {
        self.has_audio
    }

    /// Starts or resumes playback at the configured rate.
    pub fn play(&self) {
        let Ok(guard) = self.player.lock() else {
            return;
        };
        let Some(inner) = guard.as_ref() else {
            return;
        };
        // SAFETY: `inner.0` is a valid `AVPlayer` protected by `Mutex`.
        unsafe {
            inner.0.play();
        }
    }

    /// Pauses playback.
    pub fn pause(&self) {
        let Ok(guard) = self.player.lock() else {
            return;
        };
        let Some(inner) = guard.as_ref() else {
            return;
        };
        // SAFETY: `inner.0` is a valid `AVPlayer` protected by `Mutex`.
        unsafe {
            inner.0.pause();
        }
    }

    /// Seeks playback to `ms` milliseconds with zero tolerance for scrubber sync.
    pub fn seek_ms(&self, ms: u64) {
        let Ok(guard) = self.player.lock() else {
            return;
        };
        let Some(inner) = guard.as_ref() else {
            return;
        };
        let seq = self.seek_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.seeking.store(true, Ordering::Release);
        let seek_seq = Arc::clone(&self.seek_seq);
        let seeking = Arc::clone(&self.seeking);
        let completion = RcBlock::new(move |_finished: Bool| {
            if seek_seq.load(Ordering::Acquire) == seq {
                seeking.store(false, Ordering::Release);
            }
        });
        let target = CMTime {
            value: ms.min(i64::MAX as u64) as i64,
            timescale: 1_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        let zero = CMTime {
            value: 0,
            timescale: 1_000,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        // SAFETY: `seekToTime:toleranceBefore:toleranceAfter:completionHandler:`
        // with zero tolerance aligns audio cleanly with the preview scrubber
        // and clears `seeking` only when the latest seek settles.
        unsafe {
            inner
                .0
                .seekToTime_toleranceBefore_toleranceAfter_completionHandler(
                    target,
                    zero,
                    zero,
                    &completion,
                );
        }
    }

    /// Mutes or unmutes audio output.
    pub fn set_muted(&self, muted: bool) {
        let Ok(guard) = self.player.lock() else {
            return;
        };
        let Some(inner) = guard.as_ref() else {
            return;
        };
        // SAFETY: `setMuted:` is a safe property setter on `AVPlayer`.
        unsafe {
            inner.0.setMuted(muted);
        }
    }

    /// Updates playback rate (clamped to `[0.25, 4.0]`; `<= 0` pauses).
    pub fn set_rate(&self, rate: f32) {
        let Ok(guard) = self.player.lock() else {
            return;
        };
        let Some(inner) = guard.as_ref() else {
            return;
        };
        if !rate.is_finite() || rate <= 0.0 {
            // SAFETY: `inner.0` is a valid `AVPlayer` protected by `Mutex`.
            unsafe {
                inner.0.pause();
            }
            return;
        }
        let clamped = rate.clamp(0.25, 4.0);
        // SAFETY: Updates `defaultRate` for future `play()` calls and updates
        // `rate` immediately when the player is currently active.
        unsafe {
            inner.0.setDefaultRate(clamped);
            if inner.0.timeControlStatus() != AVPlayerTimeControlStatus::Paused
                || inner.0.rate() > 0.0
            {
                inner.0.setRate(clamped);
            }
        }
    }

    /// Returns the current playback position in milliseconds when audio is
    /// present, ready, actively playing, and not mid-seek; otherwise `None`.
    #[must_use]
    pub fn current_time_ms(&self) -> Option<u64> {
        if !self.has_audio || self.seeking.load(Ordering::Acquire) {
            return None;
        }
        let guard = self.player.lock().ok()?;
        let inner = guard.as_ref()?;
        // SAFETY: Read-only status, item, rate, and currentTime getters on a
        // valid `Mutex`-protected `AVPlayer`.
        let cm = unsafe {
            if inner.0.status() != AVPlayerStatus::ReadyToPlay {
                return None;
            }
            let item = inner.0.currentItem()?;
            if item.status() != AVPlayerItemStatus::ReadyToPlay {
                return None;
            }
            if inner.0.timeControlStatus() != AVPlayerTimeControlStatus::Playing
                || inner.0.rate() <= 0.0
            {
                return None;
            }
            inner.0.currentTime()
        };
        if !cm.flags.contains(CMTimeFlags::Valid) || cm.timescale <= 0 || cm.value < 0 {
            return None;
        }
        let ms = cmtime_to_ms(cm);
        Some(if self.duration_ms > 0 {
            ms.min(self.duration_ms)
        } else {
            ms
        })
    }
}

impl Drop for MacPreviewAudioPlayer {
    fn drop(&mut self) {
        let taken = self.player.lock().ok().and_then(|mut g| g.take());
        if let Some(inner) = taken {
            // SAFETY: Pauses playback and clears the `AVPlayerItem` so audio
            // stops immediately and decoder resources are released.
            unsafe {
                inner.0.pause();
                inner.0.replaceCurrentItemWithPlayerItem(None);
            }
        }
    }
}

fn cmtime_to_ms(t: CMTime) -> u64 {
    if !t.flags.contains(CMTimeFlags::Valid) || t.timescale <= 0 || t.value <= 0 {
        return 0;
    }
    ((t.value as f64 / f64::from(t.timescale)) * 1_000.0).round() as u64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_rejects_missing_or_empty_file() {
        let missing = std::env::temp_dir().join("apus-nonexistent-preview-audio.mp4");
        assert!(MacPreviewAudioPlayer::open(&missing).is_err());

        let empty =
            std::env::temp_dir().join(format!("apus-empty-audio-{}.mp4", std::process::id()));
        std::fs::write(&empty, b"").expect("write empty file");
        let res = MacPreviewAudioPlayer::open(&empty);
        let _ = std::fs::remove_file(&empty);
        assert!(res.is_err());
    }

    #[test]
    fn cmtime_to_ms_handles_invalid_and_valid_times() {
        let invalid = CMTime {
            value: 1000,
            timescale: 1000,
            flags: CMTimeFlags(0),
            epoch: 0,
        };
        assert_eq!(cmtime_to_ms(invalid), 0);

        let valid = CMTime {
            value: 1500,
            timescale: 600,
            flags: CMTimeFlags::Valid,
            epoch: 0,
        };
        assert_eq!(cmtime_to_ms(valid), 2500);
    }

    #[test]
    fn preview_audio_player_returns_none_on_video_only_mp4_and_controls_do_not_panic() {
        let mp4 =
            std::env::temp_dir().join(format!("apus-player-smoke-{}.mp4", std::process::id()));
        crate::macos::recorder::tests::write_synthetic_mp4(&mp4, 320, 240, 30, 15);

        let mut frame_hashes = Vec::new();
        let media_ms = crate::load_recording_preview_stream(&mp4, 640, 60, |pf| {
            let hash = pf.rgba.iter().fold(0u64, |acc, &b| {
                acc.wrapping_mul(131).wrapping_add(u64::from(b))
            });
            frame_hashes.push(hash);
            true
        })
        .expect("decode preview stream");
        assert!(media_ms >= 1_800, "unexpected media_ms: {media_ms}");
        let unique_frames = frame_hashes
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len();
        assert!(
            unique_frames > 4,
            "preview stream should decode distinct animated frames, got {unique_frames}"
        );

        let player = crate::PreviewAudioPlayer::open(&mp4).expect("open synthetic MP4");
        assert!(!player.inner.has_audio());
        player.set_muted(true);
        player.set_rate(1.5);
        player.seek_ms(200);
        player.play();
        std::thread::sleep(std::time::Duration::from_millis(220));
        assert_eq!(
            player.current_time_ms(),
            None,
            "video-only MP4 must not emit a stalled Some(0) audio clock"
        );
        player.pause();
        drop(player);

        let _ = std::fs::remove_file(&mp4);
    }
}
