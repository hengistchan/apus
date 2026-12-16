//! Domain pipeline benchmarks for Captr (`WindowSnapshot`, `ScrollStitcher`,
//! and 2-pass `gif_quant` + delta encoding).

use std::hint::black_box;
use std::time::Duration;

use captr_core::coords::{DisplayInfo, LogicalPoint, LogicalRect, PhysicalSize};
use captr_core::gif_quant::GifHistogramAccumulator;
use captr_core::image::RgbaImageData;
use captr_core::recording::compute_gif_delta_patch;
use captr_core::scroll::{ScrollAppendOutcome, ScrollStitcher};
use captr_core::window::{WindowInfo, WindowSnapshot};
use criterion::{Criterion, criterion_group, criterion_main};

fn build_80_window_snapshot() -> (WindowSnapshot, DisplayInfo) {
    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
        scale_factor: 2.0,
        is_primary: true,
    };

    let mut windows = Vec::with_capacity(80);
    for i in 0..80_u32 {
        let (owner_pid, bounds) = if i < 4 {
            // Own overlay PID (always skipped) covering full screen.
            (9999, LogicalRect::new(0.0, 0.0, 1440.0, 900.0))
        } else if i == 60 {
            // Target hit near back of Z-order.
            (100 + i as i32, LogicalRect::new(400.0, 260.0, 480.0, 320.0))
        } else {
            // Non-overlapping tiles in top-left / right margins so cursor at
            // (500, 350) misses 0..59 and hits 60, while (1430, 890) misses all.
            let col = ((i - 4) % 8) as f64;
            let row = ((i - 4) / 8) as f64;
            (
                100 + i as i32,
                LogicalRect::new(col * 45.0, row * 25.0, 40.0, 20.0),
            )
        };
        windows.push(WindowInfo {
            id: i + 1,
            owner_pid,
            owner_name: format!("App{i}"),
            title: format!("Window {i}"),
            bounds,
            layer: 0,
            is_on_screen: true,
        });
    }

    (WindowSnapshot::new(windows), display)
}

fn bench_window_hit_test(c: &mut Criterion) {
    let (snapshot, display) = build_80_window_snapshot();

    c.bench_function("window_snapshot_hit_test_80_hit", |b| {
        let pt = LogicalPoint::new(500.0, 350.0);
        b.iter(|| snapshot.hit_test(black_box(pt), black_box(&display), Some(9999)));
    });

    c.bench_function("window_snapshot_hit_test_80_miss", |b| {
        let pt = LogicalPoint::new(1430.0, 890.0);
        b.iter(|| snapshot.hit_test(black_box(pt), black_box(&display), Some(9999)));
    });
}

fn synthetic_document_page(w: u32, h: u32) -> Vec<u8> {
    let mut buf = vec![255_u8; w as usize * h as usize * 4];
    for y in 0..h {
        if (y % 28) < 6 {
            let line_id = y / 28;
            let line_start = ((line_id * 17) % (w / 4).max(1)).min(w - 1);
            let line_end = (w * 3 / 4 + (line_id * 29) % (w / 4).max(1)).min(w);
            for x in line_start..line_end {
                if ((x + line_id * 11) % 23) < 16 {
                    let idx = (y as usize * w as usize + x as usize) * 4;
                    let shade = (30 + (line_id * 19 + x * 3) % 70) as u8;
                    buf[idx] = shade;
                    buf[idx + 1] = shade;
                    buf[idx + 2] = shade;
                }
            }
        }
    }
    buf
}

fn slice_frame(tall: &[u8], w: u32, y_offset: u32, frame_h: u32) -> RgbaImageData {
    let row_bytes = w as usize * 4;
    let start = y_offset as usize * row_bytes;
    let end = start + frame_h as usize * row_bytes;
    RgbaImageData {
        size: PhysicalSize::new(w, frame_h),
        rgba: tall[start..end].to_vec(),
    }
}

fn bench_scroll_preview(c: &mut Criterion) {
    let tall = synthetic_document_page(1200, 4000);
    let first = slice_frame(&tall, 1200, 0, 800);
    let mut stitcher = ScrollStitcher::new(&first);
    for i in 1..9_u32 {
        let next = slice_frame(&tall, 1200, i * 400, 800);
        let outcome = stitcher.append_frame(&next);
        assert!(matches!(outcome, ScrollAppendOutcome::Stitched { .. }));
    }
    assert_eq!(stitcher.frame_count(), 9);
    assert_eq!(stitcher.size(), PhysicalSize::new(1200, 4000));

    c.bench_function("scroll_stitcher_preview_1600_1200x4000_9frames", |b| {
        b.iter(|| stitcher.preview(black_box(1600)));
    });
}

