//! macOS 13+ Login Item registration via `ServiceManagement` (`SMAppService`).

use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject};
use objc2_foundation::NSError;

use crate::error::PlatformError;
use crate::traits::LaunchAtLoginProvider;

// SAFETY: Empty extern block linking Apple's `ServiceManagement.framework` for `SMAppService`.
#[link(name = "ServiceManagement", kind = "framework")]
unsafe extern "C" {}

/// `SMAppServiceStatusEnabled` raw value from `<ServiceManagement/SMAppService.h>`.
const SM_APP_SERVICE_STATUS_ENABLED: isize = 1;

/// macOS `SMAppService.mainAppService` implementation of [`LaunchAtLoginProvider`].
#[derive(Debug, Default)]
pub struct MacLaunchAtLoginProvider;

impl MacLaunchAtLoginProvider {
    fn main_app_service() -> Option<Retained<AnyObject>> {
        let cls = AnyClass::get(c"SMAppService")?;
        // SAFETY: `+[SMAppService mainAppService]` is a thread-safe class
        // method available on macOS 13+ returning a singleton `SMAppService`.
        let svc: Option<Retained<AnyObject>> = unsafe { msg_send![cls, mainAppService] };
        svc
    }
}

impl LaunchAtLoginProvider for MacLaunchAtLoginProvider {
    fn is_enabled(&self) -> bool {
        let Some(svc) = Self::main_app_service() else {
            return false;
        };
        // SAFETY: `-[SMAppService status]` returns `SMAppServiceStatus` (`NSInteger`).
        let status: isize = unsafe { msg_send![&svc, status] };
        status == SM_APP_SERVICE_STATUS_ENABLED
    }

    fn set_enabled(&self, enabled: bool) -> Result<(), PlatformError> {
        let svc = Self::main_app_service()
            .ok_or_else(|| PlatformError::Backend("SMAppService unavailable".into()))?;
        let mut err: *mut NSError = std::ptr::null_mut();
        // SAFETY: `registerAndReturnError:` and `unregisterAndReturnError:` take
        // a valid `NSError **` out-pointer and return `BOOL`.
        let ok: bool = unsafe {
            if enabled {
                msg_send![&svc, registerAndReturnError: &mut err]
            } else {
                msg_send![&svc, unregisterAndReturnError: &mut err]
            }
        };
        if ok {
            return Ok(());
        }
        let message = if !err.is_null() {
            // SAFETY: `err` was populated by Objective-C with a valid `NSError`.
            let desc: Retained<objc2_foundation::NSString> =
                unsafe { msg_send![err, localizedDescription] };
            desc.to_string()
        } else {
            "unknown SMAppService error".to_string()
        };
        Err(PlatformError::Backend(format!(
            "Launch at Login update failed (requires installed Apus.app bundle): {message}"
        )))
    }
}
