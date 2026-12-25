//! Scroll Capture guide border and floating HUD module.
//!
//! ## Module Contract
//! - Entrypoint: [`scroll_host`] mounted once inside [`crate::ApusApp`].
//! - Subscribes to [`AppBridge::scroll_session`].
//! - When active, renders two borderless NSH windows:
//!   1. Click-through region guide border (`WindowKind::Overlay`,
//!      `WindowLevel::AboveDock`, `Workspaces::All`, `WindowPointerEvents::None`).
//!   2. Floating Scroll HUD (`WindowKind::Panel`, `WindowLevel::Floating`,
//!      `Workspaces::All`, `.window_drag(true)`) with live stitched preview
//!      (`ImageSrc::rgba`), metrics/state indicator, capture controls
//!      (Pause/Resume, Done, Cancel), and post-capture review actions
//!      (Copy, Save PNG, Pin, Close) wired to `apus_core::scroll` and [`AppBridge`].

pub mod pipeline;
mod state;

pub use state::ScrollHudState;

use std::time::Duration;

use apus_core::coords::{
    LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize, display_local_to_physical,
};
use apus_core::settings::ResolvedLanguage;
use nsh_base::button;
use nsh_core::desktop::{WindowKind, WindowLevel, WindowPosition};
use nsh_core::element::desktop::{current_window, window as desktop_window};
use nsh_core::element::{ComponentBuilder, ImageSrc};
use nsh_core::prelude::{
    AnyElement, Cursor, Element, Interactive, IntoElement, KeyEvent, MacOsBackdrop,
    MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState, ParentElement, ReadSignal,
    ResizeMode, Signal, Styled, cleanup, computed, dynamic, each, effect, element_ref, image,
    point, px, scroll, set_interval, signal, size, text, view, when,
};

use crate::bridge::{AppBridge, ScrollSession};
use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_CLOSE, ICON_DOWNLOAD, ICON_PAUSE, ICON_PIN, ICON_PLAY, IconMask, stroke_icon,
};
use crate::scroll::pipeline::{
    ACTIONS_H, CARD_GAP, CONTROLS_H, FOOTER_GAP, HUD_CHROME_PAD, HUD_OUTER_RADIUS, HUD_WIDTH,
    METRICS_H, PREVIEW_WELL_H, ScrollPhase, ScrollPipeline, compute_preview_presentation,
    compute_scroll_guide_bounds, compute_scroll_hud_bounds,
};
use crate::theme::{SurfaceTheme, metrics, reduced_motion_enabled, reduced_transparency_enabled};
use crate::ui::transparent_1x1_src;

/// Interval at which the UI thread drains coalesced stitcher progress updates.
const UI_POLL_INTERVAL: Duration = Duration::from_millis(60);

/// Number of UI poll ticks per guide-border accent pulse half-cycle (~600ms).
const GUIDE_PULSE_TICKS: u32 = 10;

/// Reactive host for the active Scroll Capture guide border and floating HUD.
pub fn scroll_host(bridge: AppBridge) -> AnyElement {
    let session_sig = bridge.scroll_session_signal();
    let bridge_for_session = bridge.clone();

    view()
        .child(each(
            move || {
                session_sig
                    .get()
                    .map(|session| vec![session.id])
                    .unwrap_or_default()
            },
            |id| *id,
            move |id_sig, _idx| {
                let session_id = id_sig.get_untracked();
                let Some(session) = session_sig.get_untracked() else {
                    return view().into_element();
                };
                if session.id != session_id {
                    return view().into_element();
                }
                mount_scroll_session(bridge_for_session.clone(), session)
            },
        ))
        .into_element()
}

fn mount_scroll_session(bridge: AppBridge, session: ScrollSession) -> AnyElement {
    let scale = session.display.scale_factor.max(1.0);
    let phys_rect = display_local_to_physical(session.region, scale).unwrap_or_else(|_| {
        PhysicalRect::new(
            (session.region.x * scale).round() as i32,
            (session.region.y * scale).round() as i32,
            (session.region.width * scale).round().max(1.0) as u32,
            (session.region.height * scale).round().max(1.0) as u32,
        )
    });
    let global_origin = LogicalPoint::new(
        session.display.bounds.x + session.region.x,
        session.display.bounds.y + session.region.y,
    );
    let guide_bounds = compute_scroll_guide_bounds(session.display.bounds, session.region);
    let hud_bounds = compute_scroll_hud_bounds(session.display.bounds, session.region);

    let seed_frame = session.seed_frame;
    let pipeline = match bridge.services.clone() {
        Some(services) => ScrollPipeline::start_with_seed(
            services,
            session.display.id,
            phys_rect,
            scale,
            seed_frame,
        ),
        None => match seed_frame {
            Some(seed) => ScrollPipeline::with_seed_frame(seed),
            None => ScrollPipeline::idle(),
        },
    };

    let mut state = ScrollHudState::new(pipeline.clone(), scale, global_origin);
    state.max_pin_height = (session.display.bounds.height * 0.85).clamp(720.0, 1080.0);
    if let Some(progress) = state.pipeline.take_latest_progress() {
        state.apply_progress(progress);
    } else if let Some(snapshot) = state.pipeline.snapshot_preview(scale) {
        state.apply_progress(snapshot);
    }

    // Ensure the background capture stream always stops when this session unmounts.
    let pipeline_cleanup = pipeline.clone();
    cleanup(move || {
        pipeline_cleanup.stop();
    });

    // Periodically drain coalesced progress updates from the background stitcher
    // onto the NSH reactive graph and drive the subtle capturing border pulse.
    let state_poll = state.clone();
    let reduce_motion = reduced_motion_enabled();
    let tick_counter = std::cell::Cell::new(0_u32);
    drop(set_interval(UI_POLL_INTERVAL, move || {
        if state_poll.phase.get_untracked() != ScrollPhase::Completed
            && let Some(progress) = state_poll.pipeline.take_latest_progress()
        {
            state_poll.apply_progress(progress);
        }
        if !reduce_motion && state_poll.phase.get_untracked() == ScrollPhase::Capturing {
            let next = tick_counter.get().wrapping_add(1);
            tick_counter.set(next);
            if next.is_multiple_of(GUIDE_PULSE_TICKS) {
                state_poll.guide_pulse.update(|v| *v = !*v);
            }
        }
    }));

    view()
        .child(build_guide_window(session.id, guide_bounds, state.clone()))
        .child(build_hud_window(session.id, hud_bounds, bridge, state))
        .into_element()
}

