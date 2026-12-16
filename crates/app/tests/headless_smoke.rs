//! Headless NSH UI tests for `captr-app` Preferences using `nsh-testing`.
//!
//! Verifies that Captr's Preferences window, tab navigation, theme/language
//! reactivity, save directory selection, toolbar customization, permissions
//! toggles, and hotkey recorder mount and interact cleanly under
//! `cargo test --workspace` with zero GPU or display server required.

use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use captr_core::recording::{RecordingAudioConfig, RecordingFormat, RecordingOptions};
use captr_core::settings::{
    AppSettings, LanguagePreference, SaveLocation, ThemePreference, ToolbarToolId,
};
use nsh_core::prelude::{Component, IntoElement, NoEvent, Prop, Props, Scope, effect};
use nsh_engine::EngineConfig;

use captr_app::bridge::{AppBridge, SharedSettings};
use captr_app::recording::preview::{CompletedRecording, recording_preview_content};
use captr_app::recording::recording_hud_content;
use captr_app::settings::preferences_content;

static FIXTURE_SLOTS: OnceLock<Mutex<Vec<SharedSettings>>> = OnceLock::new();

fn register_fixture(settings: SharedSettings) -> usize {
    let slots = FIXTURE_SLOTS.get_or_init(|| Mutex::new(Vec::new()));
    let mut guard = slots
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let idx = guard.len();
    guard.push(settings);
    idx
}

fn fixture_settings(slot: usize) -> SharedSettings {
    let slots = FIXTURE_SLOTS.get_or_init(|| Mutex::new(Vec::new()));
    let guard = slots
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(slot).cloned().unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Props)]
struct FixtureProps {
    slot: Prop<usize>,
}

struct SharedFixture;

impl Component for SharedFixture {
    type Props = FixtureProps;
    type Event = NoEvent;

    fn view(props: FixtureProps, _cx: Scope<Self::Event>) -> impl IntoElement {
        let shared = fixture_settings(props.slot.get_untracked());
        let bridge = AppBridge::headless(shared.get());
        let bridge_settings = bridge.settings;
        effect(move || {
            let latest = bridge_settings.get();
            shared.update(|slot| *slot = latest);
        });
        preferences_content(bridge)
    }
}

fn start_preferences(
    initial: AppSettings,
) -> Result<(nsh_testing::Headless, SharedSettings), Box<dyn std::error::Error>> {
    let shared = SharedSettings::in_memory(initial);
    let slot = register_fixture(shared.clone());
    let mut cfg = EngineConfig::new(nsh_testing::windowed_root_with::<SharedFixture>(
        move || FixtureProps {
            slot: Prop::from(slot),
        },
    ));
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport =
        nsh_core::prelude::size(nsh_core::prelude::px(640.0), nsh_core::prelude::px(576.0));
    let app = nsh_testing::Headless::start(cfg)?;
    Ok((app, shared))
}

#[test]
fn headless_preferences_renders_localized_title_and_general_controls()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, _shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        ..AppSettings::default()
    })?;

    app.wait_for("Captr Preferences")?;
    assert!(app.shows("General"));
    assert!(app.shows("Toolbar"));
    assert!(app.shows("Permissions"));
    assert!(app.shows("Shortcuts"));
    assert!(app.shows("Capture shortcut:"));
    assert!(app.shows("Record shortcut:"));
    assert!(app.shows("Save location:"));
    assert!(app.shows("Appearance:"));
    assert!(app.shows("Language:"));
    assert!(app.shows("Check for updates"));
    Ok(())
}

#[test]
fn headless_preferences_switches_tabs_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let (mut app, _shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        ..AppSettings::default()
    })?;

    app.wait_for("Captr Preferences")?;

    // Switch to Toolbar tab
    app.press("id:tab-toolbar")?;
    app.wait_for("Reset default")?;
    assert!(app.shows("Rectangle (R)"));

    // Switch to Permissions tab
    app.press("id:tab-permissions")?;
    app.wait_for("Screen Recording:")?;
    assert!(app.shows("UI-Element Smart Snap:"));
    assert!(app.shows("Mic:"));

    // Switch to Shortcuts tab
    app.press("id:tab-shortcuts")?;
    app.wait_for("Capture Overlay")?;
    assert!(app.shows("Smart Pin"));
    assert!(app.shows("In-selection OCR"));

    // Switch back to General tab
    app.press("id:tab-general")?;
    app.wait_for("Capture shortcut:")?;
    Ok(())
}

#[test]
fn headless_preferences_language_and_theme_react_immediately()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        theme: ThemePreference::Dark,
        ..AppSettings::default()
    })?;

    app.wait_for("Captr Preferences")?;

    // Switch language to Simplified Chinese
    app.press("id:lang-pref-zh-cn")?;
    app.wait_for("Captr 偏好设置")?;
    assert!(app.shows("通用"));
    assert!(app.shows("工具栏"));
    assert!(app.shows("权限与吸附"));
    assert_eq!(shared.get().language, LanguagePreference::SimplifiedChinese);

    // Switch theme to Light
    app.press("id:theme-pref-light")?;
    app.settle();
    assert_eq!(shared.get().theme, ThemePreference::Light);

    // Switch theme to System
    app.press("id:theme-pref-system")?;
    app.settle();
    assert_eq!(shared.get().theme, ThemePreference::System);

    // Switch language back to English
    app.press("id:lang-pref-en")?;
    app.wait_for("Captr Preferences")?;
    assert_eq!(shared.get().language, LanguagePreference::English);
    Ok(())
}

