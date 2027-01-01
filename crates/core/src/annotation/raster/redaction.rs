//! Spotlight dimming, separable 3-pass Gaussian box blur, and pixel mosaic
//! redaction rasterizers.

use super::super::model::AnnotationShape;
use crate::coords::LogicalPoint;
use crate::image::RgbaImageData;

/// Dims all pixels outside the union of every [`AnnotationShape::Spotlight`]
/// rectangle in `annotations`.
pub(super) fn apply_spotlight_cutouts(
    image: &mut RgbaImageData,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    let mut cutouts: Vec<(i32, i32, i32, i32)> = Vec::new();
    let mut dim_opacity = 0.55_f64;
    for shape in annotations {
        if let AnnotationShape::Spotlight {
            rect,
            dim_opacity: d,
        } = shape
        {
            let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
            let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
            let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
            let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
            cutouts.push((x1.min(x2), y1.min(y2), x1.max(x2), y1.max(y2)));
            dim_opacity = (*d).clamp(0.15, 0.85);
        }
    }
    if cutouts.is_empty() {
        return;
    }

    let expected_len = (image.size.width as usize)
        .saturating_mul(image.size.height as usize)
        .saturating_mul(4);
    if image.rgba.len() < expected_len {
        return;
    }

    let keep = 1.0 - dim_opacity;
    let dim_lut: [u8; 256] = std::array::from_fn(|v| (f64::from(v as u8) * keep).round() as u8);
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let w_usize = image.size.width as usize;
    let mut row_spans: Vec<(usize, usize)> = Vec::with_capacity(cutouts.len());

    for y in 0..h {
        row_spans.clear();
        for &(x1, y1, x2, y2) in &cutouts {
            if y >= y1 && y < y2 {
                let cx1 = x1.clamp(0, w) as usize;
                let cx2 = x2.clamp(0, w) as usize;
                if cx1 < cx2 {
                    row_spans.push((cx1, cx2));
                }
            }
        }
        let row_base = (y as usize) * w_usize * 4;
        let row = &mut image.rgba[row_base..row_base + w_usize * 4];
        if row_spans.is_empty() {
            for px in row.as_chunks_mut::<4>().0 {
                px[0] = dim_lut[usize::from(px[0])];
                px[1] = dim_lut[usize::from(px[1])];
                px[2] = dim_lut[usize::from(px[2])];
            }
            continue;
        }
        if row_spans.len() > 1 {
            row_spans.sort_unstable_by_key(|&(s, _)| s);
        }
        let mut cur_x = 0_usize;
        for &(sx1, sx2) in &row_spans {
            if cur_x < sx1 {
                for px in row[cur_x * 4..sx1 * 4].as_chunks_mut::<4>().0 {
                    px[0] = dim_lut[usize::from(px[0])];
                    px[1] = dim_lut[usize::from(px[1])];
                    px[2] = dim_lut[usize::from(px[2])];
                }
            }
            cur_x = cur_x.max(sx2);
        }
        if cur_x < w_usize {
            for px in row[cur_x * 4..w_usize * 4].as_chunks_mut::<4>().0 {
                px[0] = dim_lut[usize::from(px[0])];
                px[1] = dim_lut[usize::from(px[1])];
                px[2] = dim_lut[usize::from(px[2])];
            }
        }
    }
}

