//! Interactive playback controls and timeline trim scrubber for the Preview modal.

use captr_core::recording::{RecordingFormat, TrimRange, format_trim_time_ms};
use nsh_base::button;
use nsh_core::prelude::{
    AnyElement, Bounds, ComponentBuilder, Cursor, FontWeight, Interactive, IntoElement,
    ParentElement, PointerEvents, Points, ResponderEvent, Signal, Styled, TouchClaim, px, relative,
    rgba, svg, text, view, when,
};

use super::player::format_playback_rate;
use super::{PREBAKE_DEBOUNCE, PreviewController};
use crate::i18n::{resolve_language, strings};
use crate::icons::{ICON_PAUSE, ICON_PLAY, stroke_icon};
use crate::theme::SurfaceTheme;

/// Lucide `volume-2` path body for unmuted preview audio.
const ICON_VOLUME_ON: &str = "<polygon points=\"11 5 6 9 2 9 2 15 6 15 11 19 11 5\"/><path d=\"M15.54 8.46a5 5 0 0 1 0 7.07\"/><path d=\"M19.07 4.93a10 10 0 0 1 0 14.14\"/>";

/// Lucide `volume-x` path body for muted preview audio (or silent GIF mode).
const ICON_VOLUME_OFF: &str = "<polygon points=\"11 5 6 9 2 9 2 15 6 15 11 19 11 5\"/><line x1=\"22\" x2=\"16\" y1=\"9\" y2=\"15\"/><line x1=\"16\" x2=\"22\" y1=\"9\" y2=\"15\"/>";

/// Which part of the timeline scrubber the user is dragging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TrimDragTarget {
    Start,
    End,
    Scrub,
}

/// Maps a normalized `[0.0, 1.0]` track ratio to a clamped millisecond timestamp.
#[must_use]
pub(crate) fn ratio_to_ms(ratio: f32, total_ms: u64) -> u64 {
    ((f64::from(ratio.clamp(0.0, 1.0)) * total_ms as f64).round() as u64).min(total_ms)
}

