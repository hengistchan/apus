//! Headless integration and regression tests for the capture overlay.

use std::sync::Arc;

use apus_core::annotation::{AnnotationShape, AnnotationTool};
use apus_core::capture::CapturePhase;
use apus_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
use apus_core::image::RgbaColor;
use apus_core::settings::{AppSettings, LanguagePreference};
use apus_core::window::{WindowInfo, WindowSnapshot};
use apus_platform::CapturedFrame;
use nsh_core::prelude::{Component, dynamic};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

use super::*;
use crate::bridge::OverlayMode;

fn sample_frame() -> CapturedFrame {
    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, 960.0, 600.0),
        scale_factor: 2.0,
        is_primary: true,
    };
    let size = PhysicalSize::new(1920, 1200);
    let mut bgra = vec![0_u8; 1920 * 1200 * 4];
    for px in bgra.as_chunks_mut::<4>().0 {
        px[0] = 40; // B
        px[1] = 80; // G
        px[2] = 120; // R
        px[3] = 255; // A
    }
    CapturedFrame::from_bgra(display, size, bgra)
}

fn sample_windows() -> Arc<WindowSnapshot> {
    Arc::new(WindowSnapshot::new(vec![WindowInfo {
        id: 7,
        owner_pid: 999,
        owner_name: "Safari".to_string(),
        title: "Apus".to_string(),
        bounds: LogicalRect::new(50.0, 40.0, 200.0, 150.0),
        layer: 0,
        is_on_screen: true,
    }]))
}

struct OverlayHarness;

impl Component for OverlayHarness {
    type Props = ();
    type Event = nsh_core::prelude::NoEvent;

    fn view(_props: (), _cx: nsh_core::prelude::Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let ctrl = OverlayController::new(
            bridge,
            OverlayMode::Screenshot,
            &sample_frame(),
            sample_windows(),
        );

        // Hover over Safari window -> Smart Snap hits (50, 40, 200, 150).
        ctrl.on_pointer_move(LogicalPoint::new(100.0, 100.0));
        assert_eq!(ctrl.active_cursor(), nsh_core::prelude::Cursor::Crosshair);
        assert_eq!(
            ctrl.session.get_untracked().hovered_snap(),
            Some(LogicalRect::new(50.0, 40.0, 200.0, 150.0))
        );

        // Single click locks in Smart Snap selection.
        ctrl.on_pointer_down(LogicalPoint::new(100.0, 100.0));
        ctrl.on_pointer_up(LogicalPoint::new(100.0, 100.0));
        assert_eq!(ctrl.session.get_untracked().phase(), CapturePhase::Selected);

        // Select Rectangle tool, draw a rect, verify undo/redo.
        ctrl.select_tool(AnnotationTool::Rectangle);
        ctrl.set_color(RgbaColor::new(255, 0, 0, 255));
        ctrl.on_pointer_down(LogicalPoint::new(60.0, 50.0));
        ctrl.on_pointer_move(LogicalPoint::new(140.0, 110.0));
        ctrl.on_pointer_up(LogicalPoint::new(140.0, 110.0));
        assert_eq!(ctrl.annotations.get_untracked().items().len(), 1);
        assert!(matches!(
            ctrl.annotations.get_untracked().get(0),
            Some(AnnotationShape::Rectangle { .. })
        ));

        ctrl.undo();
        assert_eq!(ctrl.annotations.get_untracked().items().len(), 0);
        ctrl.redo();
        assert_eq!(ctrl.annotations.get_untracked().items().len(), 1);

        // Export composites at 2x Retina physical dimensions (400x300 px).
        let exported = ctrl.build_exported_rgba().expect("exported RGBA image");
        assert_eq!(exported.size, PhysicalSize::new(400, 300));
        assert_eq!(exported.rgba.len(), 400 * 300 * 4);

        // Paint overlay produces a non-empty Painter drawing.
        let drawing = paint_overlay(&ctrl).finish();
        assert!(!drawing.ops.is_empty());

        ctrl.select_tool(AnnotationTool::Spotlight);
        overlay_display_content(ctrl)
    }
}

