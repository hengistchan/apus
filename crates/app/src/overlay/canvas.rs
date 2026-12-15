//! High-FPS NSH `Painter` rendering for the capture overlay:
//! - Dimmed backdrop with crisp Smart Snap / selection cutout
//! - 8-way resize handles & dimension badge
//! - All vector & redaction annotations (Rect, Ellipse, Line, Arrow, Pen,
//!   Highlighter, Step, Text, Mosaic/Brush, Blur/Brush, Spotlight)
//! - In-selection OCR text-box highlights & drag marquee
//! - 11×11 magnified pixel loupe with crosshair & HEX/RGB/HSL readout

use std::collections::HashSet;

use captr_core::annotation::{
    AnnotationShape, AnnotationTool, ShapeFillMode, arrow_head_wings,
    compute_loupe_layout_with_insets, contrasting_ink,
};
use captr_core::capture::CapturePhase;
use captr_core::coords::{
    LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalSize, SafeAreaInsets,
};
use captr_core::image::{
    PixelFormat, RgbaColor, extract_loupe_grid_with_format, sample_pixel_with_format,
};
use captr_core::ocr::OcrLayerState;
use nsh_core::canvas::{CanvasTextAlign, CanvasTextBaseline, FillRule, LineCap, LineJoin};
use nsh_core::prelude::{Bounds, Hsla, Painter, Radians, point, px, rgba, size};

use super::state::{ColorFormat, OcrUiState, OverlayController, normalize_signed_rect};
use crate::bridge::OverlayMode;

const LOUPE_RADIUS: i32 = 5; // 11x11 grid
const LOUPE_GRID_DIM: i32 = LOUPE_RADIUS * 2 + 1;
const LOUPE_CELL_PX: f32 = 12.0;
const LOUPE_GRID_PX: f32 = LOUPE_GRID_DIM as f32 * LOUPE_CELL_PX; // 132px
const LOUPE_PILL_H: f32 = 44.0;
const LOUPE_WIDGET_W: f64 = 132.0;
const LOUPE_WIDGET_H: f64 = 132.0 + 4.0 + 44.0;

#[inline]
fn to_hsla(c: RgbaColor) -> Hsla {
    let packed =
        (u32::from(c.r) << 24) | (u32::from(c.g) << 16) | (u32::from(c.b) << 8) | u32::from(c.a);
    rgba(packed).into()
}

#[inline]
fn to_hsla_alpha(c: RgbaColor, alpha: u8) -> Hsla {
    to_hsla(RgbaColor::new(c.r, c.g, c.b, alpha))
}

#[inline]
fn to_bounds(r: LogicalRect) -> Bounds<nsh_core::prelude::Points> {
    Bounds {
        origin: point(px(r.x as f32), px(r.y as f32)),
        size: size(px(r.width.max(0.0) as f32), px(r.height.max(0.0) as f32)),
    }
}

