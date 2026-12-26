//! Asynchronous Mosaic / Gaussian Blur live preview and GPU/CPU hybrid compositing.
//!
//! Renders real macOS Core Image `CIGaussianBlur` / `CIPixellate` (with CPU
//! fallback from `apus-core`) into an `ImageSrc::rgba` texture positioned at
//! the tight visible bounding rectangle so live previews match exported PNGs
//! pixel-for-pixel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use apus_core::annotation::{AnnotationShape, composite_annotations};
use apus_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use apus_core::image::{PixelFormat, RgbaImageData, crop_to_rgba};
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{Signal, batch, blocking, px, set_timeout, size};

use super::state::OverlayController;

/// Minimum interval between non-forced blur preview jobs while dragging (~30 Hz
/// to avoid NSH/CoreImage texture churn; mouse-up `force` renders full-res at once).
const BLUR_PREVIEW_THROTTLE: Duration = Duration::from_millis(33);

/// Dirty-rect edge threshold (physical pixels) above which live blur/mosaic
/// previews downsample 2x (75% memory reduction; export still renders full-res).
const BLUR_PREVIEW_HALF_RES_THRESHOLD: u32 = 640;

/// Dirty-rect edge threshold (physical pixels) above which live blur/mosaic
/// previews downsample 4x (93.75% memory reduction; export still renders full-res).
const BLUR_PREVIEW_QUARTER_RES_THRESHOLD: u32 = 1_280;

/// Live GPU/CPU-composited Mosaic & Gaussian Blur preview texture.
#[derive(Clone, PartialEq)]
pub struct BlurPreviewTexture {
    /// Display-local logical rectangle where `image` should be placed.
    pub rect: LogicalRect,
    /// Lossless straight RGBA8 preview image sized to `rect`.
    pub image: ImageSrc,
}

/// Persistent cached layer for one disjoint committed blur/mosaic cluster.
#[derive(Debug, Clone, PartialEq)]
pub struct BlurPreviewLayer {
    /// Stable monotonic layer key so NSH keeps unchanged `CALayer`s mounted.
    pub id: u64,
    /// Display-local logical rectangle where `image` should be placed.
    pub rect: LogicalRect,
    /// Lossless straight RGBA8 preview image sized to `rect`.
    pub image: ImageSrc,
}

/// Coalescing and generation state for background blur preview jobs.
#[derive(Debug, Default)]
pub struct BlurPreviewState {
    pub(crate) seq: u64,
    pub(crate) running: bool,
    pub(crate) pending: bool,
    pub(crate) pending_force: bool,
    pub(crate) trailing_scheduled: bool,
    pub(crate) active_drag_divisor: usize,
    pub(crate) last_at: Option<Instant>,
    pub(crate) next_layer_id: u64,
    pub(crate) cached_committed: Vec<(String, BlurPreviewLayer)>,
}

/// Returns `true` when `shape` is a pixel-redaction annotation (`Mosaic`,
/// `MosaicBrush`, `BlurRect`, or `BlurBrush`).
#[must_use]
pub const fn is_mosaic_or_blur(shape: &AnnotationShape) -> bool {
    matches!(
        shape,
        AnnotationShape::Mosaic { .. }
            | AnnotationShape::MosaicBrush { .. }
            | AnnotationShape::BlurRect { .. }
            | AnnotationShape::BlurBrush { .. }
    )
}

/// Composites annotations using Core Image GPU acceleration (`CIGaussianBlur` /
/// `CIPixellate`) for contiguous blur/mosaic runs and `apus-core` CPU for
/// vector/spotlight shapes, preserving exact Z-order and falling back to CPU
/// automatically on non-GPU platforms.
pub fn composite_annotations_hybrid(
    image: &mut RgbaImageData,
    format: PixelFormat,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    if annotations.is_empty() {
        return;
    }
    if !annotations.iter().any(is_mosaic_or_blur) {
        composite_annotations(image, selection_origin, scale_factor, annotations);
        return;
    }

    let mut idx = 0;
    while idx < annotations.len() {
        let start = idx;
        let run_is_filter = is_mosaic_or_blur(&annotations[idx]);
        while idx < annotations.len() && is_mosaic_or_blur(&annotations[idx]) == run_is_filter {
            idx += 1;
        }
        let slice = &annotations[start..idx];
        if run_is_filter {
            if !apus_platform::composite_blur_mosaic_gpu(
                image,
                format,
                selection_origin,
                scale_factor,
                slice,
            ) {
                composite_annotations(image, selection_origin, scale_factor, slice);
            }
        } else {
            composite_annotations(image, selection_origin, scale_factor, slice);
        }
    }
}

