//! Temporary recording file registry, save targets, and human-readable byte formatting.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::recording::preview) enum RecordingSaveTarget {
    /// Explicit path picked via OS Save As dialog (user confirmed replacing).
    Chosen(PathBuf),
    /// Automatic save in `dir` keeping a [`crate::bridge::SavePathReservation`]
    /// alive across async export/trim/copy and retrying on external collisions.
    Reserved {
        reservation: Arc<crate::bridge::SavePathReservation>,
        dir: PathBuf,
        filename: String,
        ext: &'static str,
    },
}

impl RecordingSaveTarget {
    pub(in crate::recording::preview) fn ensure_parent_dir(&self) -> Result<(), std::io::Error> {
        match self {
            Self::Chosen(dest) => {
                if let Some(parent) = dest.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                Ok(())
            }
            Self::Reserved { dir, .. } => std::fs::create_dir_all(dir),
        }
    }
}

pub(in crate::recording::preview) fn publish_recording_file(
    src: &Path,
    target: RecordingSaveTarget,
) -> Result<PathBuf, String> {
    match target {
        RecordingSaveTarget::Chosen(dest) => crate::bridge::publish_file_chosen(src, &dest),
        RecordingSaveTarget::Reserved {
            reservation,
            dir,
            filename,
            ext,
        } => crate::bridge::publish_file_no_overwrite(src, &dir, &filename, ext, Some(reservation)),
    }
}

/// Formats a byte count into a compact human-readable file size string.
#[must_use]
pub(crate) fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.0} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

/// Tracks temporary recording/export files owned by a Preview session so
/// retaining one file (e.g. a trimmed MP4 copied to the clipboard) never leaks
/// sibling temp files (such as the untrimmed original recording).
#[derive(Clone, Default)]
pub(in crate::recording::preview) struct TempFileRegistry {
    inner: Arc<Mutex<TempFileRegistryInner>>,
}

#[derive(Default)]
struct TempFileRegistryInner {
    owned: Vec<PathBuf>,
    retained: HashSet<PathBuf>,
}

impl TempFileRegistry {
    pub(in crate::recording::preview) fn track(&self, path: PathBuf) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !guard.owned.contains(&path) {
            guard.owned.push(path);
        }
    }

    pub(in crate::recording::preview) fn retain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.insert(path.to_path_buf());
    }

    pub(in crate::recording::preview) fn unretain(&self, path: &Path) {
        let mut guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.retained.remove(path);
    }

    pub(in crate::recording::preview) fn remove_unretained(&self, path: &Path) {
        let should_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.owned.retain(|p| p != path);
            !guard.retained.contains(path)
        };
        if should_delete {
            let _ = std::fs::remove_file(path);
        }
    }

    pub(in crate::recording::preview) fn cleanup_all(&self) {
        let to_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let retained = &guard.retained;
            let doomed: Vec<PathBuf> = guard
                .owned
                .iter()
                .filter(|p| !retained.contains(*p))
                .cloned()
                .collect();
            guard.owned.clear();
            doomed
        };
        for path in to_delete {
            let _ = std::fs::remove_file(path);
        }
    }

    pub(in crate::recording::preview) fn discard_all(&self) {
        let to_delete = {
            let mut guard = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            guard.retained.clear();
            std::mem::take(&mut guard.owned)
        };
        for path in to_delete {
            let _ = std::fs::remove_file(path);
        }
    }
}
