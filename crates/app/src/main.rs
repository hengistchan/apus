//! Captr desktop application entry point.
//!
//! 100% platform-agnostic GPUI orchestration:
//! - Boots the native menu-bar shell via [`captr_platform::init_platform_shell`]
//!   using an event-driven channel (0% idle CPU, sub-millisecond trigger latency).
//! - Prewarms `ScreenCaptureKit` display metadata on a background thread after
//!   startup when Screen Recording permission is already granted.
//! - Acquires an atomic re-entrancy guard before snapshotting displays & windows
//!   in parallel on a background thread (zero-copy native BGRA8 → GPUI
//!   `RenderImage`, zero duplicate 4K/5K buffers).
//! - Reuses per-display borderless overlay windows from [`OverlayWindowRegistry`]
//!   so subsequent captures avoid cold `NSWindow`/Metal initialization.

use std::sync::Arc;
use std::time::{Duration, Instant};

use captr_core::coords::PhysicalSize;
use captr_core::window::WindowSnapshot;
use captr_platform::{
    OverlayWindowMode, PermissionStatus, PlatformServices, ShellEvent, default_services,
    init_platform_shell,
};
use gpui_kit::{
    App, AppContext, Bounds, DisplayId, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, point, px, size,
};
use raw_window_handle::HasWindowHandle;

use captr_app::diagnostics;
use captr_app::i18n::resolve_language;
use captr_app::overlay::canvas::{
    MAX_GPU_ATLAS_DIM, build_render_image_bounded_bgra, build_render_image_owned_bgra,
};
use captr_app::overlay::registry::OverlayWindowRegistry;
use captr_app::overlay::{CaptureOverlayView, OverlayMode};
use captr_app::pin::registry::PinWindowRegistry;
use captr_app::settings::{PreferencesWindowRegistry, SharedSettings, apply_theme_preference};

fn main() {
    let initial_diagnostics = SharedSettings::load_default().get().diagnostics_enabled;
    let _diagnostics_guard = diagnostics::init(initial_diagnostics);

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx: &mut App| {
            gpui_kit::init(cx);
            bootstrap_app(cx);
        });
}

