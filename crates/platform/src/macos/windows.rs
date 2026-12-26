//! Fast in-memory desktop window snapshot via `CGWindowListCopyWindowInfo`.

use std::collections::HashMap;
use std::ffi::c_void;

use apus_core::coords::LogicalRect;
use apus_core::pin::rect_intersects;
use apus_core::window::{WindowInfo, WindowSnapshot};
use objc2_app_kit::NSRunningApplication;
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFGetTypeID, CFNumber, CFNumberType, CFRetained, CFString,
    CFType, CGRect, ConcreteType,
};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGNullWindowID,
};

use crate::error::PlatformError;
use crate::traits::WindowDetector;

/// Maximum `kCGWindowLayer` included in Smart Snap window detection.
///
/// Covers standard desktop windows (`0`), floating/always-on-top windows (`3`),
/// modal dialogs (`8`), utility panels (`19`), and status-level popovers (`25`).
const MAX_SNAP_WINDOW_LAYER: i32 = 25;

/// Window layer at or above which macOS system chrome (Dock, menu bar strips,
/// status bar icons) resides.
const SYSTEM_CHROME_LAYER_THRESHOLD: i32 = 20;

/// Maximum height (in logical points) treated as a menu bar strip or status
/// bar icon at [`SYSTEM_CHROME_LAYER_THRESHOLD`] and above (covers both
/// standard 24pt and notched ~38pt macOS menu bars across displays).
const MAX_MENU_BAR_STRIP_HEIGHT: f64 = 44.0;

/// Minimum window alpha to be considered visible for Smart Snap.
const MIN_VISIBLE_WINDOW_ALPHA: f64 = 0.01;

/// Minimum window width and height (in logical points) to exclude invisible
/// tracking/helper windows.
const MIN_SNAP_WINDOW_EXTENT: f64 = 16.0;

/// macOS [`WindowDetector`] using `CGWindowListCopyWindowInfo`.
///
/// Requires zero Accessibility permissions; called once when capture triggers
/// so mouse-move Smart Snap runs purely in memory at 120fps.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacWindowDetector;

impl WindowDetector for MacWindowDetector {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        let options =
            CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
        let list = CGWindowListCopyWindowInfo(options, kCGNullWindowID).ok_or_else(|| {
            PlatformError::Backend("CGWindowListCopyWindowInfo returned null".to_string())
        })?;

        let count = list.count();
        let mut windows = Vec::with_capacity(count as usize);
        let mut bundle_id_cache: HashMap<i32, Option<String>> = HashMap::new();

        for index in 0..count {
            // SAFETY: `index < list.count()`, and `CGWindowListCopyWindowInfo` returns
            // an array whose elements are `CFDictionary` instances.
            let raw_ptr = unsafe { list.value_at_index(index) };
            if raw_ptr.is_null() {
                continue;
            }
            // SAFETY: `raw_ptr` is non-null from `CGWindowListCopyWindowInfo`;
            // verify runtime `CFTypeID` before constructing `&CFDictionary`.
            let Some(dict) = (unsafe { as_cf_type::<CFDictionary>(raw_ptr) }) else {
                continue;
            };

            let layer = dict_i32(dict, "kCGWindowLayer").unwrap_or(0);
            if !(0..=MAX_SNAP_WINDOW_LAYER).contains(&layer) {
                continue;
            }

            let alpha = dict_f64(dict, "kCGWindowAlpha").unwrap_or(1.0);
            if !alpha.is_finite() || alpha <= MIN_VISIBLE_WINDOW_ALPHA {
                continue;
            }

            let Some(bounds) = dict_rect(dict, "kCGWindowBounds") else {
                continue;
            };
            if !bounds.width.is_finite()
                || !bounds.height.is_finite()
                || bounds.width < MIN_SNAP_WINDOW_EXTENT
                || bounds.height < MIN_SNAP_WINDOW_EXTENT
            {
                continue;
            }
            if layer >= SYSTEM_CHROME_LAYER_THRESHOLD && bounds.height <= MAX_MENU_BAR_STRIP_HEIGHT
            {
                continue;
            }

            let owner_pid = dict_i32(dict, "kCGWindowOwnerPID").unwrap_or(0);
            let owner_name = dict_string(dict, "kCGWindowOwnerName").unwrap_or_default();
            // Resolve locale-invariant bundle IDs only for system-chrome layers (>= 20)
            // after cheap geometry/alpha guards, avoiding unnecessary AppKit lookups.
            let owner_bundle_id = if layer >= SYSTEM_CHROME_LAYER_THRESHOLD {
                bundle_id_cache
                    .entry(owner_pid)
                    .or_insert_with(|| bundle_id_for_pid(owner_pid))
                    .as_deref()
            } else {
                None
            };
            if !should_include_window(layer, alpha, bounds, &owner_name, owner_bundle_id) {
                continue;
            }

            let id = dict_i32(dict, "kCGWindowNumber").unwrap_or(0).max(0) as u32;
            let title = dict_string(dict, "kCGWindowName").unwrap_or_default();
            let is_on_screen = dict_bool(dict, "kCGWindowIsOnscreen").unwrap_or(true);

            windows.push(WindowInfo {
                id,
                owner_pid,
                owner_name,
                title,
                bounds,
                layer,
                is_on_screen,
            });
        }

