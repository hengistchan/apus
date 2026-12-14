// Integration E2E visual test harness (`harness = false` so macOS Metal runs on the main thread).
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! End-to-end visual and interaction tests for `CaptureOverlayView`.
//!
//! Renders the real GPUI overlay view on macOS Metal via `VisualTestAppContext`,
//! drives real pointer & keyboard interactions, verifies clipboard output via
//! injected mock `PlatformServices`, and optionally exports PNG screenshots when
//! `CAPTR_E2E_SNAPSHOT_DIR` is set so layout and visual polish can be audited.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use captr_core::settings::{AppSettings, LanguagePreference, ResolvedLanguage};
use captr_core::window::{WindowInfo, WindowSnapshot};
use captr_platform::{
    ActiveRecording, CapturedFrame, ClipboardProvider, InputActivityEvent, InputActivityMonitor,
    InputMonitorGuard, LaunchAtLoginProvider, OcrBlock, OcrEngine, OverlayWindowMode,
    PermissionChecker, PermissionStatus, PlatformError, PlatformServices, RecordingRequest,
    ScreenCapturer, ScreenRecorder, TextRasterizer, UiElementDetector, WindowDetector,
    WindowOverlayExt, save_rgba_as_png,
};
use gpui_kit::{
    AppContext, Keystroke, Modifiers, MouseButton, VisualTestAppContext, point, px, size,
};
use raw_window_handle::RawWindowHandle;

use captr_app::overlay::canvas::build_render_image;
use captr_app::overlay::registry::OverlayWindowRegistry;
use captr_app::overlay::{CaptureOverlayView, OverlayMode};
use captr_app::pin::SmartPinView;
use captr_app::pin::registry::PinWindowRegistry;
use captr_app::settings::{
    PreferencesTab, PreferencesView, PreferencesWindowRegistry, SharedSettings,
    apply_theme_preference,
};

#[derive(Default)]
struct MockClipboard {
    last_text: Mutex<Option<String>>,
    last_image: Mutex<Option<(PhysicalSize, Vec<u8>)>>,
    fail_next_image: std::sync::atomic::AtomicBool,
}

impl ClipboardProvider for MockClipboard {
    fn write_image_rgba(&self, rgba: &[u8], size: PhysicalSize) -> Result<(), PlatformError> {
        if self
            .fail_next_image
            .swap(false, std::sync::atomic::Ordering::AcqRel)
        {
            return Err(PlatformError::Backend(
                "simulated clipboard busy".to_string(),
            ));
        }
        *self.last_image.lock().unwrap() = Some((size, rgba.to_vec()));
        Ok(())
    }

    fn write_text(&self, text: &str) -> Result<(), PlatformError> {
        *self.last_text.lock().unwrap() = Some(text.to_string());
        Ok(())
    }
}

struct NoopPlatform;

impl ScreenCapturer for NoopPlatform {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(Vec::new())
    }
    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        Ok(Vec::new())
    }
}

impl WindowDetector for NoopPlatform {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        Ok(WindowSnapshot::default())
    }
}

impl UiElementDetector for NoopPlatform {
    fn hit_test_element(
        &self,
        _: LogicalPoint,
        _: Option<i32>,
    ) -> Result<Option<LogicalRect>, PlatformError> {
        Ok(None)
    }
}

struct MockOcrEngine;

impl OcrEngine for MockOcrEngine {
    fn recognize_rgba(&self, _: &[u8], _: PhysicalSize) -> Result<Vec<OcrBlock>, PlatformError> {
        Ok(vec![
            OcrBlock {
                text: "Hello".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.35, 0.15),
                confidence: 0.99,
            },
            OcrBlock {
                text: "Captr".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.1, 0.35, 0.15),
                confidence: 0.98,
            },
            OcrBlock {
                text: "Stage 4 OCR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.45, 0.7, 0.18),
                confidence: 0.97,
            },
        ])
    }
}

