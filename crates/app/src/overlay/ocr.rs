//! In-selection offline Apple Vision OCR recognition and text copy workflow.

use std::sync::Arc;
use std::time::Instant;

use captr_core::annotation::AnnotationTool;
use captr_core::coords::LogicalPoint;
use captr_core::image::{PixelFormat, crop_to_rgba};
use captr_core::ocr::{NormalizedTextBlock, OcrLayerState};
use gpui_kit::Context;

use crate::i18n::{fmt_copied_text, fmt_ocr_ready, strings};

use super::CaptureOverlayView;
use super::blur_preview::composite_annotations_hybrid;

impl CaptureOverlayView {
    /// Toggles in-selection offline Apple Vision OCR text recognition.
    pub fn toggle_ocr(&mut self, cx: &mut Context<Self>) {
        if self.ocr.active {
            self.ocr.active = false;
            self.ocr.loading = false;
            self.ocr.seq = self.ocr.seq.wrapping_add(1);
            if let Some(layer) = &mut self.ocr.layer {
                Arc::make_mut(layer).clear_selection();
            }
            self.clear_toast(cx);
            cx.notify();
            return;
        }

        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.textures.render_image.clone() else {
            return;
        };

        self.annotations.active_tool = AnnotationTool::Select;
        self.annotations.selected = None;
        self.annotations.drag = None;
        self.annotations.hovered_hit = None;
        self.annotations.draft_origin = None;
        self.annotations.draft_shape = None;
        self.refresh_vector_shapes_cache();

        if let Some(layer) = &mut self.ocr.layer {
            let layer_mut = Arc::make_mut(layer);
            layer_mut.reproject(sel.rect());
            let count = layer_mut.len();
            self.ocr.active = true;
            self.show_toast(fmt_ocr_ready(self.session_lang, count), cx);
            return;
        }

        if self.ocr.loading {
            return;
        }

        self.ocr.active = true;
        self.ocr.loading = true;
        self.ocr.seq = self.ocr.seq.wrapping_add(1);
        let ocr_seq = self.ocr.seq;
        self.show_persistent_toast(strings(self.session_lang).toast_recognizing, cx);

        let frame_size = self.frame_size;
        let annotations = self.annotations.stack.shared_items();
        let selection_rect = sel.rect();
        let selection_origin = LogicalPoint::new(selection_rect.x, selection_rect.y);
        let scale_factor = self.display.scale_factor;
        let ocr_engine = Arc::clone(&self.services.ocr);

        cx.spawn(async move |this, cx| {
            let started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(bgra) = source_image.as_bytes(0) else {
                        return Ok(Vec::new());
                    };
                    let Some(mut cropped) =
                        crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                    else {
                        return Ok(Vec::new());
                    };
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    ocr_engine.recognize_rgba(&cropped.rgba, cropped.size)
                })
                .await;

            let _ = this.update(cx, |overlay, cx| {
                if overlay.ocr.seq != ocr_seq || !overlay.ocr.active {
                    return;
                }
                overlay.ocr.loading = false;
                let lang = overlay.session_lang;
                let t = strings(lang);
                match result {
                    Ok(blocks) if blocks.is_empty() => {
                        overlay.ocr.active = false;
                        overlay.show_toast(t.toast_no_text, cx);
                    }
                    Ok(blocks) => {
                        let normalized: Vec<NormalizedTextBlock> = blocks
                            .into_iter()
                            .map(|b| NormalizedTextBlock {
                                text: b.text,
                                normalized_bounds: b.normalized_bounds,
                                confidence: b.confidence,
                            })
                            .collect();
                        let container = overlay
                            .session
                            .selection()
                            .map_or(selection_rect, |s| s.rect());
                        let layer = OcrLayerState::from_blocks(&normalized, container);
                        let count = layer.len();
                        overlay.ocr.layer = Some(Arc::new(layer));
                        tracing::info!(
                            blocks = count,
                            elapsed_ms = started.elapsed().as_millis(),
                            "in-selection Vision OCR complete"
                        );
                        overlay.show_toast(fmt_ocr_ready(lang, count), cx);
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "in-selection Vision OCR failed");
                        overlay.ocr.active = false;
                        overlay.show_toast(t.toast_ocr_failed, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub(super) fn copy_ocr_text(&mut self, close_after: bool, cx: &mut Context<Self>) {
        let Some(layer) = &self.ocr.layer else {
            return;
        };
        let text = layer.copy_text();
        if text.is_empty() {
            return;
        }
        if let Err(err) = self.services.clipboard.write_text(&text) {
            tracing::error!(error = %err, "failed to copy OCR text to clipboard");
            return;
        }
        let count = if layer.has_selection() {
            layer.selected_count()
        } else {
            layer.len()
        };
        tracing::info!(
            blocks = count,
            chars = text.len(),
            "copied OCR text to clipboard"
        );
        if close_after {
            self.close_session(cx);
        } else {
            self.show_toast(fmt_copied_text(self.session_lang, count), cx);
        }
    }
}