/// Renders the playback controls (Play/Pause, Mute, Speed) and interactive
/// trim scrubber track.
pub(super) fn build_timeline_section(
    ctrl: &PreviewController,
    settings_sig: Signal<captr_core::settings::AppSettings>,
    track_width: Signal<f32>,
    drag_target: Signal<Option<TrimDragTarget>>,
    drag_initial_trim: Signal<Option<TrimRange>>,
) -> AnyElement {
    let playing = ctrl.playing;
    let audio_muted = ctrl.audio_muted;
    let playback_rate = ctrl.playback_rate;
    let format = ctrl.format;
    let playhead_ms = ctrl.playhead_ms;
    let trim = ctrl.trim;
    let total_ms = ctrl.total_ms;
    let exporting = ctrl.exporting;

    let c_play = ctrl.clone();
    let c_mute = ctrl.clone();
    let c_rate = ctrl.clone();
    let c_reset = ctrl.clone();
    let c_down = ctrl.clone();
    let c_move = ctrl.clone();
    let c_up = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref;

    let apply_ratio = move |ctrl_ref: &PreviewController, target: TrimDragTarget, rel: f32| {
        let tot = ctrl_ref.total_ms.get_untracked();
        let ms = ratio_to_ms(rel, tot);
        match target {
            TrimDragTarget::Start => {
                let prev = ctrl_ref.trim.get_untracked();
                let mut next = prev;
                next.set_start_ms(ms, tot);
                if next != prev {
                    ctrl_ref.trim.set(next);
                    if ctrl_ref.format.get_untracked() == RecordingFormat::Gif {
                        ctrl_ref.cancel_and_cleanup_prebaked_gif();
                    }
                }
                ctrl_ref.seek_playhead_ms(next.start_ms);
            }
            TrimDragTarget::End => {
                let prev = ctrl_ref.trim.get_untracked();
                let mut next = prev;
                next.set_end_ms(ms, tot);
                if next != prev {
                    ctrl_ref.trim.set(next);
                    if ctrl_ref.format.get_untracked() == RecordingFormat::Gif {
                        ctrl_ref.cancel_and_cleanup_prebaked_gif();
                    }
                }
                ctrl_ref.seek_playhead_ms(next.end_ms);
            }
            TrimDragTarget::Scrub => {
                let cur = ctrl_ref.trim.get_untracked();
                ctrl_ref.seek_playhead_ms(cur.clamp_ms(ms));
            }
        }
    };

    let scrubber_track = view()
        .test_id("preview-scrubber-track")
        .relative()
        .flex_1()
        .h(px(28.0))
        .rounded(px(6.0))
        .overflow_hidden()
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .cursor(Cursor::Pointer)
        .on_layout(move |bounds: &Bounds<Points>| {
            track_width.set(bounds.size.width.0.max(1.0));
        })
        .claim_touches(TouchClaim::on_start())
        .on_responder_grant(move |e: &ResponderEvent| {
            if c_down.exporting.get_untracked() {
                return;
            }
            let w = track_width.get_untracked().max(1.0);
            let rel = (e.location.x.0 / w).clamp(0.0, 1.0);
            let cur_trim = c_down.trim.get_untracked();
            let tot = c_down.total_ms.get_untracked().max(1) as f32;
            let start_rel = cur_trim.start_ms as f32 / tot;
            let end_rel = cur_trim.end_ms as f32 / tot;
            let dist_start = (rel - start_rel).abs() * w;
            let dist_end = (rel - end_rel).abs() * w;

            let target = if dist_start <= 12.0 && dist_start <= dist_end {
                TrimDragTarget::Start
            } else if dist_end <= 12.0 {
                TrimDragTarget::End
            } else {
                TrimDragTarget::Scrub
            };

            drag_target.set(Some(target));
            if matches!(target, TrimDragTarget::Start | TrimDragTarget::End) {
                drag_initial_trim.set(Some(cur_trim));
                c_down.playing.set(false);
                c_down.audio.pause();
            }
            apply_ratio(&c_down, target, rel);
        })
        .on_responder_move(move |e: &ResponderEvent| {
            if c_move.exporting.get_untracked() {
                drag_target.set(None);
                drag_initial_trim.set(None);
                return;
            }
            if let Some(target) = drag_target.get_untracked() {
                let w = track_width.get_untracked().max(1.0);
                let rel = (e.location.x.0 / w).clamp(0.0, 1.0);
                apply_ratio(&c_move, target, rel);
            }
        })
        .on_responder_release(move |_: &ResponderEvent| {
            let prev = drag_target.get_untracked();
            let init = drag_initial_trim.get_untracked();
            drag_target.set(None);
            drag_initial_trim.set(None);
            if !c_up.exporting.get_untracked()
                && matches!(prev, Some(TrimDragTarget::Start | TrimDragTarget::End))
                && init != Some(c_up.trim.get_untracked())
                && c_up.format.get_untracked() == RecordingFormat::Gif
            {
                c_up.schedule_speculative_prebake(PREBAKE_DEBOUNCE);
            }
        })
        .on_responder_terminate(move |_: &ResponderEvent| {
            drag_target.set(None);
            drag_initial_trim.set(None);
        })
        // Active trim range highlight
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    relative(trim.get().start_ms as f32 / tot)
                })
                .w(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let t = trim.get();
                    relative((t.duration_ms() as f32 / tot).clamp(0.0, 1.0))
                })
                .bg(rgba(0x0A84FF38))
                .border_2()
                .border_color(rgba(0x0A84FFFF))
                .rounded(px(4.0))
                .pointer_events(PointerEvents::None),
        )
        // Left trim handle indicator
        .child(
            view()
                .absolute()
                .top(px(4.0))
                .bottom(px(4.0))
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (trim.get().start_ms as f32 / tot) * w;
                    px((x - 3.0).max(0.0))
                })
                .w(px(6.0))
                .rounded(px(3.0))
                .bg(rgba(0x0A84FFFF))
                .pointer_events(PointerEvents::None),
        )
        // Right trim handle indicator
        .child(
            view()
                .absolute()
                .top(px(4.0))
                .bottom(px(4.0))
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (trim.get().end_ms as f32 / tot) * w;
                    px((x - 3.0).clamp(0.0, (w - 6.0).max(0.0)))
                })
                .w(px(6.0))
                .rounded(px(3.0))
                .bg(rgba(0x0A84FFFF))
                .pointer_events(PointerEvents::None),
        )
        // Playhead needle
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .left(move || {
                    let tot = total_ms.get().max(1) as f32;
                    let w = track_width.get().max(1.0);
                    let x = (playhead_ms.get() as f32 / tot) * w;
                    px((x - 1.0).clamp(0.0, (w - 2.0).max(0.0)))
                })
                .w(px(2.0))
                .bg(rgba(0xFFFFFFFF))
                .pointer_events(PointerEvents::None),
        );

    let play_btn = button()
        .test_id("preview-play-btn")
        .on_press(move || c_play.toggle_play())
        .px(px(10.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .child(
            svg(move || {
                let ink = SurfaceTheme::resolve(theme_pref.get()).ink_primary;
                let body = if playing.get() { ICON_PAUSE } else { ICON_PLAY };
                stroke_icon(body, ink, 12)
            })
            .w(px(12.0))
            .h(px(12.0)),
        )
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if playing.get() {
                    t.rec_pause
                } else {
                    t.rec_play
                }
            })
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(move || {
                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
            }),
        );

    let mute_btn = button()
        .test_id("preview-mute-btn")
        .selected(move || audio_muted.get() || format.get() == RecordingFormat::Gif)
        .disabled(move || format.get() == RecordingFormat::Gif)
        .on_press(move || c_mute.toggle_mute())
        .w(px(28.0))
        .h(px(26.0))
        .rounded(px(6.0))
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg(move || {
                let t = SurfaceTheme::resolve(theme_pref.get());
                let is_muted = audio_muted.get() || format.get() == RecordingFormat::Gif;
                let ink = if is_muted { t.ink_muted } else { t.ink_primary };
                let body = if is_muted {
                    ICON_VOLUME_OFF
                } else {
                    ICON_VOLUME_ON
                };
                stroke_icon(body, ink, 13)
            })
            .w(px(13.0))
            .h(px(13.0)),
        );

    let rate_btn = button()
        .test_id("preview-rate-btn")
        .on_press(move || c_rate.cycle_playback_rate())
        .px(px(8.0))
        .py(px(5.0))
        .rounded(px(6.0))
        .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
        .border_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline))
        .child(
            text(move || format_playback_rate(playback_rate.get()))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                }),
        );

    view()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(
            view()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(play_btn)
                .child(mute_btn)
                .child(rate_btn)
                .child(scrubber_track),
        )
        .child(
            // Time & trim readout row
            view()
                .w_full()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text(move || {
                        let pos = format_trim_time_ms(playhead_ms.get());
                        let t = trim.get();
                        let start = format_trim_time_ms(t.start_ms);
                        let end = format_trim_time_ms(t.end_ms);
                        let span = format_trim_time_ms(t.duration_ms());
                        format!("{pos}  ·  {start} – {end} ({span})")
                    })
                    .text_xs()
                    .text_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                    }),
                )
                .child(when(
                    move || trim.get().is_trimmed(total_ms.get()),
                    move || {
                        let cr = c_reset.clone();
                        button()
                            .test_id("preview-reset-trim-btn")
                            .disabled(exporting)
                            .on_press(move || cr.reset_trim())
                            .px(px(8.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).bg_subtle,
                                )
                            })
                            .border_1()
                            .border_color(move || {
                                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                            })
                            .child(
                                text(move || {
                                    let lang = resolve_language(settings_sig.get().language);
                                    strings(lang).rec_trim_reset
                                })
                                .text_xs()
                                .text_color(move || {
                                    SurfaceTheme::hsla(
                                        SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                    )
                                }),
                            )
                    },
                )),
        )
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ratio_to_ms_clamps_to_bounds() {
        assert_eq!(ratio_to_ms(-0.5, 10_000), 0);
        assert_eq!(ratio_to_ms(0.5, 10_000), 5_000);
        assert_eq!(ratio_to_ms(1.5, 10_000), 10_000);
    }
}
