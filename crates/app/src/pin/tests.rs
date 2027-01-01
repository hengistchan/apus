use apus_core::ocr::NormalizedTextBlock;
use apus_core::pin::PinState;

use super::*;
use apus_core::settings::{AppSettings, LanguagePreference};
use nsh_core::prelude::{Component, NoEvent, Scope};
use nsh_engine::EngineConfig;

fn sample_pin_entry(id: u64) -> PinEntry {
    let w = 4_u32;
    let h = 4_u32;
    let rgba: Arc<[u8]> = vec![0xFF_u8; (w * h * 4) as usize].into();
    PinEntry {
        id,
        rgba,
        pixel_size: PhysicalSize::new(w, h),
        origin: LogicalPoint::new(100.0, 120.0),
        scale_factor: 1.0,
        state: PinState::new(LogicalSize::new(240.0, 160.0)),
    }
}

struct HeadlessPinFixture;

impl Component for HeadlessPinFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let entry = sample_pin_entry(42);
        pin_content(entry, bridge)
    }
}

#[test]
fn headless_pin_content_mounts_cleanly() -> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessPinFixture,
    >()))?;
    app.wait_for("id:apus-smart-pin-42")?;
    assert!(app.screen().matches("id:apus-smart-pin-42")?);
    Ok(())
}

#[test]
fn headless_pin_handles_empty_rgba_without_panicking() -> Result<(), Box<dyn std::error::Error>> {
    struct EmptyPinFixture;
    impl Component for EmptyPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let entry = PinEntry {
                id: 99,
                rgba: Arc::from([]),
                pixel_size: PhysicalSize::new(0, 0),
                origin: LogicalPoint::new(0.0, 0.0),
                scale_factor: 1.0,
                state: PinState::new(LogicalSize::new(100.0, 80.0)),
            };
            pin_content(entry, bridge)
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        EmptyPinFixture,
    >()))?;
    app.wait_for("id:apus-smart-pin-99")?;
    Ok(())
}

#[test]
fn ocr_painter_handles_selected_hovered_and_marquee() {
    let blocks = vec![
        NormalizedTextBlock {
            text: "Hello".to_string(),
            normalized_bounds: LogicalRect::new(0.1, 0.1, 0.3, 0.2),
            confidence: 0.99,
        },
        NormalizedTextBlock {
            text: "World".to_string(),
            normalized_bounds: LogicalRect::new(0.5, 0.1, 0.3, 0.2),
            confidence: 0.98,
        },
    ];
    let mut layer = OcrLayerState::from_blocks(&blocks, LogicalRect::new(0.0, 0.0, 200.0, 100.0));
    layer.toggle_box(0);
    layer.update_marquee(LogicalRect::new(10.0, 10.0, 80.0, 40.0));

    let drawing = paint_ocr_overlay(&layer).finish();
    assert!(!drawing.ops.is_empty());
}

