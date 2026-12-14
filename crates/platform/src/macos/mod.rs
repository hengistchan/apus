//! macOS 15+ native backend for `captr-platform`.
//!
//! Implements:
//! - Menu-bar-only activation policy (`NSApplicationActivationPolicy::Accessory`)
//! - Global capture hotkey registration (`Cmd+Shift+X`, configurable in Stage 5)
//! - Native AppKit `NSStatusBar` menu-bar icon & context menu
//! - `ScreenCaptureKit` parallel multi-display capture, `CGWindowList` window
//!   snapshots, progressive `AXUIElement` UI-element detection, `NSWindow`
//!   overlay/Smart Pin configuration, and offline Apple Vision OCR.

pub mod accessibility;
pub mod capture;
pub mod clipboard;
pub mod filter;
pub mod input_monitor;
pub mod login_item;
pub mod ocr;
pub mod overlay;
pub mod permissions;
pub mod pin;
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
pub use ocr::MacVisionOcrEngine;
pub use overlay::MacWindowOverlayExt;
pub use permissions::MacPermissionChecker;
pub use recorder::MacScreenRecorder;
pub use text::MacTextRasterizer;
pub use windows::MacWindowDetector;

/// Reads `NSWorkspace.accessibilityDisplayShouldReduceMotion`.
#[must_use]
pub fn prefers_reduced_motion() -> bool {
    // AppKit workspace state is main-thread affine; treat other threads as "no".
    if MainThreadMarker::new().is_none() {
        return false;
    }
    objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion()
}

/// Reads `NSWorkspace.accessibilityDisplayShouldReduceTransparency` and
/// `accessibilityDisplayShouldIncreaseContrast`.
#[must_use]
pub fn prefers_reduced_transparency() -> bool {
    if MainThreadMarker::new().is_none() {
        return false;
    }
    let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
    ws.accessibilityDisplayShouldReduceTransparency()
        || ws.accessibilityDisplayShouldIncreaseContrast()
}

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use captr_core::coords::PhysicalSize;
use captr_core::settings::{Hotkey, HotkeyKey, ResolvedLanguage};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager as NativeHotKeyManager, HotKeyState};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, sel};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSEvent, NSImage, NSMenu, NSScreen,
    NSSquareStatusItemLength, NSStatusBar, NSStatusItem,
};
use objc2_foundation::{NSData, NSLocale, NSObject, NSPoint, NSSize, NSString};
use tray_icon::menu::{ContextMenu, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};

use crate::error::PlatformError;
use crate::export::encode_rgba_to_png;
use crate::services::ShellEvent;
use crate::traits::{GlobalHotkeyManager, TrayAction, TrayManager};

/// Keeps the macOS menu-bar tray icon and global hotkey manager alive.
pub struct MacShellGuard {
    _tray: MacTrayManager,
}

static ACTIVE_CAPTURE_HOTKEY_ID: AtomicU32 = AtomicU32::new(0);
static ACTIVE_RECORD_HOTKEY_ID: AtomicU32 = AtomicU32::new(0);
static STARTUP_HOTKEY_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Returns `true` if registering the initial global capture hotkey failed at startup.
#[must_use]
pub fn startup_hotkey_failed() -> bool {
    STARTUP_HOTKEY_FAILED.load(Ordering::Acquire)
}

struct LiveCaptureHotkey {
    manager: NativeHotKeyManager,
    current: HotKey,
    current_hotkey: Hotkey,
    current_registered: bool,
    current_record: HotKey,
    current_record_hotkey: Hotkey,
    current_record_registered: bool,
    suspended: bool,
    current_lang: ResolvedLanguage,
    capture_menu_item: MenuItem,
    record_menu_item: MenuItem,
    recover_pins_item: MenuItem,
    preferences_item: MenuItem,
    update_item: MenuItem,
    quit_item: MenuItem,
}