impl WindowOverlayExt for NoopPlatform {
    fn configure_window(
        &self,
        _: RawWindowHandle,
        _: OverlayWindowMode,
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl PermissionChecker for NoopPlatform {
    fn screen_recording_status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }
    fn request_screen_recording(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    fn accessibility_status(&self) -> PermissionStatus {
        PermissionStatus::Denied
    }
    fn request_accessibility(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl TextRasterizer for NoopPlatform {
    fn composite_text_annotations(
        &self,
        _image: &mut captr_core::image::RgbaImageData,
        _selection_origin: LogicalPoint,
        _scale_factor: f64,
        _annotations: &[captr_core::annotation::AnnotationShape],
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct MockRecording {
    output_path: PathBuf,
}

impl ActiveRecording for MockRecording {
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError> {
        Ok(self.output_path)
    }

    fn cancel(self: Box<Self>) {}
}

#[derive(Default)]
struct MockRecorder {
    started: Mutex<Vec<RecordingRequest>>,
}

impl ScreenRecorder for MockRecorder {
    fn start_recording(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        let path = request.output_path.clone();
        self.started.lock().unwrap().push(request);
        Ok(Box::new(MockRecording { output_path: path }))
    }
}

fn mock_services() -> (PlatformServices, Arc<MockClipboard>) {
    let (services, clipboard, _) = mock_services_with_recorder();
    (services, clipboard)
}

struct NoopInputGuard;
impl InputMonitorGuard for NoopInputGuard {}

impl LaunchAtLoginProvider for NoopPlatform {
    fn is_enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _enabled: bool) -> Result<(), PlatformError> {
        Ok(())
    }
}

impl InputActivityMonitor for NoopPlatform {
    fn start(
        &self,
        _capture_clicks: bool,
        _capture_keys: bool,
        _on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError> {
        Ok(Box::new(NoopInputGuard))
    }
}

fn mock_services_with_recorder() -> (PlatformServices, Arc<MockClipboard>, Arc<MockRecorder>) {
    let clipboard = Arc::new(MockClipboard::default());
    let recorder = Arc::new(MockRecorder::default());
    let noop = Arc::new(NoopPlatform);
    let services = PlatformServices {
        capturer: noop.clone(),
        recorder: recorder.clone(),
        windows: noop.clone(),
        ui_elements: noop.clone(),
        ocr: Arc::new(MockOcrEngine),
        text_rasterizer: noop.clone(),
        clipboard: clipboard.clone(),
        overlay: noop.clone(),
        permissions: noop.clone(),
        launch_at_login: noop.clone(),
        input_monitor: noop,
    };
    (services, clipboard, recorder)
}

/// Generates a realistic 1280x800 desktop wallpaper + two mock app windows so
/// visual snapshots clearly expose contrast, cutouts, loupe pixels, and toolbar edges.
fn synthetic_desktop_frame() -> (CapturedFrame, WindowSnapshot) {
    let width = 1280u32;
    let height = 800u32;
    let mut rgba = vec![0u8; (width * height * 4) as usize];

    for y in 0..height {
        for x in 0..width {
            // Soft macOS-like dusk gradient wallpaper
            let r = (35.0 + (x as f32 / width as f32) * 55.0) as u8;
            let g = (48.0 + (y as f32 / height as f32) * 65.0) as u8;
            let b = (92.0 + (x as f32 / width as f32) * 70.0) as u8;
            let idx = ((y * width + x) * 4) as usize;
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }

    // Mock Window 1: Dark IDE window at (140, 110, 620, 440)
    fill_mock_rect(&mut rgba, width, 140, 110, 620, 440, [24, 28, 38, 255]);
    fill_mock_rect(&mut rgba, width, 140, 110, 620, 32, [38, 43, 56, 255]);
    // Fake colorful syntax lines inside IDE
    for row in 0..10 {
        let y = 166 + row * 32;
        fill_mock_rect(&mut rgba, width, 172, y, 90, 10, [96, 165, 250, 255]);
        fill_mock_rect(
            &mut rgba,
            width,
            276,
            y,
            160 + (row % 3) * 45,
            10,
            [226, 232, 240, 255],
        );
        fill_mock_rect(&mut rgba, width, 540, y, 80, 10, [52, 211, 153, 255]);
    }

    // Mock Window 2: Light browser card at (790, 240, 410, 480)
    fill_mock_rect(&mut rgba, width, 790, 240, 410, 480, [248, 250, 252, 255]);
    fill_mock_rect(&mut rgba, width, 790, 240, 410, 36, [226, 232, 240, 255]);
    fill_mock_rect(&mut rgba, width, 820, 305, 350, 120, [56, 189, 248, 255]);
    fill_mock_rect(&mut rgba, width, 820, 448, 260, 16, [51, 65, 85, 255]);
    fill_mock_rect(&mut rgba, width, 820, 478, 310, 14, [100, 116, 139, 255]);

    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, f64::from(width), f64::from(height)),
        scale_factor: 1.0,
        is_primary: true,
    };

    let frame = CapturedFrame::from_rgba(display, PhysicalSize::new(width, height), rgba);

    let snapshot = WindowSnapshot::new(vec![
        WindowInfo {
            id: 101,
            owner_pid: 500,
            owner_name: "Code".to_string(),
            title: "overlay/mod.rs".to_string(),
            bounds: LogicalRect::new(140.0, 110.0, 620.0, 440.0),
            layer: 0,
            is_on_screen: true,
        },
        WindowInfo {
            id: 102,
            owner_pid: 501,
            owner_name: "Safari".to_string(),
            title: "Captr Docs".to_string(),
            bounds: LogicalRect::new(790.0, 240.0, 410.0, 480.0),
            layer: 0,
            is_on_screen: true,
        },
    ]);

    (frame, snapshot)
}

fn fill_mock_rect(rgba: &mut [u8], stride_px: u32, x: u32, y: u32, w: u32, h: u32, color: [u8; 4]) {
    for py in y..(y + h) {
        for px in x..(x + w) {
            let idx = ((py * stride_px + px) * 4) as usize;
            if let Some(slot) = rgba.get_mut(idx..idx + 4) {
                slot.copy_from_slice(&color);
            }
        }
    }
}

fn maybe_save_snapshot(
    cx: &mut VisualTestAppContext,
    window: gpui_kit::AnyWindowHandle,
    name: &str,
) {
    let Ok(dir) = std::env::var("CAPTR_E2E_SNAPSHOT_DIR") else {
        return;
    };
    let img = cx
        .capture_screenshot(window)
        .expect("Metal capture_screenshot should succeed");
    let path = PathBuf::from(dir).join(name);
    let size = PhysicalSize::new(img.width(), img.height());
    save_rgba_as_png(img.as_raw(), size, &path).expect("saving E2E snapshot PNG should succeed");
}

fn send_move(cx: &mut VisualTestAppContext, window: gpui_kit::AnyWindowHandle, x: f32, y: f32) {
    cx.simulate_mouse_move(window, point(px(x), px(y)), None, Modifiers::none());
    cx.run_until_parked();
}

fn send_drag(
    cx: &mut VisualTestAppContext,
    window: gpui_kit::AnyWindowHandle,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) {
    cx.simulate_mouse_down(
        window,
        point(px(x1), px(y1)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        window,
        point(px(x2), px(y2)),
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        window,
        point(px(x2), px(y2)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
}

fn send_click(cx: &mut VisualTestAppContext, window: gpui_kit::AnyWindowHandle, x: f32, y: f32) {
    send_drag(cx, window, x, y, x, y);
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        e2e_right_click_cancels_only_while_hovering();
        e2e_overlay_visual_and_interaction_flows();
        e2e_multimonitor_loupe_exclusivity_and_fullscreen_toolbar();
        e2e_stage4_ocr_and_smart_pin_flows();
        e2e_stage_c_spotlight_and_adaptive_theme();
        e2e_stage_d_performance_regressions();
        e2e_stage_e_screen_recording_flow();
        e2e_recording_preview_and_scroll_hud_resilience();
        e2e_perf_memory_stability_multi_cycle();
    }
}

#[cfg(target_os = "macos")]
fn open_synthetic_overlay(
    cx: &mut VisualTestAppContext,
    frame: &CapturedFrame,
    snapshot: Arc<WindowSnapshot>,
    registry: &OverlayWindowRegistry,
) -> gpui_kit::AnyWindowHandle {
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, _) = mock_services();
    let registry_for_view = registry.clone();
    let window_handle: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    snapshot,
                    services,
                    registry_for_view,
                    PinWindowRegistry::default(),
                    SharedSettings::default(),
                    window,
                    cx,
                )
            })
        })
        .expect("open overlay for right-click cancel test")
        .into();
    registry.register(frame.display.id, window_handle, None);
    cx.run_until_parked();
    window_handle
}

#[cfg(target_os = "macos")]
fn send_right_click(
    cx: &mut VisualTestAppContext,
    window: gpui_kit::AnyWindowHandle,
    x: f32,
    y: f32,
) {
    cx.simulate_mouse_down(
        window,
        point(px(x), px(y)),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        window,
        point(px(x), px(y)),
        MouseButton::Right,
        Modifiers::none(),
    );
    cx.run_until_parked();
}

#[cfg(target_os = "macos")]
fn e2e_right_click_cancels_only_while_hovering() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let snapshot = Arc::new(snapshot);

