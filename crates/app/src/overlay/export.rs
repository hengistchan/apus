//! Screenshot export actions: Smart Pin, clipboard copy, PNG save, and color sampling.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::{LogicalPoint, LogicalRect};
use captr_core::image::{PixelFormat, crop_to_rgba, sample_pixel_with_format};
use captr_platform::save_rgba_as_png;
use gpui_kit::Context;

use crate::i18n::fmt_copied_hex;
use crate::pin::spawn_smart_pin;
use crate::settings::SharedSettings;

use super::CaptureOverlayView;
use super::blur_preview::composite_annotations_hybrid;

impl CaptureOverlayView {
    /// Composites the active selection and spawns a borderless always-on-top
    /// Smart Pin floating window at the exact screen position of the selection.
    pub fn pin_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.textures.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.stack.shared_items();
        let sel_rect = sel.rect();
        let selection_origin = LogicalPoint::new(sel_rect.x, sel_rect.y);
        let scale_factor = self.display.scale_factor;
        let display_id = self.display.id;
        let global_bounds = LogicalRect::new(
            self.display.bounds.x + sel_rect.x,
            self.display.bounds.y + sel_rect.y,
            sel_rect.width,
            sel_rect.height,
        );
        let services = self.services.clone();
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);
        let pin_registry = self.pin_registry.clone();
        let settings = self.settings.clone();
        let lang = self.session_lang;

        self.close_session(cx);

        cx.spawn(async move |_, cx| {
            let prepared = cx
                .background_executor()
                .spawn(async move {
                    let bgra = source_image.as_bytes(0)?;
                    let mut cropped =
                        crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)?;
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    let _ = text_rasterizer.composite_text_annotations(
                        &mut cropped,
                        selection_origin,
                        scale_factor,
                        &annotations,
                    );
                    Some((cropped.rgba, cropped.size))
                })
                .await;

            if let Some((rgba, phys_size)) = prepared {
                spawn_smart_pin(
                    rgba,
                    phys_size,
                    None,
                    display_id,
                    global_bounds,
                    services,
                    pin_registry,
                    settings,
                    lang,
                    cx,
                );
            }
        })
        .detach();
    }

    pub(super) fn copy_hovered_color(&mut self, cx: &mut Context<Self>) {
        let phys = self.session.cursor_physical();
        let Some(bgra) = self.frame_bgra_bytes() else {
            return;
        };
        let Some(color) = sample_pixel_with_format(bgra, self.frame_size, PixelFormat::Bgra8, phys)
        else {
            return;
        };
        let hex = color.to_hex();
        if let Err(err) = self.services.clipboard.write_text(&hex) {
            tracing::error!(error = %err, "failed to copy hex color to clipboard");
            return;
        }
        tracing::info!(hex = %hex, "copied pixel hex color to clipboard");
        self.show_toast(fmt_copied_hex(self.session_lang, &hex), cx);
    }

    pub(super) fn copy_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.textures.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.stack.shared_items();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.display.scale_factor;
        let clipboard = Arc::clone(&self.services.clipboard);
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);

        // Dismiss all overlay windows immediately (<2ms perceived latency) and
        // finish crop + composite + PNG clipboard write on a background thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(bgra) = source_image.as_bytes(0) else {
                    return;
                };
                let Some(mut cropped) =
                    crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                else {
                    tracing::warn!("selected region was empty after clamping");
                    return;
                };
                composite_annotations_hybrid(
                    &mut cropped,
                    PixelFormat::Rgba8,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let _ = text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let crop_ms = started.elapsed().as_millis();

                if let Err(err) = clipboard.write_image_rgba(&cropped.rgba, cropped.size) {
                    tracing::error!(error = %err, "failed to copy cropped screenshot to clipboard");
                    return;
                }
                tracing::info!(
                    width = cropped.size.width,
                    height = cropped.size.height,
                    annotations = annotations.len(),
                    crop_ms,
                    total_ms = started.elapsed().as_millis(),
                    "copied composited Retina screenshot to clipboard"
                );
            })
            .detach();
    }

    pub(super) fn save_selection_and_close(&mut self, cx: &mut Context<Self>) {
        self.commit_active_text_edit();
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let Some(source_image) = self.textures.render_image.clone() else {
            return;
        };

        let frame_size = self.frame_size;
        let annotations = self.annotations.stack.shared_items();
        let selection_origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
        let scale_factor = self.display.scale_factor;
        let path = default_save_path(&self.settings);
        let text_rasterizer = Arc::clone(&self.services.text_rasterizer);

        // Dismiss all overlay windows immediately and write PNG off the main thread.
        self.close_session(cx);

        cx.background_executor()
            .spawn(async move {
                let started = Instant::now();
                let Some(bgra) = source_image.as_bytes(0) else {
                    return;
                };
                let Some(mut cropped) =
                    crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                else {
                    return;
                };
                composite_annotations_hybrid(
                    &mut cropped,
                    PixelFormat::Rgba8,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                let _ = text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    selection_origin,
                    scale_factor,
                    &annotations,
                );
                if let Err(err) = save_rgba_as_png(&cropped.rgba, cropped.size, &path) {
                    tracing::error!(error = %err, path = %path.display(), "failed to save PNG");
                    return;
                }
                tracing::info!(
                    path = %path.display(),
                    total_ms = started.elapsed().as_millis(),
                    "saved composited screenshot PNG"
                );
            })
            .detach();
    }
}

pub(crate) fn default_save_path(settings: &SharedSettings) -> PathBuf {
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let filename = format!("Captr-{ts}.png");
    settings.save_directory().join(filename)
}