/// Builds the full NSH [`Painter`] display list for the current overlay frame.
///
/// Reads reactive signals from `ctrl` so NSH automatically repaints only when
/// pointer, selection, annotation, OCR, or loupe state changes.
#[must_use]
pub fn paint_overlay(ctrl: &OverlayController) -> Painter {
    let session = ctrl.session.get();
    let pointer_inside = ctrl.pointer_inside.get();
    let color_format = ctrl.color_format.get();
    let active_tool = ctrl.active_tool.get();
    let annotations = ctrl.annotations.get();
    let draft = ctrl.draft_shape.get();
    let selected_ann = ctrl.selected_annotation.get();
    let ocr_state = ctrl.ocr.get();
    let editing_text_idx = ctrl.text_edit.get().and_then(|t| t.editing_index);

    let display_w = ctrl.display.bounds.width;
    let display_h = ctrl.display.bounds.height;
    let display_rect = LogicalRect::new(0.0, 0.0, display_w, display_h);

    let mut p = Painter::new();

    // 1. Dimmed backdrop outside active highlight (selection or hovered Smart Snap).
    let highlight = session.active_highlight_rect();
    p = paint_dimmed_backdrop(p, display_rect, highlight);

    // 2. Selection & annotation layers.
    if let Some(sel) = session.selection() {
        let sel_rect = sel.rect();

        // 2a. Clip annotations to the active selection rectangle.
        p = p.save().begin_path().rect(to_bounds(sel_rect)).clip();

        // Spotlight dim layer (if any committed or draft Spotlight exists).
        p = paint_spotlights(p, sel_rect, annotations.items(), draft.as_ref());

        // Committed annotations (skipping text currently open in the inline editor).
        for (idx, shape) in annotations.items().iter().enumerate() {
            if editing_text_idx == Some(idx) {
                continue;
            }
            p = paint_annotation(
                p,
                shape.as_ref(),
                &ctrl.rgba_backdrop,
                ctrl.pixel_size,
                ctrl.display.scale_factor,
            );
        }

        // In-progress draft annotation.
        if let Some(ref draft_shape) = draft {
            p = paint_annotation(
                p,
                draft_shape,
                &ctrl.rgba_backdrop,
                ctrl.pixel_size,
                ctrl.display.scale_factor,
            );
        }

        // Selected annotation bounding box & endpoint handles.
        if let Some(idx) = selected_ann
            && let Some(shape) = annotations.get(idx)
        {
            p = paint_selected_annotation_chrome(p, shape);
        }

        // In-selection OCR text layer.
        if let OcrUiState::Ready(ref layer) = ocr_state {
            p = paint_ocr_layer(p, layer);
        }

        p = p.restore();

        // 2b. Crisp selection border, 8-way resize handles, and dimension badge.
        let (border_color, handle_stroke) = if ctrl.mode == OverlayMode::Record {
            (rgba(0xFF3B30FF).into(), rgba(0xFF3B30FF).into())
        } else {
            (rgba(0x38BDF8FF).into(), rgba(0x0284C7FF).into())
        };
        let show_handles = session.phase() == CapturePhase::Selected
            && active_tool == AnnotationTool::Select
            && matches!(ocr_state, OcrUiState::Idle);
        p = paint_selection_chrome(
            p,
            sel_rect,
            border_color,
            handle_stroke,
            show_handles,
            ctrl.display.scale_factor,
            ctrl.safe_area_insets(),
        );
    } else if let Some(snap) = session.hovered_snap() {
        // Smart Snap highlight border (`#60A5FA` @ 93% alpha, 1px).
        let hover_border: Hsla = if ctrl.mode == OverlayMode::Record {
            rgba(0xFF3B30EE).into()
        } else {
            rgba(0x60A5FAEE).into()
        };
        p = p
            .save()
            .stroke_color(hover_border)
            .line_width(px(1.0))
            .stroke_rect(to_bounds(snap))
            .restore();
    }

    // 3. Circular 11x11 Pixel Loupe when hovering or actively dragging/resizing a selection.
    let show_loupe = pointer_inside
        && matches!(
            session.phase(),
            CapturePhase::HoverSnap
                | CapturePhase::DraggingNew { .. }
                | CapturePhase::ResizingSelection { .. }
        );
    if show_loupe {
        p = paint_pixel_loupe(
            p,
            session.cursor(),
            session.cursor_physical(),
            LogicalSize::new(display_w, display_h),
            ctrl.safe_area_insets(),
            &ctrl.rgba_backdrop,
            ctrl.pixel_size,
            color_format,
        );
    }

    p
}

fn paint_dimmed_backdrop(
    p: Painter,
    display_rect: LogicalRect,
    cutout: Option<LogicalRect>,
) -> Painter {
    let dim: Hsla = rgba(0x00000073).into();
    if let Some(hole) = cutout {
        p.save()
            .fill_color(dim)
            .begin_path()
            .rect(to_bounds(display_rect))
            .rect(to_bounds(hole))
            .fill_with(FillRule::EvenOdd)
            .restore()
    } else {
        p.save()
            .fill_color(dim)
            .fill_rect(
                px(display_rect.x as f32),
                px(display_rect.y as f32),
                px(display_rect.width as f32),
                px(display_rect.height as f32),
            )
            .restore()
    }
}

