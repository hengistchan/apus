//! Per-display screenshot capture orchestration, delayed triggers, repeat-last-region
//! memory, and recent-captures history.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use apus_core::capture::{CaptureDelay, RecentCapture, clamp_selection_to_display};
use apus_core::coords::LogicalRect;
use apus_platform::{PermissionStatus, PlatformError};
use nsh_core::prelude::{ReadSignal, blocking, set_timeout, try_os};

use super::AppBridge;
use super::sessions::{CaptureSession, OverlayMode};

/// RAII guard releasing [`AppBridge::capture_in_flight`] even if the capture task is cancelled.
struct CaptureInFlightGuard(Arc<AtomicBool>);

impl Drop for CaptureInFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl AppBridge {
    /// Read-only reactive view of recent saved captures (most recent first, capped at 10).
    #[must_use]
    pub fn recent_captures_signal(&self) -> ReadSignal<Vec<RecentCapture>> {
        self.recent_captures.read_only()
    }

    /// Records a saved capture at the front of the bounded recent-captures list.
    pub fn record_recent_capture(&self, entry: RecentCapture) {
        let items = {
            let mut list = self
                .recent_captures_list
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            list.push(entry);
            list.items().to_vec()
        };
        self.recent_captures.set(items);
        if self.services.is_some() && try_os().is_some() && self.owner.is_live() {
            self.sync_tray();
        }
    }

    /// Removes a failed or deleted capture path from the recent-captures list.
    pub(super) fn remove_recent_capture(&self, path: &str) {
        let (removed, items) = {
            let mut list = self
                .recent_captures_list
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let removed = list.remove_by_path(path);
            let items = if removed {
                Some(list.items().to_vec())
            } else {
                None
            };
            (removed, items)
        };
        if removed && let Some(items) = items {
            self.recent_captures.set(items);
            if self.services.is_some() && try_os().is_some() && self.owner.is_live() {
                self.sync_tray();
            }
        }
    }

    /// Read-only reactive view of the most recently used `(display_id, region)`.
    #[must_use]
    pub fn last_selection_signal(&self) -> ReadSignal<Option<(u32, LogicalRect)>> {
        self.last_selection.read_only()
    }

    /// Stores the last confirmed selection rectangle for Repeat Last Region.
    pub fn set_last_selection(&self, display_id: u32, rect: LogicalRect) {
        self.last_selection.set(Some((display_id, rect)));
    }

    /// Returns the last selection clamped to `bounds` when it belongs to `display_id`.
    #[must_use]
    pub fn last_selection_for_display(
        &self,
        display_id: u32,
        bounds: LogicalRect,
    ) -> Option<LogicalRect> {
        let (saved_display, rect) = self.last_selection.get_untracked()?;
        if saved_display != display_id {
            return None;
        }
        clamp_selection_to_display(rect, bounds)
    }

    /// Starts a capture session after waiting for `delay`.
    pub fn start_capture_delayed(&self, mode: OverlayMode, delay: CaptureDelay) {
        self.start_capture_delayed_secs(mode, delay.seconds());
    }

    /// Starts a capture session after waiting `delay_secs` whole seconds.
    ///
    /// Timers run under the root [`AppBridge`] [`Owner`](nsh_core::prelude::Owner)
    /// and check `owner.is_live()` before firing so app teardown cancels pending
    /// delayed captures cleanly.
    pub fn start_capture_delayed_secs(&self, mode: OverlayMode, delay_secs: u8) {
        let generation = self.capture_delay_generation.fetch_add(1, Ordering::AcqRel) + 1;
        if delay_secs == 0 {
            self.start_capture(mode);
            return;
        }
        if !self.owner.is_live() {
            return;
        }
        let secs = u64::from(delay_secs);
        tracing::info!(mode = ?mode, delay_secs = secs, "scheduled delayed capture");
        let bridge = self.clone();
        self.owner.run(|| {
            drop(set_timeout(Duration::from_secs(secs), move || {
                if !bridge.owner.is_live() {
                    return;
                }
                if bridge.capture_delay_generation.load(Ordering::Acquire) != generation {
                    return;
                }
                bridge.start_capture(mode);
            }));
        });
    }

