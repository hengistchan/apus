use super::*;
use apus_core::annotation::composite_annotations;
use apus_core::coords::{LogicalRect, PhysicalSize};

fn checkerboard_image(w: u32, h: u32) -> RgbaImageData {
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let bright = ((x / 8) + (y / 8)) % 2 == 0;
            if bright {
                rgba[idx] = 240;
                rgba[idx + 1] = 220;
                rgba[idx + 2] = 40;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 20;
                rgba[idx + 1] = 40;
                rgba[idx + 2] = 200;
                rgba[idx + 3] = 255;
            }
        }
    }
    RgbaImageData {
        size: PhysicalSize::new(w, h),
        rgba,
    }
}

fn current_rss_kib() -> u64 {
    let out = std::process::Command::new("/bin/ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps -o rss= should succeed");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
}

#[test]
fn gpu_blur_rect_and_mosaic_modify_only_target_region_with_top_left_coords() {
    let orig = checkerboard_image(200, 200);
    let mut img = orig.clone();
    let shapes = vec![
        AnnotationShape::BlurRect {
            rect: LogicalRect::new(0.0, 0.0, 90.0, 80.0),
            blur_radius: 16,
        },
        AnnotationShape::Mosaic {
            rect: LogicalRect::new(100.0, 0.0, 90.0, 80.0),
            block_size: 16,
        },
    ];

    let handled = MacImageFilterBackend
        .apply_blur_mosaic(
            &mut img,
            PixelFormat::Bgra8,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &shapes,
        )
        .expect("Core Image GPU filter should succeed");
    assert!(handled);

    // Top-left (blur) and top-right (mosaic) must differ from original sharp checkerboard.
    let blur_diffs: usize = (10..70)
        .flat_map(|y| (10..80).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    let mosaic_diffs: usize = (10..70)
        .flat_map(|y| (110..180).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    assert!(
        blur_diffs > 200,
        "expected blurred top-left pixels, got {blur_diffs}"
    );
    assert!(
        mosaic_diffs > 200,
        "expected pixellated top-right pixels, got {mosaic_diffs}"
    );

    // Bottom half (y = 120..190) must remain completely untouched (proves top-left Y mapping).
    let bottom_diffs: usize = (120..190)
        .flat_map(|y| (10..190).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
        .count();
    assert_eq!(bottom_diffs, 0, "bottom region should remain untouched");
}

#[test]
fn gpu_reverse_drag_negative_blur_and_mosaic_rects_modify_normalized_region() {
    let orig = checkerboard_image(200, 200);
    let mut img = orig.clone();
    let shapes = vec![
        AnnotationShape::BlurRect {
            rect: LogicalRect::new(90.0, 80.0, -90.0, -80.0),
            blur_radius: 16,
        },
        AnnotationShape::Mosaic {
            rect: LogicalRect::new(190.0, 80.0, -90.0, -80.0),
            block_size: 16,
        },
    ];

    let handled = MacImageFilterBackend
        .apply_blur_mosaic(
            &mut img,
            PixelFormat::Bgra8,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &shapes,
        )
        .expect("Core Image GPU filter should succeed");
    assert!(handled);

    let blur_diffs: usize = (10..70)
        .flat_map(|y| (10..80).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    let mosaic_diffs: usize = (10..70)
        .flat_map(|y| (110..180).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    assert!(
        blur_diffs > 200,
        "reverse-drag BlurRect must blur the normalized box, got {blur_diffs}"
    );
    assert!(
        mosaic_diffs > 200,
        "reverse-drag Mosaic must pixelate the normalized box, got {mosaic_diffs}"
    );
}

#[test]
fn gpu_blur_brush_and_mosaic_brush_modify_stroke_pixels_only() {
    let orig = checkerboard_image(200, 200);
    let mut img = orig.clone();
    let shapes = vec![
        AnnotationShape::BlurBrush {
            points: vec![
                LogicalPoint::new(30.0, 40.0),
                LogicalPoint::new(150.0, 40.0),
            ],
            radius: 14.0,
        },
        AnnotationShape::MosaicBrush {
            points: vec![
                LogicalPoint::new(30.0, 100.0),
                LogicalPoint::new(150.0, 100.0),
            ],
            block_size: 12,
            radius: 14.0,
        },
    ];

    let handled = MacImageFilterBackend
        .apply_blur_mosaic(
            &mut img,
            PixelFormat::Rgba8,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &shapes,
        )
        .expect("GPU brush filter should succeed");
    assert!(handled);

    // Along y=40 (BlurBrush) and y=100 (MosaicBrush), pixels must change.
    let blur_stroke_diffs = (40..140)
        .map(|x| ((40 * 200 + x) * 4) as usize)
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    let mosaic_stroke_diffs = (40..140)
        .map(|x| ((100 * 200 + x) * 4) as usize)
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    assert!(
        blur_stroke_diffs > 30,
        "expected BlurBrush diffs, got {blur_stroke_diffs}"
    );
    assert!(
        mosaic_stroke_diffs > 30,
        "expected MosaicBrush diffs, got {mosaic_stroke_diffs}"
    );

    // Distant bottom area (y=170..195) must stay untouched.
    let distant_diffs = (170..195)
        .flat_map(|y| (10..190).map(move |x| ((y * 200 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
        .count();
    assert_eq!(distant_diffs, 0, "distant pixels must remain untouched");
}

#[test]
fn gpu_brush_tight_bbox_mask_aligns_at_bottom_right_corner() {
    let orig = checkerboard_image(240, 240);
    let mut img = orig.clone();
    let shapes = vec![AnnotationShape::MosaicBrush {
        points: vec![
            LogicalPoint::new(180.0, 195.0),
            LogicalPoint::new(220.0, 195.0),
        ],
        block_size: 16,
        radius: 12.0,
    }];

    let handled = MacImageFilterBackend
        .apply_blur_mosaic(
            &mut img,
            PixelFormat::Rgba8,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &shapes,
        )
        .expect("offset brush filter should succeed");
    assert!(handled);

    // Stroke pixels near bottom-right corner must change.
    let stroke_diffs = (180..220)
        .map(|x| ((195 * 240 + x) * 4) as usize)
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
        .count();
    assert!(
        stroke_diffs > 10,
        "expected bottom-right stroke diffs, got {stroke_diffs}"
    );

    // Top-left and vertically mirrored regions must remain untouched (proves tight mask translation).
    let top_half_diffs = (0..160)
        .flat_map(|y| (0..240).map(move |x| ((y * 240 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
        .count();
    assert_eq!(top_half_diffs, 0, "top region must not bleed or shift");

    let left_diffs = (160..240)
        .flat_map(|y| (0..160).map(move |x| ((y * 240 + x) * 4) as usize))
        .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
        .count();
    assert_eq!(left_diffs, 0, "left region must not bleed or shift");
}

#[test]
fn benchmark_gpu_coreimage_vs_cpu_and_rss() {
    // 1. Warm up shared Metal CIContext once.
    let mut warm = checkerboard_image(256, 256);
    let warm_shapes = vec![AnnotationShape::BlurRect {
        rect: LogicalRect::new(0.0, 0.0, 256.0, 256.0),
        blur_radius: 16,
    }];
    MacImageFilterBackend
        .apply_blur_mosaic(
            &mut warm,
            PixelFormat::Bgra8,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &warm_shapes,
        )
        .expect("warmup");

    // 2. Benchmark 2560x1440 (2x Retina large selection: 1280x720 pt) BlurRect + Mosaic.
    let large_base = checkerboard_image(2560, 1440);
    let large_shapes = vec![
        AnnotationShape::BlurRect {
            rect: LogicalRect::new(40.0, 40.0, 700.0, 500.0),
            blur_radius: 20,
        },
        AnnotationShape::Mosaic {
            rect: LogicalRect::new(760.0, 40.0, 480.0, 500.0),
            block_size: 16,
        },
    ];

    let t_cpu = std::time::Instant::now();
    for _ in 0..5 {
        let mut img = large_base.clone();
        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 2.0, &large_shapes);
    }
    let cpu_large_ms = t_cpu.elapsed().as_secs_f64() * 1000.0 / 5.0;

    let t_gpu = std::time::Instant::now();
    for _ in 0..5 {
        let mut img = large_base.clone();
        MacImageFilterBackend
            .apply_blur_mosaic(
                &mut img,
                PixelFormat::Bgra8,
                LogicalPoint::new(0.0, 0.0),
                2.0,
                &large_shapes,
            )
            .expect("gpu large");
    }
    let gpu_large_ms = t_gpu.elapsed().as_secs_f64() * 1000.0 / 5.0;

    // 3. Measure 30x background-thread GPU filter calls in an isolated child
    // process so parallel `cargo test` allocations never skew process RSS.
    let exe = std::env::current_exe().expect("current_exe should resolve");
    let output = std::process::Command::new(exe)
        .env("APUS_RSS_PROBE_CHILD", "1")
        .args([
            "--exact",
            "macos::filter::tests::gpu_coreimage_rss_probe_child",
            "--nocapture",
        ])
        .output()
        .expect("isolated RSS probe child process should launch");
    let child_stderr = String::from_utf8_lossy(&output.stderr);
    eprintln!(
        "[Perf] 2560x1440 BlurRect+Mosaic (2x Retina): CPU={cpu_large_ms:.2} ms vs CoreImage GPU={gpu_large_ms:.2} ms ({:.1}x speedup)",
        cpu_large_ms / gpu_large_ms.max(0.01)
    );
    if !child_stderr.trim().is_empty() {
        eprintln!("{}", child_stderr.trim_end());
    }
    assert!(
        output.status.success(),
        "isolated CoreImage GPU RSS probe failed (status={:?}):\nstdout={}\nstderr={child_stderr}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
    );
}

#[test]
fn gpu_coreimage_rss_probe_child() {
    if std::env::var_os("APUS_RSS_PROBE_CHILD").is_none() {
        return;
    }

    let (gpu_rss_ms, warmup_mib, final_mib, delta_mib) = std::thread::spawn(move || {
        let base = checkerboard_image(1280, 800);
        let shapes = vec![AnnotationShape::BlurRect {
            rect: LogicalRect::new(40.0, 40.0, 560.0, 320.0),
            blur_radius: 18,
        }];
        let mut warmup_kib = 0u64;
        let start = std::time::Instant::now();
        for iter in 1..=30 {
            let mut img = base.clone();
            MacImageFilterBackend
                .apply_blur_mosaic(
                    &mut img,
                    PixelFormat::Bgra8,
                    LogicalPoint::new(0.0, 0.0),
                    2.0,
                    &shapes,
                )
                .expect("gpu stress");
            if iter == 5 {
                warmup_kib = current_rss_kib();
            }
        }
        let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / 30.0;
        let final_kib = current_rss_kib();
        let w_mib = warmup_kib as f64 / 1024.0;
        let f_mib = final_kib as f64 / 1024.0;
        (avg_ms, w_mib, f_mib, f_mib - w_mib)
    })
    .join()
    .expect("gpu stress thread");

    eprintln!(
        "[Perf] CoreImage GPU 30x background-thread (1280x800): avg {gpu_rss_ms:.2} ms/iter, RSS warmup={warmup_mib:.1} MiB -> final={final_mib:.1} MiB (delta {delta_mib:+.1} MiB)"
    );
    assert!(
        delta_mib < 48.0,
        "CoreImage GPU RSS grew by {delta_mib:.1} MiB (expected < 48.0 MiB)"
    );
}
