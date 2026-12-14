//! Floating borderless Screen Recording HUD and region guide frame.
//!
//! Spawns a lightweight red-accent region guide border + floating control
//! capsule (live timer, format/audio indicators, Stop & Save, Cancel) while
//! recording via `captr_platform::ScreenRecorder` (hardware MP4 or GIF).
//! Both windows belong to Captr's PID and are automatically excluded from
//! `SCStream` output.

pub mod preview;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::{LogicalPoint, LogicalRect, PhysicalRect};
use captr_core::recording::{RecordingOptions, format_recording_duration};
use captr_core::settings::ResolvedLanguage;
use captr_platform::{
    ActiveRecording, InputActivityEvent, InputMonitorGuard, OverlayWindowMode, PlatformServices,
    RecordingRequest,
};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Context, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Window, WindowBackgroundAppearance, WindowBounds,
    WindowKind, WindowOptions, div, point, px, rgba, size, svg,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use self::preview::open_recording_preview;
use crate::i18n::strings;
use crate::settings::SharedSettings;
use crate::tokens::{SurfaceTheme, metrics};

const HUD_WIDTH: f64 = 356.0;
const HUD_HEIGHT: f64 = 42.0;

static ACTIVE_RECORDING_HUD: OnceLock<Mutex<Option<AnyWindowHandle>>> = OnceLock::new();

fn active_recording_slot() -> &'static Mutex<Option<AnyWindowHandle>> {
    ACTIVE_RECORDING_HUD.get_or_init(|| Mutex::new(None))
}

fn register_active_recording_hud(handle: AnyWindowHandle) {
    if let Ok(mut guard) = active_recording_slot().lock() {
        *guard = Some(handle);
    }
}

fn clear_active_recording_hud() {
    if let Ok(mut guard) = active_recording_slot().lock() {
        *guard = None;
    }
}

/// If a screen recording session is currently active, stops it and opens the
/// post-recording Preview modal, returning `true`.
///
/// Used to enforce single-session recording and provide a reliable global
/// stop shortcut (`⌘⇧R` or tray "Record Screen") even while another app holds
/// keyboard focus.
pub fn stop_active_recording(cx: &mut App) -> bool {
    let handle = active_recording_slot().lock().ok().and_then(|guard| *guard);
    let Some(handle) = handle else {
        return false;
    };
    let stopped = handle
        .update(cx, |root, window, cx| {
            if let Ok(hud) = root.downcast::<RecordingHudView>() {
                hud.update(cx, |view, cx| view.stop_and_save(window, cx));
                true
            } else {
                false
            }
        })
        .unwrap_or(false);
    if !stopped {
        clear_active_recording_hud();
    }
    stopped
}

struct RecordingGuideView;

impl Render for RecordingGuideView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .border_2()
            .border_color(rgba(0xEF4444FF))
            .rounded(px(2.0))
    }
}

struct ClickRipple {
    local_x: f32,
    local_y: f32,
    is_right: bool,
    created_at: Instant,
}

const RIPPLE_DURATION_MS: u128 = 420;
const KEYSTROKE_DURATION_MS: u128 = 1_800;
const KEYSTROKE_FADE_MS: f32 = 550.0;
const KEYSTROKE_PILL_MAX_ABS_W: f32 = 560.0;
const KEYSTROKE_PILL_REGION_RATIO: f32 = 0.80;
const KEYSTROKE_PILL_MIN_W: f32 = 120.0;
const KEYSTROKE_PILL_PAD_X: f32 = 14.0;
const KEYSTROKE_PILL_GAP: f32 = 8.0;
const MAX_KEYSTROKE_HISTORY: usize = 48;

/// Computes the maximum logical width of the keystroke HUD pill:
/// bounded by both 80% of the recording region width and a fixed absolute cap.
fn max_keystroke_pill_width(region_width: f32) -> f32 {
    let regional_cap = (region_width * KEYSTROKE_PILL_REGION_RATIO).max(0.0);
    if regional_cap <= KEYSTROKE_PILL_MIN_W {
        regional_cap.max(40.0)
    } else {
        regional_cap.min(KEYSTROKE_PILL_MAX_ABS_W)
    }
}

