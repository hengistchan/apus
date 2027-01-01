//! Per-display capture overlay module (Smart Snap, pixel loupe & color picker,
//! dimension ruler, inline frosted-glass toolbar, vector annotations, OCR, and
//! recording region setup).
//!
//! ## Module Contract
//! - Entrypoint: [`overlay_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::overlay_session_signal`] and spawns one borderless
//!   `WindowKind::Overlay` window per captured display (`WindowLevel::AboveDock`,
//!   `Workspaces::All`, `transparent: true`, `shadow: false`, `activate: false`,
//!   `focusable: true`, `WindowPointerEvents::Auto`).
//! - All capture actions (Copy, Save, Pin, Scroll, Record, Cancel) dispatch back
//!   through [`AppBridge`].

pub mod actions;
pub mod barcode_pill;
pub mod blur_preview;
pub mod canvas;
pub mod color;
pub mod icons;
pub mod pointer;
pub mod state;
pub mod text_edit;
pub mod toast;
pub mod toolbar;

use apus_core::coords::LogicalPoint;
use nsh_core::desktop::{WindowKind, WindowPosition};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::keymap::When;
use nsh_core::prelude::{
    AnyElement, ContextMenuEvent, Interactive, IntoElement, KeyCapture, KeyEvent, KeyOptions,
    KeyScope, MouseEvent, Owner, ParentElement, PointerEvents, PressEvent, ResizeMode,
    ResponderEvent, Styled, TouchClaim, canvas as nsh_canvas, computed, each, effect, image,
    on_key, on_key_with, point, px, signal, size, view, when,
};

use self::barcode_pill::overlay_barcode_pill;
#[cfg(test)]
use self::canvas::paint_overlay;
use self::canvas::{CanvasSessionView, paint_overlay_with_session};
use self::state::OverlayController;
use self::text_edit::inline_text_editor;
use self::toast::overlay_toast;
use self::toolbar::overlay_toolbar;
use crate::bridge::AppBridge;

