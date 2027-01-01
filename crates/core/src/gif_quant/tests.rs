use super::*;

#[test]
fn wu_quantizer_preserves_exact_ui_colors_and_transparency() {
    let palette_src = [
        [30_u8, 30, 34, 255],
        [255, 255, 255, 255],
        [0, 122, 255, 255],
        [255, 59, 48, 255],
    ];
    let mut rgba = Vec::with_capacity(8 * 4 * 4);
    for (y, &src_color) in palette_src.iter().enumerate() {
        for x in 0..8 {
            if y == 3 && x >= 4 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                rgba.extend_from_slice(&src_color);
            }
        }
    }

    let quant = GifPaletteQuantizer::from_rgba(&rgba);
    let mapped = quant.map_rgba(&rgba, 8, 4);
    assert!(mapped.has_transparency);
    assert!(
        mapped.mean_oklab_sq_error < 1e-6,
        "exact UI colors should have zero quantization error, got {}",
        mapped.mean_oklab_sq_error
    );

    let pal = quant.palette_rgb();
    for y in 0..4 {
        for x in 0..8 {
            let idx = mapped.indices[y * 8 + x];
            if y == 3 && x >= 4 {
                assert_eq!(idx, GIF_TRANSPARENT_INDEX);
            } else {
                assert_ne!(idx, GIF_TRANSPARENT_INDEX);
                let r = pal[usize::from(idx) * 3];
                let g = pal[usize::from(idx) * 3 + 1];
                let b = pal[usize::from(idx) * 3 + 2];
                assert_eq!([r, g, b, 255], palette_src[y]);
            }
        }
    }
}

#[test]
fn dark_mode_chrome_grays_stay_exact_and_undithered_without_green_tint() {
    let dark_grays = [
        [0x1E_u8, 0x1F, 0x20],
        [0x28, 0x2A, 0x2C],
        [0x33, 0x35, 0x37],
    ];
    let (w, h) = (128_u16, 64_u16);
    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            if y < 16 {
                let c = dark_grays[0];
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            } else if y < 32 {
                let c = dark_grays[1];
                rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
            } else if y < 48 {
                if x < 8 {
                    rgba.extend_from_slice(&[34, 197, 94, 255]);
                } else {
                    let c = dark_grays[2];
                    rgba.extend_from_slice(&[c[0], c[1], c[2], 255]);
                }
            } else {
                rgba.extend_from_slice(&[(x * 2) as u8, ((y - 48) * 16) as u8, 160, 255]);
            }
        }
    }

    let mut acc = GifHistogramAccumulator::new();
    acc.add_frame_sampled(&rgba, 1);
    let quant = acc.build_quantizer();
    let mapped = quant.map_rgba(&rgba, w, h);
    let pal = quant.palette_rgb();

    for (band, expected) in dark_grays.iter().enumerate() {
        let y0 = band * 16;
        let x0 = if band == 2 { 8 } else { 0 };
        for y in y0..(y0 + 16) {
            for x in x0..usize::from(w) {
                let idx = usize::from(mapped.indices[y * usize::from(w) + x]);
                let got = [pal[idx * 3], pal[idx * 3 + 1], pal[idx * 3 + 2]];
                assert_eq!(
                    got, *expected,
                    "dark gray band {band} drifted at ({x},{y}): got {got:?}, expected {expected:?}"
                );
            }
        }
    }
}

#[test]
fn multi_frame_accumulator_covers_scene_switch_without_drift() {
    let mut frame1 = Vec::with_capacity(64 * 64 * 4);
    let mut frame2 = Vec::with_capacity(64 * 64 * 4);
    for _ in 0..(64 * 64) {
        frame1.extend_from_slice(&[20, 30, 60, 255]);
        frame2.extend_from_slice(&[250, 140, 30, 255]);
    }

    let mut acc = GifHistogramAccumulator::new();
    acc.add_frame_sampled(&frame1, 1);
    acc.add_frame_sampled(&frame2, 1);
    let quant = acc.build_quantizer();

    let m1 = quant.map_rgba(&frame1, 64, 64);
    let m2 = quant.map_rgba(&frame2, 64, 64);
    assert!(m1.mean_oklab_sq_error < 1e-6);
    assert!(m2.mean_oklab_sq_error < 1e-6);
}

