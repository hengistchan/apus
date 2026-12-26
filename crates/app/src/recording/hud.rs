//! Floating draggable recording control capsule (`WindowKind::Panel`) and
//! its status, audio meter, effect toggle, and action button views.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apus_core::coords::LogicalRect;
use apus_core::recording::{RecordingOptions, format_recording_duration};
use apus_core::settings::{AppSettings, ThemePreference};
use apus_platform::PermissionStatus;
use nsh_base::button;
use nsh_core::desktop::{WindowKind, WindowPosition};
use nsh_core::element::ComponentBuilder;
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::{
    AnyElement, FontWeight, Interactive, IntoElement, Owner, ParentElement, ReadSignal,
    SharedString, Signal, Styled, blocking, on_key, point, px, relative, rgba, signal, size, text,
    timer, view, when,
};

use super::session::{ElapsedTracker, HudState, normalize_mic_level};
use crate::bridge::{AppBridge, RecordingSession};
use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_CLICK, ICON_CLOSE, ICON_KEYBOARD, ICON_PAUSE, ICON_PLAY, reactive_icon};
use crate::theme::{SurfaceTheme, floating_capsule_shadow_for, metrics, reduced_motion_enabled};

pub(super) const HUD_WIDTH: f64 = 512.0;
pub(super) const HUD_HEIGHT: f64 = 44.0;
const MIC_METER_W: f32 = 24.0;
const MIC_METER_H: f32 = 4.0;

/// Computes the global top-left rectangle for the floating Recording HUD
/// positioned cleanly beneath (or above) the recorded selection.
#[must_use]
pub fn compute_recording_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let local_x = (sel_rect.x + sel_rect.width * 0.5 - HUD_WIDTH * 0.5)
        .clamp(8.0, (display_bounds.width - HUD_WIDTH - 8.0).max(8.0));
    let below_y = sel_rect.max_y() + 10.0;
    let local_y = if below_y + HUD_HEIGHT + 8.0 <= display_bounds.height {
        below_y
    } else if sel_rect.y - HUD_HEIGHT - 10.0 >= 8.0 {
        sel_rect.y - HUD_HEIGHT - 10.0
    } else {
        (display_bounds.height - HUD_HEIGHT - 16.0).max(8.0)
    };
    LogicalRect::new(
        display_bounds.x + local_x,
        display_bounds.y + local_y,
        HUD_WIDTH,
        HUD_HEIGHT,
    )
}

/// Renders the draggable borderless Floating Control Capsule (`WindowKind::Panel`).
pub(super) fn floating_hud_window(session: &RecordingSession, state: HudState) -> AnyElement {
    let hud_bounds = compute_recording_hud_bounds(session.display.bounds, session.region);

    let mut attrs = crate::window_presets::floating_panel(false);
    let focus_for_countdown = state.countdown_remaining.get_untracked().is_some();
    if focus_for_countdown {
        // Activate and focus during the pre-recording countdown so `Esc` can
        // cancel cleanly even while Apus runs in `ActivationPolicy::Accessory`.
        attrs.activate = Some(true);
    }

    let bridge_close = state.bridge.clone();

    desktop_window()
        .id(format!("apus-recording-hud-{}", session.id))
        .kind(WindowKind::Panel)
        .default_position(WindowPosition::At(point(
            px(hud_bounds.x as f32),
            px(hud_bounds.y as f32),
        )))
        .default_size(size(
            px(hud_bounds.width as f32),
            px(hud_bounds.height as f32),
        ))
        .attributes(attrs)
        .on_open_change(move |e| {
            if !e.open {
                bridge_close.close_recording();
            }
        })
        .content(move || {
            if focus_for_countdown {
                nsh_core::element::desktop::current_window().focus();
            }
            hud_capsule_content(state.clone())
        })
        .into_element()
}

