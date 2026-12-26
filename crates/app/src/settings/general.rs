//! General Preferences tab: hotkeys, save destination, appearance, language,
//! Launch at Login, diagnostics, and Signed In-App Updater.

use std::time::{SystemTime, UNIX_EPOCH};

use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
use apus_core::settings::{
    CaptureColorProfile, Hotkey, ImageExportFormat, LanguagePreference, SaveLocation,
    ThemePreference, format_filename,
};
use apus_platform::UpdateProgress;
use nsh_base::button;
use nsh_core::prelude::{
    AnyElement, ComponentBuilder, Interactive, IntoElement, ParentElement, Signal, Styled, dynamic,
    px, text, view, when,
};

use crate::diagnostics;
use crate::i18n::{Strings, fmt_duration_secs, resolve_language, strings};
use crate::icons::{ICON_FOLDER, ICON_KEYBOARD};
use crate::theme::SurfaceTheme;

use super::state::{
    HotkeyTarget, PrefsState, UpdateCheckState, format_save_display, shorten_home_path,
};
use super::ui::{
    PrefsPalette, caption_text, external_link, form_row, keycap, outline_button,
    outline_icon_button, primary_button, segment_button, styled_switch, svg_icon,
};

/// Supported JPEG/WebP quality preset tiers in Preferences.
const QUALITY_PRESETS: [u8; 4] = [65, 85, 95, 100];

/// Preset filename templates exposed as quick-pick buttons in Preferences.
const FILENAME_PRESETS: [(&str, &str); 3] = [
    ("datetime", "{prefix}-{date}-{time}"),
    ("compact", "{prefix}-{date}_{time}"),
    ("unix", "{prefix}-{unix}"),
];

/// Renders the General Preferences tab reactively.
pub(crate) fn render_general_tab(state: PrefsState) -> AnyElement {
    let settings_sig = state.bridge.settings_signal();
    let theme_sig = state.bridge.theme_pref_signal();
    let rec_sig = state.recording_target;
    let login_sig = state.launch_at_login_enabled;

    dynamic(move || {
        let current = settings_sig.get();
        let lang = resolve_language(current.language);
        let t = strings(lang);
        let launch_enabled = login_sig.get();

        let capture_recorder = render_hotkey_recorder(
            state.clone(),
            HotkeyTarget::Capture,
            current.capture_hotkey,
            Hotkey::DEFAULT_CAPTURE,
            rec_sig,
            t,
        );
        let record_recorder = render_hotkey_recorder(
            state.clone(),
            HotkeyTarget::Record,
            current.record_hotkey,
            Hotkey::DEFAULT_RECORD,
            rec_sig,
            t,
        );

        let save_row = render_save_location_row(state.clone(), &current, t);
        let format_row =
            render_save_format_row(state.clone(), current.save_format, current.jpeg_quality, t);
        let filename_row = render_filename_template_row(
            state.clone(),
            &current.filename_template,
            current.save_format,
            t,
        );
        let notify_row =
            render_save_notifications_row(state.clone(), current.save_notifications, t);
        let capture_delay_row = render_capture_delay_row(
            state.clone(),
            current.capture_delay_secs,
            resolve_language(current.language),
            t,
        );
        let countdown_row =
            render_recording_countdown_row(state.clone(), current.recording_countdown_secs, t);
        let rec_defaults_row =
            render_recording_defaults_row(state.clone(), current.recording_options, t);
        let color_row = render_color_profile_row(state.clone(), current.color_profile, t);
        let theme_row = render_theme_row(state.clone(), current.theme, t);
        let lang_row = render_language_row(state.clone(), current.language, t);

        let state_login = state.clone();
        let launch_row = view()
            .flex_col()
            .items_start()
            .gap(px(6.0))
            .child(styled_switch(
                "launch-at-login-switch",
                launch_enabled,
                t.launch_at_login,
                theme_sig,
                move |checked| state_login.toggle_launch_at_login(checked),
            ))
            .child(caption_text(t.launch_at_login_desc, theme_sig))
            .into_element();

        let diagnostics_row = render_diagnostics_row(state.clone(), current.diagnostics_enabled, t);
        let updates_row = render_updates_row(state.clone(), t);

        view()
            .w_full()
            .flex_col()
            .gap(px(16.0))
            .child(form_row(
                format!("{}{}", t.capture_shortcut, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(capture_recorder)
                    .child(caption_text(t.capture_shortcut_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.record_shortcut, t.colon),
                view()
                    .w_full()
                    .flex_col()
                    .items_start()
                    .gap(px(6.0))
                    .child(record_recorder)
                    .child(caption_text(t.record_shortcut_desc, theme_sig))
                    .into_element(),
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.save_location, t.colon),
                save_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.save_format_label, t.colon),
                format_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.filename_template_label, t.colon),
                filename_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.save_notifications_label, t.colon),
                notify_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.capture_delay_label, t.colon),
                capture_delay_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.rec_countdown_label, t.colon),
                countdown_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.rec_defaults_label, t.colon),
                rec_defaults_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.color_profile_label, t.colon),
                color_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.appearance, t.colon),
                theme_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.language, t.colon),
                lang_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.launch_at_login, t.colon),
                launch_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.diagnostics_label, t.colon),
                diagnostics_row,
                theme_sig,
            ))
            .child(form_row(
                format!("{}{}", t.updates_label, t.colon),
                updates_row,
                theme_sig,
            ))
            .into_element()
    })
}

