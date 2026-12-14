//! Pure native macOS Smart Pin window (`NSPanel` + `CALayer` + flipped `NSView`).
//!
//! Renders the pinned capture directly via a retained `CGImage` attached to a
//! layer-backed container `NSView`, avoiding a full GPUI Metal swapchain, glyph
//! atlas, and render tree per floating pin (~4–6 MiB per pin instead of
//! ~20 MiB per GPUI window), while delivering 1:1 feature and interaction parity
//! with `SmartPinView`:
//! - Edge-to-edge rounded `CGImage` with native shadow and 1px adaptive hairline.
//! - Hover-revealed top-right `⋯` trigger dot that expands on left-click (or
//!   right-click anywhere) into the inline micro-toolbar capsule (OCR, Copy,
//!   conditional Reset 100%, Close).
//! - Direct in-pin offline Apple Vision OCR overlay (`OcrLayerState`) painted
//!   over the pinned image with hover highlights, click toggle, drag-marquee
//!   multi-select, `⌘A` select-all, `⌘C` text copy, and live resize/zoom
//!   reprojection.
//! - Double-click left mouse to close; 3px threshold custom screen-space
//!   drag (`setFrameOrigin:`) bypassing `WindowManager` drag server.
//! - Cursor-anchored scroll & trackpad pinch zoom (`25%..=400%`), `⌘+Scroll` /
//!   `⌥+Scroll` / `[` / `]` opacity control, full keyboard shortcuts, and
//!   bottom-left localized status toasts.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_core::coords::{
    LogicalPoint, LogicalRect, LogicalSize, PhysicalSize, appkit_rect_to_top_left,
    top_left_rect_to_appkit,
};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use captr_core::pin::{PinState, clamp_pin_origin_to_displays, rect_intersects};
use captr_core::settings::{ResolvedLanguage, ThemePreference};
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions, NSBezierPath, NSColor, NSCursor, NSEvent,
    NSEventModifierFlags, NSFloatingWindowLevel, NSFont, NSFontAttributeName, NSFontWeightMedium,
    NSForegroundColorAttributeName, NSLineCapStyle, NSLineJoinStyle, NSPanel, NSScreen,
    NSStringDrawing, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowAnimationBehavior,
    NSWindowCollectionBehavior, NSWindowStyleMask,
};
use objc2_core_foundation::{CFArray, CFDictionary, CFRetained};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGWindowListCopyWindowInfo, CGWindowListOption, kCGColorSpaceSRGB,
    kCGNullWindowID,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSPoint, NSRect, NSSize, NSString};

use crate::error::PlatformError;
use crate::traits::{
    ClipboardProvider, NativePinConfig, NativePinPalette, NativePinStrings, NativePinWindow,
    OcrEngine,
};

/// `NSBackingStoreBuffered` constant from AppKit (`NSWindow.h`).
const NS_BACKING_STORE_BUFFERED: usize = 2;

const PIN_WINDOW_RADIUS: f64 = 10.0;
const PIN_BAR_PAD: f64 = 4.0;
const PIN_BAR_INNER_RADIUS: f64 = 6.0;
const PIN_BAR_OUTER_RADIUS: f64 = PIN_BAR_INNER_RADIUS + PIN_BAR_PAD;
const PIN_BAR_BTN_SIZE: f64 = 28.0;
const PIN_BAR_BTN_GAP: f64 = 2.0;
const PIN_TRIGGER_SIZE: f64 = 26.0;
const PIN_CHROME_INSET: f64 = 6.0;
const WINDOW_DRAG_THRESHOLD_PX: f64 = 3.0;
const MIN_VISIBLE_DRAG_MARGIN_PT: f64 = 48.0;
const TOAST_AUTO_DISMISS_MS: u64 = 1_600;
const ZOOM_SYNC_GRACE: Duration = Duration::from_millis(250);
const ZOOM_LOG_SETTLE_MS: i64 = 260;

thread_local! {
    /// Main-thread registry of live native pin overlay views keyed by `pin_id`,
    /// allowing background OCR, save-PNG, and toast-dismiss callbacks to safely
    /// look up their target view on the main thread without raw pointers.
    static ACTIVE_PINS: RefCell<HashMap<u64, Retained<NativePinView>>> =
        RefCell::new(HashMap::new());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChromeHit {
    Trigger,
    BarBackground,
    BtnOcr,
    BtnCopy,
    BtnReset,
    BtnClose,
}

fn resolve_pin_palette(
    theme: ThemePreference,
    dark: NativePinPalette,
    light: NativePinPalette,
) -> NativePinPalette {
    let is_dark = match theme {
        ThemePreference::Dark => true,
        ThemePreference::Light => false,
        ThemePreference::System => super::system_prefers_dark_mode(),
    };
    let mut p = if is_dark { dark } else { light };
    if super::prefers_reduced_transparency() {
        if is_dark {
            p.bg = 0x1818_1BFF;
            p.bg_subtle = 0x2222_26FF;
            p.hairline = 0xFFFF_FF45;
            p.hairline_active = 0xFFFF_FF66;
            p.pin_border = 0xFFFF_FF4D;
        } else {
            p.bg = 0xFFFF_FFFF;
            p.bg_subtle = 0xF4F4_F5FF;
            p.hairline = 0x0000_003D;
            p.hairline_active = 0x0000_005C;
            p.pin_border = 0x0000_0047;
        }
    }
    p
}

define_class!(
    // SAFETY: `NSPanel` subclass whose sole overrides return `YES` for
    // `canBecomeKeyWindow` and `canBecomeMainWindow` so borderless floating
    // pins receive keyboard shortcuts (`Esc`, `⌘C`, `⌘S`, `⌘A`, `O`, `[`, `]`).
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "CaptrNativePinPanel"]
    struct NativePinPanel;

    impl NativePinPanel {
        // SAFETY: Overrides `-[NSWindow canBecomeKeyWindow]`.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key_window(&self) -> objc2::runtime::Bool {
            objc2::runtime::Bool::YES
        }

        // SAFETY: Overrides `-[NSWindow canBecomeMainWindow]`.
        #[unsafe(method(canBecomeMainWindow))]
        fn can_become_main_window(&self) -> objc2::runtime::Bool {
            objc2::runtime::Bool::YES
        }
    }
);

