//! Disk-backed thread-safe settings store with atomic writes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use apus_core::settings::AppSettings;

/// Writes `contents` to `path` atomically (temp file in the same directory + rename).
fn write_atomic(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)
}

/// Thread-safe, disk-backed settings container shared across overlay, Smart Pin,
/// scroll, recording, and Preferences views.
#[derive(Clone)]
pub struct SharedSettings {
    inner: Arc<RwLock<AppSettings>>,
    path: Option<PathBuf>,
    /// Monotonic revision of the latest requested write (latest-wins).
    revision: Arc<AtomicU64>,
    /// Coalesces rapid bursts of setting mutations onto a single background writer.
    writer_active: Arc<AtomicBool>,
    /// Serializes background writers so the file is never written concurrently.
    write_lock: Arc<Mutex<()>>,
    /// Last disk persist failure, if the background writer could not save.
    persist_error: Arc<Mutex<Option<String>>>,
}

impl Default for SharedSettings {
    fn default() -> Self {
        Self::in_memory(AppSettings::default())
    }
}

impl SharedSettings {
    /// Creates an in-memory settings store (ideal for headless tests).
    #[must_use]
    pub fn in_memory(settings: AppSettings) -> Self {
        Self {
            inner: Arc::new(RwLock::new(settings)),
            path: None,
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
            persist_error: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns a cloned snapshot of the current settings from any thread.
    #[must_use]
    pub fn snapshot(&self) -> AppSettings {
        self.inner
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Loads persisted settings from the default user config path, falling back
    /// cleanly to [`AppSettings::default`] if the file does not exist yet.
    #[must_use]
    pub fn load_default() -> Self {
        let path = default_config_path();
        let loaded = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|raw| AppSettings::from_config_string(&raw))
            .unwrap_or_default();
        Self {
            inner: Arc::new(RwLock::new(loaded)),
            path,
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
            persist_error: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns a cloned snapshot of the current [`AppSettings`].
    #[must_use]
    pub fn get(&self) -> AppSettings {
        self.inner.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Returns the monotonic revision incremented on every [`Self::update`].
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Mutates settings and persists them to disk if backed by a file path.
    pub fn update(&self, f: impl FnOnce(&mut AppSettings)) -> AppSettings {
        let updated = match self.inner.write() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => return self.get(),
        };
        self.revision.fetch_add(1, Ordering::SeqCst);
        if let Some(path) = &self.path
            && self
                .writer_active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            let inner = Arc::clone(&self.inner);
            let latest = Arc::clone(&self.revision);
            let active = Arc::clone(&self.writer_active);
            let lock = Arc::clone(&self.write_lock);
            let persist_error = Arc::clone(&self.persist_error);
            let path = path.clone();
            std::thread::spawn(move || {
                let _guard = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                loop {
                    let target_rev = latest.load(Ordering::SeqCst);
                    let contents = inner
                        .read()
                        .map(|g| g.to_config_string())
                        .unwrap_or_default();
                    if !contents.is_empty() {
                        match write_atomic(&path, &contents) {
                            Ok(()) => {
                                if let Ok(mut slot) = persist_error.lock() {
                                    *slot = None;
                                }
                            }
                            Err(err) => {
                                tracing::error!(
                                    error = %err,
                                    path = %path.display(),
                                    "failed to persist Apus settings"
                                );
                                if let Ok(mut slot) = persist_error.lock() {
                                    *slot = Some(err.to_string());
                                }
                            }
                        }
                    }
                    if latest.load(Ordering::SeqCst) == target_rev {
                        active.store(false, Ordering::Release);
                        if latest.load(Ordering::SeqCst) == target_rev
                            || active
                                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                                .is_err()
                        {
                            break;
                        }
                    }
                }
            });
        }
        updated
    }

    /// Takes the latest settings persist error, if the background writer failed.
    #[must_use]
    pub fn take_persist_error(&self) -> Option<String> {
        self.persist_error
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    /// Resolves the active destination directory for saved screenshots and recordings.
    #[must_use]
    pub fn save_directory(&self) -> PathBuf {
        let current = self.get();
        if let Some(custom) = current.custom_save_dir {
            let candidate = PathBuf::from(custom);
            if candidate.is_dir() {
                return candidate;
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let dir = PathBuf::from(home).join(current.save_location.home_subdir());
            if dir.is_dir() {
                return dir;
            }
        }
        PathBuf::from(".")
    }
}

fn default_config_path() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok()?;
    #[cfg(target_os = "macos")]
    {
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Apus")
                .join("settings.conf"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("apus")
                .join("settings.conf"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn persist_failure_is_recorded_for_the_ui() {
        let dir =
            std::env::temp_dir().join(format!("apus-settings-persist-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("settings.conf");
        // Make the destination a directory so atomic rename cannot succeed.
        std::fs::create_dir_all(&path).expect("blocking directory");

        let store = SharedSettings {
            inner: Arc::new(RwLock::new(AppSettings::default())),
            path: Some(path),
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
            persist_error: Arc::new(Mutex::new(None)),
        };
        store.update(|settings| settings.diagnostics_enabled = true);

        let started = Instant::now();
        let mut seen = None;
        while started.elapsed() < Duration::from_secs(2) {
            seen = store.take_persist_error();
            if seen.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            seen.is_some(),
            "a failed settings write must be recorded instead of only logged"
        );
    }
}
