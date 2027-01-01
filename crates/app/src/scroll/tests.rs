use apus_core::coords::PhysicalSize;
use apus_core::image::RgbaImageData;
use apus_core::settings::{AppSettings, LanguagePreference, ResolvedLanguage};
use nsh_base::button;
use nsh_core::prelude::{Component, ComponentBuilder, Interactive, NoEvent, Scope, text};
use nsh_engine::EngineConfig;

use super::*;
use crate::scroll::pipeline::{
    HUD_CHROME_PAD, HUD_HEIGHT, HUD_MARGIN, HUD_WIDTH, PREVIEW_WELL_H, ScrollProgress,
    compute_preview_presentation, fitted_logical_size, rects_overlap,
};

fn display() -> LogicalRect {
    LogicalRect::new(0.0, 0.0, 1440.0, 900.0)
}

#[test]
fn hud_prefers_right_side_pane_when_it_fits() {
    let display = LogicalRect::new(100.0, 40.0, 1440.0, 900.0);
    let sel = LogicalRect::new(100.0, 80.0, 500.0, 200.0);
    let hud = compute_scroll_hud_bounds(display, sel);
    let sel_global = LogicalRect::new(display.x + sel.x, display.y + sel.y, sel.width, sel.height);
    assert_eq!(hud.width, HUD_WIDTH);
    assert_eq!(hud.height, HUD_HEIGHT);
    assert!(hud.x >= sel_global.max_x());
    assert!(hud.y >= display.y);
    assert!(hud.max_y() <= display.max_y());
    assert!(!rects_overlap(hud, sel_global));
}

#[test]
fn hud_moves_left_when_right_edge_is_blocked() {
    let sel = LogicalRect::new(980.0, 100.0, 420.0, 400.0);
    let hud = compute_scroll_hud_bounds(display(), sel);
    let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
    assert!(hud.max_x() <= sel_global.x);
    assert!(!rects_overlap(hud, sel_global));
}

#[test]
fn hud_moves_below_when_sides_are_blocked() {
    let sel = LogicalRect::new(100.0, 20.0, 1240.0, 350.0);
    let hud = compute_scroll_hud_bounds(display(), sel);
    let sel_global = LogicalRect::new(sel.x, sel.y, sel.width, sel.height);
    assert!(hud.y >= sel_global.max_y());
    assert!(!rects_overlap(hud, sel_global));
    assert!(hud.x >= HUD_MARGIN);
    assert!(hud.max_x() <= display().max_x() - HUD_MARGIN + 0.5);
}

#[test]
fn guide_bounds_outset_by_two_points_on_each_side() {
    let disp = LogicalRect::new(100.0, 50.0, 1440.0, 900.0);
    let region = LogicalRect::new(20.0, 30.0, 300.0, 400.0);
    let guide = compute_scroll_guide_bounds(disp, region);
    assert_eq!(guide.x, 118.0);
    assert_eq!(guide.y, 78.0);
    assert_eq!(guide.width, 304.0);
    assert_eq!(guide.height, 404.0);
}

#[test]
fn fitted_preview_keeps_aspect_inside_the_well() {
    let well_w = HUD_WIDTH - HUD_CHROME_PAD * 2.0;
    let (w, h) =
        fitted_logical_size(PhysicalSize::new(100, 800), well_w, PREVIEW_WELL_H).expect("size");
    assert!(f64::from(h) <= PREVIEW_WELL_H + 0.1);
    assert!(f64::from(w) <= well_w + 0.1);
    let aspect = f64::from(w) / f64::from(h);
    assert!((aspect - 100.0 / 800.0).abs() < 0.02);

    // Tall scroll capture switches to readable width-fitted scrollable presentation.
    let tall = compute_preview_presentation(PhysicalSize::new(600, 9000), well_w, PREVIEW_WELL_H)
        .expect("tall presentation");
    assert!(tall.scrollable);
    assert!(f64::from(tall.width) >= 140.0);
    assert!(f64::from(tall.height) > PREVIEW_WELL_H);
    let tall_aspect = f64::from(tall.width) / f64::from(tall.height);
    assert!((tall_aspect - 600.0 / 9000.0).abs() < 0.01);

    // A moderately tall preview that still fits at readable width must scroll
    // once width-fitting makes it taller than the well.
    let medium = compute_preview_presentation(PhysicalSize::new(400, 800), well_w, PREVIEW_WELL_H)
        .expect("medium presentation");
    assert!(medium.scrollable);
    assert!((f64::from(medium.width) - well_w).abs() < 1.0);
    assert!(f64::from(medium.height) > PREVIEW_WELL_H);
}

