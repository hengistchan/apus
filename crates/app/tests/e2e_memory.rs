//! Automated End-to-End memory profiling & lifecycle tests for `apus-app`.
//!
//! Exercises Flows A–D using `nsh_testing::Headless`, `AppBridge`,
//! `apus_platform::process_memory_snapshot`, `schedule_memory_relief`, and
//! `reclaim_idle_memory`:
//! - Flow A: 5K screenshot capture -> overlay mount -> blur/rect annotations + OCR -> copy/save -> close
//! - Flow B: Smart Pin -> create 2K Retina pin -> interact (zoom/OCR) -> close
//! - Flow C: Scroll capture -> feed 30 frames -> stitch -> review -> close
//! - Flow D: Recording -> finalize -> NSH preview (decode, scrub, GIF prebake/export) -> close
//!
//! Run with stdout visible to inspect baseline/peak/retained metrics:
//! ```sh
//! cargo test -p apus-app --test e2e_memory -- --nocapture --test-threads=1
//! ```

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use apus_app::bridge::{AppBridge, OverlayMode};
use apus_app::overlay::overlay_display_content;
use apus_app::overlay::state::OverlayController;
use apus_app::pin::pin_host;
use apus_app::recording::preview::{CompletedRecording, recording_preview_window};
use apus_app::scroll::scroll_host;
use apus_core::annotation::{AnnotationTool, MosaicStyle};
use apus_core::coords::{
    DisplayInfo, LogicalPoint, LogicalRect, LogicalSize, PhysicalRect, PhysicalSize,
};
use apus_core::image::RgbaImageData;
use apus_core::pin::PinState;
use apus_core::recording::RecordingFormat;
use apus_core::settings::{AppSettings, LanguagePreference, SaveLocation};
use apus_core::window::{WindowInfo, WindowSnapshot};
use apus_platform::media::write_synthetic_mp4_fixture;
use apus_platform::{
    ActiveRecording, CapturedFrame, ClipboardProvider, GifExportOptions, InputActivityEvent,
    InputActivityMonitor, InputMonitorGuard, LaunchAtLoginProvider, OcrBlock, OcrEngine,
    PermissionChecker, PermissionStatus, PlatformError, PlatformServices, ProcessMemorySnapshot,
    RecordingRequest, RegionFrameStream, ScreenCapturer, ScreenRecorder, TextRasterizer,
    UiElementDetector, WindowDetector, export_mp4_to_gif, process_memory_snapshot,
    reclaim_idle_memory,
};
use nsh_core::access::Capabilities;
use nsh_core::prelude::{
    Component, Interactive, IntoElement, NoEvent, ParentElement, Scope, Signal, SignalEquals,
    Styled, set_interval, signal, signal_with, view, when,
};
use nsh_engine::{EngineConfig, Root};

/// Ensures Flows A–D run sequentially so process-wide `task_vm_info` snapshots
/// never overlap across tests even without `--test-threads=1`.
static FLOW_MUTEX: OnceLock<Mutex<()>> = OnceLock::new();

fn lock_flow() -> std::sync::MutexGuard<'static, ()> {
    FLOW_MUTEX
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Clone)]
struct MemoryMetrics {
    flow: &'static str,
    baseline_mb: f64,
    peak_phys_mb: f64,
    peak_rss_mb: f64,
    after_close_phys_mb: f64,
    after_relief_phys_mb: f64,
    retained_delta_mb: f64,
}

impl MemoryMetrics {
    fn print(&self) {
        println!(
            "[E2E_MEM] flow={} baseline_mb={:.2} peak_phys_mb={:.2} peak_rss_mb={:.2} \
             after_close_phys_mb={:.2} after_relief_phys_mb={:.2} retained_delta_mb={:+.2}",
            self.flow,
            self.baseline_mb,
            self.peak_phys_mb,
            self.peak_rss_mb,
            self.after_close_phys_mb,
            self.after_relief_phys_mb,
            self.retained_delta_mb,
        );
    }
}

struct PeakSampler {
    flow: &'static str,
    baseline: ProcessMemorySnapshot,
    peak_phys_mb: f64,
    peak_rss_mb: f64,
}

impl PeakSampler {
    fn start(flow: &'static str) -> Self {
        reclaim_idle_memory();
        std::thread::sleep(Duration::from_millis(50));
        let baseline = process_memory_snapshot();
        Self {
            flow,
            baseline,
            peak_phys_mb: baseline.phys_footprint_mb,
            peak_rss_mb: baseline.resident_mb,
        }
    }

