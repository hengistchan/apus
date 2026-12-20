//! Apus desktop application entry point (NSH v0.10.0 Pure Rust mode).
//!
//! Launches Apus as a macOS menu-bar Accessory app (`ActivationPolicy::Accessory`)
//! using `nsh-platform-macos` (AppKit + Core Animation + CoreText), initializes
//! privacy-respecting diagnostics, reaps stale recording temp files off-thread,
//! and hands control to [`apus_app::apus_root`].

use std::process::ExitCode;
use std::time::Duration;

use apus_app::bridge::SharedSettings;
use apus_app::diagnostics;
#[cfg(target_os = "macos")]
use apus_app::theme::to_nsh_appearance;

fn main() -> ExitCode {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == apus_platform::VISION_WORKER_FLAG)
    {
        return apus_platform::run_vision_worker();
    }

    apus_platform::enable_vision_worker_subprocess();

    let initial_settings = SharedSettings::load_default().get();
    let _diagnostics_guard = diagnostics::init(initial_settings.diagnostics_enabled);

    // Reap stale recording temp files older than 24h off the main thread so
    // `/tmp` never accumulates unbounded `.mp4`/`.gif` archives.
    std::thread::spawn(cleanup_stale_recording_temp_files);

    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos::{ActivationPolicy, AppOptions, AppSource, Limits, run_app};

        let options = AppOptions {
            app_id: "com.apus.app".to_string(),
            title: "Apus".to_string(),
            activation_policy: ActivationPolicy::Accessory,
            keep_alive_on_close: true,
            appearance: to_nsh_appearance(initial_settings.theme),
            limits: Limits::standalone(),
            notifications: true,
            login_item: true,
            ..AppOptions::default()
        };

        let exit = run_app(AppSource::Rust(apus_app::apus_root()), options);
        apus_platform::shutdown_vision_worker();
        exit
    }

    #[cfg(target_os = "windows")]
    {
        // Wired once `nsh-platform-windows` (v0.10.1+) is enabled in Cargo.toml.
        tracing::error!(
            "Apus Windows runner requires enabling nsh-platform-windows in crates/app/Cargo.toml"
        );
        ExitCode::FAILURE
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        tracing::error!("Apus NSH desktop runner currently supports macOS only");
        ExitCode::FAILURE
    }
}

/// Removes stale `apus-recording-*`, `apus-trimmed-*`, and `apus-prebaked-*`
/// temp files older than 24 hours from the OS temp directory.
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