#[test]
fn status_line_formats_phase_without_clipping_metrics_into_the_warning() {
    let sz = PhysicalSize::new(800, 2400);
    let cap = format_status_line(
        ResolvedLanguage::En,
        ScrollPhase::Capturing,
        sz,
        5,
        true,
        false,
        None,
    );
    assert_eq!(cap, "Scrolling");
    assert!(!cap.contains("Scroll slower"));
    assert!(!cap.contains("800"));
    assert_eq!(format_resolution(sz), "800 × 2400");

    let done = format_status_line(
        ResolvedLanguage::En,
        ScrollPhase::Completed,
        sz,
        5,
        false,
        false,
        None,
    );
    assert_eq!(done, "Ready");
}

struct HeadlessScrollHudFixture;

impl Component for HeadlessScrollHudFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let seed = RgbaImageData {
            size: PhysicalSize::new(64, 128),
            rgba: vec![200_u8; 64 * 128 * 4],
        };
        let pipeline = ScrollPipeline::with_seed_frame(seed.clone());
        let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
        state.apply_progress(ScrollProgress {
            size: seed.size,
            frames: 3,
            mismatch: false,
            edge_top: false,
            preview: Some(seed),
        });
        scroll_hud_content(bridge, state)
    }
}

#[test]
fn headless_scroll_hud_renders_metrics_and_transitions_to_review()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessScrollHudFixture,
    >()))?;

    app.wait_for("Scrolling")?;
    app.wait_for("id:scroll-hud-resolution")?;
    app.wait_for("64 × 128")?;
    app.wait_for("Done")?;
    app.press("Done")?;
    app.wait_for("Ready")?;
    app.wait_for("64 × 128")?;
    app.wait_for("Copy")?;
    Ok(())
}

struct HeadlessTallScrollHudFixture;

impl Component for HeadlessTallScrollHudFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::SimplifiedChinese,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let tall = RgbaImageData {
            size: PhysicalSize::new(400, 4000),
            rgba: vec![180_u8; 400 * 4000 * 4],
        };
        let pipeline = ScrollPipeline::with_seed_frame(tall.clone());
        let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
        state.apply_progress(ScrollProgress {
            size: PhysicalSize::new(1280, 24500),
            frames: 42,
            mismatch: true,
            edge_top: false,
            preview: Some(tall),
        });
        scroll_hud_content(bridge, state)
    }
}

#[test]
fn headless_tall_scroll_hud_uses_scroll_preview_and_keeps_controls_visible()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessTallScrollHudFixture,
    >()))?;

    app.wait_for("id:scroll-hud-preview-scroll")?;
    app.wait_for("id:scroll-hud-too-fast")?;
    app.wait_for("滚动过快，请放慢并回滚一点")?;
    app.wait_for("1280 × 24500")?;
    app.wait_for("完成")?;
    app.press("完成")?;
    app.wait_for("复制")?;
    app.wait_for("id:scroll-hud-preview-scroll")?;
    app.wait_for("400 × 4000")?;
    app.wait_for_gone("id:scroll-hud-too-fast", std::time::Duration::from_secs(1))?;
    Ok(())
}

struct HeadlessMismatchLatchFixture;

impl Component for HeadlessMismatchLatchFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let seed = RgbaImageData {
            size: PhysicalSize::new(160, 240),
            rgba: vec![90_u8; 160 * 240 * 4],
        };
        let pipeline = ScrollPipeline::with_seed_frame(seed.clone());
        let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
        state.apply_progress(ScrollProgress {
            size: seed.size,
            frames: 4,
            mismatch: true,
            edge_top: false,
            preview: Some(seed.clone()),
        });

        let step = std::cell::Cell::new(0_u8);
        let state_step = state.clone();
        view()
            .relative()
            .size_full()
            .child(scroll_hud_content(bridge, state))
            .child(
                view()
                    .test_id("scroll-test-clear-mismatch-frame")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w(px(40.0))
                    .h(px(24.0))
                    .on_press(move || {
                        let next = step.get().saturating_add(1);
                        step.set(next);
                        if next == 1 {
                            state_step.apply_progress(ScrollProgress {
                                size: seed.size,
                                frames: 4,
                                mismatch: false,
                                edge_top: false,
                                preview: None,
                            });
                        } else {
                            state_step.apply_progress(ScrollProgress {
                                size: PhysicalSize::new(160, 300),
                                frames: 5,
                                mismatch: false,
                                edge_top: false,
                                preview: None,
                            });
                        }
                    })
                    .child(text("Latch")),
            )
    }
}

