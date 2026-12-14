//! Asynchronous Mosaic / Gaussian Blur live preview and GPU/CPU hybrid compositing.

use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_core::annotation::{AnnotationShape, composite_annotations};
use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use captr_core::image::{PixelFormat, crop_to_bgra};
use gpui_kit::Context;

use super::CaptureOverlayView;
use super::canvas::build_render_image_owned_bgra;
use super::substate::{AnnotationState, BlurPreviewStats};

const BLUR_PREVIEW_THROTTLE: Duration = Duration::from_millis(16);
/// Preview jobs slower than this are logged at `warn` (one 60 Hz frame).
const BLUR_PREVIEW_SLOW: Duration = Duration::from_millis(16);

/// Dirty-rect edge threshold (physical pixels) above which interactive
/// drag-time blur/mosaic previews downsample 2x to cut memory bandwidth and
/// filter work by 75% (mouse-up `force` and export always render full-res).
const BLUR_PREVIEW_HALF_RES_THRESHOLD: u32 = 1_200;

/// Crops `rect` from a tightly packed BGRA8 frame directly into a 2x
/// box-averaged half-resolution BGRA8 buffer (zero full-res intermediate copy).
fn crop_to_bgra_half_res(
    src_bgra: &[u8],
    frame_size: PhysicalSize,
    rect: captr_core::coords::PhysicalRect,
) -> Option<captr_core::image::RgbaImageData> {
    let fw = frame_size.width as usize;
    let fh = frame_size.height as usize;
    if fw == 0 || fh == 0 || src_bgra.len() < fw.saturating_mul(fh).saturating_mul(4) {
        return None;
    }
    let rx = (rect.x as usize).min(fw);
    let ry = (rect.y as usize).min(fh);
    let rw = (rect.width as usize).min(fw.saturating_sub(rx));
    let rh = (rect.height as usize).min(fh.saturating_sub(ry));
    let dst_w = (rw / 2).max(1);
    let dst_h = (rh / 2).max(1);
    let src_row_bytes = fw * 4;
    let mut out = vec![0_u8; dst_w * dst_h * 4];

    for dy in 0..dst_h {
        let sy0 = (ry + dy * 2).min(fh - 1);
        let sy1 = (sy0 + 1).min(fh - 1);
        let row0 = &src_bgra[sy0 * src_row_bytes..(sy0 + 1) * src_row_bytes];
        let row1 = &src_bgra[sy1 * src_row_bytes..(sy1 + 1) * src_row_bytes];
        let dst_row = &mut out[dy * dst_w * 4..(dy + 1) * dst_w * 4];

        for dx in 0..dst_w {
            let sx0 = (rx + dx * 2).min(fw - 1) * 4;
            let sx1 = (rx + dx * 2 + 1).min(fw - 1) * 4;
            let o = dx * 4;
            for c in 0..4 {
                let sum = u32::from(row0[sx0 + c])
                    + u32::from(row0[sx1 + c])
                    + u32::from(row1[sx0 + c])
                    + u32::from(row1[sx1 + c])
                    + 2;
                dst_row[o + c] = (sum >> 2) as u8;
            }
        }
    }

    Some(captr_core::image::RgbaImageData {
        size: PhysicalSize::new(dst_w as u32, dst_h as u32),
        rgba: out,
    })
}

