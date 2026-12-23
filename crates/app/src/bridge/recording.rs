//! Scroll Capture and Screen Recording session lifecycle orchestration.

use std::sync::atomic::Ordering;

use apus_core::coords::{DisplayInfo, LogicalRect};
use apus_core::image::RgbaImageData;
use apus_core::recording::RecordingOptions;

use super::AppBridge;
use super::sessions::{OverlayMode, RecordingSession, ScrollSession};

impl AppBridge {
    /// Starts a Scroll Capture session for `region` on `display`.
    pub fn start_scroll(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        self.start_scroll_with_seed(display, region, None)
    }

    /// Starts a Scroll Capture session for `region` on `display`, optionally
    /// seeding the stitcher immediately at t=0 from `seed`.
    pub fn start_scroll_with_seed(
        &self,
        display: DisplayInfo,
        region: LogicalRect,
        seed: Option<RgbaImageData>,
    ) -> u64 {
        // Cancel any pending delayed capture so a stale timer never wipes this scroll session.
        self.capture_delay_generation.fetch_add(1, Ordering::AcqRel);
        let id = self.alloc_id();
        self.locked_display.set(None);
        self.overlay_session.set(None);
        self.scroll_session.set(Some(ScrollSession {
            id,
            display,
            region,
            seed_frame: seed,
        }));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            scroll_id = id,
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "scroll_started"
        );
        id
    }

    /// Dismisses the active Scroll Capture session.
    pub fn close_scroll(&self) {
        self.scroll_session.set(None);
        nsh_core::image::budget().clear();
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "scroll_closed"
        );
        apus_platform::schedule_memory_relief();
    }

    /// Handles the global Record Screen shortcut: stops an active recording
    /// if one is running, otherwise enters recording region selection.
    pub fn trigger_record_shortcut(&self) {
        if !self.owner.is_live() {
            return;
        }
        if let Some(active) = self.recording_session.get_untracked()
            && active.is_recording
        {
            self.stop_recording();
            return;
        }
        self.start_capture(OverlayMode::Record);
    }

    /// Starts a Screen Recording session for `region` on `display` using default
    /// [`RecordingOptions`].
    pub fn start_recording(&self, display: DisplayInfo, region: LogicalRect) -> u64 {
        self.start_recording_with_options(display, region, RecordingOptions::default())
    }

    /// Starts a Screen Recording session for `region` on `display` with explicit
    /// user-configured [`RecordingOptions`].
    pub fn start_recording_with_options(
        &self,
        display: DisplayInfo,
        region: LogicalRect,
        options: RecordingOptions,
    ) -> u64 {
        // Cancel any pending delayed capture so a stale timer never wipes this recording.
        self.capture_delay_generation.fetch_add(1, Ordering::AcqRel);
        let id = self.alloc_id();
        self.overlay_session.set(None);
        self.recording_session.set(Some(RecordingSession {
            id,
            display,
            region,
            options,
            is_recording: true,
        }));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            recording_id = id,
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_started"
        );
        id
    }

    /// Transitions an active recording into preview mode.
    pub fn stop_recording(&self) {
        self.recording_session.update(|slot| {
            if let Some(session) = slot {
                session.is_recording = false;
            }
        });
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_stopped_preview"
        );
    }

    /// Closes the active recording HUD or preview window.
    pub fn close_recording(&self) {
        self.recording_session.set(None);
        nsh_core::image::budget().clear();
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "recording_closed"
        );
        apus_platform::schedule_memory_relief();
    }
}