impl NativePinPanel {
    fn new(mtm: MainThreadMarker, frame: NSRect, style_mask: NSWindowStyleMask) -> Retained<Self> {
        let alloc = mtm.alloc::<Self>();
        // SAFETY: Invokes designated initializer
        // `-[NSPanel initWithContentRect:styleMask:backing:defer:]` on main thread.
        unsafe {
            msg_send![
                alloc,
                initWithContentRect: frame,
                styleMask: style_mask.0,
                backing: NS_BACKING_STORE_BUFFERED,
                defer: false
            ]
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ActivePinDrag {
    start_mouse_screen: NSPoint,
    start_window_origin: NSPoint,
    start_bounds_top_left: LogicalRect,
    started_at: Instant,
}

struct NativePinViewIvars {
    pin_id: u64,
    state: RefCell<PinState>,
    /// Retained `CGImage` backing the pin's `CALayer`; RGBA bytes are
    /// extracted on demand for OCR, Copy, or Save so the pin does not keep
    /// a duplicate resident CPU pixel buffer.
    cg_image: RefCell<Option<CFRetained<CGImage>>>,
    phys_size: PhysicalSize,
    lang: ResolvedLanguage,
    theme: ThemePreference,
    dark_palette: NativePinPalette,
    light_palette: NativePinPalette,
    strings: NativePinStrings,
    save_directory: PathBuf,
    clipboard: Arc<dyn ClipboardProvider>,
    ocr: Arc<dyn OcrEngine>,
    on_close: Arc<dyn Fn(u64) + Send + Sync>,
    ocr_layer: RefCell<Option<OcrLayerState>>,
    ocr_loading: Cell<bool>,
    ocr_seq: Cell<u64>,
    ocr_dragging: Cell<bool>,
    drag_pending: RefCell<Option<LogicalPoint>>,
    active_drag: RefCell<Option<ActivePinDrag>>,
    hovered: Cell<bool>,
    menu_open: Cell<bool>,
    hovered_chrome: Cell<Option<ChromeHit>>,
    pressed_chrome: Cell<Option<ChromeHit>>,
    status_toast: RefCell<Option<String>>,
    toast_seq: Cell<u64>,
    zoom_in_flight_until: Cell<Option<Instant>>,
    zoom_log_seq: Cell<u64>,
    closed: Cell<bool>,
}

define_class!(
    // SAFETY: Flipped `NSView` overlay subclass owning all Smart Pin UI state,
    // OCR text boxes, micro-toolbar chrome, toasts, and mouse/keyboard events.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "CaptrNativePinView"]
    #[ivars = NativePinViewIvars]
    struct NativePinView;

    impl NativePinView {
        // SAFETY: Overrides `-[NSView isFlipped]` to use top-left logical coordinates
        // matching `captr_core::coords` and `OcrLayerState`.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> objc2::runtime::Bool {
            objc2::runtime::Bool::YES
        }

        // SAFETY: Overrides `-[NSResponder acceptsFirstResponder]`.
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> objc2::runtime::Bool {
            objc2::runtime::Bool::YES
        }

        // SAFETY: Overrides `-[NSView acceptsFirstMouse:]` so clicking the hover
        // trigger, toolbar buttons, or double-clicking works on the first click
        // even when another application is currently focused.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> objc2::runtime::Bool {
            objc2::runtime::Bool::YES
        }

        // SAFETY: Overrides `-[NSView updateTrackingAreas]` to maintain live hover
        // and pointer-move tracking across resizes.
        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            // SAFETY: Invokes `-[super updateTrackingAreas]` on main thread.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
            for existing in self.trackingAreas() {
                self.removeTrackingArea(&existing);
            }
            let pointer_inside = self.sync_hover_from_mouse_location();
            let mut options = NSTrackingAreaOptions::MouseEnteredAndExited
                | NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveAlways
                | NSTrackingAreaOptions::InVisibleRect;
            if pointer_inside {
                options |= NSTrackingAreaOptions::AssumeInside;
            }
            // SAFETY: `self` is the owner of the tracking area removed in `close_internal`
            // and replaced on every `updateTrackingAreas`.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    NSRect::ZERO,
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
        }

        // SAFETY: Overrides `-[NSView layout]` to sync `PinState` and reproject
        // OCR text boxes whenever the user resizes the pin via window edges.
        #[unsafe(method(layout))]
        fn layout(&self) {
            // SAFETY: Invokes `-[super layout]` on main thread.
            let _: () = unsafe { msg_send![super(self), layout] };
            let bounds = self.bounds();
            let w = bounds.size.width;
            let h = bounds.size.height;
            if w > 1.0 && h > 1.0 {
                let zoom_in_flight = self
                    .ivars()
                    .zoom_in_flight_until
                    .get()
                    .is_some_and(|until| Instant::now() < until);
                if !zoom_in_flight {
                    self.ivars()
                        .state
                        .borrow_mut()
                        .sync_scale_from_size(LogicalSize::new(w, h));
                }
                if let Some(layer) = self.ivars().ocr_layer.borrow_mut().as_mut() {
                    layer.reproject(LogicalRect::new(0.0, 0.0, w, h));
                }
                self.setNeedsDisplay(true);
            }
        }

        // SAFETY: Overrides `-[NSView drawRect:]` to paint the 1px hairline border,
        // OCR text boxes & selection marquee, hover trigger / micro-toolbar capsule,
        // and bottom-left status toast directly over the `CALayer` image.
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty_rect: NSRect) {
            self.paint_overlay();
        }

        // SAFETY: Overrides `-[NSResponder mouseEntered:]`.
        #[unsafe(method(mouseEntered:))]
        fn mouse_entered(&self, event: &NSEvent) {
            self.ivars().hovered.set(true);
            let pos = self.local_point_from_event(event);
            self.update_hover_state(pos);
            self.setNeedsDisplay(true);
        }

        // SAFETY: Overrides `-[NSResponder mouseExited:]`.
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _event: &NSEvent) {
            let ivars = self.ivars();
            ivars.hovered.set(false);
            ivars.menu_open.set(false);
            ivars.hovered_chrome.set(None);
            ivars.pressed_chrome.set(None);
            NSCursor::arrowCursor().set();
            self.setNeedsDisplay(true);
        }

        // SAFETY: Overrides `-[NSResponder mouseMoved:]`.
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let pos = self.local_point_from_event(event);
            let bounds = self.bounds();
            let inside = pos.x >= 0.0
                && pos.y >= 0.0
                && pos.x <= bounds.size.width
                && pos.y <= bounds.size.height;
            let mut changed = false;
            if inside && !self.ivars().hovered.get() {
                self.ivars().hovered.set(true);
                changed = true;
            }
            if self.update_hover_state(pos) || changed {
                self.setNeedsDisplay(true);
            }
        }

        // SAFETY: Overrides `-[NSResponder mouseDown:]`.
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let ivars = self.ivars();
            self.clear_toast();
            let pos = self.local_point_from_event(event);
            let bounds = self.bounds();
            if pos.x >= 0.0
                && pos.y >= 0.0
                && pos.x <= bounds.size.width
                && pos.y <= bounds.size.height
                && !ivars.hovered.get()
            {
                ivars.hovered.set(true);
                self.setNeedsDisplay(true);
            }

            if let Some(hit) = self.hit_test_chrome(pos) {
                ivars.pressed_chrome.set(Some(hit));
                self.setNeedsDisplay(true);
                match hit {
                    ChromeHit::Trigger => {
                        ivars.menu_open.set(true);
                        ivars.pressed_chrome.set(None);
                        self.update_hover_state(pos);
                        self.setNeedsDisplay(true);
                    }
                    ChromeHit::BarBackground => {}
                    ChromeHit::BtnOcr => {
                        ivars.menu_open.set(false);
                        ivars.pressed_chrome.set(None);
                        self.toggle_ocr();
                    }
                    ChromeHit::BtnCopy => {
                        ivars.menu_open.set(false);
                        ivars.pressed_chrome.set(None);
                        self.copy_action();
                    }
                    ChromeHit::BtnReset => {
                        ivars.menu_open.set(false);
                        ivars.pressed_chrome.set(None);
                        self.reset_transform();
                    }
                    ChromeHit::BtnClose => {
                        ivars.pressed_chrome.set(None);
                        self.close_internal("close_button");
                    }
                }
                return;
            }

            if ivars.menu_open.get() {
                ivars.menu_open.set(false);
                self.setNeedsDisplay(true);
            }

            if ivars.state.borrow().is_ocr_active()
                && let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut()
            {
                layer.on_pointer_down(pos);
                ivars.ocr_dragging.set(true);
                self.setNeedsDisplay(true);
                return;
            }

            if self.is_dragging() {
                self.finish_active_drag("interrupted");
            }

            if event.clickCount() >= 2 {
                *ivars.drag_pending.borrow_mut() = None;
        *ivars.active_drag.borrow_mut() = None;
                self.close_internal("double_click");
                return;
            }

            *ivars.drag_pending.borrow_mut() = Some(pos);
        }

        // SAFETY: Overrides `-[NSResponder mouseDragged:]`.
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let ivars = self.ivars();
            let pos = self.local_point_from_event(event);

            if ivars.ocr_dragging.get() && ivars.state.borrow().is_ocr_active() {
                if let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut()
                    && layer.on_pointer_move(pos)
                {
                    self.setNeedsDisplay(true);
                }
                return;
            }

            if ivars.active_drag.borrow().is_none()
                && let Some(origin) = *ivars.drag_pending.borrow()
            {
                let dist = ((pos.x - origin.x).powi(2) + (pos.y - origin.y).powi(2)).sqrt();
                if dist >= WINDOW_DRAG_THRESHOLD_PX {
                    *ivars.drag_pending.borrow_mut() = None;
                    if let Some(window) = self.window() {
                        let start_bounds = current_window_top_left_bounds(&window);
                        let mouse_screen = NSEvent::mouseLocation();
                        let win_frame = window.frame();
                        tracing::info!(
                            target: "captr::pin",
                            pin_id = ivars.pin_id,
                            frame_x = start_bounds.x,
                            frame_y = start_bounds.y,
                            frame_w = start_bounds.width,
                            frame_h = start_bounds.height,
                            mouse_x = mouse_screen.x,
                            mouse_y = mouse_screen.y,
                            "pin_drag_started"
                        );
                        *ivars.active_drag.borrow_mut() = Some(ActivePinDrag {
                            start_mouse_screen: mouse_screen,
                            start_window_origin: win_frame.origin,
                            start_bounds_top_left: start_bounds,
                            started_at: Instant::now(),
                        });
                    }
                }
            }

            if let Some(drag) = *ivars.active_drag.borrow()
                && let Some(window) = self.window()
            {
                let cur_mouse = NSEvent::mouseLocation();
                let dx = cur_mouse.x - drag.start_mouse_screen.x;
                let dy = cur_mouse.y - drag.start_mouse_screen.y;
                let candidate = LogicalPoint::new(
                    drag.start_window_origin.x + dx,
                    drag.start_window_origin.y + dy,
                );
                let win_size = window.frame().size;
                let displays = appkit_display_frames();
                let clamped = clamp_pin_origin_to_displays(
                    candidate,
                    LogicalSize::new(win_size.width, win_size.height),
                    &displays,
                    MIN_VISIBLE_DRAG_MARGIN_PT,
                );
                // Move origin directly without `invalidateShadow()` during drag
                // to keep per-frame cost minimal; shadow is invalidated once on mouseUp.
                window.setFrameOrigin(NSPoint::new(clamped.x, clamped.y));
            }
        }

        // SAFETY: Overrides `-[NSResponder mouseUp:]`.
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, event: &NSEvent) {
            let ivars = self.ivars();
            *ivars.drag_pending.borrow_mut() = None;
            if self.is_dragging() {
                self.finish_active_drag("mouse_up");
            }
            if ivars.pressed_chrome.take().is_some() {
                self.setNeedsDisplay(true);
            }

            if ivars.ocr_dragging.take() && ivars.state.borrow().is_ocr_active() {
                let pos = self.local_point_from_event(event);
                if let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut()
                    && layer.on_pointer_up(pos)
                {
                    self.setNeedsDisplay(true);
                }
            }
        }

        // SAFETY: Overrides `-[NSResponder rightMouseDown:]` — 1:1 with
        // `SmartPinView::on_right_mouse_down`, toggling the inline micro-toolbar.
        #[unsafe(method(rightMouseDown:))]
        fn right_mouse_down(&self, event: &NSEvent) {
            if self.is_dragging() {
                return;
            }
            let ivars = self.ivars();
            ivars.menu_open.set(!ivars.menu_open.get());
            let pos = self.local_point_from_event(event);
            self.update_hover_state(pos);
            self.setNeedsDisplay(true);
        }

        // SAFETY: Overrides `-[NSResponder scrollWheel:]`.
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            if self.is_dragging() {
                return;
            }
            let raw_dy = event.scrollingDeltaY();
            if raw_dy.abs() < 1e-4 {
                return;
            }
            let delta_y = if event.hasPreciseScrollingDeltas() {
                raw_dy
            } else {
                raw_dy * 12.0
            };

            let mods = event.modifierFlags();
            if mods.contains(NSEventModifierFlags::Command)
                || mods.contains(NSEventModifierFlags::Option)
            {
                let opacity_delta = (delta_y * 0.002).clamp(-0.15, 0.15);
                self.adjust_opacity(opacity_delta);
                return;
            }

            let anchor = self.local_point_from_event(event);
            self.apply_zoom(|pin| pin.zoom_by_scroll(delta_y), Some(anchor));
        }

        // SAFETY: Overrides `-[NSResponder magnifyWithEvent:]` for trackpad pinch.
        #[unsafe(method(magnifyWithEvent:))]
        fn magnify_with_event(&self, event: &NSEvent) {
            if self.is_dragging() {
                return;
            }
            let delta = event.magnification();
            if delta.abs() < 1e-4 {
                return;
            }
            let anchor = self.local_point_from_event(event);
            self.apply_zoom(|pin| pin.zoom_by_pinch(delta), Some(anchor));
        }

        // SAFETY: Overrides `-[NSResponder keyDown:]`.
        #[unsafe(method(keyDown:))]
        fn key_down(&self, event: &NSEvent) {
            if self.is_dragging() {
                return;
            }
            let key_code = event.keyCode();
            let mods = event.modifierFlags();
            let cmd = mods.contains(NSEventModifierFlags::Command);
            let chars = event
                .charactersIgnoringModifiers()
                .map(|s| s.to_string().to_lowercase())
                .unwrap_or_default();

            // `Esc` (keyCode 53): close menu -> exit OCR -> close pin.
            if key_code == 53 {
                let ivars = self.ivars();
                if ivars.menu_open.get() {
                    ivars.menu_open.set(false);
                    self.setNeedsDisplay(true);
                } else if ivars.state.borrow().is_ocr_active() {
                    self.toggle_ocr();
                } else {
                    self.close_internal("esc_key");
                }
                return;
            }

            match chars.as_str() {
                "w" if cmd => self.close_internal("cmd_w"),
                "c" if cmd => self.copy_action(),
                "s" if cmd => self.save_action(),
                "a" if cmd && self.ivars().state.borrow().is_ocr_active() => {
                    if let Some(layer) = self.ivars().ocr_layer.borrow_mut().as_mut() {
                        layer.select_all();
                        self.setNeedsDisplay(true);
                    }
                }
                "o" if !cmd => self.toggle_ocr(),
                "0" => self.reset_transform(),
                "[" => self.adjust_opacity(-0.1),
                "]" => self.adjust_opacity(0.1),
                "-" => self.apply_zoom(|pin| pin.zoom_by_factor(0.85), None),
                "=" | "+" => self.apply_zoom(|pin| pin.zoom_by_factor(1.15), None),
                _ => {}
            }
        }
    }
);