fn paint_selection_chrome(
    mut p: Painter,
    sel: LogicalRect,
    border_color: Hsla,
    handle_stroke: Hsla,
    show_handles: bool,
    scale_factor: f64,
    safe_area: SafeAreaInsets,
) -> Painter {
    // Crisp 1px selection border (`#38BDF8` in screenshot mode).
    p = p
        .save()
        .stroke_color(border_color)
        .line_width(px(1.0))
        .stroke_rect(to_bounds(sel));

    if show_handles {
        let cx = sel.x + sel.width * 0.5;
        let cy = sel.y + sel.height * 0.5;
        let handles = [
            (sel.x, sel.y),
            (cx, sel.y),
            (sel.max_x(), sel.y),
            (sel.max_x(), cy),
            (sel.max_x(), sel.max_y()),
            (cx, sel.max_y()),
            (sel.x, sel.max_y()),
            (sel.x, cy),
        ];
        const HANDLE_R: f32 = 3.5;
        for (hx, hy) in handles {
            let hx = hx as f32;
            let hy = hy as f32;
            // Subtle drop shadow halo behind each anchor dot.
            p = p
                .begin_path()
                .arc(
                    px(hx),
                    px(hy + 0.75),
                    px(HANDLE_R + 0.5),
                    Radians(0.0),
                    Radians(std::f32::consts::TAU),
                )
                .fill_color(rgba(0x0000004D))
                .fill();

            // Crisp 3.5px white dot with 1px `#0284C7` stroke.
            p = p
                .begin_path()
                .arc(
                    px(hx),
                    px(hy),
                    px(HANDLE_R),
                    Radians(0.0),
                    Radians(std::f32::consts::TAU),
                )
                .fill_color(rgba(0xFFFFFFFF))
                .fill()
                .stroke_color(handle_stroke)
                .line_width(px(1.0))
                .stroke();
        }
    }

    // Dimension badge (W × H in physical pixels), respecting top safe-area inset.
    let phys_w = (sel.width * scale_factor).round().max(1.0) as u32;
    let phys_h = (sel.height * scale_factor).round().max(1.0) as u32;
    let label = format!("{phys_w} × {phys_h}");
    let badge_w = (label.len() as f32 * 7.0 + 16.0).max(74.0);
    let badge_h = 22.0_f32;
    let min_badge_y = (safe_area.top + 8.0).max(8.0) as f32;
    let badge_x = sel.x as f32;
    let badge_y = if sel.y as f32 >= min_badge_y + badge_h + 6.0 {
        sel.y as f32 - badge_h - 6.0
    } else {
        (sel.y as f32 + 8.0).max(min_badge_y)
    };
    let badge_rect = Bounds {
        origin: point(px(badge_x), px(badge_y)),
        size: size(px(badge_w), px(badge_h)),
    };

    p.begin_path()
        .round_rect(badge_rect, px(5.0))
        .fill_color(rgba(0x18181BE6))
        .fill()
        .stroke_color(rgba(0xFFFFFF24))
        .line_width(px(1.0))
        .stroke()
        .font("500 11px -apple-system")
        .fill_color(rgba(0xF4F4F5FF))
        .text_align(CanvasTextAlign::Center)
        .text_baseline(CanvasTextBaseline::Middle)
        .fill_text(
            &label,
            px(badge_x + badge_w * 0.5),
            px(badge_y + badge_h * 0.5),
        )
        .restore()
}

fn paint_spotlights(
    mut p: Painter,
    sel_rect: LogicalRect,
    committed: &[std::sync::Arc<AnnotationShape>],
    draft: Option<&AnnotationShape>,
) -> Painter {
    let mut holes: Vec<LogicalRect> = Vec::new();
    let mut dim_opacity: f64 = 0.0;

    for shape in committed {
        if let AnnotationShape::Spotlight {
            rect,
            dim_opacity: d,
        } = shape.as_ref()
        {
            holes.push(*rect);
            dim_opacity = dim_opacity.max(*d);
        }
    }
    if let Some(AnnotationShape::Spotlight {
        rect,
        dim_opacity: d,
    }) = draft
    {
        let norm = normalize_signed_rect(*rect);
        if norm.width >= 2.0 && norm.height >= 2.0 {
            holes.push(norm);
            dim_opacity = dim_opacity.max(*d);
        }
    }
    if holes.is_empty() {
        return p;
    }

    let alpha = (dim_opacity.clamp(0.15, 0.85) * 255.0).round() as u8;
    p = p
        .save()
        .fill_color(to_hsla_alpha(RgbaColor::new(0, 0, 0, 255), alpha))
        .begin_path()
        .rect(to_bounds(sel_rect));
    for hole in &holes {
        p = p.rect(to_bounds(*hole));
    }
    p = p.fill_with(FillRule::EvenOdd);

    // Subtle bright frame around each spotlight cutout.
    p = p.stroke_color(rgba(0xFFFFFF66)).line_width(px(1.0));
    for hole in &holes {
        p = p.stroke_rect(to_bounds(*hole));
    }
    p.restore()
}