#[test]
fn gradient_quantizes_tightly_in_oklab() {
    let mut rgba = Vec::with_capacity(128 * 64 * 4);
    for y in 0..64 {
        for x in 0..128 {
            rgba.extend_from_slice(&[(x * 2) as u8, (y * 4) as u8, 128, 255]);
        }
    }
    let quant = GifPaletteQuantizer::from_rgba(&rgba);
    let mapped = quant.map_rgba(&rgba, 128, 64);
    assert!(!mapped.has_transparency);
    assert!(
        mapped.mean_oklab_sq_error < 0.001,
        "Wu 255-color palette should fit smooth 2D gradient tightly in Oklab, got {}",
        mapped.mean_oklab_sq_error
    );
}

#[test]
fn parallel_map_rgba_matches_sequential_exactly() {
    let (w, h) = (320_u16, 280_u16);
    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            if y < 60 {
                // Flat UI bar
                rgba.extend_from_slice(&[30, 31, 34, 255]);
            } else if y < 80 && x < 40 {
                // Transparent patch
                rgba.extend_from_slice(&[0, 0, 0, 0]);
            } else {
                // Smooth gradient + noise to exercise both dithered and undithered paths
                let r = ((x.wrapping_mul(3) ^ y) & 0xFF) as u8;
                let g = ((y.wrapping_mul(5) + x) & 0xFF) as u8;
                let b = (((x + y) * 2) & 0xFF) as u8;
                rgba.extend_from_slice(&[r, g, b, 255]);
            }
        }
    }

    let mut acc = GifHistogramAccumulator::new();
    acc.add_frame_sampled(&rgba, 1);
    let quant_par = acc.build_quantizer();
    let quant_seq = quant_par.clone();

    let par = quant_par.map_rgba(&rgba, w, h);
    let mut seq_indices = vec![GIF_TRANSPARENT_INDEX; usize::from(w) * usize::from(h)];
    let (seq_trans, seq_err_sum, seq_samples) =
        quant_seq.map_rgba_rows(&rgba, &mut seq_indices, usize::from(w), 0);
    let seq_mean = seq_err_sum / seq_samples as f64;

    assert_eq!(par.indices, seq_indices);
    assert_eq!(par.has_transparency, seq_trans);
    assert!((par.mean_oklab_sq_error - seq_mean).abs() < 1e-12);
}

// -----------------------------------------------------------------------
// Comprehensive GIF Quality & Threshold Parity Matrix
// -----------------------------------------------------------------------

#[derive(Debug, Clone)]
struct QualityMetrics {
    mean_delta_e: f64,
    p95_delta_e: f64,
    max_delta_e: f64,
    psnr_db: f64,
    reported_mean_sq_err: f64,
    unique_palette_colors: usize,
    undithered_exact_ratio: f64,
}