#[test]
fn headless_pin_reset_badge_only_shows_when_transformed() -> Result<(), Box<dyn std::error::Error>>
{
    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<HeadlessPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(240.0), px(160.0));
    cfg.environment.window = size(px(240.0), px(160.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-42")?;
    // Open the micro-toolbar via right-click (context menu).
    app.right_click("id:apus-smart-pin-42")?;
    app.wait_for("id:pin-micro-toolbar")?;
    assert!(!app.screen().matches("id:pin-opacity-indicator")?);

    // Zoom in with '=' -> Reset 100% badge appears.
    app.press_key("=")?;
    app.wait_for("id:pin-opacity-indicator")?;
    assert!(app.screen().matches("Reset 100%")?);

    // Press Reset 100% -> badge disappears cleanly.
    app.press("id:pin-opacity-indicator")?;
    app.wait_for("100%")?;
    assert!(!app.screen().matches("id:pin-opacity-indicator")?);
    Ok(())
}

#[test]
fn headless_narrow_tall_pin_wraps_micro_toolbar_without_clipping()
-> Result<(), Box<dyn std::error::Error>> {
    struct NarrowTallPinFixture;
    impl Component for NarrowTallPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let entry = PinEntry {
                id: 77,
                rgba: Arc::from(vec![200_u8; 72 * 720 * 4]),
                pixel_size: PhysicalSize::new(72, 720),
                origin: LogicalPoint::new(100.0, 40.0),
                scale_factor: 1.0,
                state: PinState::new(LogicalSize::new(72.0, 720.0)),
            };
            pin_content(entry, bridge)
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTallPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(72.0), px(720.0));
    cfg.environment.window = size(px(72.0), px(720.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-77")?;
    app.right_click("id:apus-smart-pin-77")?;
    app.wait_for("id:pin-micro-toolbar")?;

    for id in [
        "id:pin-btn-ocr",
        "id:pin-btn-copy",
        "id:pin-btn-save",
        "id:pin-btn-close",
    ] {
        app.wait_for(id)?;
        assert!(app.screen().matches(id)?, "expected {id} to remain visible");
    }
    let bar_layout = app
        .screen()
        .layout("id:pin-micro-toolbar")?
        .ok_or("pin-micro-toolbar layout missing")?;
    assert!(
        bar_layout.bounds.size.width <= Points(36.0),
        "narrow tall pin toolbar should use slim vertical column, got width {}",
        bar_layout.bounds.size.width.0
    );
    Ok(())
}

fn dismissible_pin_view(ocr_active: bool) -> AnyElement {
    let bridge = AppBridge::headless(AppSettings {
        language: LanguagePreference::English,
        ..AppSettings::default()
    });
    let mut entry = sample_pin_entry(42);
    entry.state.set_ocr_active(ocr_active);
    bridge.set_pins_for_test(vec![entry]);

    let bridge_for_dynamic = bridge.clone();
    view()
        .size_full()
        .child(dynamic(move || {
            if let Some(current) = bridge_for_dynamic.pins_signal().get().into_iter().next() {
                pin_content(current, bridge_for_dynamic.clone())
            } else {
                view()
                    .test_id("pin-dismissed")
                    .size_full()
                    .child(nsh_core::prelude::text("dismissed"))
                    .into_element()
            }
        }))
        .into_element()
}

#[test]
fn headless_pin_double_click_dismisses_and_ocr_blocks_dismiss()
-> Result<(), Box<dyn std::error::Error>> {
    struct NormalPinFixture;
    impl Component for NormalPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            dismissible_pin_view(false)
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NormalPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(240.0), px(160.0));
    cfg.environment.window = size(px(240.0), px(160.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-42")?;

    // First click keeps the pin open (and arms double-click suppression of window_drag).
    app.press("id:apus-smart-pin-42")?;
    assert!(app.screen().matches("id:apus-smart-pin-42")?);
    assert!(!app.screen().matches("id:pin-dismissed")?);

    // Second quick click dismisses the Smart Pin via double_click.
    app.press("id:apus-smart-pin-42")?;
    app.wait_for("id:pin-dismissed")?;
    assert!(!app.screen().matches("id:apus-smart-pin-42")?);
    Ok(())
}

#[test]
fn headless_pin_ocr_active_does_not_dismiss_on_double_click()
-> Result<(), Box<dyn std::error::Error>> {
    struct OcrPinFixture;
    impl Component for OcrPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            dismissible_pin_view(true)
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<OcrPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(240.0), px(160.0));
    cfg.environment.window = size(px(240.0), px(160.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-42")?;

    app.press("id:apus-smart-pin-42")?;
    app.press("id:apus-smart-pin-42")?;
    assert!(app.screen().matches("id:apus-smart-pin-42")?);
    assert!(!app.screen().matches("id:pin-dismissed")?);
    Ok(())
}

#[test]
fn headless_pin_narrow_transformed_toolbar_stays_single_row()
-> Result<(), Box<dyn std::error::Error>> {
    struct NarrowTransformedFixture;
    impl Component for NarrowTransformedFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let mut state = PinState::new(LogicalSize::new(180.0, 100.0));
            state.adjust_opacity(-0.2);
            let entry = PinEntry {
                id: 88,
                rgba: Arc::from(vec![200_u8; 180 * 100 * 4]),
                pixel_size: PhysicalSize::new(180, 100),
                origin: LogicalPoint::new(100.0, 100.0),
                scale_factor: 1.0,
                state,
            };
            pin_content(entry, bridge)
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowTransformedFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(180.0), px(100.0));
    cfg.environment.window = size(px(180.0), px(100.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-88")?;
    app.right_click("id:apus-smart-pin-88")?;
    app.wait_for("id:pin-micro-toolbar")?;

    let bar_layout = app
        .screen()
        .layout("id:pin-micro-toolbar")?
        .ok_or("pin-micro-toolbar layout missing")?;
    assert!(
        bar_layout.bounds.size.height <= Points(40.0),
        "narrow transformed pin toolbar must stay single-row, got height {}",
        bar_layout.bounds.size.height.0
    );
    assert!(
        !app.screen().matches("Reset 100%")?,
        "narrow transformed pin must use icon reset instead of wrapping text badge"
    );
    for id in [
        "id:pin-btn-ocr",
        "id:pin-btn-copy",
        "id:pin-btn-save",
        "id:pin-btn-click-through",
        "id:pin-opacity-indicator",
        "id:pin-btn-close",
    ] {
        app.wait_for(id)?;
        assert!(app.screen().matches(id)?, "expected {id} to be visible");
    }
    Ok(())
}

#[test]
fn headless_pin_click_through_toggles_unlock_pill_safely() -> Result<(), Box<dyn std::error::Error>>
{
    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<HeadlessPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(240.0), px(160.0));
    cfg.environment.window = size(px(240.0), px(160.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-42")?;

    app.right_click("id:apus-smart-pin-42")?;
    app.wait_for("id:pin-btn-click-through")?;
    app.press("id:pin-btn-click-through")?;
    app.wait_for("id:pin-click-through-unlock")?;
    assert!(app.screen().matches("Interactive")?);
    assert!(!app.screen().matches("id:pin-micro-toolbar")?);

    // Clicking the unlock pill restores normal interactive mode cleanly.
    app.press("id:pin-click-through-unlock")?;
    app.wait_for("Click-through off")?;
    assert!(!app.screen().matches("id:pin-click-through-unlock")?);
    Ok(())
}

#[test]
fn headless_pin_qr_pill_shows_open_url_only_for_http_urls() -> Result<(), Box<dyn std::error::Error>>
{
    use apus_core::ocr::DetectedBarcode;

    struct QrUrlFixture;
    impl Component for QrUrlFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let entry = sample_pin_entry(51);
            let ctrl = PinController::new(&entry, bridge, current_window());
            let barcode = DetectedBarcode {
                payload: "https://example.com/docs".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.4),
            };
            view()
                .size_full()
                .child(pin_barcode_action_pill(ctrl, barcode, 0))
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<QrUrlFixture>());
    cfg.viewport = size(px(280.0), px(120.0));
    let mut app_url = nsh_testing::Headless::start(cfg)?;
    app_url.wait_for("id:pin-qr-pill")?;
    assert!(app_url.screen().matches("id:pin-qr-copy")?);
    assert!(app_url.screen().matches("id:pin-qr-open")?);

    struct QrTextFixture;
    impl Component for QrTextFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let entry = sample_pin_entry(52);
            let ctrl = PinController::new(&entry, bridge, current_window());
            let barcode = DetectedBarcode {
                payload: "plain text payload".to_string(),
                kind: "Code 128".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.5, 0.2),
            };
            view()
                .size_full()
                .child(pin_barcode_action_pill(ctrl, barcode, 0))
        }
    }

    let mut cfg_text = EngineConfig::new(nsh_testing::windowed_root::<QrTextFixture>());
    cfg_text.viewport = size(px(280.0), px(120.0));
    let mut app_text = nsh_testing::Headless::start(cfg_text)?;
    app_text.wait_for("id:pin-qr-pill")?;
    assert!(app_text.screen().matches("id:pin-qr-copy")?);
    assert!(!app_text.screen().matches("id:pin-qr-open")?);

    // Plain http:// must NOT display Open URL (aligned with open_url_in_browser).
    struct QrHttpFixture;
    impl Component for QrHttpFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let entry = sample_pin_entry(53);
            let ctrl = PinController::new(&entry, bridge, current_window());
            let barcode = DetectedBarcode {
                payload: "http://example.com/insecure".to_string(),
                kind: "QR".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.4, 0.4),
            };
            view()
                .size_full()
                .child(pin_barcode_action_pill(ctrl, barcode, 0))
        }
    }

    let mut cfg_http = EngineConfig::new(nsh_testing::windowed_root::<QrHttpFixture>());
    cfg_http.viewport = size(px(280.0), px(120.0));
    let mut app_http = nsh_testing::Headless::start(cfg_http)?;
    app_http.wait_for("id:pin-qr-pill")?;
    assert!(app_http.screen().matches("id:pin-qr-copy")?);
    assert!(!app_http.screen().matches("id:pin-qr-open")?);
    Ok(())
}