fn paint_annotation(
    mut p: Painter,
    shape: &AnnotationShape,
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    scale_factor: f64,
) -> Painter {
    match shape {
        AnnotationShape::Rectangle {
            rect,
            color,
            stroke_width,
            fill_mode,
        } => {
            let norm = normalize_signed_rect(*rect);
            p = p.save();
            match fill_mode {
                ShapeFillMode::None => {}
                ShapeFillMode::Translucent => {
                    p = p
                        .fill_color(to_hsla_alpha(*color, fill_mode.fill_alpha()))
                        .fill_rect(
                            px(norm.x as f32),
                            px(norm.y as f32),
                            px(norm.width as f32),
                            px(norm.height as f32),
                        );
                }
                ShapeFillMode::Solid => {
                    p = p.fill_color(to_hsla(*color)).fill_rect(
                        px(norm.x as f32),
                        px(norm.y as f32),
                        px(norm.width as f32),
                        px(norm.height as f32),
                    );
                }
            }
            p.stroke_color(to_hsla(*color))
                .line_width(px(*stroke_width as f32))
                .line_join(LineJoin::Miter)
                .stroke_rect(to_bounds(norm))
                .restore()
        }
        AnnotationShape::Ellipse {
            rect,
            color,
            stroke_width,
            fill_mode,
        } => {
            let norm = normalize_signed_rect(*rect);
            let rx = (norm.width * 0.5).max(0.5);
            let ry = (norm.height * 0.5).max(0.5);
            let cx = norm.x + rx;
            let cy = norm.y + ry;
            p = p.save().begin_path().ellipse(
                point(px(cx as f32), px(cy as f32)),
                size(px(rx as f32), px(ry as f32)),
                Radians(0.0),
                Radians(0.0),
                Radians(std::f32::consts::TAU),
                false,
            );
            match fill_mode {
                ShapeFillMode::None => {}
                ShapeFillMode::Translucent => {
                    p = p
                        .fill_color(to_hsla_alpha(*color, fill_mode.fill_alpha()))
                        .fill();
                }
                ShapeFillMode::Solid => {
                    p = p.fill_color(to_hsla(*color)).fill();
                }
            }
            p.stroke_color(to_hsla(*color))
                .line_width(px(*stroke_width as f32))
                .stroke()
                .restore()
        }
        AnnotationShape::Line {
            start,
            end,
            color,
            stroke_width,
        } => p
            .save()
            .stroke_color(to_hsla(*color))
            .line_width(px(*stroke_width as f32))
            .line_cap(LineCap::Round)
            .begin_path()
            .move_to(px(start.x as f32), px(start.y as f32))
            .line_to(px(end.x as f32), px(end.y as f32))
            .stroke()
            .restore(),
        AnnotationShape::Arrow {
            start,
            end,
            color,
            stroke_width,
        } => paint_arrow(p, *start, *end, *color, *stroke_width),
        AnnotationShape::Freehand {
            points,
            color,
            stroke_width,
        } => paint_polyline(p, points, to_hsla(*color), *stroke_width as f32),
        AnnotationShape::Highlighter {
            points,
            color,
            stroke_width,
        } => {
            let hl_color = to_hsla_alpha(*color, 96);
            paint_polyline(p, points, hl_color, *stroke_width as f32)
        }
        AnnotationShape::Numbered {
            center,
            target,
            number,
            color,
            radius,
        } => {
            p = p.save();
            if let Some(tip) = target {
                p = paint_arrow(p, *center, *tip, *color, (*radius * 0.22).max(2.5));
            }
            let ink = contrasting_ink(*color);
            let font_px = (*radius * 1.15).round().max(11.0) as u32;
            p.begin_path()
                .arc(
                    px(center.x as f32),
                    px(center.y as f32),
                    px(*radius as f32),
                    Radians(0.0),
                    Radians(std::f32::consts::TAU),
                )
                .fill_color(to_hsla(*color))
                .fill()
                .stroke_color(rgba(0xFFFFFFCC))
                .line_width(px(1.5))
                .stroke()
                .font(&format!("700 {font_px}px -apple-system"))
                .fill_color(to_hsla(ink))
                .text_align(CanvasTextAlign::Center)
                .text_baseline(CanvasTextBaseline::Middle)
                .fill_text(
                    &number.to_string(),
                    px(center.x as f32),
                    px(center.y as f32),
                )
                .restore()
        }
        AnnotationShape::Text {
            position,
            text,
            color,
            font_size,
        } => {
            let font_px = font_size.round().max(10.0) as u32;
            let line_h = (*font_size * 1.35) as f32;
            p = p
                .save()
                .font(&format!("600 {font_px}px -apple-system"))
                .text_align(CanvasTextAlign::Left)
                .text_baseline(CanvasTextBaseline::Top)
                .shadow(rgba(0x00000080), px(2.0), point(px(0.0), px(1.0)))
                .fill_color(to_hsla(*color));
            for (line_idx, line) in text.split('\n').enumerate() {
                let y = position.y as f32 + line_idx as f32 * line_h;
                p = p.fill_text(line, px(position.x as f32), px(y));
            }
            p.restore()
        }
        AnnotationShape::Mosaic { rect, block_size } => {
            let norm = normalize_signed_rect(*rect);
            paint_mosaic_rect(
                p,
                norm,
                *block_size,
                rgba_backdrop,
                pixel_size,
                scale_factor,
            )
        }
        AnnotationShape::MosaicBrush {
            points,
            block_size,
            radius,
        } => paint_mosaic_brush(
            p,
            points,
            *block_size,
            *radius,
            rgba_backdrop,
            pixel_size,
            scale_factor,
        ),
        AnnotationShape::BlurRect { rect, blur_radius } => {
            let norm = normalize_signed_rect(*rect);
            // Smooth multi-sample cell approximation for 120fps preview; full Gaussian
            // blur runs on export via `composite_annotations`.
            let cell = (*blur_radius).clamp(4, 14);
            paint_blur_rect_preview(p, norm, cell, rgba_backdrop, pixel_size, scale_factor)
        }
        AnnotationShape::BlurBrush { points, radius } => {
            let cell = (*radius * 0.45).round().clamp(5.0, 12.0) as u32;
            paint_mosaic_brush(
                p,
                points,
                cell,
                *radius,
                rgba_backdrop,
                pixel_size,
                scale_factor,
            )
        }
        AnnotationShape::Spotlight { .. } => {
            // Rendered collectively in `paint_spotlights`.
            p
        }
    }
}