pub(super) fn apply_blur_rect(
    image: &mut RgbaImageData,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    blur_k: i32,
) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    let cx1 = x1.clamp(0, img_w);
    let cy1 = y1.clamp(0, img_h);
    let cx2 = x2.clamp(0, img_w);
    let cy2 = y2.clamp(0, img_h);
    if cx2 <= cx1 || cy2 <= cy1 {
        return;
    }

    // Three H+V box passes spread up to `3 * blur_k` pixels, so pad the ROI by
    // that much; otherwise edge-clamping tints the blurred rectangle borders.
    let pad = blur_k * 3 + 2;
    let rx1 = (cx1 - pad).clamp(0, img_w);
    let ry1 = (cy1 - pad).clamp(0, img_h);
    let rx2 = (cx2 + pad).clamp(0, img_w);
    let ry2 = (cy2 + pad).clamp(0, img_h);
    let roi_w = (rx2 - rx1) as usize;
    let roi_h = (ry2 - ry1) as usize;
    let stride = image.size.width as usize * 4;

    let mut blurred = vec![0u8; roi_w * roi_h * 4];
    for y in 0..roi_h {
        let src_start = ((ry1 as usize) + y) * stride + (rx1 as usize) * 4;
        let dst_start = y * roi_w * 4;
        if let (Some(src), Some(dst)) = (
            image.rgba.get(src_start..src_start + roi_w * 4),
            blurred.get_mut(dst_start..dst_start + roi_w * 4),
        ) {
            dst.copy_from_slice(src);
        }
    }

    let mut temp = vec![0u8; blurred.len()];
    // 3-pass separable box blur closely approximates a true Gaussian kernel.
    for _ in 0..3 {
        box_blur_horizontal(&blurred, &mut temp, roi_w, roi_h, blur_k as usize);
        box_blur_vertical(&temp, &mut blurred, roi_w, roi_h, blur_k as usize);
    }

    for y in cy1..cy2 {
        let ry = (y - ry1) as usize;
        let dst_row = (y as usize) * stride;
        let src_row = ry * roi_w * 4;
        for x in cx1..cx2 {
            let rx = (x - rx1) as usize;
            let src_idx = src_row + rx * 4;
            let dst_idx = dst_row + (x as usize) * 4;
            if let (Some(src), Some(dst)) = (
                blurred.get(src_idx..src_idx + 4),
                image.rgba.get_mut(dst_idx..dst_idx + 4),
            ) {
                dst.copy_from_slice(src);
            }
        }
    }
}