/// Renders the floating Recording HUD capsule content (directly mountable in headless tests).
#[must_use]
pub fn recording_hud_content(bridge: AppBridge, initial_options: RecordingOptions) -> AnyElement {
    let state = HudState {
        bridge,
        initial_options,
        elapsed_secs: signal(0u64),
        pulse_on: signal(true),
        is_paused: signal(false),
        mic_level: signal(0.0_f32),
        countdown_remaining: signal(None),
        recording_error: signal(None),
        options_sig: signal(initial_options),
        show_click_highlight: signal(initial_options.show_click_highlight),
        show_keystrokes: signal(initial_options.show_keystrokes),
        active_handle: Arc::new(Mutex::new(None)),
        elapsed_tracker: Arc::new(Mutex::new(ElapsedTracker::default())),
        is_paused_flag: Arc::new(AtomicBool::new(false)),
    };
    hud_capsule_content(state)
}

fn hud_capsule_content(state: HudState) -> AnyElement {
    let bridge = state.bridge.clone();

    // Window-scoped keyboard shortcuts for the active HUD.
    {
        let b = bridge.clone();
        on_key("escape", move |_| b.close_recording());
    }
    {
        let b = bridge.clone();
        on_key("enter", move |_| b.stop_recording());
    }
    {
        let b = bridge.clone();
        on_key("mod+s", move |_| b.stop_recording());
    }

    let settings_sig = bridge.settings_signal();
    let theme_pref = bridge.theme_pref_signal();
    let hud_notice: Signal<Option<String>> = signal(None);

    let left_cluster = hud_left_cluster(&state, settings_sig, theme_pref, hud_notice);
    let (clicks_toggle, keys_toggle) =
        hud_effect_toggles(&state, settings_sig, theme_pref, hud_notice);
    let (pause_btn, cancel_btn, stop_btn) = hud_action_buttons(&state, settings_sig, theme_pref);

    view()
        .size_full()
        .window_drag(true)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .gap(px(8.0))
        .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
        .overflow_hidden()
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .style_with(move |s| {
            s.shadow(floating_capsule_shadow_for(
                SurfaceTheme::resolve(theme_pref.get()).is_dark,
            ))
        })
        .child(left_cluster)
        .child(
            view()
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(clicks_toggle)
                .child(keys_toggle)
                .child(pause_btn)
                .child(cancel_btn)
                .child(stop_btn),
        )
        .into_element()
}

/// Left cluster: status dot (pulsing red or steady amber pause bars) + elapsed
/// MM:SS timer & format + audio badges (with monochrome mic level meter).
fn hud_left_cluster(
    state: &HudState,
    settings_sig: ReadSignal<AppSettings>,
    theme_pref: ReadSignal<ThemePreference>,
    hud_notice: Signal<Option<String>>,
) -> AnyElement {
    let elapsed_secs = state.elapsed_secs;
    let pulse_on = state.pulse_on;
    let is_paused = state.is_paused;
    let mic_level = state.mic_level;
    let recording_error = state.recording_error;
    let options_sig = state.options_sig;
    let audio = state.initial_options.effective_audio();

    let status_dot = view()
        .test_id("rec-hud-status-dot")
        .w(px(8.0))
        .h(px(8.0))
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .child(when(
            move || !is_paused.get(),
            move || {
                view().w(px(8.0)).h(px(8.0)).rounded(px(4.0)).bg(move || {
                    if pulse_on.get() || reduced_motion_enabled() {
                        SurfaceTheme::hsla(0xEF4444FF)
                    } else {
                        SurfaceTheme::hsla(0xEF444466)
                    }
                })
            },
        ))
        .child(when(
            move || is_paused.get(),
            move || {
                view()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        view()
                            .w(px(2.5))
                            .h(px(8.0))
                            .rounded(px(1.0))
                            .bg(rgba(0xF59E0BFF)),
                    )
                    .child(
                        view()
                            .w(px(2.5))
                            .h(px(8.0))
                            .rounded(px(1.0))
                            .bg(rgba(0xF59E0BFF)),
                    )
            },
        ));

    let mut left_cluster = view()
        .flex_1()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_w_0()
        .overflow_hidden()
        .child(status_dot)
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if let Some(err) = recording_error.get() {
                    format!("{}: {err}", t.rec_error_prefix)
                } else if let Some(note) = hud_notice.get() {
                    note
                } else {
                    let opts = options_sig.get();
                    format!(
                        "{} · {} · {}fps",
                        format_recording_duration(elapsed_secs.get()),
                        opts.format.label(),
                        opts.fps
                    )
                }
            })
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                if recording_error.get().is_some() {
                    SurfaceTheme::hsla(0xF87171FF)
                } else if hud_notice.get().is_some() || is_paused.get() {
                    SurfaceTheme::hsla(0xF59E0BFF)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                }
            })
            .whitespace_nowrap(),
        );

    if audio.capture_system_audio {
        left_cluster = left_cluster.child(
            view()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .flex_shrink_0()
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
                .child(text("SYS").text_xs().text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                })),
        );
    }

    if audio.capture_microphone {
        left_cluster = left_cluster.child(
            view()
                .px(px(5.0))
                .py(px(1.0))
                .rounded(px(4.0))
                .flex_shrink_0()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
                .child(text("MIC").text_xs().text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                }))
                .child(
                    view()
                        .test_id("rec-hud-mic-meter")
                        .w(px(MIC_METER_W))
                        .h(px(MIC_METER_H))
                        .flex_shrink_0()
                        .rounded(px(2.0))
                        .overflow_hidden()
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider)
                        })
                        .child(
                            view()
                                .h_full()
                                .rounded(px(2.0))
                                .w(move || {
                                    let lvl = if is_paused.get() {
                                        0.0
                                    } else {
                                        normalize_mic_level(mic_level.get())
                                    };
                                    relative(lvl)
                                })
                                .bg(move || {
                                    SurfaceTheme::hsla(
                                        SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                    )
                                }),
                        ),
                ),
        );
    }

    left_cluster.into_element()
}

