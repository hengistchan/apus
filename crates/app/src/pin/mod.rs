//! Floating Smart Pin windows (`WindowKind::Panel`).
//!
//! ## Module Contract
//! - Entrypoint: [`pin_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::pins`] and renders one borderless floating
//!   `WindowKind::Panel` (`WindowLevel::Floating`, `Workspaces::All`,
//!   `frame: WindowFrameStyle::None`, `transparent: true`, `resizable: true`,
//!   aspect-ratio locked) per [`PinEntry`].
//! - Inner view [`pin_content`] is cleanly separated so `nsh-testing` headless
//!   tests can mount and exercise Smart Pin interactions directly.
//! - Supports drag-to-move (`.window_drag`), edge/corner resize, mouse-wheel
//!   opacity (`20%`–`100%`), pinch / keyboard zoom (`Cmd+=`, `Cmd+-`, `Cmd+0`),
//!   hover floating micro-toolbar, offline Vision OCR text selection, and
//!   copy/save/close via [`AppBridge`].

mod state;
mod toolbar;

pub(crate) use state::PinController;

use std::sync::Arc;
use std::time::Duration;

use apus_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use apus_core::ocr::OcrLayerState;
use apus_core::pin::MIN_PIN_DIMENSION;
use nsh_core::desktop::{WindowKind, WindowPosition};
use nsh_core::element::ImageSrc;
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::prelude::{
    AnyElement, Bounds, ContextMenuEvent, Cursor, Interactive, IntoElement, MouseEvent, Owner,
    Painter, ParentElement, PinchEvent, PointerEvents, Points, PressEvent, ResizeMode,
    ResponderEvent, Signal, SignalEquals, Styled, TouchClaim, WheelEvent, blocking, bounds, canvas,
    cleanup, dynamic, each, image, on_key, point, px, rgba, signal_with, size, view, when,
};

use self::toolbar::{
    pin_barcode_action_pill, pin_click_through_unlock_pill, pin_hover_trigger, pin_micro_toolbar,
    pin_toast_badge, should_show_pin_qr_pill,
};
use crate::bridge::{AppBridge, PinEntry};
use crate::theme::metrics;

/// Duration before transient status toasts automatically dismiss.
pub(super) const TOAST_AUTO_DISMISS_MS: u64 = 1_600;

/// Minimum physical width/height before generating an async 0.5× Lanczos mipmap.
pub(super) const MIPMAP_MIN_DIM_PX: u32 = 256;

/// Maximum GPU texture edge for displaying a pinned screenshot (`<= Metal 16384px`
/// 2D texture limit). Full-resolution pixels remain on [`PinController`] for
/// lossless Save PNG, Copy Image, and Vision OCR.
pub(super) const MAX_PIN_GPU_DIM: u32 = 8_192;

/// Debounce delay before emitting settled drag/zoom lifecycle logs.
pub(super) const LIFECYCLE_SETTLE_MS: u64 = 250;

/// Grace window after programmatic zoom during which live layout size updates
/// are not synced back into [`PinState`].
pub(super) const ZOOM_SYNC_GRACE: Duration = Duration::from_millis(250);

/// Grace window after a single click during which native `window_drag` is
/// paused so the second click of a double-click reaches `on_press` with
/// `clicks >= 2` instead of triggering macOS title-bar `NSWindow::zoom:`.
pub(super) const DOUBLE_CLICK_ARM_MS: u64 = 550;

/// Reactive host rendering one floating NSH `WindowKind::Panel` per active Smart Pin.
pub fn pin_host(bridge: AppBridge) -> AnyElement {
    let pins_sig = bridge.pins_signal();
    let bridge_for_list = bridge;

    view()
        .child(each(
            move || pins_sig.get().into_iter().map(|p| p.id).collect::<Vec<_>>(),
            |id| *id,
            move |id_sig, _idx| {
                let pin_id = id_sig.get_untracked();
                let bridge = bridge_for_list.clone();
                let Some(entry) = pins_sig
                    .get_untracked()
                    .into_iter()
                    .find(|p| p.id == pin_id)
                else {
                    return view().into_element();
                };

                let base = entry.state.base_size();
                let current = entry.state.current_size();
                let w = current.width.max(MIN_PIN_DIMENSION) as f32;
                let h = current.height.max(MIN_PIN_DIMENSION) as f32;
                let aspect = if base.height > 0.0 {
                    Some((base.width / base.height) as f32)
                } else if h > 0.0 {
                    Some(w / h)
                } else {
                    None
                };
                let floor_w = MIN_PIN_DIMENSION.min(base.width);
                let floor_h = MIN_PIN_DIMENSION.min(base.height);
                let min_scale = (floor_w / base.width.max(1.0))
                    .max(floor_h / base.height.max(1.0))
                    .min(1.0);
                let min_w = (base.width * min_scale).max(floor_w) as f32;
                let min_h = (base.height * min_scale).max(floor_h) as f32;

                let mut attrs = crate::window_presets::floating_panel(true);
                // Omit `NonactivatingPanel` so macOS delivers trackpad `Magnify`
                // (two-finger pinch) events to the Smart Pin window.
                attrs.activate = Some(true);
                attrs.aspect_ratio = Some(aspect);
                attrs.min_size = Some(Some(size(px(min_w), px(min_h))));

                let bridge_close = bridge.clone();
                desktop_window()
                    .id(format!("apus-pin-{pin_id}"))
                    .kind(WindowKind::Panel)
                    .default_position(WindowPosition::At(point(
                        px(entry.origin.x as f32),
                        px(entry.origin.y as f32),
                    )))
                    .default_size(size(px(w), px(h)))
                    .attributes(attrs)
                    .on_open_change(move |e| {
                        if !e.open {
                            bridge_close.close_pin_with_reason(pin_id, "window_closed");
                        }
                    })
                    .content(move || pin_content(entry.clone(), bridge.clone()))
                    .into_element()
            },
        ))
        .into_element()
}

