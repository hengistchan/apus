//! Windows text annotation rasterizer (`DirectWrite` / `Direct2D`).

use apus_core::annotation::AnnotationShape;
use apus_core::coords::LogicalPoint;
use apus_core::image::RgbaImageData;

use crate::error::PlatformError;
use crate::traits::TextRasterizer;

/// Composites [`AnnotationShape::Text`] entries using DirectWrite / Direct2D.
#[derive(Debug, Default)]
pub struct WinTextRasterizer;

impl TextRasterizer for WinTextRasterizer {
    fn composite_text_annotations(
        &self,
        _image: &mut RgbaImageData,
        _selection_origin: LogicalPoint,
        _scale_factor: f64,
        annotations: &[AnnotationShape],
    ) -> Result<(), PlatformError> {
        if annotations
            .iter()
            .any(|a| matches!(a, AnnotationShape::Text { .. }))
        {
            return Err(PlatformError::Unimplemented(
                "windows text rasterizer (DirectWrite / Direct2D)",
            ));
        }
        Ok(())
    }
}