struct TrayLabels {
    capture: String,
    record: String,
    recover_pins: &'static str,
    preferences: &'static str,
    update: &'static str,
    quit: &'static str,
}

fn tray_labels(
    lang: ResolvedLanguage,
    capture_hotkey: Hotkey,
    record_hotkey: Hotkey,
) -> TrayLabels {
    match lang {
        ResolvedLanguage::En => TrayLabels {
            capture: format!("Capture Area ({})", capture_hotkey.display_label()),
            record: format!("Record Screen ({})", record_hotkey.display_label()),
            recover_pins: "Fix Unresponsive Pins",
            preferences: "Preferences…",
            update: "Check for Updates…",
            quit: "Quit Captr",
        },
        ResolvedLanguage::ZhCn => TrayLabels {
            capture: format!("截取区域 ({})", capture_hotkey.display_label()),
            record: format!("录制屏幕 ({})", record_hotkey.display_label()),
            recover_pins: "修复无响应的贴图",
            preferences: "偏好设置…",
            update: "检查更新…",
            quit: "退出 Captr",
        },
    }
}

thread_local! {
    static ESCAPE_HOTKEY_MANAGER: RefCell<Option<(NativeHotKeyManager, bool)>> =
        const { RefCell::new(None) };
    static LIVE_CAPTURE_HOTKEY: RefCell<Option<LiveCaptureHotkey>> =
        const { RefCell::new(None) };
}

fn hotkey_to_native(hotkey: Hotkey) -> HotKey {
    let mut mods = Modifiers::empty();
    if hotkey.modifiers.cmd {
        mods |= Modifiers::META;
    }
    if hotkey.modifiers.ctrl {
        mods |= Modifiers::CONTROL;
    }
    if hotkey.modifiers.alt {
        mods |= Modifiers::ALT;
    }
    if hotkey.modifiers.shift {
        mods |= Modifiers::SHIFT;
    }
    let mods_opt = (!mods.is_empty()).then_some(mods);
    let code = match hotkey.key {
        HotkeyKey::A => Code::KeyA,
        HotkeyKey::B => Code::KeyB,
        HotkeyKey::C => Code::KeyC,
        HotkeyKey::D => Code::KeyD,
        HotkeyKey::E => Code::KeyE,
        HotkeyKey::F => Code::KeyF,
        HotkeyKey::G => Code::KeyG,
        HotkeyKey::H => Code::KeyH,
        HotkeyKey::I => Code::KeyI,
        HotkeyKey::J => Code::KeyJ,
        HotkeyKey::K => Code::KeyK,
        HotkeyKey::L => Code::KeyL,
        HotkeyKey::M => Code::KeyM,
        HotkeyKey::N => Code::KeyN,
        HotkeyKey::O => Code::KeyO,
        HotkeyKey::P => Code::KeyP,
        HotkeyKey::Q => Code::KeyQ,
        HotkeyKey::R => Code::KeyR,
        HotkeyKey::S => Code::KeyS,
        HotkeyKey::T => Code::KeyT,
        HotkeyKey::U => Code::KeyU,
        HotkeyKey::V => Code::KeyV,
        HotkeyKey::W => Code::KeyW,
        HotkeyKey::X => Code::KeyX,
        HotkeyKey::Y => Code::KeyY,
        HotkeyKey::Z => Code::KeyZ,
        HotkeyKey::Digit0 => Code::Digit0,
        HotkeyKey::Digit1 => Code::Digit1,
        HotkeyKey::Digit2 => Code::Digit2,
        HotkeyKey::Digit3 => Code::Digit3,
        HotkeyKey::Digit4 => Code::Digit4,
        HotkeyKey::Digit5 => Code::Digit5,
        HotkeyKey::Digit6 => Code::Digit6,
        HotkeyKey::Digit7 => Code::Digit7,
        HotkeyKey::Digit8 => Code::Digit8,
        HotkeyKey::Digit9 => Code::Digit9,
        HotkeyKey::F1 => Code::F1,
        HotkeyKey::F2 => Code::F2,
        HotkeyKey::F3 => Code::F3,
        HotkeyKey::F4 => Code::F4,
        HotkeyKey::F5 => Code::F5,
        HotkeyKey::F6 => Code::F6,
        HotkeyKey::F7 => Code::F7,
        HotkeyKey::F8 => Code::F8,
        HotkeyKey::F9 => Code::F9,
        HotkeyKey::F10 => Code::F10,
        HotkeyKey::F11 => Code::F11,
        HotkeyKey::F12 => Code::F12,
        HotkeyKey::Space => Code::Space,
        HotkeyKey::Tab => Code::Tab,
        HotkeyKey::Enter => Code::Enter,
        HotkeyKey::Backspace => Code::Backspace,
        HotkeyKey::Delete => Code::Delete,
        HotkeyKey::Minus => Code::Minus,
        HotkeyKey::Equal => Code::Equal,
        HotkeyKey::BracketLeft => Code::BracketLeft,
        HotkeyKey::BracketRight => Code::BracketRight,
        HotkeyKey::Backslash => Code::Backslash,
        HotkeyKey::Semicolon => Code::Semicolon,
        HotkeyKey::Quote => Code::Quote,
        HotkeyKey::Comma => Code::Comma,
        HotkeyKey::Period => Code::Period,
        HotkeyKey::Slash => Code::Slash,
        HotkeyKey::Backquote => Code::Backquote,
        HotkeyKey::Up => Code::ArrowUp,
        HotkeyKey::Down => Code::ArrowDown,
        HotkeyKey::Left => Code::ArrowLeft,
        HotkeyKey::Right => Code::ArrowRight,
    };
    HotKey::new(mods_opt, code)
}

