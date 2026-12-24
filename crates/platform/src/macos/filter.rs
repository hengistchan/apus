//! Hardware-accelerated macOS Core Image (`CIGaussianBlur`, `CIPixellate`,
//! `CIBlendWithAlphaMask`) backend for blur and mosaic annotations.
//!
//! Uses a single shared Metal-backed `CIContext` with intermediate caching
//! disabled (`kCIContextCacheIntermediates = false`) and wraps every call in
//! `objc2::rc::autoreleasepool` so repeated calls from Rust background threads
//! keep RSS flat.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::OnceLock;

use apus_core::annotation::AnnotationShape;
use apus_core::coords::LogicalPoint;
use apus_core::image::{PixelFormat, RgbaImageData};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_core_image::{
    CIContext, CIContextOption, CIFilter, CIImage, CIVector, kCIContextCacheIntermediates,
    kCIFormatA8, kCIFormatBGRA8, kCIFormatRGBA8,
};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSString};

use crate::error::PlatformError;
use crate::traits::ImageFilterBackend;

/// Thread-safe wrapper for the shared immutable `CIContext`.
///
/// Apple documents `CIContext` as thread-safe for concurrent `render:` calls.
struct SharedCiContext(Retained<CIContext>);

// SAFETY: `CIContext` is explicitly documented by Apple as thread-safe and
// immutable after creation; we only invoke `render:toBitmap:...` on it.
unsafe impl Send for SharedCiContext {}
// SAFETY: Same as above — `CIContext` supports concurrent rendering across threads.
unsafe impl Sync for SharedCiContext {}

fn shared_ci_context() -> &'static CIContext {
    static CTX: OnceLock<SharedCiContext> = OnceLock::new();
    &CTX.get_or_init(|| {
        objc2::rc::autoreleasepool(|_| {
            // SAFETY: `kCIContextCacheIntermediates` is an immutable CoreImage
            // option key; disabling intermediate caching prevents `CIContext`
            // from retaining unbounded Metal textures across capture sessions.
            let ctx = unsafe {
                let keys: [&CIContextOption; 1] = [kCIContextCacheIntermediates];
                let val = NSNumber::new_bool(false);
                let val_obj: &AnyObject = &val;
                let values: [&AnyObject; 1] = [val_obj];
                let opts = NSDictionary::from_slices(&keys, &values);
                CIContext::contextWithOptions(Some(&opts))
            };
            SharedCiContext(ctx)
        })
    })
    .0
}

/// macOS Core Image GPU implementation of [`ImageFilterBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct MacImageFilterBackend;