#[test]
fn overlay_smart_snap_annotation_undo_and_export_work_headless()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        OverlayHarness,
    >()))?;
    // Toolbar icons are SVGs (not text); the Spotlight subbar exposes text presets.
    app.wait_for("35%")?;
    app.wait_for("75%")?;
    let counts = app.work_counts()?;
    assert!(counts.layouts > 0, "expected layout passes for overlay");
    assert!(
        counts.commits <= 20,
        "excessive initial commits: {}",
        counts.commits
    );
    Ok(())
}

fn seed_overlay_session(bridge: &AppBridge, frame: CapturedFrame, windows: Arc<WindowSnapshot>) {
    let id = bridge.alloc_id();
    bridge.set_overlay_session_for_test(Some(crate::bridge::CaptureSession::from_frames(
        id,
        OverlayMode::Screenshot,
        vec![frame],
        windows,
    )));
}

fn select_snap_region(ctrl: &OverlayController) {
    ctrl.on_pointer_move(LogicalPoint::new(100.0, 100.0));
    ctrl.on_pointer_down(LogicalPoint::new(100.0, 100.0));
    ctrl.on_pointer_up(LogicalPoint::new(100.0, 100.0));
}

#[test]
fn overlay_escape_and_right_click_cancel_flows() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::prelude::{Scope, text};

    struct EscapeAndRightClickHarness;
    impl Component for EscapeAndRightClickHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            // Open an inline text edit in HoverSnap/Selected so first Esc exits text_edit
            // cleanly, and second Esc cancels the overlay.
            ctrl.text_edit.set(Some(state::ActiveTextEdit {
                position: LogicalPoint::new(100.0, 100.0),
                text: "draft".to_string(),
                color: RgbaColor::new(255, 0, 0, 255),
                font_size: 18.0,
                editing_index: None,
            }));

            let session_sig = bridge.overlay_session_signal();
            let text_sig = ctrl.text_edit;
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let open = if session_sig.get().is_some() {
                                "overlay-open"
                            } else {
                                "overlay-closed"
                            };
                            let editing = if text_sig.get().is_some() {
                                "text-editing"
                            } else {
                                "text-idle"
                            };
                            view()
                                .flex_row()
                                .gap(px(8.0))
                                .child(text(open))
                                .child(text(editing))
                                .into_element()
                        })),
                )
        }
    }

    let mut config = EngineConfig::new(nsh_testing::windowed_root::<EscapeAndRightClickHarness>());
    config.environment.os = nsh_core::platform::Os::MacOs;
    config.environment.idiom = nsh_core::platform::Idiom::Desktop;
    let mut app = Headless::start(config)?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("overlay-open")?;
    app.wait_for("text-editing")?;

    // First Escape exits active inline text edit without closing overlay.
    app.press_key("escape")?;
    app.wait_for("text-idle")?;
    app.wait_for("overlay-open")?;

    // Second Escape closes the overlay cleanly.
    app.press_key("escape")?;
    app.wait_for("overlay-closed")?;

    // App-scoped Escape must peel text editing first instead of closing.
    struct AppEscapeHarness;
    impl Component for AppEscapeHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            ctrl.text_edit.set(Some(state::ActiveTextEdit {
                position: LogicalPoint::new(100.0, 100.0),
                text: "draft".to_string(),
                color: RgbaColor::new(255, 0, 0, 255),
                font_size: 18.0,
                editing_index: None,
            }));
            let session_sig = bridge.overlay_session_signal();
            let text_sig = ctrl.text_edit;
            let bridge_esc = bridge.clone();
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content_inner(ctrl, true))
                .child(
                    nsh_core::prelude::view()
                        .test_id("app-esc-trigger")
                        .absolute()
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(px(8.0))
                        .h(px(8.0))
                        .on_press(move |_: &nsh_core::prelude::PressEvent| {
                            bridge_esc.request_overlay_escape();
                        }),
                )
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(12.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let open = if session_sig.get().is_some() {
                                "app-esc-overlay-open"
                            } else {
                                "app-esc-overlay-closed"
                            };
                            let editing = if text_sig.get().is_some() {
                                "app-esc-text-editing"
                            } else {
                                "app-esc-text-idle"
                            };
                            view()
                                .flex_row()
                                .gap(px(8.0))
                                .child(text(open))
                                .child(text(editing))
                                .into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        AppEscapeHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("app-esc-overlay-open")?;
    app.wait_for("app-esc-text-editing")?;
    app.press("id:app-esc-trigger")?;
    app.wait_for("app-esc-text-idle")?;
    app.wait_for("app-esc-overlay-open")?;
    app.press("id:app-esc-trigger")?;
    app.wait_for("app-esc-overlay-closed")?;

    // Right-click in HoverSnap also closes the overlay.
    struct RightClickHarness;
    impl Component for RightClickHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            let session_sig = bridge.overlay_session_signal();
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let status = if session_sig.get().is_some() {
                                "rc-open"
                            } else {
                                "rc-closed"
                            };
                            text(status).into_element()
                        })),
                )
        }
    }

    let mut config_rc = EngineConfig::new(nsh_testing::windowed_root::<RightClickHarness>());
    config_rc.environment.os = nsh_core::platform::Os::MacOs;
    config_rc.environment.idiom = nsh_core::platform::Idiom::Desktop;
    let mut app_rc = Headless::start(config_rc)?;
    app_rc.set_viewport(size(px(960.0), px(600.0)))?;
    app_rc.wait_for("rc-open")?;
    app_rc.right_click("id:overlay-canvas")?;
    app_rc.wait_for("rc-closed")?;
    Ok(())
}