/// Temporarily suspends or resumes the global capture and screen-recording
/// hotkeys on the macOS main thread (used while recording a new shortcut).
pub(crate) fn set_hotkeys_suspended(suspended: bool) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

    LIVE_CAPTURE_HOTKEY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(live) = guard.as_mut() else {
            return Ok(());
        };
        if suspended {
            if !live.suspended {
                if live.current_registered {
                    let _ = live.manager.unregister(live.current);
                    live.current_registered = false;
                }
                if live.current_record_registered {
                    let _ = live.manager.unregister(live.current_record);
                    live.current_record_registered = false;
                }
                live.suspended = true;
            }
        } else {
            if !live.current_registered && live.manager.register(live.current).is_ok() {
                live.current_registered = true;
            }
            if !live.current_record_registered && live.manager.register(live.current_record).is_ok()
            {
                live.current_record_registered = true;
            }
            live.suspended = false;
        }
        Ok(())
    })
}

/// Re-registers the global capture shortcut live on the macOS main thread and
/// updates the menu-bar `"Capture Area (...)"` label.
pub(crate) fn set_capture_hotkey(hotkey: Hotkey) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let next = hotkey_to_native(hotkey);

    LIVE_CAPTURE_HOTKEY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(live) = guard.as_mut() else {
            return Ok(());
        };
        if live.current.id() == next.id() {
            if !live.current_registered && live.manager.register(live.current).is_ok() {
                live.current_registered = true;
            }
            return Ok(());
        }
        let was_registered = live.current_registered;
        if was_registered {
            let _ = live.manager.unregister(live.current);
            live.current_registered = false;
        }
        if let Err(err) = live.manager.register(next) {
            // Roll back to previous shortcut if macOS rejects the new combo.
            if was_registered && live.manager.register(live.current).is_ok() {
                live.current_registered = true;
            }
            return Err(PlatformError::Hotkey(err.to_string()));
        }
        live.current = next;
        live.current_hotkey = hotkey;
        live.current_registered = true;
        ACTIVE_CAPTURE_HOTKEY_ID.store(next.id(), Ordering::Release);
        let labels = tray_labels(live.current_lang, hotkey, live.current_record_hotkey);
        live.capture_menu_item.set_text(labels.capture);
        tracing::info!(
            hotkey = %hotkey.display_label(),
            hotkey_id = next.id(),
            "updated global capture hotkey live"
        );
        Ok(())
    })
}