impl NativePinView {
    fn new(mtm: MainThreadMarker, frame: NSRect, ivars: NativePinViewIvars) -> Retained<Self> {
        let this = mtm.alloc::<Self>().set_ivars(ivars);
        // SAFETY: Calls designated initializer `-[NSView initWithFrame:]` on main thread.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    fn is_dragging(&self) -> bool {
        self.ivars().active_drag.borrow().is_some()
    }

    fn finish_active_drag(&self, end_reason: &'static str) {
        let ivars = self.ivars();
        let Some(drag) = ivars.active_drag.borrow_mut().take() else {
            return;
        };
        let duration_ms = drag.started_at.elapsed().as_secs_f64() * 1000.0;
        let end_bounds = if let Some(window) = self.window() {
            window.invalidateShadow();
            current_window_top_left_bounds(&window)
        } else {
            drag.start_bounds_top_left
        };
        let frame_changed = (end_bounds.x - drag.start_bounds_top_left.x).abs() > 0.5
            || (end_bounds.y - drag.start_bounds_top_left.y).abs() > 0.5;
        tracing::info!(
            target: "captr::pin",
            pin_id = ivars.pin_id,
            end_reason,
            duration_ms,
            frame_changed,
            start_x = drag.start_bounds_top_left.x,
            start_y = drag.start_bounds_top_left.y,
            end_x = end_bounds.x,
            end_y = end_bounds.y,
            "pin_drag_ended"
        );
        self.sync_hover_from_mouse_location();
    }

    fn local_point_from_event(&self, event: &NSEvent) -> LogicalPoint {
        let pt = self.convertPoint_fromView(event.locationInWindow(), None);
        LogicalPoint::new(pt.x, pt.y)
    }

    /// Re-synchronizes `hovered` and chrome hit state against the live global
    /// pointer position so the top-right `⋯` trigger never goes missing after
    /// initial spawn, `performWindowDragWithEvent:`, or space switches.
    fn sync_hover_from_mouse_location(&self) -> bool {
        let Some(window) = self.window() else {
            return false;
        };
        let screen_pt = NSEvent::mouseLocation();
        let win_pt = window.convertPointFromScreen(screen_pt);
        let local = self.convertPoint_fromView(win_pt, None);
        let bounds = self.bounds();
        let inside = local.x >= 0.0
            && local.y >= 0.0
            && local.x <= bounds.size.width
            && local.y <= bounds.size.height;
        let ivars = self.ivars();
        let prev = ivars.hovered.replace(inside);
        let mut changed = prev != inside;
        if inside {
            if self.update_hover_state(LogicalPoint::new(local.x, local.y)) {
                changed = true;
            }
        } else {
            if ivars.menu_open.replace(false) {
                changed = true;
            }
            if ivars.hovered_chrome.replace(None).is_some() {
                changed = true;
            }
            if ivars.pressed_chrome.replace(None).is_some() {
                changed = true;
            }
            NSCursor::arrowCursor().set();
        }
        if changed {
            self.setNeedsDisplay(true);
        }
        inside
    }

    fn is_transformed(&self) -> bool {
        let st = self.ivars().state.borrow();
        st.scale_percent() != 100 || st.opacity_percent() != 100
    }

    fn trigger_rect(&self) -> LogicalRect {
        let w = self.bounds().size.width;
        LogicalRect::new(
            (w - PIN_CHROME_INSET - PIN_TRIGGER_SIZE).max(0.0),
            PIN_CHROME_INSET,
            PIN_TRIGGER_SIZE,
            PIN_TRIGGER_SIZE,
        )
    }

