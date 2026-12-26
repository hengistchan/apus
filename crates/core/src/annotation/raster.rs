//! Pure Rust physical-pixel RGBA8/BGRA8 compositing and blur/mosaic rasterizers.

use super::model::{
    AnnotationShape, ShapeFillMode, arrow_head_wings, contrasting_ink, normalize_logical_rect,
};
use crate::coords::LogicalPoint;
use crate::image::{RgbaColor, RgbaImageData};

/// Converts a logical blur radius into physical pixels, scaling the 1x cap with DPI.
#[must_use]
pub fn physical_blur_radius(logical_radius: u32, scale_factor: f64) -> i32 {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor.max(1.0)
    } else {
        1.0
    };
    let min_radius = (10.0 * scale).round() as i32;
    let max_radius = (28.0 * scale).round() as i32;
    ((f64::from(logical_radius) * scale).round() as i32).clamp(min_radius.max(1), max_radius.max(1))
}

/// Composites `annotations` onto a cropped physical-pixel [`RgbaImageData`] buffer.
///
/// `selection_origin` is the display-local logical top-left of the cropped
/// selection, and `scale_factor` is the originating display's backing scale.
pub fn composite_annotations(
    image: &mut RgbaImageData,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    if annotations.is_empty() || !scale_factor.is_finite() || scale_factor <= 0.0 {
        return;
    }

    let mut spotlight_applied = false;
    for shape in annotations {
        match shape {
            AnnotationShape::Spotlight { .. } => {
                if !spotlight_applied {
                    spotlight_applied = true;
                    apply_spotlight_cutouts(image, selection_origin, scale_factor, annotations);
                }
            }
            AnnotationShape::Mosaic { rect, block_size } => {
                let rect = normalize_logical_rect(*rect);
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                apply_mosaic(image, x1, y1, x2, y2, phys_block);
            }
            AnnotationShape::MosaicBrush {
                points,
                block_size,
                radius,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                let phys_radius = (*radius * scale_factor).max(4.0);
                apply_mosaic_brush(image, &phys_pts, phys_block, phys_radius);
            }
            AnnotationShape::BlurRect { rect, blur_radius } => {
                let rect = normalize_logical_rect(*rect);
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let phys_blur = physical_blur_radius(*blur_radius, scale_factor);
                apply_blur_rect(image, x1, y1, x2, y2, phys_blur);
            }
            AnnotationShape::BlurBrush { points, radius } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let phys_radius = (*radius * scale_factor).max(4.0);
                apply_blur_brush(image, &phys_pts, phys_radius, scale_factor);
            }
            AnnotationShape::Rectangle {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                let rect = normalize_logical_rect(*rect);
                let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
                let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
                let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
                let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;
                let thickness = ((*stroke_width * scale_factor).round() as i32).max(1);
                if *fill_mode != ShapeFillMode::None {
                    let fill_col =
                        RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());
                    fill_rect(image, x1, y1, x2, y2, fill_col);
                }
                if *fill_mode != ShapeFillMode::Solid {
                    draw_rect_outline(image, x1, y1, x2, y2, thickness, *color);
                }
            }
            AnnotationShape::Ellipse {
                rect,
                color,
                stroke_width,
                fill_mode,
            } => {
                let rect = normalize_logical_rect(*rect);
                let cx = (rect.x + rect.width * 0.5 - selection_origin.x) * scale_factor;
                let cy = (rect.y + rect.height * 0.5 - selection_origin.y) * scale_factor;
                let rx = rect.width * 0.5 * scale_factor;
                let ry = rect.height * 0.5 * scale_factor;
                let thickness = (*stroke_width * scale_factor).max(1.0);
                draw_ellipse(
                    image,
                    EllipseParams {
                        cx,
                        cy,
                        rx,
                        ry,
                        thickness,
                        color: *color,
                        fill_mode: *fill_mode,
                    },
                );
            }
            AnnotationShape::Line {
                start,
                end,
                color,
                stroke_width,
            } => {
                let sx = (start.x - selection_origin.x) * scale_factor;
                let sy = (start.y - selection_origin.y) * scale_factor;
                let ex = (end.x - selection_origin.x) * scale_factor;
                let ey = (end.y - selection_origin.y) * scale_factor;
                let radius = (*stroke_width * scale_factor * 0.5).max(1.0);
                draw_thick_segment(image, sx, sy, ex, ey, radius, *color);
            }
            AnnotationShape::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                draw_arrow_phys(
                    image,
                    *start,
                    *end,
                    *color,
                    *stroke_width,
                    selection_origin,
                    scale_factor,
                );
            }
            AnnotationShape::Freehand {
                points,
                color,
                stroke_width,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let radius = (*stroke_width * scale_factor * 0.5).max(1.0);
                draw_polyline(image, &phys_pts, radius, *color);
            }
            AnnotationShape::Highlighter {
                points,
                color,
                stroke_width,
            } => {
                if points.is_empty() {
                    continue;
                }
                let phys_pts: Vec<(f64, f64)> = points
                    .iter()
                    .map(|p| {
                        (
                            (p.x - selection_origin.x) * scale_factor,
                            (p.y - selection_origin.y) * scale_factor,
                        )
                    })
                    .collect();
                let radius = (*stroke_width * scale_factor * 0.5).max(3.0);
                let hl_color = RgbaColor::new(color.r, color.g, color.b, 92);
                draw_polyline(image, &phys_pts, radius, hl_color);
            }
            AnnotationShape::Numbered {
                center,
                target,
                number,
                color,
                radius,
            } => {
                if let Some(tip) = *target {
                    let leader_width = (*radius * 0.24).clamp(2.5, 4.0);
                    draw_arrow_phys(
                        image,
                        *center,
                        tip,
                        *color,
                        leader_width,
                        selection_origin,
                        scale_factor,
                    );
                }
                let cx = (center.x - selection_origin.x) * scale_factor;
                let cy = (center.y - selection_origin.y) * scale_factor;
                let phys_r = (*radius * scale_factor).max(6.0);
                let halo_r = phys_r + (1.5 * scale_factor).max(1.0);
                draw_filled_circle(image, cx, cy, halo_r, RgbaColor::new(255, 255, 255, 235));
                draw_filled_circle(image, cx, cy, phys_r, *color);
                draw_vector_number(image, cx, cy, phys_r, *number, contrasting_ink(*color));
            }
            AnnotationShape::Text { .. } => {
                // Rasterized via `apus-platform::TextRasterizer` for native OS
                // typography (full Unicode, CJK, and Emoji support).
            }
        }
    }
}

