use std::time::{SystemTime, UNIX_EPOCH};

use apus_core::capture::{CaptureDelay, MAX_RECENT_CAPTURES, RecentCapture, RecentCaptureKind};
use apus_core::coords::{DisplayInfo, PhysicalSize};
use apus_core::image::RgbaImageData;
use apus_core::settings::{Hotkey, HotkeyKey, HotkeyModifiers, ImageExportFormat};

use super::shortcuts::tray_labels;
use super::*;

#[test]
fn hotkey_conversion_matches_nsh_shortcut_syntax() {
    let hk = Hotkey {
        modifiers: HotkeyModifiers::CMD_SHIFT,
        key: HotkeyKey::A,
    };
    assert_eq!(hotkey_to_nsh_keystroke(hk), "mod+shift+a");

    let f4 = Hotkey {
        modifiers: HotkeyModifiers::NONE,
        key: HotkeyKey::F4,
    };
    assert_eq!(hotkey_to_nsh_keystroke(f4), "f4");
}

#[test]
fn tray_labels_localize_en_and_zh_cn() {
    let cap = Hotkey {
        modifiers: HotkeyModifiers::CMD_SHIFT,
        key: HotkeyKey::A,
    };
    let rec = Hotkey {
        modifiers: HotkeyModifiers::CMD_SHIFT,
        key: HotkeyKey::R,
    };

    let (en_cap, en_rec, en_prefs, en_upd, en_quit) = tray_labels(ResolvedLanguage::En, cap, rec);
    assert!(en_cap.starts_with("Capture Area"));
    assert!(en_rec.starts_with("Record Screen"));
    assert_eq!(en_prefs, "Preferences…");
    assert_eq!(en_upd, "Check for Updates…");
    assert_eq!(en_quit, "Quit Apus");

    let (zh_cap, zh_rec, zh_prefs, zh_upd, zh_quit) = tray_labels(ResolvedLanguage::ZhCn, cap, rec);
    assert!(zh_cap.starts_with("截取区域"));
    assert!(zh_rec.starts_with("录制屏幕"));
    assert_eq!(zh_prefs, "偏好设置…");
    assert_eq!(zh_upd, "检查更新…");
    assert_eq!(zh_quit, "退出 Apus");
}

#[test]
fn parse_url_command_validates_scheme_and_host_strictly() {
    assert_eq!(
        parse_url_command("apus://capture"),
        Some(UrlCommand::Capture)
    );
    assert_eq!(
        parse_url_command("APUS://record/"),
        Some(UrlCommand::Record)
    );
    assert_eq!(
        parse_url_command("  apus://pin-clipboard  "),
        Some(UrlCommand::PinClipboard)
    );
    assert_eq!(
        parse_url_command("apus://preferences?tab=general"),
        Some(UrlCommand::Preferences)
    );

    assert_eq!(parse_url_command("http://capture"), None);
    assert_eq!(parse_url_command("myapus://capture"), None);
    assert_eq!(parse_url_command("apus:capture"), None);
    assert_eq!(parse_url_command("apus://"), None);
    assert_eq!(parse_url_command("apus://unknown"), None);
    assert_eq!(parse_url_command("apus://capture/extra"), None);
    assert_eq!(parse_url_command("apus://capture@evil.com"), None);
    assert_eq!(parse_url_command("apus://capture:8080"), None);
    assert_eq!(parse_url_command("apus://capture\\evil"), None);
    assert_eq!(parse_url_command("apus://capture evil"), None);
    assert_eq!(parse_url_command("apus://CAPTURE"), None);
}

#[test]
fn start_recording_with_options_preserves_recording_options()
-> Result<(), Box<dyn std::error::Error>> {
    use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
    use nsh_core::prelude::{Component, Interactive, IntoElement, NoEvent, Scope, Styled, view};
    use nsh_engine::EngineConfig;

    struct RecordingOptionsFixture;
    impl Component for RecordingOptionsFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let display = DisplayInfo {
                id: 1,
                bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                scale_factor: 2.0,
                is_primary: true,
            };
            let region = LogicalRect::new(100.0, 100.0, 640.0, 480.0);
            let mut custom = RecordingOptions {
                format: RecordingFormat::Gif,
                codec: VideoCodec::Hevc,
                fps: 60,
                shows_cursor: false,
                show_click_highlight: false,
                show_keystrokes: true,
                ..RecordingOptions::default()
            };
            custom.audio.capture_system_audio = true;
            custom.audio.capture_microphone = true;

            let id = bridge.start_recording_with_options(display, region, custom);
            let session = bridge
                .recording_session
                .get_untracked()
                .expect("recording session should be active");
            assert_eq!(session.id, id);
            assert_eq!(session.options, custom);
            assert!(session.is_recording);
            assert!(!bridge.startup_hotkey_failed.get_untracked());
            view().size_full().test_id("recording-options-verified")
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        RecordingOptionsFixture,
    >()))?;
    app.wait_for("id:recording-options-verified")?;
    Ok(())
}