/// Renders the inner interactive content of a single Smart Pin floating panel.
///
/// Separated from [`pin_host`] so `nsh-testing` headless tests can mount and
/// verify Smart Pin rendering, opacity, zoom, OCR, and toolbar controls directly.
pub fn pin_content(entry: PinEntry, bridge: AppBridge) -> AnyElement {
    let window_ref = current_window();
    window_ref.focus();
    // Defer signal mutation outside the component body to avoid reactive rerun warnings.
    let owner_reg = nsh_core::prelude::Owner::current();
    let bridge_reg = bridge.clone();
    let win_reg = window_ref.clone();
    let pin_id_reg = entry.id;
    drop(nsh_core::prelude::set_timeout(
        std::time::Duration::ZERO,
        move || {
            if owner_reg.is_live() {
                bridge_reg.register_pin_window(pin_id_reg, win_reg);
            }
        },
    ));

    let bridge_cleanup = bridge.clone();
    let pin_id_cleanup = entry.id;
    cleanup(move || {
        bridge_cleanup.unregister_pin_window(pin_id_cleanup);
    });

    let ctrl = PinController::new(&entry, bridge, window_ref.clone());

    // Sync external window resize/move events into PinState, OCR projection, and lifecycle logs.
    let ctrl_bounds = ctrl.clone();
    window_ref.on_bounds_change(move |b| {
        ctrl_bounds.sync_bounds_change(LogicalRect::new(
            f64::from(b.origin.x.0),
            f64::from(b.origin.y.0),
            f64::from(b.size.width.0),
            f64::from(b.size.height.0),
        ));
    });

    // Register window-scoped keyboard shortcuts (cleaned up automatically when
    // this panel closes).
    register_pin_shortcuts(&ctrl);

    let base_size = entry.state.base_size();

    let needs_async_downsample =
        entry.pixel_size.width.max(entry.pixel_size.height) > MAX_PIN_GPU_DIM;
    let initial_image_src = if needs_async_downsample {
        None
    } else {
        build_gpu_pin_src(&entry.rgba, entry.pixel_size, base_size)
    };
    let gpu_image_sig: Signal<Option<ImageSrc>> =
        signal_with(initial_image_src, SignalEquals::Never);
    if needs_async_downsample {
        let owner_img = Owner::current();
        let rgba_bg = Arc::clone(&entry.rgba);
        let pixel_size_bg = entry.pixel_size;
        crate::ui::spawn_if_live(owner_img, async move {
            let res = blocking(move || build_gpu_pin_src(&rgba_bg, pixel_size_bg, base_size)).await;
            if owner_img.is_live()
                && let Ok(Some(src)) = res
            {
                gpu_image_sig.set(Some(src));
            }
        });
    }

    let pin_state_sig = ctrl.pin_state;
    let half_image_sig = ctrl.half_image_src;
    let hovered_sig = ctrl.hovered;
    let menu_pinned_sig = ctrl.menu_pinned;
    let click_through_sig = ctrl.click_through;
    let barcodes_sig = ctrl.barcodes;
    let double_click_armed_sig = ctrl.double_click_armed;
    let ocr_layer_sig = ctrl.ocr_layer;
    let toast_sig = ctrl.toast;
    let bridge_theme = ctrl.bridge.clone();
    let bridge_toast = ctrl.bridge.clone();

    let ctrl_enter = ctrl.clone();
    let ctrl_leave = ctrl.clone();
    let ctrl_wheel = ctrl.clone();
    let ctrl_pinch = ctrl.clone();
    let ctrl_press = ctrl.clone();
    let ctrl_context = ctrl.clone();
    let ctrl_layout = ctrl.clone();
    let ctrl_toolbar = ctrl.clone();
    let ctrl_qr = ctrl.clone();
    let ctrl_toast = ctrl.clone();
    let ctrl_ocr_down = ctrl.clone();
    let ctrl_ocr_move = ctrl.clone();
    let ctrl_ocr_up = ctrl;

    // Pinned image + 1px hairline border layer (modulated by PinState opacity).
    let mut image_layer = view()
        .absolute()
        .inset_0()
        .size_full()
        .rounded(px(metrics::PIN_WINDOW_RADIUS))
        .overflow_hidden()
        .pointer_events(move || {
            if click_through_sig.get() {
                PointerEvents::None
            } else {
                PointerEvents::Auto
            }
        })
        .opacity(move || pin_state_sig.get().opacity() as f32);

    image_layer = image_layer.child(when(
        move || gpu_image_sig.get().is_some(),
        move || {
            image(move || {
                if pin_state_sig.get().scale() <= 0.6
                    && let Some(half) = half_image_sig.get()
                {
                    half
                } else if let Some(src) = gpu_image_sig.get() {
                    src
                } else {
                    ImageSrc::rgba(1, 1, Arc::from([0_u8; 4]))
                }
            })
            .absolute()
            .inset_0()
            .size_full()
            .object_fit(ResizeMode::Contain)
            .rounded(px(metrics::PIN_WINDOW_RADIUS))
            .into_element()
        },
    ));

    // Paint the 1px hairline border ON TOP of the edge-to-edge rounded image
    // so it never insets the image or exposes a 1px gap.
    image_layer = image_layer.child(
        view()
            .absolute()
            .inset_0()
            .size_full()
            .pointer_events(PointerEvents::None)
            .rounded(px(metrics::PIN_WINDOW_RADIUS))
            .border_1()
            .border_color(move || rgba(bridge_theme.surface_theme().pin_border)),
    );

    // Interactive OCR text-box overlay (rendered and pointer-active only when OCR is enabled).
    let ocr_overlay = when(
        move || {
            !click_through_sig.get()
                && pin_state_sig.get().is_ocr_active()
                && ocr_layer_sig.get().is_some()
        },
        move || {
            let down = ctrl_ocr_down.clone();
            let hover = ctrl_ocr_move.clone();
            let drag = ctrl_ocr_move.clone();
            let up = ctrl_ocr_up.clone();
            let term = ctrl_ocr_up.clone();
            view()
                .test_id("pin-ocr-overlay")
                .absolute()
                .inset_0()
                .size_full()
                .window_drag(false)
                .cursor(Cursor::Text)
                .claim_touches(TouchClaim::on_start())
                .on_mouse_move(move |e: &MouseEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
                    if let Some(existing) = hover.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_move(pos) {
                            hover.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_grant(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = down.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        updated.on_pointer_down(pos);
                        down.ocr_layer.set(Some(Arc::new(updated)));
                    }
                })
                .on_responder_move(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = drag.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_move(pos) {
                            drag.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_release(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = up.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_up(pos) {
                            up.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .on_responder_terminate(move |e: &ResponderEvent| {
                    let pos =
                        LogicalPoint::new(f64::from(e.location.x.0), f64::from(e.location.y.0));
                    if let Some(existing) = term.ocr_layer.get_untracked() {
                        let mut updated = (*existing).clone();
                        if updated.on_pointer_up(pos) {
                            term.ocr_layer.set(Some(Arc::new(updated)));
                        }
                    }
                })
                .child(
                    canvas(move || {
                        ocr_layer_sig
                            .get()
                            .map_or_else(Painter::new, |layer| paint_ocr_overlay(&layer))
                    })
                    .absolute()
                    .inset_0()
                    .size_full()
                    .pointer_events(PointerEvents::None),
                )
        },
    );

    // Unobtrusive 26×26px `⋯` hover trigger pill; expands into the full
    // micro-toolbar on click or right-click so the image stays clear.
    // While click-through is enabled, replace with the compact unlock pill.
    let hover_toolbar = dynamic(move || {
        if click_through_sig.get() {
            pin_click_through_unlock_pill(ctrl_toolbar.clone())
        } else if menu_pinned_sig.get() {
            pin_micro_toolbar(ctrl_toolbar.clone())
        } else if hovered_sig.get() {
            pin_hover_trigger(ctrl_toolbar.clone())
        } else {
            view().into_element()
        }
    });

    // Detected QR code / barcode action pill (bottom-right), hidden on tiny pins.
    let qr_overlay = dynamic(move || {
        if click_through_sig.get() {
            return view().into_element();
        }
        let live = ctrl_qr.live_size.get();
        let current = ctrl_qr.pin_state.get().current_size();
        let pin_w = if live.width > 1.0 {
            live.width
        } else {
            current.width
        };
        let pin_h = if live.height > 1.0 {
            live.height
        } else {
            current.height
        };
        if !should_show_pin_qr_pill(pin_w, pin_h) {
            return view().into_element();
        }
        let detected = barcodes_sig.get();
        let Some(primary) = detected.first().cloned() else {
            return view().into_element();
        };
        let extra = detected.len().saturating_sub(1);
        pin_barcode_action_pill(ctrl_qr.clone(), primary, extra)
    });

    // Subtle transient status toast badge (bottom-left), stacked above the QR pill when visible.
    let toast_overlay = dynamic(move || {
        let Some(message) = toast_sig.get() else {
            return view().into_element();
        };
        let live = ctrl_toast.live_size.get();
        let current = ctrl_toast.pin_state.get().current_size();
        let pin_w = if live.width > 1.0 {
            live.width
        } else {
            current.width
        };
        let pin_h = if live.height > 1.0 {
            live.height
        } else {
            current.height
        };
        let stack_above_qr = !click_through_sig.get()
            && should_show_pin_qr_pill(pin_w, pin_h)
            && !barcodes_sig.get().is_empty();
        pin_toast_badge(message, stack_above_qr, bridge_toast.surface_theme())
    });

    let pin_test_id = format!("apus-smart-pin-{}", entry.id);
    view()
        .test_id(&pin_test_id)
        .relative()
        .size_full()
        .rounded(px(metrics::PIN_WINDOW_RADIUS))
        .overflow_hidden()
        .pointer_events(move || {
            if click_through_sig.get() {
                PointerEvents::BoxNone
            } else {
                PointerEvents::Auto
            }
        })
        .focusable(true)
        .window_drag(move || {
            !click_through_sig.get()
                && !pin_state_sig.get().is_ocr_active()
                && !double_click_armed_sig.get()
        })
        .cursor(move || {
            if pin_state_sig.get().is_ocr_active() {
                Cursor::Text
            } else {
                Cursor::Default
            }
        })
        .on_layout(move |b: &Bounds<Points>| {
            ctrl_layout.sync_from_layout(f64::from(b.size.width.0), f64::from(b.size.height.0));
        })
        .on_mouse_enter(move |_: &MouseEvent| {
            ctrl_enter.hovered.set(true);
        })
        .on_mouse_leave(move |_: &MouseEvent| {
            ctrl_leave.hovered.set(false);
        })
        .on_wheel(move |e: &WheelEvent| {
            let delta_y = f64::from(e.delta.points(px(20.0)).y.0);
            if delta_y.abs() < 1e-4 {
                return;
            }
            if e.modifiers.cmd || e.modifiers.ctrl || e.modifiers.alt {
                // `Cmd/Ctrl/Alt + Scroll` adjusts opacity (`20%`–`100%`).
                let opacity_delta = (-delta_y * 0.0025).clamp(-0.15, 0.15);
                ctrl_wheel.adjust_opacity(opacity_delta);
            } else {
                // Plain two-finger scroll zooms around the cursor anchor.
                let anchor =
                    LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
                ctrl_wheel.apply_zoom(|pin| pin.zoom_by_scroll(-delta_y), Some(anchor));
            }
        })
        .on_pinch(move |e: &PinchEvent| {
            let delta = f64::from(e.delta.0);
            if delta.abs() < 1e-4 {
                return;
            }
            let anchor = LogicalPoint::new(f64::from(e.position.x.0), f64::from(e.position.y.0));
            ctrl_pinch.apply_zoom(|pin| pin.zoom_by_pinch(delta), Some(anchor));
        })
        .on_press(move |e: &PressEvent| {
            ctrl_press.clear_toast();
            if ctrl_press.menu_pinned.get_untracked() {
                ctrl_press.set_menu_pinned(false);
            }
            if !ctrl_press.pin_state.get_untracked().is_ocr_active() {
                if e.clicks >= 2 {
                    ctrl_press.disarm_double_click_window();
                    ctrl_press.close_with_reason("double_click");
                } else if e.clicks == 1 {
                    ctrl_press.arm_double_click_window();
                }
            }
        })
        .on_context_menu(move |_: &ContextMenuEvent| {
            let next = !ctrl_context.menu_pinned.get_untracked();
            ctrl_context.set_menu_pinned(next);
        })
        .child(image_layer)
        .child(ocr_overlay)
        .child(hover_toolbar)
        .child(qr_overlay)
        .child(toast_overlay)
        .into_element()
}

/// Registers all window-scoped keyboard shortcuts for a Smart Pin panel.
fn register_pin_shortcuts(ctrl: &PinController) {
    let c = ctrl.clone();
    on_key("escape", move |_| c.handle_escape());

    let c = ctrl.clone();
    on_key("mod+w", move |_| c.close_with_reason("cmd_w"));

    let c = ctrl.clone();
    on_key("mod+c", move |_| c.copy_action());

    let c = ctrl.clone();
    on_key("mod+s", move |_| c.save_png_action());

    let c = ctrl.clone();
    on_key("mod+shift+s", move |_| c.save_png_as_action());

    let c = ctrl.clone();
    on_key("mod+a", move |_| c.select_all_ocr());

    let c = ctrl.clone();
    on_key("mod+=", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(1.15), None);
    });

    let c = ctrl.clone();
    on_key("mod+-", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(0.85), None);
    });

    let c = ctrl.clone();
    on_key("mod+0", move |_| c.reset_transform());

    let c = ctrl.clone();
    on_key("=", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(1.15), None);
    });

    let c = ctrl.clone();
    on_key("-", move |_| {
        c.apply_zoom(|pin| pin.zoom_by_factor(0.85), None);
    });

    let c = ctrl.clone();
    on_key("0", move |_| c.reset_transform());

    let c = ctrl.clone();
    on_key("[", move |_| c.adjust_opacity(-0.1));

    let c = ctrl.clone();
    on_key("]", move |_| c.adjust_opacity(0.1));

    let c = ctrl.clone();
    on_key("o", move |_| c.toggle_ocr());

    let c = ctrl.clone();
    on_key("c", move |_| c.toggle_click_through());
}

