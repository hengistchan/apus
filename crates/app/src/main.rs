//! Apus desktop application entry point (NSH v0.11.0 Pure Rust mode).
//!
//! Launches Apus as a macOS menu-bar Accessory app (`ActivationPolicy::Accessory`)
//! using `nsh-platform-macos` (AppKit + Core Animation + CoreText), initializes
//! privacy-respecting diagnostics, reaps stale recording temp files off-thread,
//! and hands control to [`apus_app::apus_root`].

use std::process::ExitCode;

use apus_app::bridge::SharedSettings;
#[cfg(target_os = "macos")]
use apus_app::theme::to_nsh_appearance;

fn main() -> ExitCode {
    if apus_app::is_vision_worker_invocation(std::env::args()) {
        return apus_platform::run_vision_worker();
    }

    apus_app::prepare_process_runtime();

    #[cfg(target_os = "macos")]
    {
        use nsh_platform_macos::{ActivationPolicy, AppOptions, AppSource, Limits, run_app};

        let initial_settings = SharedSettings::process_default().get();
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

    #[cfg(not(target_os = "macos"))]
    {
        tracing::error!("Apus NSH desktop runner currently supports macOS only");
        ExitCode::FAILURE
    }
}