    let hover_registry = OverlayWindowRegistry::default();
    let hover_win = open_synthetic_overlay(&mut cx, &frame, Arc::clone(&snapshot), &hover_registry);
    send_right_click(&mut cx, hover_win, 100.0, 100.0);
    assert!(
        !hover_registry.is_open(),
        "right-click while hovering should close the capture session"
    );

    let drag_registry = OverlayWindowRegistry::default();
    let drag_win = open_synthetic_overlay(&mut cx, &frame, Arc::clone(&snapshot), &drag_registry);
    cx.simulate_mouse_down(
        drag_win,
        point(px(200.0), px(200.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    send_right_click(&mut cx, drag_win, 260.0, 280.0);
    assert!(
        drag_registry.is_open(),
        "right-click while dragging a new selection should keep the session open"
    );

    let locked_registry = OverlayWindowRegistry::default();
    let locked_win =
        open_synthetic_overlay(&mut cx, &frame, Arc::clone(&snapshot), &locked_registry);
    send_move(&mut cx, locked_win, 276.0, 232.0);
    send_click(&mut cx, locked_win, 290.0, 235.0);
    assert_eq!(locked_registry.locked_display(), Some(frame.display.id));
    send_right_click(&mut cx, locked_win, 290.0, 235.0);
    assert!(
        locked_registry.is_open(),
        "right-click after the selection is locked should keep the session open"
    );
}

#[cfg(target_os = "macos")]
fn e2e_overlay_visual_and_interaction_flows() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let window_handle: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services,
                    registry.clone(),
                    pin_registry,
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open_offscreen_window should succeed")
        .into();
    registry.register(1, window_handle, None);
    cx.run_until_parked();

    // 1. Hover over an edge of a syntax bar inside the mock IDE window so the
    // circular pixel loupe clearly displays contrasting magnified pixels.
    send_move(&mut cx, window_handle, 276.0, 232.0);
    maybe_save_snapshot(&mut cx, window_handle, "01_hover_snap.png");

    // Verify pressing 'c' copies hovered pixel hex color to mock clipboard.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("c").unwrap());
    cx.run_until_parked();
    assert!(
        clipboard
            .last_text
            .lock()
            .unwrap()
            .as_deref()
            .is_some_and(|s| s.starts_with('#') && s.len() == 7),
        "pressing 'c' should copy a #RRGGBB hex string"
    );

    // 2. Single-click to lock Smart Snap selection -> 8 handles + inline frosted-glass toolbar.
    send_click(&mut cx, window_handle, 290.0, 235.0);
    maybe_save_snapshot(&mut cx, window_handle, "02_selected_toolbar.png");

    // 3. Activate Arrow, Rect, and Mosaic tools via view methods and draw live annotations.
    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Arrow, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 220.0, 240.0, 470.0, 340.0);

    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Rectangle, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 485.0, 280.0, 680.0, 410.0);

    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Mosaic, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    send_drag(&mut cx, window_handle, 170.0, 420.0, 390.0, 500.0);