/// Crops `rect` from a tightly packed RGBA8 frame directly into a `divisor`x
/// box-averaged downsampled RGBA8 buffer (zero full-res intermediate copy).
fn crop_to_rgba_downsampled(
    src_rgba: &[u8],
    frame_size: PhysicalSize,
    rect: PhysicalRect,
    divisor: usize,
) -> Option<RgbaImageData> {
    let div = divisor.max(1);
    let fw = frame_size.width as usize;
    let fh = frame_size.height as usize;
    if fw == 0 || fh == 0 || src_rgba.len() < fw.saturating_mul(fh).saturating_mul(4) {
        return None;
    }
    let rx = (rect.x as usize).min(fw);
    let ry = (rect.y as usize).min(fh);
    let rw = (rect.width as usize).min(fw.saturating_sub(rx));
    let rh = (rect.height as usize).min(fh.saturating_sub(ry));
    // Floor to whole `div`-sized blocks so both axes downsample by the exact
    // same factor (`scale_x == scale_y`), eliminating vertical drift at high divisors.
    let dst_w = (rw / div).max(1);
    let dst_h = (rh / div).max(1);
    let src_row_bytes = fw * 4;
    let mut out = vec![0_u8; dst_w * dst_h * 4];
    let samples = (div * div) as u32;
    let half_samples = samples / 2;

    for dy in 0..dst_h {
        let sy_base = ry + dy * div;
        let dst_row = &mut out[dy * dst_w * 4..(dy + 1) * dst_w * 4];
        for dx in 0..dst_w {
            let sx_base = rx + dx * div;
            let mut sums = [half_samples; 4];
            for ky in 0..div {
                let sy = (sy_base + ky).min(fh - 1);
                let row = &src_rgba[sy * src_row_bytes..(sy + 1) * src_row_bytes];
                for kx in 0..div {
                    let sx = (sx_base + kx).min(fw - 1) * 4;
                    for c in 0..4 {
                        sums[c] += u32::from(row[sx + c]);
                    }
                }
            }
            let o = dx * 4;
            for c in 0..4 {
                dst_row[o + c] = (sums[c] / samples) as u8;
            }
        }
    }

    Some(RgbaImageData {
        size: PhysicalSize::new(dst_w as u32, dst_h as u32),
        rgba: out,
    })
}

/// Padded filter-input bounds plus the tight visible union rect to display
/// after compositing so convolution padding never paints outside the blur box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct BlurPreviewBounds {
    pub(crate) dirty_logical: LogicalRect,
    pub(crate) dirty_phys: PhysicalRect,
    pub(crate) visible_logical: LogicalRect,
}

/// Computes the padded filter-input `(dirty_logical, dirty_phys)` sub-rectangle
/// plus the tight `visible_logical` union covering all Mosaic/Blur `shapes`
/// within `sel_rect` / `sel_phys`, snapped to any `MosaicBrush` grid so preview
/// pixels match final export.
#[must_use]
pub(crate) fn blur_preview_dirty_rect(
    sel_rect: LogicalRect,
    sel_phys: PhysicalRect,
    scale_factor: f64,
    shapes: &[AnnotationShape],
) -> Option<BlurPreviewBounds> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut grid_align_phys = 1_i32;
    let brush_aa_pad = 2.0 / scale_factor.max(1.0);
    let min_half_res_radius_logical = 4.0 / (scale_factor * 0.5).max(0.5);

    for shape in shapes {
        if let Some(bb) = shape.bounding_box() {
            let extra = match shape {
                AnnotationShape::BlurBrush { radius, .. } => {
                    let min_r_extra = (min_half_res_radius_logical - (*radius).max(4.0)).max(0.0);
                    brush_aa_pad + min_r_extra
                }
                AnnotationShape::MosaicBrush {
                    block_size, radius, ..
                } => {
                    let min_r_extra = (min_half_res_radius_logical - (*radius).max(4.0)).max(0.0);
                    (brush_aa_pad + min_r_extra).max(f64::from(*block_size))
                }
                _ => 0.0,
            };
            min_x = min_x.min(bb.x - extra);
            min_y = min_y.min(bb.y - extra);
            max_x = max_x.max(bb.max_x() + extra);
            max_y = max_y.max(bb.max_y() + extra);
        }
        if let AnnotationShape::MosaicBrush { block_size, .. } = shape {
            let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
            grid_align_phys = grid_align_phys.max(phys_block);
        }
    }
    if !min_x.is_finite() {
        return None;
    }

    let vis_x1 = min_x.max(sel_rect.x);
    let vis_y1 = min_y.max(sel_rect.y);
    let vis_x2 = max_x.min(sel_rect.max_x());
    let vis_y2 = max_y.min(sel_rect.max_y());
    if vis_x2 <= vis_x1 || vis_y2 <= vis_y1 {
        return None;
    }
    let visible_logical = LogicalRect::new(vis_x1, vis_y1, vis_x2 - vis_x1, vis_y2 - vis_y1);

    // Pad generously for 3-pass Gaussian blur (`physical_blur_radius(28, scale)`)
    // so 2x/3x Retina blurs are never clipped before trimming back to `visible_logical`.
    let scale = scale_factor.max(1.0);
    let max_phys_blur = f64::from(apus_core::annotation::physical_blur_radius(28, scale));
    let pad_logical = ((max_phys_blur * 3.0 + 6.0) / scale).max(24.0);
    let lx1 = (min_x - pad_logical).max(sel_rect.x);
    let ly1 = (min_y - pad_logical).max(sel_rect.y);
    let lx2 = (max_x + pad_logical).min(sel_rect.max_x());
    let ly2 = (max_y + pad_logical).min(sel_rect.max_y());
    if lx2 <= lx1 || ly2 <= ly1 {
        return None;
    }

    let sel_x_end = sel_phys.x + sel_phys.width as i32;
    let sel_y_end = sel_phys.y + sel_phys.height as i32;
    let mut dx1 = (((lx1 - sel_rect.x) * scale_factor).floor() as i32).max(0);
    let mut dy1 = (((ly1 - sel_rect.y) * scale_factor).floor() as i32).max(0);
    if grid_align_phys > 1 {
        dx1 = (dx1 / grid_align_phys) * grid_align_phys;
        dy1 = (dy1 / grid_align_phys) * grid_align_phys;
    }
    let px1 = (sel_phys.x + dx1).clamp(sel_phys.x, sel_x_end);
    let py1 = (sel_phys.y + dy1).clamp(sel_phys.y, sel_y_end);
    let px2 =
        (sel_phys.x + ((lx2 - sel_rect.x) * scale_factor).ceil() as i32).clamp(px1, sel_x_end);
    let py2 =
        (sel_phys.y + ((ly2 - sel_rect.y) * scale_factor).ceil() as i32).clamp(py1, sel_y_end);
    if px2 <= px1 || py2 <= py1 {
        return None;
    }

    let dirty_phys = PhysicalRect::new(px1, py1, (px2 - px1) as u32, (py2 - py1) as u32);
    let dirty_logical = LogicalRect::new(
        sel_rect.x + f64::from(px1 - sel_phys.x) / scale_factor,
        sel_rect.y + f64::from(py1 - sel_phys.y) / scale_factor,
        f64::from(dirty_phys.width) / scale_factor,
        f64::from(dirty_phys.height) / scale_factor,
    );
    Some(BlurPreviewBounds {
        dirty_logical,
        dirty_phys,
        visible_logical,
    })
}