impl ImageFilterBackend for MacImageFilterBackend {
    fn apply_blur_mosaic(
        &self,
        image: &mut RgbaImageData,
        format: PixelFormat,
        selection_origin: LogicalPoint,
        scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<bool, PlatformError> {
        let w = image.size.width;
        let h = image.size.height;
        if w == 0 || h == 0 || !scale_factor.is_finite() || scale_factor <= 0.0 {
            return Ok(false);
        }
        let has_pixel_filter = annotations.iter().any(|s| {
            matches!(
                s,
                AnnotationShape::Mosaic { .. }
                    | AnnotationShape::MosaicBrush { .. }
                    | AnnotationShape::BlurRect { .. }
                    | AnnotationShape::BlurBrush { .. }
            )
        });
        if !has_pixel_filter {
            return Ok(false);
        }

        let row_bytes = (w as usize).saturating_mul(4);
        let expected_len = row_bytes.saturating_mul(h as usize);
        if image.rgba.len() < expected_len {
            return Err(PlatformError::Backend(
                "image buffer smaller than declared dimensions".to_string(),
            ));
        }

        objc2::rc::autoreleasepool(|_| {
            let ctx = shared_ci_context();
            let full_size = CGSize::new(f64::from(w), f64::from(h));
            let full_bounds = CGRect::new(CGPoint::new(0.0, 0.0), full_size);

            // SAFETY: `kCIFormatBGRA8` and `kCIFormatRGBA8` are immutable
            // CoreImage format constants matching our 4-byte pixel buffers.
            let ci_format = unsafe {
                match format {
                    PixelFormat::Bgra8 => kCIFormatBGRA8,
                    PixelFormat::Rgba8 => kCIFormatRGBA8,
                }
            };

            let src_data = NSData::with_bytes(&image.rgba[..expected_len]);
            // SAFETY: `src_data` holds `expected_len == row_bytes * h` bytes in
            // `ci_format`; `colorSpace: None` avoids any color-space drift.
            let mut current = unsafe {
                CIImage::imageWithBitmapData_bytesPerRow_size_format_colorSpace(
                    &src_data, row_bytes, full_size, ci_format, None,
                )
            };

            let mut applied_any = false;

            for shape in annotations {
                match shape {
                    AnnotationShape::BlurRect { rect, blur_radius } => {
                        let Some(ci_rect) =
                            top_left_rect_to_ci_rect(*rect, selection_origin, scale_factor, w, h)
                        else {
                            continue;
                        };
                        let phys_blur =
                            apus_core::annotation::physical_blur_radius(*blur_radius, scale_factor);
                        // Core Image `CIGaussianBlur` takes Gaussian sigma; ~0.55x of our
                        // box-blur radius produces an equivalent visual privacy blur.
                        let sigma = (f64::from(phys_blur) * 0.55).max(4.0);
                        if let Some(blurred) = apply_ci_gaussian_blur(&current, sigma, ci_rect) {
                            // SAFETY: `blurred` and `current` are valid `CIImage` instances.
                            current = unsafe { blurred.imageByCompositingOverImage(&current) };
                            applied_any = true;
                        }
                    }
                    AnnotationShape::Mosaic { rect, block_size } => {
                        let Some(ci_rect) =
                            top_left_rect_to_ci_rect(*rect, selection_origin, scale_factor, w, h)
                        else {
                            continue;
                        };
                        let phys_block =
                            ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                        if let Some(pix) =
                            apply_ci_pixellate(&current, f64::from(phys_block), ci_rect)
                        {
                            // SAFETY: `pix` and `current` are valid `CIImage` instances.
                            current = unsafe { pix.imageByCompositingOverImage(&current) };
                            applied_any = true;
                        }
                    }
                    AnnotationShape::BlurBrush { points, radius } => {
                        if points.is_empty() {
                            continue;
                        }
                        let phys_radius = (*radius * scale_factor).max(4.0);
                        let Some((mask_ci, ci_bbox)) = build_brush_alpha_mask(
                            points,
                            selection_origin,
                            scale_factor,
                            phys_radius,
                            w,
                            h,
                        ) else {
                            continue;
                        };
                        let scale = scale_factor.max(1.0);
                        let sigma = (phys_radius * 0.45).clamp(6.0 * scale, 20.0 * scale);
                        if let Some(blurred) = apply_ci_gaussian_blur(&current, sigma, ci_bbox)
                            && let Some(blended) =
                                apply_ci_blend_alpha_mask(&blurred, &current, &mask_ci)
                        {
                            // SAFETY: `blended` and `current` are valid `CIImage` instances.
                            current = unsafe { blended.imageByCompositingOverImage(&current) };
                            applied_any = true;
                        }
                    }
                    AnnotationShape::MosaicBrush {
                        points,
                        block_size,
                        radius,
                    } => {
                        if points.is_empty() {
                            continue;
                        }
                        let phys_block =
                            ((f64::from(*block_size) * scale_factor).round() as i32).max(2);
                        let phys_radius = (*radius * scale_factor).max(4.0);
                        let Some((mask_ci, ci_bbox)) = build_brush_alpha_mask(
                            points,
                            selection_origin,
                            scale_factor,
                            phys_radius,
                            w,
                            h,
                        ) else {
                            continue;
                        };
                        if let Some(pix) =
                            apply_ci_pixellate(&current, f64::from(phys_block), ci_bbox)
                            && let Some(blended) =
                                apply_ci_blend_alpha_mask(&pix, &current, &mask_ci)
                        {
                            // SAFETY: `blended` and `current` are valid `CIImage` instances.
                            current = unsafe { blended.imageByCompositingOverImage(&current) };
                            applied_any = true;
                        }
                    }
                    _ => {}
                }
            }

            if !applied_any {
                return Ok(false);
            }

            let Some(dst_ptr) = NonNull::new(image.rgba.as_mut_ptr().cast::<c_void>()) else {
                return Ok(false);
            };
            // SAFETY: `dst_ptr` points to `image.rgba`, which is exclusively
            // borrowed and has at least `row_bytes * h` bytes.
            unsafe {
                ctx.render_toBitmap_rowBytes_bounds_format_colorSpace(
                    &current,
                    dst_ptr,
                    row_bytes as isize,
                    full_bounds,
                    ci_format,
                    None,
                );
            }

            Ok(true)
        })
    }
}

/// Converts a top-left logical rectangle into a clamped Core Image bottom-left `CGRect`.
fn top_left_rect_to_ci_rect(
    rect: apus_core::coords::LogicalRect,
    selection_origin: LogicalPoint,
    scale_factor: f64,
    w: u32,
    h: u32,
) -> Option<CGRect> {
    let rect = apus_core::annotation::normalize_logical_rect(rect);
    let x1 = ((rect.x - selection_origin.x) * scale_factor).round() as i32;
    let y1 = ((rect.y - selection_origin.y) * scale_factor).round() as i32;
    let x2 = ((rect.max_x() - selection_origin.x) * scale_factor).round() as i32;
    let y2 = ((rect.max_y() - selection_origin.y) * scale_factor).round() as i32;

    let rx1 = x1.clamp(0, w as i32);
    let ry1 = y1.clamp(0, h as i32);
    let rx2 = x2.clamp(0, w as i32);
    let ry2 = y2.clamp(0, h as i32);
    if rx2 <= rx1 || ry2 <= ry1 {
        return None;
    }

    let ci_y = (h as i32) - ry2;
    Some(CGRect::new(
        CGPoint::new(f64::from(rx1), f64::from(ci_y)),
        CGSize::new(f64::from(rx2 - rx1), f64::from(ry2 - ry1)),
    ))
}

fn apply_ci_gaussian_blur(
    source: &CIImage,
    sigma: f64,
    crop_rect: CGRect,
) -> Option<Retained<CIImage>> {
    // SAFETY: Standard Core Image `CIGaussianBlur` filter with `inputImage`
    // (`CIImage`) and `inputRadius` (`NSNumber`). Clamping to extent prevents
    // dark transparent fringes at selection borders.
    unsafe {
        let clamped = source.imageByClampingToExtent();
        let filter_name = NSString::from_str("CIGaussianBlur");
        let k_img = NSString::from_str("inputImage");
        let k_rad = NSString::from_str("inputRadius");
        let rad = NSNumber::new_f64(sigma);
        let keys: [&NSString; 2] = [&k_img, &k_rad];
        let img_obj: &AnyObject = &clamped;
        let rad_obj: &AnyObject = &rad;
        let vals: [&AnyObject; 2] = [img_obj, rad_obj];
        let params = NSDictionary::from_slices(&keys, &vals);
        let filter = CIFilter::filterWithName_withInputParameters(&filter_name, Some(&params))?;
        let out = filter.outputImage()?;
        Some(out.imageByCroppingToRect(crop_rect))
    }
}

fn apply_ci_pixellate(
    source: &CIImage,
    block_px: f64,
    crop_rect: CGRect,
) -> Option<Retained<CIImage>> {
    // SAFETY: Standard Core Image `CIPixellate` filter with `inputImage`,
    // `inputScale` (`NSNumber`), and `inputCenter` (`CIVector`).
    unsafe {
        let clamped = source.imageByClampingToExtent();
        let filter_name = NSString::from_str("CIPixellate");
        let k_img = NSString::from_str("inputImage");
        let k_scale = NSString::from_str("inputScale");
        let k_center = NSString::from_str("inputCenter");
        let scale = NSNumber::new_f64(block_px.max(2.0));
        let center = CIVector::vectorWithX_Y(crop_rect.origin.x, crop_rect.origin.y);
        let keys: [&NSString; 3] = [&k_img, &k_scale, &k_center];
        let img_obj: &AnyObject = &clamped;
        let scale_obj: &AnyObject = &scale;
        let center_obj: &AnyObject = &center;
        let vals: [&AnyObject; 3] = [img_obj, scale_obj, center_obj];
        let params = NSDictionary::from_slices(&keys, &vals);
        let filter = CIFilter::filterWithName_withInputParameters(&filter_name, Some(&params))?;
        let out = filter.outputImage()?;
        Some(out.imageByCroppingToRect(crop_rect))
    }
}

fn apply_ci_blend_alpha_mask(
    foreground: &CIImage,
    background: &CIImage,
    mask: &CIImage,
) -> Option<Retained<CIImage>> {
    // SAFETY: Standard Core Image `CIBlendWithAlphaMask` filter blending
    // `inputImage` over `inputBackgroundImage` using `inputMaskImage`'s alpha.
    unsafe {
        let filter_name = NSString::from_str("CIBlendWithAlphaMask");
        let k_img = NSString::from_str("inputImage");
        let k_bg = NSString::from_str("inputBackgroundImage");
        let k_mask = NSString::from_str("inputMaskImage");
        let keys: [&NSString; 3] = [&k_img, &k_bg, &k_mask];
        let img_obj: &AnyObject = foreground;
        let bg_obj: &AnyObject = background;
        let mask_obj: &AnyObject = mask;
        let vals: [&AnyObject; 3] = [img_obj, bg_obj, mask_obj];
        let params = NSDictionary::from_slices(&keys, &vals);
        let filter = CIFilter::filterWithName_withInputParameters(&filter_name, Some(&params))?;
        filter.outputImage()
    }
}

/// Rasterizes brush polyline capsules into a 1-byte-per-pixel `kCIFormatA8`
/// alpha mask `CIImage` and returns `(mask_image, ci_bounding_rect)`.
fn build_brush_alpha_mask(
    points: &[LogicalPoint],
    selection_origin: LogicalPoint,
    scale_factor: f64,
    phys_radius: f64,
    w: u32,
    h: u32,
) -> Option<(Retained<CIImage>, CGRect)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut phys_pts = Vec::with_capacity(points.len());
    for p in points {
        let px = (p.x - selection_origin.x) * scale_factor;
        let py = (p.y - selection_origin.y) * scale_factor;
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
        phys_pts.push((px, py));
    }