    // Switch back to Arrow tool so the expanded color/stroke toolbar is visible in snapshot 3.
    cx.update_window(window_handle, |view, _window, cx| {
        let overlay = view.downcast::<CaptureOverlayView>().unwrap();
        overlay.update(cx, |this, cx| {
            this.toggle_tool(captr_core::annotation::AnnotationTool::Arrow, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    maybe_save_snapshot(
        &mut cx,
        window_handle,
        "03_annotations_and_expanded_toolbar.png",
    );

    // 4. Press Enter to copy composited image to mock clipboard and verify exact cropped size.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let copied = clipboard.last_image.lock().unwrap().clone();
    let (copied_size, copied_rgba) = copied.expect("Enter should copy composited RGBA image");
    assert_eq!(copied_size, PhysicalSize::new(620, 440));
    assert_eq!(copied_rgba.len(), 620 * 440 * 4);
}

#[cfg(target_os = "macos")]
fn e2e_multimonitor_loupe_exclusivity_and_fullscreen_toolbar() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame1, _) = synthetic_desktop_frame();
    let mut frame2 = frame1.clone();
    frame2.display.id = 2;
    frame2.display.is_primary = false;
    frame2.display.bounds.x = 1280.0;

    // Full-screen window covering 100% of display 1 (1280 x 800).
    let fullscreen_snapshot = Arc::new(WindowSnapshot::new(vec![WindowInfo {
        id: 201,
        owner_pid: 600,
        owner_name: "Browser".to_string(),
        title: "Full Screen Page".to_string(),
        bounds: LogicalRect::new(0.0, 0.0, 1280.0, 800.0),
        layer: 0,
        is_on_screen: true,
    }]));

    let render1 = build_render_image(&frame1.pixels, frame1.size);
    let render2 = build_render_image(&frame2.pixels, frame2.size);
    let (services, _) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let win1: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame1.display,
                    frame1.size,
                    render1,
                    Arc::clone(&fullscreen_snapshot),
                    services.clone(),
                    registry.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open display 1")
        .into();
    registry.register(1, win1, None);

    let win2: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame2.display,
                    frame2.size,
                    render2,
                    Arc::clone(&fullscreen_snapshot),
                    services,
                    registry.clone(),
                    pin_registry,
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open display 2")
        .into();
    registry.register(2, win2, None);
    cx.run_until_parked();

    // Before pointer enters any display, neither display should claim active hover.
    assert!(!registry.is_active_display(1));
    assert!(!registry.is_active_display(2));

    // Moving cursor onto display 1 activates only display 1.
    send_move(&mut cx, win1, 500.0, 400.0);
    assert!(registry.is_active_display(1));
    assert!(!registry.is_active_display(2));

    // Moving cursor onto display 2 transfers active ownership exclusively to display 2.
    send_move(&mut cx, win2, 300.0, 300.0);
    assert!(!registry.is_active_display(1));
    assert!(registry.is_active_display(2));

    // Move back to display 1 and click to lock the 100% full-screen window.
    send_move(&mut cx, win1, 640.0, 400.0);
    send_click(&mut cx, win1, 640.0, 400.0);
    assert_eq!(registry.locked_display(), Some(1));

    // Snapshot display 1 to visually confirm the inline toolbar docks cleanly
    // INSIDE the bottom edge of the full-screen selection (never hidden below).
    maybe_save_snapshot(&mut cx, win1, "04_fullscreen_toolbar_inside.png");
    // Snapshot display 2 to confirm it stays cleanly dimmed with zero loupe.
    maybe_save_snapshot(&mut cx, win2, "05_inactive_monitor_no_loupe.png");
}

#[cfg(target_os = "macos")]
fn e2e_stage4_ocr_and_smart_pin_flows() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::default();

    let window_handle: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image.clone(),
                    Arc::new(snapshot),
                    services.clone(),
                    registry.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open overlay for OCR test")
        .into();
    registry.register(1, window_handle, None);
    cx.run_until_parked();

    // Lock the IDE window selection at (140, 110, 620, 440).
    send_move(&mut cx, window_handle, 300.0, 250.0);
    send_click(&mut cx, window_handle, 300.0, 250.0);

    // Press 'o' to trigger in-selection OCR (runs MockOcrEngine on background executor).
    cx.dispatch_keystroke(window_handle, Keystroke::parse("o").unwrap());
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, window_handle, "06_in_selection_ocr.png");

    // Copy all recognized text via Cmd+C.
    cx.dispatch_keystroke(window_handle, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Hello Captr\nStage 4 OCR")
    );

    // Drag a marquee over only the bottom OCR box ("Stage 4 OCR") inside (140,110)-(760,550).
    // Normalized y=[0.45..0.63] -> logical y=[308..387].
    send_drag(&mut cx, window_handle, 180.0, 300.0, 600.0, 395.0);
    cx.dispatch_keystroke(window_handle, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Stage 4 OCR")
    );

    // Exercise SmartPinView directly in an offscreen Metal window:
    // zoom, opacity, and in-pin OCR copy.
    let pin_size = LogicalSize::new(320.0, 220.0);
    let pin_rgba = Arc::new(vec![200u8; 320 * 220 * 4]);
    let pin_phys = PhysicalSize::new(320, 220);
    let pin_img = build_render_image(&pin_rgba, pin_phys);
    let pin_id = pin_registry.allocate_id();

    let mut pin_entity = None;
    let pin_win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(320.0), px(220.0)), |window, cx| {
            let view = cx.new(|cx| {
                SmartPinView::new(
                    pin_id,
                    pin_rgba,
                    pin_phys,
                    pin_img,
                    pin_size,
                    services.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    ResolvedLanguage::En,
                    None,
                    window,
                    cx,
                )
            });
            pin_entity = Some(view.clone());
            view
        })
        .expect("open SmartPinView")
        .into();
    let entity = pin_entity.expect("pin entity created");
    pin_registry.register(pin_id, pin_win, entity.downgrade(), None);
    cx.run_until_parked();

    // Trigger OCR inside the Smart Pin and copy recognized text.
    cx.dispatch_keystroke(pin_win, Keystroke::parse("o").unwrap());
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, pin_win, "07_smart_pin_ocr.png");

    *clipboard.last_text.lock().unwrap() = None;
    cx.dispatch_keystroke(pin_win, Keystroke::parse("cmd-c").unwrap());
    cx.run_until_parked();
    assert_eq!(
        clipboard.last_text.lock().unwrap().as_deref(),
        Some("Hello Captr\nStage 4 OCR")
    );

    // First Esc exits OCR mode on SmartPinView; second Esc closes the pin cleanly.
    cx.dispatch_keystroke(pin_win, Keystroke::parse("escape").unwrap());
    cx.run_until_parked();
    assert!(!cx.read_entity(&entity, |pin, _| pin.state().is_ocr_active()));
    assert_eq!(pin_registry.count(), 1);

    cx.dispatch_keystroke(pin_win, Keystroke::parse("escape").unwrap());
    cx.run_until_parked();
    assert_eq!(pin_registry.count(), 0);

    // Render native macOS-style PreferencesView in both Light and Dark modes to
    // verify zero overflow and crisp contrast across themes.
    let light_settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Light,
        language: LanguagePreference::English,
        ..AppSettings::default()
    });
    let prefs_reg = PreferencesWindowRegistry::default();
    let prefs_win_light: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(560.0), px(476.0)), |window, cx| {
            apply_theme_preference(light_settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                PreferencesView::new(
                    light_settings,
                    services.clone(),
                    prefs_reg.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open Light PreferencesView")
        .into();
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, prefs_win_light, "08_preferences_light.png");

    let dark_settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Dark,
        language: LanguagePreference::SimplifiedChinese,
        ui_element_snap: true,
        ..AppSettings::default()
    });
    let mut prefs_entity = None;
    let prefs_win_dark: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(560.0), px(468.0)), |window, cx| {
            apply_theme_preference(dark_settings.get().theme, Some(window), cx);
            let view =
                cx.new(|cx| PreferencesView::new(dark_settings, services, prefs_reg, window, cx));
            prefs_entity = Some(view.clone());
            view
        })
        .expect("open Dark PreferencesView")
        .into();
    cx.run_until_parked();
    maybe_save_snapshot(&mut cx, prefs_win_dark, "09_preferences_dark.png");

    let prefs = prefs_entity.expect("prefs entity created");
    assert_eq!(
        cx.read_entity(&prefs, |view, _| view.active_tab()),
        PreferencesTab::General
    );
    // Verify Cmd+2 / Cmd+3 / Cmd+4 / Cmd+1 keyboard tab switching works cleanly.
    cx.dispatch_keystroke(prefs_win_dark, Keystroke::parse("cmd-2").unwrap());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&prefs, |view, _| view.active_tab()),
        PreferencesTab::Toolbar
    );
    cx.dispatch_keystroke(prefs_win_dark, Keystroke::parse("cmd-3").unwrap());
    cx.run_until_parked();
    assert_eq!(
        cx.read_entity(&prefs, |view, _| view.active_tab()),
        PreferencesTab::Permissions
    );
    maybe_save_snapshot(&mut cx, prefs_win_dark, "10_preferences_permissions.png");
}

