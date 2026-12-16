//! Progressive macOS privacy permission checks (Screen Recording & Accessibility).

use std::ffi::c_void;
use std::process::Command;
use std::ptr;

use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString};
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

use crate::error::PlatformError;
use crate::traits::{PermissionChecker, PermissionStatus};

// SAFETY: Standard ApplicationServices C ABI symbol for macOS Accessibility trust check.
#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}

/// macOS implementation of [`PermissionChecker`].
///
/// Follows Captr's progressive authorization policy:
/// - Screen Recording is checked via `CGPreflightScreenCaptureAccess()` and
///   requested only when capture is triggered.
/// - Accessibility (`AXUIElement`) is checked silently (`prompt = false`) and
///   only prompted when the user explicitly opts in via Settings.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacPermissionChecker;

impl PermissionChecker for MacPermissionChecker {
    fn screen_recording_status(&self) -> PermissionStatus {
        if CGPreflightScreenCaptureAccess() {
            PermissionStatus::Granted
        } else {
            PermissionStatus::Denied
        }
    }

    fn request_screen_recording(&self) -> Result<(), PlatformError> {
        let granted = CGRequestScreenCaptureAccess();
        if granted {
            Ok(())
        } else {
            open_system_settings_pane(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
            );
            Err(PlatformError::PermissionDenied("Screen Recording"))
        }
    }

    fn accessibility_status(&self) -> PermissionStatus {
        if check_accessibility(false) {
            PermissionStatus::Granted
        } else {
            PermissionStatus::Denied
        }
    }

    fn request_accessibility(&self) -> Result<(), PlatformError> {
        if check_accessibility(true) {
            Ok(())
        } else {
            // `AXIsProcessTrustedWithOptions(prompt = true)` only shows the
            // system alert once per binary/CDHash. Always open the exact
            // System Settings Accessibility pane so clicking "Grant" always
            // responds cleanly.
            open_system_settings_pane(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
            );
            Err(PlatformError::PermissionDenied("Accessibility"))
        }
    }

    fn reset_permission_records(&self) -> Result<(), PlatformError> {
        let mut failures = Vec::new();
        for service in ["ScreenCapture", "Accessibility", "Microphone"] {
            let out = Command::new("/usr/bin/tccutil")
                .args(["reset", service, crate::macos::updater::BUNDLE_ID])
                .output()
                .map_err(|e| PlatformError::Backend(format!("cannot run tccutil: {e}")))?;
            if !out.status.success() {
                failures.push(format!(
                    "{service}: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                ));
            }
        }
        if failures.is_empty() {
            Ok(())
        } else {
            Err(PlatformError::Backend(format!(
                "tccutil reset failed ({})",
                failures.join("; ")
            )))
        }
    }

    fn microphone_status(&self) -> PermissionStatus {
        // SAFETY: `AVMediaTypeAudio` is a static Apple constant and
        // `authorizationStatusForMediaType:` is a thread-safe class getter.
        let status = unsafe {
            let Some(media_type) = AVMediaTypeAudio else {
                return PermissionStatus::Denied;
            };
            AVCaptureDevice::authorizationStatusForMediaType(media_type)
        };
        if status == AVAuthorizationStatus::Authorized {
            PermissionStatus::Granted
        } else {
            PermissionStatus::Denied
        }
    }

    fn request_microphone(&self) -> Result<(), PlatformError> {
        if self.microphone_status() == PermissionStatus::Granted {
            return Ok(());
        }
        // SAFETY: Queries AVFoundation microphone authorization status; safe to
        // call from any thread.
        let (media_type, current) = unsafe {
            let Some(media_type) = AVMediaTypeAudio else {
                return Err(PlatformError::PermissionDenied("Microphone"));
            };
            (
                media_type,
                AVCaptureDevice::authorizationStatusForMediaType(media_type),
            )
        };

        if current == AVAuthorizationStatus::NotDetermined {
            let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
            let tx_slot = std::sync::Mutex::new(Some(tx));
            let block = RcBlock::new(move |granted: Bool| {
                if let Ok(mut guard) = tx_slot.lock()
                    && let Some(sender) = guard.take()
                {
                    let _ = sender.send(granted.as_bool());
                }
            });
            // SAFETY: Requests microphone access via AVFoundation's standard
            // async permission sheet; the completion handler fires on an
            // arbitrary dispatch queue with the user's Allow/Deny decision.
            unsafe {
                AVCaptureDevice::requestAccessForMediaType_completionHandler(media_type, &block);
            }
            if rx
                .recv_timeout(std::time::Duration::from_secs(60))
                .unwrap_or(false)
            {
                return Ok(());
            }
            return Err(PlatformError::PermissionDenied("Microphone"));
        }

        if current == AVAuthorizationStatus::Denied || current == AVAuthorizationStatus::Restricted
        {
            open_system_settings_pane(
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone",
            );
        }
        Err(PlatformError::PermissionDenied("Microphone"))
    }
}

fn check_accessibility(prompt: bool) -> bool {
    let key = CFString::from_static_str("AXTrustedCheckOptionPrompt");
    let value_opt: Option<&CFBoolean> = if prompt {
        // SAFETY: `kCFBooleanTrue` is an immutable CoreFoundation global constant.
        unsafe { objc2_core_foundation::kCFBooleanTrue }
    } else {
        // SAFETY: `kCFBooleanFalse` is an immutable CoreFoundation global constant.
        unsafe { objc2_core_foundation::kCFBooleanFalse }
    };
    let Some(value) = value_opt else {
        // SAFETY: Passing NULL checks trust status without prompting.
        return unsafe { AXIsProcessTrustedWithOptions(ptr::null()) };
    };

    let keys: [*const c_void; 1] = [CFRetained::as_ptr(&key).as_ptr().cast()];
    let values: [*const c_void; 1] = [ptr::from_ref(value).cast()];

    // SAFETY: `keys` and `values` are valid CFType pointers of length 1 and we
    // use standard CFType dictionary callbacks.
    let dict = unsafe {
        CFDictionary::new(
            None,
            keys.as_ptr().cast_mut(),
            values.as_ptr().cast_mut(),
            1,
            &objc2_core_foundation::kCFTypeDictionaryKeyCallBacks,
            &objc2_core_foundation::kCFTypeDictionaryValueCallBacks,
        )
    };

    match dict {
        Some(dict) => {
            // SAFETY: `dict` is a valid retained `CFDictionary` containing the
            // documented `AXTrustedCheckOptionPrompt` boolean entry.
            unsafe { AXIsProcessTrustedWithOptions(CFRetained::as_ptr(&dict).as_ptr().cast()) }
        }
        None => {
            // SAFETY: Passing NULL checks trust status without prompting.
            unsafe { AXIsProcessTrustedWithOptions(ptr::null()) }
        }
    }
}

fn open_system_settings_pane(url: &str) {
    let _ = Command::new("/usr/bin/open").arg(url).spawn();
}