    fn toolbar_layout(&self) -> (LogicalRect, Vec<(ChromeHit, LogicalRect)>) {
        let w = self.bounds().size.width;
        let show_reset = self.is_transformed();
        let mut buttons = Vec::with_capacity(4);
        buttons.push(ChromeHit::BtnOcr);
        buttons.push(ChromeHit::BtnCopy);
        if show_reset {
            buttons.push(ChromeHit::BtnReset);
        }
        buttons.push(ChromeHit::BtnClose);

        let count = buttons.len() as f64;
        let bar_w =
            PIN_BAR_PAD * 2.0 + count * PIN_BAR_BTN_SIZE + (count - 1.0).max(0.0) * PIN_BAR_BTN_GAP;
        let bar_h = PIN_BAR_PAD * 2.0 + PIN_BAR_BTN_SIZE;
        let bar_x = (w - PIN_CHROME_INSET - bar_w).max(PIN_CHROME_INSET);
        let bar_y = PIN_CHROME_INSET;
        let bar_rect = LogicalRect::new(bar_x, bar_y, bar_w, bar_h);

        let mut rects = Vec::with_capacity(buttons.len());
        for (idx, hit) in buttons.into_iter().enumerate() {
            let bx = bar_x + PIN_BAR_PAD + (idx as f64) * (PIN_BAR_BTN_SIZE + PIN_BAR_BTN_GAP);
            let by = bar_y + PIN_BAR_PAD;
            rects.push((
                hit,
                LogicalRect::new(bx, by, PIN_BAR_BTN_SIZE, PIN_BAR_BTN_SIZE),
            ));
        }

        (bar_rect, rects)
    }

    fn hit_test_chrome(&self, pos: LogicalPoint) -> Option<ChromeHit> {
        let ivars = self.ivars();
        if ivars.menu_open.get() {
            let (bar_rect, buttons) = self.toolbar_layout();
            for (hit, rect) in buttons {
                if rect.contains_point(pos) {
                    return Some(hit);
                }
            }
            if bar_rect.contains_point(pos) {
                return Some(ChromeHit::BarBackground);
            }
            None
        } else if ivars.hovered.get() && self.trigger_rect().contains_point(pos) {
            Some(ChromeHit::Trigger)
        } else {
            None
        }
    }

    fn update_hover_state(&self, pos: LogicalPoint) -> bool {
        let ivars = self.ivars();
        let new_chrome = self.hit_test_chrome(pos);
        let mut changed = ivars.hovered_chrome.get() != new_chrome;
        ivars.hovered_chrome.set(new_chrome);

        if new_chrome.is_some() {
            let cursor = match new_chrome {
                Some(ChromeHit::BarBackground) => NSCursor::arrowCursor(),
                Some(_) => NSCursor::pointingHandCursor(),
                None => NSCursor::arrowCursor(),
            };
            cursor.set();
            return changed;
        }

        if ivars.state.borrow().is_ocr_active() {
            NSCursor::IBeamCursor().set();
            if let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut()
                && layer.on_pointer_move(pos)
            {
                changed = true;
            }
        } else {
            NSCursor::arrowCursor().set();
        }
        changed
    }

    fn apply_zoom(
        &self,
        mutate: impl FnOnce(&mut PinState) -> LogicalSize,
        anchor: Option<LogicalPoint>,
    ) {
        if self.is_dragging() {
            return;
        }
        let Some(window) = self.window() else {
            return;
        };
        let current_bounds = current_window_top_left_bounds(&window);
        let ivars = self.ivars();
        ivars
            .zoom_in_flight_until
            .set(Some(Instant::now() + ZOOM_SYNC_GRACE));

        let next_bounds = {
            let mut state = ivars.state.borrow_mut();
            let _ = mutate(&mut state);
            match anchor {
                Some(local_anchor) => state.anchored_bounds_from(current_bounds, local_anchor),
                None => state.centered_bounds_from(current_bounds),
            }
        };

        if let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut() {
            layer.reproject(LogicalRect::new(
                0.0,
                0.0,
                next_bounds.width,
                next_bounds.height,
            ));
        }

        apply_window_top_left_bounds(&window, next_bounds);
        self.setNeedsDisplay(true);

        let pin_id = ivars.pin_id;
        let next_seq = ivars.zoom_log_seq.get().wrapping_add(1);
        ivars.zoom_log_seq.set(next_seq);
        let deadline = dispatch2::DispatchTime::NOW.time(ZOOM_LOG_SETTLE_MS * 1_000_000);
        let _ = dispatch2::DispatchQueue::main().after(deadline, move || {
            ACTIVE_PINS.with(|map| {
                if let Some(view) = map.borrow().get(&pin_id)
                    && view.ivars().zoom_log_seq.get() == next_seq
                {
                    let scale_pct = view.ivars().state.borrow().scale_percent();
                    let bounds = view
                        .window()
                        .map(|w| current_window_top_left_bounds(&w))
                        .unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
                    tracing::info!(
                        target: "captr::pin",
                        pin_id,
                        scale_pct,
                        x = bounds.x,
                        y = bounds.y,
                        w = bounds.width,
                        h = bounds.height,
                        "pin_zoom_settled"
                    );
                }
            });
        });
    }

    fn adjust_opacity(&self, delta: f64) {
        if self.is_dragging() {
            return;
        }
        let ivars = self.ivars();
        let (opacity, pct) = {
            let mut state = ivars.state.borrow_mut();
            state.adjust_opacity(delta);
            (state.opacity(), state.opacity_percent())
        };
        if let Some(window) = self.window() {
            window.setAlphaValue(opacity);
        }
        let msg = match ivars.lang {
            ResolvedLanguage::En => format!("{pct}% alpha"),
            ResolvedLanguage::ZhCn => format!("透明度 {pct}%"),
        };
        self.show_toast(msg);
    }

    fn reset_transform(&self) {
        self.apply_zoom(PinState::reset_transform, None);
        if let Some(window) = self.window() {
            window.setAlphaValue(self.ivars().state.borrow().opacity());
        }
        self.setNeedsDisplay(true);
    }

    fn show_toast(&self, text: impl Into<String>) {
        let ivars = self.ivars();
        let next_seq = ivars.toast_seq.get().wrapping_add(1);
        ivars.toast_seq.set(next_seq);
        *ivars.status_toast.borrow_mut() = Some(text.into());
        self.setNeedsDisplay(true);

        let pin_id = ivars.pin_id;
        let deadline = dispatch2::DispatchTime::NOW
            .time(i64::try_from(TOAST_AUTO_DISMISS_MS).unwrap_or(1_600) * 1_000_000);
        let _ = dispatch2::DispatchQueue::main().after(deadline, move || {
            ACTIVE_PINS.with(|map| {
                if let Some(view) = map.borrow().get(&pin_id)
                    && view.ivars().toast_seq.get() == next_seq
                {
                    *view.ivars().status_toast.borrow_mut() = None;
                    view.setNeedsDisplay(true);
                }
            });
        });
    }

    fn clear_toast(&self) {
        let ivars = self.ivars();
        if ivars.status_toast.borrow().is_some() {
            ivars.toast_seq.set(ivars.toast_seq.get().wrapping_add(1));
            *ivars.status_toast.borrow_mut() = None;
            self.setNeedsDisplay(true);
        }
    }

    fn clone_sendable_cg_image(&self) -> Option<SendableCgImage> {
        self.ivars().cg_image.borrow().clone().map(SendableCgImage)
    }

    fn toggle_ocr(&self) {
        if self.is_dragging() {
            return;
        }
        let ivars = self.ivars();
        if ivars.state.borrow().is_ocr_active() {
            ivars.state.borrow_mut().set_ocr_active(false);
            ivars.ocr_dragging.set(false);
            NSCursor::arrowCursor().set();
            self.setNeedsDisplay(true);
            return;
        }

        let bounds = self.bounds();
        let container = LogicalRect::new(0.0, 0.0, bounds.size.width, bounds.size.height);

        if let Some(layer) = ivars.ocr_layer.borrow_mut().as_mut() {
            layer.reproject(container);
            let count = layer.len();
            ivars.state.borrow_mut().set_ocr_active(true);
            self.show_toast(fmt_pin_ocr_ready(ivars.lang, count));
            self.setNeedsDisplay(true);
            return;
        }

        if ivars.ocr_loading.get() {
            return;
        }

        let Some(cg_image) = self.clone_sendable_cg_image() else {
            return;
        };
        ivars.ocr_loading.set(true);
        let next_seq = ivars.ocr_seq.get().wrapping_add(1);
        ivars.ocr_seq.set(next_seq);

        self.show_toast(ivars.strings.ocr_loading);

        let pin_id = ivars.pin_id;
        let phys_size = ivars.phys_size;
        let ocr = Arc::clone(&ivars.ocr);
        std::thread::spawn(move || {
            let result = autoreleasepool(|_| extract_rgba_from_cg_image(&cg_image.0, phys_size))
                .and_then(|rgba| ocr.recognize_rgba(&rgba, phys_size))
                .map(|blocks| {
                    blocks
                        .into_iter()
                        .map(|b| NormalizedTextBlock {
                            text: b.text,
                            normalized_bounds: b.normalized_bounds,
                            confidence: b.confidence,
                        })
                        .collect()
                });
            dispatch2::DispatchQueue::main().exec_async(move || {
                ACTIVE_PINS.with(|map| {
                    if let Some(view) = map.borrow().get(&pin_id) {
                        view.on_ocr_completed(next_seq, result);
                    }
                });
            });
        });
    }