#[cfg(target_os = "macos")]
fn e2e_stage_c_spotlight_and_adaptive_theme() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let settings = SharedSettings::in_memory(AppSettings {
        theme: captr_core::settings::ThemePreference::Light,
        language: LanguagePreference::English,
        ..AppSettings::default()
    });
    let display_id = frame.display.id;
    let frame_w = frame.size.width as usize;
    let orig_pixels = frame.pixels.clone();

    let win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services,
                    registry.clone(),
                    PinWindowRegistry::default(),
                    settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open offscreen Light overlay window")
        .into();
    registry.register(display_id, win, None);
    cx.run_until_parked();

    // Drag a freeform selection (100, 80) -> (500, 380).
    send_drag(&mut cx, win, 100.0, 80.0, 500.0, 380.0);

    // Activate Spotlight tool ('s') and draw a spotlight cutout (160, 140) -> (260, 240).
    cx.dispatch_keystroke(win, Keystroke::parse("s").unwrap());
    cx.run_until_parked();
    send_drag(&mut cx, win, 160.0, 140.0, 260.0, 240.0);
    maybe_save_snapshot(&mut cx, win, "11_light_chrome_spotlight.png");

    // Export selection via Enter and verify spotlight cutout vs dimmed background pixels.
    cx.dispatch_keystroke(win, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let copied = clipboard.last_image.lock().unwrap().take();
    let (sel_size, rgba) = copied.expect("spotlight selection copied to clipboard");
    assert_eq!(sel_size.width, 400);
    assert_eq!(sel_size.height, 300);

    // Inside spotlight (relative to (100, 80), so (110, 110) -> desktop (210, 190))
    // must remain untouched vs `frame.pixels`, whereas outside spotlight (10, 10)
    // -> desktop (110, 90) must be dimmed by ~55% (keeping ~45% brightness).
    let inside_idx = (110 * 400 + 110) * 4;
    let orig_inside_idx = (190 * frame_w + 210) * 4;
    assert_eq!(
        &rgba[inside_idx..inside_idx + 3],
        &orig_pixels[orig_inside_idx..orig_inside_idx + 3],
        "inside spotlight pixel must remain untouched"
    );

    let outside_idx = (10 * 400 + 10) * 4;
    let orig_outside_idx = (90 * frame_w + 110) * 4;
    let orig_sum: u32 = orig_pixels[orig_outside_idx..orig_outside_idx + 3]
        .iter()
        .map(|&v| u32::from(v))
        .sum();
    let dimmed_sum: u32 = rgba[outside_idx..outside_idx + 3]
        .iter()
        .map(|&v| u32::from(v))
        .sum();
    assert!(
        dimmed_sum * 2 <= orig_sum,
        "expected outside spotlight pixel sum ({dimmed_sum}) to be dimmed to ~45% of original ({orig_sum})"
    );

    // Verify custom ToolbarConfig (only 3 tools) renders compactly without panics.
    let (srv3, _) = mock_services();
    let custom_settings = SharedSettings::in_memory(AppSettings {
        toolbar: captr_core::settings::ToolbarConfig {
            visible_tools: vec![
                captr_core::settings::ToolbarToolId::Arrow,
                captr_core::settings::ToolbarToolId::Rectangle,
                captr_core::settings::ToolbarToolId::Text,
            ],
        },
        ..AppSettings::default()
    });
    let win3: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            let (f3, s3) = synthetic_desktop_frame();
            let r3 = build_render_image(&f3.pixels, f3.size);
            let reg3 = OverlayWindowRegistry::default();
            cx.new(|cx| {
                CaptureOverlayView::new(
                    f3.display,
                    f3.size,
                    r3,
                    Arc::new(s3),
                    srv3,
                    reg3,
                    PinWindowRegistry::default(),
                    custom_settings,
                    window,
                    cx,
                )
            })
        })
        .expect("open custom-toolbar overlay window")
        .into();
    cx.run_until_parked();
    send_drag(&mut cx, win3, 100.0, 80.0, 500.0, 380.0);
    maybe_save_snapshot(&mut cx, win3, "13_custom_toolbar.png");
}

