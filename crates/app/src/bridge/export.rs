//! Clipboard copy, file dialogs, multi-format auto-save, readable timestamped
//! filename formatting, and system notifications.

use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use apus_core::capture::{RecentCapture, RecentCaptureKind};
use apus_core::coords::PhysicalSize;
use apus_core::settings::{DEFAULT_FILENAME_TEMPLATE, ImageExportFormat, format_filename};
use nsh_core::file_dialog::{FileFilter, OpenDialog, SaveDialog};
use nsh_core::notifications::{Notification, NotificationPermission};
use nsh_core::prelude::{
    blocking, notification_permission, pick_paths, pick_save_path, request_notification_permission,
    set_clipboard_text, show_notification, try_os,
};

use super::AppBridge;

/// Returns the UTC offset in seconds used when formatting local capture filenames.
///
/// Always returns `0` (UTC) in pure-safe Rust so `apus-app` avoids FFI calls
/// to `libc::localtime_r` and avoids spawning a shell/subprocess on every
/// save. A future `apus-platform` helper can supply the live OS timezone offset.
#[must_use]
pub fn local_utc_offset_secs() -> i32 {
    0
}

/// Builds a readable timestamped filename (`"<prefix>-YYYY-MM-DD-HH-MM-SS.<ext>"`).
#[must_use]
pub fn timestamp_filename(prefix: &str, ext: &str) -> String {
    let ts = current_unix_secs();
    format_filename(
        DEFAULT_FILENAME_TEMPLATE,
        prefix,
        ext,
        ts,
        local_utc_offset_secs(),
    )
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn unique_path_for_filename(dir: &Path, filename: String, ext: &str) -> PathBuf {
    let ext = ext.trim_start_matches('.');
    let first = dir.join(&filename);
    if !first.exists() {
        return first;
    }
    let stem = filename
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(&filename);
    for n in 2_u32..=999 {
        let candidate = dir.join(format!("{stem}-{n}.{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

impl AppBridge {
    /// Formats a capture filename using the user's `filename_template` setting
    /// and [`local_utc_offset_secs`].
    #[must_use]
    pub fn format_capture_filename(&self, prefix: &str, ext: &str) -> String {
        let template = self.shared_settings.snapshot().filename_template;
        let ts = current_unix_secs();
        format_filename(&template, prefix, ext, ts, local_utc_offset_secs())
    }

    /// Shows a concise desktop notification via NSH when running in a real OS
    /// session with an active reactive [`Owner`](nsh_core::prelude::Owner).
    ///
    /// Skips cleanly in headless tests or when notification permission is
    /// denied/unavailable.
    pub fn notify(&self, id: &str, title: &str, body: &str) {
        self.notify_with_sound(id, title, body, true);
    }

    fn notify_with_sound(&self, id: &str, title: &str, body: &str, silent: bool) {
        if self.services.is_none() || try_os().is_none() || !self.owner.is_live() {
            return;
        }
        let notification = Notification::new(id, title, body).silent(silent);
        self.spawn_detached(async move {
            let mut perm = notification_permission().await;
            if perm == NotificationPermission::Default {
                perm = request_notification_permission().await;
            }
            if perm == NotificationPermission::Granted {
                let _ = show_notification(notification).await;
            }
        });
    }

    /// Copies plain UTF-8 text to the system clipboard via NSH's built-in clipboard API.
    pub fn copy_text(&self, text: impl Into<String>) {
        drop(set_clipboard_text(text));
    }

    /// Copies a raw straight RGBA8 image directly to the system clipboard via
    /// `apus-platform` (`NSPasteboard`, avoiding temp-file PNG round-trips).
    pub fn copy_rgba_image(&self, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
        self.copy_rgba_image_with_scale(width, height, rgba, 1.0)
    }

    /// Copies a raw straight RGBA8 image directly to the system clipboard with
    /// `pHYs` DPI metadata matching `scale_factor` (e.g. `144 DPI` at `2.0`).
    pub fn copy_rgba_image_with_scale(
        &self,
        width: u32,
        height: u32,
        rgba: &[u8],
        scale_factor: f64,
    ) -> Result<(), String> {
        let Some(services) = &self.services else {
            return Err("platform services unavailable".to_string());
        };
        let color_profile = self.shared_settings.snapshot().color_profile;
        services
            .clipboard
            .write_image_rgba_with_profile(
                rgba,
                PhysicalSize::new(width, height),
                scale_factor,
                color_profile,
            )
            .map_err(|err| {
                let msg = err.to_string();
                self.notify_with_sound(
                    "apus.copy.error",
                    "Apus",
                    &format!("Failed to copy image: {msg}"),
                    false,
                );
                msg
            })
    }

    /// Prompts the user for a destination path using NSH's native Save Dialog.
    pub async fn prompt_save_file(
        &self,
        default_name: &str,
        filter_name: &str,
        extensions: &[&str],
    ) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        let dialog = SaveDialog::new()
            .directory(dir)
            .file_name(default_name)
            .filter(FileFilter::new(filter_name, extensions.iter().copied()));
        pick_save_path(dialog).await
    }

    /// Prompts the user to pick a directory using NSH's native Open Dialog.
    pub async fn prompt_pick_folder(&self) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        let dialog = OpenDialog::folders().directory(dir);
        let picked = pick_paths(dialog).await?;
        Ok(picked.and_then(|mut list| list.pop()))
    }

    /// Resolves a unique PNG path inside [`SharedSettings::save_directory`],
    /// spawns off-thread PNG encoding, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_png(&self, prefix: &str, size: PhysicalSize, rgba: Arc<[u8]>) -> PathBuf {
        self.save_rgba_auto_png_with_scale(prefix, size, 1.0, rgba)
    }

    /// Resolves a unique PNG path inside [`SharedSettings::save_directory`],
    /// spawns off-thread PNG encoding with `pHYs` DPI metadata matching
    /// `scale_factor`, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_png_with_scale(
        &self,
        prefix: &str,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        self.save_rgba_auto_with_format(prefix, ImageExportFormat::Png, size, scale_factor, rgba)
    }

    /// Resolves a unique path inside [`SharedSettings::save_directory`] using the
    /// user's configured `save_format`, `jpeg_quality`, and `filename_template`,
    /// spawns off-thread encoding, records the entry in recent captures, and
    /// returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_image(
        &self,
        prefix: &str,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        let format = self.shared_settings.snapshot().save_format;
        self.save_rgba_auto_with_format(prefix, format, size, scale_factor, rgba)
    }

    fn save_rgba_auto_with_format(
        &self,
        prefix: &str,
        format: ImageExportFormat,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        let snapshot = self.shared_settings.snapshot();
        let dir = self.shared_settings.save_directory();
        let ext = format.extension();
        let filename = self.format_capture_filename(prefix, ext);
        let path = unique_path_for_filename(&dir, filename, ext);
        let path_str = path.to_string_lossy().into_owned();
        let color_profile = snapshot.color_profile;
        let jpeg_quality = snapshot.jpeg_quality;
        let notify_on_success = snapshot.save_notifications;

        self.record_recent_capture(RecentCapture {
            path: path_str.clone(),
            kind: RecentCaptureKind::Screenshot,
            timestamp_unix_secs: current_unix_secs(),
            width: size.width,
            height: size.height,
        });

        let (tx, rx) = mpsc::sync_channel::<Result<(), String>>(1);
        let path_bg = path.clone();
        std::thread::spawn(move || {
            let result = match format {
                ImageExportFormat::Png => apus_platform::save_rgba_as_png_with_profile(
                    &rgba,
                    size,
                    scale_factor,
                    color_profile,
                    &path_bg,
                ),
                ImageExportFormat::Jpeg => apus_platform::save_rgba_as_jpeg(
                    &rgba,
                    size,
                    jpeg_quality,
                    scale_factor,
                    &path_bg,
                ),
                ImageExportFormat::Webp => apus_platform::save_rgba_as_webp(
                    &rgba,
                    size,
                    jpeg_quality,
                    scale_factor,
                    &path_bg,
                ),
            };
            match result {
                Ok(()) => {
                    tracing::info!(
                        format = format.id(),
                        path = %path_bg.display(),
                        width = size.width,
                        height = size.height,
                        "saved image"
                    );
                    let _ = tx.send(Ok(()));
                }
                Err(err) => {
                    let msg = err.to_string();
                    tracing::error!(
                        format = format.id(),
                        error = %msg,
                        path = %path_bg.display(),
                        "failed to save image"
                    );
                    let _ = tx.send(Err(msg));
                }
            }
        });

        if self.services.is_some() && try_os().is_some() && self.owner.is_live() {
            let bridge = self.clone();
            let display_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_string();
            self.spawn_detached(async move {
                let Ok(Ok(outcome)) = blocking(move || rx.recv()).await else {
                    return;
                };
                match outcome {
                    Ok(()) => {
                        if notify_on_success {
                            bridge.notify("apus.save.ok", "Apus", &format!("Saved {display_name}"));
                        }
                    }
                    Err(msg) => {
                        bridge.remove_recent_capture(&path_str);
                        bridge.notify_with_sound(
                            "apus.save.error",
                            "Apus",
                            &format!("Failed to save {display_name}: {msg}"),
                            false,
                        );
                    }
                }
            });
        }

        path
    }
}
