//! Reactive HUD state and export actions for a single Scroll Capture session.

use std::sync::Arc;

use apus_core::coords::{LogicalPoint, PhysicalSize};
use apus_core::pin::{PinState, fit_scroll_pin_size};
use apus_core::settings::ImageExportFormat;
use nsh_core::element::ImageSrc;
use nsh_core::prelude::{Signal, batch, blocking, signal};

use super::pipeline::{ScrollPhase, ScrollPipeline, ScrollProgress, reserve_scroll_save_path};
use crate::bridge::{AppBridge, SaveTarget, save_rgba_to_target};
use crate::i18n::strings;
use crate::ui::{rgba_preview_src, spawn_if_live};

/// Reactive state shared between the Scroll Guide border, Scroll HUD, and
/// action handlers for a single [`crate::bridge::ScrollSession`].
#[derive(Clone)]
pub struct ScrollHudState {
    /// Window-root NSH [`Owner`] so export tasks survive HUD `dynamic` reruns.
    owner: nsh_core::prelude::Owner,
    pub(crate) phase: Signal<ScrollPhase>,
    pub(crate) stitched_size: Signal<PhysicalSize>,
    pub(crate) frame_count: Signal<usize>,
    pub(crate) last_mismatch: Signal<bool>,
    pub(crate) last_edge_top: Signal<bool>,
    pub(crate) preview_src: Signal<Option<ImageSrc>>,
    pub(crate) preview_size: Signal<PhysicalSize>,
    pub(crate) exporting: Signal<bool>,
    pub(crate) error_message: Signal<Option<String>>,
    pub(crate) guide_pulse: Signal<bool>,
    pub(crate) pipeline: ScrollPipeline,
    pub(crate) scale_factor: f64,
    pub(crate) global_origin: LogicalPoint,
    pub(crate) max_pin_height: f64,
}

impl ScrollHudState {
    /// Creates reactive state for a scroll session with the given pipeline.
    #[must_use]
    pub fn new(pipeline: ScrollPipeline, scale_factor: f64, global_origin: LogicalPoint) -> Self {
        Self {
            owner: nsh_core::prelude::Owner::current(),
            phase: signal(ScrollPhase::Capturing),
            stitched_size: signal(PhysicalSize::new(0, 0)),
            frame_count: signal(0),
            last_mismatch: signal(false),
            last_edge_top: signal(false),
            preview_src: signal(None),
            preview_size: signal(PhysicalSize::new(0, 0)),
            exporting: signal(false),
            error_message: signal(None),
            guide_pulse: signal(false),
            pipeline,
            scale_factor: scale_factor.max(1.0),
            global_origin,
            max_pin_height: 720.0,
        }
    }

    fn spawn_in_window(&self, future: impl std::future::Future<Output = ()> + 'static) {
        spawn_if_live(self.owner, future);
    }

    /// Applies an incremental [`ScrollProgress`] snapshot to the reactive HUD signals.
    pub fn apply_progress(&self, progress: ScrollProgress) {
        if self.phase.get_untracked() == ScrollPhase::Completed {
            return;
        }
        self.apply_progress_inner(progress);
    }

    fn apply_progress_inner(&self, progress: ScrollProgress) {
        batch(|| {
            let recovered = progress.frames > self.frame_count.get_untracked()
                || progress.size != self.stitched_size.get_untracked();
            self.stitched_size.set(progress.size);
            self.frame_count.set(progress.frames);
            if progress.mismatch {
                self.last_mismatch.set(true);
            } else if recovered {
                self.last_mismatch.set(false);
            }
            self.last_edge_top.set(progress.edge_top);
            if let Some(preview) = progress.preview {
                let preview_size = preview.size;
                if let Some(src) = rgba_preview_src(preview) {
                    self.preview_size.set(preview_size);
                    self.preview_src.set(Some(src));
                }
            }
        });
    }

    /// Toggles pause/resume while capture is active.
    pub fn toggle_pause(&self) {
        match self.phase.get_untracked() {
            ScrollPhase::Capturing => {
                self.pipeline.set_paused(true);
                self.phase.set(ScrollPhase::Paused);
            }
            ScrollPhase::Paused => {
                self.pipeline.set_paused(false);
                self.phase.set(ScrollPhase::Capturing);
            }
            ScrollPhase::Completed => {}
        }
    }

    /// Stops live streaming and transitions the HUD into post-capture review mode,
    /// refreshing the final downsampled preview off-thread so the UI never blocks
    /// on stitcher mutex contention or Lanczos-3 resampling.
    pub fn finish_capture(&self) {
        if self.phase.get_untracked() == ScrollPhase::Completed {
            return;
        }
        self.pipeline.stop();
        self.last_mismatch.set(false);
        self.phase.set(ScrollPhase::Completed);

        let state = self.clone();
        let owner = self.owner;
        let pipeline = self.pipeline.clone();
        let scale = self.scale_factor;
        self.spawn_in_window(async move {
            let res = blocking(move || pipeline.snapshot_preview(scale)).await;
            if !owner.is_live() || state.phase.get_untracked() != ScrollPhase::Completed {
                return;
            }
            if let Ok(Some(final_snap)) = res {
                state.apply_progress_inner(final_snap);
            }
        });
    }