/// Builds the click-through borderless overlay window framing the scroll region.
fn build_guide_window(session_id: u64, bounds: LogicalRect, state: ScrollHudState) -> AnyElement {
    let attrs = crate::window_presets::passive_hud_overlay(WindowLevel::AboveDock);

    let phase_sig = state.phase;
    let mismatch_sig = state.last_mismatch;
    let pulse_sig = state.guide_pulse;

    desktop_window()
        .id(format!("apus-scroll-guide-{session_id}"))
        .kind(WindowKind::Overlay)
        .default_position(WindowPosition::At(point(
            px(bounds.x as f32),
            px(bounds.y as f32),
        )))
        .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
        .attributes(attrs)
        .content(move || {
            view()
                .size_full()
                .border_2()
                .rounded(px(2.0))
                .border_color(move || {
                    let color = match phase_sig.get() {
                        ScrollPhase::Completed => 0x34C759D9,
                        ScrollPhase::Paused => 0xF59E0BD9,
                        ScrollPhase::Capturing => {
                            if mismatch_sig.get() {
                                0xEF4444FF
                            } else if pulse_sig.get() {
                                0x3898FFFF
                            } else {
                                0x0A84FFFF
                            }
                        }
                    };
                    SurfaceTheme::hsla(color)
                })
        })
        .into_element()
}

/// Builds the floating draggable Scroll HUD panel window.
fn build_hud_window(
    session_id: u64,
    bounds: LogicalRect,
    bridge: AppBridge,
    state: ScrollHudState,
) -> AnyElement {
    let mut attrs = crate::window_presets::floating_panel(false);
    attrs.close_on_escape = Some(false);

    let bridge_close = bridge.clone();
    let state_close = state.clone();
    let bridge_content = bridge;
    let state_content = state;

    desktop_window()
        .id(format!("apus-scroll-hud-{session_id}"))
        .kind(WindowKind::Panel)
        .default_position(WindowPosition::At(point(
            px(bounds.x as f32),
            px(bounds.y as f32),
        )))
        .default_size(size(px(bounds.width as f32), px(bounds.height as f32)))
        .attributes(attrs)
        .on_open_change(move |e| {
            if !e.open {
                state_close.cancel_and_close(&bridge_close);
            }
        })
        .content(move || scroll_hud_content(bridge_content.clone(), state_content.clone()))
        .into_element()
}