/// Paints OCR text bounding boxes and the active marquee selection rectangle
/// onto an NSH [`Painter`].
#[must_use]
pub(crate) fn paint_ocr_overlay(ocr: &OcrLayerState) -> Painter {
    let mut p = Painter::new();
    let hovered_idx = ocr.hovered_index();

    for (idx, item) in ocr.boxes().iter().enumerate() {
        let selected = ocr.is_selected(idx);
        let hovered = hovered_idx == Some(idx);
        let (fill, border) = if selected {
            (0x38BD_F866_u32, 0x38BD_F8FF_u32)
        } else if hovered {
            (0x38BD_F833_u32, 0x7DD3_FCFF_u32)
        } else {
            (0xFACC_152E_u32, 0xFACC_1599_u32)
        };
        let rect = bounds(
            point(px(item.bounds.x as f32), px(item.bounds.y as f32)),
            size(
                px(item.bounds.width.max(2.0) as f32),
                px(item.bounds.height.max(2.0) as f32),
            ),
        );
        p = p
            .begin_path()
            .round_rect(rect, px(3.0))
            .fill_color(rgba(fill))
            .fill()
            .stroke_color(rgba(border))
            .line_width(1.0_f32)
            .stroke();
    }

    if let Some(marquee) = ocr.marquee()
        && !marquee.is_empty()
    {
        let rect = bounds(
            point(px(marquee.x as f32), px(marquee.y as f32)),
            size(px(marquee.width as f32), px(marquee.height as f32)),
        );
        p = p
            .begin_path()
            .round_rect(rect, px(2.0))
            .fill_color(rgba(0x38BD_F826_u32))
            .fill()
            .stroke_color(rgba(0x38BD_F8CC_u32))
            .line_width(1.0_f32)
            .stroke();
    }

    p
}

