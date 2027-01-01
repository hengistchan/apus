//! Clipboard copy, file dialogs, multi-format auto-save, readable timestamped
//! filename formatting, and system notifications.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::time::{SystemTime, UNIX_EPOCH};

use apus_core::capture::{RecentCapture, RecentCaptureKind};
use apus_core::coords::PhysicalSize;
use apus_core::settings::{
    CaptureColorProfile, DEFAULT_FILENAME_TEMPLATE, ImageExportFormat, format_filename,
};
use nsh_core::file_dialog::FileFilter;
use nsh_core::notifications::{Notification, NotificationPermission};
use nsh_core::prelude::{
    blocking, file_dialog, notification_permission, request_notification_permission,
    set_clipboard_text, show_notification, try_os,
};

use super::AppBridge;
use crate::i18n::{fmt_notify_save_failed, fmt_notify_saved, strings};

/// Maximum numbered suffix (`-2`..`-999`) tried before switching to a
/// PID + nanosecond + sequence fallback filename.
const MAX_COLLISION_SUFFIX: u32 = 999;

static IN_FLIGHT_SAVE_PATHS: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
static SAVE_RESERVATION_SEQ: AtomicU64 = AtomicU64::new(1);

fn in_flight_save_paths() -> &'static Mutex<HashSet<PathBuf>> {
    IN_FLIGHT_SAVE_PATHS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// RAII reservation keeping a destination path out of contention across
/// concurrent save calls until the writer publishes atomically or drops on
/// error/unwind.
///
/// Staging happens in a sibling `.apus-save-{pid}-{seq}.tmp` file and
/// publishing uses atomic `hard_link` (falling back to `create_new(true)`
/// copy), so no 0-byte placeholder is ever created at [`Self::path`].
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SavePathReservation {
    path: PathBuf,
}

impl SavePathReservation {
    #[must_use]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// Destination policy for saving an exported RGBA image.
pub(crate) enum SaveTarget {
    /// User explicitly picked this path in an OS Save Dialog.
    ///
    /// No reservation is held across the interactive prompt because the user
    /// controls dialog timing and may explicitly confirm replacing an existing
    /// file; oversized WebP → PNG fallback still switches to a collision-free
    /// non-overwriting `.png` path.
    Chosen(PathBuf),
    /// Collision-free automatic/fallback path in `dir` derived from `filename`,
    /// holding a [`SavePathReservation`] across atomic write and retrying if
    /// an external process races to create the same path.
    Unique { dir: PathBuf, filename: String },
    /// Pre-reserved collision-free path held across async dispatch; retries
    /// with a fresh reservation if an external process races the publish.
    Reserved {
        reservation: SavePathReservation,
        dir: PathBuf,
        filename: String,
    },
}

/// Maximum retries when an external process creates a file at the reserved
/// path between our `exists()` check and atomic publish.
const MAX_EXTERNAL_RACE_RETRIES: usize = 16;

/// Distinguishes destination collisions (safe to retry with a new reserved
/// path) from fatal encoding/IO failures.
#[derive(Debug)]
enum WriteImageError {
    AlreadyExists(String),
    Other(String),
}

#[cfg(test)]
impl WriteImageError {
    fn into_message(self) -> String {
        match self {
            Self::AlreadyExists(msg) | Self::Other(msg) => msg,
        }
    }
}

impl Drop for SavePathReservation {
    fn drop(&mut self) {
        let mut set = in_flight_save_paths()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set.remove(&self.path);
    }
}

/// RAII guard removing a temporary staging file if final atomic linking fails
/// or the writer thread unwinds early.
struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, active: true }
    }

    fn disarm(mut self) {
        self.active = false;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Returns the local system UTC offset in seconds used when formatting capture
/// filenames (delegating to [`apus_platform::local_utc_offset_secs`]).
#[must_use]
pub fn local_utc_offset_secs() -> i32 {
    apus_platform::local_utc_offset_secs()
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

fn current_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

/// Resolves the effective image export format before reserving a destination
/// path so oversized WebP images switch to `.png` up front.
///
/// Returns `(effective_format, fell_back_to_png)`.
#[must_use]
pub(crate) fn resolve_effective_export_format(
    format: ImageExportFormat,
    size: PhysicalSize,
    jpeg_quality: u8,
) -> (ImageExportFormat, bool) {
    if format == ImageExportFormat::Webp
        && !apus_platform::webp_dimensions_supported(size, jpeg_quality)
    {
        (ImageExportFormat::Png, true)
    } else {
        (format, false)
    }
}

pub(crate) fn reserve_unique_path(dir: &Path, filename: &str, ext: &str) -> SavePathReservation {
    reserve_unique_path_with_limit(dir, filename, ext, MAX_COLLISION_SUFFIX)
}

fn strip_extension_ignore_ascii_case<'a>(filename: &'a str, ext: &str) -> &'a str {
    let ext = ext.trim_start_matches('.');
    if ext.is_empty() {
        return filename;
    }
    if let Some(dot_idx) = filename.rfind('.')
        && filename[dot_idx + 1..].eq_ignore_ascii_case(ext)
    {
        return &filename[..dot_idx];
    }
    filename
}