/// Inner content of the floating Scroll HUD (also directly mountable in headless tests).
pub fn scroll_hud_content(bridge: AppBridge, state: ScrollHudState) -> AnyElement {
    current_window().focus();

    let settings_sig = bridge.settings_signal();
    let theme_pref_sig = bridge.theme_pref_signal();
    let phase_sig = state.phase;
    let size_sig = state.stitched_size;
    let mismatch_sig = state.last_mismatch;
    let edge_top_sig = state.last_edge_top;
    let preview_src_sig = state.preview_src;
    let preview_size_sig = state.preview_size;
    let exporting_sig = state.exporting;
    let error_sig = state.error_message;

    let bridge_key = bridge.clone();
    let state_key = state.clone();

    let well_w = HUD_WIDTH - HUD_CHROME_PAD * 2.0;
    let preview_scroll_ref = element_ref();
    let settled_preview_src: Signal<Option<ImageSrc>> = signal(None);

    let state_cleanup = state.clone();
    cleanup(move || {
        state_cleanup.pipeline.clear();
    });
    let has_preview_sig = computed(move || preview_src_sig.with(Option::is_some));
    let is_scrollable_sig = computed(move || {
        compute_preview_presentation(preview_size_sig.get(), well_w, PREVIEW_WELL_H)
            .is_some_and(|p| p.scrollable)
    });
    effect(move || {
        let _sz = preview_size_sig.get();
        let phase = phase_sig.get_untracked();
        if phase == ScrollPhase::Capturing && is_scrollable_sig.get_untracked() {
            if edge_top_sig.get_untracked() {
                preview_scroll_ref.scroll_to_offset(px(0.0), false);
            } else {
                preview_scroll_ref.scroll_to_end(false);
            }
        }
    });

    let mut hud_view = view()
        .size_full()
        .window_drag(true)
        .focusable(true)
        .on_key_down(move |e: &KeyEvent| {
            handle_hud_key_down(e, &bridge_key, &state_key);
        })
        .flex()
        .flex_col()
        .p(px(HUD_CHROME_PAD as f32))
        .gap(px(CARD_GAP as f32))
        .rounded(px(HUD_OUTER_RADIUS))
        .overflow_hidden()
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).bg))
        .border_1()
        .border_color(move || {
            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).hairline)
        });

    if !reduced_transparency_enabled() {
        let mut backdrop = MacOsBackdrop::default();
        backdrop.material = MacOsBackdropMaterial::HudWindow;
        backdrop.blending = MacOsBackdropBlending::WithinWindow;
        backdrop.state = MacOsBackdropState::Active;
        hud_view = hud_view.macos_backdrop(backdrop);
    }

    let scroll_ref_well = preview_scroll_ref;
    hud_view
        // 1. Live stitched preview well (auto-switches to vertical scroll for tall captures)
        .child(
            view()
                .relative()
                .flex_shrink_0()
                .w_full()
                .h(px(PREVIEW_WELL_H as f32))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                .overflow_hidden()
                .window_drag(false)
                .bg(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).bg_subtle)
                })
                .child(dynamic(move || {
                    let has_preview = has_preview_sig.get();
                    let scrollable = is_scrollable_sig.get();

                    if !has_preview {
                        return text(move || {
                            let lang = resolve_language(settings_sig.get().language);
                            waiting_label(lang)
                        })
                        .text_xs()
                        .text_color(move || {
                            SurfaceTheme::hsla(
                                SurfaceTheme::resolve(theme_pref_sig.get()).ink_muted,
                            )
                        })
                        .into_element();
                    }

                    // Keep the previously decoded frame visible in a backing layer
                    // while `image::set` decodes each new `ImageSrc::rgba` off-thread,
                    // and only remount this subtree when `has_preview` or `scrollable`
                    // flips so rapid progress ticks update the image in place.
                    let scroll_ref_load = scroll_ref_well;
                    let owner_load = nsh_core::prelude::Owner::current();
                    let img_el = view()
                        .relative()
                        .w(move || {
                            let w = compute_preview_presentation(
                                preview_size_sig.get(),
                                well_w,
                                PREVIEW_WELL_H,
                            )
                            .map_or(well_w as f32, |p| p.width);
                            px(w)
                        })
                        .h(move || {
                            let h = compute_preview_presentation(
                                preview_size_sig.get(),
                                well_w,
                                PREVIEW_WELL_H,
                            )
                            .map_or(PREVIEW_WELL_H as f32, |p| p.height);
                            px(h)
                        })
                        .child(
                            image(move || {
                                settled_preview_src
                                    .get()
                                    .unwrap_or_else(transparent_1x1_src)
                            })
                            .absolute()
                            .inset_0()
                            .size_full()
                            .object_fit(ResizeMode::Contain),
                        )
                        .child(
                            image(move || {
                                preview_src_sig.get().unwrap_or_else(transparent_1x1_src)
                            })
                            .test_id("scroll-hud-preview-image")
                            .size_full()
                            .object_fit(ResizeMode::Contain)
                            .on_load(
                                move |_: &nsh_core::geometry::Size<
                                    nsh_core::geometry::DevicePixels,
                                >| {
                                    if !owner_load.is_live() {
                                        return;
                                    }
                                    if let Some(cur) = preview_src_sig.get_untracked() {
                                        settled_preview_src.set(Some(cur));
                                    }
                                    if phase_sig.get_untracked() == ScrollPhase::Capturing
                                        && is_scrollable_sig.get_untracked()
                                    {
                                        scroll_ref_load.scroll_to_end(false);
                                    }
                                },
                            ),
                        );

                    if scrollable {
                        scroll()
                            .test_id("scroll-hud-preview-scroll")
                            .window_drag(false)
                            .element_ref(&scroll_ref_well)
                            .w_full()
                            .h(px(PREVIEW_WELL_H as f32))
                            .child(
                                view()
                                    .w_full()
                                    .py(px(4.0))
                                    .flex()
                                    .flex_row()
                                    .justify_center()
                                    .child(img_el),
                            )
                            .into_element()
                    } else {
                        img_el.into_element()
                    }
                }))
                .child(when(
                    move || mismatch_sig.get() && phase_sig.get() == ScrollPhase::Capturing,
                    move || {
                        view()
                            .test_id("scroll-hud-too-fast")
                            .absolute()
                            .left(px(0.0))
                            .right(px(0.0))
                            .bottom(px(0.0))
                            .px(px(8.0))
                            .py(px(6.0))
                            .bg(move || {
                                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).bg)
                            })
                            .child(
                                text(move || {
                                    let lang = resolve_language(settings_sig.get().language);
                                    strings(lang).scroll_too_fast
                                })
                                .text_xs()
                                .text_color(move || SurfaceTheme::hsla(0xF59E0BFF)),
                            )
                    },
                )),
        )
        // 2. Metrics row + phase-aware controls
        .child(
            view()
                .flex_shrink_0()
                .w_full()
                .h(px(CONTROLS_H as f32))
                .flex()
                .flex_col()
                .gap(px(FOOTER_GAP as f32))
                .child(
                    view()
                        .w_full()
                        .h(px(METRICS_H as f32))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            view()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .overflow_hidden()
                                .child(
                                    view()
                                        .flex_shrink_0()
                                        .w(px(7.0))
                                        .h(px(7.0))
                                        .rounded_full()
                                        .bg(move || {
                                            let dot_color = if error_sig.get().is_some() {
                                                0xF87171FF
                                            } else {
                                                match phase_sig.get() {
                                                    ScrollPhase::Capturing => {
                                                        if mismatch_sig.get() {
                                                            0xF59E0BFF
                                                        } else {
                                                            0xEF4444FF
                                                        }
                                                    }
                                                    ScrollPhase::Paused => 0xF59E0BFF,
                                                    ScrollPhase::Completed => 0x34C759FF,
                                                }
                                            };
                                            SurfaceTheme::hsla(dot_color)
                                        }),
                                )
                                .child(
                                    text(move || {
                                        let lang = resolve_language(settings_sig.get().language);
                                        format_status_line(
                                            lang,
                                            phase_sig.get(),
                                            size_sig.get(),
                                            0,
                                            mismatch_sig.get(),
                                            exporting_sig.get(),
                                            error_sig.get().as_deref(),
                                        )
                                    })
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_xs()
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_color(move || {
                                        let theme = SurfaceTheme::resolve(theme_pref_sig.get());
                                        if error_sig.get().is_some() {
                                            SurfaceTheme::hsla(0xF87171FF)
                                        } else {
                                            SurfaceTheme::hsla(theme.ink_primary)
                                        }
                                    }),
                                ),
                        )
                        .child(
                            text(move || format_resolution(size_sig.get()))
                                .test_id("scroll-hud-resolution")
                                .flex_shrink_0()
                                .font_family("Menlo")
                                .text_xs()
                                .whitespace_nowrap()
                                .text_color(move || {
                                    SurfaceTheme::hsla(
                                        SurfaceTheme::resolve(theme_pref_sig.get()).ink_muted,
                                    )
                                }),
                        ),
                )
                .child(
                    view()
                        .w_full()
                        .h(px(ACTIONS_H as f32))
                        .flex()
                        .flex_row()
                        .items_center()
                        .justify_end()
                        .child(build_controls_cluster(bridge, state)),
                ),
        )
        .into_element()
}