    fn sample(&mut self) -> ProcessMemorySnapshot {
        let snap = process_memory_snapshot();
        if snap.phys_footprint_mb > self.peak_phys_mb {
            self.peak_phys_mb = snap.phys_footprint_mb;
        }
        if snap.resident_mb > self.peak_rss_mb {
            self.peak_rss_mb = snap.resident_mb;
        }
        snap
    }

    fn finish(mut self, after_close: ProcessMemorySnapshot) -> MemoryMetrics {
        if after_close.phys_footprint_mb > self.peak_phys_mb {
            self.peak_phys_mb = after_close.phys_footprint_mb;
        }
        if after_close.resident_mb > self.peak_rss_mb {
            self.peak_rss_mb = after_close.resident_mb;
        }
        // Wait past `schedule_memory_relief()` debounce (550ms) and explicitly
        // reclaim idle pages so `after_relief_phys_mb` is deterministic.
        std::thread::sleep(Duration::from_millis(650));
        reclaim_idle_memory();
        let after_relief = process_memory_snapshot();
        let metrics = MemoryMetrics {
            flow: self.flow,
            baseline_mb: self.baseline.phys_footprint_mb,
            peak_phys_mb: self.peak_phys_mb,
            peak_rss_mb: self.peak_rss_mb,
            after_close_phys_mb: after_close.phys_footprint_mb,
            after_relief_phys_mb: after_relief.phys_footprint_mb,
            retained_delta_mb: after_relief.phys_footprint_mb - self.baseline.phys_footprint_mb,
        };
        metrics.print();
        metrics
    }
}

// ---------------------------------------------------------------------------
// Synthetic PlatformServices mocks (zero OS display/clipboard/permission I/O)
// ---------------------------------------------------------------------------

struct MockStream {
    frames: Mutex<std::collections::VecDeque<RgbaImageData>>,
    stopped: AtomicBool,
}

impl RegionFrameStream for MockStream {
    fn recv_timeout(&self, timeout: Duration) -> Option<RgbaImageData> {
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        let next = self
            .frames
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pop_front();
        if let Some(frame) = next {
            std::thread::sleep(Duration::from_millis(8));
            Some(frame)
        } else {
            std::thread::sleep(timeout.min(Duration::from_millis(20)));
            None
        }
    }

    fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(mut guard) = self.frames.lock() {
            guard.clear();
            guard.shrink_to_fit();
        }
    }
}

struct MockCapturer {
    display: DisplayInfo,
    scroll_frames: Arc<Mutex<std::collections::VecDeque<RgbaImageData>>>,
}

impl ScreenCapturer for MockCapturer {
    fn list_displays(&self) -> Result<Vec<DisplayInfo>, PlatformError> {
        Ok(vec![self.display])
    }

    fn capture_all_displays(&self) -> Result<Vec<CapturedFrame>, PlatformError> {
        Ok(Vec::new())
    }

    fn start_region_stream(
        &self,
        _display_id: u32,
        _phys_rect: PhysicalRect,
        _exclude_pid: Option<i32>,
    ) -> Result<Box<dyn RegionFrameStream>, PlatformError> {
        let frames = std::mem::take(
            &mut *self
                .scroll_frames
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        Ok(Box::new(MockStream {
            frames: Mutex::new(frames),
            stopped: AtomicBool::new(false),
        }))
    }
}

struct MockRecorder;
struct MockActiveRecording(PathBuf);

impl ActiveRecording for MockActiveRecording {
    fn stop(self: Box<Self>) -> Result<PathBuf, PlatformError> {
        Ok(self.0)
    }

    fn cancel(self: Box<Self>) {}
}

impl ScreenRecorder for MockRecorder {
    fn start_recording(
        &self,
        request: RecordingRequest,
    ) -> Result<Box<dyn ActiveRecording>, PlatformError> {
        Ok(Box::new(MockActiveRecording(request.output_path)))
    }
}

struct MockWindows;
impl WindowDetector for MockWindows {
    fn snapshot_windows(&self) -> Result<WindowSnapshot, PlatformError> {
        Ok(WindowSnapshot::new(vec![WindowInfo {
            id: 101,
            owner_pid: 9999,
            owner_name: "Terminal".to_string(),
            title: "Shell".to_string(),
            bounds: LogicalRect::new(100.0, 100.0, 800.0, 600.0),
            layer: 0,
            is_on_screen: true,
        }]))
    }
}

struct MockUiElements;
impl UiElementDetector for MockUiElements {
    fn hit_test_element(
        &self,
        _global_point: LogicalPoint,
        _target_pid: Option<i32>,
    ) -> Result<Option<LogicalRect>, PlatformError> {
        Ok(None)
    }
}

struct MockOcr;
impl OcrEngine for MockOcr {
    fn recognize_rgba(
        &self,
        _rgba: &[u8],
        _size: PhysicalSize,
    ) -> Result<Vec<OcrBlock>, PlatformError> {
        Ok(vec![
            OcrBlock {
                text: "Apus E2E Memory Benchmark".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.1, 0.5, 0.08),
                confidence: 0.99,
            },
            OcrBlock {
                text: "Line 2: Retina 5K Capture".to_string(),
                normalized_bounds: LogicalRect::new(0.1, 0.25, 0.5, 0.08),
                confidence: 0.98,
            },
        ])
    }
}

