//! Standalone macOS UI scene host for automated documentation screenshots.
//!
//! Run via `./scripts/capture-docs-assets.sh` (or directly with
//! `APUS_DOCS_SCENE=<scene> cargo run -p apus-app --example capture_docs_assets`).
//! Supported scenes:
//! - `prefs_general` — Preferences window (General tab)
//! - `recording_preview` — Post-recording Preview modal with synthetic MP4
//! - `smart_pin` — Floating Smart Pin window with synthetic artwork

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use apus_app::bridge::{AppBridge, PinEntry};
use apus_app::recording::preview::{CompletedRecording, recording_preview_content};
use apus_app::settings::preferences_content;
use apus_app::theme::to_nsh_appearance;
use apus_core::coords::{LogicalPoint, LogicalSize, PhysicalSize};
use apus_core::pin::PinState;
use apus_core::recording::RecordingFormat;
use apus_core::settings::{AppSettings, LanguagePreference, ThemePreference};
use nsh_core::access::Capabilities;
use nsh_core::desktop::{
    TitleBarOptions, TitleBarStyle, WindowAttributes, WindowFrameStyle, WindowKind, WindowLevel,
    WindowPosition,
};
use nsh_core::element::desktop::window as desktop_window;
use nsh_core::prelude::*;
use nsh_engine::Root;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    PrefsGeneral,
    RecordingPreview,
    SmartPin,
}

impl Scene {
    fn from_env() -> Self {
        match std::env::var("APUS_DOCS_SCENE").as_deref() {
            Ok("recording_preview") => Self::RecordingPreview,
            Ok("smart_pin") => Self::SmartPin,
            _ => Self::PrefsGeneral,
        }
    }
}

struct DocsSceneApp;

impl Component for DocsSceneApp {
    type Props = ();
    type Event = NoEvent;

    fn view(_: (), _: Scope<Self::Event>) -> impl IntoElement {
        let scene = Scene::from_env();
        let settings = AppSettings {
            theme: ThemePreference::Dark,
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let open = signal(true);

        match scene {
            Scene::PrefsGeneral => {
                let mut title_bar = TitleBarOptions::default();
                title_bar.style = TitleBarStyle::Hidden;
                title_bar.controls_offset = Some(point(px(14.0), px(12.0)));
                let mut attrs = WindowAttributes::default();
                attrs.title_bar = Some(title_bar);

                desktop_window()
                    .id("docs-prefs-general")
                    .kind(WindowKind::Normal)
                    .title("Apus Preferences")
                    .attributes(attrs)
                    .default_position(WindowPosition::Center)
                    .default_size(size(px(640.0), px(576.0)))
                    .open(open)
                    .content(move || preferences_content(bridge.clone()))
                    .into_element()
            }
            Scene::RecordingPreview => {
                let mp4_path = std::env::temp_dir()
                    .join(format!("apus-docs-preview-{}.mp4", std::process::id()));
                let _ =
                    apus_platform::media::write_synthetic_mp4_fixture(&mp4_path, 960, 540, 90, 30);
                let rec = CompletedRecording {
                    session_id: 1,
                    temp_path: mp4_path,
                    format: RecordingFormat::Mp4,
                    duration_secs: 3,
                    scale_factor: 2.0,
                    warning: None,
                };

                let attrs = WindowAttributes::default();

                desktop_window()
                    .id("docs-recording-preview")
                    .kind(WindowKind::Normal)
                    .title("Apus Recording Preview")
                    .attributes(attrs)
                    .default_position(WindowPosition::Center)
                    .default_size(size(px(860.0), px(640.0)))
                    .open(open)
                    .content(move || recording_preview_content(rec.clone(), bridge.clone()))
                    .into_element()
            }
            Scene::SmartPin => {
                let w = 960u32;
                let h = 600u32;
                let rgba = synthetic_pin_rgba(w, h);
                let entry = PinEntry {
                    id: 1,
                    rgba: Arc::from(rgba),
                    pixel_size: PhysicalSize::new(w, h),
                    origin: LogicalPoint::new(200.0, 140.0),
                    scale_factor: 2.0,
                    state: PinState::new(LogicalSize::new(f64::from(w) / 2.0, f64::from(h) / 2.0)),
                };

                let mut attrs = WindowAttributes::default();
                attrs.frame = Some(WindowFrameStyle::None);
                attrs.level = Some(WindowLevel::Floating);

                desktop_window()
                    .id("docs-smart-pin")
                    .kind(WindowKind::Panel)
                    .title("Apus Pin")
                    .attributes(attrs)
                    .default_position(WindowPosition::Center)
                    .default_size(size(px(480.0), px(300.0)))
                    .open(open)
                    .content(move || apus_app::pin::pin_content(entry.clone(), bridge.clone()))
                    .into_element()
            }
        }
    }
}

fn synthetic_pin_rgba(width: u32, height: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        let ny = y as f32 / height as f32;
        for x in 0..width {
            let nx = x as f32 / width as f32;
            let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
            let mut r = (14.0 + nx * 16.0 + ny * 10.0) as u8;
            let mut g = (20.0 + nx * 36.0 + ny * 18.0) as u8;
            let mut b = (36.0 + nx * 64.0 + ny * 26.0) as u8;

            // Stylized code bars inside the card.
            let line = y / 38;
            let in_bar = (y % 38) >= 12 && (y % 38) <= 22 && (2..=13).contains(&line);
            if in_bar && x >= 68 {
                let bar_len = 200 + ((line * 137) % 440);
                if x <= bar_len {
                    if x < 160 {
                        r = 56;
                        g = 189;
                        b = 248;
                    } else if line % 3 == 0 {
                        r = 125;
                        g = 211;
                        b = 252;
                    } else {
                        r = 226;
                        g = 232;
                        b = 240;
                    }
                }
            }
            // Title bar dots.
            let dot_y = y as i32 - 36;
            if dot_y * dot_y <= 64 {
                for (dx, color) in [
                    (46i32, (255, 95, 86)),
                    (74i32, (255, 189, 46)),
                    (102i32, (39, 201, 63)),
                ] {
                    let d = x as i32 - dx;
                    if d * d + dot_y * dot_y <= 49 {
                        (r, g, b) = color;
                    }
                }
            }
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = 255;
        }
    }
    buf
}

fn docs_root() -> Root {
    let mut capabilities = Capabilities::all();
    if let Some(windows) = capabilities.windows.as_mut() {
        windows.overlay = true;
        windows.levels = vec![
            WindowLevel::Normal,
            WindowLevel::Floating,
            WindowLevel::AboveDock,
            WindowLevel::ScreenSaver,
        ];
    }
    Root::new::<DocsSceneApp>(|| ())
        .app_id("com.apus.docs-capture")
        .capabilities(capabilities)
}

fn main() -> ExitCode {
    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos::{ActivationPolicy, AppOptions, AppSource, Limits, run_app};

        let _ = PathBuf::new();
        let options = AppOptions {
            app_id: "com.apus.docs-capture".to_string(),
            title: "Apus".to_string(),
            activation_policy: ActivationPolicy::Regular,
            keep_alive_on_close: false,
            appearance: to_nsh_appearance(ThemePreference::Dark),
            limits: Limits::standalone(),
            ..AppOptions::default()
        };
        run_app(AppSource::Rust(docs_root()), options)
    }

    #[cfg(not(target_os = "macos"))]
    {
        ExitCode::FAILURE
    }
}