#[test]
fn timestamp_filename_and_auto_save_write_png_to_save_dir() {
    use nsh_core::prelude::{
        Component, Interactive, IntoElement, NoEvent, ParentElement, Scope, Styled, view,
    };
    use nsh_engine::EngineConfig;

    let name = timestamp_filename("Apus-Pin", "png");
    assert!(name.starts_with("Apus-Pin-"));
    assert!(name.ends_with(".png"));
    // Readable YYYY-MM-DD-HH-MM-SS stem segment after prefix.
    let date_time = name
        .strip_prefix("Apus-Pin-")
        .and_then(|s| s.strip_suffix(".png"))
        .expect("expected prefix and suffix");
    let parts: Vec<&str> = date_time.split('-').collect();
    assert_eq!(parts.len(), 6, "expected YYYY-MM-DD-HH-MM-SS, got {name}");
    assert_eq!(parts[0].len(), 4);
    assert!(parts[1..].iter().all(|p| p.len() == 2));

    struct AutoSaveFixture;
    impl Component for AutoSaveFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let tmp = std::env::temp_dir().join(format!(
                "apus-bridge-autosave-{}",
                SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos())
            ));
            std::fs::create_dir_all(&tmp).expect("create temp dir");
            let settings = AppSettings {
                custom_save_dir: Some(tmp.to_string_lossy().into_owned()),
                filename_template: "Shot-{date}".to_string(),
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let custom_name = bridge.format_capture_filename("Apus", "png");
            assert!(custom_name.starts_with("Shot-"));
            assert!(custom_name.ends_with(".png"));

            let rgba: Arc<[u8]> = vec![255_u8; 2 * 2 * 4].into();
            let path = bridge.save_rgba_auto_png("Apus-Pin", PhysicalSize::new(2, 2), rgba);
            assert!(path.starts_with(&tmp));
            // RecentCaptureList must NOT contain the path before background write completes.
            assert!(
                bridge.recent_captures_signal().get_untracked().is_empty(),
                "recent captures must not update before background file write finishes"
            );

            // Wait briefly for the background writer thread to flush the PNG.
            for _ in 0..80 {
                if path.exists() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            assert!(
                path.exists() && std::fs::metadata(&path).is_ok_and(|m| m.len() > 0),
                "expected non-empty auto-saved PNG at {}",
                path.display()
            );

            // Rapid second save of the same prefix in the same second must not collide.
            let rgba_dup: Arc<[u8]> = vec![200_u8; 2 * 2 * 4].into();
            let path_dup = bridge.save_rgba_auto_png("Apus-Pin", PhysicalSize::new(2, 2), rgba_dup);
            assert_ne!(path, path_dup, "rapid auto-saves must reserve unique paths");
            for _ in 0..80 {
                if path_dup.exists() && std::fs::metadata(&path_dup).is_ok_and(|m| m.len() > 0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            assert!(
                path_dup.exists() && std::fs::metadata(&path_dup).is_ok_and(|m| m.len() > 0),
                "expected non-empty duplicate-safe PNG at {}",
                path_dup.display()
            );

            // Multi-format auto-save (WebP works cross-platform in pure Rust).
            bridge.update_settings(|s| {
                s.save_format = ImageExportFormat::Webp;
                s.jpeg_quality = 90;
            });
            let webp_rgba: Arc<[u8]> = vec![180_u8; 4 * 4 * 4].into();
            let webp_path =
                bridge.save_rgba_auto_image("Apus-Shot", PhysicalSize::new(4, 4), 2.0, webp_rgba);
            assert_eq!(webp_path.extension().and_then(|e| e.to_str()), Some("webp"));
            for _ in 0..80 {
                if webp_path.exists() && std::fs::metadata(&webp_path).is_ok_and(|m| m.len() > 0) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            assert!(
                webp_path.exists() && std::fs::metadata(&webp_path).is_ok_and(|m| m.len() > 0),
                "expected non-empty auto-saved WebP at {}",
                webp_path.display()
            );

            let tmp_for_cleanup = tmp;
            view()
                .size_full()
                .test_id("autosave-verified")
                .child(nsh_core::prelude::dynamic(move || {
                    let count = bridge.recent_captures_signal().get().len();
                    if count == 3 {
                        let _ = std::fs::remove_dir_all(&tmp_for_cleanup);
                        view()
                            .size_full()
                            .test_id("autosave-recent-ready")
                            .child(nsh_core::prelude::text("recent:3"))
                            .into_element()
                    } else {
                        view()
                            .size_full()
                            .child(nsh_core::prelude::text(format!("recent:{count}")))
                            .into_element()
                    }
                }))
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        AutoSaveFixture,
    >()))
    .expect("headless start");
    app.wait_for("id:autosave-verified").expect("verified");
    app.wait_for("id:autosave-recent-ready")
        .expect("recent captures should populate after background writes succeed");
}

#[test]
fn unique_save_path_reservation_handles_in_flight_and_overflow_fallback() {
    let tmp = std::env::temp_dir().join(format!(
        "apus-save-reserve-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&tmp).expect("create temp dir");

    let r1 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
    let r2 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
    let r3 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
    let r4 = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);

    assert_eq!(
        r1.path().file_name().and_then(|s| s.to_str()),
        Some("Shot.png")
    );
    assert_eq!(
        r2.path().file_name().and_then(|s| s.to_str()),
        Some("Shot-2.png")
    );
    assert_eq!(
        r3.path().file_name().and_then(|s| s.to_str()),
        Some("Shot-3.png")
    );
    // After max_suffix collisions, must NEVER fall back to Shot.png.
    assert_ne!(r4.path(), r1.path());
    assert_ne!(r4.path(), r2.path());
    assert_ne!(r4.path(), r3.path());
    let r4_name = r4
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .expect("utf8 filename");
    assert!(r4_name.starts_with("Shot-") && r4_name.ends_with(".png"));

    // Dropping r1 releases its reservation so it can be acquired again if absent on disk.
    drop(r1);
    let r_reused = export::reserve_unique_path_with_limit(&tmp, "Shot.png", "png", 3);
    assert_eq!(
        r_reused.path().file_name().and_then(|s| s.to_str()),
        Some("Shot.png")
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn tray_filename_truncation_respects_utf8_boundaries() {
    assert_eq!(
        tray::truncate_tray_filename("short.png", tray::MAX_RECENT_LABEL_CHARS),
        "short.png"
    );
    let long_cjk =
        "截图测试文件名称非常非常长超过四十个字符的边界检查场景演示测试额外补充截图文件.png";
    assert!(long_cjk.chars().count() > tray::MAX_RECENT_LABEL_CHARS);
    let truncated = tray::truncate_tray_filename(long_cjk, tray::MAX_RECENT_LABEL_CHARS);
    assert_eq!(truncated.chars().count(), tray::MAX_RECENT_LABEL_CHARS);
    assert!(truncated.ends_with('…'));
    assert!(!truncated.contains("..."));
}

#[test]
fn direct_capture_scroll_and_recording_cancel_pending_delayed_capture() {
    use nsh_core::prelude::{Component, Interactive, IntoElement, NoEvent, Scope, Styled, view};
    use nsh_engine::EngineConfig;

    struct DelayCancelFixture;
    impl Component for DelayCancelFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let display = DisplayInfo {
                id: 1,
                bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                scale_factor: 2.0,
                is_primary: true,
            };
            let region = LogicalRect::new(0.0, 0.0, 200.0, 150.0);

            bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
            let g1 = bridge.capture_delay_generation.load(Ordering::Acquire);
            bridge.start_capture(OverlayMode::Screenshot);
            let g2 = bridge.capture_delay_generation.load(Ordering::Acquire);
            assert!(
                g2 > g1,
                "start_capture must invalidate pending delayed capture"
            );

            bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
            let g3 = bridge.capture_delay_generation.load(Ordering::Acquire);
            let _ = bridge.start_scroll_with_seed(display, region, None);
            let g4 = bridge.capture_delay_generation.load(Ordering::Acquire);
            assert!(
                g4 > g3,
                "start_scroll_with_seed must invalidate pending delayed capture"
            );

            bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs5);
            let g5 = bridge.capture_delay_generation.load(Ordering::Acquire);
            let _ = bridge.start_recording_with_options(
                display,
                region,
                apus_core::recording::RecordingOptions::default(),
            );
            let g6 = bridge.capture_delay_generation.load(Ordering::Acquire);
            assert!(
                g6 > g5,
                "start_recording_with_options must invalidate pending delayed capture"
            );

            view().size_full().test_id("delay-cancel-verified")
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        DelayCancelFixture,
    >()))
    .expect("headless start");
    app.wait_for("id:delay-cancel-verified").expect("verified");
}

#[test]
fn start_scroll_with_seed_and_locked_display_roundtrip() {
    use nsh_core::prelude::{Component, Interactive, IntoElement, NoEvent, Scope, Styled, view};
    use nsh_engine::EngineConfig;

    struct BridgeParityFixture;
    impl Component for BridgeParityFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            bridge.locked_display.set(Some(7));
            assert_eq!(bridge.locked_display.get_untracked(), Some(7));
            bridge.close_overlay();
            assert_eq!(bridge.locked_display.get_untracked(), None);

            let display = DisplayInfo {
                id: 1,
                bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
                scale_factor: 2.0,
                is_primary: true,
            };
            let region = LogicalRect::new(10.0, 20.0, 200.0, 300.0);
            let seed = RgbaImageData {
                size: PhysicalSize::new(2, 2),
                rgba: vec![128_u8; 16],
            };
            let id = bridge.start_scroll_with_seed(display, region, Some(seed.clone()));
            let sess = bridge
                .scroll_session
                .get_untracked()
                .expect("scroll session active");
            assert_eq!(sess.id, id);
            assert_eq!(sess.seed_frame, Some(seed));

            view().size_full().test_id("bridge-parity-verified")
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        BridgeParityFixture,
    >()))
    .expect("headless start");
    app.wait_for("id:bridge-parity-verified").expect("verified");
}

