//! Post-recording Preview modal window (`RecordingPreviewView`).
//!
//! Plays back every recorded clip natively at 60fps via `AVPlayerLayer`
//! (with full audio for MP4 and zero GPUI Metal Atlas uploads), lets the user
//! switch freely between **MP4** and **GIF** export formats, and runs a
//! background 2-Pass Oklab/Wu `PrebakedGifState` pipeline so Save (`⌘S`) and
//! Copy (`⌘C`) in GIF mode finish in 0ms once pre-transcoding completes.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use captr_core::coords::LogicalRect;
use captr_core::recording::{
    DEFAULT_GIF_MAX_WIDTH, RecordingFormat, TrimRange, default_recording_filename,
    format_recording_duration, format_trim_time_ms,
};
use captr_core::settings::{ResolvedLanguage, ThemePreference};
use captr_platform::{
    GifExportOptions, NativeVideoPlayer, PlatformServices, attach_native_video_player,
    export_mp4_to_gif, open_file_in_default_app, trim_recording,
};
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Colorize, Disableable, Icon, Selectable, Sizable};
use gpui_kit::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, BoxShadow, Context, CursorStyle,
    FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Render, Styled,
    Subscription, TitlebarOptions, Window, WindowBounds, WindowOptions, canvas as gpui_canvas, div,
    point, px, size,
};
use raw_window_handle::HasWindowHandle;

use crate::i18n::strings;
use crate::settings::{SharedSettings, apply_theme_preference};

const PREVIEW_W: f32 = 660.0;
const PREVIEW_H: f32 = 500.0;
/// Cooldown after a trim-loop `AVPlayer::seekToTime` so 33ms polling never
/// interrupts an in-flight zero-tolerance async seek on 4K/HEVC clips.
const LOOP_SEEK_COOLDOWN: Duration = Duration::from_millis(150);
/// Initial grace delay after opening Preview before starting speculative GIF
/// prebake so quick Esc/Discard never allocates `AVAssetReader` IOSurfaces.
const PREBAKE_INITIAL_DELAY: Duration = Duration::from_secs(2);
/// Debounce delay after releasing a Trim handle before restarting GIF prebake.
const PREBAKE_DEBOUNCE: Duration = Duration::from_millis(300);
/// Maximum trim duration eligible for speculative background GIF prebaking.
/// Longer clips stay idle until the user explicitly triggers Save or Copy.
const PREBAKE_MAX_DURATION_MS: u64 = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrimDragTarget {
    Start,
    End,
    Scrub,
}

enum PrebakedGifState {
    Idle,
    Running {
        seq: u64,
        range: TrimRange,
        cancel: Arc<AtomicBool>,
        progress: f32,
    },
    Ready {
        range: TrimRange,
        path: PathBuf,
        file_size_bytes: u64,
    },
    Failed,
}

enum PendingGifAction {
    Save {
        dest: PathBuf,
        window: AnyWindowHandle,
    },
    Copy {
        window: AnyWindowHandle,
    },
}

/// Interactive post-recording preview & export decision window.
pub struct RecordingPreviewView {
    /// Always a hardware-encoded temporary `.mp4` file.
    temp_path: PathBuf,
    /// Selected export format (`MP4` or `GIF`, switchable live in the header).
    format: RecordingFormat,
    scale_factor: f64,
    duration_secs: u64,
    total_ms: u64,
    trim: TrimRange,
    drag_target: Option<TrimDragTarget>,
    drag_initial_trim: Option<TrimRange>,
    exporting: bool,
    mp4_size_bytes: u64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    focus_handle: FocusHandle,
    scrubber_focus_handle: FocusHandle,
    hovered_trim_handle: bool,
    native_player: Option<Rc<Box<dyn NativeVideoPlayer>>>,
    native_pos_ms: u64,
    playing: bool,
    alive: Arc<AtomicBool>,
    track_bounds: Rc<Cell<Bounds<Pixels>>>,
    /// Set to `true` once the temp MP4 itself is saved/copied so `Drop` keeps it.
    keep_temp_file: bool,
    /// Set to `true` once a prebaked GIF is saved/copied so `Drop` keeps it.
    keep_prebaked_gif: bool,
    prebaked_gif: PrebakedGifState,
    prebake_seq: u64,
    pending_gif_action: Option<PendingGifAction>,
    status_note: Option<String>,
    _appearance_sub: Subscription,
}