    /// Triggers a fresh per-display capture session:
    /// 1. Acquires the re-entrancy guard and closes any open overlay.
    /// 2. Verifies Screen Recording permission (opens Preferences if denied).
    /// 3. Captures all display frames + window snapshot in parallel off-thread
    ///    BEFORE showing any overlay window (`AGENTS.md` section 4.2).
    /// 4. Publishes the [`CaptureSession`] to `self.overlay_session`.
    pub fn start_capture(&self, mode: OverlayMode) {
        // Cancel any pending delayed capture so a stale timer never wipes this session.
        self.capture_delay_generation.fetch_add(1, Ordering::AcqRel);

        if self
            .capture_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("capture snapshot already in flight; ignoring duplicate trigger");
            return;
        }

        let _in_flight_guard = CaptureInFlightGuard(Arc::clone(&self.capture_in_flight));

        // Hide any existing overlay BEFORE taking a fresh snapshot.
        self.locked_display.set(None);
        self.overlay_session.set(None);

        let Some(services) = self.services.clone() else {
            tracing::warn!("start_capture called without platform services");
            return;
        };

        if services.permissions.screen_recording_status() != PermissionStatus::Granted {
            tracing::warn!("Screen Recording permission not granted; requesting access");
            let _ = services.permissions.request_screen_recording();
            self.open_preferences();
            return;
        }

        let bridge = self.clone();
        self.spawn_detached(async move {
            let _guard = _in_flight_guard;
            let started = Instant::now();
            let result = blocking(move || {
                std::thread::scope(|scope| {
                    let win_handle = scope.spawn(|| services.windows.snapshot_windows());
                    let frames_res = services.capturer.capture_all_displays();
                    let win_res = win_handle.join().map_err(|_| {
                        PlatformError::Backend("window snapshot thread panicked".to_string())
                    })?;
                    Ok::<_, PlatformError>((frames_res?, win_res?))
                })
            })
            .await;

            drop(_guard);

            match result {
                Ok(Ok((frames, windows))) => {
                    let frame_bytes: usize = frames.iter().map(|f| f.pixels.len()).sum();
                    let session = CaptureSession::from_frames(
                        bridge.alloc_id(),
                        mode,
                        frames,
                        Arc::new(windows),
                    );
                    let mem = apus_platform::process_memory_snapshot();
                    tracing::info!(
                        displays = session.display_count,
                        capture_ms = started.elapsed().as_millis(),
                        "capture snapshot ready for NSH overlay"
                    );
                    tracing::info!(
                        target: "apus::mem",
                        displays = session.display_count,
                        frame_buffers_mb = format_args!("{:.1}", frame_bytes as f64 / (1024.0 * 1024.0)),
                        phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                        resident_mb = format_args!("{:.1}", mem.resident_mb),
                        "capture_overlay_ready"
                    );
                    bridge.overlay_session.set(Some(session));
                }
                Ok(Err(PlatformError::PermissionDenied(_))) => {
                    tracing::warn!("ScreenCaptureKit permission denied; opening Preferences");
                    bridge.open_preferences();
                }
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "failed to snapshot displays before overlay");
                    bridge.notify_capture_failed();
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "capture background task failed");
                    bridge.notify_capture_failed();
                }
            }
        });
    }

    /// Notifies the user that a screenshot snapshot failed before the overlay opened.
    fn notify_capture_failed(&self) {
        if !self.owner.is_live() {
            return;
        }
        let t = crate::i18n::strings(self.current_language());
        self.notify(
            "apus.capture.failed",
            t.notify_title,
            t.notify_capture_failed,
        );
    }

    /// Asks every live overlay window to run layered Escape handling.
    pub fn request_overlay_escape(&self) {
        self.overlay_escape_seq
            .update(|seq| *seq = seq.wrapping_add(1));
    }

    /// Reactive Escape-request counter observed by overlay windows.
    #[must_use]
    pub fn overlay_escape_seq_signal(&self) -> nsh_core::prelude::ReadSignal<u64> {
        self.overlay_escape_seq.read_only()
    }

    /// Dismisses all active capture overlay windows.
    pub fn close_overlay(&self) {
        self.locked_display.set(None);
        self.overlay_session.set(None);
        nsh_core::image::budget().clear();
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::mem",
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "overlay_closed"
        );
        apus_platform::schedule_memory_relief();
    }
}