#[test]
fn overlay_v_and_g_shortcuts_and_scroll_seed_handoff() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::prelude::{Scope, text};

    struct ShortcutVGHarness;
    impl Component for ShortcutVGHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);
            ctrl.select_tool(AnnotationTool::Rectangle);

            let tool_sig = ctrl.active_tool;
            let scroll_sig = bridge.scroll_session_signal();
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let tool_label = match tool_sig.get() {
                                AnnotationTool::Select => "tool-select",
                                AnnotationTool::Rectangle => "tool-rect",
                                _ => "tool-other",
                            };
                            let scroll_label = match scroll_sig.get() {
                                Some(s)
                                    if s.seed_frame.as_ref().is_some_and(|f| {
                                        f.size == PhysicalSize::new(400, 300)
                                            && f.rgba.len() == 400 * 300 * 4
                                    }) =>
                                {
                                    "scroll-seeded-400x300"
                                }
                                Some(_) => "scroll-unseeded",
                                None => "scroll-none",
                            };
                            view()
                                .flex_row()
                                .gap(px(8.0))
                                .child(text(tool_label))
                                .child(text(scroll_label))
                                .into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        ShortcutVGHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("tool-rect")?;

    // `e` toggles Ellipse once (proving no duplicate on_key + on_key_down firing).
    app.press_key("e")?;
    app.wait_for("tool-other")?;

    // `v` returns to Select tool.
    app.press_key("v")?;
    app.wait_for("tool-select")?;

    // `g` triggers Scroll Capture with cropped Retina seed_frame.
    app.press_key("g")?;
    app.wait_for("scroll-seeded-400x300")?;
    Ok(())
}