fn compute_quality_metrics(
    src_rgba: &[u8],
    mapped: &QuantizedGifFrame,
    palette_rgb: &[u8],
) -> QualityMetrics {
    let mut delta_es = Vec::new();
    let mut se_rgb = 0.0_f64;
    let mut exact_pixels = 0_usize;
    let mut used = [false; 256];

    for (px, &idx) in src_rgba
        .as_chunks::<4>()
        .0
        .iter()
        .zip(mapped.indices.iter())
    {
        if px[3] < 128 {
            continue;
        }
        used[usize::from(idx)] = true;
        let pr = palette_rgb[usize::from(idx) * 3];
        let pg = palette_rgb[usize::from(idx) * 3 + 1];
        let pb = palette_rgb[usize::from(idx) * 3 + 2];

        if pr == px[0] && pg == px[1] && pb == px[2] {
            exact_pixels += 1;
        }

        let dr = f64::from(px[0]) - f64::from(pr);
        let dg = f64::from(px[1]) - f64::from(pg);
        let db = f64::from(px[2]) - f64::from(pb);
        se_rgb += dr * dr + dg * dg + db * db;

        let lab_src = srgb_to_oklab(px[0], px[1], px[2]);
        let lab_dst = srgb_to_oklab(pr, pg, pb);
        delta_es.push(f64::from(oklab_sq_dist(lab_src, lab_dst)).sqrt());
    }

    let n = delta_es.len().max(1);
    let mean_delta_e = delta_es.iter().sum::<f64>() / n as f64;
    delta_es.sort_by(f64::total_cmp);
    let p95_idx = ((delta_es.len().saturating_sub(1)) as f64 * 0.95).round() as usize;
    let p95_delta_e = delta_es.get(p95_idx).copied().unwrap_or(0.0);
    let max_delta_e = delta_es.last().copied().unwrap_or(0.0);

    let mse_rgb = se_rgb / (n * 3) as f64;
    let psnr_db = if mse_rgb <= 0.0 {
        f64::INFINITY
    } else {
        10.0 * ((255.0_f64 * 255.0) / mse_rgb).log10()
    };

    let unique_palette_colors = used.iter().filter(|&&u| u).count();
    let undithered_exact_ratio = exact_pixels as f64 / n as f64;

    QualityMetrics {
        mean_delta_e,
        p95_delta_e,
        max_delta_e,
        psnr_db,
        reported_mean_sq_err: mapped.mean_oklab_sq_error,
        unique_palette_colors,
        undithered_exact_ratio,
    }
}

type PixelExpectation = (u16, u16, [u8; 3]);

fn build_dark_mode_ui_scene(w: u16, h: u16) -> (Vec<u8>, Vec<PixelExpectation>) {
    let mut rgba = vec![0_u8; usize::from(w) * usize::from(h) * 4];
    let mut gray_checks = Vec::new();
    let mut set_px = |x: u16, y: u16, c: [u8; 3]| {
        let off = (usize::from(y) * usize::from(w) + usize::from(x)) * 4;
        rgba[off] = c[0];
        rgba[off + 1] = c[1];
        rgba[off + 2] = c[2];
        rgba[off + 3] = 255;
    };

    for y in 0..h {
        for x in 0..w {
            if y < 28 {
                // Titlebar
                set_px(x, y, [0x18, 0x18, 0x18]);
            } else if y == 28 {
                // Subtle 1px divider
                set_px(x, y, [0x2F, 0x31, 0x34]);
            } else if x < 56 {
                // Sidebar
                if x == 55 {
                    set_px(x, y, [0x23, 0x24, 0x26]);
                } else {
                    set_px(x, y, [0x1E, 0x1F, 0x20]);
                }
            } else if y < 120 {
                // Main card panel with borders
                let in_card = (68..w - 12).contains(&x) && (40..108).contains(&y);
                let on_border = in_card && (x == 68 || x == w - 13 || y == 40 || y == 107);
                if on_border {
                    set_px(x, y, [0x3E, 0x41, 0x45]);
                } else if in_card {
                    set_px(x, y, [0x28, 0x2A, 0x2C]);
                } else {
                    set_px(x, y, [0x33, 0x35, 0x37]);
                }
            } else {
                // Saturated accents + smooth gradient strip competing for Wu slots
                if x < 92 {
                    set_px(x, y, [34, 197, 94]); // green
                } else if x < 124 {
                    set_px(x, y, [0, 122, 255]); // blue
                } else if x < 156 {
                    set_px(x, y, [245, 158, 11]); // amber
                } else if x < 188 {
                    set_px(x, y, [239, 68, 68]); // red
                } else {
                    let gx = ((x - 188) * 255 / (w - 188).max(1)) as u8;
                    let gy = ((y - 120) * 255 / (h - 120).max(1)) as u8;
                    set_px(x, y, [gx, gy, ((gx as u16 + gy as u16) / 2) as u8]);
                }
            }
        }
    }

    // Collect neutral/near-neutral dark-mode regions for chroma-cast checks.
    for y in 4..24 {
        for x in (4..w - 4).step_by(2) {
            gray_checks.push((x, y, [0x18, 0x18, 0x18]));
        }
    }
    for y in 36..112 {
        for x in (4..50).step_by(2) {
            gray_checks.push((x, y, [0x1E, 0x1F, 0x20]));
        }
    }
    for y in 44..104 {
        for x in (72..w - 16).step_by(2) {
            gray_checks.push((x, y, [0x28, 0x2A, 0x2C]));
        }
    }
    // Subtle borders (1px lines)
    for x in 68..w - 12 {
        gray_checks.push((x, 40, [0x3E, 0x41, 0x45]));
    }
    for x in 0..w {
        gray_checks.push((x, 28, [0x2F, 0x31, 0x34]));
    }

    (rgba, gray_checks)
}