fn bootstrap_app(cx: &mut App) {
    let services = match default_services() {
        Ok(services) => services,
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize platform services");
            return;
        }
    };

    let settings = SharedSettings::load_default();
    apply_theme_preference(settings.get().theme, None, cx);

    let (tx, rx) = async_channel::unbounded::<ShellEvent>();
    let active_overlays = OverlayWindowRegistry::default();
    active_overlays.set_overlay_ext(Arc::clone(&services.overlay));
    let active_pins = PinWindowRegistry::default();
    let prefs_window = PreferencesWindowRegistry::default();
    let initial_hotkey = settings.get().capture_hotkey;
    let initial_record_hotkey = settings.get().record_hotkey;
    let initial_lang = resolve_language(settings.get().language);

    // Prewarm ScreenCaptureKit display metadata off the main thread once
    // Screen Recording is already granted so the very first capture hits cache.
    if services.permissions.screen_recording_status() == PermissionStatus::Granted {
        let capturer = Arc::clone(&services.capturer);
        cx.background_executor()
            .spawn(async move {
                capturer.prewarm();
            })
            .detach();

        // After a brief idle delay, silently prewarm a hidden primary-display
        // overlay window (with zero retained GPU textures) so the very first
        // capture reuses an existing NSWindow + Metal swapchain.
        let prewarm_services = services.clone();
        let prewarm_registry = active_overlays.clone();
        let prewarm_pins = active_pins.clone();
        let prewarm_settings = settings.clone();
        cx.spawn(async move |cx| {
            cx.background_executor()
                .timer(Duration::from_millis(400))
                .await;
            prewarm_primary_overlay_window(
                prewarm_services,
                prewarm_registry,
                prewarm_pins,
                prewarm_settings,
                cx,
            )
            .await;
        })
        .detach();
    }

    // Reap stale recording temp files older than 24h left behind by clipboard
    // copies so `/tmp` never accumulates unbounded `.mp4`/`.gif` archives.
    cx.background_executor()
        .spawn(async move {
            cleanup_stale_recording_temp_files();
        })
        .detach();

    // Periodic 5s watchdog detecting stuck macOS WindowManager
    // "Gesture Blocking Overlay" windows covering active Smart Pins.
    // Runs zero OS queries when no pins are open; never auto-kills processes —
    // only logs + reports a single Sentry warning per episode while enabling
    // the tray's manual "Fix Unresponsive Pins" action.
    let watchdog_pins = active_pins.clone();
    let watchdog_overlay = Arc::clone(&services.overlay);
    cx.spawn(async move |cx| {
        let mut tracker = captr_core::pin::StuckOverlayTracker::default();
        let mut last_menu_enabled = false;
        loop {
            cx.background_executor().timer(Duration::from_secs(5)).await;

            let pin_count = watchdog_pins.count();
            if pin_count == 0 {
                tracker.reset();
                if last_menu_enabled {
                    cx.update(|_| {
                        let _ = captr_platform::set_recover_pins_menu_enabled(false);
                    });
                    last_menu_enabled = false;
                }
                continue;
            }

            let probe = cx.update(|_| {
                let gpui_frames = watchdog_pins.gpui_pin_bounds(watchdog_overlay.as_ref());
                let probe = captr_platform::probe_stuck_pin_overlay(&gpui_frames);
                if !last_menu_enabled {
                    let _ = captr_platform::set_recover_pins_menu_enabled(true);
                }
                probe
            });
            last_menu_enabled = true;

            let transition = tracker.observe(probe.is_blocking());
            if transition.should_report {
                tracing::warn!(
                    target: "captr::pin",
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
        }
    })
    .detach();

    cx.spawn(async move |cx| {
        // Wait one brief tick after `applicationDidFinishLaunching` so macOS
        // finishes status-bar layout before inserting `NSStatusItem`, preventing
        // first-click menu anchor drift next to dynamic status-bar widgets.
        cx.background_executor()
            .timer(Duration::from_millis(120))
            .await;

        let shell_handle = cx.update(|_| {
            init_platform_shell(
                initial_hotkey,
                initial_record_hotkey,
                initial_lang,
                move |event| {
                    let _ = tx.try_send(event);
                },
            )
        });
        let _keep_shell = match shell_handle {
            Ok(handle) => handle,
            Err(err) => {
                tracing::error!(error = %err, "failed to initialize native menu-bar shell");
                return;
            }
        };

        tracing::info!(
            hotkey = %initial_hotkey.display_label(),
            record_hotkey = %initial_record_hotkey.display_label(),
            "Captr menu-bar shell ready (event-driven)"
        );

        while let Ok(event) = rx.recv().await {
            match event {
                ShellEvent::Capture => {
                    let services = services.clone();
                    let registry = active_overlays.clone();
                    let pins = active_pins.clone();
                    let prefs = prefs_window.clone();
                    let settings = settings.clone();
                    cx.update(|cx| {
                        start_capture_session(
                            services,
                            registry,
                            pins,
                            prefs,
                            settings,
                            OverlayMode::Screenshot,
                            cx,
                        );
                    });
                }
                ShellEvent::RecordScreen => {
                    let services = services.clone();
                    let registry = active_overlays.clone();
                    let pins = active_pins.clone();
                    let prefs = prefs_window.clone();
                    let settings = settings.clone();
                    cx.update(|cx| {
                        // Singleton guard + global stop shortcut: if a recording
                        // is already running, stop it and open Preview instead of
                        // starting an overlapping recording session.
                        if captr_app::recording::stop_active_recording(cx) {
                            return;
                        }
                        start_capture_session(
                            services,
                            registry,
                            pins,
                            prefs,
                            settings,
                            OverlayMode::Record,
                            cx,
                        );
                    });
                }
                ShellEvent::CancelCapture => {
                    let services = services.clone();
                    let registry = active_overlays.clone();
                    cx.update(|cx| registry.handle_escape(services.overlay.as_ref(), cx));
                }
                ShellEvent::OpenPreferences => {
                    let services = services.clone();
                    let settings = settings.clone();
                    let prefs = prefs_window.clone();
                    cx.update(|cx| prefs.open_or_focus(settings, services, cx));
                }
                ShellEvent::RecoverUnresponsivePins => {
                    cx.background_executor()
                        .spawn(async move {
                            if let Err(err) = captr_platform::recover_unresponsive_pins() {
                                tracing::warn!(
                                    target: "captr::pin",
                                    error = %err,
                                    "failed to recover unresponsive Smart Pins"
                                );
                            }
                        })
                        .detach();
                }
                ShellEvent::CheckForUpdates => {
                    let services = services.clone();
                    let settings = settings.clone();
                    let prefs = prefs_window.clone();
                    cx.update(|cx| prefs.open_and_check_updates(settings, services, cx));
                }
                ShellEvent::Quit => {
                    tracing::info!("tray Quit clicked, shutting down Captr");
                    active_pins.log_and_close_all("tray_quit");
                    cx.update(|cx| cx.quit());
                    break;
                }
            }
        }
    })
    .detach();
}

fn start_capture_session(
    services: PlatformServices,
    registry: OverlayWindowRegistry,
    pin_registry: PinWindowRegistry,
    prefs_window: PreferencesWindowRegistry,
    settings: SharedSettings,
    mode: OverlayMode,
    cx: &mut App,
) {
    let session_started = Instant::now();

    // Prevent overlapping ScreenCaptureKit snapshots on rapid double-presses.
    let Some(in_flight_guard) = registry.try_begin_snapshot() else {
        tracing::debug!("capture snapshot already in flight; ignoring duplicate trigger");
        return;
    };

    // Hide any existing capture overlay before taking a fresh snapshot.
    registry.close_all(services.overlay.as_ref(), cx);

    if services.permissions.screen_recording_status() != PermissionStatus::Granted {
        tracing::warn!("Screen Recording permission not granted; requesting access");
        let _ = services.permissions.request_screen_recording();
        prefs_window.open_or_focus(settings, services, cx);
        drop(in_flight_guard);
        return;
    }

    // Snapshot display frames (native lossless BGRA8) and desktop windows in
    // parallel on a background thread BEFORE showing any overlay window.
    cx.spawn(async move |cx| {
        let _guard = in_flight_guard;
        let bg_services = services.clone();

        let snapshot_result = cx
            .background_executor()
            .spawn(async move {
                let started = Instant::now();
                let (frames, windows) = std::thread::scope(|scope| {
                    let win_handle = scope.spawn(|| bg_services.windows.snapshot_windows());
                    let frames_res = bg_services.capturer.capture_all_displays();
                    let win_res = win_handle.join().map_err(|_| {
                        captr_platform::PlatformError::Backend(
                            "window snapshot thread panicked".to_string(),
                        )
                    })?;
                    Ok::<_, captr_platform::PlatformError>((frames_res?, win_res?))
                })?;
                let capture_ms = started.elapsed().as_millis();

                // Zero-copy move of native BGRA8 pixels directly into GPUI RenderImage.
                let wrap_started = Instant::now();
                let prepared: Vec<_> = frames
                    .into_iter()
                    .map(|frame| {
                        let display = frame.display;
                        let phys_size = frame.size;
                        let bgra = frame.into_bgra();
                        let display_backdrop =
                            build_render_image_bounded_bgra(&bgra, phys_size, MAX_GPU_ATLAS_DIM);
                        let render_image = build_render_image_owned_bgra(bgra, phys_size);
                        (display, phys_size, render_image, display_backdrop)
                    })
                    .collect();
                let prepare_img_ms = wrap_started.elapsed().as_millis();

                Ok::<_, captr_platform::PlatformError>((
                    prepared,
                    windows,
                    capture_ms,
                    prepare_img_ms,
                ))
            })
            .await;

        let (prepared_frames, windows, capture_ms, prepare_img_ms) = match snapshot_result {
            Ok(data) => data,
            Err(captr_platform::PlatformError::PermissionDenied(_)) => {
                tracing::warn!(
                    "ScreenCaptureKit TCC permission denied; opening Preferences for recovery"
                );
                cx.update(|cx| {
                    prefs_window.open_or_focus(settings, services, cx);
                });
                return;
            }
            Err(err) => {
                tracing::error!(error = %err, "failed to snapshot displays before overlay");
                return;
            }
        };

        let window_snapshot = Arc::new(windows);
        let display_count = prepared_frames.len();
        let mut reused_count = 0usize;
        let mut opened_count = 0usize;

        // Reuse pooled per-display windows or open new ones while `App` is
        // borrowed, then apply native `NSWindow` frame/level/orderFront OUTSIDE
        // `cx.update` so synchronous AppKit delegate callbacks never collide
        // with GPUI's `App` RefCell borrow.
        let ui_started = Instant::now();
        let mut pending_native_configs = Vec::with_capacity(display_count);
        cx.update(|cx| {
            for (display, phys_size, render_image, display_backdrop) in prepared_frames {
                let display_id = display.id;
                let display_bounds = display.bounds;
                let make_key = display.is_primary;

                if let Some(raw) = registry.try_reuse_window(
                    display,
                    phys_size,
                    &render_image,
                    display_backdrop.as_ref(),
                    &window_snapshot,
                    mode,
                    cx,
                ) {
                    reused_count += 1;
                    pending_native_configs.push((raw, display_bounds, make_key));
                    continue;
                }

                // Cold path (first capture or after display hot-plug/resize):
                // configure GPUI cleanly up front for macOS per-display overlays.
                let bounds = Bounds::new(
                    point(px(0.0), px(0.0)),
                    size(
                        px(display_bounds.width as f32),
                        px(display_bounds.height as f32),
                    ),
                );
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    display_id: Some(DisplayId::new(u64::from(display_id))),
                    titlebar: None,
                    focus: false,
                    show: false,
                    kind: WindowKind::PopUp,
                    is_movable: false,
                    is_resizable: false,
                    is_minimizable: false,
                    inactive_frame_interval: None,
                    low_power_frame_interval: None,
                    thermal_frame_interval: None,
                    window_background: WindowBackgroundAppearance::Transparent,
                    use_display_p3: false,
                    ..WindowOptions::default()
                };

                let reg = registry.clone();
                let pins = pin_registry.clone();
                let cfg = settings.clone();
                let snap = Arc::clone(&window_snapshot);
                let svc = services.clone();
                let mut raw_handle = None;
                let mut weak_view = None;

                match cx.open_window(options, |window, cx| {
                    if let Ok(handle) = HasWindowHandle::window_handle(window) {
                        raw_handle = Some(handle.as_raw());
                    }
                    let view = cx.new(|cx| {
                        let mut v = CaptureOverlayView::new(
                            display,
                            phys_size,
                            render_image,
                            snap,
                            svc,
                            reg,
                            pins,
                            cfg,
                            window,
                            cx,
                        );
                        v.set_display_backdrop(display_backdrop);
                        v.set_mode(mode, cx);
                        v
                    });
                    weak_view = Some(view.downgrade());
                    view
                }) {
                    Ok(handle) => {
                        opened_count += 1;
                        registry.register_with_view(
                            display_id,
                            display_bounds,
                            handle.into(),
                            weak_view,
                            raw_handle,
                        );
                        if let Some(raw) = raw_handle {
                            pending_native_configs.push((raw, display_bounds, make_key));
                        }
                    }
                    Err(err) => {
                        tracing::error!(error = %err, "failed to open per-display overlay window");
                    }
                }
            }
        });
        let open_or_reuse_ms = ui_started.elapsed().as_millis();

        // Tear down any stale pooled windows left over from disconnected or
        // resized monitors: dismiss native handles BEFORE `remove_window()`
        // so the `NSView*` pointer stays valid and outside `cx.update`.
        let stale_overlays = registry.take_inactive();
        if !stale_overlays.is_empty() {
            for entry in &stale_overlays {
                if let Some(raw) = entry.raw_handle() {
                    let _ = services.overlay.dismiss_window(raw);
                }
            }
            cx.update(|cx| {
                registry.remove_inactive(stale_overlays, cx);
            });
        }

        // Order secondary displays first and the primary key display last so
        // macOS deterministically grants key focus to the primary overlay.
        pending_native_configs.sort_by_key(|(_, _, make_key)| *make_key);

        let native_started = Instant::now();
        for (raw_handle, display_bounds, make_key) in pending_native_configs {
            if let Err(err) = services.overlay.configure_window(
                raw_handle,
                OverlayWindowMode::CaptureOverlay {
                    display_bounds,
                    make_key,
                },
            ) {
                tracing::error!(error = %err, "failed to configure native overlay window");
            }
        }
        let native_config_ms = native_started.elapsed().as_millis();

        if registry.is_open()
            && let Err(err) = services.overlay.set_capture_escape_enabled(true)
        {
            tracing::warn!(error = %err, "failed to enable system-wide Esc capture cancel");
        }

        tracing::info!(
            displays = display_count,
            reused = reused_count,
            opened = opened_count,
            capture_ms,
            prepare_img_ms,
            open_or_reuse_ms,
            native_config_ms,
            total_ms = session_started.elapsed().as_millis(),
            "capture overlay ready"
        );
    })
    .detach();
}