/// Generates 30 realistic 1280×720 desktop UI + gradient frames with an
/// animated card moving across frames so delta patches exercise typical regions.
fn synthetic_recording_720p_30f() -> Vec<Vec<u8>> {
    let (w, h) = (1280_usize, 720_usize);
    let mut base = vec![0_u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let off = (y * w + x) * 4;
            if y < 64 {
                // Dark mode window chrome bar.
                base[off] = 0x1E;
                base[off + 1] = 0x1F;
                base[off + 2] = 0x22;
                base[off + 3] = 255;
            } else if x < 240 {
                // Sidebar flat gray.
                base[off] = 0x28;
                base[off + 1] = 0x2A;
                base[off + 2] = 0x2E;
                base[off + 3] = 255;
            } else {
                // Smooth multi-hue gradient canvas.
                base[off] = (((x - 240) * 255) / (w - 240)) as u8;
                base[off + 1] = (((y - 64) * 255) / (h - 64)) as u8;
                base[off + 2] = 160;
                base[off + 3] = 255;
            }
        }
    }

    (0..30_usize)
        .map(|f| {
            let mut frame = base.clone();
            let card_x = 300 + f * 18;
            let card_y = 140 + (f % 6) * 20;
            for y in card_y..(card_y + 180) {
                for x in card_x..(card_x + 280) {
                    let off = (y * w + x) * 4;
                    frame[off] = 245;
                    frame[off + 1] = (120 + (x - card_x) / 3) as u8;
                    frame[off + 2] = (60 + (y - card_y) / 2) as u8;
                    frame[off + 3] = 255;
                }
            }
            frame
        })
        .collect()
}

fn bench_gif_quant_pipeline(c: &mut Criterion) {
    let frames = synthetic_recording_720p_30f();
    let (w, h) = (1280_u16, 720_u16);

    let mut group = c.benchmark_group("gif_quant_720p_30f");
    group.sample_size(15);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(4));

    group.bench_function("add_frame_sampled_30f_stride4", |b| {
        b.iter(|| {
            let mut acc = GifHistogramAccumulator::new();
            for frame in &frames {
                acc.add_frame_sampled(black_box(frame), 4);
            }
            acc
        });
    });

    let mut acc = GifHistogramAccumulator::new();
    for frame in &frames {
        acc.add_frame_sampled(frame, 4);
    }

    group.bench_function("build_quantizer", |b| {
        b.iter(|| acc.build_quantizer());
    });

    let base_quant = acc.build_quantizer();

    group.bench_function("map_rgba_keyframe_cold_lut", |b| {
        b.iter_batched(
            || base_quant.clone(),
            |mut quant| quant.map_rgba(black_box(&frames[0]), w, h),
            criterion::BatchSize::LargeInput,
        );
    });

    group.bench_function("compute_gif_delta_patch_29f", |b| {
        b.iter(|| {
            let mut patches = Vec::with_capacity(29);
            for i in 1..frames.len() {
                if let Some(p) = compute_gif_delta_patch(
                    black_box(&frames[i - 1]),
                    black_box(&frames[i]),
                    u32::from(w),
                    u32::from(h),
                    2,
                ) {
                    patches.push(p);
                }
            }
            patches
        });
    });

    let patches: Vec<_> = (1..frames.len())
        .filter_map(|i| compute_gif_delta_patch(&frames[i - 1], &frames[i], 1280, 720, 2))
        .collect();
    let mut warmed_quant = base_quant.clone();
    let _ = warmed_quant.map_rgba(&frames[0], w, h);

    group.bench_function("map_rgba_29_patches_warm_lut", |b| {
        b.iter_batched(
            || warmed_quant.clone(),
            |mut quant| {
                let mut out = Vec::with_capacity(patches.len());
                for p in &patches {
                    out.push(quant.map_rgba(black_box(&p.rgba), p.width, p.height));
                }
                out
            },
            criterion::BatchSize::LargeInput,
        );
    });

    group.bench_function("full_2pass_pipeline_30f", |b| {
        b.iter(|| {
            let mut local_acc = GifHistogramAccumulator::new();
            for frame in &frames {
                local_acc.add_frame_sampled(black_box(frame), 4);
            }
            let mut quant = local_acc.build_quantizer();
            let mut encoded = Vec::with_capacity(frames.len());
            encoded.push(quant.map_rgba(black_box(&frames[0]), w, h));
            for i in 1..frames.len() {
                if let Some(patch) = compute_gif_delta_patch(
                    black_box(&frames[i - 1]),
                    black_box(&frames[i]),
                    u32::from(w),
                    u32::from(h),
                    2,
                ) {
                    encoded.push(quant.map_rgba(&patch.rgba, patch.width, patch.height));
                }
            }
            encoded
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_window_hit_test,
    bench_scroll_preview,
    bench_gif_quant_pipeline
);
criterion_main!(benches);
