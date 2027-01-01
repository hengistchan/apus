//! Apus desktop application library powered by NSH v0.11.0 (Pure Rust mode).
//!
//! ## Architecture
//! - [`bridge::AppBridge`]: centralized command, state, and reactive signal
//!   controller wrapping `apus-core` + `apus-platform` (structured cleanly for
//!   future `#[native_module]` TSX bindings).
//! - [`theme`]: semantic monochrome surface tokens, concentric radii, and NSH
//!   appearance helpers.
//! - [`i18n`]: English & Simplified Chinese string catalog.
//! - [`diagnostics`]: privacy-respecting Sentry + rolling local log writer.
//! - Feature window hosts mounted under [`ApusApp`]:
//!   - [`overlay::overlay_host`] (`WindowKind::Overlay` per display)
//!   - [`pin::pin_host`] (`WindowKind::Panel` floating Smart Pins)
//!   - [`scroll::scroll_host`] (Scroll Capture guide + HUD)
//!   - [`recording::recording_host`] (Recording HUD + Effects + Preview)
//!   - [`settings::preferences_host`] (Preferences window)

pub mod bridge;
pub mod diagnostics;
pub mod i18n;
pub mod icons;
pub mod overlay;
pub mod pin;
pub mod recording;
pub mod scroll;
pub mod settings;
pub mod theme;
pub mod ui;
pub mod window_presets;

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use nsh_core::access::Capabilities;
use nsh_core::desktop::{QuitMode, WindowLevel};
use nsh_core::element::desktop::set_quit_mode;
use nsh_core::prelude::{
    Component, IntoElement, NoEvent, ParentElement, Registry, Scope, native_module,
    provide_context, view,
};
use nsh_engine::Root;

use crate::bridge::{AppBridge, SharedSettings};

static PROCESS_RUNTIME_READY: AtomicBool = AtomicBool::new(false);
static DIAGNOSTICS_GUARD: OnceLock<diagnostics::DiagnosticsGuard> = OnceLock::new();

/// Returns `true` when `args` is the isolated `--vision-worker` subprocess.
#[must_use]
pub fn is_vision_worker_invocation<I, S>(args: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut args = args.into_iter();
    let _ = args.next();
    args.next()
        .is_some_and(|arg| arg.as_ref() == apus_platform::VISION_WORKER_FLAG)
}

/// Initializes diagnostics, the Vision OCR worker subprocess, and stale
/// recording temp-file cleanup. Safe to call from both `main.rs` and the
/// NSH runner (`nsh run` / `nsh package`), which skip `main.rs`.
pub fn prepare_process_runtime() {
    if PROCESS_RUNTIME_READY.swap(true, Ordering::SeqCst) {
        return;
    }
    apus_platform::enable_vision_worker_subprocess();
    let initial_settings = SharedSettings::process_default().get();
    let guard = diagnostics::init(initial_settings.diagnostics_enabled);
    let _ = DIAGNOSTICS_GUARD.set(guard);
    std::thread::spawn(cleanup_stale_recording_temp_files);
}

/// Runs the Vision worker loop and exits when this process was spawned with
/// `--vision-worker`. Used by the NSH-generated runner, which does not go
/// through `main.rs`.
pub fn exit_if_vision_worker() {
    if std::env::args()
        .nth(1)
        .is_some_and(|arg| arg == apus_platform::VISION_WORKER_FLAG)
    {
        let code = apus_platform::run_vision_worker();
        std::process::exit(i32::from(code != std::process::ExitCode::SUCCESS));
    }
}

/// Removes stale `apus-recording-*`, `apus-trimmed-*`, `apus-gif-export-*`,
/// and legacy `apus-prebaked-*` temp files older than 24 hours from the OS
/// temp directory.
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
        if !name_str.starts_with("apus-recording-")
            && !name_str.starts_with("apus-trimmed-")
            && !name_str.starts_with("apus-gif-export-")
            && !name_str.starts_with("apus-prebaked-")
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

/// The app's UI set. `nsh run` / `nsh package` require this at the crate root.
#[native_module("apus/native")]
fn native(registry: &mut Registry) {
    exit_if_vision_worker();
    prepare_process_runtime();
    registry.register::<ApusApp>();
}

/// Root NSH component for the standalone Apus desktop application.
///
/// Runs as a macOS menu-bar Accessory app with explicit quit lifecycle and
/// mounts all reactive window hosts (overlay, pins, scroll, recording,
/// preferences) in a single shared reactive graph.
pub struct ApusApp;