        // Explicitly drop `list` to silence unused-variable warnings on `CFArray`.
        let _: CFRetained<CFArray> = list;
        Ok(WindowSnapshot::new(windows))
    }
}

fn bundle_id_for_pid(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    objc2::rc::autoreleasepool(|_| {
        let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)?;
        app.bundleIdentifier().map(|id| id.to_string())
    })
}

/// Returns `true` for locale-invariant Apple system chrome bundle identifiers
/// whose overlay/container windows (layer >= 20) should never capture Smart Snap.
fn is_system_chrome_bundle_id(bundle_id: &str) -> bool {
    matches!(
        bundle_id,
        "com.apple.dock" | "com.apple.notificationcenterui"
    ) || bundle_id.starts_with("com.apple.wallpaper.")
}

/// Pure filter determining whether a `CGWindowListCopyWindowInfo` entry should
/// participate in Smart Snap hit-testing.
fn should_include_window(
    layer: i32,
    alpha: f64,
    bounds: LogicalRect,
    owner_name: &str,
    owner_bundle_id: Option<&str>,
) -> bool {
    if !(0..=MAX_SNAP_WINDOW_LAYER).contains(&layer) {
        return false;
    }
    if !alpha.is_finite() || alpha <= MIN_VISIBLE_WINDOW_ALPHA {
        return false;
    }
    if !bounds.width.is_finite()
        || !bounds.height.is_finite()
        || bounds.width < MIN_SNAP_WINDOW_EXTENT
        || bounds.height < MIN_SNAP_WINDOW_EXTENT
    {
        return false;
    }
    // `WindowServer` is a non-localized Mach daemon with no bundle identifier.
    if owner_name == "Window Server" {
        return false;
    }
    if layer >= SYSTEM_CHROME_LAYER_THRESHOLD {
        if bounds.height <= MAX_MENU_BAR_STRIP_HEIGHT {
            return false;
        }
        if owner_bundle_id.is_some_and(is_system_chrome_bundle_id) {
            return false;
        }
    }
    true
}

/// Verifies a non-null CoreFoundation object pointer's runtime `CFTypeID`
/// before constructing a concrete shared reference `&T`.
///
/// # Safety
/// `ptr` must be non-null and point to a valid, live CoreFoundation object.
unsafe fn as_cf_type<'a, T: ConcreteType>(ptr: *const c_void) -> Option<&'a T> {
    // SAFETY: Caller guarantees `ptr` is a valid CoreFoundation object.
    let cf_type = unsafe { &*ptr.cast::<CFType>() };
    if CFGetTypeID(Some(cf_type)) != T::type_id() {
        return None;
    }
    // SAFETY: `CFGetTypeID` matched `T::type_id()`, so `ptr` is an instance of `T`.
    Some(unsafe { &*ptr.cast::<T>() })
}

fn dict_value(dict: &CFDictionary, key: &'static str) -> Option<*const c_void> {
    let cf_key = CFString::from_static_str(key);
    // SAFETY: `cf_key` is a valid `CFString` key; `dict` is a valid `CFDictionary`.
    let val = unsafe { dict.value(CFRetained::as_ptr(&cf_key).as_ptr().cast()) };
    (!val.is_null()).then_some(val)
}