    fn on_ocr_completed(&self, seq: u64, result: Result<Vec<NormalizedTextBlock>, PlatformError>) {
        let ivars = self.ivars();
        if ivars.ocr_seq.get() != seq {
            return;
        }
        ivars.ocr_loading.set(false);
        match result {
            Ok(blocks) if !blocks.is_empty() => {
                let bounds = self.bounds();
                let container = LogicalRect::new(0.0, 0.0, bounds.size.width, bounds.size.height);
                let count = blocks.len();
                let layer = OcrLayerState::from_blocks(&blocks, container);
                *ivars.ocr_layer.borrow_mut() = Some(layer);
                ivars.state.borrow_mut().set_ocr_active(true);
                self.show_toast(fmt_pin_ocr_ready(ivars.lang, count));
                self.setNeedsDisplay(true);
            }
            Ok(_) => {
                self.show_toast(ivars.strings.no_text);
            }
            Err(err) => {
                tracing::error!(error = %err, "Smart Pin native OCR failed");
                self.show_toast(ivars.strings.ocr_failed);
            }
        }
    }

    fn copy_action(&self) {
        let ivars = self.ivars();
        if ivars.state.borrow().is_ocr_active()
            && let Some(layer) = ivars.ocr_layer.borrow().as_ref()
            && !layer.is_empty()
        {
            let text = layer.copy_text();
            if !text.is_empty() {
                match ivars.clipboard.write_text(&text) {
                    Ok(()) => {
                        let count = if layer.has_selection() {
                            layer.selected_count()
                        } else {
                            layer.len()
                        };
                        self.show_toast(fmt_copied_text(ivars.lang, count));
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to copy OCR text from native pin");
                    }
                }
                return;
            }
        }

        let Some(cg_image) = self.clone_sendable_cg_image() else {
            return;
        };
        let phys_size = ivars.phys_size;
        let clipboard = Arc::clone(&ivars.clipboard);
        self.show_toast(ivars.strings.copied_image);

        std::thread::spawn(move || {
            let rgba = match autoreleasepool(|_| extract_rgba_from_cg_image(&cg_image.0, phys_size))
            {
                Ok(rgba) => rgba,
                Err(err) => {
                    tracing::error!(error = %err, "failed to extract RGBA for Smart Pin copy");
                    return;
                }
            };
            if let Err(err) = clipboard.write_image_rgba(&rgba, phys_size) {
                tracing::error!(error = %err, "failed to copy native Smart Pin image");
            }
        });
    }