fn paint_arrow(
    p: Painter,
    start: LogicalPoint,
    end: LogicalPoint,
    color: RgbaColor,
    stroke_width: f64,
) -> Painter {
    let col = to_hsla(color);
    let mut p = p
        .save()
        .stroke_color(col)
        .fill_color(col)
        .line_width(px(stroke_width as f32))
        .line_cap(LineCap::Round)
        .line_join(LineJoin::Round);

    let len = ((end.x - start.x).powi(2) + (end.y - start.y).powi(2)).sqrt();
    if len >= 2.0 {
        let (wing_l, wing_r) = arrow_head_wings(start, end, stroke_width);
        // Shorten shaft slightly so it meets the arrowhead base cleanly.
        let base_x = (wing_l.x + wing_r.x) * 0.5;
        let base_y = (wing_l.y + wing_r.y) * 0.5;
        p = p
            .begin_path()
            .move_to(px(start.x as f32), px(start.y as f32))
            .line_to(px(base_x as f32), px(base_y as f32))
            .stroke()
            .begin_path()
            .move_to(px(end.x as f32), px(end.y as f32))
            .line_to(px(wing_l.x as f32), px(wing_l.y as f32))
            .line_to(px(wing_r.x as f32), px(wing_r.y as f32))
            .close_path()
            .fill();
    } else {
        p = p
            .begin_path()
            .move_to(px(start.x as f32), px(start.y as f32))
            .line_to(px(end.x as f32), px(end.y as f32))
            .stroke();
    }
    p.restore()
}

fn paint_polyline(p: Painter, points: &[LogicalPoint], color: Hsla, stroke_width: f32) -> Painter {
    let Some(first) = points.first() else {
        return p;
    };
    let mut p = p
        .save()
        .stroke_color(color)
        .line_width(px(stroke_width))
        .line_cap(LineCap::Round)
        .line_join(LineJoin::Round)
        .begin_path()
        .move_to(px(first.x as f32), px(first.y as f32));
    for pt in &points[1..] {
        p = p.line_to(px(pt.x as f32), px(pt.y as f32));
    }
    p.stroke().restore()
}

fn paint_mosaic_rect(
    mut p: Painter,
    rect: LogicalRect,
    block_size: u32,
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    scale_factor: f64,
) -> Painter {
    let step = f64::from(block_size.max(4));
    if rect.width < 1.0 || rect.height < 1.0 {
        return p;
    }
    p = p.save().begin_path().rect(to_bounds(rect)).clip();
    let start_x = (rect.x / step).floor() as i32;
    let end_x = (rect.max_x() / step).ceil() as i32;
    let start_y = (rect.y / step).floor() as i32;
    let end_y = (rect.max_y() / step).ceil() as i32;

    for gy in start_y..end_y {
        let cy = (f64::from(gy) + 0.5) * step;
        let py = (cy * scale_factor).round() as i32;
        for gx in start_x..end_x {
            let cx = (f64::from(gx) + 0.5) * step;
            let px_coord = (cx * scale_factor).round() as i32;
            if let Some(color) = sample_pixel_with_format(
                rgba_backdrop,
                pixel_size,
                PixelFormat::Rgba8,
                PhysicalPoint::new(px_coord, py),
            ) {
                p = p.fill_color(to_hsla(color)).fill_rect(
                    px((f64::from(gx) * step) as f32),
                    px((f64::from(gy) * step) as f32),
                    px(step as f32 + 0.5),
                    px(step as f32 + 0.5),
                );
            }
        }
    }
    p.restore()
}