/// Trims the convolution padding from a composited RGBA8 preview buffer so only
/// the tight visible blur/mosaic region is uploaded and painted on screen.
#[must_use]
pub(crate) fn trim_rgba_to_visible_rect(
    image: RgbaImageData,
    dirty_logical: LogicalRect,
    visible_logical: LogicalRect,
    effective_scale: f64,
) -> Option<(LogicalRect, RgbaImageData)> {
    let w = image.size.width as i32;
    let h = image.size.height as i32;
    if w <= 0 || h <= 0 || !effective_scale.is_finite() || effective_scale <= 0.0 {
        return None;
    }

    let tx1 =
        (((visible_logical.x - dirty_logical.x) * effective_scale).floor() as i32).clamp(0, w);
    let ty1 =
        (((visible_logical.y - dirty_logical.y) * effective_scale).floor() as i32).clamp(0, h);
    let tx2 = (((visible_logical.max_x() - dirty_logical.x) * effective_scale).ceil() as i32)
        .clamp(tx1, w);
    let ty2 = (((visible_logical.max_y() - dirty_logical.y) * effective_scale).ceil() as i32)
        .clamp(ty1, h);

    if tx2 <= tx1 || ty2 <= ty1 {
        return None;
    }
    if tx1 == 0 && ty1 == 0 && tx2 == w && ty2 == h {
        return Some((dirty_logical, image));
    }

    let tw = (tx2 - tx1) as usize;
    let th = (ty2 - ty1) as usize;
    let src_row_bytes = (w as usize).saturating_mul(4);
    let dst_row_bytes = tw.saturating_mul(4);
    let x_byte_start = (tx1 as usize).saturating_mul(4);
    let x_byte_end = x_byte_start.saturating_add(dst_row_bytes);
    let mut trimmed = Vec::with_capacity(dst_row_bytes.saturating_mul(th));
    for row in (ty1 as usize)..(ty2 as usize) {
        let row_offset = row.saturating_mul(src_row_bytes);
        if let Some(slice) = image
            .rgba
            .get(row_offset + x_byte_start..row_offset + x_byte_end)
        {
            trimmed.extend_from_slice(slice);
        }
    }
    if trimmed.len() != dst_row_bytes.saturating_mul(th) {
        return None;
    }

    let trimmed_logical = LogicalRect::new(
        dirty_logical.x + f64::from(tx1) / effective_scale,
        dirty_logical.y + f64::from(ty1) / effective_scale,
        f64::from(tx2 - tx1) / effective_scale,
        f64::from(ty2 - ty1) / effective_scale,
    );
    Some((
        trimmed_logical,
        RgbaImageData {
            size: PhysicalSize::new(tw as u32, th as u32),
            rgba: trimmed,
        },
    ))
}

/// Disjoint connected component of pixel-filter annotations rendered as its
/// own tight texture layer so gaps between boxes are never touched or blurred.
#[derive(Debug, Clone)]
pub(crate) struct BlurShapeCluster {
    pub(crate) shapes: Vec<AnnotationShape>,
    pub(crate) contains_draft: bool,
    pub(crate) cache_key: String,
    pub(crate) bounds: BlurPreviewBounds,
}

fn normalized_rect(rect: LogicalRect) -> LogicalRect {
    let x = rect.x.min(rect.x + rect.width);
    let y = rect.y.min(rect.y + rect.height);
    LogicalRect::new(x, y, rect.width.abs(), rect.height.abs())
}

fn rects_intersect(a: LogicalRect, b: LogicalRect) -> bool {
    a.x < b.max_x() && a.max_x() > b.x && a.y < b.max_y() && a.max_y() > b.y
}

fn shape_fingerprint(shape: &AnnotationShape) -> String {
    let mut out = String::new();
    match shape {
        AnnotationShape::BlurRect { rect, blur_radius } => {
            let r = normalized_rect(*rect);
            out.push_str(&format!(
                "BR:{:x}:{:x}:{:x}:{:x}:{blur_radius}",
                r.x.to_bits(),
                r.y.to_bits(),
                r.width.to_bits(),
                r.height.to_bits()
            ));
        }
        AnnotationShape::Mosaic { rect, block_size } => {
            let r = normalized_rect(*rect);
            out.push_str(&format!(
                "MR:{:x}:{:x}:{:x}:{:x}:{block_size}",
                r.x.to_bits(),
                r.y.to_bits(),
                r.width.to_bits(),
                r.height.to_bits()
            ));
        }
        AnnotationShape::BlurBrush { points, radius } => {
            out.push_str(&format!("BB:{:x}:{}", radius.to_bits(), points.len()));
            for p in points {
                out.push_str(&format!(":{:x},{:x}", p.x.to_bits(), p.y.to_bits()));
            }
        }
        AnnotationShape::MosaicBrush {
            points,
            block_size,
            radius,
        } => {
            out.push_str(&format!(
                "MB:{block_size}:{:x}:{}",
                radius.to_bits(),
                points.len()
            ));
            for p in points {
                out.push_str(&format!(":{:x},{:x}", p.x.to_bits(), p.y.to_bits()));
            }
        }
        _ => {}
    }
    out
}