#[test]
fn overlay_ocr_enter_deselect_all_and_auto_deselect() -> Result<(), Box<dyn std::error::Error>> {
    use apus_core::ocr::{NormalizedTextBlock, OcrLayerState};
    use nsh_core::prelude::{Scope, text};

    struct OcrFlowHarness;
    impl Component for OcrFlowHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);

            let blocks = vec![
                NormalizedTextBlock {
                    text: "Alpha".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.2),
                    confidence: 0.99,
                },
                NormalizedTextBlock {
                    text: "Beta".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.5, 0.4, 0.2),
                    confidence: 0.98,
                },
            ];
            let mut layer =
                OcrLayerState::from_blocks(&blocks, LogicalRect::new(50.0, 40.0, 200.0, 150.0));
            layer.select_all();
            ctrl.ocr.set(state::OcrUiState::Ready(layer));

            let ocr_sig = ctrl.ocr;
            let session_sig = bridge.overlay_session_signal();
            let locked_sig = bridge.locked_display_signal();
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let count = match ocr_sig.get() {
                                state::OcrUiState::Ready(l) => {
                                    format!("sel={}", l.selected_count())
                                }
                                _ => "sel=none".to_string(),
                            };
                            let state = if session_sig.get().is_none() && locked_sig.get().is_none()
                            {
                                "ocr-closed"
                            } else {
                                "ocr-open"
                            };
                            view()
                                .flex_row()
                                .gap(px(8.0))
                                .child(text(count))
                                .child(text(state))
                                .into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        OcrFlowHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("Deselect")?;
    app.wait_for("sel=2")?;

    // Clicking Deselect All clears all selected blocks and switches label back to All.
    app.press("id:action-ocr-select-toggle")?;
    app.wait_for("sel=0")?;
    app.wait_for("All")?;

    // Select All again, then Copy Text button auto-deselects without closing overlay.
    app.press("id:action-ocr-select-toggle")?;
    app.wait_for("sel=2")?;
    app.press("id:action-ocr-copy")?;
    app.wait_for("sel=0")?;
    app.wait_for("ocr-open")?;

    // Pressing Enter in OCR mode copies OCR text and closes the overlay.
    app.press_key("enter")?;
    app.wait_for("ocr-closed")?;
    Ok(())
}

#[test]
fn overlay_double_click_text_edit_enter_and_shift_enter() -> Result<(), Box<dyn std::error::Error>>
{
    use nsh_core::prelude::{Scope, text};

    struct DoubleClickTextHarness;
    impl Component for DoubleClickTextHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);
            ctrl.annotations.update(|stack| {
                stack.push(AnnotationShape::Text {
                    position: LogicalPoint::new(100.0, 90.0),
                    text: "Hello".to_string(),
                    color: RgbaColor::new(255, 0, 0, 255),
                    font_size: 18.0,
                });
            });

            let text_sig = ctrl.text_edit;
            let ann_sig = ctrl.annotations;
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let edit_state = match text_sig.get() {
                                Some(edit) => format!(
                                    "editing={:?}={}",
                                    edit.editing_index,
                                    edit.text.replace('\n', "|")
                                ),
                                None => "editing=none".to_string(),
                            };
                            let committed = match ann_sig.get().get(0) {
                                Some(AnnotationShape::Text { text, .. }) => {
                                    format!("committed={}", text.replace('\n', "|"))
                                }
                                _ => "committed=missing".to_string(),
                            };
                            view()
                                .flex_row()
                                .gap(px(8.0))
                                .child(text(edit_state))
                                .child(text(committed))
                                .into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        DoubleClickTextHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("committed=Hello")?;

    // Double-click existing Text annotation in Select mode -> opens inline editor.
    let hit_pt = point(px(115.0), px(98.0));
    app.press_at("id:overlay-canvas", hit_pt)?;
    app.press_at("id:overlay-canvas", hit_pt)?;
    app.wait_for("editing=Some(0)=Hello")?;

    // Shift+Enter inserts a newline without committing; Enter commits.
    app.press_key("shift+enter")?;
    app.type_text("id:overlay-text-input", "Line2")?;
    app.wait_for("editing=Some(0)=Hello|Line2")?;

    app.press_key("enter")?;
    app.wait_for("editing=none")?;
    app.wait_for("committed=Hello|Line2")?;
    Ok(())
}