#[test]
fn headless_preferences_updates_save_location_and_custom_folder()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        save_location: SaveLocation::Desktop,
        ..AppSettings::default()
    })?;

    app.wait_for("~/Desktop")?;

    // Switch to Pictures preset
    app.press("id:save-loc-pictures")?;
    app.wait_for("~/Pictures")?;
    assert_eq!(shared.get().save_location, SaveLocation::Pictures);
    assert_eq!(shared.get().custom_save_dir, None);

    // Pick a custom folder via mocked NSH pick_paths dialog
    app.on_pick_paths(vec![PathBuf::from("/tmp/captr-custom-shots")])?;
    app.press("id:choose-save-dir-btn")?;
    app.wait_for("/tmp/captr-custom-shots")?;
    assert_eq!(
        shared.get().custom_save_dir.as_deref(),
        Some("/tmp/captr-custom-shots")
    );

    // Reset back to preset
    app.press("id:reset-save-dir-btn")?;
    app.wait_for("~/Pictures")?;
    assert_eq!(shared.get().custom_save_dir, None);
    Ok(())
}

#[test]
fn headless_preferences_updates_diagnostics_toolbar_and_permissions()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        diagnostics_enabled: true,
        ui_element_snap: false,
        ..AppSettings::default()
    })?;

    app.wait_for("Captr Preferences")?;

    // Toggle diagnostics off
    app.press("id:diagnostics-switch")?;
    app.settle();
    assert!(!shared.get().diagnostics_enabled);

    // Toggle a toolbar tool off and then reset defaults
    app.press("id:tab-toolbar")?;
    app.wait_for("Reset default")?;
    app.press("id:tb-switch-vis-rect")?;
    app.settle();
    assert!(
        !shared
            .get()
            .toolbar
            .visible_tools
            .contains(&ToolbarToolId::Rectangle)
    );
    app.press("id:tb-reset-default")?;
    app.settle();
    assert!(
        shared
            .get()
            .toolbar
            .visible_tools
            .contains(&ToolbarToolId::Rectangle)
    );

    // Toggle UI-Element Smart Snap on in Permissions tab
    app.press("id:tab-permissions")?;
    app.wait_for("UI-Element Smart Snap:")?;
    app.press("id:toggle-ui-snap")?;
    app.wait_for("Grant Accessibility")?;
    assert!(shared.get().ui_element_snap);
    Ok(())
}

#[test]
fn headless_preferences_hotkey_recorder_enters_and_cancels()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, _shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        ..AppSettings::default()
    })?;

    app.wait_for("Click to record")?;

    // Enter recording mode
    app.press("id:capture-hotkey-recorder")?;
    app.wait_for("Press shortcut… (Esc to cancel)")?;

    // Clicking the recorder again cancels recording cleanly
    app.press("id:capture-hotkey-recorder")?;
    app.wait_for("Click to record")?;
    Ok(())
}

#[test]
fn headless_preferences_arrow_navigation_hotkey_enter_space_and_copied_dir()
-> Result<(), Box<dyn std::error::Error>> {
    let (mut app, _shared) = start_preferences(AppSettings {
        language: LanguagePreference::English,
        ..AppSettings::default()
    })?;

    app.wait_for("Captr Preferences")?;
    let initial_counts = app.work_counts()?;
    assert!(initial_counts.layouts > 0);
    assert!(initial_counts.layouts < 2_500);

    // Left/Right arrow navigation cycles across all 4 tabs and wraps cleanly.
    app.press_key("right")?;
    app.wait_for("Reset default")?;
    app.press_key("right")?;
    app.wait_for("Screen Recording:")?;
    app.press_key("right")?;
    app.wait_for("Capture Overlay")?;
    app.press_key("right")?;
    app.wait_for("Capture shortcut:")?;
    app.press_key("left")?;
    app.wait_for("Capture Overlay")?;
    app.press_key("right")?;
    app.wait_for("Capture shortcut:")?;

    let after_tabs = app.work_counts()?;
    assert!(
        after_tabs.layouts < 8_000,
        "tab navigation caused excessive layout passes: {}",
        after_tabs.layouts
    );

    // Copy log directory shows localized "Copied <dir>" status note.
    app.press("id:copy-log-dir-btn")?;
    app.wait_for("text:/^Copied /")?;

    // Switch to Simplified Chinese and verify localized copy status note.
    app.press("id:lang-pref-zh-cn")?;
    app.wait_for("Captr 偏好设置")?;
    app.press("id:copy-log-dir-btn")?;
    app.wait_for("text:/^已复制 /")?;
    app.press("id:lang-pref-en")?;
    app.wait_for("Captr Preferences")?;

    // Tab to `capture-hotkey-recorder`, then activate it with Enter and cancel with Escape;
    // repeat with Space.
    let mut reached_recorder = false;
    for _ in 0..6 {
        app.press_key("tab")?;
        app.press_key("enter")?;
        if app.shows("Press shortcut… (Esc to cancel)") {
            reached_recorder = true;
            break;
        }
    }
    assert!(
        reached_recorder,
        "Tab + Enter should activate focused capture-hotkey-recorder"
    );
    app.press_key("escape")?;
    app.wait_for("Click to record")?;
    app.press_key("space")?;
    app.wait_for("Press shortcut… (Esc to cancel)")?;
    app.press_key("escape")?;
    app.wait_for("Click to record")?;

    Ok(())
}