pub(crate) fn reserve_unique_path_with_limit(
    dir: &Path,
    filename: &str,
    ext: &str,
    max_suffix: u32,
) -> SavePathReservation {
    let ext = ext.trim_start_matches('.');
    let stem = strip_extension_ignore_ascii_case(filename, ext);

    let mut set = in_flight_save_paths()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    let first = dir.join(filename);
    if !set.contains(&first) && !first.exists() {
        set.insert(first.clone());
        return SavePathReservation { path: first };
    }

    for n in 2_u32..=max_suffix {
        let candidate = dir.join(format!("{stem}-{n}.{ext}"));
        if !set.contains(&candidate) && !candidate.exists() {
            set.insert(candidate.clone());
            return SavePathReservation { path: candidate };
        }
    }

    let pid = std::process::id();
    let nanos = current_unix_nanos();
    loop {
        let seq = SAVE_RESERVATION_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!("{stem}-{pid}-{nanos}-{seq}.{ext}"));
        if !set.contains(&candidate) && !candidate.exists() {
            set.insert(candidate.clone());
            return SavePathReservation { path: candidate };
        }
    }
}

/// Copies `src` to `dest` without overwriting an existing file by creating
/// `dest` atomically with `O_CREAT | O_EXCL` (`create_new(true)`). Removes the
/// newly created `dest` via [`TempFileGuard`] if copying or flushing fails.
fn copy_no_overwrite(src: &Path, dest: &Path) -> Result<(), WriteImageError> {
    use std::io::Write;

    let mut dst_file = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dest)
    {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(WriteImageError::AlreadyExists(format!(
                "destination already exists: {}",
                dest.display()
            )));
        }
        Err(err) => return Err(WriteImageError::Other(err.to_string())),
    };
    let dst_guard = TempFileGuard::new(dest.to_path_buf());
    let mut src_file =
        std::fs::File::open(src).map_err(|err| WriteImageError::Other(err.to_string()))?;
    std::io::copy(&mut src_file, &mut dst_file)
        .map_err(|err| WriteImageError::Other(err.to_string()))?;
    dst_file
        .flush()
        .map_err(|err| WriteImageError::Other(err.to_string()))?;
    dst_file
        .sync_all()
        .map_err(|err| WriteImageError::Other(err.to_string()))?;
    dst_guard.disarm();
    Ok(())
}