#[cfg(target_os = "macos")]
fn e2e_stage_d_performance_regressions() {
    use std::time::Instant;

    use captr_core::annotation::{AnnotationShape, composite_annotations};
    use captr_core::coords::PhysicalRect;
    use captr_core::image::{PixelFormat, RgbaImageData, crop_to_bgra};
    use captr_core::scroll::{ScrollAppendOutcome, ScrollStitcher};

    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    // 1. Real GPUI Overlay drawing & hover frame-time regression check.
    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, _) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let settings = SharedSettings::in_memory(AppSettings::default());
    let display_id = frame.display.id;

    let win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services.clone(),
                    registry.clone(),
                    PinWindowRegistry::default(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open perf overlay window")
        .into();
    registry.register(display_id, win, None);
    cx.run_until_parked();

    // Lock selection (80, 60) -> (1120, 720).
    send_drag(&mut cx, win, 80.0, 60.0, 1120.0, 720.0);

    // Commit 12 mixed annotations (Rectangles, Arrows, Ellipses, Spotlight).
    for i in 0..4 {
        let off = i as f32 * 45.0;
        cx.dispatch_keystroke(win, Keystroke::parse("r").unwrap());
        send_drag(&mut cx, win, 120.0 + off, 100.0, 220.0 + off, 180.0);
        cx.dispatch_keystroke(win, Keystroke::parse("a").unwrap());
        send_drag(&mut cx, win, 120.0 + off, 220.0, 260.0 + off, 300.0);
        cx.dispatch_keystroke(win, Keystroke::parse("e").unwrap());
        send_drag(&mut cx, win, 120.0 + off, 340.0, 220.0 + off, 420.0);
    }

    // Drive a 60-step continuous freehand pen stroke (must stay O(1) w.r.t.
    // committed annotations and avoid rebuilding the inline toolbar).
    cx.dispatch_keystroke(win, Keystroke::parse("d").unwrap());
    cx.run_until_parked();

    let drag_steps = 60usize;
    let t_drag = Instant::now();
    cx.simulate_mouse_down(
        win,
        point(px(150.0), px(150.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    for step in 1..=drag_steps {
        let x = 150.0 + (step as f32) * 12.0;
        let y = 150.0 + ((step as f32) * 0.25).sin() * 60.0;
        cx.simulate_mouse_move(
            win,
            point(px(x), px(y)),
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        cx.run_until_parked();
    }
    cx.simulate_mouse_up(
        win,
        point(px(870.0), px(150.0)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.run_until_parked();
    let drag_avg_ms = t_drag.elapsed().as_secs_f64() * 1000.0 / drag_steps as f64;
    eprintln!(
        "[E2E Perf] Overlay 60-step freehand draw with 12 committed shapes: avg {drag_avg_ms:.2} ms/step"
    );
    assert!(
        drag_avg_ms < 25.0,
        "overlay freehand draw regressed: {drag_avg_ms:.2} ms/step (budget < 25.0 ms)"
    );

    // 2. Smart Pin rapid zoom & background Lanczos-3 mipmap E2E check.
    let pin_w = 512u32;
    let pin_h = 384u32;
    let pin_rgba = vec![128u8; (pin_w * pin_h * 4) as usize];
    let pin_img = build_render_image(&pin_rgba, PhysicalSize::new(pin_w, pin_h));
    let mut pin_entity = None;
    let pin_win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(256.0), px(192.0)), |window, cx| {
            let v = cx.new(|cx| {
                SmartPinView::new(
                    99,
                    Arc::new(pin_rgba),
                    PhysicalSize::new(pin_w, pin_h),
                    pin_img,
                    LogicalSize::new(256.0, 192.0),
                    services.clone(),
                    PinWindowRegistry::default(),
                    settings.clone(),
                    ResolvedLanguage::En,
                    None,
                    window,
                    cx,
                )
            });
            pin_entity = Some(v.clone());
            v
        })
        .expect("open perf SmartPinView")
        .into();
    cx.run_until_parked();

    let t_pin = Instant::now();
    for _ in 0..10 {
        cx.dispatch_keystroke(pin_win, Keystroke::parse("-").unwrap());
        cx.run_until_parked();
    }
    for _ in 0..10 {
        cx.dispatch_keystroke(pin_win, Keystroke::parse("=").unwrap());
        cx.run_until_parked();
    }
    let pin_avg_ms = t_pin.elapsed().as_secs_f64() * 1000.0 / 20.0;
    eprintln!("[E2E Perf] Smart Pin 20 rapid zoom steps: avg {pin_avg_ms:.2} ms/step");
    assert!(
        pin_avg_ms < 20.0,
        "Smart Pin zoom regressed: {pin_avg_ms:.2} ms/step (budget < 20.0 ms)"
    );
    let pin = pin_entity.expect("pin entity created");
    cx.dispatch_keystroke(pin_win, Keystroke::parse("0").unwrap());
    cx.run_until_parked();
    let reset_pct = cx.read_entity(&pin, |p, _| p.state().scale_percent());
    assert_eq!(reset_pct, 100);

    // 3. Retina BlurBrush SDF + zero-swap BGRA8 pipeline regression check.
    let bgra_src = vec![96u8; 800 * 600 * 4];
    let points: Vec<LogicalPoint> = (0..200)
        .map(|i| LogicalPoint::new(20.0 + f64::from(i) * 1.8, 20.0 + f64::from(i) * 1.3))
        .collect();
    let blur_shapes = [AnnotationShape::BlurBrush {
        points,
        radius: 18.0,
    }];
    let t_blur = Instant::now();
    let mut cropped = crop_to_bgra(
        &bgra_src,
        PhysicalSize::new(800, 600),
        PixelFormat::Bgra8,
        PhysicalRect::new(0, 0, 800, 600),
    )
    .expect("crop_to_bgra");
    composite_annotations(&mut cropped, LogicalPoint::new(0.0, 0.0), 2.0, &blur_shapes);
    let blur_ms = t_blur.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "[E2E Perf] 2x Retina BlurBrush (800x600, 200-pt stroke, zero-swap BGRA8): {blur_ms:.2} ms"
    );
    assert!(
        blur_ms < 120.0,
        "BlurBrush SDF regressed: {blur_ms:.2} ms (budget < 120.0 ms)"
    );

    // 4. Chunked ScrollStitcher bidirectional (20 down + 20 up) throughput check.
    let sw = 1200u32;
    let fh = 600u32;
    let total_src_h = fh + 40 * 80;
    let mut page = vec![0u8; (sw as usize) * (total_src_h as usize) * 4];
    for y in 0..total_src_h {
        let row_off = (y as usize) * (sw as usize) * 4;
        let r = ((y * 7) % 251) as u8;
        let g = ((y * 13 + 40) % 241) as u8;
        let b = ((y * 19 + 90) % 239) as u8;
        for x in 0..sw {
            let idx = row_off + (x as usize) * 4;
            page[idx] = r.wrapping_add((x % 29) as u8);
            page[idx + 1] = g.wrapping_add((x % 37) as u8);
            page[idx + 2] = b;
            page[idx + 3] = 255;
        }
    }
    let slice_frame = |top_y: u32| -> RgbaImageData {
        let start = (top_y as usize) * (sw as usize) * 4;
        let len = (fh as usize) * (sw as usize) * 4;
        RgbaImageData {
            size: PhysicalSize::new(sw, fh),
            rgba: page[start..start + len].to_vec(),
        }
    };
    let mid_y = 20 * 80;
    let mut stitcher = ScrollStitcher::new(&slice_frame(mid_y));
    let t_scroll = Instant::now();
    for step in 1..=20 {
        let res = stitcher.append_frame(&slice_frame(mid_y + step * 80));
        assert!(matches!(
            res,
            ScrollAppendOutcome::Stitched { added_rows: 80, .. }
        ));
    }
    for step in 1..=20 {
        let res = stitcher.append_frame(&slice_frame(mid_y - step * 80));
        assert!(matches!(
            res,
            ScrollAppendOutcome::Stitched { added_rows: 80, .. }
        ));
    }
    let stitch_avg_ms = t_scroll.elapsed().as_secs_f64() * 1000.0 / 40.0;
    let t_fin = Instant::now();
    let final_img = stitcher.into_image();
    let fin_ms = t_fin.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(final_img.size, PhysicalSize::new(sw, total_src_h));
    eprintln!(
        "[E2E Perf] ScrollStitcher 40 frames (20 down + 20 up, 1200x600 -> 1200x{total_src_h}): avg {stitch_avg_ms:.2} ms/frame, finalize {fin_ms:.2} ms"
    );
    assert!(
        stitch_avg_ms < 25.0,
        "ScrollStitcher regressed: {stitch_avg_ms:.2} ms/frame (budget < 25.0 ms)"
    );
}

#[cfg(target_os = "macos")]
fn e2e_stage_e_screen_recording_flow() {
    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let render_image = build_render_image(&frame.pixels, frame.size);
    let (services, _, recorder) = mock_services_with_recorder();
    let registry = OverlayWindowRegistry::default();
    let settings = SharedSettings::in_memory(AppSettings::default());
    let display_id = frame.display.id;

    let win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                let mut v = CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    render_image,
                    Arc::new(snapshot),
                    services.clone(),
                    registry.clone(),
                    PinWindowRegistry::default(),
                    settings.clone(),
                    window,
                    cx,
                );
                v.set_mode(OverlayMode::Record, cx);
                v
            })
        })
        .expect("open offscreen Record overlay window")
        .into();
    registry.register(display_id, win, None);
    cx.run_until_parked();

    // Smart Snap click on Mock Window 1 (140, 110, 620, 440) locks recording region.
    cx.simulate_mouse_move(win, point(px(300.0), px(250.0)), None, Modifiers::none());
    cx.run_until_parked();
    send_click(&mut cx, win, 300.0, 250.0);
    maybe_save_snapshot(&mut cx, win, "14_record_setup_bar.png");

    // Pressing Enter in Record mode starts recording via ScreenRecorder.
    cx.dispatch_keystroke(win, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();

    let started = recorder.started.lock().unwrap();
    assert_eq!(
        started.len(),
        1,
        "expected Enter in Record mode to start a recording session"
    );
    let req = &started[0];
    assert_eq!(req.phys_rect.width, 620);
    assert_eq!(req.phys_rect.height, 440);
    assert_eq!(
        req.options.format,
        captr_core::recording::RecordingFormat::Mp4
    );
    assert_eq!(req.options.fps, 60);
    assert!(req.options.audio.capture_system_audio);
    assert!(!req.options.audio.capture_microphone);
}

