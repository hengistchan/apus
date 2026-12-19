//! macOS 15+ native backend for `apus-platform`.
//!
//! Implements:
//! - `ScreenCaptureKit` parallel multi-display capture & hardware-encoded recording
//! - `CGWindowList` window snapshots and progressive `AXUIElement` UI-element detection
//! - Offline Apple Vision OCR, Core Image Metal blur/mosaic filters, and Core Text export
//! - Main-thread-marshalled global `NSEvent` activity monitoring and accessibility queries.

pub mod accessibility;
pub(crate) mod av_compat;
pub mod capture;
pub mod clipboard;
pub mod filter;
pub mod input_monitor;
pub mod login_item;
pub mod memory;
pub mod ocr;
pub mod permissions;
pub(crate) mod pixel_convert;
pub mod player;
pub mod recorder;
pub mod stream;
pub mod text;
pub mod updater;
pub mod windows;

pub use accessibility::MacUiElementDetector;
pub use capture::MacScreenCapturer;
pub use clipboard::MacClipboardProvider;
pub use filter::MacImageFilterBackend;
pub use input_monitor::MacInputActivityMonitor;
pub use login_item::MacLaunchAtLoginProvider;
pub use memory::{reclaim_idle_memory, schedule_memory_relief};
pub use ocr::{
    MacVisionOcrEngine, enable_vision_worker_subprocess, run_vision_worker_loop,
    shutdown_vision_worker,
};
pub use permissions::MacPermissionChecker;
pub use player::MacPreviewAudioPlayer;
pub use recorder::MacScreenRecorder;
pub use text::MacTextRasterizer;
pub use windows::{MacWindowDetector, probe_stuck_pin_overlay, recover_unresponsive_pins};

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use objc2::MainThreadMarker;
use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSLocale, NSString, NSUserDefaults};

static CACHED_REDUCED_MOTION: AtomicBool = AtomicBool::new(false);
static CACHED_REDUCED_TRANSPARENCY: AtomicBool = AtomicBool::new(false);
static LAST_A11Y_REFRESH_SECS: AtomicU64 = AtomicU64::new(0);
static A11Y_REFRESH_PENDING: AtomicBool = AtomicBool::new(false);

const A11Y_REFRESH_INTERVAL_SECS: u64 = 2;

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read_accessibility_prefs_on_main_thread() -> (bool, bool) {
    let ws = NSWorkspace::sharedWorkspace();
    let reduced_motion = ws.accessibilityDisplayShouldReduceMotion();
    let reduced_transparency = ws.accessibilityDisplayShouldReduceTransparency()
        || ws.accessibilityDisplayShouldIncreaseContrast();
    CACHED_REDUCED_MOTION.store(reduced_motion, Ordering::Release);
    CACHED_REDUCED_TRANSPARENCY.store(reduced_transparency, Ordering::Release);
    LAST_A11Y_REFRESH_SECS.store(now_secs(), Ordering::Release);
    (reduced_motion, reduced_transparency)
}

/// Primes the thread-safe accessibility preference cache on startup so the very
/// first off-main-thread UI frame (e.g. NSH's `nsh-engine` thread) sees accurate
/// `Reduce Motion` and `Reduce Transparency` values without blocking.
pub fn warm_accessibility_preferences() {
    if MainThreadMarker::new().is_some() {
        let _ = read_accessibility_prefs_on_main_thread();
    } else {
        schedule_accessibility_refresh();
    }
}

fn schedule_accessibility_refresh() {
    let now = now_secs();
    let last = LAST_A11Y_REFRESH_SECS.load(Ordering::Acquire);
    if last != 0 && now.saturating_sub(last) < A11Y_REFRESH_INTERVAL_SECS {
        return;
    }
    if A11Y_REFRESH_PENDING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    dispatch2::DispatchQueue::main().exec_async(|| {
        let _ = read_accessibility_prefs_on_main_thread();
        A11Y_REFRESH_PENDING.store(false, Ordering::Release);
    });
}

/// Reads `NSWorkspace.accessibilityDisplayShouldReduceMotion` safely from any thread.
///
/// On the main thread this reads AppKit directly and updates the cache. On worker
/// threads (such as NSH's `nsh-engine` thread) it returns the cached value and
/// schedules a throttled, deadlock-free main-thread refresh.
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    if MainThreadMarker::new().is_some() {
        return read_accessibility_prefs_on_main_thread().0;
    }
    schedule_accessibility_refresh();
    CACHED_REDUCED_MOTION.load(Ordering::Acquire)
}

/// Reads `NSWorkspace.accessibilityDisplayShouldReduceTransparency` and
/// `accessibilityDisplayShouldIncreaseContrast` safely from any thread.
#[must_use]
pub fn prefers_reduced_transparency() -> bool {
    if MainThreadMarker::new().is_some() {
        return read_accessibility_prefs_on_main_thread().1;
    }
    schedule_accessibility_refresh();
    CACHED_REDUCED_TRANSPARENCY.load(Ordering::Acquire)
}

/// Queries macOS `NSLocale::preferredLanguages` for the user's primary OS
/// display language (e.g. `"zh-Hans-CN"` or `"en-US"`).
#[must_use]
pub fn preferred_system_locale() -> Option<String> {
    let langs = NSLocale::preferredLanguages();
    langs.firstObject().map(|s| s.to_string())
}

/// Returns `true` when macOS is currently configured to use Dark appearance
/// (`AppleInterfaceStyle == "Dark"`).
#[must_use]
pub fn system_prefers_dark_mode() -> bool {
    let defaults = NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleInterfaceStyle");
    defaults
        .stringForKey(&key)
        .is_some_and(|val| val.to_string().eq_ignore_ascii_case("dark"))
}