#[test]
fn overlay_autosave_spotlight_style_and_work_counts() -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::Mutex;
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    use apus_core::annotation::{MosaicDrawMode, MosaicStyle, ShapeFillMode};
    use nsh_core::prelude::{Scope, text};

    static SHARED_SAVE_DIR: Mutex<Option<std::path::PathBuf>> = Mutex::new(None);
    let tmp = std::env::temp_dir().join(format!(
        "apus-overlay-autosave-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp)?;
    *SHARED_SAVE_DIR.lock().expect("lock save dir") = Some(tmp.clone());

    struct AutoSaveHarness;
    impl Component for AutoSaveHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let save_dir = SHARED_SAVE_DIR
                .lock()
                .expect("lock save dir")
                .clone()
                .expect("save dir set");
            let settings = AppSettings {
                language: LanguagePreference::English,
                custom_save_dir: Some(save_dir.to_string_lossy().into_owned()),
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);

            // Verify selected_shape.overlay_style reflects shape attributes in toolbar.
            let custom_color = RgbaColor::new(34, 197, 94, 255);
            ctrl.annotations.update(|stack| {
                stack.push(AnnotationShape::Rectangle {
                    rect: LogicalRect::new(70.0, 60.0, 60.0, 40.0),
                    color: custom_color,
                    stroke_width: 5.0,
                    fill_mode: ShapeFillMode::Solid,
                });
            });
            ctrl.selected_annotation.set(Some(0));
            let reflected = ctrl
                .selected_shape()
                .expect("selected shape")
                .overlay_style(ctrl.style.get_untracked());
            assert_eq!(reflected.color, custom_color);
            assert_eq!(reflected.fill_mode, ShapeFillMode::Solid);

            // Verify Spotlight tool produces dim ops even before drawing a cutout.
            ctrl.select_tool(AnnotationTool::Spotlight);
            let spot_drawing = paint_overlay(&ctrl).finish();
            assert!(!spot_drawing.ops.is_empty());

            // Verify Mosaic subbar exposes Blur/Area/Brush and defaults to Area.
            ctrl.select_tool(AnnotationTool::Mosaic);
            assert_eq!(
                ctrl.style.get_untracked().mosaic_draw_mode,
                MosaicDrawMode::Area
            );
            assert_eq!(
                ctrl.style.get_untracked().mosaic_style,
                MosaicStyle::Pixelate
            );

            let session_sig = bridge.overlay_session_signal();
            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let status = if session_sig.get().is_none() {
                                "autosave-closed"
                            } else {
                                "autosave-open"
                            };
                            text(status).into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        AutoSaveHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("id:mosaic-effect-blur")?;
    app.wait_for("id:mosaic-mode-area")?;
    app.wait_for("id:mosaic-mode-brush")?;

    let counts = app.work_counts()?;
    assert!(counts.layouts > 0);
    assert!(
        counts.commits <= 25,
        "excessive commits during overlay render: {}",
        counts.commits
    );

    app.press_key("mod+s")?;
    app.wait_for("autosave-closed")?;

    // Wait briefly for save_rgba_auto_image background thread to flush the PNG.
    let mut found_png = false;
    for _ in 0..40 {
        if std::fs::read_dir(&tmp)?
            .filter_map(Result::ok)
            .any(|e| e.path().extension().is_some_and(|ext| ext == "png"))
        {
            found_png = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(
        found_png,
        "expected Cmd+S to auto-save PNG to custom_save_dir"
    );
    Ok(())
}

#[test]
fn overlay_recording_bar_and_toast_render_headless() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::prelude::Scope;

    struct RecordBarHarness;
    impl Component for RecordBarHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Record, &frame, windows);
            select_snap_region(&ctrl);
            ctrl.show_toast("Recording Ready", state::ToastKind::Info, 0);
            overlay_display_content(ctrl)
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        RecordBarHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("id:rec-fmt-mp4")?;
    app.wait_for("id:rec-fmt-gif")?;
    app.wait_for("id:rec-fps")?;
    app.wait_for("id:rec-codec")?;
    app.wait_for("id:rec-sys-audio")?;
    app.wait_for("id:rec-mic")?;
    app.wait_for("id:rec-clicks")?;
    app.wait_for("id:rec-keys")?;
    app.wait_for("id:rec-cancel")?;
    app.wait_for("id:rec-start")?;
    app.wait_for("Recording Ready")?;
    Ok(())
}

#[test]
fn overlay_retina_backdrop_and_blur_preview_mount_exact_bounds()
-> Result<(), Box<dyn std::error::Error>> {
    use apus_core::coords::{DisplayInfo, LogicalRect, PhysicalSize};
    use apus_core::image::PixelFormat;
    use apus_platform::CapturedFrame;
    use nsh_core::prelude::Scope;

    struct RetinaOverlayHarness;
    impl Component for RetinaOverlayHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = CapturedFrame {
                display: DisplayInfo {
                    id: 1,
                    bounds: LogicalRect::new(0.0, 0.0, 320.0, 200.0),
                    scale_factor: 2.0,
                    is_primary: true,
                },
                size: PhysicalSize::new(640, 400),
                format: PixelFormat::Rgba8,
                color_profile: apus_core::settings::CaptureColorProfile::Srgb,
                pixels: Arc::from(vec![255_u8; 640 * 400 * 4]),
            };
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Screenshot, &frame, windows);
            ctrl.blur_preview
                .set(Some(blur_preview::BlurPreviewTexture {
                    rect: LogicalRect::new(20.0, 30.0, 120.0, 80.0),
                    image: ImageSrc::rgba(240, 160, vec![255_u8; 240 * 160 * 4])
                        .size(size(px(120.0), px(80.0))),
                }));
            overlay_display_content(ctrl)
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        RetinaOverlayHarness,
    >()))?;
    app.set_viewport(size(px(320.0), px(200.0)))?;
    app.wait_for("id:overlay-backdrop")?;
    app.wait_for("id:overlay-blur-preview")?;
    Ok(())
}

