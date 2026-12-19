//! Centralized compatibility wrappers for synchronous `AVFoundation` APIs
//! deprecated in macOS 13–15 in favor of Swift `async` property loaders.
//!
//! Isolating these calls here keeps `#[allow(deprecated)]` out of business
//! modules (`recorder/*`, `player.rs`) and provides a single migration point
//! when moving to async `AVAsynchronousKeyValueLoading` / `AVAssetExportSession`
//! block APIs.

use block2::DynBlock;
use objc2::rc::Retained;
use objc2_av_foundation::{
    AVAsset, AVAssetExportSession, AVAssetImageGenerator, AVAssetTrack, AVMediaType,
};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::CGImage;
use objc2_core_media::CMTime;
use objc2_foundation::{NSArray, NSError};

/// Reads `AVAsset.duration` synchronously on a background thread.
#[allow(deprecated)]
pub(crate) fn asset_duration(asset: &AVAsset) -> CMTime {
    // SAFETY: `AVAsset::duration` is a read-only getter returning `CMTime`.
    unsafe { asset.duration() }
}

/// Reads `AVAsset.tracksWithMediaType:` synchronously on a background thread.
#[allow(deprecated)]
pub(crate) fn asset_tracks_with_media_type(
    asset: &AVAsset,
    media_type: &AVMediaType,
) -> Retained<NSArray<AVAssetTrack>> {
    // SAFETY: `media_type` is a valid `AVMediaType` constant and
    // `tracksWithMediaType:` returns a retained `NSArray<AVAssetTrack>`.
    unsafe { asset.tracksWithMediaType(media_type) }
}

/// Returns the transform-adjusted display dimensions `(width, height)` of a
/// video track (`naturalSize` rotated by `preferredTransform`).
#[allow(deprecated)]
pub(crate) fn video_track_display_size(track: &AVAssetTrack) -> (f64, f64) {
    // SAFETY: `naturalSize` and `preferredTransform` are read-only geometry
    // getters on a valid `AVAssetTrack`.
    let (nat, xform): (CGSize, _) = unsafe { (track.naturalSize(), track.preferredTransform()) };
    let rot_w = (nat.width * xform.a + nat.height * xform.c).abs();
    let rot_h = (nat.width * xform.b + nat.height * xform.d).abs();
    (rot_w, rot_h)
}

/// Extracts a single `CGImage` frame at `requested_time` synchronously.
#[allow(deprecated)]
pub(crate) fn generator_copy_cg_image(
    generator: &AVAssetImageGenerator,
    requested_time: CMTime,
) -> Result<Retained<CGImage>, Retained<NSError>> {
    // SAFETY: `requested_time` is a valid `CMTime` and `actual_time` is null.
    unsafe { generator.copyCGImageAtTime_actualTime_error(requested_time, std::ptr::null_mut()) }
}

/// Runs `AVAssetExportSession.exportAsynchronouslyWithCompletionHandler:`.
#[allow(deprecated)]
pub(crate) fn export_session_run(session: &AVAssetExportSession, completion: &DynBlock<dyn Fn()>) {
    // SAFETY: `completion` is a valid Objective-C completion block for the
    // duration of the export session.
    unsafe {
        session.exportAsynchronouslyWithCompletionHandler(completion);
    }
}