/// Re-registers the global screen-recording shortcut live on the macOS main
/// thread and updates the menu-bar `"Record Screen (...)"` label.
pub(crate) fn set_record_hotkey(hotkey: Hotkey) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let next = hotkey_to_native(hotkey);

    LIVE_CAPTURE_HOTKEY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(live) = guard.as_mut() else {
            return Ok(());
        };
        if live.current_record.id() == next.id() {
            if !live.current_record_registered && live.manager.register(live.current_record).is_ok()
            {
                live.current_record_registered = true;
            }
            return Ok(());
        }
        let was_registered = live.current_record_registered;
        if was_registered {
            let _ = live.manager.unregister(live.current_record);
            live.current_record_registered = false;
        }
        if let Err(err) = live.manager.register(next) {
            if was_registered && live.manager.register(live.current_record).is_ok() {
                live.current_record_registered = true;
            }
            return Err(PlatformError::Hotkey(err.to_string()));
        }
        live.current_record = next;
        live.current_record_hotkey = hotkey;
        live.current_record_registered = true;
        ACTIVE_RECORD_HOTKEY_ID.store(next.id(), Ordering::Release);
        let labels = tray_labels(live.current_lang, live.current_hotkey, hotkey);
        live.record_menu_item.set_text(labels.record);
        tracing::info!(
            hotkey = %hotkey.display_label(),
            hotkey_id = next.id(),
            "updated global record hotkey live"
        );
        Ok(())
    })
}

/// Updates the macOS menu-bar context menu labels live when display language changes.
pub(crate) fn set_shell_language(lang: ResolvedLanguage) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

    LIVE_CAPTURE_HOTKEY.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(live) = guard.as_mut() else {
            return Ok(());
        };
        live.current_lang = lang;
        let labels = tray_labels(lang, live.current_hotkey, live.current_record_hotkey);
        live.capture_menu_item.set_text(labels.capture);
        live.record_menu_item.set_text(labels.record);
        live.recover_pins_item.set_text(labels.recover_pins);
        live.preferences_item.set_text(labels.preferences);
        live.update_item.set_text(labels.update);
        live.quit_item.set_text(labels.quit);
        Ok(())
    })
}

/// Enables or disables the tray menu's `"Fix Unresponsive Pins"` item live.
pub(crate) fn set_recover_pins_menu_enabled(enabled: bool) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    LIVE_CAPTURE_HOTKEY.with(|cell| {
        if let Some(live) = cell.borrow().as_ref() {
            live.recover_pins_item.set_enabled(enabled);
        }
        Ok(())
    })
}

fn capture_escape_hotkey() -> HotKey {
    HotKey::new(None, Code::Escape)
}

/// Temporarily registers or unregisters the global `Esc` hotkey on the macOS
/// main thread so pressing `Esc` exits a `NonactivatingPanel` capture overlay
/// reliably even when another app remains active.
pub(crate) fn set_capture_escape_hotkey_enabled(enabled: bool) -> Result<(), PlatformError> {
    let _mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let hotkey = capture_escape_hotkey();

    ESCAPE_HOTKEY_MANAGER.with(|cell| {
        let mut guard = cell.borrow_mut();
        if enabled {
            if guard.is_none() {
                let manager = NativeHotKeyManager::new()
                    .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
                *guard = Some((manager, false));
            }
            if let Some((manager, registered)) = guard.as_mut()
                && !*registered
            {
                manager
                    .register(hotkey)
                    .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
                *registered = true;
            }
        } else if let Some((manager, registered)) = guard.as_mut()
            && *registered
        {
            let _ = manager.unregister(hotkey);
            *registered = false;
        }
        Ok(())
    })
}