/// Conservative logical-pixel width estimate for one keystroke label at `text_sm` semibold.
fn estimate_keystroke_width(label: &str) -> f32 {
    let chars = label.chars().count() as f32;
    (chars * 9.0 + 4.0).max(12.0)
}

/// Trims the oldest keystrokes from `entries` so the remaining sequence fits
/// inside the pill's available inner width (never exceeding `MAX_KEYSTROKE_HISTORY`).
fn trim_keystrokes_to_width(entries: &mut Vec<(String, Instant)>, region_width: f32) {
    if entries.len() > MAX_KEYSTROKE_HISTORY {
        let drain = entries.len() - MAX_KEYSTROKE_HISTORY;
        entries.drain(..drain);
    }
    let available = (max_keystroke_pill_width(region_width) - KEYSTROKE_PILL_PAD_X * 2.0).max(24.0);
    let mut used = 0.0_f32;
    let mut keep_from = entries.len();
    for (idx, (label, _)) in entries.iter().enumerate().rev() {
        let item_w = estimate_keystroke_width(label);
        let gap = if keep_from < entries.len() {
            KEYSTROKE_PILL_GAP
        } else {
            0.0
        };
        if keep_from < entries.len() && used + gap + item_w > available {
            break;
        }
        used += gap + item_w;
        keep_from = idx;
    }
    if keep_from > 0 {
        entries.drain(..keep_from);
    }
}

/// Smoothly maps a keystroke's elapsed time to a `[0.0, 1.0]` opacity factor.
fn keystroke_opacity(elapsed_ms: f32, reduced_motion: bool) -> f32 {
    let total = KEYSTROKE_DURATION_MS as f32;
    if elapsed_ms >= total {
        return 0.0;
    }
    if reduced_motion {
        return 1.0;
    }
    let fade_start = total - KEYSTROKE_FADE_MS;
    if elapsed_ms <= fade_start {
        return 1.0;
    }
    let t = ((elapsed_ms - fade_start) / KEYSTROKE_FADE_MS).clamp(0.0, 1.0);
    // Smooth quadratic ease-out fade to 0.
    let inv = 1.0 - t;
    inv * inv
}

/// Click-through transparent overlay aligned to the recording region that
/// renders animated click highlight ripples and a floating Keystroke HUD pill.
/// Intentionally **included** in `SCStream` capture via
/// [`OverlayWindowMode::RecordingEffects`].
struct RecordingEffectsView {
    region_origin: LogicalPoint,
    region_size: (f32, f32),
    ripples: Vec<ClickRipple>,
    keystrokes: Vec<(String, Instant)>,
    animating: bool,
    _monitor: Option<Box<dyn InputMonitorGuard>>,
}