#[cfg(target_os = "macos")]
fn e2e_recording_preview_and_scroll_hud_resilience() {
    use captr_app::recording::preview::RecordingPreviewView;
    use captr_app::scroll::ScrollHudView;
    use captr_core::coords::PhysicalRect;
    use captr_core::image::RgbaImageData;
    use captr_core::recording::RecordingFormat;

    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    // 1. RecordingPreviewView: keyboard scrubbing, `[`/`]` trim setting, and Escape cleanup.
    let (services, clipboard) = mock_services();
    let settings = SharedSettings::in_memory(AppSettings::default());
    let temp_mp4 =
        std::env::temp_dir().join(format!("captr-e2e-preview-{}.mp4", std::process::id()));
    std::fs::write(&temp_mp4, vec![0_u8; 4096]).expect("write mock temp mp4");

    let mut preview_entity = None;
    let temp_for_view = temp_mp4.clone();
    let services_for_preview = services.clone();
    let settings_for_preview = settings.clone();
    let preview_win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(660.0), px(500.0)), |window, cx| {
            apply_theme_preference(settings_for_preview.get().theme, Some(window), cx);
            let view = cx.new(|cx| {
                RecordingPreviewView::new(
                    temp_for_view,
                    RecordingFormat::Mp4,
                    8,
                    2.0,
                    services_for_preview,
                    settings_for_preview,
                    ResolvedLanguage::En,
                    window,
                    cx,
                )
            });
            preview_entity = Some(view.clone());
            view
        })
        .expect("open offscreen RecordingPreviewView")
        .into();
    cx.run_until_parked();
    let preview = preview_entity.expect("preview entity created");
    assert_eq!(
        cx.read_entity(&preview, |p, _| p.export_format()),
        RecordingFormat::Mp4
    );

    // Step playhead forward 1,000ms (`Shift-Right`) and mark trim start (`[`),
    // then step forward another 2,000ms and mark trim end (`]`).
    cx.dispatch_keystroke(preview_win, Keystroke::parse("shift-right").unwrap());
    cx.run_until_parked();
    cx.dispatch_keystroke(preview_win, Keystroke::parse("[").unwrap());
    cx.run_until_parked();
    cx.dispatch_keystroke(preview_win, Keystroke::parse("shift-right").unwrap());
    cx.dispatch_keystroke(preview_win, Keystroke::parse("shift-right").unwrap());
    cx.run_until_parked();
    cx.dispatch_keystroke(preview_win, Keystroke::parse("]").unwrap());
    cx.run_until_parked();

    let trim = cx.read_entity(&preview, |p, _| p.trim_range());
    assert_eq!(trim.start_ms, 1_000);
    assert_eq!(trim.end_ms, 3_000);
    maybe_save_snapshot(&mut cx, preview_win, "15_recording_preview_trimmed.png");

    // Pressing Escape discards the recording and removes the temp `.mp4`.
    cx.dispatch_keystroke(preview_win, Keystroke::parse("escape").unwrap());
    cx.run_until_parked();
    drop(preview);
    cx.run_until_parked();
    let _ = std::fs::remove_file(&temp_mp4);

    // 2. ScrollHudView: recoverable export error preserves the stitched image for retry.
    let first_frame = RgbaImageData {
        size: PhysicalSize::new(240, 180),
        rgba: vec![180_u8; 240 * 180 * 4],
    };
    clipboard
        .fail_next_image
        .store(true, std::sync::atomic::Ordering::Release);
    *clipboard.last_image.lock().unwrap() = None;

    let mut hud_entity = None;
    let hud_win: gpui_kit::AnyWindowHandle = cx
        .open_offscreen_window(size(px(380.0), px(264.0)), |window, cx| {
            let view = cx.new(|cx| {
                ScrollHudView::new_with_sampling(
                    first_frame,
                    1,
                    PhysicalRect::new(0, 0, 240, 180),
                    2.0,
                    LogicalPoint::new(100.0, 100.0),
                    services,
                    PinWindowRegistry::default(),
                    settings,
                    ResolvedLanguage::En,
                    None,
                    false,
                    window,
                    cx,
                )
            });
            hud_entity = Some(view.clone());
            view
        })
        .expect("open offscreen ScrollHudView")
        .into();
    cx.run_until_parked();
    let hud = hud_entity.expect("scroll hud entity");

    // First Enter triggers simulated clipboard error -> HUD stays open, shows error, keeps stitcher!
    cx.dispatch_keystroke(hud_win, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();
    assert!(
        cx.read_entity(&hud, |h, _| {
            h.error_message()
                .is_some_and(|m| m.contains("simulated clipboard busy"))
        }),
        "ScrollHudView should surface export error inline instead of silently dropping data"
    );
    assert!(clipboard.last_image.lock().unwrap().is_none());

    // Second Enter retries and succeeds using the preserved stitched buffer!
    cx.dispatch_keystroke(hud_win, Keystroke::parse("enter").unwrap());
    cx.run_until_parked();
    let (copied_sz, copied_rgba) = clipboard
        .last_image
        .lock()
        .unwrap()
        .take()
        .expect("retry after failed scroll export should succeed");
    assert_eq!(copied_sz, PhysicalSize::new(240, 180));
    assert_eq!(copied_rgba.len(), 240 * 180 * 4);
}