    let pad = phys_radius.ceil().clamp(0.0, f64::from(i32::MAX / 4)) as i32 + 2;
    let bx1 = (min_x.floor() as i32)
        .saturating_sub(pad)
        .clamp(0, w as i32);
    let by1 = (min_y.floor() as i32)
        .saturating_sub(pad)
        .clamp(0, h as i32);
    let bx2 = (max_x.ceil() as i32).saturating_add(pad).clamp(0, w as i32);
    let by2 = (max_y.ceil() as i32).saturating_add(pad).clamp(0, h as i32);
    if bx2 <= bx1 || by2 <= by1 {
        return None;
    }

    let mask_w = (bx2 - bx1) as usize;
    let mask_h = (by2 - by1) as usize;
    let mut mask = vec![0u8; mask_w.saturating_mul(mask_h)];
    let r_inner = (phys_radius - 1.5).max(0.0);
    let r_outer = phys_radius + 0.5;
    let r_outer_sq = r_outer * r_outer;

    for idx in 0..phys_pts.len() {
        let (ax, ay) = phys_pts[idx];
        let (bx, by) = if idx + 1 < phys_pts.len() {
            phys_pts[idx + 1]
        } else {
            (ax, ay)
        };
        let seg_x1 = (ax.min(bx).floor() as i32)
            .saturating_sub(pad)
            .clamp(bx1, bx2);
        let seg_y1 = (ay.min(by).floor() as i32)
            .saturating_sub(pad)
            .clamp(by1, by2);
        let seg_x2 = (ax.max(bx).ceil() as i32)
            .saturating_add(pad)
            .clamp(bx1, bx2);
        let seg_y2 = (ay.max(by).ceil() as i32)
            .saturating_add(pad)
            .clamp(by1, by2);

        let dx = bx - ax;
        let dy = by - ay;
        let len_sq = dx * dx + dy * dy;

        for py in seg_y1..seg_y2 {
            let row = ((py - by1) as usize) * mask_w;
            let fy = f64::from(py) + 0.5;
            for px in seg_x1..seg_x2 {
                let fx = f64::from(px) + 0.5;
                let t = if len_sq > 1e-6 {
                    (((fx - ax) * dx + (fy - ay) * dy) / len_sq).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let cx = ax + t * dx;
                let cy = ay + t * dy;
                let d_sq = (fx - cx) * (fx - cx) + (fy - cy) * (fy - cy);
                if d_sq >= r_outer_sq {
                    continue;
                }
                let alpha = if d_sq <= r_inner * r_inner {
                    255u8
                } else {
                    let d = d_sq.sqrt();
                    let frac = ((r_outer - d) / (r_outer - r_inner).max(1e-3)).clamp(0.0, 1.0);
                    (frac * 255.0).round() as u8
                };
                let slot = &mut mask[row + ((px - bx1) as usize)];
                if alpha > *slot {
                    *slot = alpha;
                }
            }
        }
    }

    let mask_data = NSData::with_bytes(&mask);
    let mask_size = CGSize::new(mask_w as f64, mask_h as f64);
    let ci_bbox = CGRect::new(
        CGPoint::new(f64::from(bx1), f64::from((h as i32) - by2)),
        mask_size,
    );
    // SAFETY: `mask_data` has `mask_w * mask_h` bytes matching `kCIFormatA8` (1 byte/px).
    let raw_mask = unsafe {
        CIImage::imageWithBitmapData_bytesPerRow_size_format_colorSpace(
            &mask_data,
            mask_w,
            mask_size,
            kCIFormatA8,
            None,
        )
    };
    let translate = CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: ci_bbox.origin.x,
        ty: ci_bbox.origin.y,
    };
    // SAFETY: `raw_mask` is a valid `CIImage` and `translate` aligns the tight
    // mask bbox pixel-for-pixel with `ci_bbox` in Core Image bottom-left space.
    let mask_ci = unsafe { raw_mask.imageByApplyingTransform(translate) };
    Some((mask_ci, ci_bbox))
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::annotation::composite_annotations;
    use apus_core::coords::{LogicalRect, PhysicalSize};

