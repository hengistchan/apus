//! Offline macOS OCR engine powered by Apple Vision (`VNRecognizeTextRequest`).
//!
//! Designed to run off the main thread so UI rendering remains 120fps while
//! Vision performs neural text recognition on Retina image buffers.
//!
//! When running inside the desktop app, [`enable_vision_worker_subprocess`]
//! routes Vision inference into an isolated `--vision-worker` child process
//! (reusing the same executable) that exits automatically after 25 seconds of
//! inactivity so Apple Vision's 50–140 MiB `Espresso`/`BNNS` model buffers are
//! returned to macOS rather than staying resident in the main process.

use std::time::Instant;

use apus_core::coords::PhysicalSize;
use apus_core::ocr::vision_normalized_to_top_left;
use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNDetectBarcodesRequest, VNImageOption, VNImageRequestHandler, VNRecognizeTextRequest,
    VNRequest, VNRequestTextRecognitionLevel,
};

use super::ocr_subprocess::{
    detect_barcodes_via_worker, is_vision_worker_enabled, recognize_and_detect_barcodes_via_worker,
    recognize_via_worker,
};
pub use super::ocr_subprocess::{
    enable_vision_worker_subprocess, run_vision_worker_loop, shutdown_vision_worker,
};
use crate::error::PlatformError;
use crate::traits::{BarcodeDetection, CombinedOcrResult, OcrBlock, OcrEngine};

/// macOS offline [`OcrEngine`] backed by Apple Vision `VNRecognizeTextRequest`.
#[derive(Debug, Default, Clone, Copy)]
pub struct MacVisionOcrEngine;

impl OcrEngine for MacVisionOcrEngine {
    fn prewarm(&self) {
        let started = Instant::now();
        let (rgba, size) = render_prewarm_glyph_rgba();
        match self.recognize_rgba(&rgba, size) {
            Ok(_) => tracing::debug!(
                elapsed_ms = started.elapsed().as_millis(),
                isolated_worker = is_vision_worker_enabled(),
                "prewarmed Apple Vision OCR model"
            ),
            Err(err) => tracing::debug!(error = %err, "Apple Vision OCR prewarm skipped"),
        }
    }

    fn recognize_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError> {
        if size.width == 0 || size.height == 0 {
            return Ok(Vec::new());
        }

        if is_vision_worker_enabled()
            && let Some(result) = recognize_via_worker(rgba, size)
        {
            return result;
        }

        recognize_rgba_in_process(rgba, size)
    }

    fn detect_barcodes_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> Result<Vec<BarcodeDetection>, PlatformError> {
        if size.width == 0 || size.height == 0 {
            return Ok(Vec::new());
        }

        if is_vision_worker_enabled()
            && let Some(result) = detect_barcodes_via_worker(rgba, size)
        {
            return result;
        }

        detect_barcodes_rgba_in_process(rgba, size)
    }

    fn recognize_and_detect_barcodes_rgba(
        &self,
        rgba: &[u8],
        size: PhysicalSize,
    ) -> CombinedOcrResult {
        if size.width == 0 || size.height == 0 {
            return (Ok(Vec::new()), Ok(Vec::new()));
        }

        if is_vision_worker_enabled()
            && let Some(result) = recognize_and_detect_barcodes_via_worker(rgba, size)
        {
            return result;
        }

        recognize_and_detect_barcodes_in_process(rgba, size)
    }
}

fn normalize_symbology_name(raw: &str) -> String {
    raw.strip_prefix("VNBarcodeSymbology")
        .unwrap_or(raw)
        .to_string()
}

/// Returns `Some(raw)` when a barcode payload contains non-whitespace content.
///
/// Preserves raw characters verbatim so multi-line vCard/VEVENT/TSV payloads
/// keep their separators and downstream `is_safe_https_url()` checks can
/// reject control, bidi, and zero-width characters instead of receiving a
/// silently mutated URL.
fn filter_non_empty_barcode_payload(raw: &str) -> Option<String> {
    if raw.trim().is_empty() {
        None
    } else {
        Some(raw.to_string())
    }
}

