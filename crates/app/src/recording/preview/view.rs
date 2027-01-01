//! Layout, header, GIF options bar, transport footer, and placeholder views
//! for the post-recording Preview modal.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use apus_core::recording::{RecordingFormat, TrimRange, format_recording_duration};
use nsh_base::{button, progress};
use nsh_core::element::KeyOptions;
use nsh_core::keymap::OverFocused;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, FontWeight, Interactive, IntoElement, Owner, ParentElement,
    ReadSignal, Signal, Styled, effect, on_key, on_key_with, px, relative, rgba, signal, text,
    view, when,
};

use super::export::{GifExportState, PendingGifAction, TempFileRegistry, format_file_size};
use super::player::{VideoStageController, build_video_stage, register_preview_cleanup};
use super::timeline::{TrimDragTarget, build_timeline_section};
use super::{CompletedRecording, GIF_FPS_OPTIONS, GifQualityPreset, PreviewController};
use crate::bridge::AppBridge;
use crate::i18n::{resolve_language, strings};
use crate::theme::SurfaceTheme;

pub(super) fn finalizing_placeholder(
    bridge: AppBridge,
    finalizing_error: Signal<Option<String>>,
) -> AnyElement {
    let settings_sig = bridge.settings_signal();
    let theme_pref = bridge.theme_pref_signal();
    let bridge_close = bridge.clone();

    view()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(24.0))
        .child(
            text(move || {
                let lang = resolve_language(settings_sig.get().language);
                let t = strings(lang);
                if let Some(err) = finalizing_error.get() {
                    format!("{}: {err}", t.rec_error_prefix)
                } else {
                    t.rec_saving.to_string()
                }
            })
            .text_sm()
            .text_color(move || {
                if finalizing_error.get().is_some() {
                    SurfaceTheme::hsla(0xF87171FF)
                } else {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                }
            }),
        )
        .child(when(
            move || finalizing_error.get().is_some(),
            move || {
                let b = bridge_close.clone();
                let s = settings_sig;
                button()
                    .on_press(move || b.close_recording())
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(rgba(0x27272AFF))
                    .child(text(move || {
                        let lang = resolve_language(s.get().language);
                        strings(lang).rec_discard
                    }))
            },
        ))
        .into_element()
}

/// Inner content of the post-recording Preview modal (directly mountable in headless tests).
#[must_use]
pub fn recording_preview_content(rec: CompletedRecording, bridge: AppBridge) -> AnyElement {
    recording_preview_content_with_close(rec, bridge, signal(0))
}

pub(super) fn recording_preview_content_with_close(
    rec: CompletedRecording,
    bridge: AppBridge,
    close_seq: Signal<u64>,
) -> AnyElement {
    recording_preview_content_inner(rec, bridge, close_seq, None)
}