fn build_controls_cluster(bridge: AppBridge, state: ScrollHudState) -> AnyElement {
    let phase_sig = state.phase;
    let bridge_dyn = bridge;
    let state_dyn = state;

    view()
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .child(dynamic(move || {
            if phase_sig.get() == ScrollPhase::Completed {
                build_review_controls(bridge_dyn.clone(), state_dyn.clone())
            } else {
                build_capturing_controls(bridge_dyn.clone(), state_dyn.clone())
            }
        }))
        .into_element()
}

fn build_capturing_controls(bridge: AppBridge, state: ScrollHudState) -> AnyElement {
    let settings_sig = bridge.settings_signal();
    let theme_pref_sig = bridge.theme_pref_signal();
    let phase_sig = state.phase;

    let state_pause = state.clone();
    let state_cancel = state.clone();
    let bridge_cancel = bridge.clone();
    let state_done = state;

    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        // Pause / Resume icon button
        .child(
            view().window_drag(false).child(
                button()
                    .test_id("scroll-hud-pause-btn")
                    .cursor(Cursor::Pointer)
                    .w(px(metrics::CAPSULE_BTN_SIZE))
                    .h(px(metrics::CAPSULE_BTN_SIZE))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                    .accessibility_label(move || {
                        let lang = resolve_language(settings_sig.get().language);
                        Some(nsh_core::prelude::SharedString::from(
                            if phase_sig.get() == ScrollPhase::Paused {
                                resume_label(lang)
                            } else {
                                pause_label(lang)
                            },
                        ))
                    })
                    .hover(move |s| {
                        s.bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).hover_bg)
                        })
                    })
                    .active(move |s| {
                        s.bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).press_bg)
                        })
                    })
                    .focus_visible(|s| {
                        s.border_1().border_color(move || {
                            SurfaceTheme::hsla(
                                SurfaceTheme::resolve(theme_pref_sig.get()).hairline_active,
                            )
                        })
                    })
                    .tooltip(text(move || {
                        let lang = resolve_language(settings_sig.get().language);
                        if phase_sig.get() == ScrollPhase::Paused {
                            resume_label(lang)
                        } else {
                            pause_label(lang)
                        }
                    }))
                    .on_press(move |_: &()| {
                        state_pause.toggle_pause();
                    })
                    .child(
                        image(move || {
                            let theme = SurfaceTheme::resolve(theme_pref_sig.get());
                            if phase_sig.get() == ScrollPhase::Paused {
                                stroke_icon(ICON_PLAY, theme.ink_primary, 14)
                            } else {
                                stroke_icon(ICON_PAUSE, theme.ink_primary, 14)
                            }
                        })
                        .w(px(14.0))
                        .h(px(14.0)),
                    ),
            ),
        )
        // Cancel button (Esc)
        .child(hud_icon_btn(
            ICON_CLOSE,
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).sc_exit
            },
            move || state_cancel.cancel_and_close(&bridge_cancel),
        ))
        // Primary CTA: Done (stops stream & enters review)
        .child(hud_primary_btn(
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                done_label(lang)
            },
            move || state_done.finish_capture(),
        ))
        .into_element()
}

fn build_review_controls(bridge: AppBridge, state: ScrollHudState) -> AnyElement {
    let settings_sig = bridge.settings_signal();
    let theme_pref_sig = bridge.theme_pref_signal();

    let state_pin = state.clone();
    let bridge_pin = bridge.clone();
    let state_save = state.clone();
    let bridge_save = bridge.clone();
    let state_close = state.clone();
    let bridge_close = bridge.clone();
    let state_copy = state;
    let bridge_copy = bridge;

    view()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        // Pin to screen (P)
        .child(hud_icon_btn(
            ICON_PIN,
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).tip_pin
            },
            move || state_pin.pin_and_close(bridge_pin.clone()),
        ))
        // Save PNG (Cmd+S)
        .child(hud_icon_btn(
            ICON_DOWNLOAD,
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).tip_save
            },
            move || state_save.save_and_close(bridge_save.clone()),
        ))
        // Close (Esc)
        .child(hud_icon_btn(
            ICON_CLOSE,
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).sc_exit
            },
            move || state_close.cancel_and_close(&bridge_close),
        ))
        // Primary CTA: Copy to Clipboard (Enter / Cmd+C)
        .child(hud_primary_btn(
            theme_pref_sig,
            move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).tb_copy
            },
            move || state_copy.copy_and_close(bridge_copy.clone()),
        ))
        .into_element()
}