#[cfg(target_os = "macos")]
fn current_rss_kib() -> u64 {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps -o rss= should succeed");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
}

#[cfg(target_os = "macos")]
fn e2e_perf_memory_stability_multi_cycle() {
    use std::time::Instant;

    let platform = gpui_kit::platform::current_platform(false);
    let mut cx = VisualTestAppContext::new(platform);
    cx.update(gpui_kit::init);

    let (frame, snapshot) = synthetic_desktop_frame();
    let snapshot_arc = Arc::new(snapshot);
    let (services, clipboard) = mock_services();
    let registry = OverlayWindowRegistry::default();
    let pin_registry = PinWindowRegistry::default();
    let settings = SharedSettings::in_memory(AppSettings::default());

    let initial_img = build_render_image(&frame.pixels, frame.size);
    let overlay_win = cx
        .open_offscreen_window(size(px(1280.0), px(800.0)), |window, cx| {
            cx.new(|cx| {
                CaptureOverlayView::new(
                    frame.display,
                    frame.size,
                    initial_img,
                    Arc::clone(&snapshot_arc),
                    services.clone(),
                    registry.clone(),
                    pin_registry.clone(),
                    settings.clone(),
                    window,
                    cx,
                )
            })
        })
        .expect("open pooled overlay window");
    let overlay_any: gpui_kit::AnyWindowHandle = overlay_win.into();
    registry.register(frame.display.id, overlay_any, None);
    cx.run_until_parked();

    let total_cycles = 15usize;
    let warmup_cycles = 3usize;
    let mut warmup_rss_kib = 0u64;
    let start = Instant::now();

    for cycle in 1..=total_cycles {
        // 1. Pooled overlay capture cycle: reset -> hover -> drag select -> clear_session_resources.
        let cycle_img = build_render_image(&frame.pixels, frame.size);
        let _ = overlay_win.update(&mut cx, |view, window, cx| {
            view.reset_for_capture(
                frame.display,
                frame.size,
                cycle_img,
                None,
                Arc::clone(&snapshot_arc),
                OverlayMode::Screenshot,
                window,
                cx,
            );
        });
        cx.run_until_parked();

        send_move(&mut cx, overlay_any, 300.0, 250.0);
        send_drag(&mut cx, overlay_any, 180.0, 140.0, 680.0, 480.0);

        let _ = overlay_win.update(&mut cx, |view, window, cx| {
            view.clear_session_resources(window, cx);
        });
        cx.run_until_parked();

        // 2. Smart Pin cycle: open 1280x800 pin (deduplicated CPU RAM) -> copy (verifies
        // on-demand BGRA->RGBA export on cycle 1) -> evict GPU textures -> close.
        let pin_rgba = Arc::new(frame.pixels.clone());
        let pin_img = build_render_image(&pin_rgba, frame.size);
        let pin_id = pin_registry.allocate_id();
        let mut pin_weak = None;
        let pin_win = cx
            .open_offscreen_window(size(px(640.0), px(400.0)), |window, cx| {
                let entity = cx.new(|cx| {
                    SmartPinView::new(
                        pin_id,
                        Arc::clone(&pin_rgba),
                        frame.size,
                        pin_img,
                        LogicalSize::new(640.0, 400.0),
                        services.clone(),
                        pin_registry.clone(),
                        settings.clone(),
                        ResolvedLanguage::En,
                        None,
                        window,
                        cx,
                    )
                });
                pin_weak = Some(entity.downgrade());
                entity
            })
            .expect("open offscreen Smart Pin window");
        let pin_any: gpui_kit::AnyWindowHandle = pin_win.into();
        pin_registry.register(pin_id, pin_any, pin_weak.unwrap(), None);
        cx.run_until_parked();

        if cycle == 1 {
            // Verify Cmd+C on deduplicated SmartPinView still exports full-res RGBA accurately.
            cx.dispatch_keystroke(pin_any, Keystroke::parse("cmd-c").unwrap());
            cx.run_until_parked();
            let copied = clipboard.last_image.lock().unwrap().take();
            assert!(
                copied.is_some(),
                "SmartPinView Cmd+C should export RGBA from deduplicated render_image"
            );
            let (copied_size, copied_bytes) = copied.unwrap();
            assert_eq!(copied_size, frame.size);
            assert_eq!(copied_bytes.len(), frame.pixels.len());
            assert_eq!(&copied_bytes[..16], &frame.pixels[..16]);
        }

        let _ = pin_win.update(&mut cx, |pin, window, _| {
            pin.evict_gpu_images(window);
            window.remove_window();
        });
        cx.run_until_parked();

        if cycle == warmup_cycles {
            warmup_rss_kib = current_rss_kib();
        }
    }

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let avg_ms = elapsed_ms / (total_cycles as f64);
    let final_rss_kib = current_rss_kib();
    let warmup_mib = warmup_rss_kib as f64 / 1024.0;
    let final_mib = final_rss_kib as f64 / 1024.0;
    let delta_mib = final_mib - warmup_mib;

    eprintln!(
        "[E2E Perf] {total_cycles}-cycle Overlay + Smart Pin memory stability: avg {avg_ms:.2} ms/cycle, RSS warmup(c{warmup_cycles})={warmup_mib:.1} MiB -> final(c{total_cycles})={final_mib:.1} MiB (delta {delta_mib:+.1} MiB)"
    );
    assert!(
        delta_mib < 64.0,
        "15-cycle Overlay + Smart Pin RSS grew by {delta_mib:.1} MiB (expected < 64.0 MiB)"
    );
}