struct MockTextRasterizer;
impl TextRasterizer for MockTextRasterizer {
    fn composite_text_annotations(
        &self,
        _image: &mut RgbaImageData,
        _selection_origin: LogicalPoint,
        _scale_factor: f64,
        _annotations: &[apus_core::annotation::AnnotationShape],
    ) -> Result<(), PlatformError> {
        Ok(())
    }
}

#[derive(Default)]
struct MockClipboard {
    image_copies: AtomicUsize,
    text_copies: AtomicUsize,
}

impl ClipboardProvider for MockClipboard {
    fn write_image_rgba(&self, _rgba: &[u8], _size: PhysicalSize) -> Result<(), PlatformError> {
        self.image_copies.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn write_text(&self, _text: &str) -> Result<(), PlatformError> {
        self.text_copies.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn write_file_url(&self, _path: &Path) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct MockPermissions;
impl PermissionChecker for MockPermissions {
    fn screen_recording_status(&self) -> PermissionStatus {
        PermissionStatus::Granted
    }
    fn request_screen_recording(&self) -> Result<(), PlatformError> {
        Ok(())
    }
    fn accessibility_status(&self) -> PermissionStatus {
        PermissionStatus::Denied
    }
    fn request_accessibility(&self) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct MockLaunchAtLogin;
impl LaunchAtLoginProvider for MockLaunchAtLogin {
    fn is_enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _enabled: bool) -> Result<(), PlatformError> {
        Ok(())
    }
}

struct MockInputMonitor;
struct MockInputGuard;
impl InputMonitorGuard for MockInputGuard {}
impl InputActivityMonitor for MockInputMonitor {
    fn start(
        &self,
        _capture_clicks: bool,
        _capture_keys: bool,
        _on_event: Arc<dyn Fn(InputActivityEvent) + Send + Sync>,
    ) -> Result<Box<dyn InputMonitorGuard>, PlatformError> {
        Ok(Box::new(MockInputGuard))
    }
}

fn mock_services(
    display: DisplayInfo,
    scroll_frames: Vec<RgbaImageData>,
) -> (Arc<PlatformServices>, Arc<MockClipboard>) {
    let clipboard = Arc::new(MockClipboard::default());
    let services = Arc::new(PlatformServices {
        capturer: Arc::new(MockCapturer {
            display,
            scroll_frames: Arc::new(Mutex::new(scroll_frames.into())),
        }),
        recorder: Arc::new(MockRecorder),
        windows: Arc::new(MockWindows),
        ui_elements: Arc::new(MockUiElements),
        ocr: Arc::new(MockOcr),
        text_rasterizer: Arc::new(MockTextRasterizer),
        clipboard: Arc::clone(&clipboard) as Arc<dyn ClipboardProvider>,
        permissions: Arc::new(MockPermissions),
        launch_at_login: Arc::new(MockLaunchAtLogin),
        input_monitor: Arc::new(MockInputMonitor),
    });
    (services, clipboard)
}

fn deterministic_rgba(width: u32, height: u32) -> Vec<u8> {
    let len = width as usize * height as usize * 4;
    let mut buf = vec![0_u8; len];
    for (idx, chunk) in buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x = (idx % width as usize) as u8;
        let y = (idx / width as usize) as u8;
        chunk[0] = x.wrapping_mul(3);
        chunk[1] = y.wrapping_mul(5);
        chunk[2] = x ^ y;
        chunk[3] = 255;
    }
    buf
}

fn synthetic_scroll_document_row(width: u32, global_y: u32, row_buf: &mut [u8]) {
    // Rich non-repeating horizontal stripes + vertical bars so `ScrollStitcher`
    // uniquely aligns every 120px scroll step without ambiguity.
    let band = global_y / 24;
    let in_line = (global_y % 24) < 12;
    let hash = band.wrapping_mul(2_654_435_761);
    for (x, px) in row_buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let x_u32 = x as u32;
        let has_glyph =
            in_line && ((x_u32 + (hash % 53)) % 37) < 19 && x_u32 > 32 && x_u32 < width - 32;
        if has_glyph {
            px[0] = ((hash >> 8) & 0x7F) as u8 + 40;
            px[1] = ((hash >> 16) & 0x7F) as u8 + 60;
            px[2] = ((hash >> 24) & 0x7F) as u8 + 80;
        } else {
            px[0] = 244;
            px[1] = 245;
            px[2] = 248;
        }
        px[3] = 255;
    }
}

fn build_scroll_frames(width: u32, height: u32, count: usize, step_px: u32) -> Vec<RgbaImageData> {
    let total_doc_h = height + (count as u32) * step_px;
    let mut doc = vec![0_u8; width as usize * total_doc_h as usize * 4];
    let stride = width as usize * 4;
    for y in 0..total_doc_h {
        let start = y as usize * stride;
        synthetic_scroll_document_row(width, y, &mut doc[start..start + stride]);
    }
    (0..count)
        .map(|i| {
            let y_off = i as u32 * step_px;
            let start = y_off as usize * stride;
            let end = start + height as usize * stride;
            RgbaImageData {
                size: PhysicalSize::new(width, height),
                rgba: doc[start..end].to_vec(),
            }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Flow A: 5K Overlay Mount -> Annotate / Blur / OCR -> Copy / Save -> Close
// ---------------------------------------------------------------------------

enum FlowACmd {
    Open(mpsc::SyncSender<()>),
    SelectRegion(mpsc::SyncSender<()>),
    DrawBlur(mpsc::SyncSender<()>),
    DrawRect(mpsc::SyncSender<()>),
    TriggerOcr(mpsc::SyncSender<()>),
    CopyAndSave(mpsc::SyncSender<()>),
    Close(mpsc::SyncSender<()>),
}

struct FlowAConfig {
    save_dir: PathBuf,
    display: DisplayInfo,
    services: Arc<PlatformServices>,
    frame: Option<CapturedFrame>,
    windows: Arc<WindowSnapshot>,
    rx: mpsc::Receiver<FlowACmd>,
}

static FLOW_A_CFG: OnceLock<Mutex<Option<FlowAConfig>>> = OnceLock::new();

fn send_a(
    tx: &mpsc::Sender<FlowACmd>,
    app: &mut nsh_testing::Headless,
    mk: impl FnOnce(mpsc::SyncSender<()>) -> FlowACmd,
) {
    let (ack_tx, ack_rx) = mpsc::sync_channel(1);
    let _ = tx.send(mk(ack_tx));
    for _ in 0..50 {
        app.settle();
        if ack_rx.try_recv().is_ok() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct FlowAComp;
impl Component for FlowAComp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let cfg = FLOW_A_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();

        if let Some(mut cfg) = cfg {
            let mut bridge = AppBridge::headless(AppSettings {
                language: LanguagePreference::English,
                save_location: SaveLocation::Desktop,
                custom_save_dir: Some(cfg.save_dir.to_string_lossy().into_owned()),
                ..AppSettings::default()
            });
            bridge.services = Some(cfg.services);

            let open_sig: Signal<Option<OverlayController>> =
                signal_with(None, SignalEquals::Never);
            let ctrl_holder: Arc<Mutex<Option<OverlayController>>> = Arc::new(Mutex::new(None));
            let frame_slot = Arc::new(Mutex::new(cfg.frame.take()));
            let windows = cfg.windows;
            let display = cfg.display;
            let _ = display;

            let bridge_cmd = bridge.clone();
            let ctrl_cmd = Arc::clone(&ctrl_holder);
            drop(set_interval(Duration::from_millis(10), move || {
                while let Ok(cmd) = cfg.rx.try_recv() {
                    match cmd {
                        FlowACmd::Open(ack) => {
                            if let Some(frame) = frame_slot
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .take()
                            {
                                let ctrl = OverlayController::new(
                                    bridge_cmd.clone(),
                                    OverlayMode::Screenshot,
                                    &frame,
                                    Arc::clone(&windows),
                                );
                                *ctrl_cmd
                                    .lock()
                                    .unwrap_or_else(std::sync::PoisonError::into_inner) =
                                    Some(ctrl.clone());
                                open_sig.set(Some(ctrl));
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::SelectRegion(ack) => {
                            if let Some(ctrl) = ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                            {
                                ctrl.on_pointer_down(LogicalPoint::new(150.0, 120.0));
                                ctrl.on_pointer_move(LogicalPoint::new(1430.0, 840.0));
                                ctrl.on_pointer_up(LogicalPoint::new(1430.0, 840.0));
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::DrawBlur(ack) => {
                            if let Some(ctrl) = ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                            {
                                ctrl.select_tool(AnnotationTool::Mosaic);
                                ctrl.set_mosaic_style(MosaicStyle::GaussianBlur);
                                ctrl.on_pointer_down(LogicalPoint::new(220.0, 200.0));
                                ctrl.on_pointer_move(LogicalPoint::new(720.0, 520.0));
                                ctrl.on_pointer_up(LogicalPoint::new(720.0, 520.0));
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::DrawRect(ack) => {
                            if let Some(ctrl) = ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                            {
                                ctrl.select_tool(AnnotationTool::Rectangle);
                                ctrl.on_pointer_down(LogicalPoint::new(760.0, 220.0));
                                ctrl.on_pointer_move(LogicalPoint::new(1180.0, 620.0));
                                ctrl.on_pointer_up(LogicalPoint::new(1180.0, 620.0));
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::TriggerOcr(ack) => {
                            if let Some(ctrl) = ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                            {
                                ctrl.trigger_ocr();
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::CopyAndSave(ack) => {
                            if let Some(ctrl) = ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner)
                                .as_ref()
                            {
                                ctrl.copy_to_clipboard();
                                ctrl.save_png();
                            }
                            let _ = ack.send(());
                        }
                        FlowACmd::Close(ack) => {
                            open_sig.set(None);
                            *ctrl_cmd
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
                            bridge_cmd.close_overlay();
                            let _ = ack.send(());
                        }
                    }
                }
            }));

            view()
                .size_full()
                .child(when(
                    move || open_sig.get().is_some(),
                    move || {
                        open_sig
                            .get_untracked()
                            .map(overlay_display_content)
                            .unwrap_or_else(|| view().into_element())
                    },
                ))
                .child(when(
                    move || open_sig.get().is_none(),
                    || view().size_full().test_id("flow-a-closed"),
                ))
        } else {
            view().size_full().test_id("flow-a-closed")
        }
    }
}

#[test]
fn e2e_memory_flow_a_overlay_5k_annotate_ocr_copy_close() -> Result<(), Box<dyn std::error::Error>>
{
    let _guard = lock_flow();
    let mut sampler = PeakSampler::start("A_overlay_5k");

    let save_dir = std::env::temp_dir().join(format!("apus-e2e-flow-a-{}", std::process::id()));
    std::fs::create_dir_all(&save_dir)?;

    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, 2560.0, 1440.0),
        scale_factor: 2.0,
        is_primary: true,
    };
    let (services, clipboard) = mock_services(display, Vec::new());

    // 5K RGBA8 backdrop (5120 x 2880 x 4 = 56.25 MiB)
    let rgba_5k = deterministic_rgba(5120, 2880);
    let frame = CapturedFrame::from_rgba(display, PhysicalSize::new(5120, 2880), rgba_5k);
    let windows = Arc::new(WindowSnapshot::new(vec![WindowInfo {
        id: 1,
        owner_pid: 9999,
        owner_name: "Finder".to_string(),
        title: "Desktop".to_string(),
        bounds: LogicalRect::new(120.0, 80.0, 1200.0, 800.0),
        layer: 0,
        is_on_screen: true,
    }]));

    let (tx, rx) = mpsc::channel();
    {
        let mut slot = FLOW_A_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(FlowAConfig {
            save_dir: save_dir.clone(),
            display,
            services,
            frame: Some(frame),
            windows,
            rx,
        });
    }

    let mut cfg = EngineConfig::new(nsh_testing::windowed_root::<FlowAComp>());
    cfg.viewport =
        nsh_core::prelude::size(nsh_core::prelude::px(2560.0), nsh_core::prelude::px(1440.0));
    let mut app = nsh_testing::Headless::start(cfg)?;
    app.wait_for("id:flow-a-closed")?;

    send_a(&tx, &mut app, FlowACmd::Open);
    app.wait_for("id:overlay-canvas")?;
    sampler.sample();

    send_a(&tx, &mut app, FlowACmd::SelectRegion);
    sampler.sample();

    send_a(&tx, &mut app, FlowACmd::DrawBlur);
    std::thread::sleep(Duration::from_millis(80));
    app.settle();
    sampler.sample();

    send_a(&tx, &mut app, FlowACmd::DrawRect);
    sampler.sample();

    send_a(&tx, &mut app, FlowACmd::TriggerOcr);
    std::thread::sleep(Duration::from_millis(80));
    app.settle();
    sampler.sample();

    send_a(&tx, &mut app, FlowACmd::CopyAndSave);
    std::thread::sleep(Duration::from_millis(80));
    app.settle();
    sampler.sample();

    assert!(
        clipboard.image_copies.load(Ordering::Relaxed) >= 1,
        "expected clipboard image copy"
    );

    send_a(&tx, &mut app, FlowACmd::Close);
    app.wait_for("id:flow-a-closed")?;
    app.settle();

    let after_close = process_memory_snapshot();
    let _metrics = sampler.finish(after_close);

    let _ = std::fs::remove_dir_all(&save_dir);
    Ok(())
}

// ---------------------------------------------------------------------------
// Flow B: Smart Pin -> Create 2K Retina Pin -> Interact -> Close
// ---------------------------------------------------------------------------

enum FlowBCmd {
    OpenPin(Arc<[u8]>, mpsc::SyncSender<u64>),
    ClosePin(u64, mpsc::SyncSender<()>),
}

struct FlowBConfig {
    services: Arc<PlatformServices>,
    rx: mpsc::Receiver<FlowBCmd>,
}

static FLOW_B_CFG: OnceLock<Mutex<Option<FlowBConfig>>> = OnceLock::new();

struct FlowBComp;
impl Component for FlowBComp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let cfg = FLOW_B_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();

        let mut bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        if let Some(cfg) = cfg {
            bridge.services = Some(cfg.services);
            let bridge_cmd = bridge.clone();
            let rx = cfg.rx;
            drop(set_interval(Duration::from_millis(10), move || {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        FlowBCmd::OpenPin(rgba, ack) => {
                            let pin_state = PinState::new(LogicalSize::new(1280.0, 720.0));
                            let pin_id = bridge_cmd.open_pin_with_scale(
                                rgba,
                                PhysicalSize::new(2560, 1440),
                                LogicalPoint::new(120.0, 120.0),
                                pin_state,
                                2.0,
                            );
                            let _ = ack.send(pin_id);
                        }
                        FlowBCmd::ClosePin(pin_id, ack) => {
                            bridge_cmd.close_pin(pin_id);
                            let _ = ack.send(());
                        }
                    }
                }
            }));
        }
        let pins_sig = bridge.pins_signal();
        view().size_full().child(pin_host(bridge)).child(when(
            move || pins_sig.get().is_empty(),
            || view().size_full().test_id("flow-b-pins-empty"),
        ))
    }
}

#[test]
fn e2e_memory_flow_b_smart_pin_create_interact_close() -> Result<(), Box<dyn std::error::Error>> {
    let _guard = lock_flow();
    let mut sampler = PeakSampler::start("B_smart_pin_2k");

    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, 2560.0, 1440.0),
        scale_factor: 2.0,
        is_primary: true,
    };
    let (services, _clipboard) = mock_services(display, Vec::new());
    let (tx, rx) = mpsc::channel();
    {
        let mut slot = FLOW_B_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(FlowBConfig { services, rx });
    }

    let root = Root::new::<FlowBComp>(|| ()).capabilities(Capabilities::all());
    let mut app = nsh_testing::Headless::start(EngineConfig::new(root))?;
    app.wait_for("id:flow-b-pins-empty")?;

    // Create 2K Retina Smart Pin (2560x1440 RGBA8 = 14.06 MiB)
    let rgba: Arc<[u8]> = Arc::from(deterministic_rgba(2560, 1440));
    let (id_tx, id_rx) = mpsc::sync_channel(1);
    let _ = tx.send(FlowBCmd::OpenPin(rgba, id_tx));
    let mut pin_id = None;
    for _ in 0..50 {
        app.settle();
        if let Ok(id) = id_rx.try_recv() {
            pin_id = Some(id);
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let pin_id = pin_id.ok_or("timed out waiting for pin creation")?;

    app.settle();
    std::thread::sleep(Duration::from_millis(160));
    app.settle();
    sampler.sample();

    // Interact: zoom in/out/reset + toggle OCR
    let _ = app.press_key("mod+=");
    app.settle();
    let _ = app.press_key("mod+-");
    app.settle();
    let _ = app.press_key("mod+0");
    app.settle();
    let _ = app.press_key("o");
    std::thread::sleep(Duration::from_millis(60));
    app.settle();
    sampler.sample();

    // Close pin
    let (close_tx, close_rx) = mpsc::sync_channel(1);
    let _ = tx.send(FlowBCmd::ClosePin(pin_id, close_tx));
    for _ in 0..50 {
        app.settle();
        if close_rx.try_recv().is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    app.wait_for("id:flow-b-pins-empty")?;
    app.settle();

    let after_close = process_memory_snapshot();
    let _metrics = sampler.finish(after_close);
    Ok(())
}

// ---------------------------------------------------------------------------
// Flow C: Scroll Capture -> 30 Frames -> Stitch -> Review -> Close
// ---------------------------------------------------------------------------

enum FlowCCmd {
    StartScroll(
        DisplayInfo,
        LogicalRect,
        Option<RgbaImageData>,
        mpsc::SyncSender<()>,
    ),
    CloseScroll(mpsc::SyncSender<()>),
}

struct FlowCConfig {
    services: Arc<PlatformServices>,
    rx: mpsc::Receiver<FlowCCmd>,
}

static FLOW_C_CFG: OnceLock<Mutex<Option<FlowCConfig>>> = OnceLock::new();

struct FlowCComp;
impl Component for FlowCComp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let cfg = FLOW_C_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();

        let mut bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        if let Some(cfg) = cfg {
            bridge.services = Some(cfg.services);
            let bridge_cmd = bridge.clone();
            let rx = cfg.rx;
            drop(set_interval(Duration::from_millis(10), move || {
                while let Ok(cmd) = rx.try_recv() {
                    match cmd {
                        FlowCCmd::StartScroll(display, region, seed, ack) => {
                            bridge_cmd.start_scroll_with_seed(display, region, seed);
                            let _ = ack.send(());
                        }
                        FlowCCmd::CloseScroll(ack) => {
                            bridge_cmd.close_scroll();
                            let _ = ack.send(());
                        }
                    }
                }
            }));
        }
        let scroll_sig = bridge.scroll_session_signal();
        view().size_full().child(scroll_host(bridge)).child(when(
            move || scroll_sig.get().is_none(),
            || view().size_full().test_id("flow-c-scroll-closed"),
        ))
    }
}

#[test]
fn e2e_memory_flow_c_scroll_capture_30_frames_stitch_review_close()
-> Result<(), Box<dyn std::error::Error>> {
    let _guard = lock_flow();
    let mut sampler = PeakSampler::start("C_scroll_30f");

    let display = DisplayInfo {
        id: 1,
        bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
        scale_factor: 2.0,
        is_primary: true,
    };
    let frames = build_scroll_frames(800, 600, 30, 120);
    let seed = frames[0].clone();
    let stream_frames = frames.into_iter().skip(1).collect();

    let (services, _clipboard) = mock_services(display, stream_frames);
    let (tx, rx) = mpsc::channel();
    {
        let mut slot = FLOW_C_CFG
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(FlowCConfig { services, rx });
    }

    let root = Root::new::<FlowCComp>(|| ()).capabilities(Capabilities::all());
    let mut app = nsh_testing::Headless::start(EngineConfig::new(root))?;
    app.wait_for("id:flow-c-scroll-closed")?;

    let region = LogicalRect::new(100.0, 100.0, 400.0, 300.0);
    let (start_tx, start_rx) = mpsc::sync_channel(1);
    let _ = tx.send(FlowCCmd::StartScroll(display, region, Some(seed), start_tx));
    for _ in 0..50 {
        app.settle();
        if start_rx.try_recv().is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    // Poll while background stitcher ingests all 29 streamed frames (30 total)
    let deadline = Instant::now() + Duration::from_secs(6);
    while Instant::now() < deadline {
        app.settle();
        sampler.sample();
        if app.shows("id:scroll-hud-preview-image") && app.shows("id:scroll-hud-resolution") {
            break;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    sampler.sample();

    // Finish capture -> Review -> Close
    if app.shows("Done") {
        let _ = app.press("Done");
        app.settle();
        sampler.sample();
    }
    let (close_tx, close_rx) = mpsc::sync_channel(1);
    let _ = tx.send(FlowCCmd::CloseScroll(close_tx));
    for _ in 0..50 {
        app.settle();
        if close_rx.try_recv().is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    app.wait_for("id:flow-c-scroll-closed")?;
    app.settle();

    let after_close = process_memory_snapshot();
    let _metrics = sampler.finish(after_close);
    Ok(())
}

// ---------------------------------------------------------------------------
// Flow D: Recording -> Finalize -> NSH Preview (Decode, Scrub, GIF Prebake, Export) -> Close
// ---------------------------------------------------------------------------

static FLOW_D_MP4: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();

struct FlowDComp;
impl Component for FlowDComp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        let mp4_path = FLOW_D_MP4
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| PathBuf::from("/tmp/apus-e2e-missing.mp4"));

        let bridge = AppBridge::headless(AppSettings {
            language: LanguagePreference::English,
            ..AppSettings::default()
        });
        let display = DisplayInfo {
            id: 1,
            bounds: LogicalRect::new(0.0, 0.0, 1440.0, 900.0),
            scale_factor: 2.0,
            is_primary: true,
        };
        let region = LogicalRect::new(0.0, 0.0, 640.0, 360.0);
        let sid = bridge.start_recording(display, region);
        bridge.stop_recording();

        let completed: Signal<Option<CompletedRecording>> = signal(Some(CompletedRecording {
            session_id: sid,
            temp_path: mp4_path,
            format: RecordingFormat::Mp4,
            duration_secs: 6,
            scale_factor: 2.0,
            warning: None,
        }));
        let fin_err: Signal<Option<String>> = signal(None);
        let session_sig = bridge.recording_session_signal();

        nsh_core::prelude::effect(move || {
            if session_sig.get().is_none() {
                completed.set(None);
            }
        });

        view()
            .size_full()
            .child(when(
                move || session_sig.get().is_some_and(|s| !s.is_recording),
                move || {
                    let Some(s) = session_sig.get_untracked() else {
                        return view().into_element();
                    };
                    recording_preview_window(s.id, bridge.clone(), completed, fin_err)
                },
            ))
            .child(when(
                move || session_sig.get().is_none(),
                || view().size_full().test_id("flow-d-preview-closed"),
            ))
    }
}

#[test]
fn e2e_memory_flow_d_recording_preview_decode_scrub_prebake_export_close()
-> Result<(), Box<dyn std::error::Error>> {
    let _guard = lock_flow();
    let pid = std::process::id();
    let dir = std::env::temp_dir();
    let mp4_path = dir.join(format!("apus-e2e-flow-d-{pid}.mp4"));
    let gif_path = dir.join(format!("apus-e2e-flow-d-{pid}.gif"));

    // Generate synthetic 6.0s 1280x720 @ 15fps H.264 MP4 before baseline snapshot
    // so writer buffers do not skew the preview baseline.
    write_synthetic_mp4_fixture(&mp4_path, 1280, 720, 90, 15)?;
    reclaim_idle_memory();

    let mut sampler = PeakSampler::start("D_recording_preview_gif");
    {
        let mut slot = FLOW_D_MP4
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(mp4_path.clone());
    }

    let root = Root::new::<FlowDComp>(|| ()).capabilities(Capabilities::all());
    let mut app = nsh_testing::Headless::start(EngineConfig::new(root))?;
    app.wait_for("id:preview-format-gif")?;

    // Let background stream decoder populate preview frames
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(80));
        app.settle();
        sampler.sample();
    }

    // Scrub / playback controls
    app.press("id:preview-rate-btn")?;
    app.settle();
    app.press("id:preview-play-btn")?;
    app.settle();
    sampler.sample();

    // Switch to GIF -> triggers speculative GIF prebake after debounce
    app.press("id:preview-format-gif")?;
    app.wait_for("id:preview-gif-q-720p")?;
    for _ in 0..12 {
        std::thread::sleep(Duration::from_millis(180));
        app.settle();
        sampler.sample();
    }

    // Also run explicit 2-pass MP4-to-GIF export
    let cancel = AtomicBool::new(false);
    let gif_bytes = export_mp4_to_gif(
        &mp4_path,
        &gif_path,
        GifExportOptions {
            start_ms: 0,
            end_ms: 4_000,
            fps: 15,
            max_width: 1280,
            scale_factor: 2.0,
        },
        &cancel,
        |_| {},
    )?;
    assert!(gif_bytes > 0);
    sampler.sample();

    // Close preview via Discard button
    app.press("id:preview-discard-btn")?;
    app.wait_for("Discard this recording?")?;
    app.press("id:preview-discard-confirm-btn")?;
    app.wait_for("id:flow-d-preview-closed")?;
    app.settle();

    let after_close = process_memory_snapshot();
    let _metrics = sampler.finish(after_close);

    {
        let mut slot = FLOW_D_MP4
            .get_or_init(|| Mutex::new(None))
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = None;
    }
    let _ = std::fs::remove_file(&mp4_path);
    let _ = std::fs::remove_file(&gif_path);
    Ok(())
}