fn paint_blur_rect_preview(
    mut p: Painter,
    rect: LogicalRect,
    cell_size: u32,
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    scale_factor: f64,
) -> Painter {
    let step = f64::from(cell_size.max(4));
    if rect.width < 1.0 || rect.height < 1.0 {
        return p;
    }
    p = p.save().begin_path().rect(to_bounds(rect)).clip();
    let start_x = (rect.x / step).floor() as i32;
    let end_x = (rect.max_x() / step).ceil() as i32;
    let start_y = (rect.y / step).floor() as i32;
    let end_y = (rect.max_y() / step).ceil() as i32;

    for gy in start_y..end_y {
        let cy = (f64::from(gy) + 0.5) * step;
        for gx in start_x..end_x {
            let cx = (f64::from(gx) + 0.5) * step;
            let avg = sample_5pt_average(
                rgba_backdrop,
                pixel_size,
                cx * scale_factor,
                cy * scale_factor,
                step * scale_factor * 0.75,
            );
            p = p.fill_color(to_hsla(avg)).fill_rect(
                px((f64::from(gx) * step) as f32),
                px((f64::from(gy) * step) as f32),
                px(step as f32 + 0.5),
                px(step as f32 + 0.5),
            );
        }
    }
    p.restore()
}

fn sample_5pt_average(
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    cx: f64,
    cy: f64,
    spread: f64,
) -> RgbaColor {
    let offsets = [
        (0.0, 0.0),
        (-spread, 0.0),
        (spread, 0.0),
        (0.0, -spread),
        (0.0, spread),
    ];
    let (mut r, mut g, mut b, mut count) = (0_u32, 0_u32, 0_u32, 0_u32);
    for (ox, oy) in offsets {
        let pt = PhysicalPoint::new((cx + ox).round() as i32, (cy + oy).round() as i32);
        if let Some(c) = sample_pixel_with_format(rgba_backdrop, pixel_size, PixelFormat::Rgba8, pt)
        {
            r += u32::from(c.r);
            g += u32::from(c.g);
            b += u32::from(c.b);
            count += 1;
        }
    }
    if let (Some(r_avg), Some(g_avg), Some(b_avg)) = (
        r.checked_div(count),
        g.checked_div(count),
        b.checked_div(count),
    ) {
        RgbaColor::new(r_avg as u8, g_avg as u8, b_avg as u8, 255)
    } else {
        RgbaColor::new(128, 128, 128, 255)
    }
}

fn paint_mosaic_brush(
    mut p: Painter,
    points: &[LogicalPoint],
    block_size: u32,
    radius: f64,
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    scale_factor: f64,
) -> Painter {
    if points.is_empty() {
        return p;
    }
    let step = f64::from(block_size.max(4));
    let mut cells: HashSet<(i32, i32)> = HashSet::new();
    let rad_cells = (radius / step).ceil() as i32;

    for pt in points {
        let gcx = (pt.x / step).floor() as i32;
        let gcy = (pt.y / step).floor() as i32;
        for dy in -rad_cells..=rad_cells {
            for dx in -rad_cells..=rad_cells {
                let gx = gcx + dx;
                let gy = gcy + dy;
                let cell_cx = (f64::from(gx) + 0.5) * step;
                let cell_cy = (f64::from(gy) + 0.5) * step;
                let d2 = (cell_cx - pt.x).powi(2) + (cell_cy - pt.y).powi(2);
                if d2 <= radius * radius {
                    cells.insert((gx, gy));
                }
            }
        }
    }

    p = p.save();
    for (gx, gy) in cells {
        let cx = (f64::from(gx) + 0.5) * step;
        let cy = (f64::from(gy) + 0.5) * step;
        if let Some(color) = sample_pixel_with_format(
            rgba_backdrop,
            pixel_size,
            PixelFormat::Rgba8,
            PhysicalPoint::new(
                (cx * scale_factor).round() as i32,
                (cy * scale_factor).round() as i32,
            ),
        ) {
            p = p.fill_color(to_hsla(color)).fill_rect(
                px((f64::from(gx) * step) as f32),
                px((f64::from(gy) * step) as f32),
                px(step as f32 + 0.5),
                px(step as f32 + 0.5),
            );
        }
    }
    p.restore()
}

