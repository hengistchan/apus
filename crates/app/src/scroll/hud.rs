//! Floating Scroll Capture HUD view, phase-aware controls, and keyboard shortcuts.

use apus_core::coords::PhysicalSize;
use apus_core::settings::ResolvedLanguage;
use nsh_base::button;
use nsh_core::element::desktop::current_window;
use nsh_core::element::{ComponentBuilder, ImageSrc};
use nsh_core::prelude::{
    AnyElement, Cursor, Element, Interactive, IntoElement, KeyEvent, MacOsBackdrop,
    MacOsBackdropBlending, MacOsBackdropMaterial, MacOsBackdropState, ParentElement, ReadSignal,
    ResizeMode, Signal, Styled, cleanup, computed, dynamic, effect, element_ref, image, px, scroll,
    signal, text, view, when,
};

use super::state::ScrollHudState;
use crate::bridge::AppBridge;
use crate::i18n::{resolve_language, strings};
use crate::icons::{
    ICON_CLOSE, ICON_DOWNLOAD, ICON_PAUSE, ICON_PIN, ICON_PLAY, IconMask, stroke_icon,
};
use crate::scroll::pipeline::{
    ACTIONS_H, CARD_GAP, CONTROLS_H, FOOTER_GAP, HUD_CHROME_PAD, HUD_OUTER_RADIUS, HUD_WIDTH,
    METRICS_H, PREVIEW_WELL_H, ScrollPhase, compute_preview_presentation,
};
use crate::theme::{SurfaceTheme, metrics, reduced_transparency_enabled};
use crate::ui::transparent_1x1_src;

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

pub(super) fn handle_hud_key_down(event: &KeyEvent, bridge: &AppBridge, state: &ScrollHudState) {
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

pub(super) fn format_resolution(size: PhysicalSize) -> String {
    if size.width == 0 || size.height == 0 {
        String::new()
    } else {
        format!("{} × {}", size.width, size.height)
    }
}

pub(super) fn format_status_line(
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

pub(super) const fn done_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_done
}

pub(super) const fn pause_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_pause_tip
}

pub(super) const fn resume_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_resume_tip
}

pub(super) const fn capturing_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_scrolling
}

pub(super) const fn paused_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_paused
}

pub(super) const fn completed_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_status_ready
}

pub(super) const fn waiting_label(lang: ResolvedLanguage) -> &'static str {
    strings(lang).scroll_waiting_hint
}
