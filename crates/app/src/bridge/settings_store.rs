//! Disk-backed thread-safe settings store with atomic writes.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, mpsc};

use apus_core::settings::AppSettings;

static SETTINGS_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Removes a staging temp file on drop unless disarmed after a successful rename.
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

/// Writes `contents` to `path` atomically (unique sibling temp file + rename),
/// removing the temp file if writing or renaming fails.
fn write_atomic(path: &Path, contents: &str) -> std::io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    std::fs::create_dir_all(parent)?;
    let pid = std::process::id();
    let seq = SETTINGS_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".settings-{pid}-{seq}.tmp"));
    let guard = TempFileGuard::new(tmp.clone());
    std::fs::write(&tmp, contents)?;
    std::fs::rename(&tmp, path)?;
    guard.disarm();
    Ok(())
}

type PersistWaiter = (u64, mpsc::SyncSender<Result<(), String>>);

/// Resets `writer_active` and fails pending waiters if the writer thread panics.
struct WriterPanicGuard {
    active: Arc<AtomicBool>,
    waiters: Arc<Mutex<Vec<PersistWaiter>>>,
    clean_exit: bool,
}

impl Drop for WriterPanicGuard {
    fn drop(&mut self) {
        if self.clean_exit {
            return;
        }
        let pending = {
            let mut guard = self
                .waiters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let pending = std::mem::take(&mut *guard);
            self.active.store(false, Ordering::Release);
            pending
        };
        for (_, tx) in pending {
            let _ = tx.send(Err("settings writer panicked".to_string()));
        }
    }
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
    /// Pending revision-tagged completion listeners waiting for the writer loop.
    waiters: Arc<Mutex<Vec<PersistWaiter>>>,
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
            waiters: Arc::new(Mutex::new(Vec::new())),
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

    /// Returns the shared process-wide default [`SharedSettings`] instance,
    /// reading the user config file from disk at most once during startup.
    #[must_use]
    pub fn process_default() -> Self {
        static PROCESS_SETTINGS: OnceLock<SharedSettings> = OnceLock::new();
        PROCESS_SETTINGS.get_or_init(Self::load_default).clone()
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
            waiters: Arc::new(Mutex::new(Vec::new())),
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
        self.update_with_persist_result(f).0
    }

    /// Mutates settings and, when backed by a disk path, returns a one-shot
    /// receiver resolved once the background writer persists (or fails to
    /// persist) at least this mutation's revision.
    pub fn update_with_persist_result(
        &self,
        f: impl FnOnce(&mut AppSettings),
    ) -> (AppSettings, Option<mpsc::Receiver<Result<(), String>>>) {
        self.update_with_writer(f, write_atomic)
    }