#[test]
fn headless_too_fast_banner_stays_until_a_successful_stitch()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessMismatchLatchFixture,
    >()))?;

    app.wait_for("id:scroll-hud-too-fast")?;
    app.wait_for("Scrolling too fast. Slow down and scroll back a little.")?;
    app.press("id:scroll-test-clear-mismatch-frame")?;
    app.wait_for("id:scroll-hud-too-fast")?;
    app.press("id:scroll-test-clear-mismatch-frame")?;
    app.wait_for_gone("id:scroll-hud-too-fast", std::time::Duration::from_secs(1))?;
    Ok(())
}

struct HeadlessReviewPreviewFixture;

impl Component for HeadlessReviewPreviewFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let settings = AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        };
        let bridge = AppBridge::headless(settings);
        let tall = RgbaImageData {
            size: PhysicalSize::new(400, 4000),
            rgba: vec![160_u8; 400 * 4000 * 4],
        };
        let pipeline = ScrollPipeline::with_seed_frame(tall.clone());
        let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
        state.apply_progress(ScrollProgress {
            size: PhysicalSize::new(400, 4000),
            frames: 8,
            mismatch: false,
            edge_top: false,
            preview: Some(tall),
        });
        state.finish_capture();

        let state_late = state.clone();
        view()
            .relative()
            .size_full()
            .child(scroll_hud_content(bridge, state))
            .child(
                view()
                    .test_id("scroll-test-late-tail-preview")
                    .absolute()
                    .top(px(0.0))
                    .left(px(0.0))
                    .w(px(40.0))
                    .h(px(24.0))
                    .on_press(move || {
                        let tail = RgbaImageData {
                            size: PhysicalSize::new(284, 380),
                            rgba: vec![40_u8; 284 * 380 * 4],
                        };
                        state_late.apply_progress(ScrollProgress {
                            size: PhysicalSize::new(400, 4000),
                            frames: 8,
                            mismatch: false,
                            edge_top: false,
                            preview: Some(tail),
                        });
                    })
                    .child(text("Tail")),
            )
    }
}

#[test]
fn headless_review_preview_ignores_late_tail_frames_and_stays_scrollable()
-> Result<(), Box<dyn std::error::Error>> {
    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        HeadlessReviewPreviewFixture,
    >()))?;

    app.wait_for("Ready")?;
    app.wait_for("400 × 4000")?;
    app.wait_for("id:scroll-hud-preview-scroll")?;
    app.press("id:scroll-test-late-tail-preview")?;
    app.wait_for("id:scroll-hud-preview-scroll")?;
    app.wait_for("400 × 4000")?;
    Ok(())
}