pub(super) fn build_gpu_pin_src(
    rgba: &Arc<[u8]>,
    pixel_size: PhysicalSize,
    base_size: LogicalSize,
) -> Option<ImageSrc> {
    let expected_len = (pixel_size.width as usize)
        .checked_mul(pixel_size.height as usize)?
        .checked_mul(4)?;
    if pixel_size.width == 0 || pixel_size.height == 0 || rgba.len() != expected_len {
        return None;
    }

    let longest = pixel_size.width.max(pixel_size.height);
    if longest <= MAX_PIN_GPU_DIM {
        return Some(
            ImageSrc::rgba(pixel_size.width, pixel_size.height, Arc::clone(rgba)).size(size(
                px(base_size.width as f32),
                px(base_size.height as f32),
            )),
        );
    }

    let scale = f64::from(MAX_PIN_GPU_DIM) / f64::from(longest);
    let dst = PhysicalSize::new(
        ((f64::from(pixel_size.width) * scale).round() as u32).clamp(1, MAX_PIN_GPU_DIM),
        ((f64::from(pixel_size.height) * scale).round() as u32).clamp(1, MAX_PIN_GPU_DIM),
    );
    let down = apus_core::image::downsample_rgba_lanczos3(rgba, pixel_size, dst)?;
    Some(
        ImageSrc::rgba(
            down.size.width,
            down.size.height,
            Arc::<[u8]>::from(down.rgba),
        )
        .size(size(
            px(base_size.width as f32),
            px(base_size.height as f32),
        )),
    )
}

