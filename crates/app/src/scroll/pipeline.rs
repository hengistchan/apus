//! Off-thread Scroll Capture streaming, stitching, and geometry helpers.
//!
//! All `ScreenCapturer` I/O, `ScrollStitcher::append_frame` alignment, and
//! nearest-neighbor preview downsampling run off the UI thread so the floating
//! NSH Scroll HUD stays responsive at 120fps.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use captr_core::image::RgbaImageData;
use captr_core::scroll::{ScrollAppendOutcome, ScrollStitcher};
use captr_platform::PlatformServices;

use crate::bridge::SharedSettings;
use crate::theme::metrics;

/// Fallback polling interval when push-based `SCStream` is unavailable.
const SCROLL_POLL_INTERVAL_MS: u64 = 90;
/// Minimum interval between downsampled preview rebuilds for the HUD well.
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(120);
/// Maximum preview texture edge (physical pixels).
const MAX_PREVIEW_EDGE_PX: u32 = 1600;

/// Logical width of the floating Scroll HUD panel.
pub const HUD_WIDTH: f64 = 388.0;
/// Minimum margin from display edges when placing the Scroll HUD.
pub const HUD_MARGIN: f64 = 8.0;
/// Gap between the capture region and the floating Scroll HUD.
pub const HUD_GAP: f64 = 10.0;
/// Inner padding around the HUD card contents.
pub const HUD_CHROME_PAD: f64 = 8.0;
/// Exact concentric outer radius (`inner_radius + padding = 6 + 8 = 14px`).
pub const HUD_OUTER_RADIUS: f32 = metrics::CAPSULE_INNER_RADIUS + HUD_CHROME_PAD as f32;
/// Vertical gap between the preview well and controls row.
pub const CARD_GAP: f64 = 6.0;
/// Logical height of the live stitched preview well.
pub const PREVIEW_WELL_H: f64 = 200.0;
/// Logical height of the status/controls row.
pub const CONTROLS_H: f64 = 42.0;
/// Total logical height of the floating Scroll HUD panel.
pub const HUD_HEIGHT: f64 = HUD_CHROME_PAD * 2.0 + PREVIEW_WELL_H + CARD_GAP + CONTROLS_H;

/// Lifecycle phase of a Scroll Capture session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPhase {
    /// Actively capturing and stitching incoming scroll frames.
    Capturing,
    /// Capture stream is temporarily paused by the user.
    Paused,
    /// Capture has finished; stream is stopped and post-capture export actions are shown.
    Completed,
}

/// Incremental progress snapshot produced by the background stitcher worker.
#[derive(Debug, Clone)]
pub struct ScrollProgress {
    /// Current total stitched image dimensions in physical pixels.
    pub size: PhysicalSize,
    /// Total stitched frame count (including the initial frame).
    pub frames: usize,
    /// Whether the most recent frame could not be aligned (user scrolled too fast).
    pub mismatch: bool,
    /// Fresh downsampled preview image, or `None` when throttled / unchanged.
    pub preview: Option<RgbaImageData>,
}

/// Shared handle to the off-thread Scroll Capture & stitching pipeline.
#[derive(Clone)]
pub struct ScrollPipeline {
    active: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    stitcher: Arc<Mutex<Option<ScrollStitcher>>>,
    latest_progress: Arc<Mutex<Option<ScrollProgress>>>,
}