    fn update_with_writer<W>(
        &self,
        f: impl FnOnce(&mut AppSettings),
        writer: W,
    ) -> (AppSettings, Option<mpsc::Receiver<Result<(), String>>>)
    where
        W: Fn(&Path, &str) -> std::io::Result<()> + Send + 'static,
    {
        let updated = match self.inner.write() {
            Ok(mut guard) => {
                f(&mut guard);
                guard.clone()
            }
            Err(_) => return (self.get(), None),
        };
        let Some(path) = &self.path else {
            self.revision.fetch_add(1, Ordering::SeqCst);
            return (updated, None);
        };
        let (tx, rx) = mpsc::sync_channel(1);
        // Hold `waiters` across revision bump, waiter push, and active CAS so a
        // running writer cannot observe `latest == my_rev` before `tx` is queued.
        let should_spawn = {
            let mut guard = self
                .waiters
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let my_rev = self.revision.fetch_add(1, Ordering::SeqCst) + 1;
            guard.push((my_rev, tx));
            self.writer_active
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        };
        if should_spawn {
            let inner = Arc::clone(&self.inner);
            let latest = Arc::clone(&self.revision);
            let active = Arc::clone(&self.writer_active);
            let lock = Arc::clone(&self.write_lock);
            let persist_error = Arc::clone(&self.persist_error);
            let waiters = Arc::clone(&self.waiters);
            let path = path.clone();
            std::thread::spawn(move || {
                let mut panic_guard = WriterPanicGuard {
                    active: Arc::clone(&active),
                    waiters: Arc::clone(&waiters),
                    clean_exit: false,
                };
                let _guard = lock
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                loop {
                    let target_rev = latest.load(Ordering::SeqCst);
                    let contents = inner
                        .read()
                        .map(|g| g.to_config_string())
                        .unwrap_or_default();
                    let outcome: Result<(), String> = if contents.is_empty() {
                        Ok(())
                    } else {
                        match writer(&path, &contents) {
                            Ok(()) => {
                                if let Ok(mut slot) = persist_error.lock() {
                                    *slot = None;
                                }
                                Ok(())
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                tracing::error!(
                                    error = %msg,
                                    path = %path.display(),
                                    "failed to persist Apus settings"
                                );
                                if let Ok(mut slot) = persist_error.lock() {
                                    *slot = Some(msg.clone());
                                }
                                Err(msg)
                            }
                        }
                    };
                    let (ready, finished) = {
                        let mut guard = waiters
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        let mut ready = Vec::new();
                        let mut idx = 0;
                        while idx < guard.len() {
                            if guard[idx].0 <= target_rev {
                                ready.push(guard.swap_remove(idx).1);
                            } else {
                                idx += 1;
                            }
                        }
                        let finished = latest.load(Ordering::SeqCst) == target_rev;
                        if finished {
                            active.store(false, Ordering::Release);
                            panic_guard.clean_exit = true;
                        }
                        (ready, finished)
                    };
                    for tx in ready {
                        let _ = tx.send(outcome.clone());
                    }
                    if finished {
                        break;
                    }
                }
            });
        }
        (updated, Some(rx))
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
            waiters: Arc::new(Mutex::new(Vec::new())),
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
        let leftover_tmp: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            seen.is_some(),
            "a failed settings write must be recorded instead of only logged"
        );
        assert!(
            leftover_tmp.is_empty(),
            "failed atomic rename must clean up temp files, found {leftover_tmp:?}"
        );
    }

    #[test]
    fn persist_result_notifies_slow_failures_and_coalesced_updates() {
        let store = SharedSettings {
            inner: Arc::new(RwLock::new(AppSettings::default())),
            path: Some(PathBuf::from("/tmp/apus-slow-settings-test.conf")),
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
            persist_error: Arc::new(Mutex::new(None)),
            waiters: Arc::new(Mutex::new(Vec::new())),
        };

        let started = Instant::now();
        let mut receivers = Vec::new();
        for i in 0..10 {
            let (_, rx) = store.update_with_writer(
                |s| s.diagnostics_enabled = i % 2 == 0,
                |_path, _contents| {
                    std::thread::sleep(Duration::from_millis(320));
                    Err(std::io::Error::other("simulated slow disk error"))
                },
            );
            receivers.push(rx.expect("disk-backed store returns persist receiver"));
        }

        for rx in receivers {
            let res = rx
                .recv_timeout(Duration::from_secs(3))
                .expect("waiter must receive outcome without hanging");
            assert!(res.is_err(), "expected simulated disk failure");
        }
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "slow write (>250ms) must still deliver failure notification"
        );
    }

    #[test]
    fn writer_panic_releases_waiters_and_allows_subsequent_persist() {
        let store = SharedSettings {
            inner: Arc::new(RwLock::new(AppSettings::default())),
            path: Some(PathBuf::from("/tmp/apus-panic-settings-test.conf")),
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
            persist_error: Arc::new(Mutex::new(None)),
            waiters: Arc::new(Mutex::new(Vec::new())),
        };

        let (_, rx1) = store.update_with_writer(
            |s| s.diagnostics_enabled = true,
            |_path, _contents| panic!("simulated writer panic"),
        );
        let first = rx1
            .expect("receiver for panicking write")
            .recv_timeout(Duration::from_secs(2))
            .expect("panicking writer must unblock waiter instead of hanging");
        assert!(
            first.is_err(),
            "expected error from panicking writer, got {first:?}"
        );

        let (_, rx2) =
            store.update_with_writer(|s| s.diagnostics_enabled = false, |_path, _contents| Ok(()));
        let second = rx2
            .expect("receiver for recovery write")
            .recv_timeout(Duration::from_secs(2))
            .expect("writer_active must reset after panic so recovery write completes");
        assert!(
            second.is_ok(),
            "expected recovery write to succeed, got {second:?}"
        );
    }
}