impl Drop for RecordingPreviewView {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
        self.cancel_and_cleanup_prebaked_gif();
        if !self.keep_temp_file {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

impl RecordingPreviewView {
    /// Creates a new post-recording preview & trim view.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        temp_path: PathBuf,
        format: RecordingFormat,
        duration_secs: u64,
        scale_factor: f64,
        services: PlatformServices,
        settings: SharedSettings,
        lang: ResolvedLanguage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let scrubber_focus_handle = cx.focus_handle().tab_stop(true);
        focus_handle.focus(window, cx);
        let weak_close = cx.weak_entity();
        window.on_window_should_close(cx, move |_, cx| {
            let _ = weak_close.update(cx, |preview, _| preview.teardown_resources());
            true
        });
        let weak_appearance = cx.weak_entity();
        let settings_for_appearance = settings.clone();
        let appearance_sub = window.observe_window_appearance(move |win, cx| {
            if settings_for_appearance.get().theme == ThemePreference::System {
                apply_theme_preference(ThemePreference::System, Some(win), cx);
                let _ = weak_appearance.update(cx, |_, cx| cx.notify());
            }
        });

        let mp4_size_bytes = std::fs::metadata(&temp_path).map_or(0, |m| m.len());
        let alive = Arc::new(AtomicBool::new(true));

        let native_player = HasWindowHandle::window_handle(window).ok().and_then(|h| {
            let initial = LogicalRect::new(14.0, 52.0, f64::from(PREVIEW_W) - 28.0, 320.0);
            match attach_native_video_player(h.as_raw(), &temp_path, initial) {
                Ok(player) => Some(Rc::new(player)),
                Err(err) => {
                    tracing::warn!(error = %err, "failed to attach native AVPlayerLayer");
                    None
                }
            }
        });

        let fallback_ms = (duration_secs.max(1) * 1_000).max(200);
        let total_ms = native_player.as_ref().map_or(fallback_ms, |p| {
            let d = p.duration_ms();
            // The platform floors unreadable durations at 200ms; treat that as unknown.
            if d > 200 { d } else { fallback_ms }
        });
        let effective_duration_secs = (total_ms / 1_000).max(1);
        let trim = TrimRange::full(total_ms);

        let mut view = Self {
            temp_path,
            format,
            scale_factor: scale_factor.max(1.0),
            duration_secs: effective_duration_secs,
            total_ms,
            trim,
            drag_target: None,
            drag_initial_trim: None,
            exporting: false,
            mp4_size_bytes,
            services,
            settings,
            lang,
            focus_handle,
            scrubber_focus_handle,
            hovered_trim_handle: false,
            native_player,
            native_pos_ms: 0,
            playing: true,
            alive: Arc::clone(&alive),
            track_bounds: Rc::new(Cell::new(Bounds::default())),
            keep_temp_file: false,
            keep_prebaked_gif: false,
            prebaked_gif: PrebakedGifState::Idle,
            prebake_seq: 0,
            pending_gif_action: None,
            status_note: None,
            _appearance_sub: appearance_sub,
        };

        // 30Hz lightweight UI sync loop: updates scrubber playhead and loops
        // seamlessly within `[trim.start_ms, trim.end_ms]`.
        if view.native_player.is_some() {
            let alive_sync = Arc::clone(&alive);
            cx.spawn(async move |weak, cx| {
                let mut last_loop_seek: Option<Instant> = None;
                while alive_sync.load(Ordering::Relaxed) {
                    cx.background_executor()
                        .timer(Duration::from_millis(33))
                        .await;
                    if !alive_sync.load(Ordering::Relaxed) {
                        break;
                    }
                    let ok = weak
                        .update(cx, |p, cx| {
                            let Some(player) = p.native_player.as_ref() else {
                                return;
                            };
                            // While paused or scrubbing, the user's seek target owns the
                            // playhead; async AVPlayer seeks must not clobber it.
                            if !p.playing || p.drag_target.is_some() {
                                return;
                            }
                            let mut pos = player.current_time_ms();
                            {
                                let end_bound = p.trim.end_ms.saturating_sub(25);
                                let cooling_down = last_loop_seek
                                    .is_some_and(|t| t.elapsed() < LOOP_SEEK_COOLDOWN);
                                if pos >= end_bound || pos + 60 < p.trim.start_ms {
                                    if !cooling_down {
                                        player.seek_ms(p.trim.start_ms);
                                        player.play();
                                        last_loop_seek = Some(Instant::now());
                                    }
                                    pos = p.trim.start_ms;
                                }
                            }
                            if p.native_pos_ms != pos {
                                p.native_pos_ms = pos;
                                cx.notify();
                            }
                        })
                        .is_ok();
                    if !ok {
                        break;
                    }
                }
            })
            .detach();
        }

        // Delay speculative GIF prebake by 2s and restrict to short clips so
        // quick discards and long recordings avoid unnecessary IOSurface spikes.
        if view.format == RecordingFormat::Gif {
            view.schedule_speculative_prebake(PREBAKE_INITIAL_DELAY, cx);
        }

        view
    }

    /// Returns the currently selected export format (`MP4` or `GIF`).
    #[must_use]
    pub const fn export_format(&self) -> RecordingFormat {
        self.format
    }

    /// Returns the active [`TrimRange`].
    #[must_use]
    pub const fn trim_range(&self) -> TrimRange {
        self.trim
    }

    fn teardown_resources(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        if let Some(player) = self.native_player.take() {
            player.detach();
        }
        self.cancel_and_cleanup_prebaked_gif();
    }

    fn teardown_and_close(&mut self, window: &mut Window) {
        self.teardown_resources();
        window.remove_window();
    }

    fn cancel_and_cleanup_prebaked_gif(&mut self) {
        self.prebake_seq = self.prebake_seq.wrapping_add(1);
        self.pending_gif_action = None;
        let prev = std::mem::replace(&mut self.prebaked_gif, PrebakedGifState::Idle);
        match prev {
            PrebakedGifState::Running { cancel, .. } => {
                cancel.store(true, Ordering::SeqCst);
            }
            PrebakedGifState::Ready { path, .. } => {
                if !self.keep_prebaked_gif {
                    let _ = std::fs::remove_file(&path);
                }
            }
            PrebakedGifState::Idle | PrebakedGifState::Failed => {}
        }
    }

    fn set_export_format(&mut self, next: RecordingFormat, cx: &mut Context<Self>) {
        if self.format == next || self.exporting {
            return;
        }
        self.format = next;
        self.status_note = None;
        match next {
            RecordingFormat::Mp4 => {
                self.cancel_and_cleanup_prebaked_gif();
            }
            RecordingFormat::Gif => {
                self.schedule_speculative_prebake(PREBAKE_DEBOUNCE, cx);
            }
        }
        cx.notify();
    }

    fn is_eligible_for_speculative_prebake(&self) -> bool {
        self.format == RecordingFormat::Gif
            && self.trim.end_ms.saturating_sub(self.trim.start_ms) <= PREBAKE_MAX_DURATION_MS
    }

    fn schedule_speculative_prebake(&mut self, delay: Duration, cx: &mut Context<Self>) {
        self.cancel_and_cleanup_prebaked_gif();
        if !self.is_eligible_for_speculative_prebake() {
            return;
        }
        let my_seq = self.prebake_seq;
        cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(delay).await;
            let _ = weak.update(cx, |preview, cx| {
                if preview.prebake_seq == my_seq
                    && preview.is_eligible_for_speculative_prebake()
                    && preview.drag_target.is_none()
                    && preview.alive.load(Ordering::Relaxed)
                {
                    preview.start_prebake_gif(preview.trim, cx);
                }
            });
        })
        .detach();
    }

    fn start_prebake_gif(&mut self, range: TrimRange, cx: &mut Context<Self>) {
        self.cancel_and_cleanup_prebaked_gif();
        self.keep_prebaked_gif = false;
        self.prebake_seq = self.prebake_seq.wrapping_add(1);
        let seq = self.prebake_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);

        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let pid = std::process::id();
        let dst = std::env::temp_dir().join(format!("captr-prebaked-{pid}-{ts}-{seq}.gif"));
        let src = self.temp_path.clone();
        let opts = GifExportOptions {
            start_ms: range.start_ms,
            end_ms: range.end_ms,
            fps: 15,
            max_width: DEFAULT_GIF_MAX_WIDTH,
            scale_factor: self.scale_factor,
        };

        self.prebaked_gif = PrebakedGifState::Running {
            seq,
            range,
            cancel,
            progress: 0.0,
        };
        cx.notify();

        let (prog_tx, prog_rx) = async_channel::bounded::<f32>(4);
        let (done_tx, done_rx) = async_channel::bounded::<Result<(PathBuf, u64), String>>(1);

        let dst_bg = dst.clone();
        cx.background_executor()
            .spawn(async move {
                let mut last_sent = -1.0_f32;
                let res = export_mp4_to_gif(&src, &dst_bg, opts, &cancel_bg, |p| {
                    if p - last_sent >= 0.04 || p >= 0.99 {
                        last_sent = p;
                        let _ = prog_tx.try_send(p);
                    }
                });
                drop(prog_tx);
                if cancel_bg.load(Ordering::Acquire) {
                    let _ = std::fs::remove_file(&dst_bg);
                    return;
                }
                let payload = match res {
                    Ok(bytes) => Ok((dst_bg, bytes)),
                    Err(err) => Err(err.to_string()),
                };
                if done_tx.send_blocking(payload).is_err() {
                    let _ = std::fs::remove_file(&dst);
                }
            })
            .detach();

        cx.spawn(async move |weak, cx| {
            while let Ok(p) = prog_rx.recv().await {
                let keep = weak
                    .update(cx, |preview, cx| {
                        if let PrebakedGifState::Running {
                            seq: cur_seq,
                            progress,
                            ..
                        } = &mut preview.prebaked_gif
                            && *cur_seq == seq
                        {
                            *progress = p;
                            cx.notify();
                            return true;
                        }
                        false
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }

            let Ok(result) = done_rx.recv().await else {
                return;
            };
            let fallback_cleanup = result.as_ref().ok().map(|(p, _)| p.clone());

            let update_res = weak.update(cx, |preview, cx| {
                let is_current = matches!(
                    &preview.prebaked_gif,
                    PrebakedGifState::Running { seq: cur_seq, .. } if *cur_seq == seq
                );
                if !is_current {
                    if let Ok((stale_path, _)) = &result {
                        let _ = std::fs::remove_file(stale_path);
                    }
                    return None;
                }
                match result {
                    Ok((path, file_size_bytes)) => {
                        preview.prebaked_gif = PrebakedGifState::Ready {
                            range,
                            path: path.clone(),
                            file_size_bytes,
                        };
                        cx.notify();
                        preview
                            .pending_gif_action
                            .take()
                            .map(|action| (action, path))
                    }
                    Err(message) => {
                        preview.exporting = false;
                        preview.pending_gif_action = None;
                        preview.status_note = Some(message);
                        preview.prebaked_gif = PrebakedGifState::Failed;
                        cx.notify();
                        None
                    }
                }
            });

            if update_res.is_err()
                && let Some(orphan_path) = fallback_cleanup
            {
                let _ = std::fs::remove_file(orphan_path);
                return;
            }
            let pending_action = update_res.ok().flatten();

            if let Some((action, gif_path)) = pending_action {
                match action {
                    PendingGifAction::Save { dest, window } => {
                        let _ = window.update(cx, |_, win, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.exporting = false;
                                view.finalize_save_prebaked_gif(&gif_path, &dest, win, cx);
                            });
                        });
                    }
                    PendingGifAction::Copy { window } => {
                        let _ = window.update(cx, |_, win, cx| {
                            let _ = weak.update(cx, |view, cx| {
                                view.exporting = false;
                                view.finalize_copy_prebaked_gif(&gif_path, win, cx);
                            });
                        });
                    }
                }
            }
        })
        .detach();
    }

    fn finalize_save_prebaked_gif(
        &mut self,
        gif_path: &Path,
        dest: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if std::fs::rename(gif_path, dest).is_ok() {
            tracing::info!(path = %dest.display(), "saved prebaked GIF to disk (0ms)");
            self.keep_prebaked_gif = true;
            self.teardown_and_close(window);
            return;
        }
        // Cross-volume fallback: copy off the main UI thread so large exports never stall.
        self.exporting = true;
        self.keep_prebaked_gif = true;
        cx.notify();
        let src = gif_path.to_path_buf();
        let dst = dest.to_path_buf();
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let dst_bg = dst.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    std::fs::copy(&src, &dst_bg)?;
                    let _ = std::fs::remove_file(&src);
                    Ok::<_, std::io::Error>(())
                })
                .await;
            match res {
                Ok(()) => {
                    tracing::info!(path = %dst.display(), "saved prebaked GIF across volumes");
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, _| {
                            view.exporting = false;
                            view.teardown_and_close(win);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save prebaked GIF to disk");
                    let _ = weak.update(cx, |view, cx| {
                        view.exporting = false;
                        view.keep_prebaked_gif = false;
                        view.status_note = Some(err.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn finalize_copy_prebaked_gif(
        &mut self,
        gif_path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.services.clipboard.write_file_url(gif_path) {
            Ok(()) => {
                tracing::info!(path = %gif_path.display(), "copied prebaked GIF to clipboard (0ms)");
                self.keep_prebaked_gif = true;
                self.teardown_and_close(window);
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to copy prebaked GIF to clipboard");
                self.status_note = Some(err.to_string());
                cx.notify();
            }
        }
    }

    fn ratio_for_x(&self, x: Pixels) -> Option<(f32, f32)> {
        let bounds = self.track_bounds.get();
        let width = f32::from(bounds.size.width);
        if width <= 1.0 {
            return None;
        }
        let rel = ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0);
        Some((rel, width))
    }

    fn apply_track_ratio(&mut self, target: TrimDragTarget, rel: f32, cx: &mut Context<Self>) {
        let ms = ((f64::from(rel) * self.total_ms as f64).round() as u64).min(self.total_ms);
        match target {
            TrimDragTarget::Start => {
                let prev_trim = self.trim;
                self.trim.set_start_ms(ms, self.total_ms);
                if self.trim != prev_trim && self.format == RecordingFormat::Gif {
                    self.cancel_and_cleanup_prebaked_gif();
                }
                self.native_pos_ms = self.trim.start_ms;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(self.trim.start_ms);
                }
            }
            TrimDragTarget::End => {
                let prev_trim = self.trim;
                self.trim.set_end_ms(ms, self.total_ms);
                if self.trim != prev_trim && self.format == RecordingFormat::Gif {
                    self.cancel_and_cleanup_prebaked_gif();
                }
                self.native_pos_ms = self.trim.end_ms;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(self.trim.end_ms);
                }
            }
            TrimDragTarget::Scrub => {
                let clamped = ms.clamp(self.trim.start_ms, self.trim.end_ms);
                self.native_pos_ms = clamped;
                if let Some(player) = self.native_player.as_ref() {
                    player.seek_ms(clamped);
                }
            }
        }
        cx.notify();
    }

    fn on_track_mouse_down(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let Some((rel, width)) = self.ratio_for_x(event.position.x) else {
            return;
        };
        let start_rel = (self.trim.start_ms as f32) / (self.total_ms.max(1) as f32);
        let end_rel = (self.trim.end_ms as f32) / (self.total_ms.max(1) as f32);
        let dist_start = (rel - start_rel).abs() * width;
        let dist_end = (rel - end_rel).abs() * width;

        let target = if dist_start <= 12.0 && dist_start <= dist_end {
            TrimDragTarget::Start
        } else if dist_end <= 12.0 {
            TrimDragTarget::End
        } else {
            TrimDragTarget::Scrub
        };
        self.drag_target = Some(target);
        if matches!(target, TrimDragTarget::Start | TrimDragTarget::End) {
            self.drag_initial_trim = Some(self.trim);
            self.playing = false;
            if let Some(player) = self.native_player.as_ref() {
                player.pause();
            }
        }
        self.apply_track_ratio(target, rel, cx);
    }

    fn is_near_trim_handle(&self, x: Pixels) -> bool {
        let Some((rel, width)) = self.ratio_for_x(x) else {
            return false;
        };
        let start_rel = (self.trim.start_ms as f32) / (self.total_ms.max(1) as f32);
        let end_rel = (self.trim.end_ms as f32) / (self.total_ms.max(1) as f32);
        ((rel - start_rel).abs() * width <= 12.0) || ((rel - end_rel).abs() * width <= 12.0)
    }

    fn on_root_mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.exporting {
            self.drag_target = None;
            self.drag_initial_trim = None;
            return;
        }
        if let Some(target) = self.drag_target {
            if let Some((rel, _)) = self.ratio_for_x(event.position.x) {
                self.apply_track_ratio(target, rel, cx);
            }
            return;
        }
        let bounds = self.track_bounds.get();
        let in_y = event.position.y >= bounds.origin.y
            && event.position.y <= bounds.origin.y + bounds.size.height;
        let near = in_y && self.is_near_trim_handle(event.position.x);
        if self.hovered_trim_handle != near {
            self.hovered_trim_handle = near;
            cx.notify();
        }
    }

    fn on_root_mouse_up(&mut self, _event: &MouseUpEvent, cx: &mut Context<Self>) {
        let prev = self.drag_target.take();
        let initial_trim = self.drag_initial_trim.take();
        if self.exporting {
            return;
        }
        if matches!(prev, Some(TrimDragTarget::Start | TrimDragTarget::End))
            && initial_trim != Some(self.trim)
        {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE, cx);
        }
    }

    fn reset_trim(&mut self, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let full = TrimRange::full(self.total_ms);
        let changed = self.trim != full;
        self.trim = full;
        self.native_pos_ms = 0;
        if let Some(player) = self.native_player.as_ref() {
            player.seek_ms(0);
        }
        if changed && self.format == RecordingFormat::Gif {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE, cx);
        }
        cx.notify();
    }

    fn toggle_play(&mut self, cx: &mut Context<Self>) {
        self.playing = !self.playing;
        if let Some(player) = self.native_player.as_ref() {
            if self.playing {
                if self.native_pos_ms >= self.trim.end_ms.saturating_sub(25)
                    || self.native_pos_ms < self.trim.start_ms
                {
                    player.seek_ms(self.trim.start_ms);
                    self.native_pos_ms = self.trim.start_ms;
                }
                player.play();
            } else {
                player.pause();
            }
        }
        cx.notify();
    }

    fn copy_to_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        if self.format == RecordingFormat::Gif {
            let win_handle = Window::window_handle(window);
            match &self.prebaked_gif {
                PrebakedGifState::Ready { range, path, .. } if *range == self.trim => {
                    let gif_path = path.clone();
                    self.finalize_copy_prebaked_gif(&gif_path, window, cx);
                    return;
                }
                PrebakedGifState::Running { range, .. } if *range == self.trim => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.pending_gif_action = Some(PendingGifAction::Copy { window: win_handle });
                    cx.notify();
                    return;
                }
                _ => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.start_prebake_gif(self.trim, cx);
                    self.pending_gif_action = Some(PendingGifAction::Copy { window: win_handle });
                    cx.notify();
                    return;
                }
            }
        }

        // MP4 copy path
        if !self.trim.is_trimmed(self.total_ms) {
            match self.services.clipboard.write_file_url(&self.temp_path) {
                Ok(()) => {
                    self.keep_temp_file = true;
                    self.teardown_and_close(window);
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to copy MP4 recording to clipboard");
                    self.status_note = Some(err.to_string());
                    cx.notify();
                }
            }
            return;
        }

        self.exporting = true;
        self.status_note = Some(strings(self.lang).rec_trimming.to_string());
        cx.notify();

        let src = self.temp_path.clone();
        let trim = self.trim;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let trimmed_path = std::env::temp_dir().join(format!("captr-trimmed-{ts}.mp4"));
        let clipboard = Arc::clone(&self.services.clipboard);
        let alive = Arc::clone(&self.alive);
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let trimmed_bg = trimmed_path.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(
                        &src,
                        &trimmed_bg,
                        RecordingFormat::Mp4,
                        trim.start_ms,
                        trim.end_ms,
                    )
                })
                .await;
            match res {
                Ok(()) => {
                    if !alive.load(Ordering::Acquire) {
                        let _ = std::fs::remove_file(&trimmed_path);
                        return;
                    }
                    let clip_res = clipboard.write_file_url(&trimmed_path);
                    if clip_res.is_err() {
                        let _ = std::fs::remove_file(&trimmed_path);
                    }
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.exporting = false;
                            match clip_res {
                                Ok(()) => view.teardown_and_close(win),
                                Err(err) => {
                                    view.status_note = Some(err.to_string());
                                    cx.notify();
                                }
                            }
                        });
                    });
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&trimmed_path);
                    let _ = weak.update(cx, |view, cx| {
                        view.exporting = false;
                        view.status_note = Some(err.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn save_to_disk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let save_dir = self.settings.save_directory();
        if let Err(err) = std::fs::create_dir_all(&save_dir) {
            tracing::error!(error = %err, dir = %save_dir.display(), "failed to create save directory");
            self.status_note = Some(err.to_string());
            cx.notify();
            return;
        }
        let dest = save_dir.join(default_recording_filename(self.format, ts));

        if self.format == RecordingFormat::Gif {
            let win_handle = Window::window_handle(window);
            match &self.prebaked_gif {
                PrebakedGifState::Ready { range, path, .. } if *range == self.trim => {
                    let gif_path = path.clone();
                    self.finalize_save_prebaked_gif(&gif_path, &dest, window, cx);
                    return;
                }
                PrebakedGifState::Running { range, .. } if *range == self.trim => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.pending_gif_action = Some(PendingGifAction::Save {
                        dest,
                        window: win_handle,
                    });
                    cx.notify();
                    return;
                }
                _ => {
                    self.exporting = true;
                    self.status_note = Some(strings(self.lang).rec_trimming.to_string());
                    self.start_prebake_gif(self.trim, cx);
                    self.pending_gif_action = Some(PendingGifAction::Save {
                        dest,
                        window: win_handle,
                    });
                    cx.notify();
                    return;
                }
            }
        }

        // MP4 save path
        if !self.trim.is_trimmed(self.total_ms) {
            if std::fs::rename(&self.temp_path, &dest).is_ok() {
                tracing::info!(path = %dest.display(), "saved MP4 recording to disk");
                self.keep_temp_file = true;
                self.teardown_and_close(window);
                return;
            }
            // Cross-volume fallback: copy off the main UI thread so large MP4s never block.
            self.exporting = true;
            self.keep_temp_file = true;
            cx.notify();
            let src = self.temp_path.clone();
            let dst = dest.clone();
            let win_handle = Window::window_handle(window);
            cx.spawn(async move |weak, cx| {
                let dst_bg = dst.clone();
                let res = cx
                    .background_executor()
                    .spawn(async move {
                        std::fs::copy(&src, &dst_bg)?;
                        let _ = std::fs::remove_file(&src);
                        Ok::<_, std::io::Error>(())
                    })
                    .await;
                match res {
                    Ok(()) => {
                        tracing::info!(path = %dst.display(), "saved MP4 recording across volumes");
                        let _ = win_handle.update(cx, |_, win, cx| {
                            let _ = weak.update(cx, |view, _| {
                                view.exporting = false;
                                view.teardown_and_close(win);
                            });
                        });
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to save MP4 recording to disk");
                        let _ = weak.update(cx, |view, cx| {
                            view.exporting = false;
                            view.keep_temp_file = false;
                            view.status_note = Some(err.to_string());
                            cx.notify();
                        });
                    }
                }
            })
            .detach();
            return;
        }

        self.exporting = true;
        self.status_note = Some(strings(self.lang).rec_trimming.to_string());
        cx.notify();

        let src = self.temp_path.clone();
        let trim = self.trim;
        let win_handle = Window::window_handle(window);
        cx.spawn(async move |weak, cx| {
            let dest_bg = dest.clone();
            let res = cx
                .background_executor()
                .spawn(async move {
                    trim_recording(
                        &src,
                        &dest_bg,
                        RecordingFormat::Mp4,
                        trim.start_ms,
                        trim.end_ms,
                    )
                })
                .await;
            match res {
                Ok(()) => {
                    tracing::info!(path = %dest.display(), "saved trimmed MP4 recording to disk");
                    let _ = win_handle.update(cx, |_, win, cx| {
                        let _ = weak.update(cx, |view, _| {
                            view.exporting = false;
                            view.teardown_and_close(win);
                        });
                    });
                }
                Err(err) => {
                    tracing::error!(error = %err, "failed to save trimmed MP4 recording");
                    let _ = weak.update(cx, |view, cx| {
                        view.exporting = false;
                        view.status_note = Some(err.to_string());
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn discard_and_close(&mut self, window: &mut Window) {
        self.keep_temp_file = false;
        self.keep_prebaked_gif = false;
        self.teardown_and_close(window);
    }

    fn step_playhead_by_ms(&mut self, delta_ms: i64, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let next = if delta_ms >= 0 {
            self.native_pos_ms.saturating_add(delta_ms as u64)
        } else {
            self.native_pos_ms.saturating_sub((-delta_ms) as u64)
        }
        .clamp(self.trim.start_ms, self.trim.end_ms);
        self.playing = false;
        self.native_pos_ms = next;
        if let Some(player) = self.native_player.as_ref() {
            player.pause();
            player.seek_ms(next);
        }
        cx.notify();
    }

    fn set_trim_bound_at_playhead(&mut self, is_start: bool, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        let prev = self.trim;
        if is_start {
            self.trim.set_start_ms(self.native_pos_ms, self.total_ms);
        } else {
            self.trim.set_end_ms(self.native_pos_ms, self.total_ms);
        }
        if self.trim != prev && self.format == RecordingFormat::Gif {
            self.schedule_speculative_prebake(PREBAKE_DEBOUNCE, cx);
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let cmd = event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;
        let step_ms = if shift { 1_000 } else { 100 };
        match key {
            "escape" => self.discard_and_close(window),
            "space" => self.toggle_play(cx),
            "left" if !cmd => self.step_playhead_by_ms(-step_ms, cx),
            "right" if !cmd => self.step_playhead_by_ms(step_ms, cx),
            "[" if !cmd => self.set_trim_bound_at_playhead(true, cx),
            "]" if !cmd => self.set_trim_bound_at_playhead(false, cx),
            "c" if cmd => self.copy_to_clipboard(window, cx),
            "s" if cmd => self.save_to_disk(window, cx),
            "enter" => self.save_to_disk(window, cx),
            _ => {}
        }
    }
}

impl Focusable for RecordingPreviewView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RecordingPreviewView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = strings(self.lang);
        let theme = cx.theme();
        let stage_bg = if theme.is_dark() {
            theme.background.darken(0.35)
        } else {
            theme.muted
        };

        let is_trimmed = self.trim.is_trimmed(self.total_ms);
        let trimmed_ms = self.trim.end_ms.saturating_sub(self.trim.start_ms);
        let effective_secs = if is_trimmed {
            ((trimmed_ms + 500) / 1_000).max(1)
        } else {
            self.duration_secs
        };
        let duration_label = format_recording_duration(effective_secs);
        let mp4_size_label = if is_trimmed && self.total_ms > 0 {
            let est = ((self.mp4_size_bytes as f64) * (trimmed_ms as f64 / self.total_ms as f64))
                .round() as u64;
            format!("~{}", format_file_size(est.max(1)))
        } else {
            format_file_size(self.mp4_size_bytes)
        };
        let meta_badge = match self.format {
            RecordingFormat::Mp4 => format!("MP4 · {duration_label} · {mp4_size_label}"),
            RecordingFormat::Gif => match &self.prebaked_gif {
                PrebakedGifState::Ready {
                    file_size_bytes, ..
                } => format!(
                    "GIF · {} · {}",
                    duration_label,
                    format_file_size(*file_size_bytes)
                ),
                PrebakedGifState::Running { progress, .. } => {
                    let pct = (*progress * 100.0).round().clamp(0.0, 99.0) as u32;
                    format!("GIF · {duration_label} · {pct}%")
                }
                PrebakedGifState::Failed | PrebakedGifState::Idle => {
                    format!("GIF · {duration_label}")
                }
            },
        };

        let progress_ratio =
            (self.native_pos_ms as f32 / self.total_ms.max(1) as f32).clamp(0.0, 1.0);

        let is_mp4 = self.format == RecordingFormat::Mp4;
        let is_gif = self.format == RecordingFormat::Gif;

        // 1. Native macOS unified titlebar header (format switcher + metadata + player).
        let format_group = ButtonGroup::new("rec-preview-fmt-group")
            .xsmall()
            .outline()
            .child(
                Button::new("rec-preview-fmt-mp4")
                    .label("MP4")
                    .selected(is_mp4),
            )
            .child(
                Button::new("rec-preview-fmt-gif")
                    .label("GIF")
                    .selected(is_gif),
            )
            .on_click(cx.listener(|this, clicks: &Vec<usize>, _, cx| {
                if clicks.contains(&0) {
                    this.set_export_format(RecordingFormat::Mp4, cx);
                } else if clicks.contains(&1) {
                    this.set_export_format(RecordingFormat::Gif, cx);
                }
            }));

        let header = div()
            .flex_shrink_0()
            .w_full()
            .h_10()
            .px_3p5()
            .bg(theme.title_bar)
            .border_b_1()
            .border_color(theme.title_bar_border)
            .flex()
            .items_center()
            .justify_between()
            .child(div().w_32())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(format_group)
                    .child(
                        div()
                            .px_2()
                            .py_0p5()
                            .rounded_md()
                            .bg(theme.muted)
                            .border_1()
                            .border_color(theme.border)
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .whitespace_nowrap()
                            .child(meta_badge),
                    ),
            )
            .child(
                div().w_32().flex().justify_end().child(
                    Button::new("rec-preview-open-player")
                        .xsmall()
                        .outline()
                        .label(t.rec_open_player)
                        .on_click(cx.listener(|this, _, _, _| {
                            let target = match (this.format, &this.prebaked_gif) {
                                (RecordingFormat::Gif, PrebakedGifState::Ready { path, .. }) => {
                                    path
                                }
                                _ => &this.temp_path,
                            };
                            let _ = open_file_in_default_app(target);
                        })),
                ),
            );

        // 2. Unified native 60fps `AVPlayerLayer` stage.
        let stage = if let Some(player) = self.native_player.as_ref().map(Rc::clone) {
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded_lg()
                .overflow_hidden()
                .bg(stage_bg)
                .border_1()
                .border_color(theme.border)
                .child(
                    gpui_canvas(
                        move |bounds, _, _| {
                            // 1px physical hairline inset for native AVPlayerLayer border clearance.
                            let inset = 1.0_f64;
                            let rect = LogicalRect::new(
                                f64::from(f32::from(bounds.origin.x)) + inset,
                                f64::from(f32::from(bounds.origin.y)) + inset,
                                (f64::from(f32::from(bounds.size.width)) - inset * 2.0).max(1.0),
                                (f64::from(f32::from(bounds.size.height)) - inset * 2.0).max(1.0),
                            );
                            player.set_stage_bounds(rect);
                        },
                        |_, _, _, _| {},
                    )
                    .size_full(),
                )
        } else {
            div()
                .flex_1()
                .w_full()
                .min_h_0()
                .rounded_lg()
                .bg(stage_bg)
                .border_1()
                .border_color(theme.border)
                .flex()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(t.rec_preview_ready)
        };

        // 3. Compact playback control bar beneath the video stage.
        let handle_color = if is_trimmed {
            theme.warning
        } else {
            theme.muted_foreground
        };
        let range_fill = if is_trimmed {
            theme.warning.opacity(0.22)
        } else {
            theme.accent
        };
        let scrubber_cursor = if matches!(
            self.drag_target,
            Some(TrimDragTarget::Start | TrimDragTarget::End)
        ) || self.hovered_trim_handle
        {
            CursorStyle::ResizeLeftRight
        } else {
            CursorStyle::Arrow
        };
        let ring = theme.ring;

        let playback_row = div()
            .flex_shrink_0()
            .w_full()
            .px_2p5()
            .py_2()
            .rounded_lg()
            .bg(theme.title_bar)
            .border_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .gap_2p5()
            .child(
                Button::new("rec-preview-play-toggle")
                    .xsmall()
                    .outline()
                    .label(if self.playing {
                        t.rec_pause
                    } else {
                        t.rec_play
                    })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_play(cx))),
            )
            .child({
                let track_bounds_cell = Rc::clone(&self.track_bounds);
                let start_ratio = (self.trim.start_ms as f32) / (self.total_ms.max(1) as f32);
                let end_ratio = (self.trim.end_ms as f32) / (self.total_ms.max(1) as f32);
                let span_ratio = (end_ratio - start_ratio).clamp(0.0, 1.0);
                // Custom interactive timeline scrubber geometry: handles are anchored
                // at `left_0()` and `right_0()` of the `[start_ratio, span_ratio]` range
                // container so resizing the window never introduces fractional handle drift.
                div()
                    .id("rec-preview-scrubber")
                    .track_focus(&self.scrubber_focus_handle)
                    .cursor(scrubber_cursor)
                    .rounded_md()
                    .focus_visible(move |s| {
                        s.shadow(vec![BoxShadow {
                            color: ring,
                            offset: point(px(0.0), px(0.0)),
                            blur_radius: px(0.0),
                            spread_radius: px(2.0),
                            inset: true,
                        }])
                    })
                    .relative()
                    .flex_1()
                    .h_6()
                    .flex()
                    .items_center()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event, window, cx| {
                            this.scrubber_focus_handle.focus(window, cx);
                            this.on_track_mouse_down(event, cx);
                        }),
                    )
                    .child(div().w_full().h_1p5().rounded_full().bg(theme.border))
                    .child(
                        div()
                            .absolute()
                            .top_0p5()
                            .h_5()
                            .left(gpui_kit::relative(start_ratio.clamp(0.0, 1.0)))
                            .w(gpui_kit::relative(span_ratio))
                            .child(
                                div()
                                    .absolute()
                                    .top_0p5()
                                    .bottom_0p5()
                                    .left_0()
                                    .right_0()
                                    .rounded_sm()
                                    .bg(range_fill)
                                    .border_y_1()
                                    .border_color(handle_color),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .left_0()
                                    .w_2()
                                    .rounded_sm()
                                    .bg(handle_color),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .bottom_0()
                                    .right_0()
                                    .w_2()
                                    .rounded_sm()
                                    .bg(handle_color),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .top_0p5()
                            .h_5()
                            .w_0p5()
                            .left(gpui_kit::relative(progress_ratio))
                            .rounded_full()
                            .bg(theme.primary),
                    )
                    .child(
                        gpui_canvas(
                            |_, _, _| (),
                            move |bounds, _, _, _| {
                                track_bounds_cell.set(bounds);
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .child(
                        div()
                            .font_family("Menlo")
                            .text_xs()
                            .text_color(if is_trimmed {
                                theme.warning
                            } else {
                                theme.muted_foreground
                            })
                            .whitespace_nowrap()
                            .child(if is_trimmed {
                                format!(
                                    "{} – {}",
                                    format_trim_time_ms(self.trim.start_ms),
                                    format_trim_time_ms(self.trim.end_ms)
                                )
                            } else {
                                duration_label
                            }),
                    )
                    .children(is_trimmed.then(|| {
                        Button::new("rec-preview-reset-trim")
                            .xsmall()
                            .ghost()
                            .label(t.rec_trim_reset)
                            .on_click(cx.listener(|this, _, _, cx| this.reset_trim(cx)))
                    })),
            );

        // 4. Native action footer (Discard left, Copy + Save right).
        let mut footer = div()
            .flex_shrink_0()
            .w_full()
            .px_4()
            .py_3()
            .bg(theme.title_bar)
            .border_t_1()
            .border_color(theme.title_bar_border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                Button::new("rec-preview-discard")
                    .small()
                    .ghost()
                    .icon(Icon::empty().path("icons/x.svg"))
                    .label(format!("{} (Esc)", t.rec_discard))
                    .on_click(cx.listener(|this, _, window, _| {
                        this.discard_and_close(window);
                    })),
            );

        if let Some(note) = &self.status_note {
            footer = footer.child(
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child(note.clone()),
            );
        }

        footer = footer.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("rec-preview-copy")
                        .small()
                        .outline()
                        .disabled(self.exporting)
                        .icon(Icon::empty().path("icons/copy.svg"))
                        .label(format!("{} (⌘C)", t.rec_copy_file))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.copy_to_clipboard(window, cx);
                        })),
                )
                .child(
                    Button::new("rec-preview-save")
                        .small()
                        .primary()
                        .loading(self.exporting)
                        .disabled(self.exporting)
                        .icon(Icon::empty().path("icons/download.svg"))
                        .label(format!("{} (⌘S)", t.rec_save_local))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save_to_disk(window, cx);
                        })),
                ),
        );

        div()
            .id("captr-recording-preview")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_move(cx.listener(|this, event, _, cx| this.on_root_mouse_move(event, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, cx| this.on_root_mouse_up(event, cx)),
            )
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .flex()
            .flex_col()
            .child(header)
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .min_h_0()
                    .p_3p5()
                    .flex()
                    .flex_col()
                    .gap_2p5()
                    .child(stage)
                    .child(playback_row),
            )
            .child(footer)
    }
}

fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Opens the centered post-recording Preview modal window.
#[allow(clippy::too_many_arguments)]
pub fn open_recording_preview(
    temp_path: PathBuf,
    format: RecordingFormat,
    duration_secs: u64,
    scale_factor: f64,
    services: PlatformServices,
    settings: SharedSettings,
    lang: ResolvedLanguage,
    cx: &mut AsyncApp,
) {
    let t = strings(lang);
    cx.update(|cx| {
        // Window dimensions and traffic-light coordinates are platform window boundaries.
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(PREVIEW_W), px(PREVIEW_H)),
                cx,
            ))),
            window_min_size: Some(size(px(540.0), px(420.0))),
            titlebar: Some(TitlebarOptions {
                title: Some(t.rec_preview_title.into()),
                appears_transparent: true,
                traffic_light_position: Some(gpui_kit::point(px(12.0), px(12.0))),
            }),
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            is_minimizable: true,
            ..WindowOptions::default()
        };

        let _ = gpui_kit::open_window(options, cx, |window, cx| {
            apply_theme_preference(settings.get().theme, Some(window), cx);
            window.activate_window();
            cx.new(|cx| {
                RecordingPreviewView::new(
                    temp_path,
                    format,
                    duration_secs,
                    scale_factor,
                    services,
                    settings,
                    lang,
                    window,
                    cx,
                )
            })
        });
    });
}
