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

impl CaptureOverlayView {
    /// Computes the tightest dirty `(logical, physical)` sub-rectangle covering all
    /// Mosaic/Blur `shapes` within `sel_rect` / `sel_phys`, padded for blur kernels
    /// and snapped to any `MosaicBrush` grid so preview pixels match final export.
    fn blur_preview_dirty_rect(
        sel_rect: LogicalRect,
        sel_phys: PhysicalRect,
        scale_factor: f64,
        shapes: &[AnnotationShape],
    ) -> Option<(LogicalRect, PhysicalRect)> {
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        let mut grid_align_phys = 1_i32;

        for shape in shapes {
            if let Some(bb) = shape.bounding_box() {
                min_x = min_x.min(bb.x);
                min_y = min_y.min(bb.y);
                max_x = max_x.max(bb.max_x());
                max_y = max_y.max(bb.max_y());
            }
            if let AnnotationShape::MosaicBrush { block_size, .. } = shape {
                let phys_block = ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                grid_align_phys = grid_align_phys.max(phys_block);
            }
        }
        if !min_x.is_finite() {
            return None;
        }

        // Pad generously for 3-pass Gaussian blur (`max_blur = 28` -> 3*28 = 84px)
        // and brush stroke radius.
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
        Some((dirty_logical, dirty_phys))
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
        let Some((dirty_rect, dirty_phys)) =
            Self::blur_preview_dirty_rect(sel_rect, phys_rect, scale_factor, &shapes)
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
                    let image = build_render_image_owned_bgra(cropped.rgba, cropped.size);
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
                    Some(image)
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
                    if let Some(next_img) = built {
                        overlay.blur.preview = Some((dirty_rect, next_img));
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