    fn save_action(&self) {
        let ivars = self.ivars();
        let Some(cg_image) = self.clone_sendable_cg_image() else {
            return;
        };
        let phys_size = ivars.phys_size;
        let pin_id = ivars.pin_id;
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let path = ivars.save_directory.join(format!("Captr-Pin-{ts}.png"));
        let display_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Captr-Pin.png".to_owned());

        std::thread::spawn(move || {
            let rgba = match autoreleasepool(|_| extract_rgba_from_cg_image(&cg_image.0, phys_size))
            {
                Ok(rgba) => rgba,
                Err(err) => {
                    tracing::error!(error = %err, "failed to extract RGBA for Smart Pin save");
                    return;
                }
            };
            match crate::save_rgba_as_png(&rgba, phys_size, &path) {
                Ok(()) => {
                    dispatch2::DispatchQueue::main().exec_async(move || {
                        ACTIVE_PINS.with(|map| {
                            if let Some(view) = map.borrow().get(&pin_id) {
                                view.show_toast(display_name);
                            }
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save native Smart Pin PNG");
                }
            }
        });
    }

    fn close_internal(&self, reason: &'static str) {
        let ivars = self.ivars();
        if ivars.closed.replace(true) {
            return;
        }
        let bounds = self
            .window()
            .map(|w| current_window_top_left_bounds(&w))
            .unwrap_or(LogicalRect::new(0.0, 0.0, 0.0, 0.0));
        tracing::info!(
            target: "captr::pin",
            pin_id = ivars.pin_id,
            reason,
            x = bounds.x,
            y = bounds.y,
            w = bounds.width,
            h = bounds.height,
            "pin_closed"
        );
        for existing in self.trackingAreas() {
            self.removeTrackingArea(&existing);
        }
        NSCursor::arrowCursor().set();
        *ivars.cg_image.borrow_mut() = None;
        *ivars.ocr_layer.borrow_mut() = None;
        *ivars.status_toast.borrow_mut() = None;
        *ivars.drag_pending.borrow_mut() = None;
        let pin_id = ivars.pin_id;
        ACTIVE_PINS.with(|map| {
            map.borrow_mut().remove(&pin_id);
        });
        if let Some(window) = self.window() {
            window.orderOut(None);
        }
        let on_close = Arc::clone(&ivars.on_close);
        dispatch2::DispatchQueue::main().exec_async(move || {
            on_close(pin_id);
        });
    }

    fn paint_overlay(&self) {
        let bounds = self.bounds();
        let ivars = self.ivars();
        let palette = resolve_pin_palette(ivars.theme, ivars.dark_palette, ivars.light_palette);

        // 1. 1px hairline border on top of the edge-to-edge rounded image.
        let border_rect = NSRect::new(
            NSPoint::new(0.5, 0.5),
            NSSize::new(
                (bounds.size.width - 1.0).max(0.0),
                (bounds.size.height - 1.0).max(0.0),
            ),
        );
        stroke_rounded_rect(border_rect, PIN_WINDOW_RADIUS, 1.0, palette.pin_border);

        // 2. OCR text boxes & drag-marquee selection overlay (1:1 with `paint_ocr_layer`).
        let ocr_active = ivars.state.borrow().is_ocr_active();
        if ocr_active && let Some(layer) = ivars.ocr_layer.borrow().as_ref() {
            paint_native_ocr_layer(layer);
        }

        // 3. Top-right hover trigger dot (`⋯`) or expanded micro-toolbar capsule.
        let hovered_chrome = ivars.hovered_chrome.get();
        let pressed_chrome = ivars.pressed_chrome.get();
        if ivars.menu_open.get() {
            let (bar_rect, buttons) = self.toolbar_layout();
            fill_and_stroke_rounded_rect(
                logical_to_ns_rect(bar_rect),
                PIN_BAR_OUTER_RADIUS,
                palette.bg,
                palette.hairline,
            );
            for (hit, rect) in buttons {
                let is_active = hit == ChromeHit::BtnOcr && ocr_active;
                let is_pressed = pressed_chrome == Some(hit);
                let is_hovered = hovered_chrome == Some(hit);
                let bg_hex = if is_pressed {
                    Some(palette.press_bg)
                } else if is_active {
                    Some(palette.active_bg)
                } else if is_hovered {
                    Some(palette.hover_bg)
                } else {
                    None
                };
                if let Some(fill) = bg_hex {
                    let border = if is_active {
                        palette.hairline_active
                    } else {
                        0x0000_0000
                    };
                    fill_and_stroke_rounded_rect(
                        logical_to_ns_rect(rect),
                        PIN_BAR_INNER_RADIUS,
                        fill,
                        border,
                    );
                }
                let ink = if is_active {
                    palette.ink_strong
                } else {
                    palette.ink_primary
                };
                draw_toolbar_icon(hit, rect, ink);
            }
        } else if ivars.hovered.get() {
            let trigger = self.trigger_rect();
            let fill = if pressed_chrome == Some(ChromeHit::Trigger) {
                palette.press_bg
            } else if hovered_chrome == Some(ChromeHit::Trigger) {
                palette.bg
            } else {
                palette.bg_subtle
            };
            fill_and_stroke_rounded_rect(
                logical_to_ns_rect(trigger),
                PIN_TRIGGER_SIZE * 0.5,
                fill,
                palette.hairline,
            );
            draw_toolbar_icon(ChromeHit::Trigger, trigger, palette.ink_primary);
        }

        // 4. Bottom-left status toast pill.
        if let Some(toast) = ivars.status_toast.borrow().as_ref() {
            paint_status_toast(toast, bounds.size.height, palette);
        }
    }
}

fn fmt_pin_ocr_ready(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("{count} blocks · ⌘C"),
        ResolvedLanguage::ZhCn => format!("{count} 处文字 · ⌘C"),
    }
}

fn fmt_copied_text(lang: ResolvedLanguage, count: usize) -> String {
    match lang {
        ResolvedLanguage::En => format!("Copied text ({count} blocks)"),
        ResolvedLanguage::ZhCn => format!("已复制文字（{count} 处）"),
    }
}

fn logical_to_ns_rect(rect: LogicalRect) -> NSRect {
    NSRect::new(
        NSPoint::new(rect.x, rect.y),
        NSSize::new(rect.width, rect.height),
    )
}

fn ns_color_rgba(hex: u32) -> Retained<NSColor> {
    let r = f64::from((hex >> 24) & 0xFF) / 255.0;
    let g = f64::from((hex >> 16) & 0xFF) / 255.0;
    let b = f64::from((hex >> 8) & 0xFF) / 255.0;
    let a = f64::from(hex & 0xFF) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(r, g, b, a)
}

fn stroke_rounded_rect(rect: NSRect, radius: f64, width: f64, stroke_hex: u32) {
    if stroke_hex & 0xFF == 0 {
        return;
    }
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);
    path.setLineWidth(width);
    ns_color_rgba(stroke_hex).setStroke();
    path.stroke();
}

fn fill_and_stroke_rounded_rect(rect: NSRect, radius: f64, fill_hex: u32, stroke_hex: u32) {
    let path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(rect, radius, radius);
    if fill_hex & 0xFF != 0 {
        ns_color_rgba(fill_hex).setFill();
        path.fill();
    }
    if stroke_hex & 0xFF != 0 {
        let inset = NSRect::new(
            NSPoint::new(rect.origin.x + 0.5, rect.origin.y + 0.5),
            NSSize::new(
                (rect.size.width - 1.0).max(0.0),
                (rect.size.height - 1.0).max(0.0),
            ),
        );
        let stroke_path = NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(
            inset,
            (radius - 0.5).max(0.0),
            (radius - 0.5).max(0.0),
        );
        stroke_path.setLineWidth(1.0);
        ns_color_rgba(stroke_hex).setStroke();
        stroke_path.stroke();
    }
}

fn paint_native_ocr_layer(ocr: &OcrLayerState) {
    let hovered_idx = ocr.hovered_index();
    for (idx, item) in ocr.boxes().iter().enumerate() {
        let selected = ocr.is_selected(idx);
        let hovered = hovered_idx == Some(idx);
        let (fill, border) = if selected {
            (0x38BD_F866, 0x38BD_F8FF)
        } else if hovered {
            (0x38BD_F833, 0x7DD3_FCFF)
        } else {
            (0xFACC_152E, 0xFACC_1599)
        };
        let rect = NSRect::new(
            NSPoint::new(item.bounds.x, item.bounds.y),
            NSSize::new(item.bounds.width.max(2.0), item.bounds.height.max(2.0)),
        );
        fill_and_stroke_rounded_rect(rect, 3.0, fill, border);
    }

    if let Some(marquee) = ocr.marquee()
        && !marquee.is_empty()
    {
        let rect = NSRect::new(
            NSPoint::new(marquee.x, marquee.y),
            NSSize::new(marquee.width, marquee.height),
        );
        fill_and_stroke_rounded_rect(rect, 2.0, 0x38BD_F826, 0x38BD_F8CC);
    }
}

fn draw_toolbar_icon(hit: ChromeHit, rect: LogicalRect, ink_hex: u32) {
    let cx = rect.x + rect.width * 0.5;
    let cy = rect.y + rect.height * 0.5;
    let color = ns_color_rgba(ink_hex);

    match hit {
        ChromeHit::Trigger => {
            // Three horizontal ellipsis dots (`⋯`).
            color.setFill();
            for dx in [-4.5_f64, 0.0, 4.5] {
                let dot = NSRect::new(
                    NSPoint::new(cx + dx - 1.25, cy - 1.25),
                    NSSize::new(2.5, 2.5),
                );
                NSBezierPath::bezierPathWithOvalInRect(dot).fill();
            }
        }
        ChromeHit::BtnOcr => {
            // Scan-text corner brackets + 2 centered text lines (14×14).
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(1.4);
            path.setLineCapStyle(NSLineCapStyle::Round);
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            let r = 6.0;
            let arm = 2.6;
            // Top-left bracket
            path.moveToPoint(NSPoint::new(cx - r, cy - r + arm));
            path.lineToPoint(NSPoint::new(cx - r, cy - r));
            path.lineToPoint(NSPoint::new(cx - r + arm, cy - r));
            // Top-right bracket
            path.moveToPoint(NSPoint::new(cx + r - arm, cy - r));
            path.lineToPoint(NSPoint::new(cx + r, cy - r));
            path.lineToPoint(NSPoint::new(cx + r, cy - r + arm));
            // Bottom-left bracket
            path.moveToPoint(NSPoint::new(cx - r, cy + r - arm));
            path.lineToPoint(NSPoint::new(cx - r, cy + r));
            path.lineToPoint(NSPoint::new(cx - r + arm, cy + r));
            // Bottom-right bracket
            path.moveToPoint(NSPoint::new(cx + r - arm, cy + r));
            path.lineToPoint(NSPoint::new(cx + r, cy + r));
            path.lineToPoint(NSPoint::new(cx + r, cy + r - arm));
            // Inner text lines
            path.moveToPoint(NSPoint::new(cx - 3.0, cy - 1.6));
            path.lineToPoint(NSPoint::new(cx + 3.0, cy - 1.6));
            path.moveToPoint(NSPoint::new(cx - 3.0, cy + 1.6));
            path.lineToPoint(NSPoint::new(cx + 1.8, cy + 1.6));
            color.setStroke();
            path.stroke();
        }
        ChromeHit::BtnCopy => {
            // Two overlapping rounded squares (Lucide `copy`).
            color.setStroke();
            let front = NSRect::new(NSPoint::new(cx - 2.0, cy - 2.0), NSSize::new(7.5, 7.5));
            let front_path =
                NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(front, 1.5, 1.5);
            front_path.setLineWidth(1.4);
            front_path.stroke();

            let back = NSBezierPath::bezierPath();
            back.setLineWidth(1.4);
            back.setLineCapStyle(NSLineCapStyle::Round);
            back.setLineJoinStyle(NSLineJoinStyle::Round);
            back.moveToPoint(NSPoint::new(cx - 3.8, cy + 2.0));
            back.lineToPoint(NSPoint::new(cx - 5.2, cy + 2.0));
            back.lineToPoint(NSPoint::new(cx - 5.2, cy - 5.2));
            back.lineToPoint(NSPoint::new(cx + 2.0, cy - 5.2));
            back.lineToPoint(NSPoint::new(cx + 2.0, cy - 3.8));
            back.stroke();
        }
        ChromeHit::BtnReset => {
            // Counter-clockwise reset arrow (Lucide `rotate-ccw`).
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(1.4);
            path.setLineCapStyle(NSLineCapStyle::Round);
            path.setLineJoinStyle(NSLineJoinStyle::Round);
            let r = 5.2;
            let segments = 20;
            // Arc from -145° clockwise through 0° to +130° (leaving top-left gap).
            for i in 0..=segments {
                let deg = -135.0 + (i as f64 / segments as f64) * 265.0;
                let rad = deg.to_radians();
                let pt = NSPoint::new(cx + r * rad.cos(), cy + r * rad.sin());
                if i == 0 {
                    path.moveToPoint(pt);
                } else {
                    path.lineToPoint(pt);
                }
            }
            // Arrowhead at top-left start (-135°).
            let start_rad = (-135.0_f64).to_radians();
            let sx = cx + r * start_rad.cos();
            let sy = cy + r * start_rad.sin();
            path.moveToPoint(NSPoint::new(sx - 0.5, sy - 3.0));
            path.lineToPoint(NSPoint::new(sx - 0.5, sy + 0.6));
            path.lineToPoint(NSPoint::new(sx + 3.1, sy + 0.6));
            color.setStroke();
            path.stroke();
        }
        ChromeHit::BtnClose => {
            // Crisp `×` cross (Lucide `x`).
            let path = NSBezierPath::bezierPath();
            path.setLineWidth(1.5);
            path.setLineCapStyle(NSLineCapStyle::Round);
            let r = 4.5;
            path.moveToPoint(NSPoint::new(cx - r, cy - r));
            path.lineToPoint(NSPoint::new(cx + r, cy + r));
            path.moveToPoint(NSPoint::new(cx + r, cy - r));
            path.lineToPoint(NSPoint::new(cx - r, cy + r));
            color.setStroke();
            path.stroke();
        }
        ChromeHit::BarBackground => {}
    }
}

fn paint_status_toast(text: &str, view_height: f64, palette: NativePinPalette) {
    let ns_text = NSString::from_str(text);
    let ns_color = ns_color_rgba(palette.ink_primary);
    // SAFETY: `NSFontWeightMedium`, `NSFontAttributeName`, and
    // `NSForegroundColorAttributeName` are immutable AppKit extern statics.
    let attrs = unsafe {
        let font = NSFont::systemFontOfSize_weight(11.0, NSFontWeightMedium);
        let keys: [&NSAttributedStringKey; 2] =
            [NSFontAttributeName, NSForegroundColorAttributeName];
        let vals: [&AnyObject; 2] = [&*font, &*ns_color];
        NSDictionary::from_slices(&keys, &vals)
    };
    // SAFETY: `attrs` contains valid `NSFont` and `NSColor` values for standard
    // `NSAttributedStringKey` keys on the main thread during `drawRect:`.
    let text_size = unsafe { ns_text.sizeWithAttributes(Some(&attrs)) };
    let pad_x = 8.0;
    let pad_y = 3.0;
    let pill_w = text_size.width.ceil() + pad_x * 2.0;
    let pill_h = text_size.height.ceil() + pad_y * 2.0;
    let pill_x = 8.0;
    let pill_y = (view_height - 8.0 - pill_h).max(8.0);
    let pill_rect = NSRect::new(NSPoint::new(pill_x, pill_y), NSSize::new(pill_w, pill_h));
    fill_and_stroke_rounded_rect(
        pill_rect,
        PIN_BAR_INNER_RADIUS,
        palette.bg,
        palette.hairline,
    );
    // SAFETY: Draws into the active `NSView` graphics context during `drawRect:`.
    unsafe {
        ns_text
            .drawAtPoint_withAttributes(NSPoint::new(pill_x + pad_x, pill_y + pad_y), Some(&attrs));
    }
}

struct MainThreadPin {
    panel: Retained<NativePinPanel>,
    view: Retained<NativePinView>,
}

// SAFETY: `MainThreadPin` is constructed on the macOS main thread and only ever
// accessed or dropped on the main thread via `DispatchQueue::main().exec_async`.
unsafe impl Send for MainThreadPin {}

/// Live handle to a pure native macOS `NSPanel` + `CALayer` Smart Pin window.
pub struct MacNativePinWindow {
    inner: std::sync::Mutex<Option<MainThreadPin>>,
}

impl NativePinWindow for MacNativePinWindow {
    fn close(&self) {
        let taken = self.inner.lock().ok().and_then(|mut g| g.take());
        if let Some(pin) = taken {
            let teardown = move || {
                let pin = pin;
                pin.view.close_internal("programmatic");
                pin.panel.orderOut(None);
                pin.panel.setContentView(None);
                pin.panel.close();
                drop(pin);
            };
            if MainThreadMarker::new().is_some() {
                teardown();
            } else {
                dispatch2::DispatchQueue::main().exec_async(teardown);
            }
        }
    }
}

impl Drop for MacNativePinWindow {
    fn drop(&mut self) {
        self.close();
    }
}

/// Spawns a pure native macOS `NSPanel` + `CALayer` Smart Pin window.
pub fn spawn_native_pin_window(
    config: NativePinConfig,
) -> Result<Box<dyn NativePinWindow>, PlatformError> {
    let mtm = MainThreadMarker::new().ok_or(PlatformError::NotMainThread)?;

    let cg_image = autoreleasepool(|_| rgba_to_cg_image(&config.rgba, config.phys_size))?;
    let primary_height = NSScreen::screens(mtm)
        .firstObject()
        .map_or(0.0, |s| s.frame().size.height);
    let appkit_rect = top_left_rect_to_appkit(config.global_bounds, primary_height);
    let ns_frame = NSRect::new(
        NSPoint::new(appkit_rect.x, appkit_rect.y),
        NSSize::new(appkit_rect.width.max(48.0), appkit_rect.height.max(48.0)),
    );

    let style_mask = NSWindowStyleMask::Borderless | NSWindowStyleMask::Resizable;
    let panel = NativePinPanel::new(mtm, ns_frame, style_mask);

    let clear = NSColor::clearColor();
    panel.setOpaque(false);
    panel.setBackgroundColor(Some(&clear));
    panel.setHasShadow(true);
    panel.setHidesOnDeactivate(false);
    panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
    panel.setLevel(NSFloatingWindowLevel);
    panel.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    panel.setMinSize(NSSize::new(48.0, 48.0));
    panel.setMovableByWindowBackground(false);
    // SAFETY: `setReleasedWhenClosed:` is a standard `NSWindow` setter.
    unsafe {
        let _: () = msg_send![&*panel, setReleasedWhenClosed: false];
    }
    if ns_frame.size.width > 1.0 && ns_frame.size.height > 1.0 {
        panel.setContentAspectRatio(ns_frame.size);
    }

    let base_size = LogicalSize::new(ns_frame.size.width, ns_frame.size.height);
    let view_frame = NSRect::new(NSPoint::new(0.0, 0.0), ns_frame.size);

    // Layer-backed container view holds the GPU-composited `CGImage` directly.
    let container = NSView::initWithFrame(mtm.alloc::<NSView>(), view_frame);
    container.setWantsLayer(true);
    if let Some(layer) = container.layer() {
        layer.setCornerRadius(PIN_WINDOW_RADIUS);
        layer.setMasksToBounds(true);
        let gravity = NSString::from_str("resizeAspect");
        let min_filter = NSString::from_str("trilinear");
        // SAFETY: Attaches the retained `CGImage` directly to `CALayer.contents`
        // with trilinear downscaling (zero GPUI Metal swapchain / atlas overhead).
        unsafe {
            let cg_ptr = CFRetained::as_ptr(&cg_image).as_ptr().cast::<AnyObject>();
            let _: () = msg_send![&*layer, setContents: cg_ptr];
            let _: () = msg_send![&*layer, setContentsGravity: &*gravity];
            let _: () = msg_send![&*layer, setMinificationFilter: &*min_filter];
        }
    }

    let pin_id = config.pin_id;
    let overlay_view = NativePinView::new(
        mtm,
        view_frame,
        NativePinViewIvars {
            pin_id,
            state: RefCell::new(PinState::new(base_size)),
            cg_image: RefCell::new(Some(cg_image)),
            phys_size: config.phys_size,
            lang: config.lang,
            theme: config.theme,
            dark_palette: config.dark_palette,
            light_palette: config.light_palette,
            strings: config.strings,
            save_directory: config.save_directory,
            clipboard: config.clipboard,
            ocr: config.ocr,
            on_close: config.on_close,
            ocr_layer: RefCell::new(None),
            ocr_loading: Cell::new(false),
            ocr_seq: Cell::new(0),
            ocr_dragging: Cell::new(false),
            drag_pending: RefCell::new(None),
            active_drag: RefCell::new(None),
            hovered: Cell::new(false),
            menu_open: Cell::new(false),
            hovered_chrome: Cell::new(None),
            pressed_chrome: Cell::new(None),
            status_toast: RefCell::new(None),
            toast_seq: Cell::new(0),
            zoom_in_flight_until: Cell::new(None),
            zoom_log_seq: Cell::new(0),
            closed: Cell::new(false),
        },
    );
    overlay_view.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    container.addSubview(&overlay_view);

    ACTIVE_PINS.with(|map| {
        map.borrow_mut().insert(pin_id, overlay_view.clone());
    });

    panel.setContentView(Some(&container));
    panel.invalidateShadow();
    panel.makeFirstResponder(Some(&overlay_view));
    NSApplication::sharedApplication(mtm).activate();
    panel.makeKeyAndOrderFront(None);
    overlay_view.sync_hover_from_mouse_location();

    Ok(Box::new(MacNativePinWindow {
        inner: std::sync::Mutex::new(Some(MainThreadPin {
            panel,
            view: overlay_view,
        })),
    }))
}

fn current_window_top_left_bounds(window: &objc2_app_kit::NSWindow) -> LogicalRect {
    let frame = window.frame();
    let appkit_rect = LogicalRect::new(
        frame.origin.x,
        frame.origin.y,
        frame.size.width,
        frame.size.height,
    );
    let primary_height = MainThreadMarker::new()
        .and_then(|mtm| NSScreen::screens(mtm).firstObject())
        .map_or(0.0, |s| s.frame().size.height);
    appkit_rect_to_top_left(appkit_rect, primary_height)
}

fn apply_window_top_left_bounds(window: &objc2_app_kit::NSWindow, bounds: LogicalRect) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(primary) = NSScreen::screens(mtm).firstObject() else {
        return;
    };
    let primary_height = primary.frame().size.height;
    let appkit_rect = top_left_rect_to_appkit(bounds, primary_height);
    let ns_frame = NSRect::new(
        NSPoint::new(appkit_rect.x, appkit_rect.y),
        NSSize::new(appkit_rect.width.max(48.0), appkit_rect.height.max(48.0)),
    );
    window.setFrame_display(ns_frame, true);
    window.invalidateShadow();
}

fn rgba_to_cg_image(rgba: &[u8], size: PhysicalSize) -> Result<CFRetained<CGImage>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("Smart Pin row stride overflow".to_string()))?;
    let expected_len = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("Smart Pin buffer size overflow".to_string()))?;
    if rgba.len() < expected_len {
        return Err(PlatformError::Backend(format!(
            "Smart Pin RGBA buffer too small: got {}, expected {expected_len}",
            rgba.len()
        )));
    }

    let mut owned = rgba[..expected_len].to_vec();
    // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global constant.
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
        .ok_or_else(|| PlatformError::Backend("failed to create sRGB CGColorSpace".to_string()))?;
    let bitmap_info = CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

    // SAFETY: `owned` has exact capacity `bytes_per_row * height` and outlives
    // `CGBitmapContextCreateImage`, which copies out an immutable `CGImage`.
    let ctx = unsafe {
        CGBitmapContextCreate(
            owned.as_mut_ptr().cast::<c_void>(),
            width,
            height,
            8,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreate returned null".to_string()))?;

    let image = CGBitmapContextCreateImage(Some(&ctx))
        .ok_or_else(|| PlatformError::Backend("CGBitmapContextCreateImage failed".to_string()))?;
    drop(ctx);
    drop(owned);
    Ok(image)
}

/// Wrapper allowing an immutable `CFRetained<CGImage>` to move to a background
/// worker thread for on-demand RGBA extraction (OCR, Copy, Save).
struct SendableCgImage(CFRetained<CGImage>);

// SAFETY: CoreGraphics `CGImage` is immutable and thread-safe for concurrent
// read-only rendering (`CGContext::draw_image` / `CGDataProviderCopyData`).
unsafe impl Send for SendableCgImage {}

fn extract_rgba_from_cg_image(
    image: &CGImage,
    size: PhysicalSize,
) -> Result<Vec<u8>, PlatformError> {
    let (mut pixels, _) = crate::macos::capture::cg_image_to_bgra(image, size)?;
    captr_core::image::swap_red_blue_in_place(&mut pixels);
    Ok(pixels)
}

fn macos_version_string() -> String {
    static CACHED: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHED
        .get_or_init(|| {
            let prod = std::process::Command::new("/usr/bin/sw_vers")
                .arg("-productVersion")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            let build = std::process::Command::new("/usr/bin/sw_vers")
                .arg("-buildVersion")
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            match (prod.is_empty(), build.is_empty()) {
                (false, false) => format!("macOS {prod} ({build})"),
                (false, true) => format!("macOS {prod}"),
                _ => "macOS unknown".to_string(),
            }
        })
        .clone()
}

/// Returns all active macOS display frames in raw AppKit screen coordinates
/// (bottom-left origin relative to the primary display) for direct screen-space
/// drag clamping without coordinate-flip drift.
fn appkit_display_frames() -> Vec<LogicalRect> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    let mut out = Vec::with_capacity(screens.count());
    for screen in screens {
        let f = screen.frame();
        out.push(LogicalRect::new(
            f.origin.x,
            f.origin.y,
            f.size.width,
            f.size.height,
        ));
    }
    out
}