/// Hard cap (64 MiB instead of NSH's default 256 MiB) for NSH's process-wide
/// decoded image `MemoryCache` so closed overlays, pins, and previews cannot
/// leave hundreds of megabytes of `CGImage`/CA backing stores resident.
const APUS_IMAGE_CACHE_LIMIT_BYTES: usize = 64 * 1024 * 1024;

impl Component for ApusApp {
    type Props = ();
    type Event = NoEvent;

    fn view(_props: (), _cx: Scope<Self::Event>) -> impl IntoElement {
        exit_if_vision_worker();
        prepare_process_runtime();
        set_quit_mode(QuitMode::Explicit);
        nsh_core::image::budget().set_limit(APUS_IMAGE_CACHE_LIMIT_BYTES);

        let bridge = AppBridge::new();
        bridge.bootstrap_shell();
        provide_context(bridge.clone());

        view()
            .child(overlay::overlay_host(bridge.clone()))
            .child(pin::pin_host(bridge.clone()))
            .child(scroll::scroll_host(bridge.clone()))
            .child(recording::recording_host(bridge.clone()))
            .child(settings::preferences_host(bridge))
    }
}

/// Builds the NSH [`Root`] for [`ApusApp`] with Apus's app id and capabilities.
#[must_use]
pub fn apus_root() -> Root {
    let mut capabilities = Capabilities::all();
    // Grant read access to the OS temp directory so NSH's native `video()`
    // element (`AVPlayerLayer`) can stream recorded temp `.mp4` files.
    let temp_dir = std::env::temp_dir();
    if let Some(s) = temp_dir.to_str() {
        capabilities.fs.read.push(s.to_string());
    }
    if let Ok(canon) = std::fs::canonicalize(&temp_dir)
        && let Some(s) = canon.to_str()
        && !capabilities.fs.read.iter().any(|existing| existing == s)
    {
        capabilities.fs.read.push(s.to_string());
    }
    if let Some(windows) = capabilities.windows.as_mut() {
        windows.overlay = true;
        windows.levels = vec![
            WindowLevel::Normal,
            WindowLevel::Floating,
            WindowLevel::AboveDock,
            WindowLevel::ScreenSaver,
        ];
    }
    Root::new::<ApusApp>(|| ())
        .app_id("com.apus.app")
        .url_schemes(["apus"])
        .capabilities(capabilities)
}

#[cfg(test)]
mod tests {
    use nsh_core::access::Access;
    use nsh_core::desktop::{WindowKind, WindowLevel};

    use super::apus_root;

    #[test]
    fn apus_root_grants_overlay_and_desktop_capabilities() {
        let root = apus_root();
        let caps = root
            .capabilities_ref()
            .expect("apus_root must explicitly declare capabilities")
            .clone();
        let access = Access {
            declared: caps,
            granted: None,
        };
        assert!(access.allows_application());
        assert!(access.allows_clipboard());
        assert!(access.allows_picker());
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::interactive_overlay(true),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::passive_hud_overlay(WindowLevel::AboveDock),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Overlay,
                    &crate::window_presets::passive_hud_overlay(WindowLevel::ScreenSaver),
                    0,
                )
                .is_ok()
        );
        assert!(
            access
                .check_window(
                    WindowKind::Panel,
                    &crate::window_presets::floating_panel(true),
                    0,
                )
                .is_ok()
        );
        // Verify NSH native `video()` can read recorded temp `.mp4` files.
        let temp_mp4 = std::env::temp_dir().join("apus-caps-video-test.mp4");
        let _ = std::fs::write(&temp_mp4, b"test");
        let files = nsh_core::access::MediaFiles::new(
            &access,
            None,
            &nsh_core::access::TrustedPaths::default(),
            true,
        );
        let temp_mp4_str = temp_mp4.to_string_lossy();
        let granted_url = access
            .media_url(&temp_mp4_str, None, Some(&files))
            .map(std::borrow::Cow::into_owned);
        let _ = std::fs::remove_file(&temp_mp4);
        assert!(
            granted_url.is_some(),
            "apus_root must grant fs.read for temp dir recording previews: {}",
            temp_mp4.display()
        );
    }

    #[test]
    fn apus_root_claims_the_apus_url_scheme() {
        let root = apus_root();
        assert_eq!(root.url_schemes_ref(), ["apus"]);
    }

    #[test]
    fn vision_worker_flag_is_detected_from_process_args() {
        assert!(super::is_vision_worker_invocation([
            "apus",
            apus_platform::VISION_WORKER_FLAG
        ]));
        assert!(!super::is_vision_worker_invocation(["apus"]));
        assert!(!super::is_vision_worker_invocation([
            "apus",
            "--not-a-worker"
        ]));
    }
}
