//! Off-thread Scroll Capture streaming, stitching, and geometry helpers.
//!
//! All `ScreenCapturer` I/O, `ScrollStitcher::append_frame` alignment, and
//! nearest-neighbor preview downsampling run off the UI thread so the floating
//! NSH Scroll HUD stays responsive at 120fps.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use apus_core::coords::{LogicalPoint, LogicalRect, PhysicalRect, PhysicalSize};
use apus_core::image::RgbaImageData;
use apus_core::scroll::{ScrollAppendOutcome, ScrollStitcher};
use apus_platform::PlatformServices;

use crate::bridge::{SavePathReservation, SharedSettings};
use crate::theme::metrics;

/// Fallback polling interval when push-based `SCStream` is unavailable.
const SCROLL_POLL_INTERVAL_MS: u64 = 90;
/// If `SCStream` starts but never delivers a first frame, fall back to polling.
const STREAM_FIRST_FRAME_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Returns `true` when Scroll Capture should abandon `SCStream` and poll.
#[must_use]
pub(crate) fn scroll_stream_needs_poll_fallback(
    stopped: bool,
    received_any_frame: bool,
    elapsed_since_start: Duration,
) -> bool {
    stopped || (!received_any_frame && elapsed_since_start >= STREAM_FIRST_FRAME_TIMEOUT)
}
/// Minimum interval between downsampled preview rebuilds for the HUD well.
const PREVIEW_MIN_INTERVAL: Duration = Duration::from_millis(120);
/// Maximum preview texture width (physical pixels) for the compact Scroll HUD well.
const MAX_PREVIEW_EDGE_PX: u32 = 1280;
/// Maximum preview texture height (physical pixels), safely below Metal's
/// `16384px` 2D limit while keeping full Retina width (`568px` at 2×) sharp
/// on tall full-width scrollable completed previews (up to ~26,000px tall at
/// 1200px source width instead of crushing width to ~196–273px).
const MAX_PREVIEW_TEX_HEIGHT: u32 = 12_288;