fn hud_icon_btn(
    icon: IconMask,
    theme_pref_sig: ReadSignal<apus_core::settings::ThemePreference>,
    tip: impl Fn() -> &'static str + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    button()
        .accessibility_label(move || Some(nsh_core::prelude::SharedString::from(tip())))
        .flex_shrink_0()
        .cursor(Cursor::Pointer)
        .w(px(metrics::CAPSULE_BTN_SIZE))
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .hover(move |s| {
            s.bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).hover_bg))
        })
        .active(move |s| {
            s.bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).press_bg))
        })
        .focus_visible(|s| {
            s.border_1().border_color(move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).hairline_active)
            })
        })
        .tooltip(text(tip))
        .on_press(move |_: &()| on_press())
        .child(
            image(move || {
                let theme = SurfaceTheme::resolve(theme_pref_sig.get());
                stroke_icon(icon, theme.ink_primary, 14)
            })
            .w(px(14.0))
            .h(px(14.0)),
        )
        .into_element()
}

fn hud_primary_btn(
    theme_pref_sig: ReadSignal<apus_core::settings::ThemePreference>,
    label: impl Fn() -> &'static str + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> AnyElement {
    button()
        .accessibility_label(move || Some(nsh_core::prelude::SharedString::from(label())))
        .flex_shrink_0()
        .cursor(Cursor::Pointer)
        .h(px(metrics::CAPSULE_BTN_SIZE))
        .px(px(10.0))
        .rounded(px(metrics::CAPSULE_INNER_RADIUS))
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).cta_bg))
        .hover(move |s| {
            s.bg(move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).cta_hover_bg)
            })
        })
        .active(move |s| {
            s.bg(move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).cta_press_bg)
            })
        })
        .focus_visible(|s| {
            s.border_1().border_color(move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).hairline_active)
            })
        })
        .flex()
        .items_center()
        .justify_center()
        .on_press(move |_: &()| on_press())
        .child(
            text(label)
                .text_xs()
                .whitespace_nowrap()
                .text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref_sig.get()).cta_ink)
                }),
        )
        .into_element()
}

fn handle_hud_key_down(event: &KeyEvent, bridge: &AppBridge, state: &ScrollHudState) {
    let cmd = event.modifiers.cmd;
    let phase = state.phase.get_untracked();
    match event.key.as_str() {
        "Escape" => state.cancel_and_close(bridge),
        "Enter" => match phase {
            ScrollPhase::Capturing | ScrollPhase::Paused => state.finish_capture(),
            ScrollPhase::Completed => state.copy_and_close(bridge.clone()),
        },
        " " | "space" if phase != ScrollPhase::Completed => state.toggle_pause(),
        "c" | "C" if cmd && phase == ScrollPhase::Completed => {
            state.copy_and_close(bridge.clone());
        }
        "s" | "S" if cmd && phase == ScrollPhase::Completed => {
            state.save_and_close(bridge.clone());
        }
        "p" | "P" if !cmd && phase == ScrollPhase::Completed => {
            state.pin_and_close(bridge.clone());
        }
        _ => {}
    }
}

fn format_resolution(size: PhysicalSize) -> String {
    if size.width == 0 || size.height == 0 {
        String::new()
    } else {
        format!("{} × {}", size.width, size.height)
    }
}

fn format_status_line(
    lang: ResolvedLanguage,
    phase: ScrollPhase,
    _size: PhysicalSize,
    _frames: usize,
    _mismatch: bool,
    exporting: bool,
    error: Option<&str>,
) -> String {
    let t = strings(lang);
    if let Some(err) = error {
        return err.to_string();
    }
    if exporting {
        return t.rec_saving.to_string();
    }
    match phase {
        ScrollPhase::Capturing => capturing_label(lang),
        ScrollPhase::Paused => paused_label(lang),
        ScrollPhase::Completed => completed_label(lang),
    }
    .to_string()
}

const fn done_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_done
}

const fn pause_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_pause_tip
}

const fn resume_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_resume_tip
}

const fn capturing_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_scrolling
}

const fn paused_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_paused
}

const fn completed_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_ready
}

const fn waiting_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_waiting_hint
}

#[cfg(test)]
mod tests {
    use apus_core::image::RgbaImageData;

    use super::*;
    use crate::scroll::pipeline::ScrollProgress;
    use crate::scroll::pipeline::{HUD_HEIGHT, HUD_MARGIN, fitted_logical_size, rects_overlap};
    use apus_core::settings::{AppSettings, LanguagePreference};
    use nsh_core::prelude::{Component, NoEvent, Scope};
    use nsh_engine::EngineConfig;

    fn display() -> LogicalRect {
        LogicalRect::new(0.0, 0.0, 1440.0, 900.0)
    }