fn dict_i32(dict: &CFDictionary, key: &'static str) -> Option<i32> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `dict_value` returns a non-null CoreFoundation value owned by `dict`.
    let num = unsafe { as_cf_type::<CFNumber>(ptr) }?;
    let mut out: i32 = 0;
    // SAFETY: `out` is a valid mutable `i32` matching `CFNumberType::SInt32Type`.
    let ok = unsafe {
        num.value(
            CFNumberType::SInt32Type,
            std::ptr::from_mut(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

fn dict_f64(dict: &CFDictionary, key: &'static str) -> Option<f64> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `dict_value` returns a non-null CoreFoundation value owned by `dict`.
    let num = unsafe { as_cf_type::<CFNumber>(ptr) }?;
    let mut out: f64 = 0.0;
    // SAFETY: `out` is a valid mutable `f64` matching `CFNumberType::Float64Type`.
    let ok = unsafe {
        num.value(
            CFNumberType::Float64Type,
            std::ptr::from_mut(&mut out).cast::<c_void>(),
        )
    };
    ok.then_some(out)
}

fn dict_bool(dict: &CFDictionary, key: &'static str) -> Option<bool> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `dict_value` returns a non-null CoreFoundation value owned by `dict`.
    let boolean = unsafe { as_cf_type::<CFBoolean>(ptr) }?;
    Some(boolean.value())
}

pub(crate) fn dict_string(dict: &CFDictionary, key: &'static str) -> Option<String> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `dict_value` returns a non-null CoreFoundation value owned by `dict`.
    let cf_str = unsafe { as_cf_type::<CFString>(ptr) }?;
    Some(cf_str.to_string())
}

pub(crate) fn dict_rect(dict: &CFDictionary, key: &'static str) -> Option<LogicalRect> {
    let ptr = dict_value(dict, key)?;
    // SAFETY: `dict_value` returns a non-null CoreFoundation value owned by `dict`.
    let bounds_dict = unsafe { as_cf_type::<CFDictionary>(ptr) }?;
    let mut rect = CGRect::default();
    // SAFETY: `rect` is a valid mutable `CGRect` out-pointer.
    let ok = unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds_dict), &mut rect) };
    ok.then(|| {
        LogicalRect::new(
            rect.origin.x,
            rect.origin.y,
            rect.size.width,
            rect.size.height,
        )
    })
}

/// Returns `true` when an on-screen `WindowManager` `"Gesture Blocking Overlay"`
/// window intersects any rectangle in `pin_bounds`.
#[must_use]
pub fn probe_stuck_pin_overlay(pin_bounds: &[LogicalRect]) -> bool {
    if pin_bounds.is_empty() {
        return false;
    }

    let Some(list) =
        CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID)
    else {
        return false;
    };

    let count = list.count();
    let mut blocked = false;
    for index in 0..count {
        // SAFETY: `index < list.count()`, and `CGWindowListCopyWindowInfo`
        // returns an array of `CFDictionary` entries.
        let raw_ptr = unsafe { list.value_at_index(index) };
        if raw_ptr.is_null() {
            continue;
        }
        // SAFETY: `raw_ptr` is non-null from `CGWindowListCopyWindowInfo`;
        // verify runtime `CFTypeID` before constructing `&CFDictionary`.
        let Some(dict) = (unsafe { as_cf_type::<CFDictionary>(raw_ptr) }) else {
            continue;
        };
        let Some(owner) = dict_string(dict, "kCGWindowOwnerName") else {
            continue;
        };
        if owner != "WindowManager" {
            continue;
        }
        let Some(name) = dict_string(dict, "kCGWindowName") else {
            continue;
        };
        if name != "Gesture Blocking Overlay" {
            continue;
        }
        let Some(overlay_frame) = dict_rect(dict, "kCGWindowBounds") else {
            continue;
        };
        if is_gesture_blocking_overlay_hit(&owner, &name, overlay_frame, pin_bounds) {
            blocked = true;
            break;
        }
    }

    let _: CFRetained<CFArray> = list;
    blocked
}

fn is_gesture_blocking_overlay_hit(
    owner: &str,
    name: &str,
    overlay_frame: LogicalRect,
    pin_bounds: &[LogicalRect],
) -> bool {
    owner == "WindowManager"
        && name == "Gesture Blocking Overlay"
        && pin_bounds
            .iter()
            .any(|&pin_rect| rect_intersects(overlay_frame, pin_rect))
}