/// Initializes macOS menu-bar-only mode, tray icon, and event-driven hotkey +
/// menu callbacks (0% idle CPU, sub-millisecond trigger latency).
pub fn init_macos_shell(
    initial_hotkey: Hotkey,
    initial_record_hotkey: Hotkey,
    initial_language: ResolvedLanguage,
    on_event: Arc<dyn Fn(ShellEvent) + Send + Sync>,
) -> Result<MacShellGuard, PlatformError> {
    configure_menu_bar_only_app()?;

    let tray = MacTrayManager::new(initial_hotkey, initial_record_hotkey, initial_language)?;

    let live_manager =
        NativeHotKeyManager::new().map_err(|err| PlatformError::Hotkey(err.to_string()))?;
    let initial = hotkey_to_native(initial_hotkey);
    let current_registered = if let Err(err) = live_manager.register(initial) {
        STARTUP_HOTKEY_FAILED.store(true, Ordering::Release);
        tracing::warn!(
            error = %err,
            hotkey = %initial_hotkey.display_label(),
            "failed to register initial global capture hotkey"
        );
        false
    } else {
        STARTUP_HOTKEY_FAILED.store(false, Ordering::Release);
        ACTIVE_CAPTURE_HOTKEY_ID.store(initial.id(), Ordering::Release);
        tracing::info!(
            hotkey = %initial_hotkey.display_label(),
            hotkey_id = initial.id(),
            "registered global capture hotkey"
        );
        true
    };

    let initial_record = hotkey_to_native(initial_record_hotkey);
    let current_record_registered = if let Err(err) = live_manager.register(initial_record) {
        tracing::warn!(
            error = %err,
            hotkey = %initial_record_hotkey.display_label(),
            "failed to register initial global record hotkey"
        );
        false
    } else {
        ACTIVE_RECORD_HOTKEY_ID.store(initial_record.id(), Ordering::Release);
        tracing::info!(
            hotkey = %initial_record_hotkey.display_label(),
            hotkey_id = initial_record.id(),
            "registered global record hotkey"
        );
        true
    };

    let capture_menu_item = tray.capture_item.clone();
    let record_menu_item = tray.record_item.clone();
    let recover_pins_item = tray.recover_pins_item.clone();
    let preferences_item = tray.preferences_item.clone();
    let update_item = tray.update_item.clone();
    let quit_item = tray.quit_item.clone();
    LIVE_CAPTURE_HOTKEY.with(|cell| {
        *cell.borrow_mut() = Some(LiveCaptureHotkey {
            manager: live_manager,
            current: initial,
            current_hotkey: initial_hotkey,
            current_registered,
            current_record: initial_record,
            current_record_hotkey: initial_record_hotkey,
            current_record_registered,
            suspended: false,
            current_lang: initial_language,
            capture_menu_item,
            record_menu_item,
            recover_pins_item,
            preferences_item,
            update_item,
            quit_item,
        });
    });

    let escape_hotkey_id = capture_escape_hotkey().id();

    let hotkey_cb = Arc::clone(&on_event);
    GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
        if event.state() != HotKeyState::Pressed {
            return;
        }
        let active_capture_id = ACTIVE_CAPTURE_HOTKEY_ID.load(Ordering::Acquire);
        let active_record_id = ACTIVE_RECORD_HOTKEY_ID.load(Ordering::Acquire);
        if active_capture_id != 0 && event.id() == active_capture_id {
            hotkey_cb(ShellEvent::Capture);
        } else if active_record_id != 0 && event.id() == active_record_id {
            hotkey_cb(ShellEvent::RecordScreen);
        } else if event.id() == escape_hotkey_id {
            hotkey_cb(ShellEvent::CancelCapture);
        }
    }));

    let capture_id = tray.capture_id.clone();
    let record_id = tray.record_id.clone();
    let recover_pins_id = tray.recover_pins_id.clone();
    let preferences_id = tray.preferences_id.clone();
    let update_id = tray.update_id.clone();
    let quit_id = tray.quit_id.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
        if event.id == capture_id {
            on_event(ShellEvent::Capture);
        } else if event.id == record_id {
            on_event(ShellEvent::RecordScreen);
        } else if event.id == recover_pins_id {
            on_event(ShellEvent::RecoverUnresponsivePins);
        } else if event.id == preferences_id {
            on_event(ShellEvent::OpenPreferences);
        } else if event.id == update_id {
            on_event(ShellEvent::CheckForUpdates);
        } else if event.id == quit_id {
            on_event(ShellEvent::Quit);
        }
    })));

    Ok(MacShellGuard { _tray: tray })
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
    let defaults = objc2_foundation::NSUserDefaults::standardUserDefaults();
    let key = NSString::from_str("AppleInterfaceStyle");
    defaults
        .stringForKey(&key)
        .is_some_and(|val| val.to_string().eq_ignore_ascii_case("dark"))
}