#[test]
fn headless_narrow_pin_click_through_pill_collapses_to_icon_only()
-> Result<(), Box<dyn std::error::Error>> {
    struct NarrowUnlockFixture;
    impl Component for NarrowUnlockFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let entry = PinEntry {
                id: 61,
                rgba: Arc::from(vec![200_u8; 96 * 96 * 4]),
                pixel_size: PhysicalSize::new(96, 96),
                origin: LogicalPoint::new(100.0, 100.0),
                scale_factor: 1.0,
                state: PinState::new(LogicalSize::new(96.0, 96.0)),
            };
            let ctrl = PinController::new(&entry, bridge, current_window());
            ctrl.click_through.set(true);
            view()
                .size_full()
                .child(pin_click_through_unlock_pill(ctrl))
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<NarrowUnlockFixture>());
    cfg.viewport = size(px(96.0), px(96.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:pin-click-through-unlock")?;
    assert!(!app.screen().matches("Interactive")?);
    Ok(())
}

#[test]
fn headless_pin_ultra_narrow_short_toolbar_pages_cleanly() -> Result<(), Box<dyn std::error::Error>>
{
    struct TinyPinFixture;
    impl Component for TinyPinFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings::default());
            let entry = PinEntry {
                id: 91,
                rgba: Arc::from(vec![200_u8; 96 * 64 * 4]),
                pixel_size: PhysicalSize::new(96, 64),
                origin: LogicalPoint::new(100.0, 100.0),
                scale_factor: 1.0,
                state: PinState::new(LogicalSize::new(96.0, 64.0)),
            };
            pin_content(entry, bridge)
        }
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<TinyPinFixture>());
    cfg.environment.os = nsh_core::platform::Os::MacOs;
    cfg.environment.idiom = nsh_core::platform::Idiom::Desktop;
    cfg.viewport = size(px(96.0), px(64.0));
    cfg.environment.window = size(px(96.0), px(64.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:apus-smart-pin-91")?;
    app.right_click("id:apus-smart-pin-91")?;
    app.wait_for("id:pin-micro-toolbar")?;

    let bar_layout = app
        .screen()
        .layout("id:pin-micro-toolbar")?
        .ok_or("pin-micro-toolbar layout missing")?;
    assert!(bar_layout.bounds.size.height <= Points(36.0));
    assert!(app.screen().matches("id:pin-btn-copy")?);
    assert!(app.screen().matches("id:pin-btn-more")?);
    assert!(app.screen().matches("id:pin-btn-close")?);

    // Paging reveals secondary actions on the same crisp single row.
    app.press("id:pin-btn-more")?;
    app.wait_for("id:pin-btn-ocr")?;
    assert!(app.screen().matches("id:pin-btn-save")?);
    Ok(())
}
