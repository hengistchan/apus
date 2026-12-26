//! Floating Smart Pin lifecycle, clipboard pinning entrypoint, display bounds
//! clamping, and the macOS `WindowManager` stuck-overlay watchdog.

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use apus_core::annotation::AnnotationShape;
use apus_core::coords::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize};
use apus_core::image::{RgbaColor, RgbaImageData};
use apus_core::pin::{
    PinState, StuckOverlayTracker, clamp_pin_origin_to_displays, classify_pin_display_placement,
    clipboard_pin_geometry,
};
use nsh_core::element::desktop::{WindowRef, displays as desktop_displays};
use nsh_core::prelude::{blocking, set_interval, try_os, untracked};

use super::AppBridge;
use super::sessions::PinEntry;
use crate::diagnostics::{self, PinStuckOverlayReport};
use crate::i18n::strings;

impl AppBridge {
    /// Registers a live Smart Pin [`WindowRef`] for watchdog bounds probing.
    pub fn register_pin_window(&self, pin_id: u64, window: WindowRef) {
        self.pin_windows.update(|list| {
            list.retain(|(id, _)| *id != pin_id);
            list.push((pin_id, window));
        });
    }

    /// Unregisters a Smart Pin [`WindowRef`] when its panel unmounts.
    pub fn unregister_pin_window(&self, pin_id: u64) {
        self.pin_windows.update(|list| {
            list.retain(|(id, _)| *id != pin_id);
        });
    }

    /// Returns a snapshot of live Smart Pin `(id, global_bounds)` pairs.
    #[must_use]
    pub fn pin_frames_snapshot(&self) -> Vec<(u64, LogicalRect)> {
        let windows = self.pin_windows.get_untracked();
        let mut frames = Vec::with_capacity(windows.len());
        for (id, win) in windows {
            if let Some(win_state) = win.state() {
                let b = win_state.bounds;
                frames.push((
                    id,
                    LogicalRect::new(
                        f64::from(b.origin.x.0),
                        f64::from(b.origin.y.0),
                        f64::from(b.size.width.0),
                        f64::from(b.size.height.0),
                    ),
                ));
            }
        }
        if frames.is_empty() {
            for pin in self.pins.get_untracked() {
                let sz = pin.state.current_size();
                frames.push((
                    pin.id,
                    LogicalRect::new(pin.origin.x, pin.origin.y, sz.width, sz.height),
                ));
            }
        }
        frames
    }

    /// Active display frames in NSH/CoreGraphics top-left logical coordinates.
    pub(crate) fn pin_display_bounds(&self) -> Vec<LogicalRect> {
        self.active_display_bounds()
    }

    fn active_display_bounds(&self) -> Vec<LogicalRect> {
        let mut rects: Vec<LogicalRect> = if try_os().is_some() {
            untracked(|| {
                desktop_displays()
                    .into_iter()
                    .map(|d| {
                        LogicalRect::new(
                            f64::from(d.bounds.origin.x.0),
                            f64::from(d.bounds.origin.y.0),
                            f64::from(d.bounds.size.width.0),
                            f64::from(d.bounds.size.height.0),
                        )
                    })
                    .collect()
            })
        } else {
            Vec::new()
        };
        if rects.is_empty()
            && let Some(services) = &self.services
            && let Ok(list) = services.capturer.list_displays()
        {
            rects = list.into_iter().map(|d| d.bounds).collect();
        }
        rects
    }