fn render_hotkey_recorder(
    state: PrefsState,
    target: HotkeyTarget,
    hotkey: Hotkey,
    default_hotkey: Hotkey,
    rec_sig: Signal<Option<HotkeyTarget>>,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let is_custom = hotkey != default_hotkey;
    let (recorder_id, reset_id) = match target {
        HotkeyTarget::Capture => ("capture-hotkey-recorder", "capture-hotkey-reset"),
        HotkeyTarget::Record => ("record-hotkey-recorder", "record-hotkey-reset"),
    };

    let state_click = state.clone();
    let a11y_label = match target {
        HotkeyTarget::Capture => t.capture_shortcut,
        HotkeyTarget::Record => t.record_shortcut,
    };
    let hotkey_label = hotkey.display_label();
    let trigger = button()
        .test_id(recorder_id)
        .focusable(true)
        .accessibility_label(Some(a11y_label.into()))
        .flex_1()
        .min_w(px(0.0))
        .px(px(8.0))
        .py(px(5.0))
        .rounded_md()
        .focus_visible(move |s| {
            s.border_1()
                .border_color(move || PrefsPalette::resolve(theme_sig.get()).primary_border)
        })
        .hover(move |s| {
            s.bg(move || {
                let p = PrefsPalette::resolve(theme_sig.get());
                if rec_sig.get() == Some(target) {
                    p.primary_tint
                } else {
                    p.accent
                }
            })
        })
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .on_press(move |_: &()| state_click.toggle_recording_hotkey(target))
        .child(dynamic(move || {
            if rec_sig.get() == Some(target) {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(svg_icon(ICON_KEYBOARD, 14.0, move || {
                        PrefsPalette::resolve(theme_sig.get()).primary
                    }))
                    .child(
                        text(t.hotkey_press_prompt)
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).primary),
                    )
                    .into_element()
            } else {
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .child(svg_icon(ICON_KEYBOARD, 14.0, move || {
                        PrefsPalette::resolve(theme_sig.get()).muted_foreground
                    }))
                    .child(keycap(hotkey_label.clone(), theme_sig))
                    .child(
                        text(t.hotkey_click_to_record)
                            .text_xs()
                            .text_color(move || {
                                PrefsPalette::resolve(theme_sig.get()).muted_foreground
                            }),
                    )
                    .into_element()
            }
        }));

    let state_reset = state.clone();
    view()
        .w_full()
        .p(px(4.0))
        .rounded_lg()
        .border_1()
        .border_color(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if rec_sig.get() == Some(target) {
                p.primary_border
            } else {
                p.border
            }
        })
        .bg(move || {
            let p = PrefsPalette::resolve(theme_sig.get());
            if rec_sig.get() == Some(target) {
                p.primary_tint
            } else {
                p.muted
            }
        })
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(6.0))
        .child(trigger)
        .child(when(
            move || is_custom && rec_sig.get() != Some(target),
            move || {
                let s = state_reset.clone();
                outline_button(reset_id, t.hotkey_reset, false, theme_sig, move || {
                    s.reset_hotkey(target)
                })
            },
        ))
        .into_element()
}