impl RecordingEffectsView {
    fn new(
        region_bounds: LogicalRect,
        capture_clicks: bool,
        capture_keys: bool,
        services: &PlatformServices,
        cx: &mut Context<Self>,
    ) -> Self {
        let (tx, rx) = async_channel::unbounded::<InputActivityEvent>();
        let monitor = services
            .input_monitor
            .start(
                capture_clicks,
                capture_keys,
                Arc::new(move |ev| {
                    let _ = tx.try_send(ev);
                }),
            )
            .ok();

        cx.spawn(async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                let alive = this
                    .update(cx, |view, cx| {
                        let now = Instant::now();
                        match ev {
                            InputActivityEvent::MouseDown {
                                global_x,
                                global_y,
                                is_right,
                            } => {
                                let lx = (global_x - view.region_origin.x) as f32;
                                let ly = (global_y - view.region_origin.y) as f32;
                                if lx >= 0.0
                                    && ly >= 0.0
                                    && lx <= view.region_size.0
                                    && ly <= view.region_size.1
                                {
                                    view.ripples.push(ClickRipple {
                                        local_x: lx,
                                        local_y: ly,
                                        is_right,
                                        created_at: now,
                                    });
                                }
                            }
                            InputActivityEvent::KeyDown { label } => {
                                view.keystrokes.push((label, now));
                                trim_keystrokes_to_width(&mut view.keystrokes, view.region_size.0);
                            }
                        }
                        view.ensure_animation_loop(cx);
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        Self {
            region_origin: LogicalPoint::new(region_bounds.x, region_bounds.y),
            region_size: (region_bounds.width as f32, region_bounds.height as f32),
            ripples: Vec::new(),
            keystrokes: Vec::new(),
            animating: false,
            _monitor: monitor,
        }
    }

    fn ensure_animation_loop(&mut self, cx: &mut Context<Self>) {
        if self.animating {
            return;
        }
        self.animating = true;
        let tick_ms = if crate::tokens::reduced_motion_enabled() {
            150
        } else {
            16
        };
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(tick_ms))
                    .await;
                let keep_going = this
                    .update(cx, |view, cx| {
                        let now = Instant::now();
                        view.ripples.retain(|r| {
                            now.duration_since(r.created_at).as_millis() < RIPPLE_DURATION_MS
                        });
                        view.keystrokes.retain(|(_, t)| {
                            now.duration_since(*t).as_millis() < KEYSTROKE_DURATION_MS
                        });
                        cx.notify();
                        let active = !view.ripples.is_empty() || !view.keystrokes.is_empty();
                        if !active {
                            view.animating = false;
                        }
                        active
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();
    }
}

impl Render for RecordingEffectsView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let now = Instant::now();
        let reduced_motion = crate::tokens::reduced_motion_enabled();
        let mut root = div().relative().size_full().overflow_hidden();

        for ripple in &self.ripples {
            let elapsed = now.duration_since(ripple.created_at).as_millis() as f32;
            let t = (elapsed / RIPPLE_DURATION_MS as f32).clamp(0.0, 1.0);
            let (radius, alpha, fill_alpha) = if reduced_motion {
                (24.0, 210u32, 48u32)
            } else {
                let eased = 1.0 - (1.0 - t).powi(3);
                (
                    10.0 + eased * 32.0,
                    ((1.0 - t) * 235.0) as u32,
                    ((1.0 - t) * 70.0) as u32,
                )
            };
            let rgb_base: u32 = if ripple.is_right { 0xF43F5E } else { 0x38BDF8 };
            let ring_color = (rgb_base << 8) | alpha;
            let fill_color = (rgb_base << 8) | fill_alpha;
            let diameter = radius * 2.0;
            root = root.child(
                div()
                    .absolute()
                    .left(px(ripple.local_x - radius))
                    .top(px(ripple.local_y - radius))
                    .w(px(diameter))
                    .h(px(diameter))
                    .rounded(px(radius))
                    .border_2()
                    .border_color(rgba(ring_color))
                    .bg(rgba(fill_color)),
            );
        }

        if !self.keystrokes.is_empty() {
            let max_pill_w = max_keystroke_pill_width(self.region_size.0);
            let available_w = (max_pill_w - KEYSTROKE_PILL_PAD_X * 2.0).max(24.0);

            // Fade the entire frosted pill smoothly with the newest keystroke so
            // it never pops out abruptly when the last key expires.
            let newest_alpha = self
                .keystrokes
                .last()
                .map_or(0.0, |(_, ts)| {
                    let elapsed = now.duration_since(*ts).as_millis() as f32;
                    keystroke_opacity(elapsed, reduced_motion)
                })
                .clamp(0.0, 1.0);

            let bg_alpha = (newest_alpha * 0xE8 as f32).round() as u32;
            let border_alpha = (newest_alpha * 0x2E as f32).round() as u32;
            let pill_bg = 0x18181B00 | bg_alpha;
            let pill_border = 0xFFFFFF00 | border_alpha;

            // Compute total estimated width to apply a gentle left-edge fade when
            // rapid typing fills the pill close to its width budget.
            let total_est_w: f32 = self
                .keystrokes
                .iter()
                .enumerate()
                .map(|(i, (label, _))| {
                    estimate_keystroke_width(label) + if i > 0 { KEYSTROKE_PILL_GAP } else { 0.0 }
                })
                .sum();
            let near_capacity = self.keystrokes.len() >= 5 && total_est_w > available_w * 0.72;

            let mut pill = div()
                .max_w(px(max_pill_w))
                .overflow_hidden()
                .px(px(KEYSTROKE_PILL_PAD_X))
                .py(px(7.0))
                .rounded(px(10.0))
                .bg(rgba(pill_bg))
                .border_1()
                .border_color(rgba(pill_border))
                .flex()
                .items_center()
                .justify_end()
                .gap(px(KEYSTROKE_PILL_GAP));

            for (idx, (label, ts)) in self.keystrokes.iter().enumerate() {
                let elapsed = now.duration_since(*ts).as_millis() as f32;
                let time_alpha = keystroke_opacity(elapsed, reduced_motion);
                let edge_factor = if near_capacity {
                    match idx {
                        0 => 0.42,
                        1 => 0.72,
                        _ => 1.0,
                    }
                } else {
                    1.0
                };
                let ink_alpha = ((time_alpha * edge_factor).clamp(0.0, 1.0) * 255.0).round() as u32;
                let ink = 0xFAFAFA00 | ink_alpha;
                pill = pill.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_sm()
                        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
                        .text_color(rgba(ink))
                        .child(label.clone()),
                );
            }

            root = root.child(
                div()
                    .absolute()
                    .bottom(px(22.0))
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(pill),
            );
        }

        root
    }
}

/// Floating borderless Screen Recording control HUD.
pub struct RecordingHudView {
    active_recording: Arc<Mutex<Option<Box<dyn ActiveRecording>>>>,
    options: RecordingOptions,
    scale_factor: f64,
    services: PlatformServices,
    settings: SharedSettings,
    started_at: Instant,
    elapsed_secs: u64,
    finalizing: bool,
    error_message: Option<String>,
    lang: ResolvedLanguage,
    surface_theme: SurfaceTheme,
    focus_handle: FocusHandle,
    guide_window: Option<AnyWindowHandle>,
    effects_window: Option<AnyWindowHandle>,
    active: Arc<AtomicBool>,
    startup_done: Arc<AtomicBool>,
}

impl Drop for RecordingHudView {
    fn drop(&mut self) {
        clear_active_recording_hud();
        self.active.store(false, Ordering::SeqCst);
        if let Ok(mut guard) = self.active_recording.lock()
            && let Some(rec) = guard.take()
        {
            rec.cancel();
        }
    }
}

impl RecordingHudView {
    #[allow(clippy::too_many_arguments)]
    fn new(
        display_id: u32,
        phys_rect: PhysicalRect,
        scale_factor: f64,
        options: RecordingOptions,
        output_path: PathBuf,
        services: PlatformServices,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        guide_window: Option<AnyWindowHandle>,
        effects_window: Option<AnyWindowHandle>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let surface_theme = SurfaceTheme::resolve(settings.get().theme);
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_close.update(cx, |hud, cx| {
                hud.active.store(false, Ordering::SeqCst);
                clear_active_recording_hud();
                if let Some(guide) = hud.guide_window.take() {
                    let _ = guide.update(cx, |_, win, _| win.remove_window());
                }
                if let Some(effects) = hud.effects_window.take() {
                    let _ = effects.update(cx, |_, win, _| win.remove_window());
                }
            });
            true
        });