/// Switches the current macOS process to menu-bar-only (`Accessory`) mode so
/// no Dock icon appears even when running locally via `cargo run`.
///
/// Must be invoked on the macOS main thread.
pub fn configure_menu_bar_only_app() -> Result<(), PlatformError> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;
    let app = NSApplication::sharedApplication(mtm);
    let applied = app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    if !applied {
        tracing::warn!("macOS refused NSApplicationActivationPolicy::Accessory");
    }
    Ok(())
}

/// macOS global hotkey manager backed by `global-hotkey`.
pub struct MacGlobalHotkeyManager {
    manager: NativeHotKeyManager,
    capture_hotkey_id: Option<u32>,
}

impl MacGlobalHotkeyManager {
    /// Creates a new macOS global hotkey manager (must be created on the main thread).
    pub fn new() -> Result<Self, PlatformError> {
        let manager =
            NativeHotKeyManager::new().map_err(|err| PlatformError::Hotkey(err.to_string()))?;
        Ok(Self {
            manager,
            capture_hotkey_id: None,
        })
    }
}

impl GlobalHotkeyManager for MacGlobalHotkeyManager {
    fn register_capture_hotkey(&mut self) -> Result<u32, PlatformError> {
        // Default development capture shortcut: Cmd + Shift + X (avoids conflicting
        // with macOS system Cmd + Shift + 4 during development; configurable in Stage 5).
        let hotkey = HotKey::new(Some(Modifiers::META | Modifiers::SHIFT), Code::KeyX);
        self.manager
            .register(hotkey)
            .map_err(|err| PlatformError::Hotkey(err.to_string()))?;
        let id = hotkey.id();
        self.capture_hotkey_id = Some(id);
        tracing::info!(
            hotkey_id = id,
            "registered default capture hotkey Cmd+Shift+X"
        );
        Ok(id)
    }

    fn poll_capture_triggered(&self) -> bool {
        let Some(expected_id) = self.capture_hotkey_id else {
            return false;
        };
        let receiver = GlobalHotKeyEvent::receiver();
        let mut triggered = false;
        while let Ok(event) = receiver.try_recv() {
            if event.id() == expected_id && event.state() == global_hotkey::HotKeyState::Pressed {
                triggered = true;
            }
        }
        triggered
    }
}

struct StatusItemTargetIvars {
    menu: Retained<NSMenu>,
}