#[test]
fn headless_scroll_hud_updates_preview_image_in_place_without_remount()
-> Result<(), Box<dyn std::error::Error>> {
    use nsh_core::{MountItem, prelude::*};
    use std::sync::{Arc, Mutex};

    struct LivePreviewFixture;
    impl Component for LivePreviewFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let settings = AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            };
            let bridge = AppBridge::headless(settings);
            let f1 = RgbaImageData {
                size: PhysicalSize::new(160, 128),
                rgba: vec![255_u8; 160 * 128 * 4],
            };
            let pipeline = ScrollPipeline::with_seed_frame(f1.clone());
            let state = ScrollHudState::new(pipeline, 2.0, LogicalPoint::new(100.0, 100.0));
            state.apply_progress(ScrollProgress {
                size: f1.size,
                frames: 1,
                mismatch: false,
                edge_top: false,
                preview: Some(f1),
            });

            let step = std::cell::Cell::new(1_u8);
            let state_step = state.clone();

            view()
                .relative()
                .size_full()
                .child(scroll_hud_content(bridge, state))
                .child(
                    view()
                        .test_id("scroll-test-next-frame")
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(px(40.0))
                        .h(px(24.0))
                        .on_press(move || {
                            let next = step.get().saturating_add(1);
                            step.set(next);
                            let (w, h, fill, frames) = match next {
                                2 => (160, 180, 120_u8, 2),
                                3 => (400, 4000, 60_u8, 3),
                                _ => (400, 4400, 90_u8, 4),
                            };
                            let frame = RgbaImageData {
                                size: PhysicalSize::new(w, h),
                                rgba: vec![fill; (w as usize) * (h as usize) * 4],
                            };
                            state_step.apply_progress(ScrollProgress {
                                size: frame.size,
                                frames,
                                mismatch: false,
                                edge_top: false,
                                preview: Some(frame),
                            });
                        })
                        .child(text("Step")),
                )
        }
    }

    let updates: Arc<Mutex<Vec<(nsh_core::NodeId, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let updates_obs = Arc::clone(&updates);

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        LivePreviewFixture,
    >()))?;
    app.wait_for("id:scroll-hud-preview-image")?;
    let non_scroll_id = app.screen().id("id:scroll-hud-preview-image")?;

    app.observe(move |_, batch| {
        for item in &batch.items {
            if let MountItem::Image {
                id,
                source: Some(src),
                ..
            } = item
                && src.data.is_some()
                && let Ok(mut g) = updates_obs.lock()
                && g.last().map(|(_, u)| u.as_str()) != Some(&*src.uri)
            {
                g.push((*id, src.uri.to_string()));
            }
        }
    });

    app.press("id:scroll-test-next-frame")?;
    app.wait_for("160 × 180")?;
    assert_eq!(
        app.screen().id("id:scroll-hud-preview-image")?,
        non_scroll_id,
        "non-scrollable preview updates must reuse the same image node without remounting"
    );

    app.press("id:scroll-test-next-frame")?;
    app.wait_for("id:scroll-hud-preview-scroll")?;
    let scroll_img_id = app.screen().id("id:scroll-hud-preview-image")?;
    app.press("id:scroll-test-next-frame")?;
    app.wait_for("400 × 4400")?;
    assert_eq!(
        app.screen().id("id:scroll-hud-preview-image")?,
        scroll_img_id,
        "scrollable preview updates must reuse the same image node without remounting"
    );

    let seen = updates
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    assert!(
        seen.iter().filter(|(id, _)| *id == non_scroll_id).count() >= 1
            && seen.iter().filter(|(id, _)| *id == scroll_img_id).count() >= 1,
        "expected distinct image URI updates on both non-scrollable and scrollable nodes, got {seen:?}"
    );
    Ok(())
}

#[test]
fn scroll_hud_pause_button_has_reactive_accessibility_label()
-> Result<(), Box<dyn std::error::Error>> {
    use apus_core::settings::LanguagePreference;

    struct A11yFixture;
    impl Component for A11yFixture {
        type Props = ();
        type Event = NoEvent;

        fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
            let bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                ..AppSettings::default()
            });
            let bridge_switch = bridge.clone();
            let frame = RgbaImageData {
                size: PhysicalSize::new(160, 120),
                rgba: vec![80_u8; 160 * 120 * 4],
            };
            let state = ScrollHudState::new(
                ScrollPipeline::with_seed_frame(frame),
                1.0,
                LogicalPoint::new(100.0, 100.0),
            );
            view()
                .relative()
                .size_full()
                .child(scroll_hud_content(bridge, state))
                .child(
                    button()
                        .test_id("scroll-test-switch-zh")
                        .absolute()
                        .top(px(0.0))
                        .left(px(0.0))
                        .w(px(40.0))
                        .h(px(24.0))
                        .on_press(move || {
                            bridge_switch.update_settings(|s| {
                                s.language = LanguagePreference::SimplifiedChinese;
                            });
                        })
                        .child(text("ZH")),
                )
        }
    }

    let mut app = nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
        A11yFixture,
    >()))?;
    app.wait_for("id:scroll-hud-pause-btn")?;

    let en_node = app
        .screen()
        .accessibility(Some("id:scroll-hud-pause-btn"))?
        .expect("pause button accessibility node");
    assert_eq!(
        en_node.label.as_deref(),
        Some(pause_label(ResolvedLanguage::En))
    );

    app.press("id:scroll-test-switch-zh")?;
    let zh_label = pause_label(ResolvedLanguage::ZhCn);
    app.wait_for(&format!("label:{zh_label}"))?;
    let zh_node = app
        .screen()
        .accessibility(Some("id:scroll-hud-pause-btn"))?
        .expect("pause button accessibility node after language switch");
    assert_eq!(zh_node.label.as_deref(), Some(zh_label));

    app.press("id:scroll-hud-pause-btn")?;
    let zh_resume = resume_label(ResolvedLanguage::ZhCn);
    app.wait_for(&format!("label:{zh_resume}"))?;
    Ok(())
}