/// Partitions pixel-filter annotations into disjoint connected components by
/// tight visible bounds so two separate blur boxes never merge into one giant
/// union rectangle covering untouched pixels in between.
#[must_use]
pub(crate) fn cluster_blur_shapes(
    sel_rect: LogicalRect,
    sel_phys: PhysicalRect,
    scale_factor: f64,
    committed: &[AnnotationShape],
    draft: Option<&AnnotationShape>,
) -> Vec<BlurShapeCluster> {
    let mut entries: Vec<(AnnotationShape, bool, LogicalRect)> = Vec::new();
    for shape in committed {
        if let Some(bounds) = blur_preview_dirty_rect(
            sel_rect,
            sel_phys,
            scale_factor,
            std::slice::from_ref(shape),
        ) {
            entries.push((shape.clone(), false, bounds.visible_logical));
        }
    }
    if let Some(d) = draft
        && let Some(bounds) =
            blur_preview_dirty_rect(sel_rect, sel_phys, scale_factor, std::slice::from_ref(d))
    {
        entries.push((d.clone(), true, bounds.visible_logical));
    }

    let n = entries.len();
    if n == 0 {
        return Vec::new();
    }

    let mut parent: Vec<usize> = (0..n).collect();
    fn find(parent: &mut [usize], mut i: usize) -> usize {
        while parent[i] != i {
            let next = parent[i];
            parent[i] = parent[next];
            i = next;
        }
        i
    }
    fn union(parent: &mut [usize], a: usize, b: usize) {
        let ra = find(parent, a);
        let rb = find(parent, b);
        if ra != rb {
            parent[rb] = ra;
        }
    }

    for i in 0..n {
        for j in (i + 1)..n {
            if rects_intersect(entries[i].2, entries[j].2) {
                union(&mut parent, i, j);
            }
        }
    }

    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut root_to_group: Vec<Option<usize>> = vec![None; n];
    for i in 0..n {
        let r = find(&mut parent, i);
        let g = match root_to_group[r] {
            Some(idx) => idx,
            None => {
                let idx = groups.len();
                groups.push(Vec::new());
                root_to_group[r] = Some(idx);
                idx
            }
        };
        groups[g].push(i);
    }

    let sel_key = format!(
        "{:x}:{:x}:{:x}:{:x}:{:x}|",
        sel_rect.x.to_bits(),
        sel_rect.y.to_bits(),
        sel_rect.width.to_bits(),
        sel_rect.height.to_bits(),
        scale_factor.to_bits()
    );

    let mut clusters = Vec::with_capacity(groups.len());
    for mut idxs in groups {
        // Preserve original Z-order inside each overlapping cluster.
        idxs.sort_unstable();
        let mut shapes = Vec::with_capacity(idxs.len());
        let mut contains_draft = false;
        let mut cache_key = sel_key.clone();
        for (pos, idx) in idxs.into_iter().enumerate() {
            if pos > 0 {
                cache_key.push(';');
            }
            let (ref shape, is_draft, _) = entries[idx];
            contains_draft |= is_draft;
            cache_key.push_str(&shape_fingerprint(shape));
            shapes.push(shape.clone());
        }
        if let Some(bounds) = blur_preview_dirty_rect(sel_rect, sel_phys, scale_factor, &shapes) {
            clusters.push(BlurShapeCluster {
                shapes,
                contains_draft,
                cache_key,
                bounds,
            });
        }
    }
    clusters
}

fn is_solid_rect_cluster(shapes: &[AnnotationShape]) -> bool {
    shapes.len() == 1
        && matches!(
            shapes[0],
            AnnotationShape::BlurRect { .. } | AnnotationShape::Mosaic { .. }
        )
}

fn dist_sq_to_segment(px: f64, py: f64, ax: f64, ay: f64, bx: f64, by: f64) -> f64 {
    let dx = bx - ax;
    let dy = by - ay;
    let len_sq = dx * dx + dy * dy;
    if len_sq <= 1e-9 {
        let ex = px - ax;
        let ey = py - ay;
        return ex * ex + ey * ey;
    }
    let t = (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0);
    let cx = ax + t * dx;
    let cy = ay + t * dy;
    let ex = px - cx;
    let ey = py - cy;
    ex * ex + ey * ey
}

fn point_inside_shape(x: f64, y: f64, shape: &AnnotationShape, aa_pad: f64) -> bool {
    match shape {
        AnnotationShape::BlurRect { rect, .. } | AnnotationShape::Mosaic { rect, .. } => {
            let r = normalized_rect(*rect);
            x >= r.x && x <= r.max_x() && y >= r.y && y <= r.max_y()
        }
        AnnotationShape::BlurBrush { points, radius }
        | AnnotationShape::MosaicBrush { points, radius, .. } => {
            let r = (*radius).max(1.0) + aa_pad;
            let r_sq = r * r;
            match points.as_slice() {
                [] => false,
                [p] => dist_sq_to_segment(x, y, p.x, p.y, p.x, p.y) <= r_sq,
                pts => pts
                    .windows(2)
                    .any(|w| dist_sq_to_segment(x, y, w[0].x, w[0].y, w[1].x, w[1].y) <= r_sq),
            }
        }
        _ => false,
    }
}