/// Reactive host rendering one borderless NSH `WindowKind::Overlay` per display
/// whenever [`AppBridge::overlay_session_signal`] is active.
pub fn overlay_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.overlay_session_signal();
    let bridge_for_esc = bridge.clone();
    let bridge_for_list = bridge;

    view()
        // App-scoped Escape fallback mounted before per-display windows so an
        // unfocused accessory session still dismisses on Esc while focused
        // overlay windows intercept Esc first at window scope.
        .child(when(
            move || session_sig.get().is_some(),
            move || {
                let b = bridge_for_esc.clone();
                on_key_with(
                    "escape",
                    KeyOptions {
                        scope: KeyScope::App,
                        when: When::NotEditing,
                        ..KeyOptions::default()
                    },
                    move |_| b.request_overlay_escape(),
                );
                view().into_element()
            },
        ))
        .child(each(
            move || {
                session_sig
                    .get()
                    .map(|session| {
                        (0..session.display_count)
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
                let Some(frame) = session.take_frame(idx) else {
                    return view().into_element();
                };
                let display_id = frame.display.id;
                let bounds = frame.display.bounds;
                let is_primary_overlay = idx == session.primary_index;
                let attrs = crate::window_presets::interactive_overlay(is_primary_overlay);

                let ctrl = OverlayController::new(
                    bridge.clone(),
                    session.mode,
                    &frame,
                    session.windows.clone(),
                );
                drop(frame);
                let bridge_close = bridge.clone();

                desktop_window()
                    .id(format!("apus-overlay-{session_id}-{display_id}"))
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

fn register_overlay_shortcuts(ctrl: &OverlayController) {
    let c_esc = ctrl.clone();
    on_key_with(
        "escape",
        KeyOptions {
            scope: KeyScope::Window,
            when: When::NotEditing,
            ..KeyOptions::default()
        },
        move |_| c_esc.handle_escape(),
    );
    let c_enter = ctrl.clone();
    on_key("enter", move |_| c_enter.handle_enter());
    let c_bs = ctrl.clone();
    on_key("backspace", move |_| {
        let _ = c_bs.delete_selected_annotation();
    });
    let c_del = ctrl.clone();
    on_key("delete", move |_| {
        let _ = c_del.delete_selected_annotation();
    });
    let c_undo = ctrl.clone();
    on_key("mod+z", move |_| c_undo.undo());
    let c_redo = ctrl.clone();
    on_key("mod+shift+z", move |_| c_redo.redo());
    let c_copy = ctrl.clone();
    on_key("mod+c", move |_| c_copy.handle_cmd_c());
    let c_save = ctrl.clone();
    on_key("mod+s", move |_| {
        if !c_save.is_locked_elsewhere() && c_save.session.get_untracked().selection().is_some() {
            c_save.save_png();
        }
    });
    let c_save_as = ctrl.clone();
    on_key("mod+shift+s", move |_| {
        if !c_save_as.is_locked_elsewhere()
            && c_save_as.session.get_untracked().selection().is_some()
        {
            c_save_as.save_png_as();
        }
    });
    let c_all = ctrl.clone();
    on_key("mod+a", move |_| c_all.handle_cmd_a());

    for (stroke, dx, dy, resize) in [
        ("up", 0.0, -1.0, false),
        ("down", 0.0, 1.0, false),
        ("left", -1.0, 0.0, false),
        ("right", 1.0, 0.0, false),
        ("shift+up", 0.0, -10.0, true),
        ("shift+down", 0.0, 10.0, true),
        ("shift+left", -10.0, 0.0, true),
        ("shift+right", 10.0, 0.0, true),
    ] {
        let c = ctrl.clone();
        on_key_with(
            stroke,
            KeyOptions {
                scope: KeyScope::Window,
                when: When::NotEditing,
                ..KeyOptions::default()
            },
            move |_| {
                if !c.nudge_selected_annotation(dx, dy) {
                    let (sx, sy) = if resize {
                        (dx.signum(), dy.signum())
                    } else {
                        (dx, dy)
                    };
                    let _ = c.nudge_or_resize_selection(sx, sy, resize);
                }
            },
        );
    }

    for key in [
        "c", "v", "g", "p", "o", "r", "e", "l", "a", "d", "h", "m", "n", "t", "s",
    ] {
        let c = ctrl.clone();
        on_key(key, move |stroke| c.handle_single_key_shortcut(stroke));
    }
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

    register_overlay_shortcuts(&ctrl);

    let escape_seq = ctrl.bridge.overlay_escape_seq_signal();
    let last_escape_seq = std::cell::Cell::new(escape_seq.get_untracked());
    let ctrl_escape = ctrl.clone();
    effect(move || {
        let seq = escape_seq.get();
        if seq == last_escape_seq.get() {
            return;
        }
        last_escape_seq.set(seq);
        if ctrl_escape.is_locked_elsewhere() {
            return;
        }
        let locked = ctrl_escape.bridge.locked_display_signal().get_untracked();
        if locked.is_none() && !focus_on_open {
            return;
        }
        ctrl_escape.handle_escape();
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

    let session_for_canvas = ctrl.session;
    let canvas_session = computed(move || session_for_canvas.with(CanvasSessionView::from_session));
    let ctrl_paint = ctrl.clone();
    let ctrl_cursor = ctrl.clone();
    let ctrl_move = ctrl.clone();
    let ctrl_leave = ctrl.clone();
    let ctrl_grant = ctrl.clone();
    let ctrl_drag = ctrl.clone();
    let ctrl_release = ctrl.clone();
    let ctrl_dbl = ctrl.clone();
    let ctrl_ctx = ctrl.clone();
    let ctrl_key = ctrl.clone();
    let ctrl_key_up = ctrl.clone();
    let blur_committed_sig = ctrl.blur_committed_layers;
    let blur_preview_sig = ctrl.blur_preview;
    let win_ref_down = win_ref;

    let interactive_canvas = view()
        .test_id("overlay-canvas")
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .w(px(logical_w))
        .h(px(logical_h))
        .focusable(true)
        .cursor(move || ctrl_cursor.active_cursor())
        .claim_touches(TouchClaim::on_start())
        .on_mouse_move(move |e: &MouseEvent| {
            ctrl_move.on_pointer_move_with_modifiers(
                LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0)),
                e.modifiers.shift,
            );
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ctrl_leave.on_mouse_leave();
        })
        .on_responder_grant(move |e: &ResponderEvent| {
            if !win_ref_down.state().is_some_and(|s| s.focused) {
                win_ref_down.focus();
            }
            ctrl_grant.set_shift_held(e.modifiers.shift);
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
        .on_press(move |e: &PressEvent| {
            if e.clicks >= 2 {
                ctrl_dbl.on_double_click(LogicalPoint::new(
                    f64::from(e.position.x.0),
                    f64::from(e.position.y.0),
                ));
            }
        })
        .on_context_menu(move |_: &ContextMenuEvent| {
            ctrl_ctx.on_right_click();
        })
        .child(
            nsh_canvas(move || paint_overlay_with_session(&ctrl_paint, canvas_session.get()))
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
        .on_key_up(move |e: &KeyEvent| ctrl_key_up.on_key_up(e))
        // 1. Frozen Retina display backdrop
        .child(
            image(backdrop_src)
                .test_id("overlay-backdrop")
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(logical_w))
                .h(px(logical_h))
                .object_fit(ResizeMode::Stretch)
                .pointer_events(PointerEvents::None),
        )
        // 1.5. Double-buffered GPU/CPU-composited Gaussian Blur & Mosaic live
        // preview layers. Keeping both `image` views persistently mounted
        // avoids NSH's `set_image(None, 0.0)` blank flash while dragging
        // (matching `recording::preview::player::build_video_stage`).
        .child({
            let settled_slot: std::rc::Rc<
                std::cell::RefCell<Option<blur_preview::BlurPreviewTexture>>,
            > = std::rc::Rc::new(std::cell::RefCell::new(None));
            let settled_rev = signal(0_u64);
            let owner_blur = Owner::current();
            let slot_src = std::rc::Rc::clone(&settled_slot);
            let settled_src = move || {
                let _rev = settled_rev.get();
                if blur_preview_sig.get().is_none() {
                    let prev = slot_src.borrow_mut().take();
                    drop(prev);
                    return crate::ui::transparent_1x1_src();
                }
                slot_src
                    .borrow()
                    .clone()
                    .map_or_else(crate::ui::transparent_1x1_src, |t| t.image)
            };
            let slot_rect_x = std::rc::Rc::clone(&settled_slot);
            let slot_rect_y = std::rc::Rc::clone(&settled_slot);
            let slot_rect_w = std::rc::Rc::clone(&settled_slot);
            let slot_rect_h = std::rc::Rc::clone(&settled_slot);
            let read_settled_rect = move |slot: &std::rc::Rc<
                std::cell::RefCell<Option<blur_preview::BlurPreviewTexture>>,
            >| {
                let _rev = settled_rev.get();
                if blur_preview_sig.get().is_none() {
                    let prev = slot.borrow_mut().take();
                    drop(prev);
                    return apus_core::coords::LogicalRect::new(0.0, 0.0, 0.0, 0.0);
                }
                slot.borrow().as_ref().map_or(
                    apus_core::coords::LogicalRect::new(0.0, 0.0, 0.0, 0.0),
                    |t| t.rect,
                )
            };
            let active_src = move || {
                blur_preview_sig
                    .get()
                    .map_or_else(crate::ui::transparent_1x1_src, |t| t.image)
            };
            let active_rect = move || {
                blur_preview_sig.get().map_or(
                    apus_core::coords::LogicalRect::new(0.0, 0.0, 0.0, 0.0),
                    |t| t.rect,
                )
            };
            let slot_load = std::rc::Rc::clone(&settled_slot);

            view()
                .absolute()
                .left(px(0.0))
                .top(px(0.0))
                .w(px(logical_w))
                .h(px(logical_h))
                .pointer_events(PointerEvents::None)
                .child(each(
                    move || blur_committed_sig.get(),
                    |layer| layer.id,
                    move |layer_sig, _idx| {
                        image(move || layer_sig.get().image)
                            .test_id("overlay-blur-committed-layer")
                            .absolute()
                            .left(move || px(layer_sig.get().rect.x as f32))
                            .top(move || px(layer_sig.get().rect.y as f32))
                            .w(move || px(layer_sig.get().rect.width as f32))
                            .h(move || px(layer_sig.get().rect.height as f32))
                            .object_fit(ResizeMode::Stretch)
                            .pointer_events(PointerEvents::None)
                    },
                ))
                .child(
                    image(settled_src)
                        .test_id("overlay-blur-preview-settled")
                        .absolute()
                        .left(move || px(read_settled_rect(&slot_rect_x).x as f32))
                        .top(move || px(read_settled_rect(&slot_rect_y).y as f32))
                        .w(move || px(read_settled_rect(&slot_rect_w).width as f32))
                        .h(move || px(read_settled_rect(&slot_rect_h).height as f32))
                        .object_fit(ResizeMode::Stretch)
                        .pointer_events(PointerEvents::None),
                )
                .child(
                    image(active_src)
                        .test_id("overlay-blur-preview")
                        .absolute()
                        .left(move || px(active_rect().x as f32))
                        .top(move || px(active_rect().y as f32))
                        .w(move || px(active_rect().width as f32))
                        .h(move || px(active_rect().height as f32))
                        .object_fit(ResizeMode::Stretch)
                        .pointer_events(PointerEvents::None)
                        .on_load(
                            move |_: &nsh_core::geometry::Size<
                                nsh_core::geometry::DevicePixels,
                            >| {
                                if !owner_blur.is_live() {
                                    return;
                                }
                                let next = blur_preview_sig.get_untracked();
                                let should_bump = next.is_some() || slot_load.borrow().is_some();
                                let prev = std::mem::replace(&mut *slot_load.borrow_mut(), next);
                                drop(prev);
                                if should_bump {
                                    settled_rev.update(|v| *v = v.wrapping_add(1));
                                }
                            },
                        ),
                )
        })
        // 2. Interactive 120fps Painter canvas (dim, Smart Snap, selection, annotations, OCR, loupe)
        .child(interactive_canvas)
        // 3. Inline native text editor for Text annotations
        .child(inline_text_editor(ctrl.clone()))
        // 4. Inline frosted-glass toolbar / secondary options / OCR bar / Recording setup bar
        .child(overlay_toolbar(ctrl.clone()))
        // 5. Clickable QR / Barcode floating pill (when Vision detects codes)
        .child(overlay_barcode_pill(ctrl.clone()))
        // 6. Floating status toast pill
        .child(overlay_toast(ctrl))
        .into_element()
}

#[cfg(test)]
mod tests;