        let active_recording = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(true));
        let startup_done = Arc::new(AtomicBool::new(false));

        let view = Self {
            active_recording: Arc::clone(&active_recording),
            options,
            scale_factor,
            services: services.clone(),
            settings,
            started_at: Instant::now(),
            elapsed_secs: 0,
            finalizing: false,
            error_message: None,
            lang,
            surface_theme,
            focus_handle,
            guide_window,
            effects_window,
            active: Arc::clone(&active),
            startup_done: Arc::clone(&startup_done),
        };

        // Start native recording off the main thread right after HUD + guide exist
        // so `excluding_windows` reliably excludes both Captr windows.
        let recorder = Arc::clone(&services.recorder);
        let rec_slot = Arc::clone(&active_recording);
        let active_bg = Arc::clone(&active);
        let startup_done_bg = Arc::clone(&startup_done);
        let request = RecordingRequest {
            display_id,
            phys_rect,
            scale_factor,
            options,
            output_path,
            exclude_pid: Some(std::process::id() as i32),
        };
        cx.spawn(async move |weak, cx| {
            let started = cx
                .background_executor()
                .spawn(async move { recorder.start_recording(request) })
                .await;
            match started {
                Ok(handle) => {
                    if active_bg.load(Ordering::Relaxed) {
                        if let Ok(mut guard) = rec_slot.lock() {
                            *guard = Some(handle);
                        }
                    } else {
                        handle.cancel();
                    }
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to start screen recording");
                    let msg = err.to_string();
                    let _ = weak.update(cx, |hud, cx| {
                        hud.error_message = Some(msg);
                        cx.notify();
                    });
                }
            }
            startup_done_bg.store(true, Ordering::Release);
        })
        .detach();

        // 1-second UI duration ticker (0% wasted redraws between seconds).
        let active_timer = Arc::clone(&active);
        cx.spawn(async move |weak, cx| {
            while active_timer.load(Ordering::Relaxed) {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let keep_going = weak
                    .update(cx, |hud, cx| {
                        if !hud.active.load(Ordering::Relaxed) || hud.finalizing {
                            return false;
                        }
                        hud.elapsed_secs = hud.started_at.elapsed().as_secs();
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            }
        })
        .detach();

        view
    }

    fn close_guide_and_hud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.active.store(false, Ordering::SeqCst);
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        if let Some(effects) = self.effects_window.take() {
            let _ = effects.update(cx, |_, win, _| win.remove_window());
        }
        window.remove_window();
    }

    fn stop_and_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finalizing {
            return;
        }
        self.finalizing = true;
        if let Some(guide) = self.guide_window.take() {
            let _ = guide.update(cx, |_, win, _| win.remove_window());
        }
        if let Some(effects) = self.effects_window.take() {
            let _ = effects.update(cx, |_, win, _| win.remove_window());
        }
        cx.notify();

        let rec_slot = Arc::clone(&self.active_recording);
        let startup_done = Arc::clone(&self.startup_done);
        let active_flag = Arc::clone(&self.active);
        let hud_window = Window::window_handle(window);
        let format = self.options.format;
        let scale_factor = self.scale_factor;
        let duration_secs = self.started_at.elapsed().as_secs().max(1);
        let services = self.services.clone();
        let settings = self.settings.clone();
        let lang = self.lang;
        cx.spawn(async move |weak, cx| {
            // Wait briefly if the user pressed Stop while `start_recording`
            // was still completing async ScreenCaptureKit setup.
            let wait_start = Instant::now();
            while !startup_done.load(Ordering::Acquire)
                && wait_start.elapsed() < Duration::from_secs(3)
            {
                cx.background_executor()
                    .timer(Duration::from_millis(40))
                    .await;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    active_flag.store(false, Ordering::SeqCst);
                    let handle = rec_slot.lock().ok().and_then(|mut g| g.take());
                    match handle {
                        Some(rec) => rec.stop(),
                        None => Ok(PathBuf::new()),
                    }
                })
                .await;
            match result {
                Ok(path) if !path.as_os_str().is_empty() => {
                    clear_active_recording_hud();
                    let _ = hud_window.update(cx, |_, win, _| win.remove_window());
                    tracing::info!(path = %path.display(), "screen recording finalized, opening preview");
                    open_recording_preview(
                        path,
                        format,
                        duration_secs,
                        scale_factor,
                        services,
                        settings,
                        lang,
                        cx,
                    );
                }
                Ok(_) => {
                    clear_active_recording_hud();
                    let _ = hud_window.update(cx, |_, win, _| win.remove_window());
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to finalize screen recording");
                    let msg = err.to_string();
                    let _ = weak.update(cx, |hud, cx| {
                        hud.finalizing = false;
                        hud.error_message = Some(msg);
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn cancel_and_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rec_slot = Arc::clone(&self.active_recording);
        self.close_guide_and_hud(window, cx);
        cx.background_executor()
            .spawn(async move {
                if let Ok(mut guard) = rec_slot.lock()
                    && let Some(rec) = guard.take()
                {
                    rec.cancel();
                }
            })
            .detach();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let cmd = event.keystroke.modifiers.platform;
        match event.keystroke.key.as_str() {
            "escape" => self.cancel_and_close(window, cx),
            "enter" => self.stop_and_save(window, cx),
            "s" if cmd => self.stop_and_save(window, cx),
            _ => {}
        }
    }
}

impl Focusable for RecordingHudView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RecordingHudView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = strings(self.lang);
        let theme = self.surface_theme;
        let audio = self.options.effective_audio();

        let has_err = self.error_message.is_some();
        let err_tooltip = self.error_message.clone();
        let status_label = if self.finalizing {
            t.rec_saving.to_string()
        } else if let Some(err) = &self.error_message {
            format!("{}: {err}", t.rec_error_prefix)
        } else {
            format!(
                "{} · {} · {}fps",
                format_recording_duration(self.elapsed_secs),
                self.options.format.label(),
                self.options.fps
            )
        };

        let mut status_el = div()
            .id("rec-hud-status")
            .font_family("Menlo")
            .text_xs()
            .text_color(if has_err {
                rgba(0xF87171FF)
            } else {
                rgba(theme.ink_primary)
            })
            .whitespace_nowrap()
            .overflow_hidden()
            .child(status_label);
        if let Some(tip) = err_tooltip {
            status_el =
                status_el.tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx));
        }

        let mut left = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .min_w_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(8.0))
                    .h(px(8.0))
                    .rounded_full()
                    .bg(rgba(0xEF4444FF)),
            )
            .child(status_el);

        if audio.capture_system_audio {
            left = left.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgba(theme.hover_bg))
                    .text_size(px(10.0))
                    .text_color(rgba(theme.ink_muted))
                    .child("SYS"),
            );
        }
        if audio.capture_microphone {
            left = left.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded(px(4.0))
                    .bg(rgba(theme.hover_bg))
                    .text_size(px(10.0))
                    .text_color(rgba(theme.ink_muted))
                    .child("MIC"),
            );
        }

        div()
            .id("captr-recording-hud")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(10.0))
            .gap(px(8.0))
            .rounded(px(metrics::CAPSULE_OUTER_RADIUS))
            .overflow_hidden()
            .bg(rgba(theme.bg))
            .border_1()
            .border_color(rgba(theme.hairline))
            .child(left)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("rec-cancel")
                            .w(px(metrics::CAPSULE_BTN_SIZE))
                            .h(px(metrics::CAPSULE_BTN_SIZE))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                            .hover(move |s| s.bg(rgba(theme.hover_bg)))
                            .active(move |s| s.bg(rgba(theme.press_bg)))
                            .tooltip(move |window, cx| Tooltip::new(t.rec_cancel).build(window, cx))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_and_close(window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/x.svg")
                                    .size(px(14.0))
                                    .text_color(rgba(theme.ink_primary)),
                            ),
                    )
                    .child(
                        div()
                            .id("rec-stop")
                            .h(px(metrics::CAPSULE_BTN_SIZE))
                            .px(px(10.0))
                            .rounded(px(metrics::CAPSULE_INNER_RADIUS))
                            .bg(rgba(0xDC2626FF))
                            .hover(|s| s.bg(rgba(0xEF4444FF)))
                            .active(|s| s.bg(rgba(0xB91C1CFF)))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_xs()
                            .text_color(rgba(0xFFFFFFFF))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.stop_and_save(window, cx);
                            }))
                            .child(
                                div()
                                    .w(px(7.0))
                                    .h(px(7.0))
                                    .rounded(px(1.5))
                                    .bg(rgba(0xFFFFFFFF)),
                            )
                            .child(t.rec_stop),
                    ),
            )
    }
}