/// Dims all pixels outside the union of every [`AnnotationShape::Spotlight`]
/// rectangle in `annotations`.
fn apply_spotlight_cutouts(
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
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    for y in 0..h {
        let row_base = (y as usize) * (w as usize) * 4;
        for x in 0..w {
            let inside_cutout = cutouts
                .iter()
                .any(|&(x1, y1, x2, y2)| x >= x1 && x < x2 && y >= y1 && y < y2);
            if !inside_cutout {
                let idx = row_base + (x as usize) * 4;
                image.rgba[idx] = (f64::from(image.rgba[idx]) * keep).round() as u8;
                image.rgba[idx + 1] = (f64::from(image.rgba[idx + 1]) * keep).round() as u8;
                image.rgba[idx + 2] = (f64::from(image.rgba[idx + 2]) * keep).round() as u8;
            }
        }
    }
}

fn apply_blur_rect(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, blur_k: i32) {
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

fn apply_mosaic_brush(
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

    let half_block = f64::from(block_size) * 0.5;
    let mut by = cell_y1;
    while by < cell_y2 {
        let mut bx = cell_x1;
        while bx < cell_x2 {
            let cx = f64::from(bx) + half_block;
            let cy = f64::from(by) + half_block;
            if min_distance_to_polyline(cx, cy, points) <= radius + half_block * 0.5 {
                apply_mosaic(image, bx, by, bx + block_size, by + block_size, block_size);
            }
            bx += block_size;
        }
        by += block_size;
    }
}

fn apply_blur_brush(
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
    let mut dist_sq_field = vec![f32::INFINITY; roi_w * roi_h];
    let r_sq = (radius * radius) as f32;
    let r_pad = (radius.ceil() as i32).saturating_add(1);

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

    // Tight, crisp feathered edge (inner 78% fully blurred, outer 22% smoothstep).
    let inner_r = radius * 0.78;
    let feather = (radius - inner_r).max(1.0);
    for y in 0..roi_h {
        let row_off = y * roi_w;
        for x in 0..roi_w {
            let d_sq = dist_sq_field[row_off + x];
            if d_sq >= r_sq {
                continue;
            }
            let dist = f64::from(d_sq).sqrt();
            let alpha = if dist <= inner_r {
                1.0
            } else if feather.is_finite() && feather > 0.0 {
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

            let roi_idx = (row_off + x) * 4;
            let img_idx = ((ry1 as usize) + y) * stride + ((rx1 as usize) + x) * 4;
            if let (Some(blur_px), Some(dst_px)) = (
                blurred.get(roi_idx..roi_idx + 4),
                image.rgba.get_mut(img_idx..img_idx + 4),
            ) {
                for c in 0..4 {
                    let orig = f64::from(dst_px[c]);
                    let blur = f64::from(blur_px[c]);
                    dst_px[c] = (orig + (blur - orig) * alpha).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
}

fn min_distance_to_polyline(px: f64, py: f64, points: &[(f64, f64)]) -> f64 {
    if points.len() == 1 {
        let (ax, ay) = points[0];
        return ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
    }
    let mut best_sq = f64::INFINITY;
    for seg in points.windows(2) {
        let (ax, ay) = seg[0];
        let (bx, by) = seg[1];
        // Fast per-segment AABB lower-bound pre-pruning skips distant segments
        // before performing dot-product projection and division.
        let min_x = ax.min(bx);
        let max_x = ax.max(bx);
        let min_y = ay.min(by);
        let max_y = ay.max(by);
        let box_dx = if px < min_x {
            min_x - px
        } else if px > max_x {
            px - max_x
        } else {
            0.0
        };
        let box_dy = if py < min_y {
            min_y - py
        } else if py > max_y {
            py - max_y
        } else {
            0.0
        };
        if box_dx * box_dx + box_dy * box_dy >= best_sq {
            continue;
        }

        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;
        let t = if len_sq > 1e-6 {
            (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let proj_x = ax + t * dx;
        let proj_y = ay + t * dy;
        let d_sq = (px - proj_x).powi(2) + (py - proj_y).powi(2);
        if d_sq < best_sq {
            best_sq = d_sq;
        }
    }
    best_sq.sqrt()
}

/// Fixed-point reciprocal for dividing by `win` (`u32`, `win >= 2`) in `box_blur_*`:
/// `((sum as u64 * inv as u64 + (1_u64 << 31)) >> 32)` equals
/// `(sum + win / 2) / win` for all `sum <= 255 * win` whenever
/// `510 * win^2 < 2^32` (i.e., `win <= 2_901`, `k <= 1_450`; the first actual
/// mismatch occurs at `win = 2_953`, `k = 1_476`, `sum = 745_632`: got `253` vs `252`).
#[inline]
const fn box_blur_inv(win: u32) -> u32 {
    ((1_u64 << 32) / win as u64) as u32 + 1
}

#[inline]
const fn div_win_fast(sum: u32, inv: u32) -> u8 {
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

fn apply_mosaic(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, block_size: i32) {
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

fn draw_rect_outline(
    image: &mut RgbaImageData,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    thickness: i32,
    color: RgbaColor,
) {
    let w = x2.saturating_sub(x1);
    let h = y2.saturating_sub(y1);
    if w <= 0 || h <= 0 || thickness <= 0 {
        return;
    }
    let tx = thickness.min(w);
    let ty = thickness.min(h);
    // Top edge
    fill_rect(image, x1, y1, x2, y1 + ty, color);
    // Bottom edge (skip when overlapping top edge)
    let bottom_y1 = (y2 - ty).max(y1 + ty);
    if bottom_y1 < y2 {
        fill_rect(image, x1, bottom_y1, x2, y2, color);
    }
    // Left and right edges strictly between top and bottom to avoid corner double-blending.
    let mid_y1 = y1 + ty;
    let mid_y2 = bottom_y1;
    if mid_y1 < mid_y2 {
        fill_rect(image, x1, mid_y1, x1 + tx, mid_y2, color);
        let right_x1 = (x2 - tx).max(x1 + tx);
        if right_x1 < x2 {
            fill_rect(image, right_x1, mid_y1, x2, mid_y2, color);
        }
    }
}

fn fill_rect(image: &mut RgbaImageData, x1: i32, y1: i32, x2: i32, y2: i32, color: RgbaColor) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = x1.clamp(0, w);
    let min_y = y1.clamp(0, h);
    let max_x = x2.clamp(0, w);
    let max_y = y2.clamp(0, h);
    for y in min_y..max_y {
        for x in min_x..max_x {
            blend_pixel(image, x, y, color);
        }
    }
}

fn draw_thick_segment(
    image: &mut RgbaImageData,
    x0: f64,
    y0: f64,
    x1: f64,
    y1: f64,
    radius: f64,
    color: RgbaColor,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = (x0.min(x1) - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = (x0.max(x1) + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = (y0.min(y1) - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = (y0.max(y1) + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    let dx = x1 - x0;
    let dy = y1 - y0;
    let len_sq = dx * dx + dy * dy;
    let r_sq = radius * radius;

    for y in min_y..max_y {
        for x in min_x..max_x {
            let px = f64::from(x) + 0.5;
            let py = f64::from(y) + 0.5;
            let t = if len_sq > 1e-6 {
                (((px - x0) * dx + (py - y0) * dy) / len_sq).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let cx = x0 + t * dx;
            let cy = y0 + t * dy;
            let dist_sq = (px - cx) * (px - cx) + (py - cy) * (py - cy);
            if dist_sq <= r_sq {
                blend_pixel(image, x, y, color);
            }
        }
    }
}

fn fill_triangle(
    image: &mut RgbaImageData,
    p0: (f64, f64),
    p1: (f64, f64),
    p2: (f64, f64),
    color: RgbaColor,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let min_x = p0.0.min(p1.0).min(p2.0).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil().clamp(0.0, f64::from(h)) as i32;

    let edge = |a: (f64, f64), b: (f64, f64), c: (f64, f64)| -> f64 {
        (c.0 - a.0) * (b.1 - a.1) - (c.1 - a.1) * (b.0 - a.0)
    };

    for y in min_y..max_y {
        for x in min_x..max_x {
            let p = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            let e0 = edge(p0, p1, p);
            let e1 = edge(p1, p2, p);
            let e2 = edge(p2, p0, p);
            let all_pos = e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0;
            let all_neg = e0 <= 0.0 && e1 <= 0.0 && e2 <= 0.0;
            if all_pos || all_neg {
                blend_pixel(image, x, y, color);
            }
        }
    }
}

fn draw_arrow_phys(
    image: &mut RgbaImageData,
    start: LogicalPoint,
    end: LogicalPoint,
    color: RgbaColor,
    stroke_width: f64,
    selection_origin: LogicalPoint,
    scale_factor: f64,
) {
    let (w1, w2) = arrow_head_wings(start, end, stroke_width);
    let sx = (start.x - selection_origin.x) * scale_factor;
    let sy = (start.y - selection_origin.y) * scale_factor;
    let ex = (end.x - selection_origin.x) * scale_factor;
    let ey = (end.y - selection_origin.y) * scale_factor;
    let w1x = (w1.x - selection_origin.x) * scale_factor;
    let w1y = (w1.y - selection_origin.y) * scale_factor;
    let w2x = (w2.x - selection_origin.x) * scale_factor;
    let w2y = (w2.y - selection_origin.y) * scale_factor;

    let radius = (stroke_width * scale_factor * 0.5).max(1.0);
    // Shorten shaft slightly so it stops cleanly inside the arrowhead base.
    let base_x = (w1x + w2x) * 0.5;
    let base_y = (w1y + w2y) * 0.5;
    draw_thick_segment(image, sx, sy, base_x, base_y, radius, color);
    fill_triangle(image, (ex, ey), (w1x, w1y), (w2x, w2y), color);
}

/// Geometry and style parameters for rasterizing an ellipse.
#[derive(Debug, Clone, Copy)]
struct EllipseParams {
    cx: f64,
    cy: f64,
    rx: f64,
    ry: f64,
    thickness: f64,
    color: RgbaColor,
    fill_mode: ShapeFillMode,
}

fn draw_ellipse(image: &mut RgbaImageData, params: EllipseParams) {
    let EllipseParams {
        cx,
        cy,
        rx,
        ry,
        thickness,
        color,
        fill_mode,
    } = params;
    if rx < 0.5 || ry < 0.5 {
        return;
    }
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let pad = thickness * 0.5 + 2.0;
    let min_x = (cx - rx - pad).floor().clamp(0.0, f64::from(w)) as i32;
    let max_x = (cx + rx + pad).ceil().clamp(0.0, f64::from(w)) as i32;
    let min_y = (cy - ry - pad).floor().clamp(0.0, f64::from(h)) as i32;
    let max_y = (cy + ry + pad).ceil().clamp(0.0, f64::from(h)) as i32;

    let inner_rx = (rx - thickness).max(0.0);
    let inner_ry = (ry - thickness).max(0.0);
    let fill_col = RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());

    for y in min_y..max_y {
        let dy = f64::from(y) + 0.5 - cy;
        for x in min_x..max_x {
            let dx = f64::from(x) + 0.5 - cx;
            let outer_norm = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
            if outer_norm > 1.0 {
                continue;
            }
            let inside_inner = inner_rx > 0.5
                && inner_ry > 0.5
                && ((dx / inner_rx).powi(2) + (dy / inner_ry).powi(2)) < 1.0;

            if fill_mode == ShapeFillMode::Solid || !inside_inner {
                blend_pixel(image, x, y, color);
            } else if fill_mode == ShapeFillMode::Translucent {
                blend_pixel(image, x, y, fill_col);
            }
        }
    }
}

fn draw_polyline(image: &mut RgbaImageData, points: &[(f64, f64)], radius: f64, color: RgbaColor) {
    if points.is_empty() {
        return;
    }
    let w = image.size.width as i32;
    let h = image.size.height as i32;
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
    let x1 = (min_x - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let y1 = (min_y - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let x2 = (max_x + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let y2 = (max_y + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    // Single-pass distance field blend ensures translucent highlighter strokes
    // never double-blend where a stroke overlaps itself.
    for y in y1..y2 {
        let py = f64::from(y) + 0.5;
        for x in x1..x2 {
            let px = f64::from(x) + 0.5;
            let d = min_distance_to_polyline(px, py, points);
            if d <= radius + 0.5 {
                let coverage = (radius + 0.5 - d).clamp(0.0, 1.0);
                let a = (f64::from(color.a) * coverage).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    blend_pixel(image, x, y, RgbaColor::new(color.r, color.g, color.b, a));
                }
            }
        }
    }
}

fn draw_filled_circle(image: &mut RgbaImageData, cx: f64, cy: f64, radius: f64, color: RgbaColor) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let x1 = (cx - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let y1 = (cy - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let x2 = (cx + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let y2 = (cy + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;

    for y in y1..y2 {
        let dy = f64::from(y) + 0.5 - cy;
        for x in x1..x2 {
            let dx = f64::from(x) + 0.5 - cx;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius + 0.5 {
                let coverage = (radius + 0.5 - dist).clamp(0.0, 1.0);
                let a = (f64::from(color.a) * coverage).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    blend_pixel(image, x, y, RgbaColor::new(color.r, color.g, color.b, a));
                }
            }
        }
    }
}

/// Draws a centered multi-digit number (`1..=999`) inside a numbered badge
/// using crisp anti-aliased vector polyline strokes.
fn draw_vector_number(
    image: &mut RgbaImageData,
    cx: f64,
    cy: f64,
    badge_radius: f64,
    number: u32,
    color: RgbaColor,
) {
    let text = number.to_string();
    let count = text.len() as f64;
    let digit_h = if text.len() == 1 {
        badge_radius * 0.96
    } else if text.len() == 2 {
        badge_radius * 0.80
    } else {
        badge_radius * 0.62
    };
    let digit_w = digit_h * 0.58;
    let gap = digit_w * 0.32;
    let total_w = count * digit_w + (count - 1.0).max(0.0) * gap;
    let stroke_r = (digit_h * 0.11).max(1.0);
    let start_x = cx - total_w * 0.5;
    let top_y = cy - digit_h * 0.5;

    for (idx, ch) in text.chars().enumerate() {
        let ox = start_x + (idx as f64) * (digit_w + gap);
        let strokes = digit_polylines(ch);
        for poly in strokes {
            let pts: Vec<(f64, f64)> = poly
                .iter()
                .map(|&(nx, ny)| (ox + nx * digit_w, top_y + ny * digit_h))
                .collect();
            draw_polyline(image, &pts, stroke_r, color);
        }
    }
}

fn digit_polylines(ch: char) -> &'static [&'static [(f64, f64)]] {
    match ch {
        '0' => &[&[
            (0.15, 0.05),
            (0.85, 0.05),
            (0.85, 0.95),
            (0.15, 0.95),
            (0.15, 0.05),
        ]],
        '1' => &[
            &[(0.28, 0.22), (0.55, 0.05), (0.55, 0.95)],
            &[(0.22, 0.95), (0.85, 0.95)],
        ],
        '2' => &[&[
            (0.12, 0.24),
            (0.30, 0.05),
            (0.75, 0.05),
            (0.88, 0.22),
            (0.88, 0.38),
            (0.12, 0.95),
            (0.90, 0.95),
        ]],
        '3' => &[
            &[
                (0.14, 0.15),
                (0.35, 0.05),
                (0.76, 0.05),
                (0.88, 0.24),
                (0.75, 0.46),
                (0.38, 0.48),
            ],
            &[
                (0.75, 0.48),
                (0.90, 0.68),
                (0.76, 0.95),
                (0.30, 0.95),
                (0.12, 0.82),
            ],
        ],
        '4' => &[&[(0.72, 0.95), (0.72, 0.05), (0.10, 0.66), (0.92, 0.66)]],
        '5' => &[&[
            (0.85, 0.05),
            (0.16, 0.05),
            (0.14, 0.46),
            (0.72, 0.46),
            (0.88, 0.62),
            (0.88, 0.78),
            (0.72, 0.95),
            (0.24, 0.95),
            (0.12, 0.84),
        ]],
        '6' => &[&[
            (0.80, 0.12),
            (0.60, 0.05),
            (0.24, 0.08),
            (0.12, 0.35),
            (0.12, 0.78),
            (0.28, 0.95),
            (0.74, 0.95),
            (0.88, 0.78),
            (0.88, 0.58),
            (0.72, 0.45),
            (0.14, 0.45),
        ]],
        '7' => &[&[(0.12, 0.05), (0.88, 0.05), (0.36, 0.95)]],
        '8' => &[
            &[
                (0.22, 0.46),
                (0.14, 0.26),
                (0.26, 0.05),
                (0.74, 0.05),
                (0.86, 0.26),
                (0.78, 0.46),
                (0.22, 0.46),
            ],
            &[
                (0.22, 0.48),
                (0.12, 0.72),
                (0.26, 0.95),
                (0.74, 0.95),
                (0.88, 0.72),
                (0.78, 0.48),
            ],
        ],
        '9' => &[&[
            (0.86, 0.52),
            (0.28, 0.52),
            (0.12, 0.38),
            (0.12, 0.20),
            (0.28, 0.05),
            (0.72, 0.05),
            (0.88, 0.22),
            (0.88, 0.72),
            (0.70, 0.95),
            (0.26, 0.95),
            (0.16, 0.88),
        ]],
        _ => &[],
    }
}

fn blend_pixel(image: &mut RgbaImageData, x: i32, y: i32, src: RgbaColor) {
    if x < 0 || y < 0 || x >= image.size.width as i32 || y >= image.size.height as i32 {
        return;
    }
    let idx = ((y as usize) * (image.size.width as usize) + (x as usize)) * 4;
    let Some(dst) = image.rgba.get_mut(idx..idx + 4) else {
        return;
    };
    if src.a == 255 {
        dst[0] = src.r;
        dst[1] = src.g;
        dst[2] = src.b;
        dst[3] = 255;
        return;
    }
    let sa = u32::from(src.a);
    let inv = 255 - sa;
    dst[0] = ((u32::from(src.r) * sa + u32::from(dst[0]) * inv) / 255) as u8;
    dst[1] = ((u32::from(src.g) * sa + u32::from(dst[1]) * inv) / 255) as u8;
    dst[2] = ((u32::from(src.b) * sa + u32::from(dst[2]) * inv) / 255) as u8;
    dst[3] = 255;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::PhysicalSize;

    fn make_vertical_step_image(width: u32, height: u32, left_v: u8, right_v: u8) -> RgbaImageData {
        let mid = width / 2;
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..height {
            for x in 0..width {
                let v = if x < mid { left_v } else { right_v };
                let idx = ((y as usize) * (width as usize) + (x as usize)) * 4;
                rgba[idx] = v;
                rgba[idx + 1] = v;
                rgba[idx + 2] = v;
                rgba[idx + 3] = 255;
            }
        }
        RgbaImageData {
            size: PhysicalSize::new(width, height),
            rgba,
        }
    }

    fn pixel_r(image: &RgbaImageData, x: u32, y: u32) -> u8 {
        let idx = ((y as usize) * (image.size.width as usize) + (x as usize)) * 4;
        image.rgba[idx]
    }

    #[test]
    fn blur_brush_scales_kernel_with_dpi_2x_and_3x() {
        // Logical width 200, vertical step at x = 100.
        // Brush radius = 60.0 logical -> at 1x, blur_k = 26; at 2x, 52; at 3x, 78.
        let sample_at_scale = |scale: f64| -> u8 {
            let w = (200.0 * scale) as u32;
            let h = (200.0 * scale) as u32;
            let mut img = make_vertical_step_image(w, h, 0, 255);
            let shape = AnnotationShape::BlurBrush {
                points: vec![LogicalPoint::new(100.0, 100.0)],
                radius: 60.0,
            };
            composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), scale, &[shape]);
            // Sample at logical (130, 100): 30 logical px inside the bright half,
            // inside the 60 logical px brush radius. At 3x that is 90 physical px
            // from the edge (beyond the old hard-capped 3 * 26 = 78 px spread).
            pixel_r(&img, (130.0 * scale) as u32, (100.0 * scale) as u32)
        };

        let p1 = sample_at_scale(1.0);
        let p2 = sample_at_scale(2.0);
        let p3 = sample_at_scale(3.0);

        assert!(
            p1 < 230 && p2 < 230 && p3 < 230,
            "expected blurred pixels at 1x/2x/3x, got p1={p1}, p2={p2}, p3={p3}"
        );
        assert!(
            p1.abs_diff(p2) <= 10 && p1.abs_diff(p3) <= 10,
            "expected DPI-consistent blur intensity, got p1={p1}, p2={p2}, p3={p3}"
        );
    }

    #[test]
    fn blur_brush_three_pass_padding_avoids_edge_clipping() {
        // With scale = 1.0 and radius = 50.0, blur_k = 26:
        // - Old 1-pass pad = 50 + 26 + 2 = 78  -> right ROI edge at x = 278.
        // - New 3-pass pad = 50 + 78 + 2 = 130 -> right ROI edge at x = 330.
        // Place a bright wall starting at x = 285 (outside old ROI, inside 3-pass spread).
        let mut img = make_vertical_step_image(400, 256, 0, 0);
        for y in 0..img.size.height {
            for x in 285..img.size.width {
                let idx = ((y as usize) * (img.size.width as usize) + (x as usize)) * 4;
                img.rgba[idx] = 255;
                img.rgba[idx + 1] = 255;
                img.rgba[idx + 2] = 255;
                img.rgba[idx + 3] = 255;
            }
        }

        let shape = AnnotationShape::BlurBrush {
            points: vec![LogicalPoint::new(200.0, 128.0)],
            radius: 50.0,
        };
        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &[shape]);

        // Inside the brush near its right edge (x = 235, 50 px from the bright wall),
        // 3-pass blur (spread 78 px) must pull energy from x >= 285.
        let near_edge = pixel_r(&img, 235, 128);
        assert!(
            near_edge > 0,
            "expected bright wall outside old 1-pass pad to contribute to 3-pass blur, got {near_edge}"
        );
    }

    #[test]
    fn div_win_fast_matches_rounded_division_at_large_windows() {
        // Explicit adversarial regression point that previously rounded off-by-1 with 24-bit shift.
        let inv_195 = box_blur_inv(195);
        assert_eq!(div_win_fast(43_387, inv_195), 222);

        for k in [1_u32, 26, 28, 52, 56, 78, 84, 200, 256]
            .into_iter()
            .chain(97..=128)
        {
            let win = 2 * k + 1;
            let inv = box_blur_inv(win);
            let max_sum = 255 * win;
            for sum in 0..=max_sum {
                let expected = ((sum + win / 2) / win) as u8;
                let actual = div_win_fast(sum, inv);
                assert_eq!(
                    actual, expected,
                    "mismatch for k={k}, win={win}, sum={sum}: actual={actual}, expected={expected}"
                );
            }
        }

        // Verify explicit 3x max case (k=84, win=169) and an even larger window
        // do not overflow or wrap with u64 arithmetic.
        let inv_169 = box_blur_inv(169);
        assert_eq!(div_win_fast(255 * 169, inv_169), 255);
        let inv_401 = box_blur_inv(401);
        assert_eq!(div_win_fast(255 * 401, inv_401), 255);

        // Verify exact nearest-integer bound documented on `box_blur_inv`:
        // win = 2_901 (k = 1_450) matches at the tightest sum; win = 2_953
        // (k = 1_476, sum = 745_632) is the first actual 1-LSB mismatch.
        let inv_2901 = box_blur_inv(2_901);
        let s_2901 = 255 * 2_901;
        assert_eq!(
            div_win_fast(s_2901, inv_2901),
            ((s_2901 + 2_901 / 2) / 2_901) as u8
        );
        let inv_2953 = box_blur_inv(2_953);
        assert_eq!((745_632_u32 + 2_953 / 2) / 2_953, 252);
        assert_eq!(div_win_fast(745_632, inv_2953), 253);
    }

    #[test]
    fn blur_brush_handles_extreme_scale_and_radius_without_overflow() {
        let mut img = make_vertical_step_image(16, 16, 0, 255);
        apply_blur_brush(&mut img, &[(8.0, 8.0)], 1e12, 1e9);
        apply_blur_brush(&mut img, &[(2.0, 2.0), (14.0, 14.0)], 1e12, f64::MAX);
        // Should blur without panicking on i32 overflow.
        let p = pixel_r(&img, 8, 8);
        assert!(p > 0 && p < 255, "expected blended pixel, got {p}");
    }

    #[test]
    fn blur_brush_guards_non_finite_and_extreme_radius_values() {
        let base = make_vertical_step_image(16, 16, 0, 255);

        // Non-finite and non-positive radii must be ignored cleanly without
        // mutating the image or introducing NaN blend weights.
        for bad_radius in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -10.0, 0.0] {
            let mut img = base.clone();
            apply_blur_brush(&mut img, &[(8.0, 8.0)], bad_radius, 2.0);
            assert_eq!(
                img.rgba, base.rgba,
                "expected image unchanged for bad_radius={bad_radius}"
            );
        }

        // f64::MAX radius with normal and edge-case scale factors must blend
        // cleanly without NaN weights, panics, or overflow.
        for scale in [1.0, f64::NAN, 0.0, -2.0, f64::INFINITY, f64::MAX] {
            let mut img = base.clone();
            apply_blur_brush(&mut img, &[(8.0, 8.0)], f64::MAX, scale);
            let p = pixel_r(&img, 8, 8);
            assert!(
                p > 0 && p < 255,
                "expected clean blend for f64::MAX radius at scale={scale}, got {p}"
            );
        }
    }
}