    fn checkerboard_image(w: u32, h: u32) -> RgbaImageData {
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let bright = ((x / 8) + (y / 8)) % 2 == 0;
                if bright {
                    rgba[idx] = 240;
                    rgba[idx + 1] = 220;
                    rgba[idx + 2] = 40;
                    rgba[idx + 3] = 255;
                } else {
                    rgba[idx] = 20;
                    rgba[idx + 1] = 40;
                    rgba[idx + 2] = 200;
                    rgba[idx + 3] = 255;
                }
            }
        }
        RgbaImageData {
            size: PhysicalSize::new(w, h),
            rgba,
        }
    }

    fn current_rss_kib() -> u64 {
        let out = std::process::Command::new("/bin/ps")
            .args(["-o", "rss=", "-p", &std::process::id().to_string()])
            .output()
            .expect("ps -o rss= should succeed");
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u64>()
            .unwrap_or(0)
    }

    #[test]
    fn gpu_blur_rect_and_mosaic_modify_only_target_region_with_top_left_coords() {
        let orig = checkerboard_image(200, 200);
        let mut img = orig.clone();
        let shapes = vec![
            AnnotationShape::BlurRect {
                rect: LogicalRect::new(0.0, 0.0, 90.0, 80.0),
                blur_radius: 16,
            },
            AnnotationShape::Mosaic {
                rect: LogicalRect::new(100.0, 0.0, 90.0, 80.0),
                block_size: 16,
            },
        ];

        let handled = MacImageFilterBackend
            .apply_blur_mosaic(
                &mut img,
                PixelFormat::Bgra8,
                LogicalPoint::new(0.0, 0.0),
                1.0,
                &shapes,
            )
            .expect("Core Image GPU filter should succeed");
        assert!(handled);

        // Top-left (blur) and top-right (mosaic) must differ from original sharp checkerboard.
        let blur_diffs: usize = (10..70)
            .flat_map(|y| (10..80).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        let mosaic_diffs: usize = (10..70)
            .flat_map(|y| (110..180).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        assert!(
            blur_diffs > 200,
            "expected blurred top-left pixels, got {blur_diffs}"
        );
        assert!(
            mosaic_diffs > 200,
            "expected pixellated top-right pixels, got {mosaic_diffs}"
        );

        // Bottom half (y = 120..190) must remain completely untouched (proves top-left Y mapping).
        let bottom_diffs: usize = (120..190)
            .flat_map(|y| (10..190).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
            .count();
        assert_eq!(bottom_diffs, 0, "bottom region should remain untouched");
    }

    #[test]
    fn gpu_reverse_drag_negative_blur_and_mosaic_rects_modify_normalized_region() {
        let orig = checkerboard_image(200, 200);
        let mut img = orig.clone();
        let shapes = vec![
            AnnotationShape::BlurRect {
                rect: LogicalRect::new(90.0, 80.0, -90.0, -80.0),
                blur_radius: 16,
            },
            AnnotationShape::Mosaic {
                rect: LogicalRect::new(190.0, 80.0, -90.0, -80.0),
                block_size: 16,
            },
        ];

        let handled = MacImageFilterBackend
            .apply_blur_mosaic(
                &mut img,
                PixelFormat::Bgra8,
                LogicalPoint::new(0.0, 0.0),
                1.0,
                &shapes,
            )
            .expect("Core Image GPU filter should succeed");
        assert!(handled);

        let blur_diffs: usize = (10..70)
            .flat_map(|y| (10..80).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        let mosaic_diffs: usize = (10..70)
            .flat_map(|y| (110..180).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        assert!(
            blur_diffs > 200,
            "reverse-drag BlurRect must blur the normalized box, got {blur_diffs}"
        );
        assert!(
            mosaic_diffs > 200,
            "reverse-drag Mosaic must pixelate the normalized box, got {mosaic_diffs}"
        );
    }

    #[test]
    fn gpu_blur_brush_and_mosaic_brush_modify_stroke_pixels_only() {
        let orig = checkerboard_image(200, 200);
        let mut img = orig.clone();
        let shapes = vec![
            AnnotationShape::BlurBrush {
                points: vec![
                    LogicalPoint::new(30.0, 40.0),
                    LogicalPoint::new(150.0, 40.0),
                ],
                radius: 14.0,
            },
            AnnotationShape::MosaicBrush {
                points: vec![
                    LogicalPoint::new(30.0, 100.0),
                    LogicalPoint::new(150.0, 100.0),
                ],
                block_size: 12,
                radius: 14.0,
            },
        ];

        let handled = MacImageFilterBackend
            .apply_blur_mosaic(
                &mut img,
                PixelFormat::Rgba8,
                LogicalPoint::new(0.0, 0.0),
                1.0,
                &shapes,
            )
            .expect("GPU brush filter should succeed");
        assert!(handled);

        // Along y=40 (BlurBrush) and y=100 (MosaicBrush), pixels must change.
        let blur_stroke_diffs = (40..140)
            .map(|x| ((40 * 200 + x) * 4) as usize)
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        let mosaic_stroke_diffs = (40..140)
            .map(|x| ((100 * 200 + x) * 4) as usize)
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        assert!(
            blur_stroke_diffs > 30,
            "expected BlurBrush diffs, got {blur_stroke_diffs}"
        );
        assert!(
            mosaic_stroke_diffs > 30,
            "expected MosaicBrush diffs, got {mosaic_stroke_diffs}"
        );

        // Distant bottom area (y=170..195) must stay untouched.
        let distant_diffs = (170..195)
            .flat_map(|y| (10..190).map(move |x| ((y * 200 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
            .count();
        assert_eq!(distant_diffs, 0, "distant pixels must remain untouched");
    }

    #[test]
    fn gpu_brush_tight_bbox_mask_aligns_at_bottom_right_corner() {
        let orig = checkerboard_image(240, 240);
        let mut img = orig.clone();
        let shapes = vec![AnnotationShape::MosaicBrush {
            points: vec![
                LogicalPoint::new(180.0, 195.0),
                LogicalPoint::new(220.0, 195.0),
            ],
            block_size: 16,
            radius: 12.0,
        }];

        let handled = MacImageFilterBackend
            .apply_blur_mosaic(
                &mut img,
                PixelFormat::Rgba8,
                LogicalPoint::new(0.0, 0.0),
                1.0,
                &shapes,
            )
            .expect("offset brush filter should succeed");
        assert!(handled);

        // Stroke pixels near bottom-right corner must change.
        let stroke_diffs = (180..220)
            .map(|x| ((195 * 240 + x) * 4) as usize)
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 10)
            .count();
        assert!(
            stroke_diffs > 10,
            "expected bottom-right stroke diffs, got {stroke_diffs}"
        );

        // Top-left and vertically mirrored regions must remain untouched (proves tight mask translation).
        let top_half_diffs = (0..160)
            .flat_map(|y| (0..240).map(move |x| ((y * 240 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
            .count();
        assert_eq!(top_half_diffs, 0, "top region must not bleed or shift");

        let left_diffs = (160..240)
            .flat_map(|y| (0..160).map(move |x| ((y * 240 + x) * 4) as usize))
            .filter(|&i| img.rgba[i].abs_diff(orig.rgba[i]) > 2)
            .count();
        assert_eq!(left_diffs, 0, "left region must not bleed or shift");
    }

    #[test]
    fn benchmark_gpu_coreimage_vs_cpu_and_rss() {
        // 1. Warm up shared Metal CIContext once.
        let mut warm = checkerboard_image(256, 256);
        let warm_shapes = vec![AnnotationShape::BlurRect {
            rect: LogicalRect::new(0.0, 0.0, 256.0, 256.0),
            blur_radius: 16,
        }];
        MacImageFilterBackend
            .apply_blur_mosaic(
                &mut warm,
                PixelFormat::Bgra8,
                LogicalPoint::new(0.0, 0.0),
                1.0,
                &warm_shapes,
            )
            .expect("warmup");

        // 2. Benchmark 2560x1440 (2x Retina large selection: 1280x720 pt) BlurRect + Mosaic.
        let large_base = checkerboard_image(2560, 1440);
        let large_shapes = vec![
            AnnotationShape::BlurRect {
                rect: LogicalRect::new(40.0, 40.0, 700.0, 500.0),
                blur_radius: 20,
            },
            AnnotationShape::Mosaic {
                rect: LogicalRect::new(760.0, 40.0, 480.0, 500.0),
                block_size: 16,
            },
        ];

        let t_cpu = std::time::Instant::now();
        for _ in 0..5 {
            let mut img = large_base.clone();
            composite_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 2.0, &large_shapes);
        }
        let cpu_large_ms = t_cpu.elapsed().as_secs_f64() * 1000.0 / 5.0;

        let t_gpu = std::time::Instant::now();
        for _ in 0..5 {
            let mut img = large_base.clone();
            MacImageFilterBackend
                .apply_blur_mosaic(
                    &mut img,
                    PixelFormat::Bgra8,
                    LogicalPoint::new(0.0, 0.0),
                    2.0,
                    &large_shapes,
                )
                .expect("gpu large");
        }
        let gpu_large_ms = t_gpu.elapsed().as_secs_f64() * 1000.0 / 5.0;

        // 3. Measure 30x background-thread GPU filter calls in an isolated child
        // process so parallel `cargo test` allocations never skew process RSS.
        let exe = std::env::current_exe().expect("current_exe should resolve");
        let output = std::process::Command::new(exe)
            .env("APUS_RSS_PROBE_CHILD", "1")
            .args([
                "--exact",
                "macos::filter::tests::gpu_coreimage_rss_probe_child",
                "--nocapture",
            ])
            .output()
            .expect("isolated RSS probe child process should launch");
        let child_stderr = String::from_utf8_lossy(&output.stderr);
        eprintln!(
            "[Perf] 2560x1440 BlurRect+Mosaic (2x Retina): CPU={cpu_large_ms:.2} ms vs CoreImage GPU={gpu_large_ms:.2} ms ({:.1}x speedup)",
            cpu_large_ms / gpu_large_ms.max(0.01)
        );
        if !child_stderr.trim().is_empty() {
            eprintln!("{}", child_stderr.trim_end());
        }
        assert!(
            output.status.success(),
            "isolated CoreImage GPU RSS probe failed (status={:?}):\nstdout={}\nstderr={child_stderr}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
        );
    }

    #[test]
    fn gpu_coreimage_rss_probe_child() {
        if std::env::var_os("APUS_RSS_PROBE_CHILD").is_none() {
            return;
        }

        let (gpu_rss_ms, warmup_mib, final_mib, delta_mib) = std::thread::spawn(move || {
            let base = checkerboard_image(1280, 800);
            let shapes = vec![AnnotationShape::BlurRect {
                rect: LogicalRect::new(40.0, 40.0, 560.0, 320.0),
                blur_radius: 18,
            }];
            let mut warmup_kib = 0u64;
            let start = std::time::Instant::now();
            for iter in 1..=30 {
                let mut img = base.clone();
                MacImageFilterBackend
                    .apply_blur_mosaic(
                        &mut img,
                        PixelFormat::Bgra8,
                        LogicalPoint::new(0.0, 0.0),
                        2.0,
                        &shapes,
                    )
                    .expect("gpu stress");
                if iter == 5 {
                    warmup_kib = current_rss_kib();
                }
            }
            let avg_ms = start.elapsed().as_secs_f64() * 1000.0 / 30.0;
            let final_kib = current_rss_kib();
            let w_mib = warmup_kib as f64 / 1024.0;
            let f_mib = final_kib as f64 / 1024.0;
            (avg_ms, w_mib, f_mib, f_mib - w_mib)
        })
        .join()
        .expect("gpu stress thread");

        eprintln!(
            "[Perf] CoreImage GPU 30x background-thread (1280x800): avg {gpu_rss_ms:.2} ms/iter, RSS warmup={warmup_mib:.1} MiB -> final={final_mib:.1} MiB (delta {delta_mib:+.1} MiB)"
        );
        assert!(
            delta_mib < 48.0,
            "CoreImage GPU RSS grew by {delta_mib:.1} MiB (expected < 48.0 MiB)"
        );
    }
}
