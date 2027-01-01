//! Thread-safe native macOS CoreGraphics + CoreText rasterizer for
//! `AnnotationShape::Text`.
//!
//! Renders full Unicode (Latin, CJK, Emoji, and multi-line text) directly into
//! a caller-owned RGBA8 buffer using `CGBitmapContext` + `CTFont` + `CTLine`
//! without touching AppKit (`NSGraphicsContext` / `NSFont` / `NSStringDrawing`).
//!
//! Because CoreFoundation, CoreGraphics, and CoreText operate strictly on
//! thread-local / caller-owned value and context objects with no AppKit main-
//! thread UI state, this rasterizer is safe to call from any background worker
//! thread (such as NSH `blocking` tasks).

use std::ffi::c_void;

use apus_core::annotation::AnnotationShape;
use apus_core::coords::LogicalPoint;
use apus_core::image::RgbaImageData;
use objc2_core_foundation::{
    CFAttributedString, CFDictionary, CFNumber, CFRetained, CFString, CFType, CGAffineTransform,
};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColor, CGColorSpace, CGContext, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};
use objc2_core_text::{
    CTFont, CTFontDescriptor, CTFontUIFontType, CTLine, kCTFontAttributeName,
    kCTFontTraitsAttribute, kCTFontWeightTrait, kCTForegroundColorAttributeName,
};

use crate::error::PlatformError;
use crate::traits::TextRasterizer;

/// Normalized CoreText weight matching Apple's `NSFontWeightMedium` (`0.23`).
const SYSTEM_FONT_WEIGHT_MEDIUM: f64 = 0.23;

/// macOS native text rasterizer backed exclusively by CoreGraphics and CoreText.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacTextRasterizer;

