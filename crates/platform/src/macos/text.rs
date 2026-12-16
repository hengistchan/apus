//! Native macOS CoreGraphics + AppKit text rasterizer for `AnnotationShape::Text`.
//!
//! Renders full Unicode (English, CJK, Emoji) directly into an RGBA8 buffer
//! using `CGBitmapContext` + `NSGraphicsContext` on any thread with zero extra
//! full-image buffer allocation.

use std::ffi::c_void;

use captr_core::annotation::AnnotationShape;
use captr_core::coords::LogicalPoint;
use captr_core::image::RgbaImageData;
use objc2::runtime::AnyObject;
use objc2_app_kit::{
    NSColor, NSFont, NSFontAttributeName, NSFontWeightMedium, NSForegroundColorAttributeName,
    NSGraphicsContext, NSStringDrawing,
};
use objc2_core_foundation::CGPoint;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    kCGColorSpaceSRGB,
};
use objc2_foundation::{NSAttributedStringKey, NSDictionary, NSString};

use crate::error::PlatformError;
use crate::traits::TextRasterizer;

/// macOS native text rasterizer backed by `CGBitmapContext` and `NSStringDrawing`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacTextRasterizer;

impl TextRasterizer for MacTextRasterizer {
    fn composite_text_annotations(
        &self,
        image: &mut RgbaImageData,
        selection_origin: LogicalPoint,
        scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<(), PlatformError> {
        let has_text = annotations
            .iter()
            .any(|shape| matches!(shape, AnnotationShape::Text { text, .. } if !text.is_empty()));
        if !has_text
            || image.size.width == 0
            || image.size.height == 0
            || !scale_factor.is_finite()
            || scale_factor <= 0.0
        {
            return Ok(());
        }

        let width = image.size.width as usize;
        let height = image.size.height as usize;
        let bytes_per_row = width.saturating_mul(4);
        if image.rgba.len() < bytes_per_row.saturating_mul(height) {
            return Err(PlatformError::Backend(
                "RGBA buffer smaller than declared dimensions".to_string(),
            ));
        }

        // SAFETY: `kCGColorSpaceSRGB` is an immutable CoreGraphics global string constant.
        let color_space =
            CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB })).ok_or_else(|| {
                PlatformError::Backend("failed to create sRGB CGColorSpace".to_string())
            })?;
        let bitmap_info =
            CGImageAlphaInfo::PremultipliedLast.0 | CGImageByteOrderInfo::Order32Big.0;

        // SAFETY: `image.rgba` is a valid, exclusively borrowed mutable RGBA8
        // slice of at least `bytes_per_row * height` bytes that outlives
        // `cg_ctx` and all drawing calls below.
        let cg_ctx = unsafe {
            CGBitmapContextCreate(
                image.rgba.as_mut_ptr().cast::<c_void>(),
                width,
                height,
                8,
                bytes_per_row,
                Some(&color_space),
                bitmap_info,
            )
        }
        .ok_or_else(|| {
            PlatformError::Backend(
                "failed to create CGBitmapContext for text rasterization".to_string(),
            )
        })?;

        // Flip CTM to top-left origin (Y downward) to match GPUI / LogicalPoint.
        CGContext::translate_ctm(Some(&cg_ctx), 0.0, height as f64);
        CGContext::scale_ctm(Some(&cg_ctx), 1.0, -1.0);

        objc2::rc::autoreleasepool(|_| {
            let prev_ctx = NSGraphicsContext::currentContext();
            let ns_ctx = NSGraphicsContext::graphicsContextWithCGContext_flipped(&cg_ctx, true);
            NSGraphicsContext::setCurrentContext(Some(&ns_ctx));

            for shape in annotations {
                let AnnotationShape::Text {
                    position,
                    text,
                    color,
                    font_size,
                } = shape
                else {
                    continue;
                };
                if text.is_empty() {
                    continue;
                }

                let px = (position.x - selection_origin.x) * scale_factor;
                let py = (position.y - selection_origin.y) * scale_factor;
                let phys_font_size = (*font_size * scale_factor).clamp(8.0, 256.0);

                // SAFETY: `NSFontWeightMedium`, `NSFontAttributeName`, and
                // `NSForegroundColorAttributeName` are immutable AppKit constants,
                // and `drawAtPoint_withAttributes` draws into the active offscreen
                // `NSGraphicsContext` bound above.
                unsafe {
                    let font = NSFont::systemFontOfSize_weight(phys_font_size, NSFontWeightMedium);
                    let ns_color = NSColor::colorWithSRGBRed_green_blue_alpha(
                        f64::from(color.r) / 255.0,
                        f64::from(color.g) / 255.0,
                        f64::from(color.b) / 255.0,
                        f64::from(color.a) / 255.0,
                    );
                    let keys: [&NSAttributedStringKey; 2] =
                        [NSFontAttributeName, NSForegroundColorAttributeName];
                    let font_obj: &AnyObject = &font;
                    let color_obj: &AnyObject = &ns_color;
                    let values: [&AnyObject; 2] = [font_obj, color_obj];
                    let attrs = NSDictionary::from_slices(&keys, &values);

                    let ns_text = NSString::from_str(text);
                    ns_text.drawAtPoint_withAttributes(CGPoint::new(px, py), Some(&attrs));
                }
            }

            NSGraphicsContext::setCurrentContext(prev_ctx.as_deref());
        });
        CGContext::flush(Some(&cg_ctx));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use captr_core::coords::PhysicalSize;
    use captr_core::image::RgbaColor;

    #[test]
    fn rasterizes_unicode_text_onto_rgba_buffer() {
        let size = PhysicalSize::new(240, 80);
        let mut img = RgbaImageData {
            size,
            rgba: vec![255u8; (size.width * size.height * 4) as usize],
        };
        let shapes = vec![AnnotationShape::Text {
            position: LogicalPoint::new(10.0, 12.0),
            text: "Hello 测试".to_string(),
            color: RgbaColor::new(239, 68, 68, 255),
            font_size: 20.0,
        }];

        MacTextRasterizer
            .composite_text_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 1.0, &shapes)
            .expect("text rasterization should succeed");

        // Verify that red-tinted non-white text pixels were painted in the target region.
        let painted = img
            .rgba
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|px| px[0] > 180 && px[1] < 200 && px[2] < 200)
            .count();
        assert!(painted > 40, "expected painted text pixels, got {painted}");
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
    fn background_thread_autoreleasepool_bounds_rss_growth() {
        // Measure background-thread ObjC RSS growth in an isolated child process
        // so parallel `cargo test` sibling allocations never inflate process RSS.
        let exe = std::env::current_exe().expect("current_exe should resolve");
        let output = std::process::Command::new(exe)
            .env("CAPTR_TEXT_RSS_PROBE_CHILD", "1")
            .args([
                "--exact",
                "macos::text::tests::background_thread_autoreleasepool_rss_probe_child",
                "--nocapture",
            ])
            .output()
            .expect("isolated text RSS probe child process should launch");
        let child_stderr = String::from_utf8_lossy(&output.stderr);
        if !child_stderr.trim().is_empty() {
            eprintln!("{}", child_stderr.trim_end());
        }
        assert!(
            output.status.success(),
            "isolated text RSS probe failed (status={:?}):\nstdout={}\nstderr={child_stderr}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
        );
    }

    #[test]
    fn background_thread_autoreleasepool_rss_probe_child() {
        if std::env::var_os("CAPTR_TEXT_RSS_PROBE_CHILD").is_none() {
            return;
        }

        let (avg_ms, warmup_mib, final_mib, delta_mib) = std::thread::spawn(|| {
            let size = PhysicalSize::new(1200, 800);
            let mut img = RgbaImageData {
                size,
                rgba: vec![240u8; (size.width * size.height * 4) as usize],
            };
            let shapes = vec![
                AnnotationShape::Text {
                    position: LogicalPoint::new(24.0, 32.0),
                    text: "Captr Autoreleasepool Perf Stress 测试 🚀".to_string(),
                    color: RgbaColor::new(239, 68, 68, 255),
                    font_size: 28.0,
                },
                AnnotationShape::Text {
                    position: LogicalPoint::new(24.0, 96.0),
                    text: "Persistent worker thread without NSRunLoop".to_string(),
                    color: RgbaColor::new(15, 23, 42, 255),
                    font_size: 18.0,
                },
            ];

            let mut warmup_rss_kib = 0u64;
            let start = std::time::Instant::now();
            for iter in 1..=30 {
                MacTextRasterizer
                    .composite_text_annotations(&mut img, LogicalPoint::new(0.0, 0.0), 2.0, &shapes)
                    .expect("text rasterization should succeed");
                if iter == 5 {
                    warmup_rss_kib = current_rss_kib();
                }
            }
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            let final_rss_kib = current_rss_kib();
            let warmup_mib = warmup_rss_kib as f64 / 1024.0;
            let final_mib = final_rss_kib as f64 / 1024.0;
            let delta_mib = final_mib - warmup_mib;
            (elapsed_ms / 30.0, warmup_mib, final_mib, delta_mib)
        })
        .join()
        .expect("worker thread should not panic");

        eprintln!(
            "[Perf] MacTextRasterizer 30x background-thread autoreleasepool: avg {avg_ms:.2} ms/iter, RSS warmup={warmup_mib:.1} MiB -> final={final_mib:.1} MiB (delta {delta_mib:+.1} MiB)"
        );
        assert!(
            delta_mib < 32.0,
            "background-thread ObjC RSS grew by {delta_mib:.1} MiB (expected < 32.0 MiB)"
        );
    }
}