    #[test]
    fn hud_prefers_right_side_pane_when_it_fits() {
        let display = LogicalRect::new(100.0, 40.0, 1440.0, 900.0);
        let sel = LogicalRect::new(100.0, 80.0, 500.0, 200.0);
        let hud = compute_scroll_hud_bounds(display, sel);
        let sel_global =
            LogicalRect::new(display.x + sel.x, display.y + sel.y, sel.width, sel.height);
        assert_eq!(hud.width, HUD_WIDTH);
        assert_eq!(hud.height, HUD_HEIGHT);
        assert!(hud.x >= sel_global.max_x());
        assert!(hud.y >= display.y);
        assert!(hud.max_y() <= display.max_y());
        assert!(!rects_overlap(hud, sel_global));
    }

    #[test]
    fn hud_moves_left_when_right_edge_is_blocked() {
        let sel = LogicalRect::new(980.0, 100.0, 420.0, 400.0);
        let hud = compute_scroll_hud_bounds(display(), sel);
        let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
        assert!(hud.max_x() <= sel_global.x);
        assert!(!rects_overlap(hud, sel_global));
    }

    #[test]
    fn hud_moves_below_when_sides_are_blocked() {
        let sel = LogicalRect::new(100.0, 20.0, 1240.0, 350.0);
        let hud = compute_scroll_hud_bounds(display(), sel);
        let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
        assert!(hud.y >= sel_global.max_y());
        assert!(!rects_overlap(hud, sel_global));
        assert!(hud.x >= HUD_MARGIN);
        assert!(hud.max_x() <= display().max_x() - HUD_MARGIN + 0.5);
    }

    #[test]
    fn guide_bounds_outset_by_two_points_on_each_side() {
        let disp = LogicalRect::new(100.0, 50.0, 1440.0, 900.0);
        let region = LogicalRect::new(20.0, 30.0, 300.0, 400.0);
        let guide = compute_scroll_guide_bounds(disp, region);
        assert_eq!(guide.x, 118.0);
        assert_eq!(guide.y, 78.0);
        assert_eq!(guide.width, 304.0);
        assert_eq!(guide.height, 404.0);
    }

    #[test]
    fn fitted_preview_keeps_aspect_inside_the_well() {
        let well_w = HUD_WIDTH - HUD_CHROME_PAD * 2.0;
        let (w, h) =
            fitted_logical_size(PhysicalSize::new(100, 800), well_w, PREVIEW_WELL_H).expect("size");
        assert!(f64::from(h) <= PREVIEW_WELL_H + 0.1);
        assert!(f64::from(w) <= well_w + 0.1);
        let aspect = f64::from(w) / f64::from(h);
        assert!((aspect - 100.0 / 800.0).abs() < 0.02);

        // Tall scroll capture switches to readable width-fitted scrollable presentation.
        let tall =
            compute_preview_presentation(PhysicalSize::new(600, 9000), well_w, PREVIEW_WELL_H)
                .expect("tall presentation");
        assert!(tall.scrollable);
        assert!(f64::from(tall.width) >= 140.0);
        assert!(f64::from(tall.height) > PREVIEW_WELL_H);
        let tall_aspect = f64::from(tall.width) / f64::from(tall.height);
        assert!((tall_aspect - 600.0 / 9000.0).abs() < 0.01);

        // A moderately tall preview that still fits at readable width must scroll
        // once width-fitting makes it taller than the well.
        let medium =
            compute_preview_presentation(PhysicalSize::new(400, 800), well_w, PREVIEW_WELL_H)
                .expect("medium presentation");
        assert!(medium.scrollable);
        assert!((f64::from(medium.width) - well_w).abs() < 1.0);
        assert!(f64::from(medium.height) > PREVIEW_WELL_H);
    }

    #[test]
    fn status_line_formats_phase_without_clipping_metrics_into_the_warning() {
        let sz = PhysicalSize::new(800, 2400);
        let cap = format_status_line(
            ResolvedLanguage::En,
            ScrollPhase::Capturing,
            sz,
            5,
            true,
            false,
            None,
        );
        assert_eq!(cap, "Scrolling");
        assert!(!cap.contains("Scroll slower"));
        assert!(!cap.contains("800"));
        assert_eq!(format_resolution(sz), "800 × 2400");

        let done = format_status_line(
            ResolvedLanguage::En,
            ScrollPhase::Completed,
            sz,
            5,
            false,
            false,
            None,
        );
        assert_eq!(done, "Ready");
    }

    struct HeadlessScrollHudFixture;