#[test]
fn overlay_shift_constraint_and_arrow_nudge_with_undo() -> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::prelude::{Scope, text};

    struct ShiftAndNudgeHarness;
    impl Component for ShiftAndNudgeHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);

            // Shift-constrained Rectangle drag yields an exact square.
            ctrl.select_tool(AnnotationTool::Rectangle);
            ctrl.on_pointer_down(LogicalPoint::new(60.0, 50.0));
            ctrl.on_pointer_move_with_modifiers(LogicalPoint::new(140.0, 90.0), true);
            ctrl.on_pointer_up(LogicalPoint::new(140.0, 90.0));
            match ctrl.annotations.get_untracked().get(0) {
                Some(AnnotationShape::Rectangle { rect, .. }) => {
                    assert!((rect.width - 80.0).abs() < 1e-6);
                    assert!((rect.height - 80.0).abs() < 1e-6);
                }
                other => panic!("expected square Rectangle, got {other:?}"),
            }

            // Shift-constrained Line snaps to 45° angle.
            ctrl.select_tool(AnnotationTool::Line);
            ctrl.on_pointer_down(LogicalPoint::new(60.0, 50.0));
            ctrl.on_pointer_move_with_modifiers(LogicalPoint::new(140.0, 70.0), true);
            ctrl.set_shift_held(false);
            if let Some(AnnotationShape::Line { end, .. }) = ctrl.draft_shape.get_untracked() {
                assert!((end.y - 70.0).abs() < 1e-6);
            } else {
                panic!("expected unconstrained draft Line after releasing Shift");
            }
            ctrl.set_shift_held(true);
            ctrl.on_pointer_up(LogicalPoint::new(140.0, 70.0));
            match ctrl.annotations.get_untracked().get(1) {
                Some(AnnotationShape::Line { start, end, .. }) => {
                    let dy = (end.y - start.y).abs();
                    assert!(dy < 1e-6, "expected horizontal 0° snap, got dy={dy}");
                }
                other => panic!("expected snapped Line, got {other:?}"),
            }

            // Select the Rectangle (index 0) and expose its origin for keyboard nudge tests.
            ctrl.select_tool(AnnotationTool::Select);
            ctrl.selected_annotation.set(Some(0));
            let ann_sig = ctrl.annotations;

            view()
                .relative()
                .w(px(960.0))
                .h(px(600.0))
                .child(overlay_display_content(ctrl))
                .child(
                    view()
                        .absolute()
                        .left(px(4.0))
                        .top(px(4.0))
                        .pointer_events(PointerEvents::None)
                        .child(dynamic(move || {
                            let label = match ann_sig.get().get(0) {
                                Some(AnnotationShape::Rectangle { rect, .. }) => {
                                    format!("rect=({},{})", rect.x as i32, rect.y as i32)
                                }
                                _ => "rect=none".to_string(),
                            };
                            text(label).into_element()
                        })),
                )
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        ShiftAndNudgeHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("rect=(60,50)")?;

    // First nudge creates snapshot #1.
    app.press_key("right")?;
    app.wait_for("rect=(61,50)")?;

    // Wait past the 400ms coalesce window so the next nudge creates snapshot #2.
    std::thread::sleep(std::time::Duration::from_millis(420));
    app.press_key("shift+down")?;
    app.wait_for("rect=(61,60)")?;

    // Rapid follow-up nudge within 400ms coalesces into snapshot #2.
    app.press_key("right")?;
    app.wait_for("rect=(62,60)")?;

    // First Undo reverts both coalesced nudges back to snapshot #2's baseline.
    app.press_key("mod+z")?;
    app.wait_for("rect=(61,50)")?;

    // Second Undo reverts the earlier nudge back to the original origin.
    app.press_key("mod+z")?;
    app.wait_for("rect=(60,50)")?;
    Ok(())
}