pub(super) fn detect_barcodes_rgba_in_process(
    rgba: &[u8],
    size: PhysicalSize,
) -> Result<Vec<BarcodeDetection>, PlatformError> {
    if size.width == 0 || size.height == 0 {
        return Ok(Vec::new());
    }

    let started = Instant::now();
    let cg_image = rgba_to_cg_image(rgba, size)?;

    autoreleasepool(|_| {
        // SAFETY: `VNDetectBarcodesRequest::new()` initializes a default request
        // scanning all supported symbologies.
        let request = unsafe { VNDetectBarcodesRequest::new() };
        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        // SAFETY: `cg_image` and `options` are valid retained CoreGraphics / Foundation objects.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg_image,
                &options,
            )
        };

        let request_ref: &VNRequest = &request;
        let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[request_ref]);

        handler.performRequests_error(&requests).map_err(|err| {
            PlatformError::Backend(format!("Vision barcode detection failed: {err}"))
        })?;

        // SAFETY: `request.results()` is called after `performRequests_error` succeeded.
        let Some(observations) = (unsafe { request.results() }) else {
            return Ok(Vec::new());
        };

        let mut detections = Vec::with_capacity(observations.len());
        for obs in observations.iter() {
            // SAFETY: `payloadStringValue()` returns an optional immutable `NSString`.
            let Some(payload_ns) = (unsafe { obs.payloadStringValue() }) else {
                continue;
            };
            let Some(payload) = filter_non_empty_barcode_payload(&payload_ns.to_string()) else {
                continue;
            };
            // SAFETY: `symbology()` returns the observation's symbology identifier string.
            let kind = normalize_symbology_name(&unsafe { obs.symbology() }.to_string());
            // SAFETY: `boundingBox()` returns the normalized bottom-left CGRect in `[0, 1]`.
            let bbox = unsafe { obs.boundingBox() };
            let normalized_bounds = vision_normalized_to_top_left(
                bbox.origin.x,
                bbox.origin.y,
                bbox.size.width,
                bbox.size.height,
            );
            detections.push(BarcodeDetection {
                payload,
                kind,
                normalized_bounds,
            });
        }

        tracing::debug!(
            width = size.width,
            height = size.height,
            barcodes = detections.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "Apple Vision barcode detection completed"
        );
        Ok(detections)
    })
}

pub(super) fn recognize_rgba_in_process(
    rgba: &[u8],
    size: PhysicalSize,
) -> Result<Vec<OcrBlock>, PlatformError> {
    if size.width == 0 || size.height == 0 {
        return Ok(Vec::new());
    }

    let started = Instant::now();
    let cg_image = rgba_to_cg_image(rgba, size)?;

    autoreleasepool(|_| {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        // Explicitly listing primary languages avoids Apple Vision's 15+ second
        // global auto-language-detection sweep while keeping full Chinese +
        // English accuracy in ~150-400ms.
        request.setAutomaticallyDetectsLanguage(false);
        let zh_hans = NSString::from_str("zh-Hans");
        let zh_hant = NSString::from_str("zh-Hant");
        let en_us = NSString::from_str("en-US");
        let langs = NSArray::from_slice(&[&*zh_hans, &*zh_hant, &*en_us]);
        request.setRecognitionLanguages(&langs);

        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        // SAFETY: `cg_image` and `options` are valid retained CoreGraphics / Foundation objects.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg_image,
                &options,
            )
        };

        let request_ref: &VNRequest = &request;
        let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[request_ref]);

        handler
            .performRequests_error(&requests)
            .map_err(|err| PlatformError::Backend(format!("Vision OCR failed: {err}")))?;

        let Some(observations) = request.results() else {
            return Ok(Vec::new());
        };

        let mut blocks = Vec::with_capacity(observations.len());
        for obs in observations.iter() {
            let candidates = obs.topCandidates(1);
            let Some(best) = candidates.firstObject() else {
                continue;
            };
            let text = best.string().to_string();
            if text.trim().is_empty() {
                continue;
            }
            let confidence = best.confidence();
            // SAFETY: `boundingBox()` returns the normalized bottom-left CGRect in `[0, 1]`.
            let bbox = unsafe { obs.boundingBox() };
            let normalized_bounds = vision_normalized_to_top_left(
                bbox.origin.x,
                bbox.origin.y,
                bbox.size.width,
                bbox.size.height,
            );
            blocks.push(OcrBlock {
                text,
                normalized_bounds,
                confidence,
            });
        }

        tracing::debug!(
            width = size.width,
            height = size.height,
            blocks = blocks.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "Apple Vision OCR completed"
        );
        Ok(blocks)
    })
}

