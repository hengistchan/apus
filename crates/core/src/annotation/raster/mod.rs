//! Pure Rust physical-pixel RGBA8/BGRA8 compositing and blur/mosaic rasterizers.

mod primitives;
mod redaction;

use self::primitives::{
    EllipseParams, draw_arrow_phys, draw_ellipse, draw_filled_circle, draw_polyline,
    draw_rect_outline, draw_thick_segment, draw_vector_number, fill_rect,
};
use self::redaction::{
    apply_blur_brush, apply_blur_rect, apply_mosaic, apply_mosaic_brush, apply_spotlight_cutouts,
};
#[cfg(test)]
use self::redaction::{box_blur_inv, div_win_fast};
use super::geometry::normalize_logical_rect;
use super::model::{AnnotationShape, ShapeFillMode, contrasting_ink};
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