/// Silently creates one hidden, zero-texture primary-display overlay window
/// during post-launch idle time and parks it in [`OverlayWindowRegistry`] so
/// even the very first capture hits the warm `NSWindow` + Metal reuse path.
async fn prewarm_primary_overlay_window(
    services: PlatformServices,
    registry: OverlayWindowRegistry,
    pin_registry: PinWindowRegistry,
    settings: SharedSettings,
    cx: &mut gpui_kit::AsyncApp,
) {
    if registry.is_open() {
        return;
    }

    let capturer = Arc::clone(&services.capturer);
    let primary = cx
        .background_executor()
        .spawn(async move {
            capturer
                .list_displays()
                .ok()
                .and_then(|displays| displays.into_iter().find(|d| d.is_primary))
        })
        .await;

    let Some(display) = primary else {
        return;
    };
    if registry.is_open() || registry.has_window_for_display(display.id) {
        return;
    }

    let display_id = display.id;
    let display_bounds = display.bounds;
    let mut raw_handle = None;

    cx.update(|cx| {
        if registry.is_open() || registry.has_window_for_display(display_id) {
            return;
        }
        let bounds = Bounds::new(
            point(px(0.0), px(0.0)),
            size(
                px(display_bounds.width as f32),
                px(display_bounds.height as f32),
            ),
        );
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            display_id: Some(DisplayId::new(u64::from(display_id))),
            titlebar: None,
            focus: false,
            show: false,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            inactive_frame_interval: None,
            low_power_frame_interval: None,
            thermal_frame_interval: None,
            window_background: WindowBackgroundAppearance::Transparent,
            use_display_p3: false,
            ..WindowOptions::default()
        };

        let placeholder = build_render_image_owned_bgra(vec![0, 0, 0, 0], PhysicalSize::new(1, 1));
        let empty_snap = Arc::new(WindowSnapshot::new(Vec::new()));
        let reg = registry.clone();
        let pins = pin_registry.clone();
        let cfg = settings.clone();
        let svc = services.clone();
        let mut weak_view = None;

        match cx.open_window(options, |window, cx| {
            if let Ok(handle) = HasWindowHandle::window_handle(window) {
                raw_handle = Some(handle.as_raw());
            }
            let view = cx.new(|cx| {
                let mut v = CaptureOverlayView::new(
                    display,
                    PhysicalSize::new(1, 1),
                    placeholder,
                    empty_snap,
                    svc,
                    reg,
                    pins,
                    cfg,
                    window,
                    cx,
                );
                v.clear_session_resources(window, cx);
                v
            });
            weak_view = Some(view.downgrade());
            view
        }) {
            Ok(handle) => {
                registry.register_prewarmed(
                    display_id,
                    display_bounds,
                    handle.into(),
                    weak_view,
                    raw_handle,
                );
                tracing::debug!(display_id, "prewarmed hidden primary overlay window");
            }
            Err(err) => {
                tracing::debug!(error = %err, "skipped overlay prewarm");
            }
        }
    });

    if let Some(raw) = raw_handle {
        let _ = services.overlay.hide_window(raw);
    }
}

/// Removes stale `captr-recording-*` and `captr-trimmed-*` temp files older
/// than 24 hours from the OS temp directory (runs once off the main thread on
/// startup so clipboard-kept recordings never accumulate indefinitely).
fn cleanup_stale_recording_temp_files() {
    let max_age = Duration::from_secs(24 * 60 * 60);
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("captr-recording-")
            && !name_str.starts_with("captr-trimmed-")
            && !name_str.starts_with("captr-prebaked-")
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if let Ok(modified) = meta.modified()
            && now.duration_since(modified).unwrap_or_default() >= max_age
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