pub(super) fn recording_preview_content_inner(
    rec: CompletedRecording,
    bridge: AppBridge,
    close_seq: Signal<u64>,
    initial_saved_path: Option<PathBuf>,
) -> AnyElement {
    let mp4_size_bytes = std::fs::metadata(&rec.temp_path).map_or(0, |m| m.len());
    let fallback_ms = (rec.duration_secs.max(1) * 1_000).max(200);

    let total_ms = signal(fallback_ms);
    let trim = signal(TrimRange::full(fallback_ms));
    let playhead_ms = signal(0u64);
    let playing = signal(true);
    let audio_muted = signal(false);
    let playback_rate = signal(1.0_f32);
    let decoding = signal(true);
    let exporting = signal(false);
    let status_note: Signal<Option<String>> = signal(rec.warning.clone());
    let format = signal(rec.format);
    let gif_fps = signal(15u32);
    let gif_quality = signal(GifQualityPreset::default());
    let gif_export_state = signal(GifExportState::Idle);
    let pending_gif_action: Signal<Option<PendingGifAction>> = signal(None);
    let saved_output_path: Signal<Option<PathBuf>> = signal(initial_saved_path);

    let alive = Arc::new(AtomicBool::new(true));
    let temp_files = TempFileRegistry::default();
    temp_files.track(rec.temp_path.clone());
    let gif_export_seq = Arc::new(AtomicU64::new(0));
    let gif_export_cancel: Arc<Mutex<Option<Arc<AtomicBool>>>> = Arc::new(Mutex::new(None));
    let share_export_cancels: Arc<Mutex<Vec<Arc<AtomicBool>>>> = Arc::new(Mutex::new(Vec::new()));

    let owner = Owner::current();
    let player = VideoStageController::new(owner, &rec.temp_path);
    let ctrl = PreviewController {
        owner,
        bridge: bridge.clone(),
        temp_path: rec.temp_path.clone(),
        scale_factor: rec.scale_factor.max(1.0),
        mp4_size_bytes,
        format,
        gif_fps,
        gif_quality,
        total_ms,
        trim,
        playhead_ms,
        playing,
        audio_muted,
        playback_rate,
        player,
        decoding,
        exporting,
        status_note,
        gif_export_state,
        pending_gif_action,
        gif_export_seq,
        gif_export_cancel,
        share_export_cancels,
        alive,
        temp_files,
        saved_output_path,
        discard_confirm: signal(false),
    };

    let track_width = signal(480.0_f32);
    let drag_target: Signal<Option<TrimDragTarget>> = signal(None);
    let drag_initial_trim: Signal<Option<TrimRange>> = signal(None);

    register_preview_cleanup(&ctrl);

    // Clear any stale GIF export state if opened in GIF mode; encoding itself
    // runs on demand when Save or Copy is triggered.
    if rec.format == RecordingFormat::Gif {
        ctrl.invalidate_gif_export();
    }

    // Window-scoped keyboard shortcuts.
    {
        let c = ctrl.clone();
        on_key("escape", move |_| c.request_preview_close());
    }
    {
        let c = ctrl.clone();
        let handled = signal(0u64);
        effect(move || {
            let seq = close_seq.get();
            if seq != handled.get_untracked() {
                handled.set(seq);
                if seq > 0 {
                    c.request_preview_close();
                }
            }
        });
    }
    {
        let c = ctrl.clone();
        on_key_with(
            "space",
            KeyOptions {
                over_focused: OverFocused::Pointer,
                ..KeyOptions::default()
            },
            move |_| c.toggle_play(),
        );
    }
    {
        let c = ctrl.clone();
        on_key("left", move |_| c.step_playhead_by_ms(-100));
    }
    {
        let c = ctrl.clone();
        on_key("right", move |_| c.step_playhead_by_ms(100));
    }
    {
        let c = ctrl.clone();
        on_key("shift+left", move |_| c.step_playhead_by_ms(-1_000));
    }
    {
        let c = ctrl.clone();
        on_key("shift+right", move |_| c.step_playhead_by_ms(1_000));
    }
    {
        let c = ctrl.clone();
        on_key("[", move |_| c.set_trim_bound_at_playhead(true));
    }
    {
        let c = ctrl.clone();
        on_key("]", move |_| c.set_trim_bound_at_playhead(false));
    }
    {
        let c = ctrl.clone();
        on_key("m", move |_| c.toggle_mute());
    }
    {
        let c = ctrl.clone();
        on_key("mod+c", move |_| c.copy_to_clipboard());
    }
    {
        let c = ctrl.clone();
        on_key("mod+s", move |_| c.save_to_default_dir());
    }
    {
        let c = ctrl.clone();
        on_key("mod+shift+s", move |_| c.save_as_dialog());
    }
    {
        let c = ctrl.clone();
        on_key_with(
            "enter",
            KeyOptions {
                over_focused: OverFocused::Pointer,
                ..KeyOptions::default()
            },
            move |_| c.save_to_default_dir(),
        );
    }

    let settings_sig = bridge.settings_signal();

    // 1. Header: Format switcher (MP4 / GIF), metadata badge, Reveal & Open buttons.
    let header = build_header(&ctrl, settings_sig);

    // 2. Optional GIF FPS & Quality strip when GIF format is active.
    let gif_options_bar = when(move || format.get() == RecordingFormat::Gif, {
        let c = ctrl.clone();
        move || build_gif_options_bar(&c, settings_sig)
    });

    // 3. Native hardware-decoded video preview stage (`AVPlayerLayer`).
    let stage = build_video_stage(&ctrl, drag_target, settings_sig);

    // 4. Playback controls & interactive timeline trim scrubber.
    let timeline = build_timeline_section(
        &ctrl,
        settings_sig,
        track_width,
        drag_target,
        drag_initial_trim,
    );

    // 5. GIF transcode / export progress bar (shown while running).
    let progress_bar = when(
        move || matches!(gif_export_state.get(), GifExportState::Running { .. }) || exporting.get(),
        {
            let b = bridge.clone();
            move || {
                let b_track = b.clone();
                let b_ind = b.clone();
                let pct_sig = move || match gif_export_state.get() {
                    GifExportState::Running { progress: p, .. } => (p * 100.0).clamp(0.0, 100.0),
                    _ => 50.0,
                };
                let is_indet =
                    move || !matches!(gif_export_state.get(), GifExportState::Running { .. });

                view().w_full().px(px(16.0)).pb(px(6.0)).child(
                    progress()
                        .value(pct_sig)
                        .indeterminate(is_indet)
                        .w_full()
                        .track_style(move |s| {
                            s.w_full()
                                .h(px(4.0))
                                .rounded(px(2.0))
                                .bg(move || SurfaceTheme::hsla(b_track.surface_theme().hover_bg))
                                .overflow_hidden()
                        })
                        .indicator_style(move |s| {
                            let base = s
                                .h_full()
                                .rounded(px(2.0))
                                .bg(move || SurfaceTheme::hsla(b_ind.surface_theme().cta_bg));
                            base.style_with(
                                move |st| {
                                    if is_indet() { st.w(relative(0.35)) } else { st }
                                },
                            )
                        }),
                )
            }
        },
    );

    // 6. Footer: Discard (Esc), status note, Copy (⌘C), Save As… (⇧⌘S), Save (⌘S).
    let footer = build_footer(&ctrl, settings_sig);

    let b_root = bridge.clone();
    view()
        .test_id("apus-preview-root")
        .size_full()
        .flex()
        .flex_col()
        .bg(move || SurfaceTheme::hsla(b_root.surface_theme().bg))
        .child(header)
        .child(gif_options_bar)
        .child(
            view()
                .flex_1()
                .w_full()
                .min_h_0()
                .px(px(16.0))
                .py(px(12.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(stage)
                .child(timeline),
        )
        .child(progress_bar)
        .child(footer)
        .into_element()
}

fn build_header(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let format = ctrl.format;
    let trim = ctrl.trim;
    let total_ms = ctrl.total_ms;
    let gif_export_state = ctrl.gif_export_state;
    let mp4_size = ctrl.mp4_size_bytes;

    let c_mp4 = ctrl.clone();
    let c_gif = ctrl.clone();
    let c_open = ctrl.clone();
    let c_reveal = ctrl.clone();

    view()
        .w_full()
        .h(px(44.0))
        .px(px(16.0))
        .border_b_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            // Format segmented switcher (MP4 / GIF)
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(
                    button()
                        .test_id("preview-format-mp4")
                        .selected(move || format.get() == RecordingFormat::Mp4)
                        .disabled(ctrl.exporting)
                        .on_press(move || c_mp4.set_export_format(RecordingFormat::Mp4))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            let t = SurfaceTheme::resolve(theme_pref.get());
                            if format.get() == RecordingFormat::Mp4 {
                                SurfaceTheme::hsla(t.active_bg)
                            } else {
                                SurfaceTheme::hsla(t.bg_subtle)
                            }
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text("MP4")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    let t = SurfaceTheme::resolve(theme_pref.get());
                                    if format.get() == RecordingFormat::Mp4 {
                                        SurfaceTheme::hsla(t.ink_strong)
                                    } else {
                                        SurfaceTheme::hsla(t.ink_muted)
                                    }
                                }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-format-gif")
                        .selected(move || format.get() == RecordingFormat::Gif)
                        .disabled(ctrl.exporting)
                        .on_press(move || c_gif.set_export_format(RecordingFormat::Gif))
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            let t = SurfaceTheme::resolve(theme_pref.get());
                            if format.get() == RecordingFormat::Gif {
                                SurfaceTheme::hsla(t.active_bg)
                            } else {
                                SurfaceTheme::hsla(t.bg_subtle)
                            }
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text("GIF")
                                .text_xs()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(move || {
                                    let t = SurfaceTheme::resolve(theme_pref.get());
                                    if format.get() == RecordingFormat::Gif {
                                        SurfaceTheme::hsla(t.ink_strong)
                                    } else {
                                        SurfaceTheme::hsla(t.ink_muted)
                                    }
                                }),
                        ),
                ),
        )
        .child(
            // Metadata badge (Format · Duration · File Size / Progress)
            view()
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle))
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(
                    text(move || {
                        let t_range = trim.get();
                        let tot = total_ms.get();
                        let is_trimmed = t_range.is_trimmed(tot);
                        let trimmed_ms = t_range.duration_ms();
                        let eff_secs = ((trimmed_ms + 500) / 1_000).max(1);
                        let dur_label = format_recording_duration(eff_secs);

                        match format.get() {
                            RecordingFormat::Mp4 => {
                                let size_label = if is_trimmed && tot > 0 {
                                    let est = ((mp4_size as f64) * (trimmed_ms as f64 / tot as f64))
                                        .round()
                                        as u64;
                                    format!("~{}", format_file_size(est.max(1)))
                                } else {
                                    format_file_size(mp4_size)
                                };
                                format!("MP4 · {dur_label} · {size_label}")
                            }
                            RecordingFormat::Gif => match gif_export_state.get() {
                                GifExportState::Ready {
                                    file_size_bytes, ..
                                } => format!(
                                    "GIF · {dur_label} · {}",
                                    format_file_size(file_size_bytes)
                                ),
                                GifExportState::Running { progress: p, .. } => {
                                    let pct = (p * 100.0).round().clamp(0.0, 99.0) as u32;
                                    format!("GIF · {dur_label} · {pct}%")
                                }
                                GifExportState::Idle | GifExportState::Failed(_) => {
                                    format!("GIF · {dur_label}")
                                }
                            },
                        }
                    })
                    .text_xs()
                    .text_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
                    })
                    .whitespace_nowrap(),
                ),
        )
        .child(
            // Open in Player & Reveal in Finder
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    button()
                        .test_id("preview-reveal-btn")
                        .on_press(move || c_reveal.reveal_in_finder())
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).preview_reveal
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-open-btn")
                        .on_press(move || c_open.open_in_player())
                        .px(px(8.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_open_player
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                ),
        )
        .into_element()
}