#[cfg(test)]
mod tests {
    use apus_core::ocr::NormalizedTextBlock;
    use apus_core::pin::PinState;

    use super::*;
    use apus_core::settings::{AppSettings, LanguagePreference};
    use nsh_core::prelude::{Component, NoEvent, Scope};
    use nsh_engine::EngineConfig;

    fn sample_pin_entry(id: u64) -> PinEntry {
        let w = 4_u32;
        let h = 4_u32;
        let rgba: Arc<[u8]> = vec![0xFF_u8; (w * h * 4) as usize].into();
        PinEntry {
            id,
            rgba,
            pixel_size: PhysicalSize::new(w, h),
            origin: LogicalPoint::new(100.0, 120.0),
            scale_factor: 1.0,
            state: PinState::new(LogicalSize::new(240.0, 160.0)),
        }
    }

    struct HeadlessPinFixture;

    impl Component for HeadlessPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let entry = sample_pin_entry(42);
            pin_content(entry, bridge)
        }
    }

    #[test]
    fn headless_pin_content_mounts_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessPinFixture,
            >()))?;
        app.wait_for("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        Ok(())
    }

    #[test]
    fn headless_pin_handles_empty_rgba_without_panicking() -> Result<(), Box<dyn std::error::Error>>
    {
        struct EmptyPinFixture;
        impl Component for EmptyPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 99,
                    rgba: Arc::from([]),
                    pixel_size: PhysicalSize::new(0, 0),
                    origin: LogicalPoint::new(0.0, 0.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(100.0, 80.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                EmptyPinFixture,
            >()))?;
        app.wait_for("id:apus-smart-pin-99")?;
        Ok(())
    }

    #[test]
    fn ocr_painter_handles_selected_hovered_and_marquee() {
        let blocks = vec![
            NormalizedTextBlock {
                text: "Hello".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.3, 0.2),
                confidence: 0.99,
            },
            NormalizedTextBlock {
                text: "World".to_string(),
                normalized_bounds: LogicalRect::new(0.5, 0.1, 0.3, 0.2),
                confidence: 0.98,
            },
        ];
        let mut layer =
            OcrLayerState::from_blocks(&blocks, LogicalRect::new(0.0, 0.0, 200.0, 100.0));
        layer.toggle_box(0);
        layer.update_marquee(LogicalRect::new(10.0, 10.0, 80.0, 40.0));

        let drawing = paint_ocr_overlay(&layer).finish();
        assert!(!drawing.ops.is_empty());
    }

    #[test]
    fn headless_pin_reset_badge_only_shows_when_transformed()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<HeadlessPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;
        // Open the micro-toolbar via right-click (context menu).
        app.right_click("id:apus-smart-pin-42")?;
        app.wait_for("id:pin-micro-toolbar")?;
        assert!(!app.screen().matches("id:pin-opacity-indicator")?);

        // Zoom in with '=' -> Reset 100% badge appears.
        app.press_key("=")?;
        app.wait_for("id:pin-opacity-indicator")?;
        assert!(app.screen().matches("Reset 100%")?);

        // Press Reset 100% -> badge disappears cleanly.
        app.press("id:pin-opacity-indicator")?;
        app.wait_for("100%")?;
        assert!(!app.screen().matches("id:pin-opacity-indicator")?);
        Ok(())
    }

    #[test]
    fn headless_narrow_tall_pin_wraps_micro_toolbar_without_clipping()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NarrowTallPinFixture;
        impl Component for NarrowTallPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 77,
                    rgba: Arc::from(vec![200_u8; 72 * 720 * 4]),
                    pixel_size: PhysicalSize::new(72, 720),
                    origin: LogicalPoint::new(100.0, 40.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(72.0, 720.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTallPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(72.0), px(720.0));
        cfg.environment.window = size(px(72.0), px(720.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-77")?;
        app.right_click("id:apus-smart-pin-77")?;
        app.wait_for("id:pin-micro-toolbar")?;

        for id in [
            "id:pin-btn-ocr",
            "id:pin-btn-copy",
            "id:pin-btn-save",
            "id:pin-btn-close",
        ] {
            app.wait_for(id)?;
            assert!(app.screen().matches(id)?, "expected {id} to remain visible");
        }
        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(
            bar_layout.bounds.size.width <= Points(36.0),
            "narrow tall pin toolbar should use slim vertical column, got width {}",
            bar_layout.bounds.size.width.0
        );
        Ok(())
    }

    fn dismissible_pin_view(ocr_active: bool) -> AnyElement {
        let bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        let mut entry = sample_pin_entry(42);
        entry.state.set_ocr_active(ocr_active);
        bridge.set_pins_for_test(vec![entry]);

        let bridge_for_dynamic = bridge.clone();
        view()
            .size_full()
            .child(dynamic(move || {
                if let Some(current) = bridge_for_dynamic.pins_signal().get().into_iter().next() {
                    pin_content(current, bridge_for_dynamic.clone())
                } else {
                    view()
                        .test_id("pin-dismissed")
                        .size_full()
                        .child(nsh_core::prelude::text("dismissed"))
                        .into_element()
                }
            }))
            .into_element()
    }

    #[test]
    fn headless_pin_double_click_dismisses_and_ocr_blocks_dismiss()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NormalPinFixture;
        impl Component for NormalPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                dismissible_pin_view(false)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NormalPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;

        // First click keeps the pin open (and arms double-click suppression of window_drag).
        app.press("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        assert!(!app.screen().matches("id:pin-dismissed")?);

        // Second quick click dismisses the Smart Pin via double_click.
        app.press("id:apus-smart-pin-42")?;
        app.wait_for("id:pin-dismissed")?;
        assert!(!app.screen().matches("id:apus-smart-pin-42")?);
        Ok(())
    }

    #[test]
    fn headless_pin_ocr_active_does_not_dismiss_on_double_click()
    -> Result<(), Box<dyn std::error::Error>> {
        struct OcrPinFixture;
        impl Component for OcrPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                dismissible_pin_view(true)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<OcrPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;

        app.press("id:apus-smart-pin-42")?;
        app.press("id:apus-smart-pin-42")?;
        assert!(app.screen().matches("id:apus-smart-pin-42")?);
        assert!(!app.screen().matches("id:pin-dismissed")?);
        Ok(())
    }

    #[test]
    fn headless_pin_narrow_transformed_toolbar_stays_single_row()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NarrowTransformedFixture;
        impl Component for NarrowTransformedFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let mut state = PinState::new(LogicalSize::new(180.0, 100.0));
                state.adjust_opacity(-0.2);
                let entry = PinEntry {
                    id: 88,
                    rgba: Arc::from(vec![200_u8; 180 * 100 * 4]),
                    pixel_size: PhysicalSize::new(180, 100),
                    origin: LogicalPoint::new(100.0, 100.0),
                    scale_factor: 1.0,
                    state,
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTransformedFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(180.0), px(100.0));
        cfg.environment.window = size(px(180.0), px(100.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-88")?;
        app.right_click("id:apus-smart-pin-88")?;
        app.wait_for("id:pin-micro-toolbar")?;

        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(
            bar_layout.bounds.size.height <= Points(40.0),
            "narrow transformed pin toolbar must stay single-row, got height {}",
            bar_layout.bounds.size.height.0
        );
        assert!(
            !app.screen().matches("Reset 100%")?,
            "narrow transformed pin must use icon reset instead of wrapping text badge"
        );
        for id in [
            "id:pin-btn-ocr",
            "id:pin-btn-copy",
            "id:pin-btn-save",
            "id:pin-btn-click-through",
            "id:pin-opacity-indicator",
            "id:pin-btn-close",
        ] {
            app.wait_for(id)?;
            assert!(app.screen().matches(id)?, "expected {id} to be visible");
        }
        Ok(())
    }

    #[test]
    fn headless_pin_click_through_toggles_unlock_pill_safely()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<HeadlessPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(240.0), px(160.0));
        cfg.environment.window = size(px(240.0), px(160.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-42")?;

        app.right_click("id:apus-smart-pin-42")?;
        app.wait_for("id:pin-btn-click-through")?;
        app.press("id:pin-btn-click-through")?;
        app.wait_for("id:pin-click-through-unlock")?;
        assert!(app.screen().matches("Interactive")?);
        assert!(!app.screen().matches("id:pin-micro-toolbar")?);

        // Clicking the unlock pill restores normal interactive mode cleanly.
        app.press("id:pin-click-through-unlock")?;
        app.wait_for("Click-through off")?;
        assert!(!app.screen().matches("id:pin-click-through-unlock")?);
        Ok(())
    }

    #[test]
    fn headless_pin_qr_pill_shows_open_url_only_for_http_urls()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::ocr::DetectedBarcode;

        struct QrUrlFixture;
        impl Component for QrUrlFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let entry = sample_pin_entry(51);
                let ctrl = PinController::new(&entry, bridge, current_window());
                let barcode = DetectedBarcode {
                    payload: "https://example.com/docs".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.4),
                };
                view()
                    .size_full()
                    .child(pin_barcode_action_pill(ctrl, barcode, 0))
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<QrUrlFixture>());
        cfg.viewport = size(px(280.0), px(120.0));
        let mut app_url = nsh_testing::Headless::start(cfg)?;
        app_url.wait_for("id:pin-qr-pill")?;
        assert!(app_url.screen().matches("id:pin-qr-copy")?);
        assert!(app_url.screen().matches("id:pin-qr-open")?);

        struct QrTextFixture;
        impl Component for QrTextFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let entry = sample_pin_entry(52);
                let ctrl = PinController::new(&entry, bridge, current_window());
                let barcode = DetectedBarcode {
                    payload: "plain text payload".to_string(),
                    kind: "Code 128".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.5, 0.2),
                };
                view()
                    .size_full()
                    .child(pin_barcode_action_pill(ctrl, barcode, 0))
            }
        }

        let mut cfg_text = EngineConfig::new(nsh_testing::windowed_root::<QrTextFixture>());
        cfg_text.viewport = size(px(280.0), px(120.0));
        let mut app_text = nsh_testing::Headless::start(cfg_text)?;
        app_text.wait_for("id:pin-qr-pill")?;
        assert!(app_text.screen().matches("id:pin-qr-copy")?);
        assert!(!app_text.screen().matches("id:pin-qr-open")?);

        // Plain http:// must NOT display Open URL (aligned with open_url_in_browser).
        struct QrHttpFixture;
        impl Component for QrHttpFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let entry = sample_pin_entry(53);
                let ctrl = PinController::new(&entry, bridge, current_window());
                let barcode = DetectedBarcode {
                    payload: "http://example.com/insecure".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.4),
                };
                view()
                    .size_full()
                    .child(pin_barcode_action_pill(ctrl, barcode, 0))
            }
        }

        let mut cfg_http = EngineConfig::new(nsh_testing::windowed_root::<QrHttpFixture>());
        cfg_http.viewport = size(px(280.0), px(120.0));
        let mut app_http = nsh_testing::Headless::start(cfg_http)?;
        app_http.wait_for("id:pin-qr-pill")?;
        assert!(app_http.screen().matches("id:pin-qr-copy")?);
        assert!(!app_http.screen().matches("id:pin-qr-open")?);
        Ok(())
    }

    #[test]
    fn headless_narrow_pin_click_through_pill_collapses_to_icon_only()
    -> Result<(), Box<dyn std::error::Error>> {
        struct NarrowUnlockFixture;
        impl Component for NarrowUnlockFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let entry = PinEntry {
                    id: 61,
                    rgba: Arc::from(vec![200_u8; 96 * 96 * 4]),
                    pixel_size: PhysicalSize::new(96, 96),
                    origin: LogicalPoint::new(100.0, 100.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(96.0, 96.0)),
                };
                let ctrl = PinController::new(&entry, bridge, current_window());
                ctrl.click_through.set(true);
                view()
                    .size_full()
                    .child(pin_click_through_unlock_pill(ctrl))
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowUnlockFixture>());
        cfg.viewport = size(px(96.0), px(96.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:pin-click-through-unlock")?;
        assert!(!app.screen().matches("Interactive")?);
        Ok(())
    }

    #[test]
    fn headless_pin_ultra_narrow_short_toolbar_pages_cleanly()
    -> Result<(), Box<dyn std::error::Error>> {
        struct TinyPinFixture;
        impl Component for TinyPinFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings::default());
                let entry = PinEntry {
                    id: 91,
                    rgba: Arc::from(vec![200_u8; 96 * 64 * 4]),
                    pixel_size: PhysicalSize::new(96, 64),
                    origin: LogicalPoint::new(100.0, 100.0),
                    scale_factor: 1.0,
                    state: PinState::new(LogicalSize::new(96.0, 64.0)),
                };
                pin_content(entry, bridge)
            }
        }

        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<TinyPinFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = size(px(96.0), px(64.0));
        cfg.environment.window = size(px(96.0), px(64.0));
        let mut app = nsh_testing::Headless::start(cfg)?;
        app.wait_for("id:apus-smart-pin-91")?;
        app.right_click("id:apus-smart-pin-91")?;
        app.wait_for("id:pin-micro-toolbar")?;

        let bar_layout = app
            .screen()
            .layout("id:pin-micro-toolbar")?
            .ok_or("pin-micro-toolbar layout missing")?;
        assert!(bar_layout.bounds.size.height <= Points(36.0));
        assert!(app.screen().matches("id:pin-btn-copy")?);
        assert!(app.screen().matches("id:pin-btn-more")?);
        assert!(app.screen().matches("id:pin-btn-close")?);

        // Paging reveals secondary actions on the same crisp single row.
        app.press("id:pin-btn-more")?;
        app.wait_for("id:pin-btn-ocr")?;
        assert!(app.screen().matches("id:pin-btn-save")?);
        Ok(())
    }
}