/// Encodes `rgba` into a sibling temporary file and publishes it atomically at
/// `dest` via `hard_link` (falling back to `create_new(true)` copy on
/// filesystems that reject hard links) so an existing file is never silently
/// overwritten and no 0-byte placeholder is ever left behind on failure.
///
/// Callers must resolve oversized WebP → PNG fallback with
/// [`resolve_effective_export_format`] before calling this function so `dest`
/// already carries the true output extension.
fn write_image_no_overwrite(
    format: ImageExportFormat,
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
    color_profile: CaptureColorProfile,
    jpeg_quality: u8,
    dest: &Path,
) -> Result<(), WriteImageError> {
    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let pid = std::process::id();
    let seq = SAVE_RESERVATION_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(".apus-save-{pid}-{seq}.tmp");
    let tmp_path = parent.join(tmp_name);
    let tmp_guard = TempFileGuard::new(tmp_path.clone());

    let encode_res = match format {
        ImageExportFormat::Png => apus_platform::save_rgba_as_png_with_profile(
            rgba,
            size,
            scale_factor,
            color_profile,
            &tmp_path,
        ),
        ImageExportFormat::Jpeg => apus_platform::save_rgba_as_jpeg_with_profile(
            rgba,
            size,
            jpeg_quality,
            scale_factor,
            color_profile,
            &tmp_path,
        ),
        ImageExportFormat::Webp => {
            if !apus_platform::webp_dimensions_supported(size, jpeg_quality) {
                return Err(WriteImageError::Other(
                    "WebP dimensions exceed limit; resolve fallback format before writing"
                        .to_string(),
                ));
            }
            apus_platform::save_rgba_as_webp_with_profile(
                rgba,
                size,
                jpeg_quality,
                scale_factor,
                color_profile,
                &tmp_path,
            )
        }
    };
    encode_res.map_err(|err| WriteImageError::Other(err.to_string()))?;

    // Atomically link tmp -> dest without overwriting any pre-existing file.
    match std::fs::hard_link(&tmp_path, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(&tmp_path);
            tmp_guard.disarm();
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(WriteImageError::AlreadyExists(format!(
                "destination already exists: {}",
                dest.display()
            )))
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::Unsupported | std::io::ErrorKind::PermissionDenied
            ) =>
        {
            copy_no_overwrite(&tmp_path, dest)
        }
        Err(err) => Err(WriteImageError::Other(err.to_string())),
    }
}

/// Allocates a unique sibling staging file path inside `dir` for atomic
/// multi-step exports (e.g. trimmed MP4 recordings).
#[must_use]
pub(crate) fn next_staging_temp_path(dir: &Path, prefix: &str, ext: &str) -> PathBuf {
    let pid = std::process::id();
    let seq = SAVE_RESERVATION_SEQ.fetch_add(1, Ordering::Relaxed);
    let ext = ext.trim_start_matches('.');
    dir.join(format!("{prefix}-{pid}-{seq}.{ext}"))
}

fn link_or_copy_no_overwrite(src: &Path, dest: &Path) -> Result<(), WriteImageError> {
    match std::fs::hard_link(src, dest) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(WriteImageError::AlreadyExists(format!(
                "destination already exists: {}",
                dest.display()
            )))
        }
        Err(err)
            if matches!(
                err.kind(),
                std::io::ErrorKind::Unsupported
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::CrossesDevices
            ) || err.raw_os_error() == Some(18) =>
        {
            copy_no_overwrite(src, dest)
        }
        Err(err) => Err(WriteImageError::Other(err.to_string())),
    }
}

/// Publishes an existing staged file (`src`) to a unique non-overwriting path
/// inside `dir` while holding `initial_reservation` live across the entire
/// link/copy operation, retrying with fresh reservations if an external writer
/// races the destination.
///
/// Removes `src` only after the published destination is safely on disk.
pub(crate) fn publish_file_no_overwrite(
    src: &Path,
    dir: &Path,
    filename: &str,
    ext: &str,
    mut initial_reservation: Option<Arc<SavePathReservation>>,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|err| err.to_string())?;
    for attempt in 0..=MAX_EXTERNAL_RACE_RETRIES {
        let reservation = match initial_reservation.take() {
            Some(res) => res,
            None => Arc::new(reserve_unique_path(dir, filename, ext)),
        };
        let saved_path = reservation.path().to_path_buf();
        match link_or_copy_no_overwrite(src, &saved_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(src);
                drop(reservation);
                return Ok(saved_path);
            }
            Err(WriteImageError::AlreadyExists(msg)) => {
                drop(reservation);
                if attempt == MAX_EXTERNAL_RACE_RETRIES {
                    return Err(msg);
                }
            }
            Err(WriteImageError::Other(msg)) => {
                drop(reservation);
                return Err(msg);
            }
        }
    }
    Err("exhausted unique save path retries".to_string())
}

