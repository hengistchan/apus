//! Per-display capture overlay module (Smart Snap, pixel loupe & color picker,
//! dimension ruler, inline frosted-glass toolbar, vector annotations, OCR, and
//! recording region setup).
//!
//! ## Module Contract
//! - Entrypoint: [`overlay_host`] mounted once inside [`crate::CaptrApp`].
//! - Subscribes to [`AppBridge::overlay_session`] and spawns one borderless
//!   `WindowKind::Overlay` window per captured display (`WindowLevel::AboveDock`,
//!   `Workspaces::All`, `transparent: true`, `shadow: false`, `activate: false`,
//!   `focusable: true`, `WindowPointerEvents::Auto`).
//! - All capture actions (Copy, Save, Pin, Scroll, Record, Cancel) dispatch back
//!   through [`AppBridge`].

pub mod blur_preview;
pub mod canvas;
pub mod icons;
pub mod state;
pub mod text_edit;
pub mod toast;
pub mod toolbar;

use captr_core::coords::LogicalPoint;
use nsh_core::desktop::{WindowKind, WindowPosition};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::keymap::When;
use nsh_core::prelude::{
    AnyElement, Interactive, IntoElement, KeyCapture, KeyEvent, KeyOptions, KeyScope, MouseEvent,
    ParentElement, PointerEvents, ResponderEvent, Styled, TouchClaim, canvas as nsh_canvas,
    dynamic, each, image, on_key, on_key_with, point, px, size, view,
};

use self::canvas::paint_overlay;
use self::state::OverlayController;
use self::text_edit::inline_text_editor;
use self::toast::overlay_toast;
use self::toolbar::overlay_toolbar;
use crate::bridge::AppBridge;

/// Reactive host rendering one borderless NSH `WindowKind::Overlay` per display
/// whenever [`AppBridge::overlay_session`] is active.
pub fn overlay_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.overlay_session;
    let bridge_for_list = bridge.clone();

    view()
        .child(each(
            move || {
                session_sig
                    .get()
                    .map(|session| {
                        (0..session.frames.len())
                            .map(|idx| (session.id, idx))
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default()
            },
            |key| *key,
            move |key_sig, _idx| {
                let (session_id, idx) = key_sig.get_untracked();
                let bridge = bridge_for_list.clone();
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                let Some(frame) = session.frames.get(idx) else {
                    return view().into_element();
                };
                let bounds = frame.display.bounds;
                let primary_idx = session
                    .frames
                    .iter()
                    .position(|f| f.display.is_primary)
                    .unwrap_or(0);
                let is_primary_overlay = idx == primary_idx;
                let attrs = crate::window_presets::interactive_overlay(is_primary_overlay);

                let ctrl = OverlayController::new(
                    bridge.clone(),
                    session.mode,
                    frame,
                    session.windows.clone(),
                );
                let bridge_close = bridge.clone();

                desktop_window()
                    .id(format!("captr-overlay-{session_id}-{}", frame.display.id))
                    .kind(WindowKind::Overlay)
                    .default_position(WindowPosition::At(point(
                        px(bounds.x as f32),
                        px(bounds.y as f32),
                    )))
                    .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_overlay();
                        }
                    })
                    .content(move || {
                        overlay_display_content_inner(ctrl.clone(), is_primary_overlay)
                    })
                    .into_element()
            },
        ))
        .into_element()
}

/// Renders the full-display interactive capture surface (frozen Retina backdrop,
/// high-FPS `Painter` canvas, inline toolbar, inline text editor, and toasts).
///
/// Directly mountable in headless `nsh-testing` tests without requiring a live
/// macOS window server.
pub fn overlay_display_content(ctrl: OverlayController) -> AnyElement {
    overlay_display_content_inner(ctrl, false)
}