/// Runs both `VNRecognizeTextRequest` and `VNDetectBarcodesRequest` against a
/// single `CGImage` and `VNImageRequestHandler` so Apple Vision shares its
/// image pyramid across both passes.
pub(super) fn recognize_and_detect_barcodes_in_process(
    rgba: &[u8],
    size: PhysicalSize,
) -> CombinedOcrResult {
    if size.width == 0 || size.height == 0 {
        return (Ok(Vec::new()), Ok(Vec::new()));
    }

    let started = Instant::now();
    let cg_image = match rgba_to_cg_image(rgba, size) {
        Ok(img) => img,
        Err(err) => {
            let msg = err.to_string();
            return (Err(err), Err(PlatformError::Backend(msg)));
        }
    };

    autoreleasepool(|_| {
        let text_req = VNRecognizeTextRequest::new();
        text_req.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        text_req.setUsesLanguageCorrection(true);
        text_req.setAutomaticallyDetectsLanguage(false);
        let zh_hans = NSString::from_str("zh-Hans");
        let zh_hant = NSString::from_str("zh-Hant");
        let en_us = NSString::from_str("en-US");
        let langs = NSArray::from_slice(&[&*zh_hans, &*zh_hant, &*en_us]);
        text_req.setRecognitionLanguages(&langs);

        // SAFETY: `VNDetectBarcodesRequest::new()` initializes a default barcode request.
        let barcode_req = unsafe { VNDetectBarcodesRequest::new() };
        let options: Retained<NSDictionary<VNImageOption, AnyObject>> = NSDictionary::new();
        // SAFETY: `cg_image` and `options` are valid retained CoreGraphics / Foundation objects.
        let handler = unsafe {
            VNImageRequestHandler::initWithCGImage_options(
                VNImageRequestHandler::alloc(),
                &cg_image,
                &options,
            )
        };

        let text_ref: &VNRequest = &text_req;
        let barcode_ref: &VNRequest = &barcode_req;
        let requests: Retained<NSArray<VNRequest>> = NSArray::from_slice(&[text_ref, barcode_ref]);

        if handler.performRequests_error(&requests).is_err() {
            // Isolate partial failures (e.g. unsupported barcode runtime) so
            // text recognition still succeeds if only one request fails.
            return (
                recognize_rgba_in_process(rgba, size),
                detect_barcodes_rgba_in_process(rgba, size),
            );
        }

        let mut blocks = Vec::new();
        if let Some(observations) = text_req.results() {
            blocks.reserve(observations.len());
            for obs in observations.iter() {
                let candidates = obs.topCandidates(1);
                let Some(best) = candidates.firstObject() else {
                    continue;
                };
                let text = best.string().to_string();
                if text.trim().is_empty() {
                    continue;
                }
                let confidence = best.confidence();
                // SAFETY: `boundingBox()` returns the normalized bottom-left CGRect in `[0, 1]`.
                let bbox = unsafe { obs.boundingBox() };
                let normalized_bounds = vision_normalized_to_top_left(
                    bbox.origin.x,
                    bbox.origin.y,
                    bbox.size.width,
                    bbox.size.height,
                );
                blocks.push(OcrBlock {
                    text,
                    normalized_bounds,
                    confidence,
                });
            }
        }

        let mut detections = Vec::new();
        // SAFETY: `barcode_req.results()` is called after `performRequests_error` succeeded.
        if let Some(observations) = unsafe { barcode_req.results() } {
            detections.reserve(observations.len());
            for obs in observations.iter() {
                // SAFETY: `payloadStringValue()` returns an optional immutable `NSString`.
                let Some(payload_ns) = (unsafe { obs.payloadStringValue() }) else {
                    continue;
                };
                let Some(payload) = filter_non_empty_barcode_payload(&payload_ns.to_string())
                else {
                    continue;
                };
                // SAFETY: `symbology()` returns the observation's symbology identifier string.
                let kind = normalize_symbology_name(&unsafe { obs.symbology() }.to_string());
                // SAFETY: `boundingBox()` returns the normalized bottom-left CGRect in `[0, 1]`.
                let bbox = unsafe { obs.boundingBox() };
                let normalized_bounds = vision_normalized_to_top_left(
                    bbox.origin.x,
                    bbox.origin.y,
                    bbox.size.width,
                    bbox.size.height,
                );
                detections.push(BarcodeDetection {
                    payload,
                    kind,
                    normalized_bounds,
                });
            }
        }

        tracing::debug!(
            width = size.width,
            height = size.height,
            blocks = blocks.len(),
            barcodes = detections.len(),
            elapsed_ms = started.elapsed().as_millis(),
            "Apple Vision combined OCR + barcode pass completed"
        );
        (Ok(blocks), Ok(detections))
    })
}

