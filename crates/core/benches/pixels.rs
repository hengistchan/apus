//! Micro-benchmarks for Apus's pixel and rasterization hot paths
//! (run with `cargo bench -p apus-core`).

use std::hint::black_box;
use std::time::Duration;

use apus_core::annotation::{AnnotationShape, ShapeFillMode, composite_annotations};
use apus_core::coords::{LogicalPoint, LogicalRect, PhysicalPoint, PhysicalRect, PhysicalSize};
use apus_core::image::{
    PixelFormat, RgbaColor, RgbaImageData, bgra_to_rgba_vec, crop_to_rgba,
    downsample_rgba_lanczos3, extract_loupe_grid_with_format, rgba_to_bgra,
};
use apus_core::scroll::ScrollStitcher;
use criterion::{Criterion, criterion_group, criterion_main};

/// Deterministic pseudo-random pixel buffer (no `rand` dependency).
fn noise(width: u32, height: u32, seed: u32) -> Vec<u8> {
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

fn bench_pixels(c: &mut Criterion) {
    // 2560x1600 ≈ a Retina 1280x800 selection frame.
    let (w, h) = (2560, 1600);
    let frame = noise(w, h, 7);
    let size = PhysicalSize::new(w, h);

    c.bench_function("rgba_to_bgra_2560x1600", |b| {
        b.iter(|| rgba_to_bgra(black_box(&frame)));
    });

    c.bench_function("crop_to_rgba_1200x800_from_2560x1600", |b| {
        let rect = PhysicalRect::new(200, 100, 1200, 800);
        b.iter(|| crop_to_rgba(black_box(&frame), size, PixelFormat::Bgra8, rect));
    });

    c.bench_function("scroll_append_frame_1200x800", |b| {
        let (fw, fh, scroll_dy) = (1200_u32, 800_u32, 64_u32);
        let page = noise(fw, fh + scroll_dy, 1);
        let frame_bytes = (fw * fh * 4) as usize;
        let shift_bytes = (fw * scroll_dy * 4) as usize;
        let first = RgbaImageData {
            size: PhysicalSize::new(fw, fh),
            rgba: page[..frame_bytes].to_vec(),
        };
        let next = RgbaImageData {
            size: PhysicalSize::new(fw, fh),
            rgba: page[shift_bytes..shift_bytes + frame_bytes].to_vec(),
        };
        b.iter_batched(
            || ScrollStitcher::new(&first),
            |mut stitcher| stitcher.append_frame(black_box(&next)),
            criterion::BatchSize::LargeInput,
        );
    });
}

fn bench_5k_and_raster(c: &mut Criterion) {
    let mut group = c.benchmark_group("pixels_5k_and_raster");
    group.warm_up_time(Duration::from_secs(2));
    group.measurement_time(Duration::from_secs(4));

    let size_5k = PhysicalSize::new(5120, 2880);
    let frame_5k = noise(5120, 2880, 11);

    group.bench_function("bgra_to_rgba_vec_5k", |b| {
        b.iter(|| bgra_to_rgba_vec(black_box(&frame_5k)));
    });

    group.bench_function("crop_to_rgba_2560x1600_from_5k_bgra", |b| {
        let rect = PhysicalRect::new(640, 320, 2560, 1600);
        b.iter(|| crop_to_rgba(black_box(&frame_5k), size_5k, PixelFormat::Bgra8, rect));
    });

    group.bench_function("crop_to_rgba_full_5k_bgra", |b| {
        let rect = PhysicalRect::new(0, 0, 5120, 2880);
        b.iter(|| crop_to_rgba(black_box(&frame_5k), size_5k, PixelFormat::Bgra8, rect));
    });

    group.bench_function("extract_loupe_grid_11x11_5k", |b| {
        let center = PhysicalPoint::new(2560, 1440);
        b.iter(|| {
            extract_loupe_grid_with_format(
                black_box(&frame_5k),
                size_5k,
                PixelFormat::Bgra8,
                center,
                5,
            )
        });
    });

    let size_qhd = PhysicalSize::new(2560, 1440);
    let frame_qhd = noise(2560, 1440, 23);

    group.bench_function("downsample_rgba_lanczos3_2560x1440_to_1280x720", |b| {
        let dst = PhysicalSize::new(1280, 720);
        b.iter(|| downsample_rgba_lanczos3(black_box(&frame_qhd), size_qhd, dst));
    });

    let shapes = vec![
        AnnotationShape::Spotlight {
            rect: LogicalRect::new(180.0, 120.0, 420.0, 280.0),
            dim_opacity: 0.55,
        },
        AnnotationShape::Rectangle {
            rect: LogicalRect::new(140.0, 90.0, 320.0, 200.0),
            color: RgbaColor::new(239, 68, 68, 255),
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::Translucent,
        },
        AnnotationShape::Ellipse {
            rect: LogicalRect::new(640.0, 160.0, 240.0, 150.0),
            color: RgbaColor::new(59, 130, 246, 255),
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::None,
        },
        AnnotationShape::Arrow {
            start: LogicalPoint::new(160.0, 500.0),
            end: LogicalPoint::new(560.0, 360.0),
            color: RgbaColor::new(34, 197, 94, 255),
            stroke_width: 4.0,
        },
        AnnotationShape::Freehand {
            points: (0..24)
                .map(|i| {
                    LogicalPoint::new(720.0 + f64::from(i) * 14.0, 420.0 + f64::from(i % 5) * 8.0)
                })
                .collect(),
            color: RgbaColor::new(245, 158, 11, 255),
            stroke_width: 3.5,
        },
        AnnotationShape::Numbered {
            center: LogicalPoint::new(420.0, 220.0),
            target: Some(LogicalPoint::new(480.0, 270.0)),
            number: 1,
            color: RgbaColor::new(239, 68, 68, 255),
            radius: 14.0,
        },
    ];

    group.bench_function("composite_annotations_2560x1440", |b| {
        b.iter_batched(
            || RgbaImageData {
                size: size_qhd,
                rgba: frame_qhd.clone(),
            },
            |mut img| {
                composite_annotations(
                    &mut img,
                    LogicalPoint::new(0.0, 0.0),
                    2.0,
                    black_box(&shapes),
                );
                img
            },
            criterion::BatchSize::LargeInput,
        );
    });

    group.finish();
}

criterion_group!(benches, bench_pixels, bench_5k_and_raster);
criterion_main!(benches);