fn build_gif_options_bar(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let gif_fps = ctrl.gif_fps;
    let gif_quality = ctrl.gif_quality;
    let exporting = ctrl.exporting;

    let mut fps_row = view().flex().flex_row().items_center().gap(px(4.0)).child(
        text("FPS").text_xs().text_color(move || {
            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)
        }),
    );

    for fps_val in GIF_FPS_OPTIONS {
        let c = ctrl.clone();
        fps_row = fps_row.child(
            button()
                .test_id(&format!("preview-gif-fps-{fps_val}"))
                .selected(move || gif_fps.get() == fps_val)
                .disabled(exporting)
                .on_press(move || c.set_gif_fps(fps_val))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_fps.get() == fps_val {
                        SurfaceTheme::hsla(t.active_bg)
                    } else {
                        SurfaceTheme::hsla(t.bg_subtle)
                    }
                })
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(text(format!("{fps_val}")).text_xs().text_color(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_fps.get() == fps_val {
                        SurfaceTheme::hsla(t.ink_strong)
                    } else {
                        SurfaceTheme::hsla(t.ink_muted)
                    }
                })),
        );
    }

    let mut quality_row = view().flex().flex_row().items_center().gap(px(4.0)).child(
        text(move || {
            let lang = resolve_language(settings_sig.get().language);
            strings(lang).preview_quality
        })
        .text_xs()
        .text_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_muted)),
    );

    for preset in GifQualityPreset::all() {
        let c = ctrl.clone();
        let test_id = match preset {
            GifQualityPreset::Compact => "preview-gif-q-720p",
            GifQualityPreset::Standard => "preview-gif-q-1080p",
            GifQualityPreset::High => "preview-gif-q-orig",
        };
        quality_row = quality_row.child(
            button()
                .test_id(test_id)
                .selected(move || gif_quality.get() == preset)
                .disabled(exporting)
                .on_press(move || c.set_gif_quality(preset))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(move || {
                    let t = SurfaceTheme::resolve(theme_pref.get());
                    if gif_quality.get() == preset {
                        SurfaceTheme::hsla(t.active_bg)
                    } else {
                        SurfaceTheme::hsla(t.bg_subtle)
                    }
                })
                .border_1()
                .border_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                })
                .child(
                    text(move || {
                        let lang = resolve_language(settings_sig.get().language);
                        preset.localized_label(strings(lang))
                    })
                    .text_xs()
                    .text_color(move || {
                        let t = SurfaceTheme::resolve(theme_pref.get());
                        if gif_quality.get() == preset {
                            SurfaceTheme::hsla(t.ink_strong)
                        } else {
                            SurfaceTheme::hsla(t.ink_muted)
                        }
                    }),
                ),
        );
    }

    view()
        .w_full()
        .px(px(16.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .child(fps_row)
        .child(quality_row)
        .into_element()
}

fn build_footer(
    ctrl: &PreviewController,
    settings_sig: ReadSignal<apus_core::settings::AppSettings>,
) -> AnyElement {
    let exporting = ctrl.exporting;
    let status_note = ctrl.status_note;

    let c_discard = ctrl.clone();
    let c_keep = ctrl.clone();
    let c_confirm = ctrl.clone();
    let c_copy = ctrl.clone();
    let c_save_as = ctrl.clone();
    let c_save = ctrl.clone();
    let theme_pref = ctrl.bridge.theme_pref_signal();
    let discard_confirm = ctrl.discard_confirm;

    view()
        .w_full()
        .px(px(16.0))
        .py(px(10.0))
        .border_t_1()
        .border_color(move || SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).divider))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(when(move || discard_confirm.get(), {
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        text(move || {
                            let lang = resolve_language(settings_sig.get().language);
                            strings(lang).rec_discard_confirm_title
                        })
                        .text_xs(),
                    )
                    .child(
                        button()
                            .test_id("preview-discard-keep-btn")
                            .on_press({
                                let c_keep = c_keep.clone();
                                move || c_keep.cancel_discard_confirm()
                            })
                            .child(text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_discard_confirm_cancel
                            })),
                    )
                    .child(
                        button()
                            .test_id("preview-discard-confirm-btn")
                            .on_press({
                                let c_confirm = c_confirm.clone();
                                move || c_confirm.confirm_discard()
                            })
                            .child(text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).rec_discard
                            })),
                    )
                    .into_element()
            }
        }))
        .child(when(
            move || !discard_confirm.get(),
            move || {
                button()
                    .test_id("preview-discard-btn")
                    .on_press({
                        let c_discard = c_discard.clone();
                        move || c_discard.request_discard_confirm()
                    })
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(6.0))
                    .bg(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                    })
                    .border_1()
                    .border_color(move || {
                        SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                    })
                    .child(
                        text(move || {
                            let lang = resolve_language(settings_sig.get().language);
                            format!("{} (Esc)", strings(lang).rec_discard)
                        })
                        .text_xs()
                        .text_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).ink_primary)
                        }),
                    )
                    .into_element()
            },
        ))
        .child(when(
            move || status_note.get().is_some(),
            move || {
                text(move || status_note.get().unwrap_or_default())
                    .text_xs()
                    .text_color(rgba(0xF59E0BFF))
            },
        ))
        .child(
            view()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    button()
                        .test_id("preview-copy-btn")
                        .disabled(exporting)
                        .on_press(move || c_copy.copy_to_clipboard())
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                format!("{} (⌘C)", strings(lang).rec_copy_file)
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-save-as-btn")
                        .disabled(exporting)
                        .on_press(move || c_save_as.save_as_dialog())
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).bg_subtle)
                        })
                        .border_1()
                        .border_color(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).hairline)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                strings(lang).preview_save_as
                            })
                            .text_xs()
                            .text_color(move || {
                                SurfaceTheme::hsla(
                                    SurfaceTheme::resolve(theme_pref.get()).ink_primary,
                                )
                            }),
                        ),
                )
                .child(
                    button()
                        .test_id("preview-save-btn")
                        .disabled(exporting)
                        .busy(exporting)
                        .on_press(move || c_save.save_to_default_dir())
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(move || {
                            SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).cta_bg)
                        })
                        .child(
                            text(move || {
                                let lang = resolve_language(settings_sig.get().language);
                                format!("{} (⌘S)", strings(lang).rec_save_local)
                            })
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(move || {
                                SurfaceTheme::hsla(SurfaceTheme::resolve(theme_pref.get()).cta_ink)
                            }),
                        ),
                ),
        )
        .into_element()
}