fn rgba_to_cg_image(rgba: &[u8], size: PhysicalSize) -> Result<CFRetained<CGImage>, PlatformError> {
    let width = size.width as usize;
    let height = size.height as usize;
    let bytes_per_row = width
        .checked_mul(4)
        .ok_or_else(|| PlatformError::Backend("OCR image row stride overflow".to_string()))?;
    let expected_len = bytes_per_row
        .checked_mul(height)
        .ok_or_else(|| PlatformError::Backend("OCR image buffer size overflow".to_string()))?;
    if rgba.len() < expected_len {
        return Err(PlatformError::Backend(format!(
            "OCR RGBA buffer too small: got {}, expected {expected_len}",
            rgba.len()
        )));
    }

    let cf_len = isize::try_from(expected_len)
        .map_err(|_| PlatformError::Backend("OCR image byte length exceeds CFIndex".to_string()))?;
    // SAFETY: `rgba[..expected_len]` is valid for `cf_len` bytes while `CFData::new`
    // copies the bytes into an immutable `CFData` buffer (single copy, no bitmap context).
    let cf_data = unsafe { CFData::new(None, rgba.as_ptr(), cf_len) }
        .ok_or_else(|| PlatformError::Backend("failed to create CFData for OCR".to_string()))?;
    let provider = CGDataProvider::with_cf_data(Some(&cf_data))
        .ok_or_else(|| PlatformError::Backend("failed to create CGDataProvider".to_string()))?;
    let color_space = CGColorSpace::new_device_rgb()
        .ok_or_else(|| PlatformError::Backend("failed to create RGB CGColorSpace".to_string()))?;
    let bitmap_info = CGBitmapInfo(CGImageAlphaInfo::Last.0 | CGImageByteOrderInfo::Order32Big.0);

    // SAFETY: `provider` holds `expected_len >= bytes_per_row * height` bytes of
    // 8-bpc straight RGBA (`Order32Big | Last`) and `decode` is null.
    unsafe {
        CGImage::new(
            width,
            height,
            8,
            32,
            bytes_per_row,
            Some(&color_space),
            bitmap_info,
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
    .ok_or_else(|| PlatformError::Backend("CGImageCreate failed for OCR".to_string()))
}

/// Renders a tiny 64×32 high-contrast `"A"` glyph so Vision prewarming actually
/// loads the text recognition neural model and language lexicons (blank images
/// short-circuit after text detection).
fn render_prewarm_glyph_rgba() -> (Vec<u8>, PhysicalSize) {
    const GLYPH_A: [&str; 7] = [
        ".###.", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
    ];
    let width = 64u32;
    let height = 32u32;
    let mut rgba = vec![255u8; (width * height * 4) as usize];
    let scale = 3u32;
    let start_x = 24u32;
    let start_y = 5u32;
    for (row, line) in GLYPH_A.iter().enumerate() {
        for (col, ch) in line.bytes().enumerate() {
            if ch == b'#' {
                for dy in 0..scale {
                    for dx in 0..scale {
                        let x = start_x + (col as u32) * scale + dx;
                        let y = start_y + (row as u32) * scale + dy;
                        let idx = ((y * width + x) * 4) as usize;
                        rgba[idx] = 15;
                        rgba[idx + 1] = 15;
                        rgba[idx + 2] = 15;
                        rgba[idx + 3] = 255;
                    }
                }
            }
        }
    }
    (rgba, PhysicalSize::new(width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_non_empty_barcode_payload_preserves_raw_and_skips_blank() {
        assert_eq!(filter_non_empty_barcode_payload(""), None);
        assert_eq!(filter_non_empty_barcode_payload("   \t\n\r  "), None);

        // Multi-line structured payloads keep their delimiters verbatim.
        let vcard = "BEGIN:VCARD\r\nFN:Ada\tLovelace\nEND:VCARD";
        assert_eq!(
            filter_non_empty_barcode_payload(vcard),
            Some(vcard.to_string())
        );

        // URLs with control/bidi/zero-width chars are NOT silently mutated so
        // downstream `is_safe_https_url()` continues to reject them.
        let evil_url = "https://example.com/\u{202e}a\x07b\u{200b}\u{feff}\n";
        let kept = filter_non_empty_barcode_payload(evil_url).expect("non-blank payload kept");
        assert_eq!(kept, evil_url);
        assert!(!apus_core::ocr::is_safe_https_url(&kept));

        assert_eq!(
            filter_non_empty_barcode_payload("Wi-Fi Name 123"),
            Some("Wi-Fi Name 123".to_string())
        );
    }

    #[test]
    fn vision_ocr_handles_empty_and_blank_rgba_buffers_without_error() {
        let engine = MacVisionOcrEngine;

        // Zero-sized buffer returns empty cleanly.
        let empty = engine.recognize_rgba(&[], PhysicalSize::new(0, 0));
        assert!(empty.is_ok());
        assert!(empty.unwrap_or_default().is_empty());

        // Real 128x64 solid white RGBA buffer executes the full Apple Vision
        // pipeline off the main thread without Obj-C exceptions or crashes.
        let size = PhysicalSize::new(128, 64);
        let rgba = vec![255u8; (size.width * size.height * 4) as usize];
        let result = engine.recognize_rgba(&rgba, size);
        assert!(result.is_ok(), "Apple Vision OCR failed: {result:?}");

        // Barcode detection handles empty and blank images cleanly too.
        let empty_barcodes = engine.detect_barcodes_rgba(&[], PhysicalSize::new(0, 0));
        assert_eq!(empty_barcodes.ok(), Some(Vec::new()));
        let blank_barcodes = engine.detect_barcodes_rgba(&rgba, size);
        assert!(
            blank_barcodes.is_ok(),
            "Apple Vision barcode detection failed: {blank_barcodes:?}"
        );
        assert_eq!(normalize_symbology_name("VNBarcodeSymbologyQR"), "QR");
        assert_eq!(normalize_symbology_name("CustomCode"), "CustomCode");
    }

    #[test]
    fn vision_ocr_recognizes_real_rendered_text() {
        let engine = MacVisionOcrEngine;
        engine.prewarm();
        let (rgba, size) = render_test_banner_rgba();
        let blocks = engine
            .recognize_rgba(&rgba, size)
            .expect("Apple Vision OCR should succeed on rendered text");
        let combined: String = blocks
            .iter()
            .map(|b| b.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        eprintln!("Vision OCR recognized blocks: {blocks:?}");
        assert!(
            combined.to_uppercase().contains("HELLO"),
            "expected Vision OCR to recognize 'HELLO', got: {combined:?} (blocks={blocks:?})"
        );
    }

    fn render_test_banner_rgba() -> (Vec<u8>, PhysicalSize) {
        // Crisp 5x7 bitmap glyphs for "HELLO" scaled 6x on a 420x120 white canvas.
        const GLYPHS: [&[&str]; 5] = [
            &[
                "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
            ],
            &[
                "#####", "#....", "#....", "####.", "#....", "#....", "#####",
            ],
            &[
                "#....", "#....", "#....", "#....", "#....", "#....", "#####",
            ],
            &[
                "#....", "#....", "#....", "#....", "#....", "#....", "#####",
            ],
            &[
                ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
            ],
        ];

        let width = 420u32;
        let height = 120u32;
        let mut rgba = vec![255u8; (width * height * 4) as usize];
        let scale = 6u32;
        let start_x = 40u32;
        let start_y = 38u32;

        for (gi, glyph) in GLYPHS.iter().enumerate() {
            let gx = start_x + (gi as u32) * 7 * scale;
            for (row, line) in glyph.iter().enumerate() {
                for (col, ch) in line.bytes().enumerate() {
                    if ch == b'#' {
                        for dy in 0..scale {
                            for dx in 0..scale {
                                let x = gx + (col as u32) * scale + dx;
                                let y = start_y + (row as u32) * scale + dy;
                                let idx = ((y * width + x) * 4) as usize;
                                rgba[idx] = 15;
                                rgba[idx + 1] = 15;
                                rgba[idx + 2] = 15;
                                rgba[idx + 3] = 255;
                            }
                        }
                    }
                }
            }
        }

        (rgba, PhysicalSize::new(width, height))
    }

    #[test]
    #[ignore = "run in --release to benchmark Apple Vision warm OCR recognition"]
    fn perf_vision_ocr_warm_recognition() {
        let engine = MacVisionOcrEngine;
        let prewarm_t = std::time::Instant::now();
        engine.prewarm();
        let prewarm_ms = prewarm_t.elapsed().as_secs_f64() * 1000.0;

        let (rgba, size) = render_multiblock_document_rgba(1600, 1000, 16);
        // Prime one recognition pass before timing warm steady state.
        let warmup_blocks = engine.recognize_rgba(&rgba, size).expect("warmup OCR");
        assert!(
            !warmup_blocks.is_empty(),
            "expected Vision OCR to detect text blocks in synthetic 1600x1000 image"
        );

        let mut samples = Vec::with_capacity(5);
        let mut last_blocks = 0usize;
        for _ in 0..5 {
            let t = std::time::Instant::now();
            let blocks = engine.recognize_rgba(&rgba, size).expect("warm OCR");
            samples.push(t.elapsed().as_secs_f64() * 1000.0);
            last_blocks = blocks.len();
        }
        let avg_ms = samples.iter().sum::<f64>() / samples.len() as f64;
        let min_ms = samples.iter().copied().fold(f64::INFINITY, f64::min);
        eprintln!(
            "[Perf] MacVisionOcrEngine (1600x1000, blocks={last_blocks}): prewarm={prewarm_ms:.1} ms, warm_avg={avg_ms:.2} ms, warm_min={min_ms:.2} ms"
        );
    }

    fn render_multiblock_document_rgba(
        width: u32,
        height: u32,
        lines: u32,
    ) -> (Vec<u8>, PhysicalSize) {
        const GLYPHS: [&[&str]; 5] = [
            &[
                "#...#", "#...#", "#...#", "#####", "#...#", "#...#", "#...#",
            ],
            &[
                "#####", "#....", "#....", "####.", "#....", "#....", "#####",
            ],
            &[
                "#....", "#....", "#....", "#....", "#....", "#....", "#####",
            ],
            &[
                "#....", "#....", "#....", "#....", "#....", "#....", "#####",
            ],
            &[
                ".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###.",
            ],
        ];
        let mut rgba = vec![255u8; (width * height * 4) as usize];
        let scale = 4u32;
        let line_step = (height.saturating_sub(80)) / lines.max(1);
        for line_idx in 0..lines {
            let start_y = 40 + line_idx * line_step;
            for col_word in 0..4u32 {
                let start_x = 60 + col_word * 360;
                for (gi, glyph) in GLYPHS.iter().enumerate() {
                    let gx = start_x + (gi as u32) * 7 * scale;
                    for (row, line) in glyph.iter().enumerate() {
                        for (col, ch) in line.bytes().enumerate() {
                            if ch == b'#' {
                                for dy in 0..scale {
                                    for dx in 0..scale {
                                        let x = gx + (col as u32) * scale + dx;
                                        let y = start_y + (row as u32) * scale + dy;
                                        if x < width && y < height {
                                            let idx = ((y * width + x) * 4) as usize;
                                            rgba[idx] = 15;
                                            rgba[idx + 1] = 15;
                                            rgba[idx + 2] = 15;
                                            rgba[idx + 3] = 255;
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        (rgba, PhysicalSize::new(width, height))
    }
}