fn build_crisp_text_scene(w: u16, h: u16) -> (Vec<u8>, Vec<PixelExpectation>) {
    let mut rgba = vec![0_u8; usize::from(w) * usize::from(h) * 4];
    let mut flat_text_checks = Vec::new();
    let mut set_px = |x: u16, y: u16, c: [u8; 3]| {
        let off = (usize::from(y) * usize::from(w) + usize::from(x)) * 4;
        rgba[off] = c[0];
        rgba[off + 1] = c[1];
        rgba[off + 2] = c[2];
        rgba[off + 3] = 255;
    };

    // Top half: light background (#FFFFFF) with crisp dark text (#111827) + AA fringes
    // Bottom-mid: dark background (#1E1F20) with crisp white text (#FFFFFF) + AA fringes
    // Bottom strip: colorful gradient photo banner competing for palette slots
    for y in 0..h {
        for x in 0..w {
            if y < 44 {
                let bg = [0xFF, 0xFF, 0xFF];
                let fg = [0x11, 0x18, 0x27];
                let in_glyph = (12..32).contains(&y)
                    && ((x % 14) == 4 || (x % 14) == 5 || ((y == 12 || y == 21) && (x % 14) < 10));
                let in_aa = (12..32).contains(&y) && ((x % 14) == 3 || (x % 14) == 6);
                if in_glyph {
                    set_px(x, y, fg);
                    flat_text_checks.push((x, y, fg));
                } else if in_aa {
                    set_px(x, y, [0x6B, 0x72, 0x80]); // AA fringe gray
                } else {
                    set_px(x, y, bg);
                    if !(10..=34).contains(&y) {
                        flat_text_checks.push((x, y, bg));
                    }
                }
            } else if y < 88 {
                let bg = [0x1E, 0x1F, 0x20];
                let fg = [0xFF, 0xFF, 0xFF];
                let in_glyph = (56..76).contains(&y)
                    && ((x % 14) == 4 || (x % 14) == 5 || ((y == 56 || y == 65) && (x % 14) < 10));
                let in_aa = (56..76).contains(&y) && ((x % 14) == 3 || (x % 14) == 6);
                if in_glyph {
                    set_px(x, y, fg);
                    flat_text_checks.push((x, y, fg));
                } else if in_aa {
                    set_px(x, y, [0x9C, 0xA3, 0xAF]); // AA fringe gray
                } else {
                    set_px(x, y, bg);
                    if !(54..=78).contains(&y) {
                        flat_text_checks.push((x, y, bg));
                    }
                }
            } else {
                let t_x = f32::from(x) / f32::from(w.max(1));
                let t_y = f32::from(y - 88) / f32::from((h - 88).max(1));
                let r = ((t_x * 240.0) + (t_y * 15.0)).clamp(0.0, 255.0) as u8;
                let g = (((1.0 - t_x) * 180.0) + (t_y * 70.0)).clamp(0.0, 255.0) as u8;
                let b = ((t_y * 230.0) + ((1.0 - t_x) * 25.0)).clamp(0.0, 255.0) as u8;
                set_px(x, y, [r, g, b]);
            }
        }
    }

    (rgba, flat_text_checks)
}

