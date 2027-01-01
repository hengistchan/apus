use super::*;
use apus_core::settings::CaptureColorProfile;
use nsh_core::prelude::{Component, IntoElement, NoEvent, Scope, view};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;

fn make_key_event(key: &'static str, code: &'static str, mods: HotkeyModifiers) -> KeyEvent {
    let mut event = KeyEvent::default();
    event.key = key.into();
    event.code = code.into();
    event.modifiers.cmd = mods.cmd;
    event.modifiers.ctrl = mods.ctrl;
    event.modifiers.alt = mods.alt;
    event.modifiers.shift = mods.shift;
    event
}

#[test]
fn shorten_home_path_and_format_save_display() {
    assert_eq!(
        shorten_home_path("/opt/apus-captures"),
        "/opt/apus-captures"
    );
    if let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        assert_eq!(shorten_home_path(&home), "~");
        assert_eq!(shorten_home_path(&format!("{home}/Shots")), "~/Shots");
    }

    let mut settings = AppSettings {
        save_location: SaveLocation::Pictures,
        custom_save_dir: None,
        ..AppSettings::default()
    };
    assert_eq!(format_save_display(&settings), "~/Pictures");
    settings.save_location = SaveLocation::Downloads;
    assert_eq!(format_save_display(&settings), "~/Downloads");
    settings.custom_save_dir = Some("/opt/custom/dir".to_string());
    assert_eq!(format_save_display(&settings), "/opt/custom/dir");
}

#[test]
fn modifier_only_detection_and_dom_code_parsing() {
    for key in [
        "shift", "control", "alt", "meta", "super", "command", "option", "platform", "capslock",
        "fn", "altgraph",
    ] {
        assert!(is_modifier_only_key(key), "expected modifier: {key}");
    }
    for key in ["a", "escape", "f1", "space", "enter"] {
        assert!(!is_modifier_only_key(key), "expected non-modifier: {key}");
    }

    assert_eq!(parse_dom_code("KeyA"), HotkeyKey::from_token("A"));
    assert_eq!(parse_dom_code("Digit4"), HotkeyKey::from_token("4"));
    assert_eq!(parse_dom_code("F12"), Some(HotkeyKey::F12));
    assert_eq!(parse_dom_code("Space"), Some(HotkeyKey::Space));
    assert_eq!(parse_dom_code("ArrowUp"), Some(HotkeyKey::Up));
    assert_eq!(parse_dom_code("BracketLeft"), Some(HotkeyKey::BracketLeft));
    assert_eq!(parse_dom_code("UnknownCode"), None);

    // Prefers physical DOM `code` (e.g. macOS Option+X reports key "≈").
    let opt_x = make_key_event(
        "≈",
        "KeyX",
        HotkeyModifiers {
            alt: true,
            ..HotkeyModifiers::default()
        },
    );
    assert_eq!(parse_key_event(&opt_x), HotkeyKey::from_token("X"));

    // Falls back to logical `key` when DOM `code` is empty.
    let fallback = make_key_event("s", "", HotkeyModifiers::default());
    assert_eq!(parse_key_event(&fallback), HotkeyKey::from_token("S"));
}

#[test]
fn prefs_state_tabs_and_hotkey_recording_transitions() -> Result<(), Box<dyn std::error::Error>> {
    struct PrefsHarness;
    impl Component for PrefsHarness {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let state = PrefsState::new(bridge.clone());
            assert_eq!(state.active_tab.get_untracked(), PreferencesTab::General);

            // Tab cycling wraps around and cancels active hotkey recording.
            state.toggle_recording_hotkey(HotkeyTarget::Capture);
            assert_eq!(
                state.recording_target.get_untracked(),
                Some(HotkeyTarget::Capture)
            );
            state.select_next_tab();
            assert_eq!(state.active_tab.get_untracked(), PreferencesTab::Toolbar);
            assert_eq!(state.recording_target.get_untracked(), None);
            state.select_prev_tab();
            state.select_prev_tab();
            assert_eq!(state.active_tab.get_untracked(), PreferencesTab::Shortcuts);

            // Keyboard navigation when not recording.
            state.handle_key_down(&make_key_event(
                "ArrowRight",
                "ArrowRight",
                HotkeyModifiers::default(),
            ));
            assert_eq!(state.active_tab.get_untracked(), PreferencesTab::General);
            state.handle_key_down(&make_key_event(
                "3",
                "Digit3",
                HotkeyModifiers {
                    cmd: true,
                    ..HotkeyModifiers::default()
                },
            ));
            assert_eq!(
                state.active_tab.get_untracked(),
                PreferencesTab::Permissions
            );

            // Conflict with the opposite slot is rejected without overwriting.
            let record_default = bridge.settings_snapshot().record_hotkey;
            state.toggle_recording_hotkey(HotkeyTarget::Capture);
            state.apply_hotkey(HotkeyTarget::Capture, record_default);
            assert_eq!(
                state.recording_target.get_untracked(),
                Some(HotkeyTarget::Capture)
            );
            assert!(state.status_note.get_untracked().is_some());
            assert_eq!(
                bridge.settings_snapshot().capture_hotkey,
                Hotkey::DEFAULT_CAPTURE
            );

            // Modifier-only event is ignored; bare Escape cancels recording.
            state.status_note.set(None);
            state.handle_key_down(&make_key_event(
                "Shift",
                "ShiftLeft",
                HotkeyModifiers {
                    shift: true,
                    ..HotkeyModifiers::default()
                },
            ));
            assert_eq!(
                state.recording_target.get_untracked(),
                Some(HotkeyTarget::Capture)
            );
            assert_eq!(state.status_note.get_untracked(), None);
            state.handle_key_down(&make_key_event(
                "Escape",
                "Escape",
                HotkeyModifiers::default(),
            ));
            assert_eq!(state.recording_target.get_untracked(), None);

            // Recording rejects keys without modifiers and commits valid combos.
            state.toggle_recording_hotkey(HotkeyTarget::Capture);
            state.handle_key_down(&make_key_event("k", "KeyK", HotkeyModifiers::default()));
            assert!(state.status_note.get_untracked().is_some());
            assert_eq!(
                state.recording_target.get_untracked(),
                Some(HotkeyTarget::Capture)
            );
            let combo = HotkeyModifiers {
                cmd: true,
                shift: true,
                ..HotkeyModifiers::default()
            };
            state.handle_key_down(&make_key_event("k", "KeyK", combo));
            assert_eq!(state.recording_target.get_untracked(), None);
            assert_eq!(
                bridge.settings_snapshot().capture_hotkey,
                Hotkey::new(combo, HotkeyKey::K)
            );

            // Reset restores default shortcut.
            state.reset_hotkey(HotkeyTarget::Capture);
            assert_eq!(
                bridge.settings_snapshot().capture_hotkey,
                Hotkey::DEFAULT_CAPTURE
            );

            // Toggle recording same target twice cancels it.
            state.toggle_recording_hotkey(HotkeyTarget::Record);
            assert_eq!(
                state.recording_target.get_untracked(),
                Some(HotkeyTarget::Record)
            );
            state.toggle_recording_hotkey(HotkeyTarget::Record);
            assert_eq!(state.recording_target.get_untracked(), None);

            view()
        }
    }

    let _app = Headless::start(EngineConfig::new(
        nsh_testing::windowed_root::<PrefsHarness>(),
    ))?;
    Ok(())
}