/// Computes the global top-left rectangle for the floating Recording HUD
/// positioned cleanly beneath (or above) the recorded selection.
#[must_use]
pub fn compute_recording_hud_bounds(
    display_bounds: LogicalRect,
    sel_rect: LogicalRect,
) -> LogicalRect {
    let local_x = (sel_rect.x + sel_rect.width * 0.5 - HUD_WIDTH * 0.5)
        .clamp(8.0, (display_bounds.width - HUD_WIDTH - 8.0).max(8.0));
    let below_y = sel_rect.max_y() + 10.0;
    let local_y = if below_y + HUD_HEIGHT + 8.0 <= display_bounds.height {
        below_y
    } else if sel_rect.y - HUD_HEIGHT - 10.0 >= 8.0 {
        sel_rect.y - HUD_HEIGHT - 10.0
    } else {
        (display_bounds.height - HUD_HEIGHT - 16.0).max(8.0)
    };
    LogicalRect::new(
        display_bounds.x + local_x,
        display_bounds.y + local_y,
        HUD_WIDTH,
        HUD_HEIGHT,
    )
}

/// Spawns the recording region guide border + floating Recording HUD and starts
/// hardware-accelerated MP4 or GIF recording.
#[allow(clippy::too_many_arguments)]
pub fn spawn_recording_hud(
    display_id: u32,
    phys_rect: PhysicalRect,
    scale_factor: f64,
    global_origin: LogicalPoint,
    hud_bounds: LogicalRect,
    options: RecordingOptions,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let scale = scale_factor.max(1.0);
    let guide_bounds = LogicalRect::new(
        global_origin.x - 2.0,
        global_origin.y - 2.0,
        f64::from(phys_rect.width) / scale + 4.0,
        f64::from(phys_rect.height) / scale + 4.0,
    );
    let guide_opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(0.0), px(0.0)),
            size(
                px(guide_bounds.width as f32),
                px(guide_bounds.height as f32),
            ),
        ))),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..WindowOptions::default()
    };
    let overlay_ext = Arc::clone(&services.overlay);
    let mut guide_raw: Option<RawWindowHandle> = None;
    let guide_window: Option<AnyWindowHandle> = cx
        .open_window(guide_opts, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                guide_raw = Some(handle.as_raw());
            }
            cx.new(|_| RecordingGuideView)
        })
        .ok()
        .map(Into::into);
    if let Some(raw) = guide_raw {
        let _ = overlay_ext.configure_window(
            raw,
            OverlayWindowMode::ScrollGuide {
                bounds: guide_bounds,
            },
        );
    }

    let effects_window: Option<AnyWindowHandle> =
        if options.show_click_highlight || options.show_keystrokes {
            let region_bounds = LogicalRect::new(
                global_origin.x,
                global_origin.y,
                f64::from(phys_rect.width) / scale,
                f64::from(phys_rect.height) / scale,
            );
            let effects_opts = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(
                        px(region_bounds.width as f32),
                        px(region_bounds.height as f32),
                    ),
                ))),
                titlebar: None,
                focus: false,
                show: false,
                kind: WindowKind::PopUp,
                is_movable: false,
                is_resizable: false,
                is_minimizable: false,
                window_background: WindowBackgroundAppearance::Transparent,
                ..WindowOptions::default()
            };
            let mut effects_raw: Option<RawWindowHandle> = None;
            let svc_ref = services.clone();
            let win: Option<AnyWindowHandle> = cx
                .open_window(effects_opts, |window, cx| {
                    if let Ok(handle) = HasWindowHandle::window_handle(window) {
                        effects_raw = Some(handle.as_raw());
                    }
                    cx.new(|cx| {
                        RecordingEffectsView::new(
                            region_bounds,
                            options.show_click_highlight,
                            options.show_keystrokes,
                            &svc_ref,
                            cx,
                        )
                    })
                })
                .ok()
                .map(Into::into);
            if let Some(raw) = effects_raw {
                let _ = overlay_ext.configure_window(
                    raw,
                    OverlayWindowMode::RecordingEffects {
                        bounds: region_bounds,
                    },
                );
            }
            win
        } else {
            None
        };

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // Always capture to a temporary hardware-encoded `.mp4`; when the user
    // chose GIF (or switches to GIF in Preview), the preview window plays the
    // MP4 natively at 60fps via `AVPlayerLayer` and pre-transcodes GIF off-thread.
    let output_path = std::env::temp_dir().join(format!("captr-recording-{ts}.mp4"));

    let hud_opts = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(gpui_kit::Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(hud_bounds.width as f32), px(hud_bounds.height as f32)),
        ))),
        titlebar: None,
        focus: true,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..WindowOptions::default()
    };
    let mut hud_raw: Option<RawWindowHandle> = None;
    if let Ok(hud_handle) = cx.open_window(hud_opts, |window, cx| {
        if let Ok(handle) = HasWindowHandle::window_handle(window) {
            hud_raw = Some(handle.as_raw());
        }
        cx.new(|cx| {
            RecordingHudView::new(
                display_id,
                phys_rect,
                scale_factor,
                options,
                output_path,
                services,
                settings,
                lang,
                guide_window,
                effects_window,
                window,
                cx,
            )
        })
    }) {
        register_active_recording_hud(hud_handle.into());
    }
    if let Some(raw) = hud_raw {
        let _ = overlay_ext.configure_window(
            raw,
            OverlayWindowMode::SmartPin {
                bounds: Some(hud_bounds),
                opacity: 1.0,
                make_key: true,
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keystroke_pill_width_respects_region_ratio_and_absolute_cap() {
        assert!((max_keystroke_pill_width(1440.0) - KEYSTROKE_PILL_MAX_ABS_W).abs() < f32::EPSILON);
        assert!((max_keystroke_pill_width(500.0) - 400.0).abs() < f32::EPSILON);
        assert!((max_keystroke_pill_width(100.0) - 80.0).abs() < f32::EPSILON);
    }

    #[test]
    fn trim_keystrokes_keeps_more_than_three_and_fits_width_budget() {
        let now = Instant::now();
        let mut keys: Vec<(String, Instant)> = (0..30).map(|i| (format!("K{i}"), now)).collect();
        trim_keystrokes_to_width(&mut keys, 1280.0);
        // Should retain significantly more than the old 3-key limit on a wide region.
        assert!(keys.len() > 8);
        assert_eq!(keys.last().map(|(s, _)| s.as_str()), Some("K29"));

        // Narrower region trims to fewer keys while keeping the newest key.
        let mut narrow_keys: Vec<(String, Instant)> =
            (0..20).map(|i| (format!("⌘{i}"), now)).collect();
        trim_keystrokes_to_width(&mut narrow_keys, 240.0);
        assert!(narrow_keys.len() < keys.len());
        assert_eq!(narrow_keys.last().map(|(s, _)| s.as_str()), Some("⌘19"));
    }

    #[test]
    fn keystroke_opacity_fades_smoothly_to_zero() {
        assert!((keystroke_opacity(0.0, false) - 1.0).abs() < f32::EPSILON);
        assert!((keystroke_opacity(1_200.0, false) - 1.0).abs() < f32::EPSILON);
        let mid = keystroke_opacity(1_525.0, false);
        assert!(mid > 0.0 && mid < 1.0);
        assert!((keystroke_opacity(1_800.0, false) - 0.0).abs() < f32::EPSILON);
        assert!((keystroke_opacity(1_525.0, true) - 1.0).abs() < f32::EPSILON);
    }
}