/// User-triggered recovery action for unresponsive Smart Pins: restarts macOS
/// `WindowManager` (`launchd` relaunches it immediately without affecting open
/// app windows). Never invoked automatically.
pub fn recover_unresponsive_pins() -> Result<(), PlatformError> {
    tracing::info!(
        target: "apus::pin",
        "user triggered Fix Unresponsive Pins; restarting WindowManager"
    );
    let status = std::process::Command::new("/usr/bin/killall")
        .arg("WindowManager")
        .status()
        .map_err(|err| {
            PlatformError::Backend(format!("failed to invoke killall WindowManager: {err}"))
        })?;
    if status.success() {
        tracing::info!(
            target: "apus::pin",
            "WindowManager restarted cleanly for pin recovery"
        );
    } else {
        tracing::warn!(
            target: "apus::pin",
            exit_code = ?status.code(),
            "killall WindowManager exited with non-zero status"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn includes_standard_floating_modal_utility_and_popover_windows() {
        let normal_rect = LogicalRect::new(100.0, 100.0, 800.0, 600.0);
        let popover_rect = LogicalRect::new(900.0, 38.0, 320.0, 420.0);

        assert!(should_include_window(0, 1.0, normal_rect, "Safari", None));
        assert!(should_include_window(3, 1.0, normal_rect, "Raycast", None));
        assert!(should_include_window(8, 1.0, normal_rect, "Finder", None));
        assert!(should_include_window(19, 1.0, normal_rect, "Keynote", None));
        assert!(should_include_window(
            25,
            1.0,
            popover_rect,
            "控制中心",
            Some("com.apple.controlcenter")
        ));
    }

    #[test]
    fn excludes_out_of_range_layers() {
        let rect = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);

        assert!(!should_include_window(
            -1,
            1.0,
            rect,
            "Wallpaper",
            Some("com.apple.wallpaper.agent")
        ));
        assert!(!should_include_window(
            26,
            1.0,
            rect,
            "SystemUIServer",
            Some("com.apple.systemuiserver")
        ));
        assert!(!should_include_window(1000, 1.0, rect, "ScreenSaver", None));
    }

    #[test]
    fn excludes_transparent_ghost_and_tiny_helper_windows() {
        let rect = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);

        assert!(!should_include_window(0, 0.0, rect, "Google Chrome", None));
        assert!(!should_include_window(0, 0.01, rect, "Electron", None));
        assert!(!should_include_window(0, f64::NAN, rect, "Electron", None));
        assert!(should_include_window(0, 0.02, rect, "Finder", None));

        let tiny_width = LogicalRect::new(10.0, 10.0, 15.0, 200.0);
        let tiny_height = LogicalRect::new(10.0, 10.0, 200.0, 15.0);
        let min_ok = LogicalRect::new(10.0, 10.0, 16.0, 16.0);
        assert!(!should_include_window(
            0,
            1.0,
            tiny_width,
            "InputMethod",
            None
        ));
        assert!(!should_include_window(
            0,
            1.0,
            tiny_height,
            "InputMethod",
            None
        ));
        assert!(should_include_window(0, 1.0, min_ok, "MiniPanel", None));
    }

    #[test]
    fn excludes_menu_bar_strips_and_system_chrome_layers() {
        let menu_bar_strip = LogicalRect::new(0.0, 0.0, 1440.0, 38.0);
        let secondary_menu_bar = LogicalRect::new(1440.0, 0.0, 1920.0, 24.0);
        let status_item = LogicalRect::new(1200.0, 0.0, 32.0, 44.0);
        let dock_bar = LogicalRect::new(0.0, 820.0, 1440.0, 80.0);
        let full_screen = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);

        assert!(!should_include_window(
            24,
            1.0,
            menu_bar_strip,
            "Window Server",
            None
        ));
        assert!(!should_include_window(
            25,
            1.0,
            secondary_menu_bar,
            "SystemUIServer",
            Some("com.apple.systemuiserver")
        ));
        assert!(!should_include_window(
            25,
            1.0,
            status_item,
            "Bartender",
            Some("com.surteesstudios.Bartender")
        ));
        assert!(!should_include_window(
            20,
            1.0,
            dock_bar,
            "程序坞",
            Some("com.apple.dock")
        ));
        assert!(!should_include_window(
            20,
            1.0,
            full_screen,
            "墙纸",
            Some("com.apple.wallpaper.agent")
        ));
        assert!(!should_include_window(
            23,
            1.0,
            full_screen,
            "通知中心",
            Some("com.apple.notificationcenterui")
        ));
        assert!(!should_include_window(
            0,
            1.0,
            full_screen,
            "Window Server",
            None
        ));
    }

    #[test]
    fn gesture_blocking_overlay_hit_requires_window_manager_and_intersection() {
        let pins = [LogicalRect::new(100.0, 100.0, 200.0, 150.0)];
        let covering = LogicalRect::new(0.0, 0.0, 400.0, 400.0);
        let disjoint = LogicalRect::new(500.0, 500.0, 200.0, 200.0);

        assert!(is_gesture_blocking_overlay_hit(
            "WindowManager",
            "Gesture Blocking Overlay",
            covering,
            &pins
        ));
        assert!(!is_gesture_blocking_overlay_hit(
            "WindowManager",
            "Gesture Blocking Overlay",
            disjoint,
            &pins
        ));
        assert!(!is_gesture_blocking_overlay_hit(
            "Finder",
            "Gesture Blocking Overlay",
            covering,
            &pins
        ));
        assert!(!is_gesture_blocking_overlay_hit(
            "WindowManager",
            "Other Overlay",
            covering,
            &pins
        ));
        assert!(!probe_stuck_pin_overlay(&[]));
    }
}
