//! Export (copy, save, save-as), OCR, Smart Pin, Scroll Capture, and Screen
//! Recording handoff actions for [`OverlayController`].

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Instant;

use apus_core::annotation::AnnotationTool;
use apus_core::coords::LogicalPoint;
use apus_core::image::{PixelFormat, RgbaImageData, crop_to_rgba};
use apus_core::ocr::{NormalizedTextBlock, OcrLayerState};
use apus_core::pin::PinState;
use apus_core::recording::{RecordingFormat, VideoCodec};
use apus_platform::{PermissionStatus, save_rgba_as_png_with_profile};
use nsh_core::prelude::blocking;

use super::blur_preview::composite_annotations_hybrid;
use super::state::{OcrCacheEntry, OcrUiState, OverlayController, ToastKind};
use crate::bridge::timestamp_filename;
use crate::i18n::{fmt_copied_text, strings};

impl OverlayController {
    /// Crops the selected region at physical Retina resolution and composites
    /// all committed annotations (vector, mosaic, blur, and native text).
    #[must_use]
    pub fn build_exported_rgba(&self) -> Option<RgbaImageData> {
        let session = self.session.get_untracked();
        let sel = session.selection()?;
        let phys_rect = session.selection_physical_rect()?;
        let mut cropped = crop_to_rgba(
            &self.rgba_backdrop,
            self.pixel_size,
            PixelFormat::Rgba8,
            phys_rect,
        )?;
        let shapes = self.annotations.get_untracked().shared_items();
        if !shapes.is_empty() {
            let origin = LogicalPoint::new(sel.rect().x, sel.rect().y);
            composite_annotations_hybrid(
                &mut cropped,
                PixelFormat::Rgba8,
                origin,
                self.display.scale_factor,
                &shapes,
            );
            if let Some(services) = &self.bridge.services {
                let _ = services.text_rasterizer.composite_text_annotations(
                    &mut cropped,
                    origin,
                    self.display.scale_factor,
                    &shapes,
                );
            }
        }
        Some(cropped)
    }

