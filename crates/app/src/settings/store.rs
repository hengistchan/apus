//! Thread-safe, disk-backed settings store and GPUI theme application.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use captr_core::settings::{AppSettings, ThemePreference};
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Window, rgba};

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
/// and Preferences views.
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
}

impl Default for SharedSettings {
    fn default() -> Self {
        Self::in_memory(AppSettings::default())
    }
}

impl SharedSettings {
    /// Creates an in-memory settings store (ideal for tests).
    #[must_use]
    pub fn in_memory(settings: AppSettings) -> Self {
        Self {
            inner: Arc::new(RwLock::new(settings)),
            path: None,
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
        }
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
            let path = path.clone();
            // Coalesced background writer: drains all concurrent setting mutations
            // on a single worker thread and writes atomically via temp file + rename.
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
                    if !contents.is_empty()
                        && let Err(err) = write_atomic(&path, &contents)
                    {
                        tracing::warn!(error = %err, path = %path.display(), "failed to persist Captr settings");
                    }
                    if latest.load(Ordering::SeqCst) == target_rev {
                        active.store(false, Ordering::Release);
                        // Guard against a mutation landing right before `active` cleared.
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

    /// Resolves the active destination directory for saved PNG screenshots.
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
                .join("Captr")
                .join("settings.conf"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("captr")
                .join("settings.conf"),
        )
    }
}

/// Applies a [`ThemePreference`] to `gpui-component`'s global [`Theme`] and
/// projects Captr's neutral monochrome graphite / crisp light semantic tokens
/// into the active theme so every view and `gpui-component` control reads
/// solely from `cx.theme()`.
pub fn apply_theme_preference(pref: ThemePreference, window: Option<&mut Window>, cx: &mut App) {
    let mode = match pref {
        ThemePreference::Dark => ThemeMode::Dark,
        ThemePreference::Light => ThemeMode::Light,
        ThemePreference::System => {
            if captr_platform::services::system_prefers_dark_mode() {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    };
    Theme::change(mode, window, cx);

    // Use `Theme::update` (never `Theme::global_mut`) so `theme.colors`,
    // `theme.tokens` (used by `Button::primary()`, `Switch`, etc.), and the
    // `gpui-base` projection stay reconciled with zero drift.
    Theme::update(cx, |theme| {
        if mode.is_dark() {
            theme.background = rgba(0x141416FF).into();
            theme.title_bar = rgba(0x18181BFF).into();
            theme.title_bar_border = rgba(0xFFFFFF0D).into();
            theme.tab_bar = rgba(0x18181BFF).into();
            theme.foreground = rgba(0xF4F4F5EB).into();
            theme.muted = rgba(0xFFFFFF0A).into();
            theme.muted_foreground = rgba(0xFFFFFF9E).into();
            theme.border = rgba(0xFFFFFF1A).into();
            theme.accent = rgba(0xFFFFFF14).into();
            theme.accent_foreground = rgba(0xFFFFFFFF).into();
            theme.secondary = rgba(0xFFFFFF14).into();
            theme.secondary_hover = rgba(0xFFFFFF1F).into();
            theme.secondary_active = rgba(0xFFFFFF29).into();
            theme.secondary_foreground = rgba(0xF4F4F5EB).into();
            theme.popover = rgba(0x1C1C1FFF).into();
            theme.popover_foreground = rgba(0xF4F4F5EB).into();
            theme.group_box = rgba(0xFFFFFF0A).into();
            theme.group_box_foreground = rgba(0xF4F4F5EB).into();
            theme.primary = rgba(0x0A84FFFF).into();
            theme.primary_hover = rgba(0x2292FFFF).into();
            theme.primary_active = rgba(0x0071E3FF).into();
            theme.primary_foreground = rgba(0xFFFFFFFF).into();
            theme.button = rgba(0xFFFFFF14).into();
            theme.button_hover = rgba(0xFFFFFF1F).into();
            theme.button_active = rgba(0xFFFFFF29).into();
            theme.button_foreground = theme.foreground;
            theme.button_primary = theme.primary;
            theme.button_primary_hover = theme.primary_hover;
            theme.button_primary_active = theme.primary_active;
            theme.button_primary_foreground = theme.primary_foreground;
            theme.button_secondary = theme.secondary;
            theme.button_secondary_hover = theme.secondary_hover;
            theme.button_secondary_active = theme.secondary_active;
            theme.button_secondary_foreground = theme.secondary_foreground;
            theme.input = rgba(0xFFFFFF1A).into();
            theme.ring = rgba(0x0A84FFCC).into();
            theme.link = rgba(0x409CFFFF).into();
            theme.link_hover = rgba(0x64B5FFFF).into();
            theme.link_active = rgba(0x0A84FFFF).into();
            theme.info = rgba(0x38BDF8FF).into();
            theme.success = rgba(0x4ADE80D9).into();
            theme.warning = rgba(0xF59E0BD9).into();
            theme.danger = rgba(0xF87171FF).into();
        } else {
            theme.background = rgba(0xFAFAFAFF).into();
            theme.title_bar = rgba(0xF4F4F5FF).into();
            theme.title_bar_border = rgba(0x18181B0F).into();
            theme.tab_bar = rgba(0xF4F4F5FF).into();
            theme.foreground = rgba(0x18181BFF).into();
            theme.muted = rgba(0x18181B0B).into();
            theme.muted_foreground = rgba(0x18181BA6).into();
            theme.border = rgba(0x18181B1A).into();
            theme.accent = rgba(0x18181B0F).into();
            theme.accent_foreground = rgba(0x18181BFF).into();
            theme.secondary = rgba(0x18181B0D).into();
            theme.secondary_hover = rgba(0x18181B17).into();
            theme.secondary_active = rgba(0x18181B22).into();
            theme.secondary_foreground = rgba(0x18181BFF).into();
            theme.popover = rgba(0xFFFFFFFF).into();
            theme.popover_foreground = rgba(0x18181BFF).into();
            theme.group_box = rgba(0x18181B0B).into();
            theme.group_box_foreground = rgba(0x18181BFF).into();
            theme.primary = rgba(0x007AFFFF).into();
            theme.primary_hover = rgba(0x1A85FFFF).into();
            theme.primary_active = rgba(0x0062CCFF).into();
            theme.primary_foreground = rgba(0xFFFFFFFF).into();
            theme.button = rgba(0x18181B0D).into();
            theme.button_hover = rgba(0x18181B17).into();
            theme.button_active = rgba(0x18181B22).into();
            theme.button_foreground = theme.foreground;
            theme.button_primary = theme.primary;
            theme.button_primary_hover = theme.primary_hover;
            theme.button_primary_active = theme.primary_active;
            theme.button_primary_foreground = theme.primary_foreground;
            theme.button_secondary = theme.secondary;
            theme.button_secondary_hover = theme.secondary_hover;
            theme.button_secondary_active = theme.secondary_active;
            theme.button_secondary_foreground = theme.secondary_foreground;
            theme.input = rgba(0x18181B1A).into();
            theme.ring = rgba(0x007AFFB8).into();
            theme.link = rgba(0x0066D6FF).into();
            theme.link_hover = rgba(0x007AFFFF).into();
            theme.link_active = rgba(0x0051A8FF).into();
            theme.info = rgba(0x0284C7FF).into();
            theme.success = rgba(0x15803DE6).into();
            theme.warning = rgba(0xB45309E6).into();
            theme.danger = rgba(0xDC2626FF).into();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesced_disk_persistence_writes_latest_revision_atomically() {
        let dir = std::env::temp_dir().join(format!(
            "captr-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let path = dir.join("settings.conf");
        let store = SharedSettings {
            inner: Arc::new(RwLock::new(AppSettings::default())),
            path: Some(path.clone()),
            revision: Arc::default(),
            writer_active: Arc::default(),
            write_lock: Arc::default(),
        };

        for idx in 0..12 {
            store.update(|s| {
                s.ui_element_snap = idx % 2 == 0;
                s.theme = if idx == 11 {
                    ThemePreference::Light
                } else {
                    ThemePreference::Dark
                };
            });
        }

        for _ in 0..50 {
            if !store.writer_active.load(Ordering::Acquire) && path.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }

        let raw = std::fs::read_to_string(&path).unwrap_or_default();
        let reloaded = AppSettings::from_config_string(&raw);
        assert_eq!(reloaded.theme, ThemePreference::Light);
        assert!(!reloaded.ui_element_snap);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
