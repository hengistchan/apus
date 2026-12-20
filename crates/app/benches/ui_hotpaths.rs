//! Micro-benchmarks for `apus-app` UI & hybrid compositing hot paths
//! (run with `cargo bench -p apus-app`).

use std::hint::black_box;
use std::path::PathBuf;
use std::time::Duration;

use apus_app::bridge::AppBridge;
use apus_app::overlay::blur_preview::composite_annotations_hybrid;
use apus_app::recording::preview::{CompletedRecording, recording_preview_content};
use apus_app::settings::preferences_content;
use apus_app::theme::SurfaceTheme;
use apus_core::annotation::AnnotationShape;
use apus_core::coords::{LogicalPoint, LogicalRect, PhysicalSize};
use apus_core::image::{PixelFormat, RgbaImageData};
use apus_core::recording::RecordingFormat;
use apus_core::settings::{AppSettings, LanguagePreference, ThemePreference};
use criterion::{BatchSize, Criterion, criterion_group, criterion_main};
use nsh_core::prelude::{Component, IntoElement, NoEvent, Scope};
use nsh_engine::EngineConfig;

struct BenchPrefsFixture;

impl Component for BenchPrefsFixture {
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

struct BenchPreviewFixture;

impl Component for BenchPreviewFixture {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        let rec = CompletedRecording {
            session_id: 1,
            temp_path: PathBuf::from("/tmp/apus-bench-nonexistent.mp4"),
            format: RecordingFormat::Mp4,
            duration_secs: 5,
            scale_factor: 2.0,
            warning: None,
        };
        recording_preview_content(rec, bridge)
    }
}

fn deterministic_rgba(width: u32, height: u32, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(2_654_435_761).max(1);
    (0..width as usize * height as usize * 4)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            (state & 0xFF) as u8
        })
        .collect()
}

fn bench_headless_ui_hotpaths(c: &mut Criterion) {
    let mut group = c.benchmark_group("ui_headless");
    group.sample_size(15);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(3));

    group.bench_function("preferences_mount_and_tab_switch", |b| {
        b.iter(|| {
            let Ok(mut app) =
                nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                    BenchPrefsFixture,
                >()))
            else {
                return None;
            };
            app.settle();
            let _ = app.press("id:tab-toolbar");
            let _ = app.press("id:tab-permissions");
            let _ = app.press("id:tab-general");
            app.work_counts().ok()
        });
    });

    group.bench_function("preview_mount_and_format_toggle", |b| {
        b.iter(|| {
            let Ok(mut app) =
                nsh_testing::Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
                    BenchPreviewFixture,
                >()))
            else {
                return None;
            };
            app.settle();
            let _ = app.press("id:preview-format-gif");
            let _ = app.press("id:preview-rate-btn");
            app.work_counts().ok()
        });
    });

    group.finish();
}

fn bench_blur_mosaic_and_theme_hotpaths(c: &mut Criterion) {
    let mut group = c.benchmark_group("ui_buffers_and_tokens");
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(3));

    let size = PhysicalSize::new(1280, 800);
    let src_bytes = deterministic_rgba(size.width, size.height, 42);
    let annotations = vec![
        AnnotationShape::Mosaic {
            rect: LogicalRect::new(80.0, 60.0, 220.0, 140.0),
            block_size: 12,
        },
        AnnotationShape::BlurRect {
            rect: LogicalRect::new(320.0, 120.0, 200.0, 140.0),
            blur_radius: 12,
        },
    ];

    group.bench_function("composite_annotations_hybrid_blur_mosaic_1280x800", |b| {
        b.iter_batched(
            || RgbaImageData {
                size,
                rgba: src_bytes.clone(),
            },
            |mut img| {
                composite_annotations_hybrid(
                    &mut img,
                    PixelFormat::Rgba8,
                    LogicalPoint::new(0.0, 0.0),
                    2.0,
                    black_box(&annotations),
                );
                img
            },
            BatchSize::LargeInput,
        );
    });

    group.bench_function("surface_theme_resolve_dark_and_light", |b| {
        b.iter(|| {
            (
                SurfaceTheme::resolve(black_box(ThemePreference::Dark)),
                SurfaceTheme::resolve(black_box(ThemePreference::Light)),
            )
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_headless_ui_hotpaths,
    bench_blur_mosaic_and_theme_hotpaths
);
criterion_main!(benches);