/// Clears alpha to `0` on pixels outside the actual shape geometry of a
/// multi-shape overlapping cluster or freehand brush layer so untouched
/// Retina backdrop pixels show through sharply in empty corners/gaps.
pub(crate) fn mask_pixels_outside_shapes(
    image: &mut RgbaImageData,
    visible_logical: LogicalRect,
    effective_scale: f64,
    shapes: &[AnnotationShape],
) {
    if is_solid_rect_cluster(shapes) || !effective_scale.is_finite() || effective_scale <= 0.0 {
        return;
    }
    let w = image.size.width as usize;
    let h = image.size.height as usize;
    let inv_scale = 1.0 / effective_scale;
    let aa_pad = 2.0 * inv_scale;
    for py in 0..h {
        let ly = visible_logical.y + (py as f64 + 0.5) * inv_scale;
        let row_off = py * w * 4;
        for px in 0..w {
            let lx = visible_logical.x + (px as f64 + 0.5) * inv_scale;
            if !shapes.iter().any(|s| point_inside_shape(lx, ly, s, aa_pad)) {
                let idx = row_off + px * 4 + 3;
                if let Some(a) = image.rgba.get_mut(idx) {
                    *a = 0;
                }
            }
        }
    }
}

fn render_cluster_texture(
    backdrop: &[u8],
    frame_size: PhysicalSize,
    scale_factor: f64,
    cluster: &BlurShapeCluster,
    preview_divisor: usize,
) -> Option<BlurPreviewTexture> {
    let BlurPreviewBounds {
        dirty_logical,
        dirty_phys,
        visible_logical,
    } = cluster.bounds;
    let mut cropped = if preview_divisor > 1 {
        let aligned_w = (dirty_phys.width / preview_divisor as u32).max(1) * preview_divisor as u32;
        let aligned_h =
            (dirty_phys.height / preview_divisor as u32).max(1) * preview_divisor as u32;
        let aligned_phys = PhysicalRect::new(
            dirty_phys.x,
            dirty_phys.y,
            aligned_w.min(dirty_phys.width),
            aligned_h.min(dirty_phys.height),
        );
        crop_to_rgba_downsampled(backdrop, frame_size, aligned_phys, preview_divisor)?
    } else {
        crop_to_rgba(backdrop, frame_size, PixelFormat::Rgba8, dirty_phys)?
    };
    let effective_dirty_logical = if preview_divisor > 1 {
        let eff_w = f64::from(cropped.size.width * preview_divisor as u32) / scale_factor;
        let eff_h = f64::from(cropped.size.height * preview_divisor as u32) / scale_factor;
        LogicalRect::new(dirty_logical.x, dirty_logical.y, eff_w, eff_h)
    } else {
        dirty_logical
    };
    let effective_scale = f64::from(cropped.size.width) / effective_dirty_logical.width.max(1.0);
    let origin = LogicalPoint::new(effective_dirty_logical.x, effective_dirty_logical.y);
    composite_annotations_hybrid(
        &mut cropped,
        PixelFormat::Rgba8,
        origin,
        effective_scale,
        &cluster.shapes,
    );
    let (trimmed_rect, mut trimmed_img) = trim_rgba_to_visible_rect(
        cropped,
        effective_dirty_logical,
        visible_logical,
        effective_scale,
    )?;
    mask_pixels_outside_shapes(
        &mut trimmed_img,
        trimmed_rect,
        effective_scale,
        &cluster.shapes,
    );
    let image = build_blur_preview_image_src(trimmed_img, trimmed_rect);
    Some(BlurPreviewTexture {
        rect: trimmed_rect,
        image,
    })
}

impl OverlayController {
    /// Clears any active live blur preview textures and invalidates in-flight jobs.
    pub fn clear_blur_preview(&self) {
        if let Ok(mut st) = self.blur_state.lock() {
            st.seq = st.seq.wrapping_add(1);
            st.running = false;
            st.pending = false;
            st.pending_force = false;
            st.trailing_scheduled = false;
            st.active_drag_divisor = 0;
            st.cached_committed.clear();
        }
        batch(|| {
            self.blur_committed_layers.set(Vec::new());
            self.blur_preview.set(None);
        });
    }