fn overlay_display_content_inner(ctrl: OverlayController, focus_on_open: bool) -> AnyElement {
    let logical_w = ctrl.display.bounds.width as f32;
    let logical_h = ctrl.display.bounds.height as f32;

    let win_ref = current_window();
    if focus_on_open {
        // Explicitly take focus on open so macOS hands keyboard focus (including
        // `Esc` before clicking) to the overlay even when triggered from the tray.
        win_ref.focus();
    }

    // Register window/app-scoped keymap shortcuts for reliable Esc / Cmd+S / Cmd+Z.
    let c_esc = ctrl.clone();
    on_key_with(
        "escape",
        KeyOptions {
            scope: if focus_on_open {
                KeyScope::App
            } else {
                KeyScope::Window
            },
            when: When::Always,
            ..KeyOptions::default()
        },
        move |_| c_esc.handle_escape(),
    );
    let c_undo = ctrl.clone();
    on_key("mod+z", move |_| c_undo.undo());
    let c_redo = ctrl.clone();
    on_key("mod+shift+z", move |_| c_redo.redo());
    let c_save = ctrl.clone();
    on_key("mod+s", move |_| {
        if c_save.session.get_untracked().selection().is_some() {
            c_save.save_png();
        }
    });

    // Frozen Retina backdrop image sized to exact display logical bounds.
    let expected_len = usize::try_from(ctrl.pixel_size.width).ok().and_then(|w| {
        usize::try_from(ctrl.pixel_size.height)
            .ok()
            .and_then(|h| w.checked_mul(h)?.checked_mul(4))
    });
    let backdrop_src = if ctrl.pixel_size.width > 0
        && ctrl.pixel_size.height > 0
        && expected_len == Some(ctrl.rgba_backdrop.len())
    {
        ImageSrc::rgba(
            ctrl.pixel_size.width,
            ctrl.pixel_size.height,
            ctrl.rgba_backdrop.clone(),
        )
    } else {
        ImageSrc::rgba(1, 1, vec![0, 0, 0, 0])
    }
    .size(size(px(logical_w), px(logical_h)));

    let ctrl_paint = ctrl.clone();
    let ctrl_cursor = ctrl.clone();
    let ctrl_move = ctrl.clone();
    let ctrl_leave = ctrl.clone();
    let ctrl_grant = ctrl.clone();
    let ctrl_drag = ctrl.clone();
    let ctrl_release = ctrl.clone();
    let ctrl_key = ctrl.clone();
    let blur_preview_sig = ctrl.blur_preview;
    let win_ref_down = win_ref;

    let interactive_canvas = view()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .w(px(logical_w))
        .h(px(logical_h))
        .cursor(move || ctrl_cursor.active_cursor())
        .claim_touches(TouchClaim::on_start())
        .on_mouse_move(move |e: &MouseEvent| {
            ctrl_move.on_pointer_move(LogicalPoint::new(
                f64::from(e.position.x.0),
                f64::from(e.position.y.0),
            ));
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ctrl_leave.on_mouse_leave();
        })
        .on_responder_grant(move |e: &ResponderEvent| {
            if !win_ref_down.state().is_some_and(|s| s.focused) {
                win_ref_down.focus();
            }
            ctrl_grant.on_pointer_down(LogicalPoint::new(
                f64::from(e.location.x.0),
                f64::from(e.location.y.0),
            ));
        })
        .on_responder_move(move |e: &ResponderEvent| {
            ctrl_drag.on_pointer_move(LogicalPoint::new(
                f64::from(e.location.x.0),
                f64::from(e.location.y.0),
            ));
        })
        .on_responder_release(move |e: &ResponderEvent| {
            ctrl_release.on_pointer_up(LogicalPoint::new(
                f64::from(e.location.x.0),
                f64::from(e.location.y.0),
            ));
        })
        .child(
            nsh_canvas(move || paint_overlay(&ctrl_paint))
                .w(px(logical_w))
                .h(px(logical_h))
                .pointer_events(PointerEvents::None),
        );

    view()
        .relative()
        .w(px(logical_w))
        .h(px(logical_h))
        .overflow_hidden()
        .focusable(true)
        .capture_keys(KeyCapture::None)
        .on_key_down(move |e: &KeyEvent| ctrl_key.on_key_down(e))
        // 1. Frozen Retina display backdrop
        .child(
            image(backdrop_src)
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(logical_w))
                .h(px(logical_h))
                .pointer_events(PointerEvents::None),
        )
        // 1.5. GPU/CPU-composited Gaussian Blur & Mosaic live preview layer
        .child(dynamic(move || {
            if let Some(preview) = blur_preview_sig.get() {
                image(preview.image)
                    .absolute()
                    .left(px(preview.rect.x as f32))
                    .top(px(preview.rect.y as f32))
                    .w(px(preview.rect.width as f32))
                    .h(px(preview.rect.height as f32))
                    .pointer_events(PointerEvents::None)
                    .into_element()
            } else {
                view().into_element()
            }
        }))
        // 2. Interactive 120fps Painter canvas (dim, Smart Snap, selection, annotations, OCR, loupe)
        .child(interactive_canvas)
        // 3. Inline native text editor for Text annotations
        .child(inline_text_editor(ctrl.clone()))
        // 4. Inline frosted-glass toolbar / secondary options / OCR bar / Recording setup bar
        .child(overlay_toolbar(ctrl.clone()))
        // 5. Floating status toast pill
        .child(overlay_toast(ctrl))
        .into_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use captr_core::annotation::{AnnotationShape, AnnotationTool};
    use captr_core::capture::CapturePhase;
    use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
    use captr_core::image::RgbaColor;
    use captr_core::settings::{AppSettings, LanguagePreference};
    use captr_core::window::{WindowInfo, WindowSnapshot};
    use captr_platform::CapturedFrame;
    use nsh_core::prelude::Component;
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
            title: "Captr".to_string(),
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
        Ok(())
    }
}