    /// Stops the capture stream immediately and dismisses the Scroll Capture session.
    pub fn cancel_and_close(&self, bridge: &AppBridge) {
        self.pipeline.clear();
        if self.owner.is_live() {
            self.preview_src.set(None);
        }
        bridge.close_scroll();
    }

    /// Copies the stitched RGBA image to the system clipboard off-thread and closes
    /// the session on success (preserving the stitcher on failure).
    pub fn copy_and_close(&self, bridge: AppBridge) {
        if self.exporting.get_untracked() {
            return;
        }
        self.pipeline.stop();
        self.exporting.set(true);
        self.error_message.set(None);

        let state = self.clone();
        self.spawn_in_window(async move {
            let pipeline = state.pipeline.clone();
            let bridge_bg = bridge.clone();
            let scale = state.scale_factor;
            let res = blocking(move || {
                let Some(image) = pipeline.take_stitched_image() else {
                    return Ok(());
                };
                if let Err(err) = bridge_bg.copy_rgba_image_with_scale(
                    image.size.width,
                    image.size.height,
                    &image.rgba,
                    scale,
                ) {
                    pipeline.restore_stitched_image(&image);
                    return Err(err);
                }
                Ok(())
            })
            .await;

            state.exporting.set(false);
            match res {
                Ok(Ok(())) => {
                    state.preview_src.set(None);
                    bridge.close_scroll();
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to copy scroll capture to clipboard");
                    let lang = bridge.current_language();
                    state.error_message.set(Some(format!(
                        "{}: {err}",
                        strings(lang).scroll_export_failed
                    )));
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "scroll copy task failed");
                    let lang = bridge.current_language();
                    state.error_message.set(Some(format!(
                        "{}: {join_err}",
                        strings(lang).scroll_export_failed
                    )));
                }
            }
        });
    }

    /// Saves the stitched RGBA image as a PNG in the configured save directory
    /// off-thread and closes the session on success (preserving the stitcher on failure).
    pub fn save_and_close(&self, bridge: AppBridge) {
        if self.exporting.get_untracked() {
            return;
        }
        self.pipeline.stop();
        self.exporting.set(true);
        self.error_message.set(None);

        let (reservation, dir, filename) = reserve_scroll_save_path(&bridge.shared_settings);
        let fallback_path = reservation.path().to_path_buf();
        let state = self.clone();
        self.spawn_in_window(async move {
            let pipeline = state.pipeline.clone();
            let scale = state.scale_factor;
            let bridge_bg = bridge.clone();
            let res = blocking(move || {
                let Some(image) = pipeline.take_stitched_image() else {
                    return Ok(None);
                };
                let color_profile = bridge_bg.shared_settings.snapshot().color_profile;
                match save_rgba_to_target(
                    &image.rgba,
                    image.size,
                    scale,
                    ImageExportFormat::Png,
                    100,
                    color_profile,
                    SaveTarget::Reserved {
                        reservation,
                        dir,
                        filename,
                    },
                ) {
                    Ok((saved_path, _)) => Ok(Some(saved_path)),
                    Err(err) => {
                        pipeline.restore_stitched_image(&image);
                        Err(err)
                    }
                }
            })
            .await;

            state.exporting.set(false);
            match res {
                Ok(Ok(Some(saved_path))) => {
                    tracing::info!(path = %saved_path.display(), "saved scroll capture PNG");
                    state.preview_src.set(None);
                    bridge.close_scroll();
                }
                Ok(Ok(None)) => {
                    state.preview_src.set(None);
                    bridge.close_scroll();
                }
                Ok(Err(err)) => {
                    tracing::error!(
                        error = %err,
                        path = %fallback_path.display(),
                        "failed to save scroll capture PNG"
                    );
                    let lang = bridge.current_language();
                    state.error_message.set(Some(format!(
                        "{}: {err}",
                        strings(lang).scroll_export_failed
                    )));
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "scroll save task failed");
                    let lang = bridge.current_language();
                    state.error_message.set(Some(format!(
                        "{}: {join_err}",
                        strings(lang).scroll_export_failed
                    )));
                }
            }
        });
    }

    /// Spawns a floating Smart Pin from the stitched image and closes the scroll session.
    pub fn pin_and_close(&self, bridge: AppBridge) {
        if self.exporting.get_untracked() {
            return;
        }
        self.pipeline.stop();
        self.exporting.set(true);
        self.error_message.set(None);

        let scale = self.scale_factor.max(1.0);
        let origin = self.global_origin;
        let max_pin_h = self.max_pin_height.max(720.0);
        let state = self.clone();
        self.spawn_in_window(async move {
            let pipeline = state.pipeline.clone();
            let image_res = blocking(move || pipeline.take_stitched_image()).await;

            state.exporting.set(false);
            if let Ok(Some(image)) = image_res {
                let logical_w = f64::from(image.size.width) / scale;
                let logical_h = f64::from(image.size.height) / scale;
                let pin_size = fit_scroll_pin_size(logical_w, logical_h, max_pin_h);
                let pin_state = PinState::new(pin_size);
                let rgba_arc: Arc<[u8]> = Arc::from(image.rgba);
                bridge.open_pin_with_scale(rgba_arc, image.size, origin, pin_state, scale);
            }
            bridge.close_scroll();
        });
    }
}