impl ScrollPipeline {
    /// Creates an idle pipeline (used in headless tests or when platform services
    /// are unavailable).
    #[must_use]
    pub fn idle() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            stitcher: Arc::new(Mutex::new(None)),
            latest_progress: Arc::new(Mutex::new(None)),
        }
    }

    /// Creates a pipeline pre-seeded with a single stitched frame (useful for
    /// deterministic tests and headless seeded sessions).
    #[must_use]
    pub fn with_seed_frame(frame: RgbaImageData) -> Self {
        let stitcher = ScrollStitcher::new(&frame);
        Self {
            active: Arc::new(AtomicBool::new(false)),
            paused: Arc::new(AtomicBool::new(false)),
            stitcher: Arc::new(Mutex::new(Some(stitcher))),
            latest_progress: Arc::new(Mutex::new(None)),
        }
    }

    /// Starts the background capture + stitching worker for `phys_rect` on
    /// `display_id`.
    #[must_use]
    pub fn start(
        services: Arc<PlatformServices>,
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
    ) -> Self {
        Self::start_with_seed(services, display_id, phys_rect, scale_factor, None)
    }

    /// Starts the background capture + stitching worker for `phys_rect` on
    /// `display_id`, optionally seeding the stitcher immediately at t=0 from
    /// `seed_frame`.
    #[must_use]
    pub fn start_with_seed(
        services: Arc<PlatformServices>,
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        seed_frame: Option<RgbaImageData>,
    ) -> Self {
        let active = Arc::new(AtomicBool::new(true));
        let paused = Arc::new(AtomicBool::new(false));
        let stitcher: Arc<Mutex<Option<ScrollStitcher>>> = Arc::new(Mutex::new(None));
        let latest_progress: Arc<Mutex<Option<ScrollProgress>>> = Arc::new(Mutex::new(None));
        let max_edge = preview_max_edge(scale_factor);

        if let Some(seed) = seed_frame {
            seed_stitcher(&stitcher, &latest_progress, seed, max_edge);
        }

        let active_bg = Arc::clone(&active);
        let paused_bg = Arc::clone(&paused);
        let stitcher_bg = Arc::clone(&stitcher);
        let latest_bg = Arc::clone(&latest_progress);

        let spawn_res = std::thread::Builder::new()
            .name("captr-scroll-worker".to_string())
            .spawn(move || {
                run_scroll_worker(
                    services,
                    display_id,
                    phys_rect,
                    max_edge,
                    active_bg,
                    paused_bg,
                    stitcher_bg,
                    latest_bg,
                );
            });

        if let Err(err) = spawn_res {
            tracing::error!(error = %err, "failed to spawn scroll capture worker thread");
            active.store(false, Ordering::SeqCst);
        }

        Self {
            active,
            paused,
            stitcher,
            latest_progress,
        }
    }

    /// Pauses or resumes frame stitching without closing the stream.
    pub fn set_paused(&self, is_paused: bool) {
        self.paused.store(is_paused, Ordering::SeqCst);
    }

    /// Signals the background capture stream and worker thread to stop cleanly.
    pub fn stop(&self) {
        self.active.store(false, Ordering::SeqCst);
    }

    /// Drains the most recent progress update pushed by the worker thread.
    #[must_use]
    pub fn take_latest_progress(&self) -> Option<ScrollProgress> {
        self.latest_progress.lock().ok().and_then(|mut g| g.take())
    }

    /// Builds a fresh downsampled preview and metrics snapshot from the current
    /// stitcher (used when transitioning from Capturing to Completed review).
    #[must_use]
    pub fn snapshot_preview(&self, scale_factor: f64) -> Option<ScrollProgress> {
        let max_edge = preview_max_edge(scale_factor);
        let guard = self.stitcher.lock().ok()?;
        let st = guard.as_ref()?;
        Some(ScrollProgress {
            size: st.size(),
            frames: st.frame_count(),
            mismatch: false,
            preview: Some(st.preview(max_edge)),
        })
    }

    /// Consumes the internal [`ScrollStitcher`] and returns the full-resolution
    /// stitched [`RgbaImageData`].
    #[must_use]
    pub fn take_stitched_image(&self) -> Option<RgbaImageData> {
        self.stitcher
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .map(ScrollStitcher::into_image)
    }

    /// Restores a previously taken image into the stitcher slot so a failed
    /// clipboard or file export never loses the user's capture.
    pub fn restore_stitched_image(&self, image: &RgbaImageData) {
        if let Ok(mut guard) = self.stitcher.lock() {
            *guard = Some(ScrollStitcher::new(image));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_scroll_worker(
    services: Arc<PlatformServices>,
    display_id: u32,
    phys_rect: PhysicalRect,
    max_edge: u32,
    active: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    stitcher: Arc<Mutex<Option<ScrollStitcher>>>,
    latest_progress: Arc<Mutex<Option<ScrollProgress>>>,
) {
    let capturer = Arc::clone(&services.capturer);
    let own_pid = i32::try_from(std::process::id()).ok();

    // Prefer push-based SCStream (excludes Captr's own guide & HUD windows).
    // Fall back to periodic region capture if streaming is unavailable.
    let stream = match capturer.start_region_stream(display_id, phys_rect, own_pid) {
        Ok(stream) => {
            tracing::info!(
                target: "captr::scroll",
                display_id,
                w = phys_rect.width,
                h = phys_rect.height,
                "scroll capture using SCStream push delivery"
            );
            Some(stream)
        }
        Err(err) => {
            tracing::warn!(
                target: "captr::scroll",
                error = %err,
                "SCStream unavailable, falling back to region polling"
            );
            None
        }
    };

    // Seed with an immediate one-shot frame when polling (unless already
    // seeded at t=0), or let SCStream push its initial frame immediately.
    let already_seeded = stitcher.lock().ok().is_some_and(|g| g.is_some());
    if stream.is_none()
        && !already_seeded
        && active.load(Ordering::Acquire)
        && let Ok(first) = capturer.capture_display_region(display_id, phys_rect)
    {
        seed_stitcher(&stitcher, &latest_progress, first, max_edge);
    }

    let mut last_preview_at: Option<Instant> = None;
    let mut preview_dirty = false;

    while active.load(Ordering::Acquire) {
        let frame = if let Some(ref s) = stream {
            s.recv_timeout(Duration::from_millis(80))
        } else {
            std::thread::sleep(Duration::from_millis(SCROLL_POLL_INTERVAL_MS));
            if !active.load(Ordering::Acquire) {
                break;
            }
            if paused.load(Ordering::Acquire) {
                None
            } else {
                capturer.capture_display_region(display_id, phys_rect).ok()
            }
        };

        if !active.load(Ordering::Acquire) {
            break;
        }
        if paused.load(Ordering::Acquire) {
            continue;
        }

        let preview_ready = last_preview_at.is_none_or(|t| t.elapsed() >= PREVIEW_MIN_INTERVAL);
        let update = {
            let Ok(mut guard) = stitcher.lock() else {
                break;
            };
            match (guard.as_mut(), frame) {
                (None, Some(first)) => {
                    let st = ScrollStitcher::new(&first);
                    let progress = ScrollProgress {
                        size: st.size(),
                        frames: st.frame_count(),
                        mismatch: false,
                        preview: Some(st.preview(max_edge)),
                    };
                    *guard = Some(st);
                    preview_dirty = false;
                    last_preview_at = Some(Instant::now());
                    Some(progress)
                }
                (Some(st), Some(frame)) => {
                    let outcome = st.append_frame(&frame);
                    let mismatch = outcome == ScrollAppendOutcome::Mismatch;
                    let stitched = matches!(outcome, ScrollAppendOutcome::Stitched { .. });
                    if stitched {
                        preview_dirty = true;
                    }
                    let flush_preview = preview_dirty && preview_ready;
                    if !stitched && !mismatch && !flush_preview {
                        None
                    } else {
                        let preview = flush_preview.then(|| st.preview(max_edge));
                        if preview.is_some() {
                            last_preview_at = Some(Instant::now());
                            preview_dirty = false;
                        }
                        Some(ScrollProgress {
                            size: st.size(),
                            frames: st.frame_count(),
                            mismatch,
                            preview,
                        })
                    }
                }
                (Some(st), None) => {
                    // Flush any trailing throttled preview once scrolling pauses.
                    if preview_dirty && preview_ready {
                        last_preview_at = Some(Instant::now());
                        preview_dirty = false;
                        Some(ScrollProgress {
                            size: st.size(),
                            frames: st.frame_count(),
                            mismatch: false,
                            preview: Some(st.preview(max_edge)),
                        })
                    } else {
                        None
                    }
                }
                (None, None) => None,
            }
        };

        if let Some(update) = update
            && let Ok(mut slot) = latest_progress.lock()
        {
            // Coalesce updates without dropping a pending preview image.
            let merged_preview = update
                .preview
                .or_else(|| slot.as_mut().and_then(|prev| prev.preview.take()));
            *slot = Some(ScrollProgress {
                size: update.size,
                frames: update.frames,
                mismatch: update.mismatch,
                preview: merged_preview,
            });
        }
    }

    if let Some(s) = stream {
        s.stop();
    }
}

fn seed_stitcher(
    stitcher: &Arc<Mutex<Option<ScrollStitcher>>>,
    latest_progress: &Arc<Mutex<Option<ScrollProgress>>>,
    first: RgbaImageData,
    max_edge: u32,
) {
    let st = ScrollStitcher::new(&first);
    let progress = ScrollProgress {
        size: st.size(),
        frames: st.frame_count(),
        mismatch: false,
        preview: Some(st.preview(max_edge)),
    };
    if let Ok(mut guard) = stitcher.lock() {
        *guard = Some(st);
    }
    if let Ok(mut slot) = latest_progress.lock() {
        *slot = Some(progress);
    }
}

/// Computes the global logical frame for the click-through Scroll Guide border
/// (2px outset around the target capture region so the border never obscures
/// captured pixels).
#[must_use]
pub fn compute_scroll_guide_bounds(
    display_bounds: LogicalRect,
    region: LogicalRect,
) -> LogicalRect {
    LogicalRect::new(
        display_bounds.x + region.x - 2.0,
        display_bounds.y + region.y - 2.0,
        region.width + 4.0,
        region.height + 4.0,
    )
}

/// Computes a HUD position outside `sel_rect` on `display_bounds`.
///
/// `sel_rect` is in display-local coordinates. Preference order is below the
/// selection, above it, then to the right, then to the left. The card is
/// clamped inside the display if none of those spots are free.
#[must_use]
pub fn compute_scroll_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let sel = LogicalRect::new(
        display_bounds.x + sel_rect.x,
        display_bounds.y + sel_rect.y,
        sel_rect.width,
        sel_rect.height,
    );
    let min_x = display_bounds.x + HUD_MARGIN;
    let min_y = display_bounds.y + HUD_MARGIN;
    let max_x = (display_bounds.max_x() - HUD_WIDTH - HUD_MARGIN).max(min_x);
    let max_y = (display_bounds.max_y() - HUD_HEIGHT - HUD_MARGIN).max(min_y);
    let x_center = (sel.x + (sel.width - HUD_WIDTH) * 0.5).clamp(min_x, max_x);
    let y_center = (sel.y + (sel.height - HUD_HEIGHT) * 0.5).clamp(min_y, max_y);
    let candidates = [
        LogicalPoint::new(x_center, sel.max_y() + HUD_GAP),
        LogicalPoint::new(x_center, sel.y - HUD_HEIGHT - HUD_GAP),
        LogicalPoint::new(sel.max_x() + HUD_GAP, y_center),
        LogicalPoint::new(sel.x - HUD_WIDTH - HUD_GAP, y_center),
    ];
    let origin = candidates
        .into_iter()
        .find(|origin| hud_fits(*origin, min_x, min_y, max_x, max_y, sel))
        .unwrap_or_else(|| {
            LogicalPoint::new(x_center, (sel.max_y() + HUD_GAP).clamp(min_y, max_y))
        });
    LogicalRect::new(origin.x, origin.y, HUD_WIDTH, HUD_HEIGHT)
}

fn hud_fits(
    origin: LogicalPoint,
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
    sel: LogicalRect,
) -> bool {
    if origin.x < min_x || origin.y < min_y || origin.x > max_x || origin.y > max_y {
        return false;
    }
    let hud = LogicalRect::new(origin.x, origin.y, HUD_WIDTH, HUD_HEIGHT);
    !rects_overlap(hud, sel)
}

pub(crate) fn rects_overlap(a: LogicalRect, b: LogicalRect) -> bool {
    a.x < b.max_x() && b.x < a.max_x() && a.y < b.max_y() && b.y < a.max_y()
}

/// Longest physical edge for a Retina-sharp preview that still fits the HUD well.
#[must_use]
pub fn preview_max_edge(scale_factor: f64) -> u32 {
    let logical = (HUD_WIDTH - HUD_CHROME_PAD * 2.0).max(PREVIEW_WELL_H);
    let edge = (logical * scale_factor.max(1.0)).round() as u32;
    edge.clamp(64, MAX_PREVIEW_EDGE_PX)
}

/// Aspect-fits `phys` inside a logical preview well (`well_w × well_h`),
/// returning `(width, height)` in logical points.
#[must_use]
pub fn fitted_logical_size(phys: PhysicalSize, well_w: f64, well_h: f64) -> Option<(f32, f32)> {
    if phys.width == 0 || phys.height == 0 || well_w <= 0.0 || well_h <= 0.0 {
        return None;
    }
    let scale = (well_w / f64::from(phys.width)).min(well_h / f64::from(phys.height));
    let w = (f64::from(phys.width) * scale).clamp(1.0, well_w);
    let h = (f64::from(phys.height) * scale).clamp(1.0, well_h);
    Some((w as f32, h as f32))
}

/// Generates a unique PNG destination path inside the user's configured save
/// directory for a scroll capture export.
#[must_use]
pub fn default_scroll_save_path(settings: &SharedSettings) -> PathBuf {
    let dir = settings.save_directory();
    unique_scroll_save_path(&dir, SystemTime::now())
}

fn unique_scroll_save_path(dir: &Path, now: SystemTime) -> PathBuf {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month, day, hour, min, sec) = utc_ymdhms(secs);
    let stem = format!("Captr-Scroll-{year:04}-{month:02}-{day:02}-{hour:02}{min:02}{sec:02}");
    let first = dir.join(format!("{stem}.png"));
    if !first.exists() {
        return first;
    }
    for n in 2_u32..=999 {
        let candidate = dir.join(format!("{stem}-{n}.png"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{secs}.png"))
}

/// Converts Unix epoch seconds into UTC `(year, month, day, hour, minute, second)`
/// using Howard Hinnant's civil-from-days algorithm.
fn utc_ymdhms(epoch_secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (epoch_secs / 86_400) as i64;
    let rem = (epoch_secs % 86_400) as u32;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32, hour, min, sec)
}