pub(super) fn apply_mosaic_brush(
    image: &mut RgbaImageData,
    points: &[(f64, f64)],
    block_size: i32,
    radius: f64,
) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    if img_w <= 0 || img_h <= 0 || points.is_empty() || block_size <= 0 {
        return;
    }

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    let cell_x1 = (((min_x - radius).floor() as i32).max(0) / block_size) * block_size;
    let cell_y1 = (((min_y - radius).floor() as i32).max(0) / block_size) * block_size;
    let cell_x2 = ((max_x + radius).ceil() as i32).min(img_w);
    let cell_y2 = ((max_y + radius).ceil() as i32).min(img_h);
    if cell_x2 <= cell_x1 || cell_y2 <= cell_y1 {
        return;
    }

    let half_block = f64::from(block_size) * 0.5;
    let hit_r = radius + half_block * 0.5;
    let hit_r_sq = hit_r * hit_r;
    let cols = ((cell_x2 - cell_x1 + block_size - 1) / block_size) as usize;
    let rows = ((cell_y2 - cell_y1 + block_size - 1) / block_size) as usize;
    let mut touched = vec![false; cols * rows];

    if points.len() == 1 {
        let (ax, ay) = points[0];
        let gx1 = (((ax - hit_r).floor() as i32 - cell_x1).max(0) / block_size) as usize;
        let gy1 = (((ay - hit_r).floor() as i32 - cell_y1).max(0) / block_size) as usize;
        let gx2 = (((ax + hit_r).ceil() as i32 - cell_x1 + block_size - 1).max(0) / block_size)
            .min(cols as i32) as usize;
        let gy2 = (((ay + hit_r).ceil() as i32 - cell_y1 + block_size - 1).max(0) / block_size)
            .min(rows as i32) as usize;
        for gy in gy1..gy2 {
            let cy = f64::from(cell_y1 + (gy as i32) * block_size) + half_block;
            let dy = cy - ay;
            for gx in gx1..gx2 {
                let cx = f64::from(cell_x1 + (gx as i32) * block_size) + half_block;
                let dx = cx - ax;
                if dx * dx + dy * dy <= hit_r_sq {
                    touched[gy * cols + gx] = true;
                }
            }
        }
    } else {
        for seg in points.windows(2) {
            let (ax, ay) = seg[0];
            let (bx, by) = seg[1];
            let gx1 =
                (((ax.min(bx) - hit_r).floor() as i32 - cell_x1).max(0) / block_size) as usize;
            let gy1 =
                (((ay.min(by) - hit_r).floor() as i32 - cell_y1).max(0) / block_size) as usize;
            let gx2 = (((ax.max(bx) + hit_r).ceil() as i32 - cell_x1 + block_size - 1).max(0)
                / block_size)
                .min(cols as i32) as usize;
            let gy2 = (((ay.max(by) + hit_r).ceil() as i32 - cell_y1 + block_size - 1).max(0)
                / block_size)
                .min(rows as i32) as usize;
            let seg_dx = bx - ax;
            let seg_dy = by - ay;
            let len_sq = seg_dx * seg_dx + seg_dy * seg_dy;
            let inv_len_sq = if len_sq > 1e-6 { 1.0 / len_sq } else { 0.0 };
            for gy in gy1..gy2 {
                let cy = f64::from(cell_y1 + (gy as i32) * block_size) + half_block;
                let ap_y = cy - ay;
                for gx in gx1..gx2 {
                    if touched[gy * cols + gx] {
                        continue;
                    }
                    let cx = f64::from(cell_x1 + (gx as i32) * block_size) + half_block;
                    let ap_x = cx - ax;
                    let t = if inv_len_sq > 0.0 {
                        ((ap_x * seg_dx + ap_y * seg_dy) * inv_len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let dx = cx - (ax + t * seg_dx);
                    let dy = cy - (ay + t * seg_dy);
                    if dx * dx + dy * dy <= hit_r_sq {
                        touched[gy * cols + gx] = true;
                    }
                }
            }
        }
    }

    for gy in 0..rows {
        let by = cell_y1 + (gy as i32) * block_size;
        for gx in 0..cols {
            if touched[gy * cols + gx] {
                let bx = cell_x1 + (gx as i32) * block_size;
                apply_mosaic(image, bx, by, bx + block_size, by + block_size, block_size);
            }
        }
    }
}

pub(super) fn apply_blur_brush(
    image: &mut RgbaImageData,
    points: &[(f64, f64)],
    radius: f64,
    scale_factor: f64,
) {
    let img_w = image.size.width as i32;
    let img_h = image.size.height as i32;
    if img_w <= 0 || img_h <= 0 || points.is_empty() || !radius.is_finite() || radius <= 0.0 {
        return;
    }

    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor.max(1.0)
    } else {
        1.0
    };
    let min_k = (6.0 * scale).round() as i32;
    let max_k = (26.0 * scale).round() as i32;
    let blur_k = ((radius * 0.55).round() as i32).clamp(min_k.max(1), max_k.max(1));
    // Three H+V box passes spread up to `3 * blur_k` pixels beyond the brush
    // radius; pad the ROI accordingly to avoid edge-clamping tint/clipping.
    let pad = (radius.ceil() as i32)
        .saturating_add(blur_k.saturating_mul(3))
        .saturating_add(2);

    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for &(px, py) in points {
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }

    let rx1 = (min_x.floor() as i32).saturating_sub(pad).clamp(0, img_w);
    let ry1 = (min_y.floor() as i32).saturating_sub(pad).clamp(0, img_h);
    let rx2 = (max_x.ceil() as i32).saturating_add(pad).clamp(0, img_w);
    let ry2 = (max_y.ceil() as i32).saturating_add(pad).clamp(0, img_h);
    if rx2 <= rx1 || ry2 <= ry1 {
        return;
    }

    let roi_w = (rx2 - rx1) as usize;
    let roi_h = (ry2 - ry1) as usize;
    let stride = image.size.width as usize * 4;

    // Extract ROI directly into the working blur buffer and run 3-pass separable
    // box blur (true Gaussian approximation) for clean WeChat/Feishu-style blur.
    let mut blurred = vec![0u8; roi_w * roi_h * 4];
    for y in 0..roi_h {
        let src_start = ((ry1 as usize) + y) * stride + (rx1 as usize) * 4;
        let dst_start = y * roi_w * 4;
        if let (Some(src), Some(dst)) = (
            image.rgba.get(src_start..src_start + roi_w * 4),
            blurred.get_mut(dst_start..dst_start + roi_w * 4),
        ) {
            dst.copy_from_slice(src);
        }
    }

    let mut temp = vec![0u8; blurred.len()];
    for _ in 0..3 {
        box_blur_horizontal(&blurred, &mut temp, roi_w, roi_h, blur_k as usize);
        box_blur_vertical(&temp, &mut blurred, roi_w, roi_h, blur_k as usize);
    }

    // Build a squared-distance field over the ROI by rasterizing only each
    // segment's padded AABB. This reduces complexity from O(roi_w * roi_h * N)
    // to O(N * seg_len * radius), eliminating multi-frame stalls on long Retina
    // diagonal strokes while producing identical smoothstep feathering.
    let r_sq = (radius * radius) as f32;
    let r_pad = (radius.ceil() as i32).saturating_add(1);
    let dist_sq_field = rasterize_polyline_dist_sq_field(points, rx1, ry1, rx2, ry2, r_pad);

    // Tight, crisp feathered edge (inner 78% fully blurred, outer 22% smoothstep).
    let inner_r = radius * 0.78;
    let inner_r_sq = (inner_r * inner_r) as f32;
    let feather = (radius - inner_r).max(1.0);
    for y in 0..roi_h {
        let row_off = y * roi_w;
        for x in 0..roi_w {
            let d_sq = dist_sq_field[row_off + x];
            if d_sq >= r_sq {
                continue;
            }
            let roi_idx = (row_off + x) * 4;
            let img_idx = ((ry1 as usize) + y) * stride + ((rx1 as usize) + x) * 4;
            let (Some(blur_px), Some(dst_px)) = (
                blurred.get(roi_idx..roi_idx + 4),
                image.rgba.get_mut(img_idx..img_idx + 4),
            ) else {
                continue;
            };
            if d_sq <= inner_r_sq {
                dst_px.copy_from_slice(blur_px);
                continue;
            }
            let dist = f64::from(d_sq).sqrt();
            let alpha = if feather.is_finite() && feather > 0.0 {
                let u = ((radius - dist) / feather).clamp(0.0, 1.0);
                if u.is_finite() {
                    // Smoothstep falloff for soft finger-smudge edges.
                    u * u * (3.0 - 2.0 * u)
                } else {
                    0.0
                }
            } else {
                0.0
            };

            for c in 0..4 {
                let orig = f64::from(dst_px[c]);
                let blur = f64::from(blur_px[c]);
                dst_px[c] = (orig + (blur - orig) * alpha).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
}

/// Rasterizes the minimum squared Euclidean distance to `points` across
/// `[rx1..rx2) × [ry1..ry2)` by visiting only each segment's `r_pad`-expanded
/// AABB (`O(N * seg_len * radius)` instead of `O(roi_w * roi_h * N)`).
pub(super) fn rasterize_polyline_dist_sq_field(
    points: &[(f64, f64)],
    rx1: i32,
    ry1: i32,
    rx2: i32,
    ry2: i32,
    r_pad: i32,
) -> Vec<f32> {
    let roi_w = (rx2 - rx1) as usize;
    let roi_h = (ry2 - ry1) as usize;
    let mut dist_sq_field = vec![f32::INFINITY; roi_w * roi_h];

    if points.len() == 1 {
        let (ax, ay) = points[0];
        let sx1 = (ax.floor() as i32).saturating_sub(r_pad).max(rx1);
        let sy1 = (ay.floor() as i32).saturating_sub(r_pad).max(ry1);
        let sx2 = (ax.ceil() as i32).saturating_add(r_pad).min(rx2);
        let sy2 = (ay.ceil() as i32).saturating_add(r_pad).min(ry2);
        for y in sy1..sy2 {
            let py = f64::from(y) + 0.5;
            let dy = py - ay;
            let row_off = ((y - ry1) as usize) * roi_w;
            for x in sx1..sx2 {
                let px = f64::from(x) + 0.5;
                let dx = px - ax;
                let d_sq = (dx * dx + dy * dy) as f32;
                let slot = &mut dist_sq_field[row_off + ((x - rx1) as usize)];
                if d_sq < *slot {
                    *slot = d_sq;
                }
            }
        }
    } else {
        for seg in points.windows(2) {
            let (ax, ay) = seg[0];
            let (bx, by) = seg[1];
            let sx1 = (ax.min(bx).floor() as i32).saturating_sub(r_pad).max(rx1);
            let sy1 = (ay.min(by).floor() as i32).saturating_sub(r_pad).max(ry1);
            let sx2 = (ax.max(bx).ceil() as i32).saturating_add(r_pad).min(rx2);
            let sy2 = (ay.max(by).ceil() as i32).saturating_add(r_pad).min(ry2);
            if sx2 <= sx1 || sy2 <= sy1 {
                continue;
            }
            let seg_dx = bx - ax;
            let seg_dy = by - ay;
            let seg_len_sq = seg_dx * seg_dx + seg_dy * seg_dy;
            let inv_len_sq = if seg_len_sq > 1e-6 {
                1.0 / seg_len_sq
            } else {
                0.0
            };
            for y in sy1..sy2 {
                let py = f64::from(y) + 0.5;
                let row_off = ((y - ry1) as usize) * roi_w;
                let ap_y = py - ay;
                for x in sx1..sx2 {
                    let px = f64::from(x) + 0.5;
                    let ap_x = px - ax;
                    let t = if inv_len_sq > 0.0 {
                        ((ap_x * seg_dx + ap_y * seg_dy) * inv_len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let proj_x = ax + t * seg_dx;
                    let proj_y = ay + t * seg_dy;
                    let dx = px - proj_x;
                    let dy = py - proj_y;
                    let d_sq = (dx * dx + dy * dy) as f32;
                    let slot = &mut dist_sq_field[row_off + ((x - rx1) as usize)];
                    if d_sq < *slot {
                        *slot = d_sq;
                    }
                }
            }
        }
    }
    dist_sq_field
}

/// Fixed-point reciprocal for dividing by `win` (`u32`, `win >= 2`) in `box_blur_*`:
/// `((sum as u64 * inv as u64 + (1_u64 << 31)) >> 32)` equals
/// `(sum + win / 2) / win` for all `sum <= 255 * win` whenever
/// `510 * win^2 < 2^32` (i.e., `win <= 2_901`, `k <= 1_450`; the first actual
/// mismatch occurs at `win = 2_953`, `k = 1_476`, `sum = 745_632`: got `253` vs `252`).
#[inline]
pub(super) const fn box_blur_inv(win: u32) -> u32 {
    ((1_u64 << 32) / win as u64) as u32 + 1
}

#[inline]
pub(super) const fn div_win_fast(sum: u32, inv: u32) -> u8 {
    ((sum as u64 * inv as u64 + (1_u64 << 31)) >> 32) as u8
}

fn box_blur_horizontal(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let k = radius.min(w.saturating_sub(1));
    if k == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let win = (2 * k + 1) as u32;
    let inv = box_blur_inv(win);
    let left_end = k.min(w);
    let right_start = w.saturating_sub(k + 1).max(left_end);

    for y in 0..h {
        let row = y * w * 4;
        let mut sums = [0u32; 4];
        for i in -(k as isize)..=(k as isize) {
            let sx = i.clamp(0, (w - 1) as isize) as usize;
            let idx = row + sx * 4;
            for c in 0..4 {
                sums[c] += u32::from(src[idx + c]);
            }
        }
        // Left edge (clamped remove_x = 0).
        for x in 0..left_end {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let remove_x = (x as isize - k as isize).max(0) as usize;
            let add_x = (x + k + 1).min(w - 1);
            let r_idx = row + remove_x * 4;
            let a_idx = row + add_x * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
        // Interior (zero bounds clamping).
        for x in left_end..right_start {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let r_idx = row + (x - k) * 4;
            let a_idx = row + (x + k + 1) * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
        // Right edge (clamped add_x = w - 1).
        for x in right_start..w {
            let out_idx = row + x * 4;
            for c in 0..4 {
                dst[out_idx + c] = div_win_fast(sums[c], inv);
            }
            let remove_x = (x as isize - k as isize).clamp(0, (w - 1) as isize) as usize;
            let add_x = (x + k + 1).min(w - 1);
            let r_idx = row + remove_x * 4;
            let a_idx = row + add_x * 4;
            for c in 0..4 {
                sums[c] = sums[c] + u32::from(src[a_idx + c]) - u32::from(src[r_idx + c]);
            }
        }
    }
}

fn box_blur_vertical(src: &[u8], dst: &mut [u8], w: usize, h: usize, radius: usize) {
    let k = radius.min(h.saturating_sub(1));
    if k == 0 {
        dst.copy_from_slice(src);
        return;
    }
    let win = (2 * k + 1) as u32;
    let inv = box_blur_inv(win);
    let row_bytes = w * 4;

    // Row-major traversal with a 1-row accumulator keeps all reads and writes
    // sequential in L1 cache instead of striding by `w * 4` per pixel.
    let mut sums = vec![0u32; row_bytes];
    for i in -(k as isize)..=(k as isize) {
        let sy = i.clamp(0, (h - 1) as isize) as usize;
        let src_row = &src[sy * row_bytes..(sy + 1) * row_bytes];
        for (sum, &px) in sums.iter_mut().zip(src_row.iter()) {
            *sum += u32::from(px);
        }
    }

    for y in 0..h {
        let dst_row = &mut dst[y * row_bytes..(y + 1) * row_bytes];
        for (out, &sum) in dst_row.iter_mut().zip(sums.iter()) {
            *out = div_win_fast(sum, inv);
        }
        let remove_y = (y as isize - k as isize).clamp(0, (h - 1) as isize) as usize;
        let add_y = (y + k + 1).min(h - 1);
        let rem_row = &src[remove_y * row_bytes..(remove_y + 1) * row_bytes];
        let add_row = &src[add_y * row_bytes..(add_y + 1) * row_bytes];
        for ((sum, &add), &rem) in sums.iter_mut().zip(add_row.iter()).zip(rem_row.iter()) {
            *sum = *sum + u32::from(add) - u32::from(rem);
        }
    }
}

pub(super) fn apply_mosaic(
    image: &mut RgbaImageData,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    block_size: i32,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = x1.clamp(0, w);
    let min_y = y1.clamp(0, h);
    let max_x = x2.clamp(0, w);
    let max_y = y2.clamp(0, h);
    if max_x <= min_x || max_y <= min_y {
        return;
    }

    let stride = image.size.width as usize * 4;
    let mut by = min_y;
    while by < max_y {
        let cell_y_end = (by + block_size).min(max_y);
        let mut bx = min_x;
        while bx < max_x {
            let cell_x_end = (bx + block_size).min(max_x);
            let mut sum_r: u64 = 0;
            let mut sum_g: u64 = 0;
            let mut sum_b: u64 = 0;
            let mut sum_a: u64 = 0;
            let mut count: u64 = 0;

            for y in by..cell_y_end {
                let row_off = (y as usize) * stride;
                for x in bx..cell_x_end {
                    let idx = row_off + (x as usize) * 4;
                    if let Some(px) = image.rgba.get(idx..idx + 4) {
                        sum_r += u64::from(px[0]);
                        sum_g += u64::from(px[1]);
                        sum_b += u64::from(px[2]);
                        sum_a += u64::from(px[3]);
                        count += 1;
                    }
                }
            }

            if let Some(nz_count) = std::num::NonZeroU64::new(count) {
                let avg = [
                    (sum_r / nz_count) as u8,
                    (sum_g / nz_count) as u8,
                    (sum_b / nz_count) as u8,
                    (sum_a / nz_count) as u8,
                ];
                for y in by..cell_y_end {
                    let row_off = (y as usize) * stride;
                    for x in bx..cell_x_end {
                        let idx = row_off + (x as usize) * 4;
                        if let Some(px) = image.rgba.get_mut(idx..idx + 4) {
                            px.copy_from_slice(&avg);
                        }
                    }
                }
            }

            bx += block_size;
        }
        by += block_size;
    }
}