fn paint_selected_annotation_chrome(mut p: Painter, shape: &AnnotationShape) -> Painter {
    p = p.save();
    if let Some(bbox) = shape.bounding_box() {
        const PAD: f64 = 4.0;
        let outline = to_bounds(LogicalRect::new(
            bbox.x - PAD,
            bbox.y - PAD,
            bbox.width.max(4.0) + PAD * 2.0,
            bbox.height.max(4.0) + PAD * 2.0,
        ));
        p = p
            .begin_path()
            .round_rect(outline, px(3.0))
            .fill_color(rgba(0x38BDF814))
            .fill()
            .stroke_color(rgba(0x38BDF8D9))
            .line_width(px(1.0))
            .stroke();
    }
    const HANDLE_R: f32 = 4.0;
    for (_, anchor) in shape.endpoint_handles() {
        let ax = anchor.x as f32;
        let ay = anchor.y as f32;
        p = p
            .begin_path()
            .arc(
                px(ax),
                px(ay + 0.75),
                px(HANDLE_R + 0.5),
                Radians(0.0),
                Radians(std::f32::consts::TAU),
            )
            .fill_color(rgba(0x00000059))
            .fill()
            .begin_path()
            .arc(
                px(ax),
                px(ay),
                px(HANDLE_R),
                Radians(0.0),
                Radians(std::f32::consts::TAU),
            )
            .fill_color(rgba(0xFFFFFFFF))
            .fill()
            .stroke_color(rgba(0x0284C7FF))
            .line_width(px(1.0))
            .stroke();
    }
    p.restore()
}

fn paint_ocr_layer(mut p: Painter, layer: &OcrLayerState) -> Painter {
    p = p.save();
    for (idx, item) in layer.boxes().iter().enumerate() {
        let is_selected = layer.is_selected(idx);
        let is_hovered = layer.hovered_index() == Some(idx);
        let (fill, stroke) = if is_selected {
            (rgba(0x0A84FF59), rgba(0x0A84FFFF))
        } else if is_hovered {
            (rgba(0x0A84FF33), rgba(0x0A84FFCC))
        } else {
            (rgba(0xFFFFFF24), rgba(0xFFFFFF66))
        };
        let b = to_bounds(item.bounds);
        p = p
            .begin_path()
            .round_rect(b, px(3.0))
            .fill_color(fill)
            .fill()
            .stroke_color(stroke)
            .line_width(px(1.0))
            .stroke();
    }
    if let Some(marquee) = layer.marquee() {
        let b = to_bounds(marquee);
        p = p
            .fill_color(rgba(0x0A84FF26))
            .fill_rect(b.origin.x, b.origin.y, b.size.width, b.size.height)
            .stroke_color(rgba(0x0A84FFFF))
            .line_width(px(1.0))
            .stroke_rect(b);
    }
    p.restore()
}