/// Publishes an existing staged file (`src`) to a user-chosen destination
/// (`dest`, e.g. from Save As), using fast same-volume `rename` with a
/// cross-volume `copy` fallback.
pub(crate) fn publish_file_chosen(src: &Path, dest: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
    }
    if std::fs::rename(src, dest).is_ok() {
        return Ok(dest.to_path_buf());
    }
    std::fs::copy(src, dest).map_err(|err| err.to_string())?;
    let _ = std::fs::remove_file(src);
    Ok(dest.to_path_buf())
}

/// Saves `rgba` with `format` according to `target`.
///
/// For [`SaveTarget::Unique`], [`SaveTarget::Reserved`], and oversized
/// WebP → PNG fallback on [`SaveTarget::Chosen`], holds a
/// [`SavePathReservation`] across the staging + atomic publish sequence and
/// retries with a new unique path if an external process creates a colliding
/// file in between.
///
/// Returns `(saved_path, fell_back_to_png)`.
pub(crate) fn save_rgba_to_target(
    rgba: &[u8],
    size: PhysicalSize,
    scale_factor: f64,
    format: ImageExportFormat,
    jpeg_quality: u8,
    color_profile: CaptureColorProfile,
    target: SaveTarget,
) -> Result<(PathBuf, bool), String> {
    let (effective_format, fell_back_to_png) =
        resolve_effective_export_format(format, size, jpeg_quality);
    let ext = effective_format.extension();

    let (dir, filename, mut next_reservation): (PathBuf, String, Option<SavePathReservation>) =
        match target {
            SaveTarget::Chosen(dest) if fell_back_to_png => {
                let png_candidate = dest.with_extension("png");
                let parent = match png_candidate.parent() {
                    Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                    _ => PathBuf::from("."),
                };
                let name = png_candidate
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("image.png")
                    .to_string();
                (parent, name, None)
            }
            SaveTarget::Chosen(dest) => {
                if let Some(parent) = dest.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent).map_err(|err| err.to_string())?;
                }
                match effective_format {
                    ImageExportFormat::Png => apus_platform::save_rgba_as_png_with_profile(
                        rgba,
                        size,
                        scale_factor,
                        color_profile,
                        &dest,
                    ),
                    ImageExportFormat::Jpeg => apus_platform::save_rgba_as_jpeg_with_profile(
                        rgba,
                        size,
                        jpeg_quality,
                        scale_factor,
                        color_profile,
                        &dest,
                    ),
                    ImageExportFormat::Webp => apus_platform::save_rgba_as_webp_with_profile(
                        rgba,
                        size,
                        jpeg_quality,
                        scale_factor,
                        color_profile,
                        &dest,
                    ),
                }
                .map_err(|err| err.to_string())?;
                return Ok((dest, false));
            }
            SaveTarget::Unique { dir, filename } => {
                let name = if fell_back_to_png {
                    let stem = strip_extension_ignore_ascii_case(&filename, format.extension());
                    format!("{stem}.{ext}")
                } else {
                    filename
                };
                (dir, name, None)
            }
            SaveTarget::Reserved {
                reservation,
                dir,
                filename,
            } => {
                if fell_back_to_png {
                    drop(reservation);
                    let stem = strip_extension_ignore_ascii_case(&filename, format.extension());
                    (dir, format!("{stem}.{ext}"), None)
                } else {
                    (dir, filename, Some(reservation))
                }
            }
        };

    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    for attempt in 0..=MAX_EXTERNAL_RACE_RETRIES {
        let reservation = match next_reservation.take() {
            Some(res) => res,
            None => reserve_unique_path(&dir, &filename, ext),
        };
        let saved_path = reservation.path().to_path_buf();
        match write_image_no_overwrite(
            effective_format,
            rgba,
            size,
            scale_factor,
            color_profile,
            jpeg_quality,
            &saved_path,
        ) {
            Ok(()) => {
                drop(reservation);
                return Ok((saved_path, fell_back_to_png));
            }
            Err(WriteImageError::AlreadyExists(msg)) => {
                drop(reservation);
                if attempt == MAX_EXTERNAL_RACE_RETRIES {
                    return Err(msg);
                }
            }
            Err(WriteImageError::Other(msg)) => {
                drop(reservation);
                return Err(msg);
            }
        }
    }
    Err("exhausted unique save path retries".to_string())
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
    /// session with an active reactive [`Owner`](nsh_core::prelude::Owner) and
    /// notification permission already granted.
    ///
    /// Never prompts for notification permission from background code; call
    /// [`Self::request_notifications_if_default`] only from an explicit user
    /// action such as toggling notifications ON in Preferences.
    pub fn notify(&self, id: &str, title: &str, body: &str) {
        self.notify_with_sound(id, title, body, true);
    }

    fn notify_with_sound(&self, id: &str, title: &str, body: &str, silent: bool) {
        if self.services.is_none() || try_os().is_none() || !self.owner.is_live() {
            return;
        }
        let notification = Notification::new(id, title, body).silent(silent);
        self.spawn_detached(async move {
            if notification_permission().await == NotificationPermission::Granted {
                let _ = show_notification(notification).await;
            }
        });
    }

    /// Requests OS notification permission if its current status is `Default`.
    ///
    /// Must only be invoked in response to an explicit user toggle ON in Preferences.
    pub fn request_notifications_if_default(&self) {
        if self.services.is_none() || try_os().is_none() || !self.owner.is_live() {
            return;
        }
        self.spawn_detached(async move {
            if notification_permission().await == NotificationPermission::Default {
                let _ = request_notification_permission().await;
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
    ///
    /// Returns `Err(String)` without emitting notifications because callers
    /// invoke this on `blocking()` worker threads where UI notification APIs
    /// are unavailable; callers should surface errors on the engine thread.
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
            .map_err(|err| err.to_string())
    }

    /// Prompts the user for a destination path using NSH's native Save Dialog.
    pub async fn prompt_save_file(
        &self,
        default_name: &str,
        filter_name: &str,
        extensions: &[&str],
    ) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        file_dialog()
            .directory(dir)
            .file_name(default_name)
            .filter(FileFilter::new(filter_name, extensions.iter().copied()))
            .save_file()
            .await
    }

    /// Prompts the user to pick a directory using NSH's native Open Dialog.
    pub async fn prompt_pick_folder(&self) -> Result<Option<PathBuf>, String> {
        let dir = self.shared_settings.save_directory();
        file_dialog().directory(dir).open_folder().await
    }

    /// Resolves a unique PNG path inside [`super::settings_store::SharedSettings::save_directory`],
    /// spawns off-thread PNG encoding, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_png(&self, prefix: &str, size: PhysicalSize, rgba: Arc<[u8]>) -> PathBuf {
        self.save_rgba_auto_png_with_scale(prefix, size, 1.0, rgba)
    }

    /// Resolves a unique PNG path inside [`super::settings_store::SharedSettings::save_directory`],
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
        self.save_rgba_auto_with_format(
            prefix,
            Some(ImageExportFormat::Png),
            size,
            scale_factor,
            rgba,
        )
    }

    /// Resolves a unique path inside [`super::settings_store::SharedSettings::save_directory`] using the
    /// user's configured `save_format`, `jpeg_quality`, and `filename_template`,
    /// spawns off-thread encoding, records the entry in recent captures after the
    /// write succeeds, and returns the destination path immediately.
    #[must_use]
    pub fn save_rgba_auto_image(
        &self,
        prefix: &str,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        self.save_rgba_auto_with_format(prefix, None, size, scale_factor, rgba)
    }

    fn save_rgba_auto_with_format(
        &self,
        prefix: &str,
        format_override: Option<ImageExportFormat>,
        size: PhysicalSize,
        scale_factor: f64,
        rgba: Arc<[u8]>,
    ) -> PathBuf {
        // Snapshot settings and wall-clock time exactly once per save.
        let snapshot = self.shared_settings.snapshot();
        let ts = current_unix_secs();
        let requested_format = format_override.unwrap_or(snapshot.save_format);
        let color_profile = snapshot.color_profile;
        let jpeg_quality = snapshot.jpeg_quality;
        let (effective_format, fell_back_to_png) =
            resolve_effective_export_format(requested_format, size, jpeg_quality);
        let dir = self.shared_settings.save_directory();
        let ext = effective_format.extension();
        let filename = format_filename(
            &snapshot.filename_template,
            prefix,
            ext,
            ts,
            local_utc_offset_secs(),
        );
        let reservation = reserve_unique_path(&dir, &filename, ext);
        let path = reservation.path().to_path_buf();
        let notify_on_success = snapshot.save_notifications;

        let (tx, rx) = mpsc::sync_channel::<Result<PathBuf, String>>(1);
        let dir_bg = dir.clone();
        let filename_bg = filename.clone();
        std::thread::spawn(move || {
            let mut next_reservation = Some(reservation);
            let mut outcome: Result<PathBuf, String> =
                Err("exhausted unique save path retries".to_string());
            for attempt in 0..=MAX_EXTERNAL_RACE_RETRIES {
                let res = match next_reservation.take() {
                    Some(res) => res,
                    None => reserve_unique_path(&dir_bg, &filename_bg, ext),
                };
                let candidate = res.path().to_path_buf();
                match write_image_no_overwrite(
                    effective_format,
                    &rgba,
                    size,
                    scale_factor,
                    color_profile,
                    jpeg_quality,
                    &candidate,
                ) {
                    Ok(()) => {
                        drop(res);
                        outcome = Ok(candidate);
                        break;
                    }
                    Err(WriteImageError::AlreadyExists(msg)) => {
                        drop(res);
                        if attempt == MAX_EXTERNAL_RACE_RETRIES {
                            outcome = Err(msg);
                            break;
                        }
                    }
                    Err(WriteImageError::Other(msg)) => {
                        drop(res);
                        outcome = Err(msg);
                        break;
                    }
                }
            }
            match &outcome {
                Ok(saved_path) => {
                    tracing::info!(
                        format = effective_format.id(),
                        requested_format = requested_format.id(),
                        fell_back_to_png,
                        path = %saved_path.display(),
                        width = size.width,
                        height = size.height,
                        "saved image"
                    );
                }
                Err(msg) => {
                    tracing::error!(
                        format = effective_format.id(),
                        requested_format = requested_format.id(),
                        error = %msg,
                        path = %dir_bg.join(&filename_bg).display(),
                        "failed to save image"
                    );
                }
            }
            let _ = tx.send(outcome);
        });

        if self.owner.is_live() {
            let bridge = self.clone();
            let fallback_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("image")
                .to_string();
            self.spawn_detached(async move {
                let Ok(Ok(outcome)) = blocking(move || rx.recv()).await else {
                    return;
                };
                if !bridge.owner.is_live() {
                    return;
                }
                let lang = bridge.current_language();
                let t = strings(lang);
                match outcome {
                    Ok(saved_path) => {
                        let saved_str = saved_path.to_string_lossy().into_owned();
                        let display_name = saved_path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or(&fallback_name);
                        bridge.record_recent_capture(RecentCapture {
                            path: saved_str,
                            kind: RecentCaptureKind::Screenshot,
                            timestamp_unix_secs: ts,
                            width: size.width,
                            height: size.height,
                        });
                        if notify_on_success {
                            let body = if fell_back_to_png {
                                format!("{} ({display_name})", t.notify_webp_saved_as_png)
                            } else {
                                fmt_notify_saved(lang, display_name)
                            };
                            bridge.notify("apus.save.ok", t.notify_title, &body);
                        }
                    }
                    Err(msg) => {
                        bridge.notify_with_sound(
                            "apus.save.error",
                            t.notify_title,
                            &fmt_notify_save_failed(lang, &fallback_name, &msg),
                            false,
                        );
                    }
                }
            });
        }

        path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_no_overwrite_is_exclusive_and_cleans_up_on_error() {
        let dir = std::env::temp_dir().join(format!(
            "apus-copy-no-overwrite-{}-{}",
            std::process::id(),
            current_unix_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let src = dir.join("src.bin");
        let dest = dir.join("dest.bin");
        std::fs::write(&src, b"payload").expect("write src");

        // Fresh destination succeeds and copies bytes.
        copy_no_overwrite(&src, &dest).expect("copy to new dest");
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"payload");

        // Existing destination is rejected without overwriting.
        let src2 = dir.join("src2.bin");
        std::fs::write(&src2, b"overwrite").expect("write src2");
        let err = copy_no_overwrite(&src2, &dest)
            .expect_err("must reject existing dest")
            .into_message();
        assert!(err.contains("already exists"), "unexpected error: {err}");
        assert_eq!(std::fs::read(&dest).expect("read dest"), b"payload");

        // Missing source cleans up the newly created destination file.
        let missing = dir.join("missing.bin");
        let failed_dest = dir.join("failed.bin");
        assert!(copy_no_overwrite(&missing, &failed_dest).is_err());
        assert!(!failed_dest.exists(), "partial dest must be removed");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn oversized_webp_fallback_reserves_unique_png_without_overwriting() {
        let dir = std::env::temp_dir().join(format!(
            "apus-webp-fallback-{}-{}",
            std::process::id(),
            current_unix_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let oversized = PhysicalSize::new(16_385, 1);
        assert_eq!(
            resolve_effective_export_format(ImageExportFormat::Webp, oversized, 85),
            (ImageExportFormat::Png, true)
        );
        assert_eq!(
            resolve_effective_export_format(ImageExportFormat::Webp, PhysicalSize::new(32, 32), 85),
            (ImageExportFormat::Webp, false)
        );

        let existing_png = dir.join("shot.png");
        std::fs::write(&existing_png, b"do-not-overwrite").expect("seed existing png");

        let rgba = vec![255_u8; (oversized.width as usize) * (oversized.height as usize) * 4];
        let (saved_path, fell_back) = save_rgba_to_target(
            &rgba,
            oversized,
            1.0,
            ImageExportFormat::Webp,
            85,
            CaptureColorProfile::Srgb,
            SaveTarget::Chosen(dir.join("shot.webp")),
        )
        .expect("oversized webp should save as fallback png");

        assert!(fell_back);
        assert_eq!(saved_path.extension().and_then(|e| e.to_str()), Some("png"));
        assert_ne!(saved_path, existing_png);
        assert_eq!(
            std::fs::read(&existing_png).expect("read existing png"),
            b"do-not-overwrite"
        );
        assert!(saved_path.exists());

        // Direct write_image_no_overwrite rejects unresolved oversized WebP.
        let err = write_image_no_overwrite(
            ImageExportFormat::Webp,
            &rgba,
            oversized,
            1.0,
            CaptureColorProfile::Srgb,
            85,
            &dir.join("raw.webp"),
        )
        .expect_err("unresolved oversized webp must be rejected")
        .into_message();
        assert!(err.contains("fallback format"), "unexpected error: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_save_path_strips_extension_case_insensitively() {
        let dir = std::env::temp_dir().join(format!(
            "apus-case-ext-{}-{}",
            std::process::id(),
            current_unix_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        std::fs::write(dir.join("shot.PNG"), b"existing").expect("seed uppercase PNG");

        let res = reserve_unique_path(&dir, "shot.PNG", "png");
        assert_eq!(res.path(), dir.join("shot-2.png"));
        drop(res);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reserved_target_retries_on_external_collision_and_cleans_up_on_error() {
        let dir = std::env::temp_dir().join(format!(
            "apus-reserved-toctou-{}-{}",
            std::process::id(),
            current_unix_nanos()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");

        // Reserve shot.png, then simulate an external process creating shot.png
        // before save_rgba_to_target publishes.
        let reservation = reserve_unique_path(&dir, "shot.png", "png");
        let raced_path = reservation.path().to_path_buf();
        assert_eq!(raced_path, dir.join("shot.png"));
        std::fs::write(&raced_path, b"external-writer").expect("seed external collision");

        let rgba = vec![255_u8; 4 * 4 * 4];
        let (saved_path, fell_back) = save_rgba_to_target(
            &rgba,
            PhysicalSize::new(4, 4),
            1.0,
            ImageExportFormat::Png,
            90,
            CaptureColorProfile::Srgb,
            SaveTarget::Reserved {
                reservation,
                dir: dir.clone(),
                filename: "shot.png".to_string(),
            },
        )
        .expect("must retry onto a new unique path on external collision");

        assert!(!fell_back);
        assert_eq!(saved_path, dir.join("shot-2.png"));
        assert!(saved_path.exists());
        assert_eq!(
            std::fs::read(&raced_path).expect("read raced file"),
            b"external-writer",
            "external file must never be overwritten"
        );

        // Concurrent in-process reservations never pick the same path and
        // releasing after a failed write leaves no 0-byte placeholder or .tmp.
        let r1 = reserve_unique_path(&dir, "concurrent.png", "png");
        let r2 = reserve_unique_path(&dir, "concurrent.png", "png");
        assert_ne!(r1.path(), r2.path());
        let failed_path = r1.path().to_path_buf();
        let bad_res = save_rgba_to_target(
            &[0_u8; 4], // mismatched byte length for 4x4 RGBA
            PhysicalSize::new(4, 4),
            1.0,
            ImageExportFormat::Png,
            90,
            CaptureColorProfile::Srgb,
            SaveTarget::Reserved {
                reservation: r1,
                dir: dir.clone(),
                filename: "concurrent.png".to_string(),
            },
        );
        assert!(bad_res.is_err());
        assert!(
            !failed_path.exists(),
            "failed save must not leave an empty placeholder at destination"
        );
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

        // Once r1's failed reservation dropped, the path is reusable cleanly.
        let r3 = reserve_unique_path(&dir, "concurrent.png", "png");
        assert_eq!(r3.path(), failed_path);
        drop((r2, r3));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn publish_file_no_overwrite_keeps_reservation_and_retries_on_external_race() {
        let dir = std::env::temp_dir().join(format!(
            "apus-publish-file-no-overwrite-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let src = dir.join("staged-recording.mp4");
        std::fs::write(&src, b"new-recording-payload").expect("write staged recording");

        let res1 = Arc::new(reserve_unique_path(&dir, "Apus-2026.mp4", "mp4"));
        let res2 = reserve_unique_path(&dir, "Apus-2026.mp4", "mp4");
        assert_eq!(res1.path(), dir.join("Apus-2026.mp4"));
        assert_eq!(res2.path(), dir.join("Apus-2026-2.mp4"));

        // External process races and writes `Apus-2026.mp4` before publish runs.
        std::fs::write(res1.path(), b"external-existing-file").expect("simulate external race");

        // Publish must NOT overwrite `Apus-2026.mp4` and must skip `res2` (`-2`)
        // which is still reserved in-flight, landing cleanly on `-3.mp4`.
        let published = publish_file_no_overwrite(&src, &dir, "Apus-2026.mp4", "mp4", Some(res1))
            .expect("publish should retry onto collision-free path");
        assert_eq!(published, dir.join("Apus-2026-3.mp4"));
        assert_eq!(
            std::fs::read(dir.join("Apus-2026.mp4")).expect("read external"),
            b"external-existing-file"
        );
        assert_eq!(
            std::fs::read(&published).expect("read published"),
            b"new-recording-payload"
        );
        assert!(
            !src.exists(),
            "staged source should be removed after publish"
        );

        drop(res2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