    /// Starts the periodic 5s watchdog detecting stuck macOS `WindowManager`
    /// `"Gesture Blocking Overlay"` windows covering active Smart Pins.
    ///
    /// Runs zero OS queries when no pins are open; never auto-kills processes —
    /// only logs + reports a single Sentry warning per episode while exposing
    /// the tray's manual `"Fix Unresponsive Pins"` action.
    pub(super) fn start_pin_watchdog(&self) {
        if try_os().is_none()
            || self
                .watchdog_started
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return;
        }
        if !self.owner.is_live() {
            return;
        }
        let bridge = self.clone();
        let tracker = Arc::new(Mutex::new(StuckOverlayTracker::default()));
        self.owner.run(|| {
            drop(set_interval(Duration::from_secs(5), move || {
                if !bridge.owner.is_live() {
                    return;
                }
                if bridge.pins.get_untracked().is_empty() {
                    if let Ok(mut t) = tracker.lock() {
                        t.reset();
                    }
                    return;
                }
                let pin_frames = bridge.pin_frames_snapshot();
                let bridge_bg = bridge.clone();
                let tracker_bg = Arc::clone(&tracker);
                crate::ui::spawn_if_live(bridge.owner, async move {
                    let pin_frames_bg = pin_frames.clone();
                    let Ok(probe) =
                        nsh_core::prelude::blocking(move || probe_stuck_pin_overlay_hook(&pin_frames_bg))
                            .await
                    else {
                        return;
                    };
                    if !bridge_bg.owner.is_live() {
                        return;
                    }
                    let is_blocking = probe
                        .as_ref()
                        .is_some_and(|p| !p.affected_pin_ids.is_empty());
                    let transition = tracker_bg.lock().ok().map(|mut t| t.observe(is_blocking));
                    if let (Some(probe), Some(transition)) = (probe, transition)
                        && transition.should_report
                    {
                        tracing::warn!(
                            target: "apus::pin",
                            os_version = %probe.os_version,
                            window_manager_present = probe.window_manager_present,
                            consecutive_hits = transition.consecutive_hits,
                            display_count = probe.displays.len(),
                            affected_pin_ids = ?probe.affected_pin_ids,
                            blocking_overlays = ?probe.blocking_overlay_frames,
                            pin_frames = ?probe.pin_frames,
                            "pin_stuck_overlay detected; user can recover via tray 'Fix Unresponsive Pins'"
                        );
                        diagnostics::report_pin_stuck_overlay(&probe, transition.consecutive_hits);
                    }
                });
            }));
        });
    }

    /// Invokes user-triggered Smart Pin recovery (tray `"Fix Unresponsive Pins"`).
    pub fn recover_unresponsive_pins(&self) {
        tracing::info!(
            target: "apus::pin",
            "user triggered Fix Unresponsive Pins"
        );
        std::thread::spawn(move || {
            if let Err(err) = recover_unresponsive_pins_hook() {
                tracing::warn!(
                    target: "apus::pin",
                    error = %err,
                    "failed to recover unresponsive Smart Pins"
                );
            }
        });
        for (_, win) in self.pin_windows.get_untracked() {
            win.focus();
        }
    }

    /// Entrypoint to pin content currently on the system clipboard.
    ///
    /// Reads RGBA pixels through [`apus_platform::ClipboardProvider`] so Smart
    /// Pin never depends on NSH's opaque clipboard image URLs. Text is
    /// rasterized onto a card with the platform text rasterizer.
    pub fn pin_from_clipboard(&self) {
        if self.services.is_none() || try_os().is_none() || !self.owner.is_live() {
            tracing::debug!("pin_from_clipboard skipped in headless or inactive context");
            return;
        }
        let Some(services) = self.services.clone() else {
            return;
        };
        let bridge = self.clone();
        self.spawn_detached(async move {
            let clipboard = services.clipboard.clone();
            let image = blocking(move || clipboard.read_clipboard_image()).await;
            match image {
                Ok(Ok(Some(image))) if image.size.width > 0 && image.size.height > 0 => {
                    if !bridge.owner.is_live() {
                        return;
                    }
                    let origin = LogicalPoint::new(96.0, 96.0);
                    let display_scale = clipboard_pin_display_scale(&bridge, origin);
                    let (logical, scale) =
                        clipboard_pin_geometry(image.size, image.scale_factor, display_scale);
                    bridge.open_pin_with_scale(
                        Arc::<[u8]>::from(image.rgba),
                        image.size,
                        origin,
                        PinState::new(logical),
                        scale,
                    );
                    return;
                }
                Ok(Ok(_)) | Ok(Err(_)) => {}
                Err(err) => {
                    tracing::warn!(error = %err, "clipboard image read task failed");
                }
            }

            let clipboard = services.clipboard.clone();
            let text = blocking(move || clipboard.read_text()).await;
            if let Ok(Ok(Some(text))) = text {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    let rasterizer = services.text_rasterizer.clone();
                    let card_text = trimmed.to_string();
                    let origin = LogicalPoint::new(96.0, 96.0);
                    let display_scale = clipboard_pin_display_scale(&bridge, origin);
                    let card = blocking(move || {
                        rasterize_clipboard_text_card(&*rasterizer, &card_text, display_scale)
                    })
                    .await;
                    match card {
                        Ok(Ok((size, rgba, logical))) if bridge.owner.is_live() => {
                            bridge.open_pin_with_scale(
                                Arc::<[u8]>::from(rgba),
                                size,
                                origin,
                                PinState::new(logical),
                                display_scale,
                            );
                            return;
                        }
                        Ok(Err(err)) => {
                            tracing::warn!(error = %err, "clipboard text card rasterize failed");
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "clipboard text card task failed");
                        }
                        _ => {}
                    }
                }
            }

            tracing::debug!(
                target: "apus::pin",
                "pin_from_clipboard: clipboard contains no pinnable content"
            );
            if bridge.owner.is_live() {
                let t = strings(bridge.current_language());
                bridge.notify(
                    "apus.pin.clipboard",
                    t.notify_title,
                    t.notify_clipboard_empty,
                );
            }
        });
    }

    /// Opens a new floating Smart Pin window (`WindowKind::Panel`), clamping its
    /// initial origin to active display bounds so it stays reachable.
    pub fn open_pin(
        &self,
        rgba: Arc<[u8]>,
        pixel_size: PhysicalSize,
        origin: LogicalPoint,
        state: PinState,
    ) -> u64 {
        let inferred_scale = {
            let base_w = state.base_size().width;
            if base_w > 0.0 && pixel_size.width > 0 {
                (f64::from(pixel_size.width) / base_w).max(1.0)
            } else {
                1.0
            }
        };
        self.open_pin_with_scale(rgba, pixel_size, origin, state, inferred_scale)
    }

    /// Creates a new floating Smart Pin window with an explicit backing display
    /// `scale_factor` (avoiding DPI distortion when `state.base_size()` is
    /// shrunk to fit tall scroll captures).
    pub fn open_pin_with_scale(
        &self,
        rgba: Arc<[u8]>,
        pixel_size: PhysicalSize,
        origin: LogicalPoint,
        state: PinState,
        scale_factor: f64,
    ) -> u64 {
        let id = self.alloc_id();
        let pin_size = state.current_size();
        let display_rects = self.active_display_bounds();
        let clamped_origin = clamp_pin_origin_to_displays(origin, pin_size, &display_rects, 48.0);
        let placement = classify_pin_display_placement(
            LogicalRect::new(
                clamped_origin.x,
                clamped_origin.y,
                pin_size.width,
                pin_size.height,
            ),
            &display_rects,
        );
        let was_empty = self.pins.get_untracked().is_empty();
        let entry = PinEntry {
            id,
            rgba,
            pixel_size,
            origin: clamped_origin,
            scale_factor: if scale_factor.is_finite() && scale_factor > 0.0 {
                scale_factor.max(1.0)
            } else {
                1.0
            },
            state,
        };
        let pin_rgba_mb = entry.rgba.len() as f64 / (1024.0 * 1024.0);
        self.pins.update(|list| list.push(entry));
        let mem = apus_platform::process_memory_snapshot();
        tracing::info!(
            target: "apus::pin",
            pin_id = id,
            x = clamped_origin.x,
            y = clamped_origin.y,
            w = pin_size.width,
            h = pin_size.height,
            cross_display = placement.cross_display,
            edge_snapped = placement.edge_snapped,
            display_count = placement.display_count,
            "pin_created"
        );
        tracing::info!(
            target: "apus::mem",
            pin_id = id,
            pin_rgba_mb = format_args!("{pin_rgba_mb:.1}"),
            phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
            resident_mb = format_args!("{:.1}", mem.resident_mb),
            "pin_created"
        );
        if was_empty && try_os().is_some() && self.owner.is_live() {
            self.sync_tray();
        }
        id
    }

    /// Closes a floating Smart Pin window by id.
    pub fn close_pin(&self, pin_id: u64) {
        self.close_pin_with_reason(pin_id, "closed");
    }

    /// Closes a floating Smart Pin window by id and logs the lifecycle `reason`.
    pub fn close_pin_with_reason(&self, pin_id: u64, reason: &'static str) {
        let mut removed = false;
        let mut now_empty = false;
        self.pins.update(|list| {
            let before = list.len();
            list.retain(|p| p.id != pin_id);
            removed = list.len() != before;
            now_empty = list.is_empty();
        });
        self.unregister_pin_window(pin_id);
        if removed {
            let mem = apus_platform::process_memory_snapshot();
            tracing::info!(
                target: "apus::pin",
                pin_id,
                reason,
                "pin_closed"
            );
            tracing::info!(
                target: "apus::mem",
                pin_id,
                reason,
                remaining_pins = self.pins.get_untracked().len(),
                phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                resident_mb = format_args!("{:.1}", mem.resident_mb),
                "pin_closed"
            );
            if now_empty && try_os().is_some() && self.owner.is_live() {
                self.sync_tray();
            }
            nsh_core::image::budget().clear();
            apus_platform::schedule_memory_relief();
        }
    }
}