/// Composites annotations using Core Image GPU acceleration (`CIGaussianBlur` /
/// `CIPixellate`) for contiguous blur/mosaic runs and `captr-core` CPU for
/// vector/spotlight shapes, preserving exact Z-order and falling back to CPU
/// automatically on non-GPU platforms.
pub(super) fn composite_annotations_hybrid(
    image: &mut captr_core::image::RgbaImageData,
    format: PixelFormat,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    annotations: &[AnnotationShape],
) {
    if annotations.is_empty() {
        return;
    }
    let is_pixel_filter = |s: &AnnotationShape| {
        matches!(
            s,
            AnnotationShape::Mosaic { .. }
                | AnnotationShape::MosaicBrush { .. }
                | AnnotationShape::BlurRect { .. }
                | AnnotationShape::BlurBrush { .. }
        )
    };
    if !annotations.iter().any(is_pixel_filter) {
        composite_annotations(image, selection_origin, scale_factor, annotations);
        return;
    }

    let mut idx = 0;
    while idx < annotations.len() {
        let start = idx;
        let run_is_filter = is_pixel_filter(&annotations[idx]);
        while idx < annotations.len() && is_pixel_filter(&annotations[idx]) == run_is_filter {
            idx += 1;
        }
        let slice = &annotations[start..idx];
        if run_is_filter {
            if !captr_platform::composite_blur_mosaic_gpu(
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

/// Padded filter-input bounds plus the tight visible union rect to display
/// after compositing so convolution padding never paints outside the blur box.
struct BlurPreviewBounds {
    dirty_logical: LogicalRect,
    dirty_phys: PhysicalRect,
    visible_logical: LogicalRect,
}

/// Trims the convolution padding from a composited BGRA8 preview buffer so only
/// the tight visible blur/mosaic region is uploaded and painted on screen.
///
/// Returns `None` if `visible_logical` has no non-empty pixel intersection with
/// `image` (preventing fallback to painting the untrimmed convolution buffer).
fn trim_bgra_to_visible_rect(
    image: captr_core::image::RgbaImageData,
    dirty_logical: LogicalRect,
    visible_logical: LogicalRect,
    effective_scale: f64,
) -> Option<(LogicalRect, captr_core::image::RgbaImageData)> {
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
        captr_core::image::RgbaImageData {
            size: PhysicalSize::new(tw as u32, th as u32),
            rgba: trimmed,
        },
    ))
}

impl CaptureOverlayView {
    /// Computes the padded filter-input `(dirty_logical, dirty_phys)` sub-rectangle
    /// plus the tight `visible_logical` union covering all Mosaic/Blur `shapes`
    /// within `sel_rect` / `sel_phys`, snapped to any `MosaicBrush` grid so preview
    /// pixels match final export.
    fn blur_preview_dirty_rect(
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
        // >= 1 buffer pixel even when interactive half-res downsampling is active.
        let brush_aa_pad = 2.0 / scale_factor.max(1.0);
        // Compositors clamp physical brush radius to >= 4.0 px; cover the half-res case too.
        let min_half_res_radius_logical = 4.0 / (scale_factor * 0.5).max(0.5);

        for shape in shapes {
            if let Some(bb) = shape.bounding_box() {
                let extra = match shape {
                    AnnotationShape::BlurBrush { radius, .. } => {
                        let min_r_extra =
                            (min_half_res_radius_logical - (*radius).max(4.0)).max(0.0);
                        brush_aa_pad + min_r_extra
                    }
                    AnnotationShape::MosaicBrush {
                        block_size, radius, ..
                    } => {
                        let min_r_extra =
                            (min_half_res_radius_logical - (*radius).max(4.0)).max(0.0);
                        // CPU fallback snaps mosaic brush tiles to `block_size` grid multiples.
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

    /// Rebuilds the lossless RGBA-composited selection preview for Pixelate /
    /// Gaussian Blur annotations off the main thread so live editing stays
    /// 120fps and matches exported PNGs pixel-for-pixel.
    pub(super) fn rebuild_blur_preview(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            self.retire_blur_preview();
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            self.retire_blur_preview();
            return;
        };
        let Some(source_image) = self.textures.render_image.clone() else {
            self.retire_blur_preview();
            return;
        };

        let mut shapes: Vec<AnnotationShape> = self
            .annotations
            .stack
            .iter()
            .filter(|s| AnnotationState::is_mosaic_or_blur(s))
            .cloned()
            .collect();
        if let Some(draft) = &self.annotations.draft_shape
            && AnnotationState::is_mosaic_or_blur(draft)
        {
            shapes.push(draft.clone());
        }

        if shapes.is_empty() {
            self.retire_blur_preview();
            return;
        }

        let frame_size = self.frame_size;
        let sel_rect = sel.rect();
        let scale_factor = self.display.scale_factor;
        let Some(BlurPreviewBounds {
            dirty_logical: dirty_rect,
            dirty_phys,
            visible_logical: visible_rect,
        }) = Self::blur_preview_dirty_rect(sel_rect, phys_rect, scale_factor, &shapes)
        else {
            self.blur.running = false;
            self.retire_blur_preview();
            return;
        };

        let now = Instant::now();
        let since_last_request_ms = self
            .blur
            .stats
            .last_request_at
            .map(|prev| now.duration_since(prev).as_secs_f64() * 1000.0);
        self.blur.stats.last_request_at = Some(now);
        self.blur.stats.requested += 1;
        if self.blur.running {
            // Coalesce while a job is in flight; `force` upgrades the pending
            // request so mouse-up always gets an up-to-date frame.
            self.blur.pending = true;
            self.blur.pending_force |= force;
            self.blur.stats.throttled += 1;
            return;
        }
        if !force
            && self
                .blur
                .last_at
                .is_some_and(|prev| now.duration_since(prev) < BLUR_PREVIEW_THROTTLE)
        {
            self.blur.stats.throttled += 1;
            return;
        }
        self.blur.running = true;
        self.blur.pending = false;
        self.blur.pending_force = false;
        self.blur.last_at = Some(now);
        self.blur.stats.spawned += 1;
        let in_flight_now = self
            .blur
            .stats
            .in_flight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        let in_flight = Arc::clone(&self.blur.stats.in_flight);
        let shape_count = shapes.len();
        let draft_points = self.annotations.draft_brush_points.len();
        let phys_w = dirty_phys.width;
        let phys_h = dirty_phys.height;
        if tracing::enabled!(target: "captr::blur", tracing::Level::DEBUG) {
            tracing::debug!(
                target: "captr::blur",
                seq = self.blur.seq.wrapping_add(1),
                force,
                shapes = shape_count,
                draft_points,
                sel_phys = %format!("{phys_w}x{phys_h}"),
                in_flight = in_flight_now,
                since_last_request_ms = since_last_request_ms.unwrap_or(0.0),
                "blur preview job queued"
            );
        }
        if now.duration_since(self.blur.stats.window_start) >= Duration::from_secs(1) {
            let st = &self.blur.stats;
            tracing::debug!(
                target: "captr::blur",
                requested = st.requested,
                throttled = st.throttled,
                spawned = st.spawned,
                applied = st.applied,
                stale = st.stale,
                in_flight = in_flight_now,
                "blur preview 1s summary"
            );
            let in_flight_keep = Arc::clone(&self.blur.stats.in_flight);
            self.blur.stats = BlurPreviewStats {
                in_flight: in_flight_keep,
                ..BlurPreviewStats::default()
            };
        }
        self.blur.seq = self.blur.seq.wrapping_add(1);
        let seq = self.blur.seq;

        let queued_at = Instant::now();
        cx.spawn(async move |this, cx| {
            let built = cx
                .background_executor()
                .spawn(async move {
                    let started = Instant::now();
                    let queue_ms = started.duration_since(queued_at).as_secs_f64() * 1000.0;
                    let bgra = source_image.as_bytes(0)?;
                    // During interactive drag (`!force`) on large dirty rects
                    // (> 1200px), downsample 2x directly while cropping to cut
                    // pixel bandwidth & filter work by 75%. Mouse-up (`force`)
                    // and final Copy/Save/Pin always render at full resolution.
                    let use_half_res = !force
                        && dirty_phys.width.max(dirty_phys.height)
                            > BLUR_PREVIEW_HALF_RES_THRESHOLD;
                    let (mut cropped, effective_scale) = if use_half_res {
                        (
                            crop_to_bgra_half_res(bgra, frame_size, dirty_phys)?,
                            scale_factor * 0.5,
                        )
                    } else {
                        (
                            crop_to_bgra(bgra, frame_size, PixelFormat::Bgra8, dirty_phys)?,
                            scale_factor,
                        )
                    };
                    let crop_ms = started.elapsed().as_secs_f64() * 1000.0;
                    let composite_started = Instant::now();
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Bgra8,
                        LogicalPoint::new(dirty_rect.x, dirty_rect.y),
                        effective_scale,
                        &shapes,
                    );
                    let composite_ms = composite_started.elapsed().as_secs_f64() * 1000.0;
                    let image_started = Instant::now();
                    let (display_rect, trimmed) = trim_bgra_to_visible_rect(
                        cropped,
                        dirty_rect,
                        visible_rect,
                        effective_scale,
                    )?;
                    let image = build_render_image_owned_bgra(trimmed.rgba, trimmed.size);
                    let image_ms = image_started.elapsed().as_secs_f64() * 1000.0;
                    let total = started.elapsed();
                    if total >= BLUR_PREVIEW_SLOW {
                        tracing::warn!(
                            target: "captr::blur",
                            seq,
                            queue_ms,
                            crop_ms,
                            composite_ms,
                            image_ms,
                            total_ms = total.as_secs_f64() * 1000.0,
                            shapes = shape_count,
                            draft_points,
                            sel_phys = %format!("{phys_w}x{phys_h}"),
                            "slow blur preview job"
                        );
                    } else {
                        tracing::debug!(
                            target: "captr::blur",
                            seq,
                            queue_ms,
                            crop_ms,
                            composite_ms,
                            image_ms,
                            total_ms = total.as_secs_f64() * 1000.0,
                            "blur preview job done"
                        );
                    }
                    Some((display_rect, image))
                })
                .await;
            in_flight.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);

            let _ = this.update(cx, |overlay, cx| {
                overlay.blur.running = false;
                let apply_latency_ms = queued_at.elapsed().as_secs_f64() * 1000.0;
                if overlay.blur.seq != seq {
                    overlay.blur.stats.stale += 1;
                    tracing::debug!(
                        target: "captr::blur",
                        seq,
                        latest_seq = overlay.blur.seq,
                        apply_latency_ms,
                        "discarded stale blur preview"
                    );
                    // `built` was never painted into Metal's sprite atlas;
                    // drop it directly rather than retaining it in `retired_images`.
                    drop(built);
                } else {
                    if let Some((_, old_img)) = overlay.blur.preview.take() {
                        overlay.textures.retire(old_img);
                    }
                    if let Some((display_rect, next_img)) = built {
                        overlay.blur.preview = Some((display_rect, next_img));
                    }
                    overlay.blur.stats.applied += 1;
                    tracing::debug!(
                        target: "captr::blur",
                        seq,
                        apply_latency_ms,
                        retired_images = overlay.textures.retired_images.len(),
                        "applied blur preview"
                    );
                    cx.notify();
                }

                if overlay.blur.pending {
                    let pending_force = overlay.blur.pending_force;
                    overlay.blur.pending = false;
                    overlay.blur.pending_force = false;
                    overlay.rebuild_blur_preview(pending_force, cx);
                }
            });
        })
        .detach();
    }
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

        let Some(bounds) =
            CaptureOverlayView::blur_preview_dirty_rect(sel_rect, sel_phys, 2.0, &shapes)
        else {
            panic!("expected valid blur bounds");
        };
        assert_eq!(bounds.visible_logical, blur_box);
        // 45pt convolution pad on each side at 2x scale.
        assert!((bounds.dirty_logical.x - 155.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.y - 105.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.width - 210.0).abs() < 1e-6);
        assert!((bounds.dirty_logical.height - 170.0).abs() < 1e-6);
    }

    #[test]
    fn trim_bgra_removes_outer_convolution_padding_and_preserves_alignment() {
        // 2x Retina: dirty_logical = 100x100pt -> 200x200px at full-res, 100x100px at half-res.
        let dirty = LogicalRect::new(100.0, 50.0, 100.0, 100.0);
        let visible = LogicalRect::new(145.0, 95.0, 20.0, 10.0);

        // Half-res buffer (effective_scale = 1.0 -> 100x100px) where pixel (x, y) encodes (x, y).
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
        let img = captr_core::image::RgbaImageData {
            size: PhysicalSize::new(w, h),
            rgba,
        };

        let Some((trimmed_rect, trimmed_img)) = trim_bgra_to_visible_rect(img, dirty, visible, 1.0)
        else {
            panic!("expected trimmed preview image");
        };
        assert_eq!(trimmed_rect, visible);
        assert_eq!(trimmed_img.size, PhysicalSize::new(20, 10));
        // Top-left pixel of trimmed buffer must come from (45, 45) of the dirty buffer.
        assert_eq!(&trimmed_img.rgba[0..4], &[45, 45, 200, 255]);
        // Bottom-right pixel must come from (64, 54).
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

        let Some(bounds) =
            CaptureOverlayView::blur_preview_dirty_rect(sel_rect, sel_phys, 1.0, &shapes)
        else {
            panic!("expected valid mosaic brush bounds");
        };
        // `bounding_box()` covers [190..210]; MosaicBrush expands by at least block_size (14).
        assert!((bounds.visible_logical.x - 176.0).abs() < 1e-6);
        assert!((bounds.visible_logical.max_x() - 224.0).abs() < 1e-6);
    }

    #[test]
    fn trim_bgra_returns_none_on_empty_intersection_and_fast_paths_full_match() {
        let dirty = LogicalRect::new(10.0, 20.0, 40.0, 30.0);
        let make_img = || captr_core::image::RgbaImageData {
            size: PhysicalSize::new(40, 30),
            rgba: vec![255_u8; 40 * 30 * 4],
        };

        // Disjoint visible rect -> None (never falls back to untrimmed buffer).
        let disjoint = LogicalRect::new(200.0, 200.0, 20.0, 20.0);
        assert!(trim_bgra_to_visible_rect(make_img(), dirty, disjoint, 1.0).is_none());

        // Exact full match -> zero-copy fast path preserves dirty rect and size.
        let Some((rect, img)) = trim_bgra_to_visible_rect(make_img(), dirty, dirty, 1.0) else {
            panic!("expected fast-path full image");
        };
        assert_eq!(rect, dirty);
        assert_eq!(img.size, PhysicalSize::new(40, 30));
    }
}