/// Returns all active macOS display frames in global top-left logical
/// coordinates (main thread only; returns empty off-main-thread).
#[must_use]
pub fn display_layout_snapshot() -> Vec<LogicalRect> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };
    let screens = NSScreen::screens(mtm);
    let Some(primary) = screens.firstObject() else {
        return Vec::new();
    };
    let primary_height = primary.frame().size.height;
    let mut out = Vec::with_capacity(screens.count());
    for screen in screens {
        let f = screen.frame();
        let appkit = LogicalRect::new(f.origin.x, f.origin.y, f.size.width, f.size.height);
        out.push(appkit_rect_to_top_left(appkit, primary_height));
    }
    out
}

/// Inspects on-screen macOS windows via `CGWindowListCopyWindowInfo` for a
/// stuck `WindowManager` `"Gesture Blocking Overlay"` covering any live Smart
/// Pin window.
#[must_use]
pub fn probe_stuck_pin_overlay(
    extra_pin_frames: &[(u64, LogicalRect)],
) -> crate::StuckOverlayProbe {
    let mut pin_frames: Vec<(u64, LogicalRect)> = Vec::new();
    if MainThreadMarker::new().is_some() {
        ACTIVE_PINS.with(|map| {
            for (&pin_id, view) in map.borrow().iter() {
                if let Some(window) = view.window() {
                    pin_frames.push((pin_id, current_window_top_left_bounds(&window)));
                }
            }
        });
    }
    for &(pin_id, rect) in extra_pin_frames {
        if !pin_frames.iter().any(|(id, _)| *id == pin_id) {
            pin_frames.push((pin_id, rect));
        }
    }

    let displays = display_layout_snapshot();
    let mut report = crate::StuckOverlayProbe {
        os_version: macos_version_string(),
        window_manager_present: false,
        displays,
        blocking_overlay_frames: Vec::new(),
        pin_frames,
        affected_pin_ids: Vec::new(),
    };

    let Some(list) =
        CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, kCGNullWindowID)
    else {
        return report;
    };

    let count = list.count();
    for index in 0..count {
        // SAFETY: `index < list.count()`, and `CGWindowListCopyWindowInfo`
        // returns an array of `CFDictionary` entries.
        let raw_ptr = unsafe { list.value_at_index(index) };
        if raw_ptr.is_null() {
            continue;
        }
        // SAFETY: Each entry in `CGWindowListCopyWindowInfo` is a valid `CFDictionary`.
        let dict = unsafe { &*raw_ptr.cast::<CFDictionary>() };
        let Some(owner) = super::windows::dict_string(dict, "kCGWindowOwnerName") else {
            continue;
        };
        if owner != "WindowManager" {
            continue;
        }
        report.window_manager_present = true;

        let Some(name) = super::windows::dict_string(dict, "kCGWindowName") else {
            continue;
        };
        if name != "Gesture Blocking Overlay" {
            continue;
        }
        let Some(overlay_frame) = super::windows::dict_rect(dict, "kCGWindowBounds") else {
            continue;
        };

        let mut hit_any = false;
        for &(pin_id, pin_rect) in &report.pin_frames {
            if rect_intersects(overlay_frame, pin_rect) {
                hit_any = true;
                if !report.affected_pin_ids.contains(&pin_id) {
                    report.affected_pin_ids.push(pin_id);
                }
            }
        }
        if hit_any {
            report.blocking_overlay_frames.push(overlay_frame);
        }
    }

    let _: CFRetained<CFArray> = list;
    report
}