fn clipboard_pin_display_scale(bridge: &AppBridge, origin: LogicalPoint) -> f64 {
    if try_os().is_some() {
        let displays = untracked(desktop_displays);
        let hit = displays.iter().find(|display| {
            let bounds = display.bounds;
            let x = f64::from(bounds.origin.x.0);
            let y = f64::from(bounds.origin.y.0);
            origin.x >= x
                && origin.y >= y
                && origin.x < x + f64::from(bounds.size.width.0)
                && origin.y < y + f64::from(bounds.size.height.0)
        });
        if let Some(display) = hit
            .or_else(|| displays.iter().find(|d| d.primary))
            .or(displays.first())
        {
            let scale = f64::from(display.scale_factor);
            if scale.is_finite() && scale > 0.0 {
                return scale.max(1.0);
            }
        }
    }
    if let Some(services) = &bridge.services
        && let Ok(list) = services.capturer.list_displays()
    {
        let hit = list.iter().find(|display| {
            origin.x >= display.bounds.x
                && origin.y >= display.bounds.y
                && origin.x < display.bounds.max_x()
                && origin.y < display.bounds.max_y()
        });
        if let Some(display) = hit
            .or_else(|| list.iter().find(|d| d.is_primary))
            .or(list.first())
            && display.scale_factor.is_finite()
            && display.scale_factor > 0.0
        {
            return display.scale_factor.max(1.0);
        }
    }
    1.0
}