fn create_system_medium_font(phys_font_size: f64) -> Option<CFRetained<CTFont>> {
    // SAFETY: `CTFontCreateUIFontForLanguage` is thread-safe and returns an
    // immutable system UI `CTFont` with automatic Unicode/CJK/Emoji fallback.
    let base_font = unsafe {
        CTFont::new_ui_font_for_language(CTFontUIFontType::System, phys_font_size, None)
    }?;
    let weight_num = CFNumber::new_f64(SYSTEM_FONT_WEIGHT_MEDIUM);
    // SAFETY: `kCTFontWeightTrait` and `kCTFontTraitsAttribute` are immutable
    // static CoreText keys; all dictionary entries are valid CF objects.
    let traits_dict = unsafe {
        CFDictionary::<CFString, CFNumber>::from_slices(&[kCTFontWeightTrait], &[&weight_num])
    };
    // SAFETY: `kCTFontTraitsAttribute` is a static CoreText key and `traits_dict`
    // is a live retained `CFDictionary` passed as a single-element slice.
    let attrs_dict = unsafe {
        CFDictionary::<CFString, CFDictionary>::from_slices(
            &[kCTFontTraitsAttribute],
            &[traits_dict.as_opaque()],
        )
    };
    // SAFETY: `attrs_dict` is a valid `CFDictionary` of CoreText descriptor attributes.
    let descriptor = unsafe { CTFontDescriptor::with_attributes(attrs_dict.as_opaque()) };
    // SAFETY: `base_font` and `descriptor` are valid CF objects; null matrix
    // preserves the identity font matrix.
    Some(unsafe {
        base_font.copy_with_attributes(phys_font_size, std::ptr::null(), Some(&descriptor))
    })
}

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
        let bytes_per_row = width
            .checked_mul(4)
            .ok_or_else(|| PlatformError::Backend("RGBA row stride overflow".to_string()))?;
        let total_bytes = bytes_per_row
            .checked_mul(height)
            .ok_or_else(|| PlatformError::Backend("RGBA buffer size overflow".to_string()))?;
        if image.rgba.len() < total_bytes {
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

        // Keep `cg_ctx` in CoreGraphics's native bottom-left coordinate space
        // with an identity text matrix so `CTLine::draw` renders upright glyphs.
        CGContext::set_text_matrix(
            Some(&cg_ctx),
            CGAffineTransform {
                a: 1.0,
                b: 0.0,
                c: 0.0,
                d: 1.0,
                tx: 0.0,
                ty: 0.0,
            },
        );

        let height_f = height as f64;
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

            let Some(font) = create_system_medium_font(phys_font_size) else {
                continue;
            };
            let cg_color = CGColor::new_srgb(
                f64::from(color.r) / 255.0,
                f64::from(color.g) / 255.0,
                f64::from(color.b) / 255.0,
                f64::from(color.a) / 255.0,
            );

            // SAFETY: `font` is a valid immutable `CTFont`.
            let (ascent, descent, leading) =
                unsafe { (font.ascent(), font.descent(), font.leading()) };
            let line_height = (ascent + descent + leading).max(phys_font_size);

            // SAFETY: `kCTFontAttributeName` and `kCTForegroundColorAttributeName`
            // are immutable static CoreText keys matching `CTFont` and `CGColor`.
            let attrs = unsafe {
                let font_cf: &CFType = font.as_ref();
                let color_cf: &CFType = cg_color.as_ref();
                CFDictionary::<CFString, CFType>::from_slices(
                    &[kCTFontAttributeName, kCTForegroundColorAttributeName],
                    &[font_cf, color_cf],
                )
            };

            for (line_idx, raw_line) in text.split('\n').enumerate() {
                if raw_line.is_empty() {
                    continue;
                }
                let cf_str = CFString::from_str(raw_line);
                // SAFETY: `cf_str` and `attrs` are valid CF objects.
                let Some(attr_str) = (unsafe {
                    CFAttributedString::new(None, Some(&cf_str), Some(attrs.as_opaque()))
                }) else {
                    continue;
                };
                // SAFETY: `attr_str` is a valid `CFAttributedString` and `cg_ctx`
                // is an exclusively owned `CGBitmapContext`.
                let line = unsafe { CTLine::with_attributed_string(&attr_str) };
                let baseline_top_y = py + (line_idx as f64) * line_height + ascent;
                let cg_baseline_y = height_f - baseline_top_y;
                CGContext::set_text_position(Some(&cg_ctx), px, cg_baseline_y);
                // SAFETY: `line` and `cg_ctx` are valid and non-shared.
                unsafe {
                    line.draw(&cg_ctx);
                }
            }
        }

        CGContext::flush(Some(&cg_ctx));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::coords::PhysicalSize;
    use apus_core::image::RgbaColor;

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

    #[test]
    fn concurrent_background_threads_rasterize_multiline_unicode_safely() {
        let handles: Vec<_> = (0..4)
            .map(|tid| {
                std::thread::spawn(move || {
                    let size = PhysicalSize::new(320, 140);
                    let mut img = RgbaImageData {
                        size,
                        rgba: vec![255u8; (size.width * size.height * 4) as usize],
                    };
                    let shapes = vec![AnnotationShape::Text {
                        position: LogicalPoint::new(12.0, 12.0),
                        text: format!("Thread {tid} 测试\nLine 2 🚀"),
                        color: RgbaColor::new(220, 38, 38, 255),
                        font_size: 20.0,
                    }];
                    for _ in 0..5 {
                        MacTextRasterizer
                            .composite_text_annotations(
                                &mut img,
                                LogicalPoint::new(0.0, 0.0),
                                1.0,
                                &shapes,
                            )
                            .expect("background CoreText rasterization should succeed");
                    }
                    let painted = img
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .filter(|px| px[0] > 170 && px[1] < 200 && px[2] < 200)
                        .count();
                    assert!(
                        painted > 60,
                        "thread {tid} painted too few pixels: {painted}"
                    );
                })
            })
            .collect();
        for h in handles {
            h.join().expect("worker thread must not panic");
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
    fn background_thread_autoreleasepool_bounds_rss_growth() {
        // Measure background-thread CoreText RSS growth in an isolated child
        // process so parallel `cargo test` sibling allocations never inflate RSS.
        let exe = std::env::current_exe().expect("current_exe should resolve");
        let output = std::process::Command::new(exe)
            .env("APUS_TEXT_RSS_PROBE_CHILD", "1")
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
        if std::env::var_os("APUS_TEXT_RSS_PROBE_CHILD").is_none() {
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
                    text: "Apus CoreText Perf Stress 测试 🚀".to_string(),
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
            "[Perf] MacTextRasterizer 30x background-thread CoreText: avg {avg_ms:.2} ms/iter, RSS warmup={warmup_mib:.1} MiB -> final={final_mib:.1} MiB (delta {delta_mib:+.1} MiB)"
        );
        assert!(
            delta_mib < 32.0,
            "background-thread CoreText RSS grew by {delta_mib:.1} MiB (expected < 32.0 MiB)"
        );
    }
}