struct RecordingHudFixture;

impl Component for RecordingHudFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        let options = RecordingOptions {
            audio: RecordingAudioConfig {
                capture_system_audio: true,
                capture_microphone: true,
            },
            show_click_highlight: true,
            show_keystrokes: false,
            ..RecordingOptions::default()
        };
        recording_hud_content(bridge, options)
    }
}

#[test]
fn headless_recording_hud_renders_badges_toggles_and_bounded_work_counts()
-> Result<(), Box<dyn std::error::Error>> {
    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<RecordingHudFixture>());
    cfg.viewport =
        nsh_core::prelude::size(nsh_core::prelude::px(480.0), nsh_core::prelude::px(64.0));
    let mut app = nsh_testing::Headless::start(cfg)?;

    app.wait_for("00:00 · MP4 · 60fps")?;
    assert!(app.shows("SYS"));
    assert!(app.shows("MIC"));
    assert!(app.shows("Clicks"));
    assert!(app.shows("Keys"));
    assert!(app.shows("Stop"));

    let counts_initial = app.work_counts()?;
    assert!(counts_initial.layouts > 0);
    assert!(counts_initial.layouts < 1_000);

    app.press("id:rec-hud-clicks")?;
    app.press("id:rec-hud-keys")?;
    app.settle();

    let counts_after = app.work_counts()?;
    assert!(
        counts_after.layouts < 2_000,
        "HUD toggles caused excessive layouts: {}",
        counts_after.layouts
    );
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Props)]
struct PreviewFixtureProps {
    is_zh_cn: Prop<bool>,
}

struct RecordingPreviewFixture;

impl Component for RecordingPreviewFixture {
    type Props = PreviewFixtureProps;
    type Event = NoEvent;

    fn view(props: PreviewFixtureProps, _cx: Scope<Self::Event>) -> impl IntoElement {
        let language = if props.is_zh_cn.get_untracked() {
            LanguagePreference::SimplifiedChinese
        } else {
            LanguagePreference::English
        };
        let bridge = AppBridge::headless(AppSettings {
            language,
            ..AppSettings::default()
        });
        let rec = CompletedRecording {
            session_id: 42,
            temp_path: PathBuf::from("/tmp/captr-headless-nonexistent.mp4"),
            format: RecordingFormat::Mp4,
            duration_secs: 4,
            scale_factor: 2.0,
        };
        recording_preview_content(rec, bridge)
    }
}

#[test]
fn headless_recording_preview_supports_formats_playback_controls_i18n_and_work_counts()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app =
        nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root_with::<
            RecordingPreviewFixture,
        >(|| PreviewFixtureProps {
            is_zh_cn: Prop::from(false),
        })))?;

    app.wait_for("Save As… (⇧⌘S)")?;
    assert!(app.shows("Reveal"));
    assert!(app.shows("Open in player"));
    assert!(app.shows("Pause"));
    assert!(app.shows("1×"));

    let initial_counts = app.work_counts()?;
    assert!(initial_counts.layouts > 0);
    assert!(initial_counts.layouts < 2_000);

    // Cycle playback speed and toggle Play/Pause.
    app.press("id:preview-rate-btn")?;
    app.wait_for("1.5×")?;
    app.press("id:preview-rate-btn")?;
    app.wait_for("2×")?;
    app.press("id:preview-play-btn")?;
    app.wait_for("Play")?;

    // Switch to GIF format -> reveals FPS & localized Quality strip.
    app.press("id:preview-format-gif")?;
    app.wait_for("Quality")?;
    assert!(app.shows("Orig"));
    assert!(app.shows("FPS"));

    let after_counts = app.work_counts()?;
    assert!(
        after_counts.layouts < 4_500,
        "Preview interactions caused excessive layouts: {}",
        after_counts.layouts
    );

    // Verify Simplified Chinese localization in preview.
    let mut app_zh =
        nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root_with::<
            RecordingPreviewFixture,
        >(|| PreviewFixtureProps {
            is_zh_cn: Prop::from(true),
        })))?;
    app_zh.wait_for("另存为… (⇧⌘S)")?;
    assert!(app_zh.shows("在访达中显示"));
    app_zh.press("id:preview-format-gif")?;
    app_zh.wait_for("画质")?;
    assert!(app_zh.shows("原画"));

    Ok(())
}