#[test]
fn recent_captures_last_selection_delay_and_url_dispatch() {
    use nsh_core::prelude::{Component, Interactive, IntoElement, NoEvent, Scope, Styled, view};
    use nsh_engine::EngineConfig;

    struct BridgeFeaturesFixture;
    impl Component for BridgeFeaturesFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());

            // Recent captures are capped at MAX_RECENT_CAPTURES (10).
            for i in 0..12_u64 {
                bridge.record_recent_capture(RecentCapture {
                    path: format!("/tmp/shot-{i}.png"),
                    kind: RecentCaptureKind::Screenshot,
                    timestamp_unix_secs: 1_700_000_000 + i,
                    width: 100,
                    height: 100,
                });
            }
            let recent = bridge.recent_captures_signal().get_untracked();
            assert_eq!(recent.len(), MAX_RECENT_CAPTURES);
            assert_eq!(recent[0].path, "/tmp/shot-11.png");

            // Repeat last region clamps to display bounds and isolates display id.
            let bounds = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
            bridge.set_last_selection(3, LogicalRect::new(1300.0, -10.0, 300.0, 200.0));
            assert_eq!(bridge.last_selection_for_display(1, bounds), None);
            assert_eq!(
                bridge.last_selection_for_display(3, bounds),
                Some(LogicalRect::new(1300.0, 0.0, 140.0, 190.0))
            );

            // Delayed capture & pin-from-clipboard run safely in headless mode.
            bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::None);
            bridge.start_capture_delayed(OverlayMode::Screenshot, CaptureDelay::Secs3);
            bridge.pin_from_clipboard();
            bridge.notify("apus.test", "Apus", "No-op in headless");

            // URL command routing.
            assert!(bridge.handle_url_command("apus://preferences"));
            assert!(bridge.preferences_open_signal().get_untracked());
            bridge.close_preferences();
            assert!(bridge.handle_url_command("apus://capture"));
            assert!(bridge.handle_url_command("apus://record"));
            assert!(bridge.handle_url_command("apus://pin-clipboard"));
            assert!(!bridge.handle_url_command("apus://capture/bad"));
            assert!(!bridge.handle_url_command("https://example.com"));

            view().size_full().test_id("bridge-features-verified")
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        BridgeFeaturesFixture,
    >()))
    .expect("headless start");
    app.wait_for("id:bridge-features-verified")
        .expect("verified");
}

#[test]
fn tray_apus_svg_is_valid_vector_and_rasterizes_cleanly() {
    let raster_1x = nsh_core::svg::rasterize(crate::icons::TRAY_APUS_SVG.as_bytes(), 18)
        .expect("tray SVG should rasterize at 1x");
    assert_eq!(raster_1x.width, 18);
    assert_eq!(raster_1x.height, 18);
    assert!(
        raster_1x
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[3] > 0),
        "1x vector tray icon should have visible alpha pixels"
    );

    let raster_2x = nsh_core::svg::rasterize(crate::icons::TRAY_APUS_SVG.as_bytes(), 36)
        .expect("tray SVG should rasterize at 2x Retina");
    assert_eq!(raster_2x.width, 36);
    assert_eq!(raster_2x.height, 36);
    assert!(
        !nsh_core::element::ImageSrc::svg_markup(crate::icons::TRAY_APUS_SVG).is_empty(),
        "svg_markup ImageSrc must be non-empty"
    );
}