/// User-triggered recovery action: restarts macOS `WindowManager` (`launchd`
/// relaunches it immediately without affecting open app windows) and re-syncs
/// hover state on all live native pins.
pub fn recover_unresponsive_pins() -> Result<(), PlatformError> {
    tracing::info!(
        target: "captr::pin",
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
            target: "captr::pin",
            "WindowManager restarted cleanly for pin recovery"
        );
    } else {
        tracing::warn!(
            target: "captr::pin",
            exit_code = ?status.code(),
            "killall WindowManager exited with non-zero status"
        );
    }

    dispatch2::DispatchQueue::main().exec_async(|| {
        ACTIVE_PINS.with(|map| {
            for view in map.borrow().values() {
                view.sync_hover_from_mouse_location();
                view.setNeedsDisplay(true);
            }
        });
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rgba_cg_image_round_trip_preserves_channels_and_alpha() {
        let size = PhysicalSize::new(2, 2);
        // Premultiplied RGBA8 pixels: opaque red, semi-transparent teal,
        // fully transparent, and semi-transparent slate blue.
        let expected: Vec<u8> = vec![
            255, 0, 0, 255, 0, 128, 64, 128, 0, 0, 0, 0, 40, 80, 120, 200,
        ];
        let cg_image = rgba_to_cg_image(&expected, size).expect("create CGImage");
        let round_tripped = extract_rgba_from_cg_image(&cg_image, size).expect("extract RGBA");
        assert_eq!(round_tripped, expected);
    }
}