#[allow(clippy::too_many_arguments)]
fn paint_pixel_loupe(
    mut p: Painter,
    cursor: LogicalPoint,
    cursor_phys: PhysicalPoint,
    display_size: LogicalSize,
    safe_area: SafeAreaInsets,
    rgba_backdrop: &[u8],
    pixel_size: PhysicalSize,
    color_format: ColorFormat,
) -> Painter {
    let layout = compute_loupe_layout_with_insets(
        cursor,
        display_size,
        LogicalSize::new(LOUPE_WIDGET_W, LOUPE_WIDGET_H),
        safe_area,
    );
    let ox = layout.rect.x as f32;
    let oy = layout.rect.y as f32;
    let loupe_r = LOUPE_GRID_PX * 0.5;
    let cx = ox + loupe_r;
    let cy = oy + loupe_r;

    let grid = extract_loupe_grid_with_format(
        rgba_backdrop,
        pixel_size,
        PixelFormat::Rgba8,
        cursor_phys,
        LOUPE_RADIUS,
    );
    let center_idx = (LOUPE_RADIUS * LOUPE_GRID_DIM + LOUPE_RADIUS) as usize;
    let center_color = grid
        .get(center_idx)
        .copied()
        .unwrap_or_else(|| RgbaColor::new(0, 0, 0, 255));

    // Subtle circular drop shadow halo behind the loupe lens.
    p = p
        .save()
        .begin_path()
        .arc(
            px(cx),
            px(cy + 2.0),
            px(loupe_r + 1.5),
            Radians(0.0),
            Radians(std::f32::consts::TAU),
        )
        .fill_color(rgba(0x0000004D))
        .fill()
        .restore();

    // Circular clip for the magnified 11×11 pixel grid.
    p = p
        .save()
        .begin_path()
        .arc(
            px(cx),
            px(cy),
            px(loupe_r),
            Radians(0.0),
            Radians(std::f32::consts::TAU),
        )
        .clip();

    for row in 0..LOUPE_GRID_DIM {
        for col in 0..LOUPE_GRID_DIM {
            let idx = (row * LOUPE_GRID_DIM + col) as usize;
            let c = grid
                .get(idx)
                .copied()
                .unwrap_or_else(|| RgbaColor::new(0, 0, 0, 255));
            p = p.fill_color(to_hsla(c)).fill_rect(
                px(ox + col as f32 * LOUPE_CELL_PX),
                px(oy + row as f32 * LOUPE_CELL_PX),
                px(LOUPE_CELL_PX + 0.5),
                px(LOUPE_CELL_PX + 0.5),
            );
        }
    }

    // Subtle pixel grid hairlines inside the circular lens.
    p = p
        .stroke_color(rgba(0xFFFFFF22))
        .line_width(px(0.5))
        .begin_path();
    for i in 1..LOUPE_GRID_DIM {
        let offset = i as f32 * LOUPE_CELL_PX;
        p = p
            .move_to(px(ox + offset), px(oy))
            .line_to(px(ox + offset), px(oy + LOUPE_GRID_PX))
            .move_to(px(ox), px(oy + offset))
            .line_to(px(ox + LOUPE_GRID_PX), px(oy + offset));
    }
    p = p.stroke();

    // Centered pixel crosshair highlight (high-contrast dual stroke).
    let center_x = ox + LOUPE_RADIUS as f32 * LOUPE_CELL_PX;
    let center_y = oy + LOUPE_RADIUS as f32 * LOUPE_CELL_PX;
    p = p
        .stroke_color(rgba(0x00000080))
        .line_width(px(2.5))
        .stroke_rect(Bounds {
            origin: point(px(center_x), px(center_y)),
            size: size(px(LOUPE_CELL_PX), px(LOUPE_CELL_PX)),
        })
        .stroke_color(rgba(0x38BDF8FF))
        .line_width(px(1.5))
        .stroke_rect(Bounds {
            origin: point(px(center_x), px(center_y)),
            size: size(px(LOUPE_CELL_PX), px(LOUPE_CELL_PX)),
        })
        .restore();

    // Crisp circular outer border ring (dark outer hairline + bright inner ring).
    p = p
        .save()
        .begin_path()
        .arc(
            px(cx),
            px(cy),
            px(loupe_r + 0.5),
            Radians(0.0),
            Radians(std::f32::consts::TAU),
        )
        .stroke_color(rgba(0x00000066))
        .line_width(px(1.5))
        .stroke()
        .begin_path()
        .arc(
            px(cx),
            px(cy),
            px(loupe_r - 0.5),
            Radians(0.0),
            Radians(std::f32::consts::TAU),
        )
        .stroke_color(rgba(0xFFFFFFCC))
        .line_width(px(1.5))
        .stroke();

    // Readout pill beneath the circular loupe.
    let pill_y = oy + LOUPE_GRID_PX + 4.0;
    let pill_bounds = Bounds {
        origin: point(px(ox), px(pill_y)),
        size: size(px(LOUPE_GRID_PX), px(LOUPE_PILL_H)),
    };
    let color_str = color_format.format(center_color);
    let coords_str = format!(
        "{}, {}  ·  {}",
        cursor_phys.x.max(0),
        cursor_phys.y.max(0),
        color_format.tag()
    );

    p = p
        .begin_path()
        .round_rect(pill_bounds, px(7.0))
        .fill_color(rgba(0x18181BEB))
        .fill()
        .stroke_color(rgba(0xFFFFFF24))
        .line_width(px(1.0))
        .stroke()
        // Color swatch dot
        .begin_path()
        .round_rect(
            Bounds {
                origin: point(px(ox + 8.0), px(pill_y + 8.0)),
                size: size(px(10.0), px(10.0)),
            },
            px(3.0),
        )
        .fill_color(to_hsla(center_color))
        .fill()
        .stroke_color(rgba(0xFFFFFF4D))
        .line_width(px(0.75))
        .stroke()
        // Formatted color value
        .font("600 10px Menlo")
        .fill_color(rgba(0xF4F4F5FF))
        .text_align(CanvasTextAlign::Left)
        .text_baseline(CanvasTextBaseline::Top)
        .fill_text(&color_str, px(ox + 23.0), px(pill_y + 7.0))
        // Coordinates + hint
        .font("400 9px -apple-system")
        .fill_color(rgba(0xA1A1AAFF))
        .fill_text(&coords_str, px(ox + 8.0), px(pill_y + 24.0))
        .restore();

    p
}