fn render_save_location_row(
    state: PrefsState,
    current: &apus_core::settings::AppSettings,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let has_custom = current.custom_save_dir.is_some();
    let display_path = format_save_display(current);

    let mut presets = view().flex_row().items_center().gap(px(6.0)).flex_wrap();
    for &loc in SaveLocation::all() {
        let selected = !has_custom && current.save_location == loc;
        let state_loc = state.clone();
        presets = presets.child(segment_button(
            format!("save-loc-{}", loc.id()),
            t.save_location_label(loc),
            selected,
            theme_sig,
            move || state_loc.select_save_location(loc),
        ));
    }

    let state_choose = state.clone();
    let mut actions = view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .flex_wrap()
        .child(
            view()
                .px(px(8.0))
                .py(px(4.0))
                .rounded_md()
                .border_1()
                .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
                .bg(move || PrefsPalette::resolve(theme_sig.get()).muted)
                .child(
                    text(display_path)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        )
        .child(outline_icon_button(
            "choose-save-dir-btn",
            ICON_FOLDER,
            t.btn_choose_dir,
            false,
            theme_sig,
            move || state_choose.choose_custom_save_dir(),
        ));

    if has_custom {
        let state_reset = state.clone();
        let fallback_loc = current.save_location;
        actions = actions.child(outline_button(
            "reset-save-dir-btn",
            t.hotkey_reset,
            false,
            theme_sig,
            move || state_reset.select_save_location(fallback_loc),
        ));
    }

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(presets)
        .child(actions)
        .child(caption_text(t.save_location_desc, theme_sig))
        .into_element()
}

fn render_color_profile_row(
    state: PrefsState,
    current_profile: CaptureColorProfile,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &profile in CaptureColorProfile::all() {
        let state_p = state.clone();
        group = group.child(segment_button(
            format!("color-profile-{}", profile.id()),
            t.color_profile_label(profile),
            current_profile == profile,
            theme_sig,
            move || state_p.select_color_profile(profile),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.color_profile_desc, theme_sig))
        .into_element()
}

fn render_save_format_row(
    state: PrefsState,
    current_format: ImageExportFormat,
    current_quality: u8,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut formats = view().flex_row().items_center().gap(px(6.0)).flex_wrap();
    for &fmt in ImageExportFormat::all() {
        let state_f = state.clone();
        formats = formats.child(segment_button(
            format!("save-format-{}", fmt.id()),
            fmt.label(),
            current_format == fmt,
            theme_sig,
            move || state_f.select_save_format(fmt),
        ));
    }

    let mut col = view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(formats);

    if matches!(
        current_format,
        ImageExportFormat::Jpeg | ImageExportFormat::Webp
    ) {
        let mut qualities = view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_wrap()
            .child(caption_text(
                format!("{}{}", t.image_quality_label, t.colon),
                theme_sig,
            ));
        for q in QUALITY_PRESETS {
            let state_q = state.clone();
            let label = if q == 100 && current_format == ImageExportFormat::Webp {
                format!("100 · {}", t.image_quality_lossless)
            } else {
                q.to_string()
            };
            qualities = qualities.child(segment_button(
                format!("image-quality-{q}"),
                label,
                current_quality == q,
                theme_sig,
                move || state_q.select_jpeg_quality(q),
            ));
        }
        col = col.child(qualities);
    }

    col.child(caption_text(t.save_format_desc, theme_sig))
        .into_element()
}

fn render_filename_template_row(
    state: PrefsState,
    current_template: &str,
    save_format: ImageExportFormat,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let unix_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let preview = format_filename(
        current_template,
        "Apus",
        save_format.extension(),
        unix_secs,
        crate::bridge::local_utc_offset_secs(),
    );

    let mut presets = view().flex_row().items_center().gap(px(6.0)).flex_wrap();
    for (id, template) in FILENAME_PRESETS {
        let label = match id {
            "datetime" => t.filename_preset_datetime,
            "compact" => t.filename_preset_compact,
            _ => t.filename_preset_unix,
        };
        let state_t = state.clone();
        presets = presets.child(segment_button(
            format!("filename-template-{id}"),
            label,
            current_template == template,
            theme_sig,
            move || state_t.select_filename_template(template),
        ));
    }

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(presets)
        .child(
            view()
                .test_id("filename-template-preview")
                .px(px(8.0))
                .py(px(4.0))
                .rounded_md()
                .border_1()
                .border_color(move || PrefsPalette::resolve(theme_sig.get()).border)
                .bg(move || PrefsPalette::resolve(theme_sig.get()).muted)
                .child(
                    text(format!("{}{} {preview}", t.filename_preview_label, t.colon))
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        )
        .child(caption_text(t.filename_template_desc, theme_sig))
        .into_element()
}

fn render_save_notifications_row(
    state: PrefsState,
    enabled: bool,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let state_toggle = state.clone();
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(styled_switch(
            "save-notifications-switch",
            enabled,
            t.save_notifications_label,
            theme_sig,
            move |checked| {
                state_toggle.toggle_save_notifications(checked);
                if checked {
                    state_toggle.bridge.request_notifications_if_default();
                }
            },
        ))
        .child(caption_text(t.save_notifications_desc, theme_sig))
        .into_element()
}

fn render_capture_delay_row(
    state: PrefsState,
    current_secs: u8,
    lang: apus_core::settings::ResolvedLanguage,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let secs = apus_core::settings::normalize_capture_delay_secs(current_secs);
    let mut row = view().flex_row().items_center().gap(px(6.0));
    for preset in [3_u8, 5, 10] {
        let st = state.clone();
        row = row.child(segment_button(
            format!("capture-delay-{preset}"),
            fmt_duration_secs(lang, preset),
            secs == preset,
            theme_sig,
            move || st.select_capture_delay_secs(preset),
        ));
    }
    let st_dec = state.clone();
    let st_inc = state;
    let value_label = fmt_duration_secs(lang, secs);
    row = row
        .child(segment_button(
            "capture-delay-dec".to_string(),
            "−",
            false,
            theme_sig,
            move || st_dec.select_capture_delay_secs(secs.saturating_sub(1)),
        ))
        .child(
            text(value_label)
                .test_id("capture-delay-value")
                .min_w(px(36.0))
                .text_xs()
                .font_family("Menlo")
                .text_color(move || {
                    SurfaceTheme::hsla(SurfaceTheme::resolve(theme_sig.get()).ink_primary)
                }),
        )
        .child(segment_button(
            "capture-delay-inc".to_string(),
            "+",
            false,
            theme_sig,
            move || st_inc.select_capture_delay_secs(secs.saturating_add(1)),
        ));

    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(row)
        .child(caption_text(t.capture_delay_desc, theme_sig))
        .into_element()
}

fn render_recording_countdown_row(
    state: PrefsState,
    current_secs: u8,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let state_off = state.clone();
    let state_3s = state;
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(segment_button(
                    "rec-countdown-0".to_string(),
                    t.rec_countdown_off,
                    current_secs == 0,
                    theme_sig,
                    move || state_off.select_recording_countdown(0),
                ))
                .child(segment_button(
                    "rec-countdown-3".to_string(),
                    t.rec_countdown_3s,
                    current_secs >= 3,
                    theme_sig,
                    move || state_3s.select_recording_countdown(3),
                )),
        )
        .child(caption_text(t.rec_countdown_desc, theme_sig))
        .into_element()
}

fn render_recording_defaults_row(
    state: PrefsState,
    options: RecordingOptions,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let state_mp4 = state.clone();
    let state_gif = state.clone();
    let state_clicks = state.clone();
    let state_keys = state.clone();

    let mut selectors = view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_wrap()
        .child(segment_button(
            "rec-default-format-mp4".to_string(),
            RecordingFormat::Mp4.label(),
            options.format == RecordingFormat::Mp4,
            theme_sig,
            move || state_mp4.select_recording_default_format(RecordingFormat::Mp4),
        ))
        .child(segment_button(
            "rec-default-format-gif".to_string(),
            RecordingFormat::Gif.label(),
            options.format == RecordingFormat::Gif,
            theme_sig,
            move || state_gif.select_recording_default_format(RecordingFormat::Gif),
        ));

    if options.format == RecordingFormat::Mp4 {
        let state_h264 = state.clone();
        let state_hevc = state;
        selectors = selectors
            .child(
                view()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(2.0))
                    .bg(move || PrefsPalette::resolve(theme_sig.get()).border),
            )
            .child(segment_button(
                "rec-default-codec-h264".to_string(),
                VideoCodec::H264.label(),
                options.codec == VideoCodec::H264,
                theme_sig,
                move || state_h264.select_recording_default_codec(VideoCodec::H264),
            ))
            .child(segment_button(
                "rec-default-codec-hevc".to_string(),
                VideoCodec::Hevc.label(),
                options.codec == VideoCodec::Hevc,
                theme_sig,
                move || state_hevc.select_recording_default_codec(VideoCodec::Hevc),
            ));
    }

    let toggles = view()
        .flex_row()
        .items_center()
        .gap(px(14.0))
        .flex_wrap()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(styled_switch(
                    "rec-default-clicks-switch",
                    options.show_click_highlight,
                    t.rec_click_highlight,
                    theme_sig,
                    move |checked| state_clicks.toggle_recording_default_clicks(checked),
                ))
                .child(
                    text(t.rec_click_highlight)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(styled_switch(
                    "rec-default-keys-switch",
                    options.show_keystrokes,
                    t.rec_keystrokes,
                    theme_sig,
                    move |checked| state_keys.toggle_recording_default_keystrokes(checked),
                ))
                .child(
                    text(t.rec_keystrokes)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).foreground),
                ),
        );

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(8.0))
        .child(selectors)
        .child(toggles)
        .child(caption_text(t.rec_defaults_desc, theme_sig))
        .into_element()
}