define_class!(
    // SAFETY: `StatusItemClickTarget` is a main-thread-only `NSObject` subclass
    // storing a retained `NSMenu` ivar for status-bar click anchoring.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = StatusItemTargetIvars]
    struct StatusItemClickTarget;

    impl StatusItemClickTarget {
        /// Intercepts clicks on `NSStatusBarButton` and opens the `NSMenu` in
        /// global screen coordinates (`inView: None`) using `NSEvent::mouseLocation()`
        /// and the active `NSScreen`'s menu-bar bottom edge.
        ///
        /// Passing `inView: Some(button)` still reads AppKit's cached
        /// `button.window.frame`, which can lag behind WindowServer when dynamic
        /// menu-bar widgets (e.g. stock tickers or menu-bar managers) shift the
        /// icon left after launch. Using global screen coordinates eliminates
        /// first-click anchor drift completely.
        // SAFETY: Matches the Objective-C `NSControl` target-action selector ABI.
        #[unsafe(method(onStatusButtonClick:))]
        fn on_status_button_click(&self, _sender: Option<&AnyObject>) {
            let mtm = self.mtm();
            let mouse = NSEvent::mouseLocation();
            let menu_top_y = NSScreen::screens(mtm)
                .iter()
                .find(|s| {
                    let f = s.frame();
                    mouse.x >= f.origin.x
                        && mouse.x <= f.origin.x + f.size.width
                        && mouse.y >= f.origin.y
                        && mouse.y <= f.origin.y + f.size.height
                })
                .map_or(mouse.y - 12.0, |s| {
                    let vf = s.visibleFrame();
                    vf.origin.y + vf.size.height - 4.0
                });
            let anchor = NSPoint::new(mouse.x - 14.0, menu_top_y);
            let _ = self
                .ivars()
                .menu
                .popUpMenuPositioningItem_atLocation_inView(None, anchor, None);
        }
    }
);

impl StatusItemClickTarget {
    fn new(mtm: MainThreadMarker, menu: Retained<NSMenu>) -> Retained<Self> {
        let this = mtm.alloc().set_ivars(StatusItemTargetIvars { menu });
        // SAFETY: `NSObject::init` is the standard designated initializer.
        unsafe { objc2::msg_send![super(this), init] }
    }
}

/// Pure native AppKit macOS menu-bar status item and context menu manager.
///
/// Anchors the dropdown via `NSMenu::popUpMenuPositioningItem_atLocation_inView`
/// relative to the live `NSStatusBarButton` bounds so the menu never shifts on
/// the first click after launch.
pub struct MacTrayManager {
    status_item: Retained<NSStatusItem>,
    _click_target: Option<Retained<StatusItemClickTarget>>,
    _menu: Menu,
    capture_item: MenuItem,
    record_item: MenuItem,
    recover_pins_item: MenuItem,
    preferences_item: MenuItem,
    update_item: MenuItem,
    quit_item: MenuItem,
    capture_id: MenuId,
    record_id: MenuId,
    recover_pins_id: MenuId,
    preferences_id: MenuId,
    update_id: MenuId,
    quit_id: MenuId,
}

impl Drop for MacTrayManager {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.status_item);
    }
}