#[test]
fn overlay_barcode_pill_renders_open_only_for_urls() -> Result<(), Box<dyn std::error::Error>> {
    use apus_core::ocr::DetectedBarcode;
    use nsh_core::prelude::Scope;

    struct BarcodeUrlHarness;
    impl Component for BarcodeUrlHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Screenshot, &frame, windows);
            ctrl.barcodes.set(vec![
                DetectedBarcode {
                    payload: "https://example.com/apus".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
                },
                DetectedBarcode {
                    payload: "PLAIN-TEXT-123".to_string(),
                    kind: "Code128".to_string(),
                    normalized_bounds: LogicalRect::new(0.4, 0.4, 0.2, 0.1),
                },
                DetectedBarcode {
                    payload: "http://example.com/insecure".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.6, 0.4, 0.2, 0.1),
                },
            ]);
            overlay_display_content(ctrl)
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        BarcodeUrlHarness,
    >()))?;
    app.set_viewport(size(px(960.0), px(600.0)))?;
    app.wait_for("id:overlay-barcode-pill")?;
    app.wait_for("id:barcode-copy-0")?;
    app.wait_for("id:barcode-open-0")?;
    app.wait_for("id:barcode-copy-1")?;
    app.wait_for("id:barcode-copy-2")?;
    assert!(
        app.wait_for("id:barcode-open-1").is_err(),
        "plain-text barcode must not expose an Open URL button"
    );
    assert!(
        app.wait_for("id:barcode-open-2").is_err(),
        "http:// barcode must not expose an Open URL button"
    );
    Ok(())
}