/// Effects quick-toggles (Click Ripples / Keystroke HUD).
fn hud_effect_toggles(
    state: &HudState,
    settings_sig: ReadSignal<AppSettings>,
    theme_pref: ReadSignal<ThemePreference>,
    hud_notice: Signal<Option<String>>,
) -> (AnyElement, AnyElement) {
    let options_sig = state.options_sig;
    let show_click_highlight = state.show_click_highlight;
    let show_keystrokes = state.show_keystrokes;
    let b_keys = state.bridge.clone();
    let owner = Owner::current();

    let clicks_toggle = view().window_drag(false).child(
        button()
            .test_id("rec-hud-clicks")
            .selected(show_click_highlight)
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_click_highlight
            }))
            .on_press(move || {
                let next = !show_click_highlight.get_untracked();
                show_click_highlight.set(next);
                options_sig.update(|o| o.show_click_highlight = next);
            })
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(7.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_click_highlight.get() {
                    SurfaceTheme::hsla(t.active_bg)
                } else {
                    SurfaceTheme::hsla(t.hover_bg)
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(reactive_icon(ICON_CLICK, 12.0, move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_click_highlight.get() {
                    SurfaceTheme::hsla(t.ink_strong)
                } else {
                    SurfaceTheme::hsla(t.ink_muted)
                }
            }))
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_click_highlight
                })
                .text_xs()
                .text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if show_click_highlight.get() {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                }),
            ),
    );

    let b_keys_tip = b_keys.clone();
    let keys_toggle = view().window_drag(false).child(
        button()
            .test_id("rec-hud-keys")
            .selected(show_keystrokes)
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                let ax_ok = b_keys_tip.services.as_ref().is_none_or(|svc| {
                    svc.permissions.accessibility_status() == PermissionStatus::Granted
                });
                if ax_ok {
                    t.rec_keystrokes
                } else {
                    t.rec_keystrokes_denied
                }
            }))
            .on_press(move || {
                if show_keystrokes.get_untracked() {
                    show_keystrokes.set(false);
                    options_sig.update(|o| o.show_keystrokes = false);
                    hud_notice.set(None);
                    return;
                }
                if let Some(services) = b_keys.services.clone()
                    && services.permissions.accessibility_status() != PermissionStatus::Granted
                {
                    let lang = resolve_language(settings_sig.get_untracked().language);
                    hud_notice.set(Some(strings(lang).rec_keystrokes_denied.to_string()));
                    let services_bg = Arc::clone(&services.permissions);
                    b_keys.spawn_detached(async move {
                        let res = blocking(move || services_bg.request_accessibility()).await;
                        if owner.is_live() && matches!(res, Ok(Ok(()))) {
                            show_keystrokes.set(true);
                            options_sig.update(|o| o.show_keystrokes = true);
                            hud_notice.set(None);
                        } else {
                            timer(Duration::from_secs(4)).await;
                            if owner.is_live() {
                                hud_notice.set(None);
                            }
                        }
                    });
                    return;
                }
                show_keystrokes.set(true);
                options_sig.update(|o| o.show_keystrokes = true);
                hud_notice.set(None);
            })
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(7.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_keystrokes.get() {
                    SurfaceTheme::hsla(t.active_bg)
                } else {
                    SurfaceTheme::hsla(t.hover_bg)
                }
            })
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .child(reactive_icon(ICON_KEYBOARD, 12.0, move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                if show_keystrokes.get() {
                    SurfaceTheme::hsla(t.ink_strong)
                } else {
                    SurfaceTheme::hsla(t.ink_muted)
                }
            }))
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_keystrokes
                })
                .text_xs()
                .text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if show_keystrokes.get() {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                }),
            ),
    );

    (clicks_toggle.into_element(), keys_toggle.into_element())
}