#[test]
fn prefs_state_settings_validation_and_toolbar_helpers() -> Result<(), Box<dyn std::error::Error>> {
    struct SettingsHarness;
    impl Component for SettingsHarness {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                custom_save_dir: Some("/opt/custom".to_string()),
                ..AppSettings::default()
            });
            let state = PrefsState::new(bridge.clone());

            // Save preset clears custom_save_dir.
            state.select_save_location(SaveLocation::Downloads);
            let snap = bridge.settings_snapshot();
            assert_eq!(snap.save_location, SaveLocation::Downloads);
            assert_eq!(snap.custom_save_dir, None);

            // JPEG quality clamping & countdown normalization.
            state.select_jpeg_quality(1);
            assert_eq!(bridge.settings_snapshot().jpeg_quality, MIN_JPEG_QUALITY);
            state.select_jpeg_quality(250);
            assert_eq!(bridge.settings_snapshot().jpeg_quality, MAX_JPEG_QUALITY);
            state.select_capture_delay_secs(0);
            assert_eq!(bridge.settings_snapshot().capture_delay_secs, 1);
            state.select_capture_delay_secs(7);
            assert_eq!(bridge.settings_snapshot().capture_delay_secs, 7);
            state.select_capture_delay_secs(99);
            assert_eq!(bridge.settings_snapshot().capture_delay_secs, 30);

            state.select_recording_countdown(2);
            assert_eq!(bridge.settings_snapshot().recording_countdown_secs, 0);
            state.select_recording_countdown(5);
            assert_eq!(bridge.settings_snapshot().recording_countdown_secs, 3);

            // General & recording preference setters.
            state.select_theme(ThemePreference::Dark);
            state.select_language(LanguagePreference::SimplifiedChinese);
            state.select_color_profile(CaptureColorProfile::DisplayP3);
            state.select_save_format(ImageExportFormat::Webp);
            state.select_filename_template("Shot-{date}");
            state.toggle_save_notifications(false);
            state.select_recording_default_format(RecordingFormat::Gif);
            state.select_recording_default_codec(VideoCodec::Hevc);
            state.toggle_recording_default_clicks(true);
            state.toggle_recording_default_keystrokes(true);
            let snap = bridge.settings_snapshot();
            assert_eq!(snap.theme, ThemePreference::Dark);
            assert_eq!(snap.language, LanguagePreference::SimplifiedChinese);
            assert_eq!(snap.color_profile, CaptureColorProfile::DisplayP3);
            assert_eq!(snap.save_format, ImageExportFormat::Webp);
            assert_eq!(snap.filename_template, "Shot-{date}");
            assert!(!snap.save_notifications);
            assert_eq!(snap.recording_options.format, RecordingFormat::Gif);
            assert_eq!(snap.recording_options.codec, VideoCodec::Hevc);
            assert!(snap.recording_options.show_click_highlight);
            assert!(snap.recording_options.show_keystrokes);

            // Toolbar customization & reset.
            let default_toolbar = AppSettings::default().toolbar;
            state.toggle_toolbar_tool(ToolbarToolId::Rectangle);
            assert_ne!(bridge.settings_snapshot().toolbar, default_toolbar);
            state.move_toolbar_tool_down(ToolbarToolId::Arrow);
            state.move_toolbar_tool_up(ToolbarToolId::Arrow);
            state.reset_toolbar_tools();
            assert_eq!(bridge.settings_snapshot().toolbar, default_toolbar);

            // Cleanup drops any active suspension guard and flags cancellation.
            state.toggle_recording_hotkey(HotkeyTarget::Capture);
            state.cleanup_on_close();
            assert!(
                state
                    .update_cancel
                    .lock()
                    .expect("update_cancel lock")
                    .load(Ordering::Acquire)
            );

            view()
        }
    }

    let _app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        SettingsHarness,
    >()))?;
    Ok(())
}
