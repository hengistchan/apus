//! Anti-aliased vector shape, stroke, arrowhead, and badge-digit rasterizers.

use super::super::geometry::arrow_head_wings;
use super::super::model::ShapeFillMode;
use super::redaction::rasterize_polyline_dist_sq_field;
use crate::coords::LogicalPoint;
use crate::image::{RgbaColor, RgbaImageData};

pub(super) fn draw_rect_outline(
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

pub(super) fn fill_rect(
    image: &mut RgbaImageData,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    color: RgbaColor,
) {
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

pub(super) fn draw_thick_segment(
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

pub(super) fn draw_arrow_phys(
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
pub(super) struct EllipseParams {
    pub(super) cx: f64,
    pub(super) cy: f64,
    pub(super) rx: f64,
    pub(super) ry: f64,
    pub(super) thickness: f64,
    pub(super) color: RgbaColor,
    pub(super) fill_mode: ShapeFillMode,
}

pub(super) fn draw_ellipse(image: &mut RgbaImageData, params: EllipseParams) {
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
    let has_inner = inner_rx > 0.5 && inner_ry > 0.5;
    let inv_rx_sq = 1.0 / (rx * rx);
    let inv_ry_sq = 1.0 / (ry * ry);
    let inv_inner_rx_sq = if has_inner {
        1.0 / (inner_rx * inner_rx)
    } else {
        0.0
    };
    let inv_inner_ry_sq = if has_inner {
        1.0 / (inner_ry * inner_ry)
    } else {
        0.0
    };
    let fill_col = RgbaColor::new(color.r, color.g, color.b, fill_mode.fill_alpha());

    for y in min_y..max_y {
        let dy = f64::from(y) + 0.5 - cy;
        let dy_sq = dy * dy;
        let outer_y = dy_sq * inv_ry_sq;
        if outer_y > 1.0 {
            continue;
        }
        let inner_y = dy_sq * inv_inner_ry_sq;
        for x in min_x..max_x {
            let dx = f64::from(x) + 0.5 - cx;
            let dx_sq = dx * dx;
            if dx_sq * inv_rx_sq + outer_y > 1.0 {
                continue;
            }
            let inside_inner = has_inner && (dx_sq * inv_inner_rx_sq + inner_y) < 1.0;

            if fill_mode == ShapeFillMode::Solid || !inside_inner {
                blend_pixel(image, x, y, color);
            } else if fill_mode == ShapeFillMode::Translucent {
                blend_pixel(image, x, y, fill_col);
            }
        }
    }
}

pub(super) fn draw_polyline(
    image: &mut RgbaImageData,
    points: &[(f64, f64)],
    radius: f64,
    color: RgbaColor,
) {
    if points.is_empty() || color.a == 0 {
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
    if x2 <= x1 || y2 <= y1 {
        return;
    }

    // Single-pass segment-AABB distance-field blend (`O(N * seg_len * radius)`)
    // ensures translucent highlighter strokes never double-blend on self-overlap
    // without evaluating O(W * H * N) projections across long diagonal strokes.
    let r_pad = (radius.ceil() as i32).saturating_add(2);
    let dist_sq_field = rasterize_polyline_dist_sq_field(points, x1, y1, x2, y2, r_pad);
    let roi_w = (x2 - x1) as usize;
    let roi_h = (y2 - y1) as usize;
    let outer_r = radius + 0.5;
    let outer_r_sq = (outer_r * outer_r) as f32;
    let inner_r = (radius - 0.5).max(0.0);
    let inner_r_sq = (inner_r * inner_r) as f32;

    for ry in 0..roi_h {
        let row_off = ry * roi_w;
        let y = y1 + ry as i32;
        for rx in 0..roi_w {
            let d_sq = dist_sq_field[row_off + rx];
            if d_sq > outer_r_sq {
                continue;
            }
            let x = x1 + rx as i32;
            if radius >= 0.5 && d_sq <= inner_r_sq {
                blend_pixel(image, x, y, color);
            } else {
                let d = f64::from(d_sq).sqrt();
                let coverage = (outer_r - d).clamp(0.0, 1.0);
                let a = (f64::from(color.a) * coverage).round().clamp(0.0, 255.0) as u8;
                if a > 0 {
                    blend_pixel(image, x, y, RgbaColor::new(color.r, color.g, color.b, a));
                }
            }
        }
    }
}

pub(super) fn draw_filled_circle(
    image: &mut RgbaImageData,
    cx: f64,
    cy: f64,
    radius: f64,
    color: RgbaColor,
) {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    let x1 = (cx - radius - 1.0).floor().clamp(0.0, f64::from(w)) as i32;
    let y1 = (cy - radius - 1.0).floor().clamp(0.0, f64::from(h)) as i32;
    let x2 = (cx + radius + 1.0).ceil().clamp(0.0, f64::from(w)) as i32;
    let y2 = (cy + radius + 1.0).ceil().clamp(0.0, f64::from(h)) as i32;
    let outer_r = radius + 0.5;
    let outer_r_sq = outer_r * outer_r;
    let inner_r = (radius - 0.5).max(0.0);
    let inner_r_sq = inner_r * inner_r;

    for y in y1..y2 {
        let dy = f64::from(y) + 0.5 - cy;
        let dy_sq = dy * dy;
        for x in x1..x2 {
            let dx = f64::from(x) + 0.5 - cx;
            let dist_sq = dx * dx + dy_sq;
            if dist_sq > outer_r_sq {
                continue;
            }
            if radius >= 0.5 && dist_sq <= inner_r_sq {
                blend_pixel(image, x, y, color);
            } else {
                let coverage = (outer_r - dist_sq.sqrt()).clamp(0.0, 1.0);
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
pub(super) fn draw_vector_number(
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

pub(super) fn digit_polylines(ch: char) -> &'static [&'static [(f64, f64)]] {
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