fn rasterize_clipboard_text_card(
    rasterizer: &dyn apus_platform::TextRasterizer,
    text: &str,
    scale: f64,
) -> Result<(PhysicalSize, Vec<u8>, LogicalSize), apus_platform::PlatformError> {
    let scale = if scale.is_finite() && scale > 0.0 {
        scale.max(1.0)
    } else {
        1.0
    };
    let logical_w = 360.0_f64;
    let font_size = 16.0_f64;
    let line_count = text.lines().count().max(1) as f64;
    let logical_h = (48.0 + line_count * font_size * 1.35).clamp(96.0, 480.0);
    let size = PhysicalSize::new(
        (logical_w * scale).round() as u32,
        (logical_h * scale).round() as u32,
    );
    let mut rgba = vec![0u8; (size.width as usize) * (size.height as usize) * 4];
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[24, 24, 27, 255]);
    }
    let mut image = RgbaImageData { size, rgba };
    rasterizer.composite_text_annotations(
        &mut image,
        LogicalPoint::new(0.0, 0.0),
        scale,
        &[AnnotationShape::Text {
            position: LogicalPoint::new(16.0, 16.0),
            text: text.to_string(),
            color: RgbaColor::new(244, 244, 245, 255),
            font_size,
        }],
    )?;
    Ok((size, image.rgba, LogicalSize::new(logical_w, logical_h)))
}

/// Hook for probing stuck macOS `WindowManager` overlays covering active pins.
fn probe_stuck_pin_overlay_hook(
    pin_frames: &[(u64, LogicalRect)],
) -> Option<PinStuckOverlayReport> {
    let all_rects: Vec<LogicalRect> = pin_frames.iter().map(|&(_, rect)| rect).collect();
    if !apus_platform::probe_stuck_pin_overlay(&all_rects) {
        return None;
    }

    let mut affected_pin_ids: Vec<u64> = pin_frames
        .iter()
        .filter(|&&(_, rect)| apus_platform::probe_stuck_pin_overlay(&[rect]))
        .map(|&(id, _)| id)
        .collect();
    if affected_pin_ids.is_empty() {
        affected_pin_ids = pin_frames.iter().map(|&(id, _)| id).collect();
    }

    Some(PinStuckOverlayReport {
        os_version: std::env::consts::OS.to_string(),
        window_manager_present: true,
        displays: Vec::new(),
        blocking_overlay_frames: Vec::new(),
        pin_frames: pin_frames.to_vec(),
        affected_pin_ids,
    })
}

/// Hook for user-triggered recovery of unresponsive Smart Pins.
fn recover_unresponsive_pins_hook() -> Result<(), String> {
    apus_platform::recover_unresponsive_pins().map_err(|err| err.to_string())
}