fn render_theme_row(
    state: PrefsState,
    current_theme: ThemePreference,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &pref in ThemePreference::all() {
        let state_pref = state.clone();
        group = group.child(segment_button(
            format!("theme-pref-{}", pref.id()),
            t.theme_label(pref),
            current_theme == pref,
            theme_sig,
            move || state_pref.select_theme(pref),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.appearance_desc, theme_sig))
        .into_element()
}

fn render_language_row(
    state: PrefsState,
    current_lang: LanguagePreference,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let mut group = view().flex_row().items_center().gap(px(6.0));
    for &pref in LanguagePreference::all() {
        let state_lang = state.clone();
        group = group.child(segment_button(
            format!("lang-pref-{}", pref.id()),
            t.language_label(pref),
            current_lang == pref,
            theme_sig,
            move || state_lang.select_language(pref),
        ));
    }
    view()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(group)
        .child(caption_text(t.language_desc, theme_sig))
        .into_element()
}

fn render_diagnostics_row(
    state: PrefsState,
    diagnostics_enabled: bool,
    t: &'static Strings,
) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let state_toggle = state.clone();
    let state_export = state.clone();
    let state_copy = state.clone();

    let log_dir_display = diagnostics::log_file_path().parent().map_or_else(
        || shorten_home_path(&diagnostics::log_file_path().display().to_string()),
        |p| shorten_home_path(&p.display().to_string()),
    );

    view()
        .w_full()
        .flex_col()
        .items_start()
        .gap(px(6.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .flex_wrap()
                .child(styled_switch(
                    "diagnostics-switch",
                    diagnostics_enabled,
                    t.diagnostics_label,
                    theme_sig,
                    move |checked| state_toggle.toggle_diagnostics(checked),
                ))
                .child(outline_button(
                    "export-diagnostic-logs-btn",
                    t.btn_export_logs,
                    false,
                    theme_sig,
                    move || state_export.export_diagnostic_logs(),
                ))
                .child(outline_button(
                    "copy-log-dir-btn",
                    log_dir_display,
                    false,
                    theme_sig,
                    move || state_copy.copy_log_directory(),
                )),
        )
        .child(caption_text(t.diagnostics_desc, theme_sig))
        .into_element()
}

fn render_updates_row(state: PrefsState, t: &'static Strings) -> AnyElement {
    let theme_sig = state.bridge.theme_pref_signal();
    let update_sig = state.update_state;
    let progress_sig = state.update_progress;

    dynamic(move || {
        let update_state = update_sig.get();
        let snapshot = progress_sig.get();
        let checking = matches!(update_state, UpdateCheckState::Checking);
        let busy = checking
            || matches!(
                update_state,
                UpdateCheckState::Downloading(_) | UpdateCheckState::Installing(_)
            );

        let state_check = state.clone();
        let mut row = view()
            .w_full()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_wrap()
            .child(outline_button(
                "check-updates-btn",
                if checking {
                    t.updates_checking
                } else {
                    t.btn_check_updates
                },
                busy,
                theme_sig,
                move || state_check.trigger_update_check(),
            ));

        match update_state {
            UpdateCheckState::Idle | UpdateCheckState::Checking => {}
            UpdateCheckState::UpToDate => {
                row = row.child(
                    text(format!(
                        "{} (v{})",
                        t.updates_up_to_date,
                        env!("CARGO_PKG_VERSION")
                    ))
                    .text_xs()
                    .text_color(move || PrefsPalette::resolve(theme_sig.get()).muted_foreground),
                );
            }
            UpdateCheckState::Downloading(info) | UpdateCheckState::Installing(info) => {
                let installing =
                    matches!(update_sig.get_untracked(), UpdateCheckState::Installing(_));
                let label = if installing {
                    t.updates_installing.to_string()
                } else {
                    match snapshot {
                        Some(UpdateProgress {
                            downloaded,
                            total: Some(total),
                        }) if total > 0 && downloaded < total => format!(
                            "{} {} · {:.1} / {:.1} MB",
                            t.updates_downloading,
                            info.tag_name,
                            downloaded as f64 / 1_048_576.0,
                            total as f64 / 1_048_576.0
                        ),
                        Some(UpdateProgress { downloaded, total }) if total == Some(downloaded) => {
                            t.updates_verifying.to_string()
                        }
                        _ => format!("{} {}", t.updates_downloading, info.tag_name),
                    }
                };
                row = row.child(
                    text(label)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).info),
                );
                if !installing {
                    let state_cancel = state.clone();
                    row = row.child(outline_button(
                        "cancel-update-btn",
                        t.btn_cancel_update,
                        false,
                        theme_sig,
                        move || state_cancel.cancel_update_install(),
                    ));
                }
            }
            UpdateCheckState::InstallFailed(info, err) => {
                let url = info.html_url.clone();
                let state_retry = state.clone();
                row = row
                    .child(
                        text(format!("{} ({err})", t.updates_failed_hint))
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).danger),
                    )
                    .child(outline_button(
                        "retry-update-btn",
                        t.btn_update_now,
                        false,
                        theme_sig,
                        move || state_retry.start_update_install(info.clone()),
                    ))
                    .child(external_link(
                        "open-release-url-link-failed",
                        url,
                        t.btn_open_release,
                        theme_sig,
                    ));
            }
            UpdateCheckState::Available(info) => {
                let url = info.html_url.clone();
                let tag_label = info.tag_name.clone();
                let state_install = state.clone();
                let state_brew = state.clone();
                row = row
                    .child(
                        text(tag_label)
                            .text_xs()
                            .text_color(move || PrefsPalette::resolve(theme_sig.get()).info),
                    )
                    .child(primary_button(
                        "install-update-btn",
                        t.btn_update_now,
                        false,
                        theme_sig,
                        move || state_install.start_update_install(info.clone()),
                    ))
                    .child(outline_button(
                        "copy-brew-upgrade-btn",
                        t.btn_copy_brew,
                        false,
                        theme_sig,
                        move || state_brew.copy_brew_upgrade(),
                    ))
                    .child(external_link(
                        "open-release-url-link",
                        url,
                        t.btn_open_release,
                        theme_sig,
                    ));
            }
            UpdateCheckState::Failed(err) => {
                row = row.child(
                    text(err)
                        .text_xs()
                        .text_color(move || PrefsPalette::resolve(theme_sig.get()).danger),
                );
            }
        }

        row.into_element()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::settings::{AppSettings, LanguagePreference};
    use nsh_core::prelude::{Component, NoEvent, Scope};
    use nsh_engine::EngineConfig;

    use crate::bridge::AppBridge;
    use crate::settings::preferences_content;

    struct GeneralPrefsFixture;

    impl Component for GeneralPrefsFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            preferences_content(bridge)
        }
    }

    #[test]
    fn headless_general_settings_updates_export_filename_notifications_and_recording_defaults()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<GeneralPrefsFixture>());
        cfg.environment.os = nsh_core::platform::Os::MacOs;
        cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
        cfg.viewport = nsh_core::prelude::size(px(640.0), px(900.0));
        let mut app = nsh_testing::Headless::start(cfg)?;

        app.wait_for("id:save-format-png")?;
        // Quality selector stays hidden for lossless PNG.
        assert!(!app.screen().matches("id:image-quality-85")?);
        assert!(app.screen().matches("id:filename-template-preview")?);

        // Switching to JPEG reveals quality preset selector.
        app.press("id:save-format-jpeg")?;
        app.wait_for("id:image-quality-85")?;
        app.press("id:image-quality-95")?;
        app.wait_for("text:/\\.jpg/")?;

        // Switching to WebP shows lossless label for 100 and updates preview extension.
        app.press("id:save-format-webp")?;
        app.wait_for("100 · Lossless")?;
        app.wait_for("text:/\\.webp/")?;

        // Filename preset selector updates live preview.
        app.press("id:filename-template-compact")?;
        app.wait_for("text:/Apus-\\d{4}-\\d{2}-\\d{2}_\\d{2}-\\d{2}-\\d{2}\\.webp/")?;
        app.press("id:filename-template-unix")?;
        app.wait_for("text:/Apus-\\d+\\.webp/")?;

        // Toggle save notifications & countdown.
        app.press("id:save-notifications-switch")?;
        app.press("id:rec-countdown-3")?;
        app.settle();

        // Recording defaults: codec visible for MP4, hidden for GIF.
        assert!(app.screen().matches("id:rec-default-codec-h264")?);
        app.press("id:rec-default-codec-hevc")?;
        app.press("id:rec-default-clicks-switch")?;
        app.press("id:rec-default-keys-switch")?;
        app.settle();
        app.press("id:rec-default-format-gif")?;
        app.settle();
        assert!(!app.screen().matches("id:rec-default-codec-h264")?);

        Ok(())
    }
}
