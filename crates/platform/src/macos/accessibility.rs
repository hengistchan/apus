//! Optional UI-element Smart Snap via macOS Accessibility (`AXUIElement`).
//!
//! Silently returns `Ok(None)` whenever Accessibility permission has not been
//! granted, ensuring zero unsolicited OS prompts and graceful degradation to
//! window-level Smart Snap.

use std::ffi::c_void;
use std::ptr;

use apus_core::coords::{LogicalPoint, LogicalRect};
use objc2_core_foundation::{CFRetained, CFString, CGPoint, CGSize};

use crate::error::PlatformError;
use crate::macos::permissions::MacPermissionChecker;
use crate::traits::{PermissionChecker, PermissionStatus, UiElementDetector};

type AXError = i32;
type AXValueType = u32;

const AX_ERROR_SUCCESS: AXError = 0;
const AX_VALUE_CGPOINT_TYPE: AXValueType = 1;
const AX_VALUE_CGSIZE_TYPE: AXValueType = 2;

// SAFETY: Standard ApplicationServices C ABI symbols for macOS AXUIElement inspection.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateApplication(pid: i32) -> *const c_void;
    fn AXUIElementSetMessagingTimeout(element: *const c_void, timeout_in_seconds: f32) -> AXError;
    fn AXUIElementCopyElementAtPosition(
        application: *const c_void,
        x: f32,
        y: f32,
        element: *mut *const c_void,
    ) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: *const c_void,
        attribute: *const c_void,
        value: *mut *const c_void,
    ) -> AXError;
    fn AXValueGetValue(value: *const c_void, value_type: AXValueType, out: *mut c_void) -> bool;
}

// SAFETY: Standard CoreFoundation C ABI symbol for releasing retained CFTypeRef handles.
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: *const c_void);
}

/// Minimum UI-element width/height (in logical points) accepted from AX hit-testing.
const MIN_AX_ELEMENT_EXTENT: f64 = 8.0;

/// Per-application Accessibility IPC timeout (in seconds) so unresponsive
/// target processes cannot stall Smart Snap hover hit-testing.
const AX_MESSAGING_TIMEOUT_SECS: f32 = 0.2;

/// macOS [`UiElementDetector`] backed by `AXUIElementCopyElementAtPosition`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacUiElementDetector;

impl UiElementDetector for MacUiElementDetector {
    fn hit_test_element(
        &self,
        global_point: LogicalPoint,
        target_pid: Option<i32>,
    ) -> Result<Option<LogicalRect>, PlatformError> {
        if MacPermissionChecker.accessibility_status() != PermissionStatus::Granted {
            return Ok(None);
        }

        // Query the target application directly rather than `AXUIElementCreateSystemWide()`:
        // while Apus's full-screen overlay is visible, system-wide hit-testing
        // always strikes Apus's own overlay window and overrides every snap target.
        let Some(pid) = target_pid.filter(|&p| p > 0) else {
            return Ok(None);
        };

        // SAFETY: `AXUIElementCreateApplication` returns a newly created CF object
        // that we release via `CFRelease` before returning.
        let app = unsafe { AXUIElementCreateApplication(pid) };
        if app.is_null() {
            return Ok(None);
        }

        // SAFETY: `app` is a valid non-null `AXUIElementRef` created above.
        unsafe {
            let _ = AXUIElementSetMessagingTimeout(app, AX_MESSAGING_TIMEOUT_SECS);
        }

        let mut element: *const c_void = ptr::null();
        // SAFETY: `app` is non-null and `element` is a valid out-pointer.
        let err = unsafe {
            AXUIElementCopyElementAtPosition(
                app,
                global_point.x as f32,
                global_point.y as f32,
                &mut element,
            )
        };
        // SAFETY: `app` was created by `AXUIElementCreateApplication`.
        unsafe { CFRelease(app) };

        if err != AX_ERROR_SUCCESS || element.is_null() {
            return Ok(None);
        }

        let rect = read_element_frame(element);
        // SAFETY: `element` was returned with +1 retain count by `AXUIElementCopyElementAtPosition`.
        unsafe { CFRelease(element) };

        Ok(rect.filter(|r| {
            r.width.is_finite()
                && r.height.is_finite()
                && r.width >= MIN_AX_ELEMENT_EXTENT
                && r.height >= MIN_AX_ELEMENT_EXTENT
        }))
    }
}

fn read_element_frame(element: *const c_void) -> Option<LogicalRect> {
    let pos_attr = CFString::from_static_str("AXPosition");
    let size_attr = CFString::from_static_str("AXSize");

    let mut pos_val: *const c_void = ptr::null();
    let mut size_val: *const c_void = ptr::null();

    // SAFETY: `element` and `pos_attr` are valid CF objects; `pos_val` is an out-pointer.
    let pos_ok = unsafe {
        AXUIElementCopyAttributeValue(
            element,
            CFRetained::as_ptr(&pos_attr).as_ptr().cast(),
            &mut pos_val,
        ) == AX_ERROR_SUCCESS
            && !pos_val.is_null()
    };
    if !pos_ok {
        return None;
    }

    // SAFETY: `element` and `size_attr` are valid CF objects; `size_val` is an out-pointer.
    let size_ok = unsafe {
        AXUIElementCopyAttributeValue(
            element,
            CFRetained::as_ptr(&size_attr).as_ptr().cast(),
            &mut size_val,
        ) == AX_ERROR_SUCCESS
            && !size_val.is_null()
    };
    if !size_ok {
        // SAFETY: `pos_val` was retained by `AXUIElementCopyAttributeValue`.
        unsafe { CFRelease(pos_val) };
        return None;
    }

    let mut origin = CGPoint::default();
    let mut size = CGSize::default();

    // SAFETY: `pos_val` and `size_val` are valid `AXValueRef` objects; `origin`
    // and `size` match `kAXValueCGPointType` and `kAXValueCGSizeType`.
    let decoded = unsafe {
        AXValueGetValue(
            pos_val,
            AX_VALUE_CGPOINT_TYPE,
            ptr::from_mut(&mut origin).cast(),
        ) && AXValueGetValue(
            size_val,
            AX_VALUE_CGSIZE_TYPE,
            ptr::from_mut(&mut size).cast(),
        )
    };

    // SAFETY: Both `pos_val` and `size_val` were retained by `AXUIElementCopyAttributeValue`.
    unsafe {
        CFRelease(pos_val);
        CFRelease(size_val);
    }

    decoded.then(|| LogicalRect::new(origin.x, origin.y, size.width, size.height))
}