    /// Rebuilds lossless GPU/CPU-composited per-cluster preview layers for
    /// Pixelate / Gaussian Blur annotations off the main thread so disjoint
    /// boxes never blur pixels in between and committed boxes stay cached.
    pub fn refresh_blur_preview(&self, force: bool) {
        let session = self.session.get_untracked();
        let Some(sel) = session.selection() else {
            self.clear_blur_preview();
            return;
        };
        let Some(phys_rect) = session.selection_physical_rect() else {
            self.clear_blur_preview();
            return;
        };

        let committed: Vec<AnnotationShape> = self
            .annotations
            .get_untracked()
            .items()
            .iter()
            .map(|s| s.as_ref())
            .filter(|s| is_mosaic_or_blur(s))
            .cloned()
            .collect();
        let draft = self.draft_shape.get_untracked().filter(is_mosaic_or_blur);

        if committed.is_empty() && draft.is_none() {
            self.clear_blur_preview();
            return;
        }

        let sel_rect = sel.rect();
        let scale_factor = self.display.scale_factor;
        let clusters = cluster_blur_shapes(
            sel_rect,
            phys_rect,
            scale_factor,
            &committed,
            draft.as_ref(),
        );
        if clusters.is_empty() {
            self.clear_blur_preview();
            return;
        }

        // Only allow temporary drag downsampling for a single solid blur/mosaic
        // box (100% of its pixels are inside the box — zero unblurred bleed).
        let draft_raw_divisor = clusters
            .iter()
            .find(|c| c.contains_draft && is_solid_rect_cluster(&c.shapes))
            .map_or(1, |c| {
                let max_edge = c.bounds.dirty_phys.width.max(c.bounds.dirty_phys.height);
                if max_edge > BLUR_PREVIEW_QUARTER_RES_THRESHOLD {
                    4
                } else if max_edge > BLUR_PREVIEW_HALF_RES_THRESHOLD {
                    2
                } else {
                    1
                }
            });

        let (my_seq, draft_divisor, cached_snapshot) = {
            let Ok(mut st) = self.blur_state.lock() else {
                return;
            };
            let now = Instant::now();
            if st.running {
                st.pending = true;
                st.pending_force |= force;
                return;
            }
            if !force
                && let Some(prev) = st.last_at
                && now.duration_since(prev) < BLUR_PREVIEW_THROTTLE
            {
                let remaining = BLUR_PREVIEW_THROTTLE.saturating_sub(now.duration_since(prev));
                if !st.trailing_scheduled {
                    st.trailing_scheduled = true;
                    let trailing_seq = st.seq;
                    drop(st);
                    if self.owner.is_live() {
                        let owner = self.owner;
                        let ctrl_t = self.clone();
                        let blur_state_t = Arc::clone(&self.blur_state);
                        drop(set_timeout(remaining, move || {
                            let should_run = {
                                let Ok(mut st) = blur_state_t.lock() else {
                                    return;
                                };
                                st.trailing_scheduled = false;
                                st.seq == trailing_seq && !st.running
                            };
                            if should_run && owner.is_live() {
                                ctrl_t.refresh_blur_preview(false);
                            }
                        }));
                    } else if let Ok(mut st) = self.blur_state.lock() {
                        st.trailing_scheduled = false;
                    }
                }
                return;
            }
            let divisor = if force {
                st.active_drag_divisor = 0;
                1
            } else {
                let d = draft_raw_divisor.max(st.active_drag_divisor);
                st.active_drag_divisor = d;
                d
            };
            st.running = true;
            st.pending = false;
            st.pending_force = false;
            st.trailing_scheduled = false;
            st.last_at = Some(now);
            st.seq = st.seq.wrapping_add(1);
            (st.seq, divisor, st.cached_committed.clone())
        };

        let backdrop = Arc::clone(&self.rgba_backdrop);
        let frame_size = self.pixel_size;
        let blur_state = Arc::clone(&self.blur_state);
        let committed_sig: Signal<Vec<BlurPreviewLayer>> = self.blur_committed_layers;
        let preview_sig: Signal<Option<BlurPreviewTexture>> = self.blur_preview;
        let ctrl = self.clone();

        self.spawn_in_window(async move {
            let started = Instant::now();
            let result = blocking(move || {
                let mut new_committed: Vec<(String, Option<BlurPreviewLayer>)> = Vec::new();
                let mut draft_tex: Option<BlurPreviewTexture> = None;

                for cluster in &clusters {
                    if cluster.contains_draft {
                        let div = if is_solid_rect_cluster(&cluster.shapes) {
                            draft_divisor
                        } else {
                            1
                        };
                        draft_tex = render_cluster_texture(
                            &backdrop,
                            frame_size,
                            scale_factor,
                            cluster,
                            div,
                        );
                    } else if let Some((_, existing)) = cached_snapshot
                        .iter()
                        .find(|(k, _)| *k == cluster.cache_key)
                    {
                        new_committed.push((cluster.cache_key.clone(), Some(existing.clone())));
                    } else {
                        let tex =
                            render_cluster_texture(&backdrop, frame_size, scale_factor, cluster, 1);
                        new_committed.push((
                            cluster.cache_key.clone(),
                            tex.map(|t| BlurPreviewLayer {
                                id: 0,
                                rect: t.rect,
                                image: t.image,
                            }),
                        ));
                    }
                }
                (new_committed, draft_tex)
            })
            .await;

            let (seq_current, rerun_force, resolved_committed) = {
                let Ok(mut st) = blur_state.lock() else {
                    return;
                };
                if st.seq != my_seq {
                    return;
                }
                st.running = false;
                let pending = st.pending;
                let p_force = st.pending_force;
                st.pending = false;
                st.pending_force = false;

                let resolved = if let Ok((entries, _)) = &result {
                    let mut next_cache: Vec<(String, BlurPreviewLayer)> =
                        Vec::with_capacity(entries.len());
                    let mut out_layers: Vec<BlurPreviewLayer> = Vec::with_capacity(entries.len());
                    for (key, maybe_layer) in entries {
                        let Some(mut layer) = maybe_layer.clone() else {
                            continue;
                        };
                        if layer.id == 0 {
                            if let Some((_, cached)) =
                                st.cached_committed.iter().find(|(k, _)| k == key)
                            {
                                layer = cached.clone();
                            } else {
                                st.next_layer_id = st.next_layer_id.wrapping_add(1).max(1);
                                layer.id = st.next_layer_id;
                            }
                        }
                        next_cache.push((key.clone(), layer.clone()));
                        out_layers.push(layer);
                    }
                    st.cached_committed = next_cache;
                    Some(out_layers)
                } else {
                    None
                };

                (st.seq, pending.then_some(p_force), resolved)
            };

            if seq_current == my_seq
                && ctrl.owner.is_live()
                && let Ok((_, draft_tex)) = result
            {
                let elapsed_ms = started.elapsed().as_millis();
                if elapsed_ms >= 16 {
                    tracing::debug!(target: "apus::blur", elapsed_ms, "slow blur preview frame");
                }
                batch(|| {
                    if let Some(layers) = resolved_committed {
                        committed_sig.set(layers);
                    }
                    preview_sig.set(draft_tex);
                });
            }

            if ctrl.owner.is_live()
                && let Some(next_force) = rerun_force
            {
                ctrl.refresh_blur_preview(next_force);
            }
        });
    }
}

