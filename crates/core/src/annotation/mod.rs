//! Vector annotation models (Rectangle, Ellipse, Line, Arrow, Freehand Pen,
//! Highlighter, Numbered Step, Blur/Mosaic), undo/redo command stack, inline
//! toolbar placement math, and physical-pixel RGBA8 export compositing.

mod history;
mod layout;
mod model;
mod raster;

pub use history::{AnnotationStack, MAX_UNDO_HISTORY};
pub use layout::{
    LoupeLayout, LoupeQuadrant, ToolbarLayout, ToolbarPlacement, compute_loupe_layout,
    compute_loupe_layout_with_insets, compute_toolbar_layout, compute_toolbar_layout_with_insets,
    compute_toolbar_origin,
};
pub use model::{
    AnnotationHandle, AnnotationShape, AnnotationStyle, AnnotationTool, MosaicDrawMode,
    MosaicStyle, ShapeFillMode, arrow_head_wings, constrain_shape_end, contrasting_ink,
    normalize_logical_rect, nudge_shape, simplify_polyline,
};
pub use raster::{composite_annotations, physical_blur_radius};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalSize};
    use crate::image::{RgbaColor, RgbaImageData, sample_pixel};

    #[test]
    fn rdp_simplify_polyline_collapses_collinear_and_bounds_curve_error() {
        // 1. 100 collinear points must collapse to exact 2 endpoints.
        let line: Vec<LogicalPoint> = (0..100)
            .map(|i| LogicalPoint::new(f64::from(i) * 2.0, f64::from(i) * 1.5))
            .collect();
        let simplified = simplify_polyline(&line, 0.75);
        assert_eq!(simplified.len(), 2);
        assert_eq!(simplified[0], line[0]);
        assert_eq!(simplified[1], line[99]);

        // 2. Smooth sine curve: significant compression and every dropped point
        //    must stay strictly within `epsilon = 0.75` of the simplified polyline.
        let curve: Vec<LogicalPoint> = (0..200)
            .map(|i| {
                let x = f64::from(i) * 1.5;
                let y = 100.0 + (f64::from(i) * 0.08).sin() * 40.0;
                LogicalPoint::new(x, y)
            })
            .collect();
        let eps = 0.75;
        let out = simplify_polyline(&curve, eps);
        assert!(
            out.len() < curve.len() / 4,
            "expected >75% compression on smooth curve, got {} / {}",
            out.len(),
            curve.len()
        );
        assert_eq!(out[0], curve[0]);
        assert_eq!(*out.last().expect("non-empty"), curve[curve.len() - 1]);

        for p in &curve {
            let min_d = out
                .windows(2)
                .map(|seg| {
                    let (a, b) = (seg[0], seg[1]);
                    let dx = b.x - a.x;
                    let dy = b.y - a.y;
                    let len_sq = dx * dx + dy * dy;
                    let t = if len_sq > 1e-12 {
                        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len_sq).clamp(0.0, 1.0)
                    } else {
                        0.0
                    };
                    let proj_x = a.x + t * dx;
                    let proj_y = a.y + t * dy;
                    ((p.x - proj_x).powi(2) + (p.y - proj_y).powi(2)).sqrt()
                })
                .fold(f64::INFINITY, f64::min);
            assert!(
                min_d <= eps + 1e-9,
                "RDP error bound violated: dist {min_d} > {eps}"
            );
        }
    }

    #[test]
    fn undo_redo_stack_clears_redo_on_new_push() {
        let mut stack = AnnotationStack::new();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());

        let r1 = AnnotationShape::Rectangle {
            rect: LogicalRect::new(10.0, 10.0, 50.0, 50.0),
            color: RgbaColor::new(255, 0, 0, 255),
            stroke_width: 2.0,
            fill_mode: ShapeFillMode::None,
        };
        let r2 = AnnotationShape::Mosaic {
            rect: LogicalRect::new(20.0, 20.0, 40.0, 40.0),
            block_size: 8,
        };

        stack.push(r1.clone());
        stack.push(r2.clone());
        assert_eq!(stack.items().len(), 2);

        assert!(stack.undo());
        assert_eq!(stack.items().len(), 1);
        assert!(stack.can_redo());

        assert!(stack.redo());
        assert_eq!(stack.items().len(), 2);
        assert!(!stack.can_redo());

        assert!(stack.undo());
        stack.push(r1);
        assert!(!stack.can_redo());
        assert_eq!(stack.items().len(), 2);
    }

    fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
        a.x < b.max_x() && a.max_x() > b.x && a.y < b.max_y() && a.max_y() > b.y
    }

    #[test]
    fn toolbar_placement_all_three_modes_and_zero_selection_overlap() {
        let display = LogicalSize::new(1440.0, 900.0);
        let primary = LogicalSize::new(380.0, 40.0);
        let secondary = LogicalSize::new(260.0, 40.0);

        // 1. Normal position -> BelowSelection: [Selection] -> 8 -> [Primary] -> 6 -> [Secondary]
        let normal_sel = LogicalRect::new(200.0, 200.0, 400.0, 300.0);
        let below = compute_toolbar_layout(normal_sel, display, primary, secondary);
        assert_eq!(below.placement, ToolbarPlacement::BelowSelection);
        assert_eq!(below.primary.y, normal_sel.max_y() + 8.0);
        assert_eq!(below.secondary.y, below.primary.max_y() + 6.0);
        assert_eq!(below.secondary.x, below.primary.x);
        assert!(!rects_overlap(below.primary, normal_sel));
        assert!(!rects_overlap(below.secondary, normal_sel));

        // 2. Near bottom edge -> AboveSelection: [Secondary] -> 6 -> [Primary] -> 8 -> [Selection]
        let bottom_sel = LogicalRect::new(200.0, 560.0, 400.0, 300.0);
        let above = compute_toolbar_layout(bottom_sel, display, primary, secondary);
        assert_eq!(above.placement, ToolbarPlacement::AboveSelection);
        assert_eq!(above.primary.max_y(), bottom_sel.y - 8.0);
        assert_eq!(above.secondary.max_y(), above.primary.y - 6.0);
        assert_eq!(above.secondary.x, above.primary.x);
        assert!(!rects_overlap(above.primary, bottom_sel));
        assert!(!rects_overlap(above.secondary, bottom_sel));

        // 3. Full-screen selection -> InsideBottom: [Secondary] -> 6 -> [Primary], 12px bottom inset
        let full_sel = LogicalRect::new(0.0, 0.0, 1440.0, 900.0);
        let inside = compute_toolbar_layout(full_sel, display, primary, secondary);
        assert_eq!(inside.placement, ToolbarPlacement::InsideBottom);
        assert_eq!(inside.primary.max_y(), display.height - 12.0);
        assert_eq!(inside.secondary.max_y(), inside.primary.y - 6.0);
        assert_eq!(inside.secondary.x, inside.primary.x);
        assert!(inside.primary.x >= 8.0 && inside.primary.max_x() <= display.width - 8.0);
        assert!(inside.secondary.x >= 8.0 && inside.secondary.max_x() <= display.width - 8.0);
    }

    #[test]
    fn loupe_layout_flips_across_all_four_quadrants_without_clipping() {
        let display = LogicalSize::new(1440.0, 900.0);
        let widget = LogicalSize::new(144.0, 140.0);

        // Center -> BottomRight with exact 16px cursor offset
        let br = compute_loupe_layout(LogicalPoint::new(400.0, 300.0), display, widget);
        assert_eq!(br.quadrant, LoupeQuadrant::BottomRight);
        assert_eq!(br.rect.x, 416.0);
        assert_eq!(br.rect.y, 316.0);

        // Near right edge -> BottomLeft
        let bl = compute_loupe_layout(LogicalPoint::new(1380.0, 300.0), display, widget);
        assert_eq!(bl.quadrant, LoupeQuadrant::BottomLeft);
        assert_eq!(bl.rect.max_x(), 1380.0 - 16.0);
        assert!(bl.rect.x >= 8.0 && bl.rect.max_x() <= display.width - 8.0);

        // Near bottom edge -> TopRight
        let tr = compute_loupe_layout(LogicalPoint::new(400.0, 840.0), display, widget);
        assert_eq!(tr.quadrant, LoupeQuadrant::TopRight);
        assert_eq!(tr.rect.max_y(), 840.0 - 16.0);
        assert!(tr.rect.y >= 8.0 && tr.rect.max_y() <= display.height - 8.0);

        // Near bottom-right corner -> TopLeft
        let tl = compute_loupe_layout(LogicalPoint::new(1400.0, 860.0), display, widget);
        assert_eq!(tl.quadrant, LoupeQuadrant::TopLeft);
        assert!(tl.rect.x >= 8.0 && tl.rect.max_x() <= display.width - 8.0);
        assert!(tl.rect.y >= 8.0 && tl.rect.max_y() <= display.height - 8.0);
    }

    #[test]
    fn composite_annotations_draws_mosaic_rect_and_arrow() {
        let size = PhysicalSize::new(40, 40);
        let mut rgba = Vec::with_capacity(40 * 40 * 4);
        for y in 0..40u32 {
            for x in 0..40u32 {
                // Checkerboard pattern so mosaic averaging visibly changes pixels
                let v = if (x + y) % 2 == 0 { 200u8 } else { 100u8 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let mut img = RgbaImageData { size, rgba };
        let red = RgbaColor::new(255, 0, 0, 255);
        let blue = RgbaColor::new(0, 0, 255, 255);

        let shapes = vec![
            AnnotationShape::Mosaic {
                rect: LogicalRect::new(0.0, 0.0, 10.0, 10.0),
                block_size: 10,
            },
            AnnotationShape::Rectangle {
                rect: LogicalRect::new(10.0, 10.0, 20.0, 20.0),
                color: red,
                stroke_width: 2.0,
                fill_mode: ShapeFillMode::None,
            },
            AnnotationShape::Arrow {
                start: LogicalPoint::new(5.0, 35.0),
                end: LogicalPoint::new(35.0, 35.0),
                color: blue,
                stroke_width: 2.0,
            },
        ];

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Mosaic cell averages 200 and 100 -> 150
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(2, 2)),
            Some(RgbaColor::new(150, 150, 150, 255))
        );
        // Rectangle top border at (15, 10) -> red
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(15, 10)),
            Some(red)
        );
        // Arrow shaft midpoint at (15, 35) -> blue
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(15, 35)),
            Some(blue)
        );
    }

    #[test]
    fn physical_blur_radius_scales_the_retina_cap_with_backing_factor() {
        assert_eq!(physical_blur_radius(20, 1.0), 20);
        assert_eq!(
            physical_blur_radius(20, 2.0),
            40,
            "Retina L-blur must keep the same logical strength as 1x"
        );
        assert_eq!(physical_blur_radius(4, 1.0), 10);
        assert_eq!(physical_blur_radius(40, 2.0), 56);
    }

    #[test]
    fn reverse_drag_negative_mosaic_and_blur_rects_still_redact_pixels() {
        let size = PhysicalSize::new(40, 40);
        let mut rgba = Vec::with_capacity(40 * 40 * 4);
        for y in 0..40u32 {
            for x in 0..40u32 {
                let v = if (x + y) % 2 == 0 { 200u8 } else { 40u8 };
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let original = rgba.clone();

        let mut mosaic_img = RgbaImageData {
            size,
            rgba: original.clone(),
        };
        composite_annotations(
            &mut mosaic_img,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &[AnnotationShape::Mosaic {
                rect: LogicalRect::new(18.0, 18.0, -12.0, -12.0),
                block_size: 6,
            }],
        );
        assert_ne!(
            sample_pixel(
                &mosaic_img.rgba,
                mosaic_img.size,
                PhysicalPoint::new(10, 10)
            ),
            sample_pixel(&original, size, PhysicalPoint::new(10, 10)),
            "reverse-drag Mosaic must pixelate the normalized box"
        );
        assert_eq!(
            sample_pixel(
                &mosaic_img.rgba,
                mosaic_img.size,
                PhysicalPoint::new(30, 30)
            ),
            sample_pixel(&original, size, PhysicalPoint::new(30, 30)),
            "pixels outside the reverse-drag Mosaic must stay untouched"
        );

        let mut blur_img = RgbaImageData {
            size,
            rgba: original.clone(),
        };
        composite_annotations(
            &mut blur_img,
            LogicalPoint::new(0.0, 0.0),
            1.0,
            &[AnnotationShape::BlurRect {
                rect: LogicalRect::new(22.0, 20.0, -14.0, -10.0),
                blur_radius: 12,
            }],
        );
        assert_ne!(
            sample_pixel(&blur_img.rgba, blur_img.size, PhysicalPoint::new(12, 14)),
            sample_pixel(&original, size, PhysicalPoint::new(12, 14)),
            "reverse-drag BlurRect must blur the normalized box"
        );
    }

    #[test]
    fn reverse_drag_negative_mosaic_hit_test_covers_visible_box() {
        let shape = AnnotationShape::Mosaic {
            rect: LogicalRect::new(40.0, 30.0, -20.0, -10.0),
            block_size: 8,
        };
        assert_eq!(
            shape.hit_test(LogicalPoint::new(30.0, 25.0), 2.0),
            Some(crate::annotation::AnnotationHandle::Body)
        );
        assert_eq!(shape.hit_test(LogicalPoint::new(10.0, 10.0), 2.0), None);
    }

    #[test]
    fn composite_new_p0_shapes_ellipse_line_pen_highlighter_and_numbered() {
        let size = PhysicalSize::new(80, 80);
        let rgba = vec![255u8; 80 * 80 * 4];
        let mut img = RgbaImageData { size, rgba };
        let red = RgbaColor::new(239, 68, 68, 255);
        let green = RgbaColor::new(34, 197, 94, 255);
        let yellow = RgbaColor::new(234, 179, 8, 255);

        let mut stack = AnnotationStack::new();
        assert_eq!(stack.next_number(), 1);
        stack.push(AnnotationShape::Numbered {
            center: LogicalPoint::new(60.0, 60.0),
            target: Some(LogicalPoint::new(40.0, 60.0)),
            number: 1,
            color: red,
            radius: 12.0,
        });
        assert_eq!(stack.next_number(), 2);

        let shapes = vec![
            AnnotationShape::Ellipse {
                rect: LogicalRect::new(4.0, 4.0, 24.0, 24.0),
                color: green,
                stroke_width: 3.0,
                fill_mode: ShapeFillMode::Solid,
            },
            AnnotationShape::Line {
                start: LogicalPoint::new(4.0, 40.0),
                end: LogicalPoint::new(30.0, 40.0),
                color: red,
                stroke_width: 3.0,
            },
            AnnotationShape::Highlighter {
                points: vec![
                    LogicalPoint::new(40.0, 16.0),
                    LogicalPoint::new(70.0, 16.0),
                    LogicalPoint::new(40.0, 16.0),
                ],
                color: yellow,
                stroke_width: 12.0,
            },
            (*stack.items()[0]).clone(),
        ];

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Solid ellipse center -> green
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(16, 16)),
            Some(green)
        );
        // Line midpoint -> red
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(16, 40)),
            Some(red)
        );
        // Highlighter blends once over white (not darkened by overlapping back-and-forth)
        let hl = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(55, 16)).unwrap();
        assert!(hl.r > 230 && hl.b < 200 && hl.b > 120);
        // Numbered badge edge -> red (non-white)
        let badge = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(68, 60)).unwrap();
        assert_eq!(badge, red);
    }

    #[test]
    fn blur_brush_blurs_stroke_and_leaves_distant_pixels_untouched() {
        let mut rgba = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                let idx = (y * 64 + x) * 4;
                let v = if x < 32 { 20 } else { 235 };
                rgba[idx] = v;
                rgba[idx + 1] = v;
                rgba[idx + 2] = v;
                rgba[idx + 3] = 255;
            }
        }
        let mut img = RgbaImageData {
            size: PhysicalSize::new(64, 64),
            rgba,
        };

        let shapes = vec![AnnotationShape::BlurBrush {
            points: vec![LogicalPoint::new(32.0, 20.0), LogicalPoint::new(32.0, 44.0)],
            radius: 10.0,
        }];
        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes);

        // Along the sharp vertical edge at (32, 32), blur should soften 235 toward ~128.
        let mid = sample_pixel(&img.rgba, img.size, PhysicalPoint::new(32, 32)).unwrap();
        assert!(
            mid.r > 60 && mid.r < 200,
            "expected blurred edge pixel, got {mid:?}"
        );

        // Far outside the brush radius, pixels remain untouched.
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(4, 4)),
            Some(RgbaColor::new(20, 20, 20, 255))
        );
        assert_eq!(
            sample_pixel(&img.rgba, img.size, PhysicalPoint::new(60, 60)),
            Some(RgbaColor::new(235, 235, 235, 255))
        );
    }

    #[test]
    fn annotation_secondary_editing_hit_test_translate_endpoint_and_undo() {
        let mut stack = AnnotationStack::new();
        let red = RgbaColor::new(239, 68, 68, 255);
        let blue = RgbaColor::new(59, 130, 246, 255);

        stack.push(AnnotationShape::Rectangle {
            rect: LogicalRect::new(20.0, 20.0, 80.0, 60.0),
            color: red,
            stroke_width: 3.0,
            fill_mode: ShapeFillMode::None,
        });
        stack.push(AnnotationShape::Arrow {
            start: LogicalPoint::new(10.0, 120.0),
            end: LogicalPoint::new(90.0, 120.0),
            color: red,
            stroke_width: 3.0,
        });

        // Endpoint hit takes priority over body hit on Arrow.
        assert_eq!(
            stack.hit_test(LogicalPoint::new(90.0, 120.0), 7.0),
            Some((1, AnnotationHandle::End))
        );
        assert_eq!(
            stack.hit_test(LogicalPoint::new(50.0, 120.0), 7.0),
            Some((1, AnnotationHandle::Body))
        );
        // Outlined rectangle hits on border, misses hollow center.
        assert_eq!(
            stack.hit_test(LogicalPoint::new(20.0, 50.0), 7.0),
            Some((0, AnnotationHandle::Body))
        );
        assert_eq!(stack.hit_test(LogicalPoint::new(60.0, 50.0), 7.0), None);

        // Snapshot, edit endpoint + color, then undo/redo cleanly.
        stack.snapshot_for_edit();
        if let Some(shape) = stack.get_mut(1) {
            assert!(shape.set_endpoint(AnnotationHandle::End, LogicalPoint::new(130.0, 140.0)));
            assert!(shape.set_color(blue));
        }
        assert_eq!(
            stack.get(1),
            Some(&AnnotationShape::Arrow {
                start: LogicalPoint::new(10.0, 120.0),
                end: LogicalPoint::new(130.0, 140.0),
                color: blue,
                stroke_width: 3.0,
            })
        );
        assert!(stack.undo());
        assert_eq!(
            stack.get(1),
            Some(&AnnotationShape::Arrow {
                start: LogicalPoint::new(10.0, 120.0),
                end: LogicalPoint::new(90.0, 120.0),
                color: red,
                stroke_width: 3.0,
            })
        );
        assert!(stack.redo());

        // Delete and undo restores removed shape.
        assert!(stack.remove(0).is_some());
        assert_eq!(stack.items().len(), 1);
        assert!(stack.undo());
        assert_eq!(stack.items().len(), 2);
    }

    #[test]
    fn spotlight_unions_cutouts_and_supports_resize() {
        let mut img = RgbaImageData {
            size: crate::coords::PhysicalSize::new(80, 80),
            rgba: vec![200; 80 * 80 * 4],
        };
        let mut s1 = AnnotationShape::Spotlight {
            rect: LogicalRect::new(4.0, 4.0, 30.0, 30.0),
            dim_opacity: 0.5,
        };
        let s2 = AnnotationShape::Spotlight {
            rect: LogicalRect::new(44.0, 44.0, 20.0, 20.0),
            dim_opacity: 0.5,
        };
        assert_eq!(s1.tool_kind(), AnnotationTool::Spotlight);
        assert_eq!(
            s1.hit_test(LogicalPoint::new(34.0, 34.0), 4.0),
            Some(AnnotationHandle::End)
        );
        assert_eq!(
            s1.hit_test(LogicalPoint::new(19.0, 19.0), 4.0),
            Some(AnnotationHandle::Body)
        );
        assert!(s1.set_endpoint(AnnotationHandle::End, LogicalPoint::new(36.0, 36.0)));

        composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &[s1, s2]);

        // Inside spotlight 1 -> untouched (200).
        let idx_in1 = (19 * 80 + 19) * 4;
        assert_eq!(img.rgba[idx_in1], 200);
        // Inside spotlight 2 -> untouched (200).
        let idx_in2 = (54 * 80 + 54) * 4;
        assert_eq!(img.rgba[idx_in2], 200);
        // Outside both spotlights -> dimmed by 0.5 (~100).
        let idx_out = (2 * 80 + 2) * 4;
        assert!((98..=102).contains(&img.rgba[idx_out]));
    }

    #[test]
    fn constrain_shape_end_locks_square_circle_and_45deg_angles() {
        let start = LogicalPoint::new(100.0, 100.0);

        // Square / circle locks to larger delta and preserves quadrant signs.
        let sq = constrain_shape_end(
            AnnotationTool::Rectangle,
            start,
            LogicalPoint::new(180.0, 130.0),
        );
        assert_eq!(sq, LogicalPoint::new(180.0, 180.0));

        let neg_circle = constrain_shape_end(
            AnnotationTool::Ellipse,
            start,
            LogicalPoint::new(60.0, 20.0),
        );
        assert_eq!(neg_circle, LogicalPoint::new(20.0, 20.0));

        let mosaic_sq = constrain_shape_end(
            AnnotationTool::Mosaic,
            start,
            LogicalPoint::new(120.0, 50.0),
        );
        assert_eq!(mosaic_sq, LogicalPoint::new(150.0, 50.0));

        let spotlight_sq = constrain_shape_end(
            AnnotationTool::Spotlight,
            start,
            LogicalPoint::new(40.0, 120.0),
        );
        assert_eq!(spotlight_sq, LogicalPoint::new(40.0, 160.0));

        // Line / arrow snaps to nearest 45-degree angle preserving length.
        let horiz =
            constrain_shape_end(AnnotationTool::Line, start, LogicalPoint::new(200.0, 105.0));
        assert!((horiz.y - 100.0).abs() < 1e-6);
        assert!(horiz.x > 200.0);

        let diag = constrain_shape_end(
            AnnotationTool::Arrow,
            start,
            LogicalPoint::new(150.0, 145.0),
        );
        let dx = diag.x - start.x;
        let dy = diag.y - start.y;
        assert!((dx - dy).abs() < 1e-6);

        // Non-geometric tools pass through unchanged.
        let free = LogicalPoint::new(123.0, 456.0);
        assert_eq!(constrain_shape_end(AnnotationTool::Pen, start, free), free);
    }

    #[test]
    fn nudge_shape_translates_and_ignores_non_finite_deltas() {
        let mut rect = AnnotationShape::Rectangle {
            rect: LogicalRect::new(10.0, 20.0, 30.0, 40.0),
            color: RgbaColor::new(255, 0, 0, 255),
            stroke_width: 2.0,
            fill_mode: ShapeFillMode::None,
        };
        nudge_shape(&mut rect, -5.0, 12.0);
        assert_eq!(
            rect.bounding_box(),
            Some(LogicalRect::new(5.0, 32.0, 30.0, 40.0))
        );
        nudge_shape(&mut rect, f64::NAN, 10.0);
        assert_eq!(
            rect.bounding_box(),
            Some(LogicalRect::new(5.0, 32.0, 30.0, 40.0))
        );
    }
}