/// Pause / Resume, Cancel & Stop action buttons.
fn hud_action_buttons(
    state: &HudState,
    settings_sig: ReadSignal<AppSettings>,
    theme_pref: ReadSignal<ThemePreference>,
) -> (AnyElement, AnyElement, AnyElement) {
    let is_paused = state.is_paused;
    let countdown_remaining = state.countdown_remaining;
    let state_pause = state.clone();
    let b_cancel_btn = state.bridge.clone();
    let b_stop = state.bridge.clone();

    let pause_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-pause")
            .selected(is_paused)
            .disabled(move || countdown_remaining.get().is_some())
            .accessibility_label(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                Some(SharedString::from(if is_paused.get() {
                    t.rec_play
                } else {
                    t.rec_pause
                }))
            })
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if is_paused.get() {
                    t.rec_play
                } else {
                    t.rec_pause
                }
            }))
            .on_press(move || state_pause.toggle_pause())
            .w(px(metrics::CAPSULE_BTN_SIZE))
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || {
                if is_paused.get() {
                    SurfaceTheme::hsla(0xF59E0B29)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg)
                }
            })
            .flex()
            .items_center()
            .justify_center()
            .child(when(
                move || !is_paused.get(),
                move || {
                    reactive_icon(ICON_PAUSE, 13.0, move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                    })
                },
            ))
            .child(when(
                move || is_paused.get(),
                move || reactive_icon(ICON_PLAY, 13.0, || SurfaceTheme::hsla(0xF59E0BFF)),
            )),
    );

    let cancel_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-cancel")
            .accessibility_label(move || {
                let lang = resolve_language(settings_sig.get().language);
                Some(SharedString::from(strings(lang).rec_cancel))
            })
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_cancel
            }))
            .on_press(move || b_cancel_btn.close_recording())
            .w(px(metrics::CAPSULE_BTN_SIZE))
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hover_bg))
            .flex()
            .items_center()
            .justify_center()
            .child(reactive_icon(ICON_CLOSE, 14.0, move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
            })),
    );

    let stop_btn = view().window_drag(false).child(
        button()
            .test_id("rec-hud-stop")
            .tooltip(text(move || {
                let lang = resolve_language(settings_sig.get().language);
                strings(lang).rec_stop
            }))
            .on_press(move || b_stop.stop_recording())
            .h(px(metrics::CAPSULE_BTN_SIZE))
            .px(px(10.0))
            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
            .bg(rgba(0xDC2626FF))
            .hover(|s| s.bg(rgba(0xEF4444FF)))
            .active(|s| s.bg(rgba(0xB91C1CFF)))
            .flex()
            .flex_row()
            .items_center()
            .gap(px(5.0))
            .child(
                view()
                    .w(px(7.0))
                    .h(px(7.0))
                    .rounded(px(1.5))
                    .bg(rgba(0xFFFFFFFF)),
            )
            .child(
                text(move || {
                    let lang = resolve_language(settings_sig.get().language);
                    strings(lang).rec_stop
                })
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(rgba(0xFFFFFFFF)),
            ),
    );

    (
        pause_btn.into_element(),
        cancel_btn.into_element(),
        stop_btn.into_element(),
    )
}