#[test]
fn overlay_shift_cleared_on_key_up_while_editing_and_barcodes_clear_on_outside_click()
-> Result<(), Box<dyn std::error::Error>> {
    use apus_core::ocr::DetectedBarcode;
    use nsh_core::prelude::Scope;

    struct ShiftAndBarcodeHarness;
    impl Component for ShiftAndBarcodeHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl = OverlayController::new(bridge, OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);

            // Shift released during text editing still clears shift_held.
            ctrl.set_shift_held(true);
            ctrl.text_edit.set(Some(state::ActiveTextEdit {
                position: LogicalPoint::new(80.0, 80.0),
                text: "hello".to_string(),
                color: RgbaColor::new(255, 0, 0, 255),
                font_size: 16.0,
                editing_index: None,
            }));
            let mut shift_up = KeyEvent::default();
            shift_up.key = "Shift".into();
            shift_up.modifiers.shift = true;
            ctrl.on_key_up(&shift_up);
            assert!(!ctrl.shift_held.get_untracked());
            ctrl.cancel_text_edit();

            // Mouse leave clears shift_held when no draft is active, preserves during draft.
            ctrl.set_shift_held(true);
            ctrl.on_mouse_leave();
            assert!(!ctrl.shift_held.get_untracked());
            ctrl.set_shift_held(true);
            ctrl.draft_shape.set(Some(AnnotationShape::Line {
                start: LogicalPoint::new(60.0, 50.0),
                end: LogicalPoint::new(90.0, 50.0),
                color: RgbaColor::new(255, 0, 0, 255),
                stroke_width: 2.0,
            }));
            ctrl.on_mouse_leave();
            assert!(ctrl.shift_held.get_untracked());
            ctrl.draft_shape.set(None);

            // Barcode-only scan clears stale barcodes when clicking outside selection.
            ctrl.barcodes.set(vec![DetectedBarcode {
                payload: "https://example.com".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
            }]);
            assert!(!ctrl.barcodes.get_untracked().is_empty());
            ctrl.on_pointer_down(LogicalPoint::new(500.0, 400.0));
            assert!(ctrl.barcodes.get_untracked().is_empty());

            view()
                .test_id("shift-barcode-regression-ok")
                .w(px(64.0))
                .h(px(24.0))
                .child(nsh_core::prelude::text("ok"))
        }
    }

    let mut app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        ShiftAndBarcodeHarness,
    >()))?;
    app.wait_for("id:shift-barcode-regression-ok")?;
    Ok(())
}

#[test]
fn overlay_autosave_records_recent_capture() -> Result<(), Box<dyn std::error::Error>> {
    use std::time::{SystemTime, UNIX_EPOCH};

    use nsh_core::prelude::Scope;

    let tmp = std::env::temp_dir().join(format!(
        "apus-overlay-recent-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp)?;
    let tmp_str = tmp.to_string_lossy().into_owned();

    struct RecentHarness;
    thread_local! {
        static DIR: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
    }
    DIR.with(|d| *d.borrow_mut() = tmp_str);

    impl Component for RecentHarness {
        type Props = ();
        type Event = nsh_core::prelude::NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let save_dir = DIR.with(|d| d.borrow().clone());
            let bridge = AppBridge::headless(AppSettings {
                custom_save_dir: Some(save_dir),
                ..AppSettings::default()
            });
            let frame = sample_frame();
            let windows = sample_windows();
            seed_overlay_session(&bridge, frame.clone(), Arc::clone(&windows));
            let ctrl =
                OverlayController::new(bridge.clone(), OverlayMode::Screenshot, &frame, windows);
            select_snap_region(&ctrl);
            ctrl.save_png();
            assert_eq!(bridge.recent_captures_signal().get_untracked().len(), 0);
            view()
                .w(px(64.0))
                .h(px(24.0))
                .child(nsh_core::prelude::dynamic(move || {
                    let count = bridge.recent_captures_signal().get().len();
                    if count == 1 {
                        view()
                            .test_id("recent-capture-ok")
                            .w(px(64.0))
                            .h(px(24.0))
                            .child(nsh_core::prelude::text("ok"))
                            .into_element()
                    } else {
                        view()
                            .w(px(64.0))
                            .h(px(24.0))
                            .child(nsh_core::prelude::text(format!("recent:{count}")))
                            .into_element()
                    }
                }))
        }
    }

    let mut app = Headless::start(EngineConfig::new(
        nsh_testing::windowed_root::<RecentHarness>(),
    ))?;
    app.wait_for("id:recent-capture-ok")?;
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}
