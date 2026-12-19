//! Global mouse-click and keystroke activity monitor for Screen Recording
//! presentation overlays (click highlight ripples + Keystroke HUD).

use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSScreen};

use crate::error::PlatformError;
use crate::traits::{InputActivityEvent, InputActivityMonitor, InputMonitorGuard};

struct MonitorState {
    cancelled: bool,
    monitor: Option<usize>,
}

/// RAII guard that removes the registered AppKit `NSEvent` global monitor on drop.
///
/// Safe to construct and drop from any thread (including NSH's `nsh-engine`
/// thread): both registration and removal are marshalled onto the macOS main
/// queue with a shared cancellation flag so rapid start/drop cycles never leak
/// monitors or deadlock.
pub struct MacInputMonitorGuard {
    state: Arc<Mutex<MonitorState>>,
    active: Arc<AtomicBool>,
}

// SAFETY: `MonitorState::monitor` stores the retained Objective-C token address
// solely so main-thread removal can reclaim and unregister it exactly once.
unsafe impl Send for MacInputMonitorGuard {}

impl InputMonitorGuard for MacInputMonitorGuard {}

fn remove_monitor_on_main_thread(raw_addr: usize) {
    let remove = move || {
        if let Some(ptr) = NonNull::new(raw_addr as *mut AnyObject) {
            // SAFETY: `ptr` was returned by `Retained::into_raw` from
            // `NSEvent::addGlobalMonitorForEventsMatchingMask_handler` and
            // is removed exactly once on the macOS main thread.
            unsafe {
                let retained = Retained::from_raw(ptr.as_ptr());
                if let Some(obj) = retained {
                    NSEvent::removeMonitor(&obj);
                }
            }
        }
    };
    if MainThreadMarker::new().is_some() {
        remove();
    } else {
        dispatch2::DispatchQueue::main().exec_async(remove);
    }
}

impl Drop for MacInputMonitorGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        let raw_addr = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.cancelled = true;
            guard.monitor.take()
        };
        if let Some(addr) = raw_addr {
            remove_monitor_on_main_thread(addr);
        }
    }
}

fn install_monitor_on_main_thread(
    state: Arc<Mutex<MonitorState>>,
    active: Arc<AtomicBool>,
    capture_clicks: bool,
    capture_keys: bool,
    on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    {
        let guard = state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if guard.cancelled {
            return;
        }
    }

    let mut mask = NSEventMask::empty();
    if capture_clicks {
        mask |= NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown;
    }
    if capture_keys {
        mask |= NSEventMask::KeyDown;
    }
    if mask.is_empty() {
        return;
    }

    let primary_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);

    let block = RcBlock::new(move |event_ptr: NonNull<NSEvent>| {
        if !active.load(Ordering::Acquire) {
            return;
        }
        // SAFETY: AppKit guarantees `event_ptr` is a valid `NSEvent` for
        // the duration of the monitor callback.
        let event = unsafe { event_ptr.as_ref() };
        let ev_type = event.r#type();
        match ev_type {
            NSEventType::LeftMouseDown | NSEventType::RightMouseDown if capture_clicks => {
                let loc = NSEvent::mouseLocation();
                let global_y = if primary_height > 0.0 {
                    primary_height - loc.y
                } else {
                    loc.y
                };
                on_event(InputActivityEvent::MouseDown {
                    global_x: loc.x,
                    global_y,
                    is_right: ev_type == NSEventType::RightMouseDown,
                });
            }
            NSEventType::KeyDown if capture_keys => {
                if event.isARepeat() {
                    return;
                }
                if let Some(label) = format_key_event(event) {
                    on_event(InputActivityEvent::KeyDown { label });
                }
            }
            _ => {}
        }
    });

    let Some(monitor_obj) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block)
    else {
        return;
    };

    let mut guard = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.cancelled {
        drop(guard);
        // SAFETY: `monitor_obj` was just returned on the main thread and has
        // not been stored anywhere else.
        unsafe {
            NSEvent::removeMonitor(&monitor_obj);
        }
        return;
    }
    guard.monitor = Some(Retained::into_raw(monitor_obj) as usize);
}

/// macOS `NSEvent` global monitor implementation of [`InputActivityMonitor`].
#[derive(Debug, Default)]
pub struct MacInputActivityMonitor;

impl InputActivityMonitor for MacInputActivityMonitor {
    fn start(
        &self,
        capture_clicks: bool,
        capture_keys: bool,
        on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError> {
        let state = Arc::new(Mutex::new(MonitorState {
            cancelled: false,
            monitor: None,
        }));
        let active = Arc::new(AtomicBool::new(true));

        if !capture_clicks && !capture_keys {
            return Ok(Box::new(MacInputMonitorGuard { state, active }));
        }

        let state_bg = Arc::clone(&state);
        let active_bg = Arc::clone(&active);
        if MainThreadMarker::new().is_some() {
            install_monitor_on_main_thread(
                state_bg,
                active_bg,
                capture_clicks,
                capture_keys,
                on_event,
            );
        } else {
            dispatch2::DispatchQueue::main().exec_async(move || {
                install_monitor_on_main_thread(
                    state_bg,
                    active_bg,
                    capture_clicks,
                    capture_keys,
                    on_event,
                );
            });
        }

        Ok(Box::new(MacInputMonitorGuard { state, active }))
    }
}

fn format_key_event(event: &NSEvent) -> Option<String> {
    let flags = event.modifierFlags();
    let mut prefix = String::new();
    if flags.contains(NSEventModifierFlags::Control) {
        prefix.push('⌃');
    }
    if flags.contains(NSEventModifierFlags::Option) {
        prefix.push('⌥');
    }
    if flags.contains(NSEventModifierFlags::Shift) {
        prefix.push('⇧');
    }
    if flags.contains(NSEventModifierFlags::Command) {
        prefix.push('⌘');
    }

    let key_code = event.keyCode();
    let key_name: Option<String> = match key_code {
        36 | 76 => Some("↩".to_string()),
        48 => Some("⇥".to_string()),
        49 => Some("Space".to_string()),
        51 => Some("⌫".to_string()),
        53 => Some("Esc".to_string()),
        117 => Some("⌦".to_string()),
        123 => Some("←".to_string()),
        124 => Some("→".to_string()),
        125 => Some("↓".to_string()),
        126 => Some("↑".to_string()),
        _ => event.charactersIgnoringModifiers().and_then(|ns| {
            let s = ns.to_string();
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control()) {
                None
            } else {
                Some(trimmed.to_uppercase())
            }
        }),
    };

    let key = key_name?;
    if prefix.is_empty() {
        Some(key)
    } else {
        Some(format!("{prefix}{key}"))
    }
}
