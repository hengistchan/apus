//! Windows offline OCR backend (`Windows.Media.Ocr`).

use apus_core::coords::PhysicalSize;

use crate::error::PlatformError;
use crate::traits::{OcrBlock, OcrEngine};

/// Recognizes text offline using `Windows.Media.Ocr`.
#[derive(Debug, Default)]
pub struct WinOcrEngine;

impl OcrEngine for WinOcrEngine {
    fn recognize_rgba(
        &self,
        _rgba: &[u8],
        _size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError> {
        Err(PlatformError::Unimplemented(
            "windows OCR (Windows.Media.Ocr)",
        ))
    }
}
