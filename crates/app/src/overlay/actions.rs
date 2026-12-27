//! Export (copy, save, save-as), OCR, Smart Pin, Scroll Capture, and Screen
//! Recording handoff actions for [`OverlayController`].

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use apus_core::annotation::{AnnotationShape, AnnotationTool};
use apus_core::capture::{RecentCapture, RecentCaptureKind};
use apus_core::coords::{LogicalPoint, PhysicalRect, PhysicalSize};
use apus_core::image::{PixelFormat, RgbaImageData, crop_to_rgba};
use apus_core::ocr::{DetectedBarcode, NormalizedTextBlock, OcrLayerState, is_safe_https_url};
use apus_core::pin::PinState;
use apus_core::recording::{RecordingFormat, RecordingOptions, VideoCodec};
use apus_core::settings::{AppSettings, format_filename};
use apus_platform::{PermissionStatus, PlatformServices, open_url_in_browser};
use nsh_core::prelude::blocking;

use super::blur_preview::composite_annotations_hybrid;
use super::state::{OcrCacheEntry, OcrUiState, OverlayController, ToastKind};
use crate::i18n::{
    fmt_copied_hex, fmt_copied_text, fmt_notify_copy_failed, fmt_notify_save_failed,
    fmt_notify_saved, strings,
};
use crate::ui::{resolve_save_format_for_path, save_dialog_filter};

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Resolves the export filename, dialog filter label, and allowed extensions
/// from `settings.save_format` and `settings.filename_template` using
/// [`crate::bridge::local_utc_offset_secs`].
#[must_use]
pub(super) fn resolve_save_target(
    settings: &AppSettings,
    prefix: &str,
    unix_secs: u64,
) -> (String, &'static str, &'static [&'static str]) {
    resolve_save_target_with_offset(
        settings,
        prefix,
        unix_secs,
        crate::bridge::local_utc_offset_secs(),
    )
}

/// Resolves the export filename, dialog filter label, and allowed extensions
/// for an explicit UTC offset in seconds.
#[must_use]
pub(super) fn resolve_save_target_with_offset(
    settings: &AppSettings,
    prefix: &str,
    unix_secs: u64,
    utc_offset_secs: i32,
) -> (String, &'static str, &'static [&'static str]) {
    let format = settings.save_format;
    let ext = format.extension();
    let filename = format_filename(
        &settings.filename_template,
        prefix,
        ext,
        unix_secs,
        utc_offset_secs,
    );
    let (filter_name, extensions) = save_dialog_filter(format);
    (filename, filter_name, extensions)
}

/// Lightweight, Send-safe snapshot of everything needed to crop and composite
/// an overlay export on a background `blocking` worker thread without touching
/// the NSH UI thread.
struct ExportSnapshot {
    backdrop: Arc<[u8]>,
    pixel_size: PhysicalSize,
    phys_rect: PhysicalRect,
    origin: LogicalPoint,
    scale_factor: f64,
    shapes: Vec<AnnotationShape>,
    services: Option<Arc<PlatformServices>>,
}

/// Crops the selected region at physical Retina resolution and composites all
/// annotations (vector, mosaic, blur, and thread-safe CoreText text) off-thread.
fn render_exported_rgba(snap: ExportSnapshot) -> Option<RgbaImageData> {
    let mut cropped = crop_to_rgba(
        &snap.backdrop,
        snap.pixel_size,
        PixelFormat::Rgba8,
        snap.phys_rect,
    )?;
    if !snap.shapes.is_empty() {
        composite_annotations_hybrid(
            &mut cropped,
            PixelFormat::Rgba8,
            snap.origin,
            snap.scale_factor,
            &snap.shapes,
        );
        if let Some(services) = &snap.services {
            let _ = services.text_rasterizer.composite_text_annotations(
                &mut cropped,
                snap.origin,
                snap.scale_factor,
                &snap.shapes,
            );
        }
    }
    Some(cropped)
}

impl OverlayController {
    fn snapshot_for_export(&self) -> Option<ExportSnapshot> {
        let session = self.session.get_untracked();
        let sel = session.selection()?;
        let phys_rect = session.selection_physical_rect()?;
        let shapes: Vec<_> = self
            .annotations
            .get_untracked()
            .shared_items()
            .into_iter()
            .map(|s| (*s).clone())
            .collect();
        Some(ExportSnapshot {
            backdrop: Arc::clone(&self.rgba_backdrop),
            pixel_size: self.pixel_size,
            phys_rect,
            origin: LogicalPoint::new(sel.rect().x, sel.rect().y),
            scale_factor: self.display.scale_factor,
            shapes,
            services: self.bridge.services.clone(),
        })
    }

    /// Crops the selected region at physical Retina resolution and composites
    /// all committed annotations (vector, mosaic, blur, and native text).
    #[must_use]
    pub fn build_exported_rgba(&self) -> Option<RgbaImageData> {
        self.snapshot_for_export().and_then(render_exported_rgba)
    }

    /// Copies the composited selection image to the clipboard off-thread and
    /// closes the overlay immediately.
    pub fn copy_to_clipboard(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(snap) = self.snapshot_for_export() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let scale = snap.scale_factor;
        let bridge_notify = bridge.clone();
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let res = blocking(move || {
                let Some(img) = render_exported_rgba(snap) else {
                    return Err("failed to render capture".to_string());
                };
                bridge_task.copy_rgba_image_with_scale(
                    img.size.width,
                    img.size.height,
                    &img.rgba,
                    scale,
                )
            })
            .await;
            match res {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to copy screenshot to clipboard");
                    let lang = bridge_notify.current_language();
                    bridge_notify.notify(
                        "apus.copy.error",
                        strings(lang).notify_title,
                        &fmt_notify_copy_failed(lang, &err),
                    );
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "copy screenshot task failed");
                    let lang = bridge_notify.current_language();
                    bridge_notify.notify(
                        "apus.copy.error",
                        strings(lang).notify_title,
                        &fmt_notify_copy_failed(lang, &join_err.to_string()),
                    );
                }
            }
        });
    }

    /// Auto-saves the composited selection directly to the configured save
    /// directory (`Cmd+S` / Save button) off-thread using
    /// [`AppBridge::save_rgba_auto_image`], closing the overlay immediately.
    pub fn save_png(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(snap) = self.snapshot_for_export() else {
            return;
        };
        let scale = snap.scale_factor;
        let bridge = self.bridge.clone();
        bridge.close_overlay();
        let bridge_task = bridge.clone();
        bridge.spawn_detached(async move {
            let Ok(Some(img)) = blocking(move || render_exported_rgba(snap)).await else {
                return;
            };
            if !bridge_task.is_owner_live() {
                return;
            }
            let _ = bridge_task.save_rgba_auto_image("Apus", img.size, scale, Arc::from(img.rgba));
        });
    }

    /// Prompts for a destination via the Save As dialog (`Shift+Cmd+S`) using
    /// `settings.save_format` and `settings.filename_template`, renders and
    /// writes the composited selection off-thread, records it in recent
    /// captures, and emits a desktop notification on completion/error.
    pub fn save_png_as(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(snap) = self.snapshot_for_export() else {
            return;
        };
        let bridge = self.bridge.clone();
        let bridge_task = bridge.clone();
        let settings = bridge.settings_snapshot();
        let scale = snap.scale_factor;
        let (default_name, filter_name, extensions) =
            resolve_save_target(&settings, "Apus", current_unix_secs());
        bridge.close_overlay();
        bridge.spawn_detached(async move {
            let target = match bridge_task
                .prompt_save_file(&default_name, filter_name, extensions)
                .await
            {
                Ok(Some(path)) => crate::bridge::SaveTarget::Chosen(path),
                Ok(None) => return,
                Err(_) => crate::bridge::SaveTarget::Unique {
                    dir: bridge_task.shared_settings.save_directory(),
                    filename: default_name.clone(),
                },
            };
            let (effective_format, display_name, fallback_display_path) = match &target {
                crate::bridge::SaveTarget::Chosen(path) => (
                    resolve_save_format_for_path(path, settings.save_format),
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("image")
                        .to_string(),
                    path.clone(),
                ),
                crate::bridge::SaveTarget::Unique { dir, filename }
                | crate::bridge::SaveTarget::Reserved { dir, filename, .. } => (
                    resolve_save_format_for_path(Path::new(filename), settings.save_format),
                    filename.clone(),
                    dir.join(filename),
                ),
            };
            let jpeg_quality = settings.jpeg_quality;
            let color_profile = settings.color_profile;
            let res = blocking(move || {
                let Some(img) = render_exported_rgba(snap) else {
                    return Err("failed to render capture".to_string());
                };
                let size = img.size;
                let (saved_path, fell_back_to_png) = crate::bridge::save_rgba_to_target(
                    &img.rgba,
                    size,
                    scale,
                    effective_format,
                    jpeg_quality,
                    color_profile,
                    target,
                )?;
                Ok((saved_path, fell_back_to_png, size))
            })
            .await;
            if !bridge_task.is_owner_live() {
                return;
            }
            match res {
                Ok(Ok((saved_path, fell_back_to_png, size))) => {
                    let saved_name = saved_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or(&display_name)
                        .to_string();
                    bridge_task.record_recent_capture(RecentCapture {
                        path: saved_path.to_string_lossy().into_owned(),
                        kind: RecentCaptureKind::Screenshot,
                        timestamp_unix_secs: current_unix_secs(),
                        width: size.width,
                        height: size.height,
                    });
                    if settings.save_notifications {
                        let lang = bridge_task.current_language();
                        let body = if fell_back_to_png {
                            format!(
                                "{} ({saved_name})",
                                strings(lang).notify_webp_saved_as_png
                            )
                        } else {
                            fmt_notify_saved(lang, &saved_name)
                        };
                        bridge_task.notify("apus.save.ok", strings(lang).notify_title, &body);
                    }
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, path = %fallback_display_path.display(), "failed to save screenshot");
                    let lang = bridge_task.current_language();
                    bridge_task.notify(
                        "apus.save.error",
                        strings(lang).notify_title,
                        &fmt_notify_save_failed(lang, &display_name, &err),
                    );
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, path = %fallback_display_path.display(), "save screenshot task failed");
                    let lang = bridge_task.current_language();
                    bridge_task.notify(
                        "apus.save.error",
                        strings(lang).notify_title,
                        &fmt_notify_save_failed(lang, &display_name, &join_err.to_string()),
                    );
                }
            }
        });
    }

    /// Pins the composited selection as a floating Smart Pin window off-thread
    /// and closes the overlay immediately.
    pub fn spawn_pin(&self) {
        if self.text_edit.get_untracked().is_some() {
            self.commit_text_edit();
        }
        let Some(sel) = self.session.get_untracked().selection() else {
            return;
        };
        let Some(snap) = self.snapshot_for_export() else {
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
        let scale = snap.scale_factor;
        let bridge = self.bridge.clone();
        bridge.close_overlay();
        let bridge_task = bridge.clone();
        bridge.spawn_detached(async move {
            let Ok(Some(img)) = blocking(move || render_exported_rgba(snap)).await else {
                return;
            };
            if !bridge_task.is_owner_live() {
                return;
            }
            let rgba: Arc<[u8]> = Arc::from(img.rgba);
            let _ =
                bridge_task.open_pin_with_scale(rgba, img.size, global_origin, pin_state, scale);
        });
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

    /// Cancels any active or in-flight OCR session, clears detected barcodes,
    /// and invalidates pending callbacks.
    pub fn cancel_ocr(&self) {
        self.ocr_seq.fetch_add(1, Ordering::AcqRel);
        if matches!(self.ocr.get_untracked(), OcrUiState::Loading) {
            self.clear_toast();
        }
        self.ocr.set(OcrUiState::Idle);
        self.barcodes.set(Vec::new());
    }

    /// Copies a detected barcode/QR payload to the clipboard and flashes a toast.
    pub fn copy_barcode_payload(&self, payload: String) {
        if payload.is_empty() {
            return;
        }
        self.bridge.copy_text(payload.clone());
        let lang = self.bridge.current_language();
        let preview = if payload.chars().count() > 28 {
            let head: String = payload.chars().take(27).collect();
            format!("{head}…")
        } else {
            payload
        };
        self.show_toast(fmt_copied_hex(lang, &preview), ToastKind::Success, 1600);
    }

    /// Opens a detected barcode URL in the default browser **only** when the
    /// trimmed payload passes [`is_safe_https_url`] (matching
    /// [`DetectedBarcode::is_url`] and [`open_url_in_browser`]).
    pub fn open_barcode_url(&self, barcode: &DetectedBarcode) -> bool {
        let trimmed = barcode.payload.trim();
        if !is_safe_https_url(trimmed) {
            return false;
        }
        match open_url_in_browser(trimmed) {
            Ok(()) => true,
            Err(err) => {
                tracing::error!(error = %err, "failed to open barcode URL");
                false
            }
        }
    }

    /// Runs offline Apple Vision OCR and QR/barcode detection on the selected
    /// region off-thread inside the isolated `--vision-worker`.
    pub fn trigger_ocr(&self) {
        if !matches!(self.ocr.get_untracked(), OcrUiState::Idle)
            || !self.barcodes.get_untracked().is_empty()
        {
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
        let shapes: Vec<_> = self
            .annotations
            .get_untracked()
            .shared_items()
            .into_iter()
            .map(|s| (*s).clone())
            .collect();

        // Reuse cached OCR + barcode results instantaneously when selection and
        // annotations are unchanged since the last recognition.
        if let Some(cached) = self.cached_ocr.get_untracked()
            && cached.sel_rect == sel_rect
            && cached.shapes.as_slice() == shapes.as_slice()
        {
            let mut layer = cached.layer;
            layer.clear_selection();
            self.active_tool.set(AnnotationTool::Select);
            self.clear_toast();
            self.barcodes.set(cached.barcodes);
            if !layer.is_empty() {
                self.ocr.set(OcrUiState::Ready(layer));
            }
            return;
        }

        let my_seq = self.ocr_seq.fetch_add(1, Ordering::AcqRel) + 1;
        let lang = self.bridge.current_language();
        let s = strings(lang);
        self.active_tool.set(AnnotationTool::Select);
        self.barcodes.set(Vec::new());
        self.ocr.set(OcrUiState::Loading);
        self.show_toast(s.toast_recognizing, ToastKind::Info, 0);

        let ocr_sig = self.ocr;
        let barcodes_sig = self.barcodes;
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
                    return (Ok(Vec::new()), Ok(Vec::new()));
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
                let text_res = services.ocr.recognize_rgba(&cropped.rgba, cropped.size);
                let barcode_res = services
                    .ocr
                    .detect_barcodes_rgba(&cropped.rgba, cropped.size);
                (text_res, barcode_res)
            })
            .await;

            if !ctrl.owner.is_live()
                || ctrl.ocr_seq.load(Ordering::Acquire) != my_seq
                || !matches!(ocr_sig.get_untracked(), OcrUiState::Loading)
            {
                return;
            }
            match result {
                Ok((Ok(blocks), barcode_res)) => {
                    let normalized: Vec<NormalizedTextBlock> = blocks
                        .into_iter()
                        .map(|b| NormalizedTextBlock {
                            text: b.text,
                            normalized_bounds: b.normalized_bounds,
                            confidence: b.confidence,
                        })
                        .collect();
                    let detected_barcodes: Vec<DetectedBarcode> = match barcode_res {
                        Ok(list) => list
                            .into_iter()
                            .map(|b| DetectedBarcode {
                                payload: b.payload,
                                kind: b.kind,
                                normalized_bounds: b.normalized_bounds,
                            })
                            .collect(),
                        Err(err) => {
                            tracing::warn!(error = %err, "barcode detection failed");
                            Vec::new()
                        }
                    };
                    let layer = OcrLayerState::from_blocks(&normalized, sel_rect);
                    let elapsed_ms = started.elapsed().as_millis();
                    if layer.is_empty() && detected_barcodes.is_empty() {
                        ocr_sig.set(OcrUiState::Idle);
                        barcodes_sig.set(Vec::new());
                        ctrl.show_toast(s.toast_no_text, ToastKind::Info, 1800);
                    } else {
                        tracing::info!(
                            blocks = layer.len(),
                            barcodes = detected_barcodes.len(),
                            elapsed_ms,
                            "in-selection Vision scan complete"
                        );
                        cache_sig.set(Some(OcrCacheEntry {
                            sel_rect,
                            shapes: shapes_for_cache,
                            layer: layer.clone(),
                            barcodes: detected_barcodes.clone(),
                        }));
                        ctrl.clear_toast();
                        barcodes_sig.set(detected_barcodes);
                        if layer.is_empty() {
                            ocr_sig.set(OcrUiState::Idle);
                        } else {
                            ocr_sig.set(OcrUiState::Ready(layer));
                        }
                    }
                }
                Ok((Err(err), _)) => {
                    tracing::error!(error = %err, "OCR recognition failed");
                    ocr_sig.set(OcrUiState::Idle);
                    barcodes_sig.set(Vec::new());
                    ctrl.show_toast(s.toast_ocr_failed, ToastKind::Error, 2200);
                }
                Err(err) => {
                    tracing::error!(error = %err, "OCR background task failed");
                    ocr_sig.set(OcrUiState::Idle);
                    barcodes_sig.set(Vec::new());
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
        self.persist_recording_options();
    }

    /// Toggles H.264 / HEVC codec for MP4 recordings.
    pub fn toggle_recording_codec(&self) {
        self.recording_options.update(|opt| {
            opt.codec = match opt.codec {
                VideoCodec::H264 => VideoCodec::Hevc,
                VideoCodec::Hevc => VideoCodec::H264,
            };
        });
        self.persist_recording_options();
    }

    /// Cycles frame rate (`30/60/120` for MP4, `10/15` for GIF).
    pub fn toggle_recording_fps(&self) {
        self.recording_options.update(RecordingOptions::cycle_fps);
        self.persist_recording_options();
    }

    /// Toggles system audio capture.
    pub fn toggle_recording_system_audio(&self) {
        self.recording_options.update(|opt| {
            opt.audio.capture_system_audio = !opt.audio.capture_system_audio;
        });
        self.persist_recording_options();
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
            self.persist_recording_options();
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.microphone_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.audio.capture_microphone = true;
                });
                self.persist_recording_options();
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
        self.persist_recording_options();
    }

    /// Toggles keystroke HUD during recording, requesting Accessibility permission if needed.
    pub fn toggle_recording_keystrokes(&self) {
        if self.recording_options.get_untracked().show_keystrokes {
            self.recording_options.update(|opt| {
                opt.show_keystrokes = false;
            });
            self.persist_recording_options();
            return;
        }
        if let Some(services) = self.bridge.services.clone() {
            if services.permissions.accessibility_status() == PermissionStatus::Granted {
                self.recording_options.update(|opt| {
                    opt.show_keystrokes = true;
                });
                self.persist_recording_options();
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

#[cfg(test)]
mod tests {
    use super::*;
    use apus_core::coords::{DisplayInfo, LogicalRect, PhysicalSize};
    use apus_core::window::WindowSnapshot;
    use apus_platform::CapturedFrame;
    use nsh_core::prelude::{Component, IntoElement, NoEvent, Scope, view};
    use nsh_engine::EngineConfig;
    use nsh_testing::Headless;

    #[test]
    fn resolve_save_target_honors_format_and_template() {
        use apus_core::settings::ImageExportFormat;

        let mut settings = AppSettings {
            save_format: ImageExportFormat::Png,
            filename_template: "{prefix}-{date}".to_string(),
            ..AppSettings::default()
        };
        let (name, label, exts) = resolve_save_target_with_offset(&settings, "Apus", 0, 0);
        assert_eq!(name, "Apus-1970-01-01.png");
        assert_eq!(label, "PNG Image");
        assert_eq!(exts, &["png"]);

        settings.save_format = ImageExportFormat::Jpeg;
        settings.filename_template = "Shot_{unix}".to_string();
        let (name, label, exts) =
            resolve_save_target_with_offset(&settings, "Apus", 1_700_000_000, 0);
        assert_eq!(name, "Shot_1700000000.jpg");
        assert_eq!(label, "JPEG Image");
        assert_eq!(exts, &["jpg", "jpeg"]);

        settings.save_format = ImageExportFormat::Webp;
        settings.filename_template = "{prefix}-{date}-{time}".to_string();
        let (name, label, exts) = resolve_save_target_with_offset(&settings, "Clip", 86_400, 0);
        assert_eq!(name, "Clip-1970-01-02-00-00-00.webp");
        assert_eq!(label, "WebP Image");
        assert_eq!(exts, &["webp"]);
    }

    #[test]
    fn unique_save_path_appends_suffix_on_collision() {
        let dir = std::env::temp_dir().join(format!(
            "apus-unique-save-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let r1 = crate::bridge::reserve_unique_path_with_limit(&dir, "shot.webp", "webp", 3);
        assert_eq!(r1.path(), dir.join("shot.webp"));
        std::fs::write(r1.path(), b"x").expect("write collision file");
        drop(r1);

        let r2 = crate::bridge::reserve_unique_path_with_limit(&dir, "shot.webp", "webp", 3);
        assert_eq!(r2.path(), dir.join("shot-2.webp"));
        std::fs::write(r2.path(), b"y").expect("write second file");

        let r3 = crate::bridge::reserve_unique_path_with_limit(&dir, "shot.webp", "webp", 3);
        assert_eq!(r3.path(), dir.join("shot-3.webp"));
        std::fs::write(r3.path(), b"z").expect("write third file");

        let r_overflow =
            crate::bridge::reserve_unique_path_with_limit(&dir, "shot.webp", "webp", 3);
        assert!(
            !r_overflow.path().exists(),
            "overflow fallback must never return an already-existing file: {:?}",
            r_overflow.path()
        );
        assert_eq!(
            r_overflow.path().extension().and_then(|e| e.to_str()),
            Some("webp")
        );
        drop((r2, r3, r_overflow));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_options_hydrate_and_persist_round_trip() -> Result<(), Box<dyn std::error::Error>>
    {
        struct PersistHarness;
        impl Component for PersistHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let mut initial = RecordingOptions::default();
                initial.set_format(RecordingFormat::Mp4);
                initial.codec = VideoCodec::Hevc;
                initial.fps = 60;
                initial.audio.capture_system_audio = true;
                initial.show_click_highlight = true;

                let settings = AppSettings {
                    recording_options: initial,
                    ..AppSettings::default()
                };
                let bridge = crate::bridge::AppBridge::headless(settings);
                let frame = CapturedFrame::from_rgba(
                    DisplayInfo {
                        id: 1,
                        bounds: LogicalRect::new(0.0, 0.0, 400.0, 300.0),
                        scale_factor: 1.0,
                        is_primary: true,
                    },
                    PhysicalSize::new(400, 300),
                    vec![0_u8; 400 * 300 * 4],
                );
                let windows = Arc::new(WindowSnapshot::default());

                let ctrl = OverlayController::new(
                    bridge.clone(),
                    crate::bridge::OverlayMode::Record,
                    &frame,
                    Arc::clone(&windows),
                );
                assert_eq!(ctrl.recording_options.get_untracked(), initial);

                ctrl.toggle_recording_codec();
                ctrl.toggle_recording_fps();
                ctrl.toggle_recording_system_audio();
                ctrl.toggle_recording_click_highlight();
                ctrl.set_recording_format(RecordingFormat::Gif);

                let expected = ctrl.recording_options.get_untracked();
                assert_eq!(expected.format, RecordingFormat::Gif);
                assert_eq!(expected.codec, VideoCodec::H264);
                assert!(!expected.audio.capture_system_audio);
                assert!(!expected.show_click_highlight);
                assert_eq!(bridge.settings_snapshot().recording_options, expected);

                let reopened = OverlayController::new(
                    bridge,
                    crate::bridge::OverlayMode::Record,
                    &frame,
                    windows,
                );
                assert_eq!(reopened.recording_options.get_untracked(), expected);
                view()
            }
        }

        let _app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
            PersistHarness,
        >()))?;
        Ok(())
    }

    #[test]
    fn open_barcode_url_rejects_unsafe_schemes() -> Result<(), Box<dyn std::error::Error>> {
        struct BarcodeSafetyHarness;
        impl Component for BarcodeSafetyHarness {
            type Props = ();
            type Event = NoEvent;

            fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
                let bridge = crate::bridge::AppBridge::headless(AppSettings::default());
                let frame = CapturedFrame::from_rgba(
                    DisplayInfo {
                        id: 1,
                        bounds: LogicalRect::new(0.0, 0.0, 320.0, 240.0),
                        scale_factor: 1.0,
                        is_primary: true,
                    },
                    PhysicalSize::new(320, 240),
                    vec![0_u8; 320 * 240 * 4],
                );
                let ctrl = OverlayController::new(
                    bridge,
                    crate::bridge::OverlayMode::Screenshot,
                    &frame,
                    Arc::new(WindowSnapshot::default()),
                );
                let js = DetectedBarcode {
                    payload: "javascript:alert(1)".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
                };
                assert!(!ctrl.open_barcode_url(&js));
                let plain = DetectedBarcode {
                    payload: "4901234567890".to_string(),
                    kind: "EAN-13".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
                };
                assert!(!ctrl.open_barcode_url(&plain));
                let http = DetectedBarcode {
                    payload: "http://example.com/insecure".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
                };
                assert!(!ctrl.open_barcode_url(&http));
                let uppercase_https = DetectedBarcode {
                    payload: "HTTPS://example.com/upper".to_string(),
                    kind: "QR".to_string(),
                    normalized_bounds: LogicalRect::new(0.1, 0.1, 0.2, 0.2),
                };
                assert!(!ctrl.open_barcode_url(&uppercase_https));
                view()
            }
        }

        let _app = Headless::start(EngineConfig::new(nsh_testing::windowed_root::<
            BarcodeSafetyHarness,
        >()))?;
        Ok(())
    }
}