    impl Component for HeadlessScrollHudFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let seed = RgbaImageData {
                size: PhysicalSize::new(64, 128),
                rgba: vec![200_u8; 64 * 128 * 4],
            };
            let pipeline = ScrollPipeline::with_seed_frame(seed.clone());
            let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
            state.apply_progress(ScrollProgress {
                size: seed.size,
                frames: 3,
                mismatch: false,
                edge_top: false,
                preview: Some(seed),
            });
            scroll_hud_content(bridge, state)
        }
    }

    #[test]
    fn headless_scroll_hud_renders_metrics_and_transitions_to_review()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessScrollHudFixture,
            >()))?;

        app.wait_for("Scrolling")?;
        app.wait_for("id:scroll-hud-resolution")?;
        app.wait_for("64 × 128")?;
        app.wait_for("Done")?;
        app.press("Done")?;
        app.wait_for("Ready")?;
        app.wait_for("64 × 128")?;
        app.wait_for("Copy")?;
        Ok(())
    }

    struct HeadlessTallScrollHudFixture;

    impl Component for HeadlessTallScrollHudFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::SimplifiedChinese,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let tall = RgbaImageData {
                size: PhysicalSize::new(400, 4000),
                rgba: vec![180_u8; 400 * 4000 * 4],
            };
            let pipeline = ScrollPipeline::with_seed_frame(tall.clone());
            let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
            state.apply_progress(ScrollProgress {
                size: PhysicalSize::new(1280, 24500),
                frames: 42,
                mismatch: true,
                edge_top: false,
                preview: Some(tall),
            });
            scroll_hud_content(bridge, state)
        }
    }

    #[test]
    fn headless_tall_scroll_hud_uses_scroll_preview_and_keeps_controls_visible()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessTallScrollHudFixture,
            >()))?;

        app.wait_for("id:scroll-hud-preview-scroll")?;
        app.wait_for("id:scroll-hud-too-fast")?;
        app.wait_for("滚动过快，请放慢并回滚一点")?;
        app.wait_for("1280 × 24500")?;
        app.wait_for("完成")?;
        app.press("完成")?;
        app.wait_for("复制")?;
        app.wait_for("id:scroll-hud-preview-scroll")?;
        app.wait_for("400 × 4000")?;
        app.wait_for_gone("id:scroll-hud-too-fast", std::time::Duration::from_secs(1))?;
        Ok(())
    }

    struct HeadlessMismatchLatchFixture;

    impl Component for HeadlessMismatchLatchFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let seed = RgbaImageData {
                size: PhysicalSize::new(160, 240),
                rgba: vec![90_u8; 160 * 240 * 4],
            };
            let pipeline = ScrollPipeline::with_seed_frame(seed.clone());
            let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
            state.apply_progress(ScrollProgress {
                size: seed.size,
                frames: 4,
                mismatch: true,
                edge_top: false,
                preview: Some(seed.clone()),
            });

            let step = std::cell::Cell::new(0_u8);
            let state_step = state.clone();
            view()
                .relative()
                .size_full()
                .child(scroll_hud_content(bridge, state))
                .child(
                    view()
                        .test_id("scroll-test-clear-mismatch-frame")
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(px(40.0))
                        .h(px(24.0))
                        .on_press(move || {
                            let next = step.get().saturating_add(1);
                            step.set(next);
                            if next == 1 {
                                state_step.apply_progress(ScrollProgress {
                                    size: seed.size,
                                    frames: 4,
                                    mismatch: false,
                                    edge_top: false,
                                    preview: None,
                                });
                            } else {
                                state_step.apply_progress(ScrollProgress {
                                    size: PhysicalSize::new(160, 300),
                                    frames: 5,
                                    mismatch: false,
                                    edge_top: false,
                                    preview: None,
                                });
                            }
                        })
                        .child(text("Latch")),
                )
        }
    }

    #[test]
    fn headless_too_fast_banner_stays_until_a_successful_stitch()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessMismatchLatchFixture,
            >()))?;

        app.wait_for("id:scroll-hud-too-fast")?;
        app.wait_for("Scrolling too fast. Slow down and scroll back a little.")?;
        app.press("id:scroll-test-clear-mismatch-frame")?;
        app.wait_for("id:scroll-hud-too-fast")?;
        app.press("id:scroll-test-clear-mismatch-frame")?;
        app.wait_for_gone("id:scroll-hud-too-fast", std::time::Duration::from_secs(1))?;
        Ok(())
    }

    struct HeadlessReviewPreviewFixture;

    impl Component for HeadlessReviewPreviewFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let tall = RgbaImageData {
                size: PhysicalSize::new(400, 4000),
                rgba: vec![160_u8; 400 * 4000 * 4],
            };
            let pipeline = ScrollPipeline::with_seed_frame(tall.clone());
            let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
            state.apply_progress(ScrollProgress {
                size: PhysicalSize::new(400, 4000),
                frames: 8,
                mismatch: false,
                edge_top: false,
                preview: Some(tall),
            });
            state.finish_capture();

            let state_late = state.clone();
            view()
                .relative()
                .size_full()
                .child(scroll_hud_content(bridge, state))
                .child(
                    view()
                        .test_id("scroll-test-late-tail-preview")
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(px(40.0))
                        .h(px(24.0))
                        .on_press(move || {
                            let tail = RgbaImageData {
                                size: PhysicalSize::new(284, 380),
                                rgba: vec![40_u8; 284 * 380 * 4],
                            };
                            state_late.apply_progress(ScrollProgress {
                                size: PhysicalSize::new(400, 4000),
                                frames: 8,
                                mismatch: false,
                                edge_top: false,
                                preview: Some(tail),
                            });
                        })
                        .child(text("Tail")),
                )
        }
    }

    #[test]
    fn headless_review_preview_ignores_late_tail_frames_and_stays_scrollable()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                HeadlessReviewPreviewFixture,
            >()))?;

        app.wait_for("Ready")?;
        app.wait_for("400 × 4000")?;
        app.wait_for("id:scroll-hud-preview-scroll")?;
        app.press("id:scroll-test-late-tail-preview")?;
        app.wait_for("id:scroll-hud-preview-scroll")?;
        app.wait_for("400 × 4000")?;
        Ok(())
    }

    #[test]
    fn headless_scroll_hud_updates_preview_image_in_place_without_remount()
    -> Result<(), Box<dyn std::error::Error>> {
        use nsh_core::{MountItem, prelude::*};
        use std::sync::{Arc, Mutex};

        struct LivePreviewFixture;
        impl Component for LivePreviewFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let settings = AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                };
                let bridge = AppBridge::headless(settings);
                let f1 = RgbaImageData {
                    size: PhysicalSize::new(160, 128),
                    rgba: vec![255_u8; 160 * 128 * 4],
                };
                let pipeline = ScrollPipeline::with_seed_frame(f1.clone());
                let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
                state.apply_progress(ScrollProgress {
                    size: f1.size,
                    frames: 1,
                    mismatch: false,
                    edge_top: false,
                    preview: Some(f1),
                });

                let step = std::cell::Cell::new(1_u8);
                let state_step = state.clone();

                view()
                    .relative()
                    .size_full()
                    .child(scroll_hud_content(bridge, state))
                    .child(
                        view()
                            .test_id("scroll-test-next-frame")
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w(px(40.0))
                            .h(px(24.0))
                            .on_press(move || {
                                let next = step.get().saturating_add(1);
                                step.set(next);
                                let (w, h, fill, frames) = match next {
                                    2 => (160, 180, 120_u8, 2),
                                    3 => (400, 4000, 60_u8, 3),
                                    _ => (400, 4400, 90_u8, 4),
                                };
                                let frame = RgbaImageData {
                                    size: PhysicalSize::new(w, h),
                                    rgba: vec![fill; (w as usize) * (h as usize) * 4],
                                };
                                state_step.apply_progress(ScrollProgress {
                                    size: frame.size,
                                    frames,
                                    mismatch: false,
                                    edge_top: false,
                                    preview: Some(frame),
                                });
                            })
                            .child(text("Step")),
                    )
            }
        }

        let updates: Arc<Mutex<Vec<(nsh_core::NodeId, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let updates_obs = Arc::clone(&updates);

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                LivePreviewFixture,
            >()))?;
        app.wait_for("id:scroll-hud-preview-image")?;
        let non_scroll_id = app.screen().id("id:scroll-hud-preview-image")?;

        app.observe(move |_, batch| {
            for item in &batch.items {
                if let MountItem::Image {
                    id,
                    source: Some(src),
                    ..
                } = item
                    && src.data.is_some()
                    && let Ok(mut g) = updates_obs.lock()
                    && g.last().map(|(_, u)| u.as_str()) != Some(&*src.uri)
                {
                    g.push((*id, src.uri.to_string()));
                }
            }
        });

        app.press("id:scroll-test-next-frame")?;
        app.wait_for("160 × 180")?;
        assert_eq!(
            app.screen().id("id:scroll-hud-preview-image")?,
            non_scroll_id,
            "non-scrollable preview updates must reuse the same image node without remounting"
        );

        app.press("id:scroll-test-next-frame")?;
        app.wait_for("id:scroll-hud-preview-scroll")?;
        let scroll_img_id = app.screen().id("id:scroll-hud-preview-image")?;
        app.press("id:scroll-test-next-frame")?;
        app.wait_for("400 × 4400")?;
        assert_eq!(
            app.screen().id("id:scroll-hud-preview-image")?,
            scroll_img_id,
            "scrollable preview updates must reuse the same image node without remounting"
        );

        let seen = updates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(
            seen.iter().filter(|(id, _)| *id == non_scroll_id).count() >= 1
                && seen.iter().filter(|(id, _)| *id == scroll_img_id).count() >= 1,
            "expected distinct image URI updates on both non-scrollable and scrollable nodes, got {seen:?}"
        );
        Ok(())
    }

    #[test]
    fn scroll_hud_pause_button_has_reactive_accessibility_label()
    -> Result<(), Box<dyn std::error::Error>> {
        use apus_core::settings::LanguagePreference;

        struct A11yFixture;
        impl Component for A11yFixture {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = AppBridge::headless(AppSettings {
                    language: LanguagePreference::English,
                    ..AppSettings::default()
                });
                let bridge_switch = bridge.clone();
                let frame = RgbaImageData {
                    size: PhysicalSize::new(160, 120),
                    rgba: vec![80_u8; 160 * 120 * 4],
                };
                let state = ScrollHudState::new(
                    ScrollPipeline::with_seed_frame(frame),
                    1.0,
                    LogicalPoint::new(100.0, 100.0),
                );
                view()
                    .relative()
                    .size_full()
                    .child(scroll_hud_content(bridge, state))
                    .child(
                        button()
                            .test_id("scroll-test-switch-zh")
                            .absolute()
                            .top(px(0.0))
                            .left(px(0.0))
                            .w(px(40.0))
                            .h(px(24.0))
                            .on_press(move || {
                                bridge_switch.update_settings(|s| {
                                    s.language = LanguagePreference::SimplifiedChinese;
                                });
                            })
                            .child(text("ZH")),
                    )
            }
        }

        let mut app =
            nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                A11yFixture,
            >()))?;
        app.wait_for("id:scroll-hud-pause-btn")?;

        let en_node = app
            .screen()
            .accessibility(Some("id:scroll-hud-pause-btn"))?
            .expect("pause button accessibility node");
        assert_eq!(
            en_node.label.as_deref(),
            Some(pause_label(ResolvedLanguage::En))
        );

        app.press("id:scroll-test-switch-zh")?;
        let zh_label = pause_label(ResolvedLanguage::ZhCn);
        app.wait_for(&format!("label:{zh_label}"))?;
        let zh_node = app
            .screen()
            .accessibility(Some("id:scroll-hud-pause-btn"))?
            .expect("pause button accessibility node after language switch");
        assert_eq!(zh_node.label.as_deref(), Some(zh_label));

        app.press("id:scroll-hud-pause-btn")?;
        let zh_resume = resume_label(ResolvedLanguage::ZhCn);
        app.wait_for(&format!("label:{zh_resume}"))?;
        Ok(())
    }
}