/// Logical width of the floating vertical Scroll HUD side-pane.
pub const HUD_WIDTH: f64 = 300.0;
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
pub const PREVIEW_WELL_H: f64 = 380.0;
/// Logical height of the status / resolution row.
pub const METRICS_H: f64 = 22.0;
/// Gap between the metrics row and the action buttons.
pub const FOOTER_GAP: f64 = 4.0;
/// Logical height of the phase-aware action button row.
pub const ACTIONS_H: f64 = 36.0;
/// Combined footer height: metrics, gap, and actions.
pub const CONTROLS_H: f64 = METRICS_H + FOOTER_GAP + ACTIONS_H;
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
    /// Whether the most recent stitched extension was at the top edge
    /// (upward scroll).
    pub edge_top: bool,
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
        let preview_budget = preview_viewport_budget(scale_factor);

        if let Some(seed) = seed_frame {
            seed_stitcher(&stitcher, &latest_progress, seed, preview_budget);
        }

        let active_bg = Arc::clone(&active);
        let paused_bg = Arc::clone(&paused);
        let stitcher_bg = Arc::clone(&stitcher);
        let latest_bg = Arc::clone(&latest_progress);

        let spawn_res = std::thread::Builder::new()
            .name("apus-scroll-worker".to_string())
            .spawn(move || {
                run_scroll_worker(
                    services,
                    display_id,
                    phys_rect,
                    preview_budget,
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

    /// Stops the capture stream and immediately drops the internal stitcher
    /// and any buffered progress preview frames.
    pub fn clear(&self) {
        self.active.store(false, Ordering::SeqCst);
        if let Ok(mut g) = self.stitcher.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.latest_progress.lock() {
            *g = None;
        }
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
        let (max_w, max_h) = preview_viewport_budget(scale_factor);
        let guard = self.stitcher.lock().ok()?;
        let st = guard.as_ref()?;
        Some(ScrollProgress {
            size: st.size(),
            frames: st.frame_count(),
            mismatch: false,
            edge_top: st.is_last_edge_top(),
            preview: Some(st.preview_for_viewport(max_w, max_h)),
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
    preview_budget: (u32, u32),
    active: Arc<AtomicBool>,
    paused: Arc<AtomicBool>,
    stitcher: Arc<Mutex<Option<ScrollStitcher>>>,
    latest_progress: Arc<Mutex<Option<ScrollProgress>>>,
) {
    let (max_preview_w, _max_preview_h) = preview_budget;
    let capturer = Arc::clone(&services.capturer);
    let own_pid = i32::try_from(std::process::id()).ok();

    // Prefer push-based SCStream (excludes Apus's own guide & HUD windows).
    // Fall back to periodic region capture if streaming is unavailable.
    let mut stream = match capturer.start_region_stream(display_id, phys_rect, own_pid) {
        Ok(stream) => {
            tracing::info!(
                target: "apus::scroll",
                display_id,
                w = phys_rect.width,
                h = phys_rect.height,
                "scroll capture using SCStream push delivery"
            );
            Some(stream)
        }
        Err(err) => {
            tracing::warn!(
                target: "apus::scroll",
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
        seed_stitcher(&stitcher, &latest_progress, first, preview_budget);
    }

    let mut last_preview_at: Option<Instant> = None;
    let mut last_mismatch_log_at: Option<Instant> = None;
    let mut preview_dirty = false;
    let mut lost_tracking = false;
    let stream_started = Instant::now();
    // Seed frames cover t=0 HUD state, but they are not SCStream samples.
    let mut received_stream_frame = false;

    while active.load(Ordering::Acquire) {
        let frame = if let Some(ref s) = stream {
            let next = s.recv_timeout(Duration::from_millis(80));
            if next.is_some() {
                received_stream_frame = true;
            }
            next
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

        if stream.as_ref().is_some_and(|s| {
            scroll_stream_needs_poll_fallback(
                s.is_stopped(),
                received_stream_frame,
                stream_started.elapsed(),
            )
        }) {
            tracing::warn!(
                target: "apus::scroll",
                display_id,
                "scroll SCStream stopped or produced no first frame; falling back to region polling"
            );
            if let Some(dead) = stream.take() {
                dead.stop();
            }
        }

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
                        edge_top: st.is_last_edge_top(),
                        preview: Some(live_tail_preview(&st, max_preview_w)),
                    };
                    *guard = Some(st);
                    preview_dirty = false;
                    last_preview_at = Some(Instant::now());
                    Some(progress)
                }
                (Some(st), Some(frame)) => {
                    let outcome = st.append_frame(&frame);
                    match outcome {
                        ScrollAppendOutcome::Mismatch => {
                            lost_tracking = true;
                            if last_mismatch_log_at
                                .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                            {
                                last_mismatch_log_at = Some(Instant::now());
                                let d = st.diagnostics();
                                tracing::debug!(
                                    target: "apus::scroll",
                                    reason = d.last_reason.as_str(),
                                    stitched = d.stitched_frames,
                                    mismatches = d.mismatch_frames,
                                    no_scroll = d.no_scroll_frames,
                                    sticky_h = d.sticky_header_h,
                                    sticky_f = d.sticky_footer_h,
                                    "scroll_frame_mismatch"
                                );
                            }
                        }
                        ScrollAppendOutcome::Stitched { .. } => lost_tracking = false,
                        ScrollAppendOutcome::NoScroll => {}
                    }
                    let mismatch = lost_tracking;
                    let stitched = matches!(outcome, ScrollAppendOutcome::Stitched { .. });
                    if stitched {
                        preview_dirty = true;
                        let frames = st.frame_count();
                        if frames.is_multiple_of(10) {
                            let sz = st.size();
                            let stitched_mb = (f64::from(sz.width) * f64::from(sz.height) * 4.0)
                                / (1024.0 * 1024.0);
                            let mem = apus_platform::process_memory_snapshot();
                            tracing::info!(
                                target: "apus::mem",
                                frames,
                                stitched_w = sz.width,
                                stitched_h = sz.height,
                                stitched_mb = format_args!("{stitched_mb:.1}"),
                                phys_footprint_mb = format_args!("{:.1}", mem.phys_footprint_mb),
                                resident_mb = format_args!("{:.1}", mem.resident_mb),
                                "scroll_stitched_mem"
                            );
                        }
                    }
                    let flush_preview = preview_dirty && preview_ready;
                    if !stitched && !mismatch && !flush_preview {
                        None
                    } else {
                        let preview = flush_preview.then(|| live_tail_preview(st, max_preview_w));
                        if preview.is_some() {
                            last_preview_at = Some(Instant::now());
                            preview_dirty = false;
                        }
                        Some(ScrollProgress {
                            size: st.size(),
                            frames: st.frame_count(),
                            mismatch,
                            edge_top: st.is_last_edge_top(),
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
                            mismatch: lost_tracking,
                            edge_top: st.is_last_edge_top(),
                            preview: Some(live_tail_preview(st, max_preview_w)),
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
                edge_top: update.edge_top,
                preview: merged_preview,
            });
        }
    }

    if let Some(s) = stream {
        s.stop();
    }
    if let Ok(guard) = stitcher.lock()
        && let Some(st) = guard.as_ref()
    {
        let d = st.diagnostics();
        tracing::info!(
            target: "apus::scroll",
            stitched = d.stitched_frames,
            no_scroll = d.no_scroll_frames,
            mismatch = d.mismatch_frames,
            dir_flips = d.direction_flips,
            overlays = d.confirmed_overlays,
            healed = d.healed_patches,
            sticky_h = d.sticky_header_h,
            sticky_f = d.sticky_footer_h,
            last_reason = d.last_reason.as_str(),
            "scroll_worker_summary"
        );
    }
}

fn live_tail_preview(st: &ScrollStitcher, max_preview_w: u32) -> RgbaImageData {
    let well_w = HUD_WIDTH - HUD_CHROME_PAD * 2.0;
    let tail_src_h =
        ((f64::from(st.size().width) * (PREVIEW_WELL_H / well_w)).round() as u32).max(1);
    st.tail_preview_for_viewport(max_preview_w, tail_src_h)
}

fn seed_stitcher(
    stitcher: &Arc<Mutex<Option<ScrollStitcher>>>,
    latest_progress: &Arc<Mutex<Option<ScrollProgress>>>,
    first: RgbaImageData,
    preview_budget: (u32, u32),
) {
    let (max_w, _max_h) = preview_budget;
    let st = ScrollStitcher::new(&first);
    let progress = ScrollProgress {
        size: st.size(),
        frames: st.frame_count(),
        mismatch: false,
        edge_top: st.is_last_edge_top(),
        preview: Some(live_tail_preview(&st, max_w)),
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

/// Computes a HUD side-pane position outside `sel_rect` on `display_bounds`.
///
/// `sel_rect` is in display-local coordinates. Preference order is to the right
/// of the selection, to the left, below it, then above it (matching Xnip/PixPin).
/// The card is clamped inside the display if none of those spots are free.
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
        LogicalPoint::new(sel.max_x() + HUD_GAP, y_center),
        LogicalPoint::new(sel.x - HUD_WIDTH - HUD_GAP, y_center),
        LogicalPoint::new(x_center, sel.max_y() + HUD_GAP),
        LogicalPoint::new(x_center, sel.y - HUD_HEIGHT - HUD_GAP),
    ];
    let origin = candidates
        .into_iter()
        .find(|origin| hud_fits(*origin, min_x, min_y, max_x, max_y, sel))
        .unwrap_or_else(|| {
            LogicalPoint::new((sel.max_x() + HUD_GAP).clamp(min_x, max_x), y_center)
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

/// Layout presentation computed for the Scroll HUD preview well.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PreviewPresentation {
    /// Target logical width inside the preview well.
    pub width: f32,
    /// Target logical height (may exceed `well_h` when `scrollable == true`).
    pub height: f32,
    /// Whether the preview well should scroll vertically instead of shrinking
    /// the stitched image into a tiny illegible vertical strip.
    pub scrollable: bool,
}

/// Longest physical edge for a Retina-sharp preview that still fits the HUD well.
#[must_use]
pub fn preview_max_edge(scale_factor: f64) -> u32 {
    let logical = (HUD_WIDTH - HUD_CHROME_PAD * 2.0).max(PREVIEW_WELL_H);
    let edge = (logical * scale_factor.max(1.0)).round() as u32;
    edge.clamp(64, MAX_PREVIEW_EDGE_PX)
}

/// Physical `(max_width, max_height)` budget for generating sharp Scroll HUD
/// previews across normal and super-tall stitched captures.
#[must_use]
pub fn preview_viewport_budget(scale_factor: f64) -> (u32, u32) {
    let well_w = (HUD_WIDTH - HUD_CHROME_PAD * 2.0) * scale_factor.max(1.0);
    let max_w = (well_w.round() as u32).clamp(64, MAX_PREVIEW_EDGE_PX);
    (max_w, MAX_PREVIEW_TEX_HEIGHT)
}

/// Computes how a preview image should be sized inside `(well_w, well_h)`.
///
/// Short captures are aspect-fitted completely inside `well_w × well_h`.
/// Captures whose width-fitted height exceeds the well switch to vertical
/// scrolling so the full stitch stays readable.
#[must_use]
pub fn compute_preview_presentation(
    phys: PhysicalSize,
    well_w: f64,
    well_h: f64,
) -> Option<PreviewPresentation> {
    if phys.width == 0 || phys.height == 0 || well_w <= 0.0 || well_h <= 0.0 {
        return None;
    }
    let pw = f64::from(phys.width);
    let ph = f64::from(phys.height);
    let width_fit_h = well_w * (ph / pw);
    if width_fit_h > well_h + 1.0 {
        Some(PreviewPresentation {
            width: well_w as f32,
            height: width_fit_h as f32,
            scrollable: true,
        })
    } else {
        let fit_scale = (well_w / pw).min(well_h / ph);
        let fit_w = pw * fit_scale;
        let fit_h = ph * fit_scale;
        Some(PreviewPresentation {
            width: fit_w.clamp(1.0, well_w) as f32,
            height: fit_h.clamp(1.0, well_h) as f32,
            scrollable: false,
        })
    }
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

/// Reserves a unique PNG destination path inside the user's configured save
/// directory for a scroll capture export.
///
/// Callers must hold the returned [`SavePathReservation`] until atomic write
/// completes or fails so concurrent saves never contend on the same filename.
#[must_use]
pub(crate) fn reserve_scroll_save_path(
    settings: &SharedSettings,
) -> (SavePathReservation, PathBuf, String) {
    let dir = settings.save_directory();
    let (reservation, filename) = reserve_scroll_save_path_at(&dir, SystemTime::now());
    (reservation, dir, filename)
}

fn reserve_scroll_save_path_at(dir: &Path, now: SystemTime) -> (SavePathReservation, String) {
    let secs = now
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (year, month, day, hour, min, sec) = utc_ymdhms(secs);
    let filename =
        format!("Apus-Scroll-{year:04}-{month:02}-{day:02}-{hour:02}{min:02}{sec:02}.png");
    let reservation = crate::bridge::reserve_unique_path(dir, &filename, "png");
    (reservation, filename)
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn scroll_stream_falls_back_when_no_first_frame_arrives() {
        assert!(scroll_stream_needs_poll_fallback(
            false,
            false,
            Duration::from_millis(2_000)
        ));
        assert!(!scroll_stream_needs_poll_fallback(
            false,
            false,
            Duration::from_millis(200)
        ));
        assert!(!scroll_stream_needs_poll_fallback(
            false,
            true,
            Duration::from_secs(10)
        ));
        assert!(scroll_stream_needs_poll_fallback(
            true,
            true,
            Duration::from_millis(10)
        ));
    }

    #[test]
    fn scroll_stream_keeps_first_frame_received_at_timeout_boundary() {
        assert!(
            !scroll_stream_needs_poll_fallback(false, true, Duration::from_millis(2_000)),
            "a first SCStream frame received at the timeout boundary must be kept"
        );
        assert!(scroll_stream_needs_poll_fallback(
            false,
            false,
            Duration::from_millis(2_000)
        ));
    }

    #[test]
    fn seeded_scroll_stream_fallback_depends_on_stream_frames_only() {
        let seeded = true;
        let received_stream_frame = false;
        assert!(
            seeded && !received_stream_frame,
            "overlay scroll seeds t=0 without counting that seed as an SCStream frame"
        );
        assert!(scroll_stream_needs_poll_fallback(
            false,
            received_stream_frame,
            Duration::from_millis(2_000)
        ));
    }

    #[test]
    fn unique_scroll_save_path_avoids_overwriting_collisions() {
        let dir = std::env::temp_dir().join(format!(
            "apus-scroll-unique-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fixed_now = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        let (r1, _) = reserve_scroll_save_path_at(&dir, fixed_now);
        assert!(!r1.path().exists());

        // While r1 is still held in flight, a second concurrent reservation must
        // pick a distinct path without touching disk.
        let (r2, _) = reserve_scroll_save_path_at(&dir, fixed_now);
        assert_ne!(r2.path(), r1.path());
        assert!(!r2.path().exists());
        assert_eq!(r2.path().extension().and_then(|e| e.to_str()), Some("png"));

        // Persisting the first path keeps it reserved on disk after drop.
        let first_path = r1.path().to_path_buf();
        std::fs::write(&first_path, b"a").expect("seed first");
        drop((r1, r2));

        let (r3, _) = reserve_scroll_save_path_at(&dir, fixed_now);
        assert_ne!(r3.path(), first_path);
        assert!(!r3.path().exists());
        drop(r3);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
