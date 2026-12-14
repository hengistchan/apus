//! Screen Recording setup toggles and Scroll Capture launch actions for
//! [`CaptureOverlayView`].

use std::sync::Arc;

use captr_core::coords::LogicalPoint;
use captr_core::image::{PixelFormat, crop_to_rgba};
use captr_core::recording::{RecordingFormat, VideoCodec};
use captr_platform::PermissionStatus;
use gpui_kit::Context;

use super::CaptureOverlayView;
use crate::recording::{compute_recording_hud_bounds, spawn_recording_hud};
use crate::scroll::{compute_scroll_hud_bounds, spawn_scroll_hud};

impl CaptureOverlayView {
    pub(super) fn set_recording_format(&mut self, format: RecordingFormat, cx: &mut Context<Self>) {
        self.recording_options.set_format(format);
        cx.notify();
    }

    pub(super) fn toggle_recording_codec(&mut self, cx: &mut Context<Self>) {
        self.recording_options.codec = match self.recording_options.codec {
            VideoCodec::H264 => VideoCodec::Hevc,
            VideoCodec::Hevc => VideoCodec::H264,
        };
        cx.notify();
    }

    pub(super) fn toggle_recording_fps(&mut self, cx: &mut Context<Self>) {
        self.recording_options.fps = match self.recording_options.format {
            RecordingFormat::Mp4 => {
                if self.recording_options.fps >= 60 {
                    30
                } else {
                    60
                }
            }
            RecordingFormat::Gif => {
                if self.recording_options.fps >= 15 {
                    10
                } else {
                    15
                }
            }
        };
        cx.notify();
    }

    pub(super) fn toggle_recording_system_audio(&mut self, cx: &mut Context<Self>) {
        self.recording_options.audio.capture_system_audio =
            !self.recording_options.audio.capture_system_audio;
        cx.notify();
    }

    pub(super) fn toggle_recording_click_highlight(&mut self, cx: &mut Context<Self>) {
        self.recording_options.show_click_highlight = !self.recording_options.show_click_highlight;
        cx.notify();
    }

    pub(super) fn toggle_recording_keystrokes(&mut self, cx: &mut Context<Self>) {
        if self.recording_options.show_keystrokes {
            self.recording_options.show_keystrokes = false;
            cx.notify();
            return;
        }
        if self.services.permissions.accessibility_status() != PermissionStatus::Granted {
            // Dismiss the NSScreenSaverWindowLevel overlay first so macOS's
            // Accessibility prompt / System Settings window is not hidden behind it.
            let permissions = Arc::clone(&self.services.permissions);
            self.close_session(cx);
            cx.background_executor()
                .spawn(async move {
                    let _ = permissions.request_accessibility();
                })
                .detach();
            return;
        }
        self.recording_options.show_keystrokes = true;
        cx.notify();
    }

    pub(super) fn toggle_recording_mic(&mut self, cx: &mut Context<Self>) {
        if self.recording_options.audio.capture_microphone {
            self.recording_options.audio.capture_microphone = false;
            cx.notify();
            return;
        }
        if self.services.permissions.microphone_status() == PermissionStatus::Granted {
            self.recording_options.audio.capture_microphone = true;
            cx.notify();
            return;
        }
        if self.mic_permission_pending {
            return;
        }
        self.mic_permission_pending = true;
        // Dismiss the NSScreenSaverWindowLevel overlay first so the macOS
        // Microphone authorization sheet (or System Settings) is clearly visible
        // above desktop windows rather than obscured by the full-screen overlay.
        let permissions = Arc::clone(&self.services.permissions);
        self.close_session(cx);
        cx.background_executor()
            .spawn(async move {
                let _ = permissions.request_microphone();
            })
            .detach();
    }

    pub(super) fn start_recording_and_close(&mut self, cx: &mut Context<Self>) {
        let Some(sel) = self.session.selection() else {
            return;
        };
        let Some(phys_rect) = self.session.selection_physical_rect() else {
            return;
        };
        let sel_rect = sel.rect();
        let display_id = self.display.id;
        let scale_factor = self.display.scale_factor;
        let global_origin = LogicalPoint::new(
            self.display.bounds.x + sel_rect.x,
            self.display.bounds.y + sel_rect.y,
        );
        let hud_bounds = compute_recording_hud_bounds(self.display.bounds, sel_rect);
        let options = self.recording_options;
        let services = self.services.clone();
        let settings = self.settings.clone();
        let lang = self.session_lang;

        self.close_session(cx);
        cx.spawn(async move |_, cx| {
            spawn_recording_hud(
                display_id,
                phys_rect,
                scale_factor,
                global_origin,
                hud_bounds,
                options,
                services,
                settings,
                lang,
                cx,
            );
        })
        .detach();
    }

    pub(super) fn start_scroll_capture(&mut self, cx: &mut Context<Self>) {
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
        let sel_rect = sel.rect();
        let display_id = self.display.id;
        let scale_factor = self.display.scale_factor;
        let global_origin = LogicalPoint::new(
            self.display.bounds.x + sel_rect.x,
            self.display.bounds.y + sel_rect.y,
        );
        let hud_bounds = compute_scroll_hud_bounds(self.display.bounds, sel_rect);
        let services = self.services.clone();
        let pin_registry = self.pin_registry.clone();
        let settings = self.settings.clone();
        let lang = self.session_lang;

        self.close_session(cx);
        cx.spawn(async move |_, cx| {
            let first_frame = cx
                .background_executor()
                .spawn(async move {
                    let bgra = source_image.as_bytes(0)?;
                    crop_to_rgba(bgra, frame_size, PixelFormat::Bgra8, phys_rect)
                })
                .await;
            let Some(first_frame) = first_frame else {
                return;
            };
            spawn_scroll_hud(
                first_frame,
                display_id,
                phys_rect,
                scale_factor,
                global_origin,
                hud_bounds,
                services,
                pin_registry,
                settings,
                lang,
                cx,
            );
        })
        .detach();
    }
}