fn build_smooth_gradient_photo_scene(w: u16, h: u16) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    let fw = f32::from(w.max(1));
    let fh = f32::from(h.max(1));
    for y in 0..h {
        let ny = f32::from(y) / fh;
        for x in 0..w {
            let nx = f32::from(x) / fw;
            let dx = nx - 0.35;
            let dy = ny - 0.35;
            let sun = (1.0 - (dx * dx + dy * dy).sqrt() * 2.2).clamp(0.0, 1.0);
            // Smooth sky + sunset glow + cool ocean floor
            let r = (28.0 + nx * 90.0 + ny * 60.0 + sun * 165.0).clamp(0.0, 255.0) as u8;
            let g = (40.0 + (1.0 - ny) * 120.0 + sun * 95.0).clamp(0.0, 255.0) as u8;
            let b = (75.0 + (1.0 - nx) * 130.0 + (1.0 - ny) * 45.0).clamp(0.0, 255.0) as u8;
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

fn build_warm_scene_frame(w: u16, h: u16, phase: u8) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(usize::from(w) * usize::from(h) * 4);
    for y in 0..h {
        for x in 0..w {
            let r = 240_u8.saturating_sub(phase.saturating_mul(2));
            let g = 110_u8
                .saturating_add((y * 90 / h.max(1)) as u8)
                .saturating_add(phase);
            let b = 20_u8.saturating_add((x * 40 / w.max(1)) as u8);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    rgba
}

#[test]
fn gif_quality_matrix_reports_and_enforces_parity() {
    // 1. Dark-mode UI with subtle grays, 1px borders, accents & gradient
    let (dark_rgba, dark_checks) = build_dark_mode_ui_scene(256, 192);
    let mut dark_acc = GifHistogramAccumulator::new();
    dark_acc.add_frame_sampled(&dark_rgba, 1);
    let dark_quant = dark_acc.build_quantizer();
    let dark_mapped = dark_quant.map_rgba(&dark_rgba, 256, 192);
    let dark_m = compute_quality_metrics(&dark_rgba, &dark_mapped, dark_quant.palette_rgb());

    let mut max_chroma_cast = 0.0_f64;
    let mut sum_chroma_cast = 0.0_f64;
    let mut max_green_bias_delta = 0.0_f64;
    let mut dark_exact_hits = 0_usize;
    for &(x, y, expected) in &dark_checks {
        let idx = usize::from(dark_mapped.indices[usize::from(y) * 256 + usize::from(x)]);
        let got = [
            dark_quant.palette_rgb()[idx * 3],
            dark_quant.palette_rgb()[idx * 3 + 1],
            dark_quant.palette_rgb()[idx * 3 + 2],
        ];
        if got == expected {
            dark_exact_hits += 1;
        }
        let lab_exp = srgb_to_oklab(expected[0], expected[1], expected[2]);
        let lab_got = srgb_to_oklab(got[0], got[1], got[2]);
        let c_exp = (f64::from(lab_exp[1]).powi(2) + f64::from(lab_exp[2]).powi(2)).sqrt();
        let c_got = (f64::from(lab_got[1]).powi(2) + f64::from(lab_got[2]).powi(2)).sqrt();
        let cast = (c_got - c_exp).abs();
        max_chroma_cast = max_chroma_cast.max(cast);
        sum_chroma_cast += cast;

        let gb_exp =
            f64::from(expected[1]) - (f64::from(expected[0]) + f64::from(expected[2])) * 0.5;
        let gb_got = f64::from(got[1]) - (f64::from(got[0]) + f64::from(got[2])) * 0.5;
        max_green_bias_delta = max_green_bias_delta.max((gb_got - gb_exp).abs());
    }
    let mean_chroma_cast = sum_chroma_cast / dark_checks.len().max(1) as f64;
    let dark_exact_ratio = dark_exact_hits as f64 / dark_checks.len().max(1) as f64;

    // 2. Crisp high-contrast text on light & dark backgrounds
    let (text_rgba, text_checks) = build_crisp_text_scene(256, 128);
    let mut text_acc = GifHistogramAccumulator::new();
    text_acc.add_frame_sampled(&text_rgba, 1);
    let text_quant = text_acc.build_quantizer();
    let text_mapped = text_quant.map_rgba(&text_rgba, 256, 128);
    let text_m = compute_quality_metrics(&text_rgba, &text_mapped, text_quant.palette_rgb());
    let text_exact_hits = text_checks
        .iter()
        .filter(|&&(x, y, expected)| {
            let idx = usize::from(text_mapped.indices[usize::from(y) * 256 + usize::from(x)]);
            let got = [
                text_quant.palette_rgb()[idx * 3],
                text_quant.palette_rgb()[idx * 3 + 1],
                text_quant.palette_rgb()[idx * 3 + 2],
            ];
            got == expected
        })
        .count();
    let text_dither_noise_count = text_checks.len() - text_exact_hits;

    // 3. Smooth photographic/gradient transitions
    let grad_rgba = build_smooth_gradient_photo_scene(256, 192);
    let mut grad_acc = GifHistogramAccumulator::new();
    grad_acc.add_frame_sampled(&grad_rgba, 1);
    let grad_quant = grad_acc.build_quantizer();
    let grad_mapped = grad_quant.map_rgba(&grad_rgba, 256, 192);
    let grad_m = compute_quality_metrics(&grad_rgba, &grad_mapped, grad_quant.palette_rgb());

    // 4. Mid-recording scene change (cold global palette trained only on dark scene)
    let dark_scene = build_dark_mode_ui_scene(128, 96).0;
    let mut cold_acc = GifHistogramAccumulator::new();
    cold_acc.add_frame_sampled(&dark_scene, 1);
    let cold_quant = cold_acc.build_quantizer();
    let mut rebuilds_cold = 0_usize;
    let mut max_warm_drift = 0.0_f64;
    for phase in 0..4_u8 {
        let f = if phase < 2 {
            dark_scene.clone()
        } else {
            build_warm_scene_frame(128, 96, phase)
        };
        let mapped = cold_quant.map_rgba(&f, 128, 96);
        if mapped.mean_oklab_sq_error > GIF_PALETTE_DRIFT_OKLAB_THRESHOLD {
            rebuilds_cold += 1;
        }
        if phase >= 2 {
            max_warm_drift = max_warm_drift.max(mapped.mean_oklab_sq_error);
        }
    }

    // 4b. Normal 2-pass accumulator trained across both scenes -> 0 rebuilds
    let mut two_pass_acc = GifHistogramAccumulator::new();
    two_pass_acc.add_frame_sampled(&dark_scene, 1);
    two_pass_acc.add_frame_sampled(&build_warm_scene_frame(128, 96, 2), 1);
    two_pass_acc.add_frame_sampled(&build_warm_scene_frame(128, 96, 3), 1);
    let two_pass_quant = two_pass_acc.build_quantizer();
    let mut rebuilds_two_pass = 0_usize;
    for phase in 0..4_u8 {
        let f = if phase < 2 {
            dark_scene.clone()
        } else {
            build_warm_scene_frame(128, 96, phase)
        };
        let mapped = two_pass_quant.map_rgba(&f, 128, 96);
        if mapped.mean_oklab_sq_error > GIF_PALETTE_DRIFT_OKLAB_THRESHOLD {
            rebuilds_two_pass += 1;
        }
    }

    // 5. Delta-threshold audit: ±1 noise vs ±2 vs ±3 border change
    let base_delta_frame = vec![40_u8; 64 * 64 * 4];
    let mut noise_pm1 = base_delta_frame.clone();
    for (i, px) in noise_pm1.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let d: i16 = if i % 2 == 0 { 1 } else { -1 };
        px[0] = (i16::from(px[0]) + d) as u8;
        px[1] = (i16::from(px[1]) - d) as u8;
        px[2] = (i16::from(px[2]) + d) as u8;
    }
    let mut border_pm3 = base_delta_frame.clone();
    for x in 10..20 {
        let off = (15 * 64 + x) * 4;
        border_pm3[off] = 43;
    }
    let pm1_patch =
        crate::recording::compute_gif_delta_patch(&base_delta_frame, &noise_pm1, 64, 64, 2);
    let pm3_patch =
        crate::recording::compute_gif_delta_patch(&base_delta_frame, &border_pm3, 64, 64, 2);

    // 6. Sub-threshold audit: check 6-bit LUT collision between two distinct locked dark grays
    let gray_a = [0x1E_u8, 0x1F, 0x20];
    let gray_b = [0x1F_u8, 0x1F, 0x23]; // same 6-bit bucket (7, 7, 8)
    let bucket_same =
        lut_index(gray_a[0], gray_a[1], gray_a[2]) == lut_index(gray_b[0], gray_b[1], gray_b[2]);
    let pair_delta_e = f64::from(oklab_sq_dist(
        srgb_to_oklab(gray_a[0], gray_a[1], gray_a[2]),
        srgb_to_oklab(gray_b[0], gray_b[1], gray_b[2]),
    ))
    .sqrt();

    // Check subtle dark border 1-step & 2-step Oklab ΔE
    let border_de = f64::from(oklab_sq_dist(
        srgb_to_oklab(0x28, 0x2A, 0x2C),
        srgb_to_oklab(0x2F, 0x31, 0x34),
    ))
    .sqrt();
    let subtle_de = f64::from(oklab_sq_dist(
        srgb_to_oklab(0x1E, 0x1F, 0x20),
        srgb_to_oklab(0x23, 0x24, 0x26),
    ))
    .sqrt();

    eprintln!(
        "=== GIF QUALITY METRICS ===\n\
         dark_mode_ui: mean_dE={:.6} p95_dE={:.6} max_dE={:.6} psnr={:.2}dB rep_mse={:.8} colors={} exact={:.4} gray_exact={:.4} mean_cast={:.6} max_cast={:.6} max_gb_delta={:.3}\n\
         crisp_text:   mean_dE={:.6} p95_dE={:.6} max_dE={:.6} psnr={:.2}dB rep_mse={:.8} colors={} exact={:.4} text_noise_px={}/{}\n\
         smooth_grad:  mean_dE={:.6} p95_dE={:.6} max_dE={:.6} psnr={:.2}dB rep_mse={:.8} colors={} exact={:.4}\n\
         scene_change: rebuilds_cold={} max_warm_mse={:.6} rebuilds_2pass={}\n\
         delta_patch:  pm1_emitted={} pm3_emitted={}\n\
         audit:        lock_dedup_dE={:.6} exact_ui_dE={:.6} drift_rms_dE={:.6} lut_bucket_same={} pair_dE={:.6} subtle_1E_23_dE={:.6} border_28_2F_dE={:.6}",
        dark_m.mean_delta_e,
        dark_m.p95_delta_e,
        dark_m.max_delta_e,
        dark_m.psnr_db,
        dark_m.reported_mean_sq_err,
        dark_m.unique_palette_colors,
        dark_m.undithered_exact_ratio,
        dark_exact_ratio,
        mean_chroma_cast,
        max_chroma_cast,
        max_green_bias_delta,
        text_m.mean_delta_e,
        text_m.p95_delta_e,
        text_m.max_delta_e,
        text_m.psnr_db,
        text_m.reported_mean_sq_err,
        text_m.unique_palette_colors,
        text_m.undithered_exact_ratio,
        text_dither_noise_count,
        text_checks.len(),
        grad_m.mean_delta_e,
        grad_m.p95_delta_e,
        grad_m.max_delta_e,
        grad_m.psnr_db,
        grad_m.reported_mean_sq_err,
        grad_m.unique_palette_colors,
        grad_m.undithered_exact_ratio,
        rebuilds_cold,
        max_warm_drift,
        rebuilds_two_pass,
        pm1_patch.is_some(),
        pm3_patch.is_some(),
        f64::from(LOCK_DEDUP_OKLAB_SQ).sqrt(),
        f64::from(EXACT_UI_OKLAB_SQ).sqrt(),
        GIF_PALETTE_DRIFT_OKLAB_THRESHOLD.sqrt(),
        bucket_same,
        pair_delta_e,
        subtle_de,
        border_de,
    );

    // Strict perceptual quality & parity floor assertions (calibrated to
    // lock in baseline quality with zero regressions).
    assert!(
        dark_m.mean_delta_e <= 0.002,
        "dark_mode_ui mean ΔE_ok regressed: {}",
        dark_m.mean_delta_e
    );
    assert!(
        dark_m.p95_delta_e <= 0.015,
        "dark_mode_ui p95 ΔE_ok regressed: {}",
        dark_m.p95_delta_e
    );
    assert!(
        dark_m.psnr_db >= 42.0,
        "dark_mode_ui PSNR regressed: {:.2}dB",
        dark_m.psnr_db
    );
    assert!(
        (dark_exact_ratio - 1.0).abs() < 1e-12,
        "dark_mode_ui neutral grays/borders must stay exact, got {dark_exact_ratio:.4}"
    );
    assert!(
        max_chroma_cast <= 1e-6 && max_green_bias_delta <= 1e-6,
        "dark_mode_ui chroma/green cast regressed: max_cast={max_chroma_cast} max_gb_delta={max_green_bias_delta}"
    );

    assert!(
        text_m.mean_delta_e <= 0.004,
        "crisp_text mean ΔE_ok regressed: {}",
        text_m.mean_delta_e
    );
    assert!(
        text_m.p95_delta_e <= 0.018,
        "crisp_text p95 ΔE_ok regressed: {}",
        text_m.p95_delta_e
    );
    assert!(
        text_m.max_delta_e <= 0.035,
        "crisp_text max ΔE_ok regressed: {}",
        text_m.max_delta_e
    );
    assert!(
        text_m.psnr_db >= 39.0,
        "crisp_text PSNR regressed: {:.2}dB",
        text_m.psnr_db
    );
    assert_eq!(
        text_dither_noise_count, 0,
        "crisp text and flat backgrounds must have zero dither noise"
    );

    assert!(
        grad_m.mean_delta_e <= 0.011,
        "smooth_grad mean ΔE_ok regressed: {}",
        grad_m.mean_delta_e
    );
    assert!(
        grad_m.p95_delta_e <= 0.020,
        "smooth_grad p95 ΔE_ok regressed: {}",
        grad_m.p95_delta_e
    );
    assert!(
        grad_m.max_delta_e <= 0.040,
        "smooth_grad max ΔE_ok regressed: {}",
        grad_m.max_delta_e
    );
    assert!(
        grad_m.psnr_db >= 36.5,
        "smooth_grad PSNR regressed: {:.2}dB",
        grad_m.psnr_db
    );
    assert_eq!(
        grad_m.unique_palette_colors, 255,
        "smooth gradient should utilize full 255-color palette"
    );

    assert_eq!(
        rebuilds_cold, 2,
        "cold palette must trigger local rebuild on both warm frames"
    );
    assert!(
        max_warm_drift > GIF_PALETTE_DRIFT_OKLAB_THRESHOLD * 10.0,
        "scene change drift MSE unexpectedly low: {max_warm_drift}"
    );
    assert_eq!(
        rebuilds_two_pass, 0,
        "2-pass palette must not rebuild on known scenes"
    );
    assert!(
        pm1_patch.is_none(),
        "±1 noise must be suppressed at threshold 2"
    );
    assert!(
        pm3_patch.is_some(),
        "±3 border change must emit a delta patch"
    );
}

#[test]
fn oklab_thresholds_preserve_exact_values_and_ordering() {
    assert!((LOCK_DEDUP_OKLAB_SQ - 0.00015_f32).abs() < 1e-8);
    assert!((EXACT_UI_OKLAB_SQ - 0.00048_f32).abs() < 1e-8);
    assert!((GIF_PALETTE_DRIFT_OKLAB_THRESHOLD - 0.009_f64).abs() < 1e-10);
    // Ordering invariants are enforced at compile time via `const _: ()`.
    assert!((LOCK_DEDUP_DELTA_E_OK - 0.012_247_449_f32).abs() < 1e-9);
    assert!((EXACT_UI_DELTA_E_OK - 0.021_908_903_f32).abs() < 1e-9);
    assert!((GIF_PALETTE_DRIFT_DELTA_E_OK - 0.094_868_329_805_051_37_f64).abs() < 1e-15);
}
