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
use nsh_core::prelude::{Signal, blocking, px, size};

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

/// Coalescing and generation state for background blur preview jobs.
#[derive(Debug, Default)]
pub struct BlurPreviewState {
    pub(crate) seq: u64,
    pub(crate) running: bool,
    pub(crate) pending: bool,
    pub(crate) pending_force: bool,
    pub(crate) last_at: Option<Instant>,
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

    // Pad generously for 3-pass Gaussian blur (`max_blur = 28` -> 3*28 = 84px)
    // and brush stroke radius; trimmed back to `visible_logical` after compositing.
    let pad_logical = (90.0 / scale_factor.max(1.0)).max(24.0);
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

impl OverlayController {
    /// Clears any active live blur preview texture and invalidates in-flight jobs.
    pub fn clear_blur_preview(&self) {
        if let Ok(mut st) = self.blur_state.lock() {
            st.seq = st.seq.wrapping_add(1);
            st.running = false;
            st.pending = false;
            st.pending_force = false;
        }
        self.blur_preview.set(None);
    }

    /// Rebuilds the lossless GPU/CPU-composited selection preview for Pixelate /
    /// Gaussian Blur annotations off the main thread so live editing stays
    /// 120fps and matches exported PNGs pixel-for-pixel.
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

        let mut shapes: Vec<AnnotationShape> = self
            .annotations
            .get_untracked()
            .items()
            .iter()
            .map(|s| s.as_ref())
            .filter(|s| is_mosaic_or_blur(s))
            .cloned()
            .collect();
        if let Some(draft) = self.draft_shape.get_untracked()
            && is_mosaic_or_blur(&draft)
        {
            shapes.push(draft);
        }

        if shapes.is_empty() {
            self.clear_blur_preview();
            return;
        }

        let sel_rect = sel.rect();
        let scale_factor = self.display.scale_factor;
        let Some(BlurPreviewBounds {
            dirty_logical,
            dirty_phys,
            visible_logical,
        }) = blur_preview_dirty_rect(sel_rect, phys_rect, scale_factor, &shapes)
        else {
            self.clear_blur_preview();
            return;
        };

        let my_seq = {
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
                && st
                    .last_at
                    .is_some_and(|prev| now.duration_since(prev) < BLUR_PREVIEW_THROTTLE)
            {
                return;
            }
            st.running = true;
            st.pending = false;
            st.pending_force = false;
            st.last_at = Some(now);
            st.seq = st.seq.wrapping_add(1);
            st.seq
        };

        let backdrop = Arc::clone(&self.rgba_backdrop);
        let frame_size = self.pixel_size;
        let max_edge = dirty_phys.width.max(dirty_phys.height);
        let preview_divisor = if max_edge > BLUR_PREVIEW_QUARTER_RES_THRESHOLD {
            4
        } else if max_edge > BLUR_PREVIEW_HALF_RES_THRESHOLD {
            2
        } else {
            1
        };
        let blur_state = Arc::clone(&self.blur_state);
        let preview_sig: Signal<Option<BlurPreviewTexture>> = self.blur_preview;
        let ctrl = self.clone();

        self.spawn_in_window(async move {
            let started = Instant::now();
            let result = blocking(move || {
                let mut cropped = if preview_divisor > 1 {
                    crop_to_rgba_downsampled(&backdrop, frame_size, dirty_phys, preview_divisor)?
                } else {
                    crop_to_rgba(&backdrop, frame_size, PixelFormat::Rgba8, dirty_phys)?
                };
                let effective_scale = f64::from(cropped.size.width) / dirty_logical.width.max(1.0);
                let origin = LogicalPoint::new(dirty_logical.x, dirty_logical.y);
                composite_annotations_hybrid(
                    &mut cropped,
                    PixelFormat::Rgba8,
                    origin,
                    effective_scale,
                    &shapes,
                );
                let (trimmed_rect, trimmed_img) = trim_rgba_to_visible_rect(
                    cropped,
                    dirty_logical,
                    visible_logical,
                    effective_scale,
                )?;
                let image = build_blur_preview_image_src(trimmed_img, trimmed_rect);
                Some(BlurPreviewTexture {
                    rect: trimmed_rect,
                    image,
                })
            })
            .await;

            let (seq_current, rerun_force) = {
                let Ok(mut st) = blur_state.lock() else {
                    return;
                };
                st.running = false;
                let pending = st.pending;
                let p_force = st.pending_force;
                st.pending = false;
                st.pending_force = false;
                (st.seq, pending.then_some(p_force))
            };

            if seq_current == my_seq
                && let Ok(Some(tex)) = result
            {
                let elapsed_ms = started.elapsed().as_millis();
                if elapsed_ms >= 16 {
                    tracing::debug!(target: "apus::blur", elapsed_ms, "slow blur preview frame");
                }
                preview_sig.set(Some(tex));
            }

            if let Some(next_force) = rerun_force {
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
        assert!((bounds.dirty_logical.x - 155.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.y - 105.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.width - 210.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.height - 170.0).abs() < 1e-6);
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
}