/// Wraps a physical RGBA8 blur/mosaic buffer in an [`ImageSrc`] declared at
/// `logical_rect` points so NSH assigns the true Retina `contentsScale`.
fn build_blur_preview_image_src(trimmed_img: RgbaImageData, logical_rect: LogicalRect) -> ImageSrc {
    ImageSrc::rgba(
        trimmed_img.size.width,
        trimmed_img.size.height,
        Arc::from(trimmed_img.rgba),
    )
    .size(size(
        px(logical_rect.width as f32),
        px(logical_rect.height as f32),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dirty_rect_pads_for_convolution_while_visible_rect_stays_tight() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 800.0, 600.0);
        let sel_phys = PhysicalRect::new(0, 0, 1600, 1200);
        let blur_box = LogicalRect::new(200.0, 150.0, 120.0, 80.0);
        let shapes = [AnnotationShape::BlurRect {
            rect: blur_box,
            blur_radius: 14,
        }];

        let Some(bounds) = blur_preview_dirty_rect(sel_rect, sel_phys, 2.0, &shapes) else {
            panic!("expected valid blur bounds");
        };
        assert_eq!(bounds.visible_logical, blur_box);
        // At 2x, physical_blur_radius(28, 2.0) = 56 -> (3*56 + 6)/2 = 87 logical px.
        assert!((bounds.dirty_logical.x - 113.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.y - 63.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.width - 294.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.height - 254.0).abs() < 1e-6);
    }

    #[test]
    fn dirty_rect_scales_convolution_padding_for_3x_retina() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 800.0, 600.0);
        let sel_phys = PhysicalRect::new(0, 0, 2400, 1800);
        let blur_box = LogicalRect::new(200.0, 150.0, 100.0, 60.0);
        let shapes = [AnnotationShape::BlurRect {
            rect: blur_box,
            blur_radius: 28,
        }];

        let Some(bounds) = blur_preview_dirty_rect(sel_rect, sel_phys, 3.0, &shapes) else {
            panic!("expected valid 3x blur bounds");
        };
        let max_phys_blur = f64::from(apus_core::annotation::physical_blur_radius(28, 3.0));
        let expected_phys_pad = max_phys_blur * 3.0 + 6.0;
        let actual_left_phys = (bounds.visible_logical.x - bounds.dirty_logical.x) * 3.0;
        let actual_right_phys =
            (bounds.dirty_logical.max_x() - bounds.visible_logical.max_x()) * 3.0;
        assert!(
            actual_left_phys + 1e-3 >= expected_phys_pad,
            "left 3x physical pad {actual_left_phys} must cover {expected_phys_pad}"
        );
        assert!(
            actual_right_phys + 1e-3 >= expected_phys_pad,
            "right 3x physical pad {actual_right_phys} must cover {expected_phys_pad}"
        );
    }

    #[test]
    fn trim_rgba_removes_outer_convolution_padding_and_preserves_alignment() {
        let dirty = LogicalRect::new(100.0, 50.0, 100.0, 100.0);
        let visible = LogicalRect::new(145.0, 95.0, 20.0, 10.0);

        let w = 100_u32;
        let h = 100_u32;
        let mut rgba = vec![0_u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = x as u8;
                rgba[idx + 1] = y as u8;
                rgba[idx + 2] = 200;
                rgba[idx + 3] = 255;
            }
        }
        let img = RgbaImageData {
            size: PhysicalSize::new(w, h),
            rgba,
        };

        let Some((trimmed_rect, trimmed_img)) = trim_rgba_to_visible_rect(img, dirty, visible, 1.0)
        else {
            panic!("expected trimmed preview image");
        };
        assert_eq!(trimmed_rect, visible);
        assert_eq!(trimmed_img.size, PhysicalSize::new(20, 10));
        assert_eq!(&trimmed_img.rgba[0..4], &[45, 45, 200, 255]);
        let last = trimmed_img.rgba.len() - 4;
        assert_eq!(&trimmed_img.rgba[last..last + 4], &[64, 54, 200, 255]);
    }

    #[test]
    fn mosaic_brush_visible_rect_covers_block_grid_and_half_res_aa() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 800.0, 600.0);
        let sel_phys = PhysicalRect::new(0, 0, 800, 600);
        let shapes = [AnnotationShape::MosaicBrush {
            points: vec![LogicalPoint::new(200.0, 200.0)],
            block_size: 14,
            radius: 10.0,
        }];

        let Some(bounds) = blur_preview_dirty_rect(sel_rect, sel_phys, 1.0, &shapes) else {
            panic!("expected valid mosaic brush bounds");
        };
        assert!((bounds.visible_logical.x - 176.0).abs() < 1e-6);
        assert!((bounds.visible_logical.max_x() - 224.0).abs() < 1e-6);
    }

    #[test]
    fn trim_rgba_returns_none_on_empty_intersection_and_fast_paths_full_match() {
        let dirty = LogicalRect::new(10.0, 20.0, 40.0, 30.0);
        let make_img = || RgbaImageData {
            size: PhysicalSize::new(40, 30),
            rgba: vec![255_u8; 40 * 30 * 4],
        };

        let disjoint = LogicalRect::new(200.0, 200.0, 20.0, 20.0);
        assert!(trim_rgba_to_visible_rect(make_img(), dirty, disjoint, 1.0).is_none());

        let Some((rect, img)) = trim_rgba_to_visible_rect(make_img(), dirty, dirty, 1.0) else {
            panic!("expected fast-path full image");
        };
        assert_eq!(rect, dirty);
        assert_eq!(img.size, PhysicalSize::new(40, 30));
    }

    #[test]
    fn reverse_drag_negative_blur_rect_produces_valid_preview_bounds() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 800.0, 600.0);
        let sel_phys = PhysicalRect::new(0, 0, 1600, 1200);
        // Dragged from bottom-right (320, 230) up-left to (200, 150).
        let signed_box = LogicalRect::new(320.0, 230.0, -120.0, -80.0);
        let shapes = [AnnotationShape::BlurRect {
            rect: signed_box,
            blur_radius: 14,
        }];

        let Some(bounds) = blur_preview_dirty_rect(sel_rect, sel_phys, 2.0, &shapes) else {
            panic!("reverse-dragged BlurRect must still produce preview bounds");
        };
        assert_eq!(
            bounds.visible_logical,
            LogicalRect::new(200.0, 150.0, 120.0, 80.0)
        );
        assert!(bounds.dirty_logical.width > bounds.visible_logical.width);
        assert!(bounds.dirty_logical.height > bounds.visible_logical.height);
    }

    #[test]
    fn blur_preview_image_src_declares_logical_retina_size() {
        let img = RgbaImageData {
            size: PhysicalSize::new(400, 200),
            rgba: vec![255_u8; 400 * 200 * 4],
        };
        let logical = LogicalRect::new(12.0, 24.0, 200.0, 100.0);
        let src = build_blur_preview_image_src(img, logical);
        let debug = format!("{src:?}");
        assert!(
            debug.contains("size: Some((200.0, 100.0))"),
            "expected Retina logical size in ImageSrc debug output, got: {debug}"
        );
        assert!(
            debug.contains("400x200 RGBA"),
            "expected full 400x200 physical buffer in ImageSrc debug output, got: {debug}"
        );
    }

    #[test]
    fn disjoint_blur_boxes_stay_separate_clusters_with_zero_gap_coverage() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 1200.0, 800.0);
        let sel_phys = PhysicalRect::new(0, 0, 2400, 1600);
        let box1 = AnnotationShape::BlurRect {
            rect: LogicalRect::new(60.0, 80.0, 140.0, 50.0),
            blur_radius: 14,
        };
        let box2 = AnnotationShape::BlurRect {
            rect: LogicalRect::new(700.0, 500.0, 180.0, 60.0),
            blur_radius: 14,
        };

        let clusters = cluster_blur_shapes(sel_rect, sel_phys, 2.0, &[box1], Some(&box2));
        assert_eq!(clusters.len(), 2);
        assert!(!clusters[0].contains_draft);
        assert!(clusters[1].contains_draft);
        assert_eq!(
            clusters[0].bounds.visible_logical,
            LogicalRect::new(60.0, 80.0, 140.0, 50.0)
        );
        assert_eq!(
            clusters[1].bounds.visible_logical,
            LogicalRect::new(700.0, 500.0, 180.0, 60.0)
        );
    }

    #[test]
    fn overlapping_blur_boxes_mask_empty_corner_alpha_to_zero() {
        let sel_rect = LogicalRect::new(0.0, 0.0, 400.0, 300.0);
        let sel_phys = PhysicalRect::new(0, 0, 400, 300);
        // L-shape union: (0,0,100,40) + (60,20,100,40) -> (150, 5) is empty.
        let box1 = AnnotationShape::BlurRect {
            rect: LogicalRect::new(0.0, 0.0, 100.0, 40.0),
            blur_radius: 12,
        };
        let box2 = AnnotationShape::BlurRect {
            rect: LogicalRect::new(60.0, 20.0, 100.0, 40.0),
            blur_radius: 12,
        };

        let clusters = cluster_blur_shapes(sel_rect, sel_phys, 1.0, &[box1, box2], None);
        assert_eq!(clusters.len(), 1);
        let vis = clusters[0].bounds.visible_logical;
        assert_eq!(vis, LogicalRect::new(0.0, 0.0, 160.0, 60.0));

        let mut img = RgbaImageData {
            size: PhysicalSize::new(160, 60),
            rgba: vec![255_u8; 160 * 60 * 4],
        };
        mask_pixels_outside_shapes(&mut img, vis, 1.0, &clusters[0].shapes);
        // Inside box1 (10, 10) -> opaque.
        assert_eq!(img.rgba[(10 * 160 + 10) * 4 + 3], 255);
        // Inside box2 (140, 45) -> opaque.
        assert_eq!(img.rgba[(45 * 160 + 140) * 4 + 3], 255);
        // Empty top-right corner (150, 5) -> transparent so crisp backdrop shows through.
        assert_eq!(img.rgba[(5 * 160 + 150) * 4 + 3], 0);
        // Empty bottom-left corner (10, 50) -> transparent.
        assert_eq!(img.rgba[(50 * 160 + 10) * 4 + 3], 0);
    }

    #[test]
    fn blur_brush_masks_alpha_outside_stroke() {
        let vis = LogicalRect::new(0.0, 0.0, 100.0, 100.0);
        let shapes = [AnnotationShape::BlurBrush {
            points: vec![LogicalPoint::new(20.0, 20.0), LogicalPoint::new(80.0, 80.0)],
            radius: 8.0,
        }];
        let mut img = RgbaImageData {
            size: PhysicalSize::new(100, 100),
            rgba: vec![255_u8; 100 * 100 * 4],
        };
        mask_pixels_outside_shapes(&mut img, vis, 1.0, &shapes);
        // On diagonal (50, 50) -> opaque.
        assert_eq!(img.rgba[(50 * 100 + 50) * 4 + 3], 255);
        // Far off diagonal (90, 10) -> transparent.
        assert_eq!(img.rgba[(10 * 100 + 90) * 4 + 3], 0);
    }
}