    /// Copies the composited selection image to the clipboard and closes the overlay.
    pub fn copy_to_clipboard(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let scale = self.display.scale_factor;
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let res = blocking(move || {
                bridge_task.copy_rgba_image_with_scale(
                    img.size.width,
                    img.size.height,
                    &img.rgba,
                    scale,
                )
            })
            .await;
            if let Ok(Err(err)) = res {
                tracing::error!(error = %err, "failed to copy screenshot to clipboard");
            }
        });
    }

    /// Auto-saves the composited selection directly to the configured save
    /// directory (`Cmd+S` / Save button) and closes the overlay.
    pub fn save_png(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let _ = self.bridge.save_rgba_auto_png_with_scale(
            "Apus",
            img.size,
            self.display.scale_factor,
            Arc::from(img.rgba),
        );
        self.bridge.close_overlay();
    }

    /// Prompts for a PNG destination via the Save As dialog (`Shift+Cmd+S`)
    /// and writes the composited selection off-thread.
    pub fn save_png_as(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let scale = self.display.scale_factor;
        let default_name = timestamp_filename("Apus", "png");
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let chosen: Option<PathBuf> = match bridge_task
                .prompt_save_file(&default_name, "PNG Image", &["png"])
                .await
            {
                Ok(Some(path)) => Some(path),
                Ok(None) => None,
                Err(_) => Some(
                    bridge_task
                        .shared_settings
                        .save_directory()
                        .join(&default_name),
                ),
            };
            if let Some(path) = chosen {
                let color_profile = bridge_task.shared_settings.snapshot().color_profile;
                let res = blocking(move || {
                    save_rgba_as_png_with_profile(&img.rgba, img.size, scale, color_profile, &path)
                })
                .await;
                if let Ok(Err(err)) = res {
                    tracing::error!(error = %err, "failed to save PNG screenshot");
                }
            }
        });
    }

    /// Pins the composited selection as a floating Smart Pin window and closes the overlay.
    pub fn spawn_pin(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(sel) = self.session.get_untracked().selection() else {
            return;
        };
        let Some(img) = self.build_exported_rgba() else {
            return;
        };
        let global_origin = LogicalPoint::new(
            self.display.bounds.x + sel.rect().x,
            self.display.bounds.y + sel.rect().y,
        );
        let pin_state = PinState::new(apus_core::coords::LogicalSize::new(
            sel.rect().width,
            sel.rect().height,
        ));
        let rgba: Arc<[u8]> = Arc::from(img.rgba);
        let scale = self.display.scale_factor;
        self.bridge.close_overlay();
        let _ = self
            .bridge
            .open_pin_with_scale(rgba, img.size, global_origin, pin_state, scale);
    }

    /// Transitions the active selection into Scroll Capture mode, seeding the
    /// stitcher at t=0 with the cropped RGBA8 selection frame.
    pub fn start_scroll(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let session = self.session.get_untracked();
        let Some(sel) = session.selection() else {
            return;
        };
        let seed_frame = session.selection_physical_rect().and_then(|phys_rect| {
            crop_to_rgba(
                &self.rgba_backdrop,
                self.pixel_size,
                PixelFormat::Rgba8,
                phys_rect,
            )
        });
        let _ = self
            .bridge
            .start_scroll_with_seed(self.display, sel.rect(), seed_frame);
    }

    /// Transitions the active selection into Screen Recording mode.
    pub fn start_recording(&self) {
        let Some(sel) = self.session.get_untracked().selection() else {
            return;
        };
        let options = self.recording_options.get_untracked();
        self.bridge.set_locked_display(None);
        let _ = self
            .bridge
            .start_recording_with_options(self.display, sel.rect(), options);
    }

    /// Cancels any active or in-flight OCR session and invalidates pending callbacks.
    pub fn cancel_ocr(&self) {
        self.ocr_seq.fetch_add(1, Ordering::AcqRel);
        if matches!(self.ocr.get_untracked(), OcrUiState::Loading) {
            self.clear_toast();
        }
        self.ocr.set(OcrUiState::Idle);
    }

    /// Runs offline Apple Vision OCR on the selected region off-thread and
    /// activates the interactive in-selection OCR text layer.
    pub fn trigger_ocr(&self) {
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle) {
            self.cancel_ocr();
            return;
        }
        let session = self.session.get_untracked();
        let Some(sel) = session.selection() else {
            return;
        };
        let Some(phys_rect) = session.selection_physical_rect() else {
            return;
        };
        let Some(services) = self.bridge.services.clone() else {
            return;
        };

        let sel_rect = sel.rect();
        let shapes = self.annotations.get_untracked().shared_items();

        // Reuse cached OCR results instantaneously when selection and annotations
        // are unchanged since the last recognition.
        if let Some(cached) = self.cached_ocr.get_untracked()
            && cached.sel_rect == sel_rect
            && cached.shapes.as_slice() == shapes.as_slice()
        {
            let mut layer = cached.layer;
            layer.clear_selection();
            self.active_tool.set(AnnotationTool::Select);
            self.clear_toast();
            self.ocr.set(OcrUiState::Ready(layer));
            return;
        }

        let my_seq = self.ocr_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let lang = self.bridge.current_language();
        let s = strings(lang);
        self.active_tool.set(AnnotationTool::Select);
        self.ocr.set(OcrUiState::Loading);
        self.show_toast(s.toast_recognizing, ToastKind::Info, 0);

        let ocr_sig = self.ocr;
        let cache_sig = self.cached_ocr;
        let ctrl = self.clone();
        let backdrop = Arc::clone(&self.rgba_backdrop);
        let pixel_size = self.pixel_size;
        let scale_factor = self.display.scale_factor;
        let shapes_for_cache = shapes.to_vec();

        self.spawn_in_window(async move {
            let started = Instant::now();
            let result = blocking(move || {
                let Some(mut cropped) =
                    crop_to_rgba(&backdrop, pixel_size, PixelFormat::Rgba8, phys_rect)
                else {
                    return Ok(Vec::new());
                };
                if !shapes.is_empty() {
                    let origin = LogicalPoint::new(sel_rect.x, sel_rect.y);
                    composite_annotations_hybrid(
                        &mut cropped,
                        PixelFormat::Rgba8,
                        origin,
                        scale_factor,
                        &shapes,
                    );
                    let _ = services.text_rasterizer.composite_text_annotations(
                        &mut cropped,
                        origin,
                        scale_factor,
                        &shapes,
                    );
                }
                services.ocr.recognize_rgba(&cropped.rgba, cropped.size)
            })
            .await;

            if ctrl.ocr_seq.load(Ordering::Acquire) != my_seq
                || !matches!(ocr_sig.get_untracked(), OcrUiState::Loading)
            {
                return;
            }
            match result {
                Ok(Ok(blocks)) => {
                    let normalized: Vec<NormalizedTextBlock> = blocks
                        .into_iter()
                        .map(|b| NormalizedTextBlock {
                            text: b.text,
                            normalized_bounds: b.normalized_bounds,
                            confidence: b.confidence,
                        })
                        .collect();
                    let layer = OcrLayerState::from_blocks(&normalized, sel_rect);
                    let elapsed_ms = started.elapsed().as_millis();
                    if layer.is_empty() {
                        ocr_sig.set(OcrUiState::Idle);
                        ctrl.show_toast(s.toast_no_text, ToastKind::Info, 1800);
                    } else {
                        tracing::info!(
                            blocks = layer.len(),
                            elapsed_ms,
                            "in-selection Vision OCR complete"
                        );
                        cache_sig.set(Some(OcrCacheEntry {
                            sel_rect,
                            shapes: shapes_for_cache,
                            layer: layer.clone(),
                        }));
                        ctrl.clear_toast();
                        ocr_sig.set(OcrUiState::Ready(layer));
                    }
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "OCR recognition failed");
                    ocr_sig.set(OcrUiState::Idle);
                    ctrl.show_toast(s.toast_ocr_failed, ToastKind::Error, 2200);
                }
                Err(err) => {
                    tracing::error!(error = %err, "OCR background task failed");
                    ocr_sig.set(OcrUiState::Idle);
                    ctrl.show_toast(s.toast_ocr_failed, ToastKind::Error, 2200);
                }
            }
        });
    }

    /// Copies the selected (or all) recognized OCR text to the clipboard.
    ///
    /// When all OCR boxes are selected before copying, clears the selection
    /// afterwards so the user doesn't remain stuck in select-all state.
    pub fn copy_ocr_text(&self) {
        self.copy_ocr_text_with_close(false);
    }

    /// Copies the selected (or all) recognized OCR text to the clipboard,
    /// optionally closing the overlay (`Enter`/`Return`).
    pub fn copy_ocr_text_with_close(&self, close_after: bool) {
        if let OcrUiState::Ready(layer) = self.ocr.get_untracked() {
            let text = layer.copy_text();
            if !text.is_empty() {
                let all_selected = !layer.is_empty() && layer.selected_count() == layer.len();
                let count = if layer.has_selection() {
                    layer.selected_count()
                } else {
                    layer.len()
                };
                self.bridge.copy_text(text);
                if all_selected {
                    let mut updated = layer;
                    updated.clear_selection();
                    self.ocr.set(OcrUiState::Ready(updated));
                }
                if close_after {
                    self.bridge.close_overlay();
                } else {
                    let lang = self.bridge.current_language();
                    self.show_toast(fmt_copied_text(lang, count), ToastKind::Success, 1600);
                }
            }
        }
    }

    /// Recording setup toggles.
    pub fn set_recording_format(&self, format: RecordingFormat) {
        self.recording_options.update(|opt| opt.set_format(format));
    }

    /// Toggles H.264 / HEVC codec for MP4 recordings.
    pub fn toggle_recording_codec(&self) {
        self.recording_options.update(|opt| {
            opt.codec = match opt.codec {
                VideoCodec::H264 => VideoCodec::Hevc,
                VideoCodec::Hevc => VideoCodec::H264,
            };
        });
    }

    /// Toggles frame rate (`30/60` for MP4, `10/15` for GIF).
    pub fn toggle_recording_fps(&self) {
        self.recording_options.update(|opt| {
            opt.fps = match opt.format {
                RecordingFormat::Mp4 => {
                    if opt.fps >= 60 {
                        30
                    } else {
                        60
                    }
                }
                RecordingFormat::Gif => {
                    if opt.fps >= 15 {
                        10
                    } else {
                        15
                    }
                }
            };
        });
    }

    /// Toggles system audio capture.
    pub fn toggle_recording_system_audio(&self) {
        self.recording_options.update(|opt| {
            opt.audio.capture_system_audio = !opt.audio.capture_system_audio;
        });
    }

    /// Toggles microphone capture, requesting macOS Microphone permission if needed.
    pub fn toggle_recording_mic(&self) {
        if self
            .recording_options
            .get_untracked()
            .audio
            .capture_microphone
        {
            self.recording_options.update(|opt| {
                opt.audio.capture_microphone = false;
            });
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.microphone_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.audio.capture_microphone = true;
                });
            } else {
                tracing::info!(
                    "microphone permission not granted; closing overlay to request access"
                );
                self.bridge.close_overlay();
                self.bridge.spawn_detached(async move {
                    let _ = blocking(move || services.permissions.request_microphone()).await;
                });
            }
        }
    }

    /// Toggles click ripple highlight overlay during recording.
    pub fn toggle_recording_click_highlight(&self) {
        self.recording_options.update(|opt| {
            opt.show_click_highlight = !opt.show_click_highlight;
        });
    }

    /// Toggles keystroke HUD during recording, requesting Accessibility permission if needed.
    pub fn toggle_recording_keystrokes(&self) {
        if self.recording_options.get_untracked().show_keystrokes {
            self.recording_options.update(|opt| {
                opt.show_keystrokes = false;
            });
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.accessibility_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.show_keystrokes = true;
                });
            } else {
                tracing::info!(
                    "accessibility permission not granted; closing overlay to request access"
                );
                self.bridge.close_overlay();
                self.bridge.spawn_detached(async move {
                    let _ = blocking(move || services.permissions.request_accessibility()).await;
                });
            }
        }
    }
}