impl MacTrayManager {
    /// Creates the Captr menu-bar status item and native `NSMenu` dropdown.
    ///
    /// Must be called on the macOS main thread after `NSApplication` is initialized.
    pub fn new(
        initial_hotkey: Hotkey,
        initial_record_hotkey: Hotkey,
        initial_language: ResolvedLanguage,
    ) -> Result<Self, PlatformError> {
        let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

        let labels = tray_labels(initial_language, initial_hotkey, initial_record_hotkey);

        let menu = Menu::new();
        let capture_item = MenuItem::new(labels.capture, true, None);
        let record_item = MenuItem::new(labels.record, true, None);
        let recover_pins_item = MenuItem::new(labels.recover_pins, false, None);
        let preferences_item = MenuItem::new(labels.preferences, true, None);
        let update_item = MenuItem::new(labels.update, true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new(labels.quit, true, None);

        let capture_id = capture_item.id().clone();
        let record_id = record_item.id().clone();
        let recover_pins_id = recover_pins_item.id().clone();
        let preferences_id = preferences_item.id().clone();
        let update_id = update_item.id().clone();
        let quit_id = quit_item.id().clone();

        menu.append_items(&[
            &capture_item,
            &record_item,
            &recover_pins_item,
            &preferences_item,
            &update_item,
            &separator,
            &quit_item,
        ])
        .map_err(|err| PlatformError::Tray(err.to_string()))?;

        let status_bar = NSStatusBar::systemStatusBar();
        let status_item = status_bar.statusItemWithLength(NSSquareStatusItemLength);
        let autosave = NSString::from_str("com.captr.status_item");
        status_item.setAutosaveName(Some(&autosave));

        let raw_menu = menu.ns_menu();
        let click_target = if !raw_menu.is_null() {
            // SAFETY: `ContextMenu::ns_menu()` returns a valid `NSMenu*` on the
            // main thread; `Retained::retain` increments its retain count.
            unsafe { Retained::retain(raw_menu.cast::<NSMenu>()) }
                .map(|ns_menu| StatusItemClickTarget::new(mtm, ns_menu))
        } else {
            None
        };

        if let Some(button) = status_item.button(mtm) {
            let image = build_retina_template_ns_image()?;
            button.setImage(Some(&image));
            let tooltip = NSString::from_str("Captr — Fast Desktop Screenshot");
            button.setToolTip(Some(&tooltip));
            if let Some(target) = &click_target {
                // SAFETY: `target` is retained by `MacTrayManager` for the full
                // lifetime of `status_item` and responds to `onStatusButtonClick:`.
                unsafe {
                    button.setTarget(Some(target));
                    button.setAction(Some(sel!(onStatusButtonClick:)));
                }
            }
        }

        Ok(Self {
            status_item,
            _click_target: click_target,
            _menu: menu,
            capture_item,
            record_item,
            recover_pins_item,
            preferences_item,
            update_item,
            quit_item,
            capture_id,
            record_id,
            recover_pins_id,
            preferences_id,
            update_id,
            quit_id,
        })
    }
}

impl TrayManager for MacTrayManager {
    fn poll_action(&self) -> Option<TrayAction> {
        let receiver = MenuEvent::receiver();
        while let Ok(event) = receiver.try_recv() {
            if event.id == self.capture_id {
                return Some(TrayAction::Capture);
            }
            if event.id == self.preferences_id {
                return Some(TrayAction::OpenPreferences);
            }
            if event.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        None
    }
}

/// Builds a crisp 2x Retina (36x36 px -> 18x18 pt) monochrome viewfinder
/// template `NSImage` for the macOS menu bar.
fn build_retina_template_ns_image() -> Result<Retained<NSImage>, PlatformError> {
    const SIZE: usize = 36;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let on_border = ((4..=6).contains(&x) || (SIZE - 7..=SIZE - 5).contains(&x))
                && (4..=SIZE - 5).contains(&y)
                || ((4..=6).contains(&y) || (SIZE - 7..=SIZE - 5).contains(&y))
                    && (4..=SIZE - 5).contains(&x);
            let corner_cut = ((12..=23).contains(&x)
                && ((4..=6).contains(&y) || (SIZE - 7..=SIZE - 5).contains(&y)))
                || ((12..=23).contains(&y)
                    && ((4..=6).contains(&x) || (SIZE - 7..=SIZE - 5).contains(&x)));
            let center_cross = ((17..=18).contains(&x) && (14..=21).contains(&y))
                || ((17..=18).contains(&y) && (14..=21).contains(&x));

            if (on_border && !corner_cut) || center_cross {
                let idx = (y * SIZE + x) * 4;
                rgba[idx] = 0;
                rgba[idx + 1] = 0;
                rgba[idx + 2] = 0;
                rgba[idx + 3] = 255;
            }
        }
    }

    let png_bytes = encode_rgba_to_png(&rgba, PhysicalSize::new(SIZE as u32, SIZE as u32))?;
    let data = NSData::with_bytes(&png_bytes);
    let image = NSImage::initWithData(NSImage::alloc(), &data)
        .ok_or_else(|| PlatformError::Tray("failed to create NSImage from PNG".to_string()))?;
    image.setSize(NSSize::new(18.0, 18.0));
    image.setTemplate(true);
    Ok(image)
}
