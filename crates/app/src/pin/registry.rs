//! Registry of active floating Smart Pin windows (both pure native
//! `NSPanel` + `CALayer` pins on macOS and GPUI `SmartPinView` fallback pins).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use captr_core::coords::LogicalRect;
use captr_platform::{NativePinWindow, WindowOverlayExt};
use gpui_kit::{AnyWindowHandle, App, WeakEntity};
use raw_window_handle::RawWindowHandle;

use super::SmartPinView;

struct RegisteredGpuiPin {
    id: u64,
    window: AnyWindowHandle,
    _view: WeakEntity<SmartPinView>,
    raw: Option<RawWindowHandle>,
}

struct RegisteredNativePin {
    id: u64,
    handle: Box<dyn NativePinWindow>,
}

/// Shared registry of all currently open Smart Pin windows.
#[derive(Clone, Default)]
pub struct PinWindowRegistry {
    next_id: Arc<AtomicU64>,
    gpui_entries: Arc<Mutex<Vec<RegisteredGpuiPin>>>,
    native_entries: Arc<Mutex<Vec<RegisteredNativePin>>>,
}

impl PinWindowRegistry {
    /// Allocates a unique identifier for a new Smart Pin window.
    #[must_use]
    pub fn allocate_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Registers a live GPUI Smart Pin window and its view entity.
    pub fn register(
        &self,
        id: u64,
        window: AnyWindowHandle,
        view: WeakEntity<SmartPinView>,
        raw: Option<RawWindowHandle>,
    ) {
        if let Ok(mut list) = self.gpui_entries.lock() {
            list.push(RegisteredGpuiPin {
                id,
                window,
                _view: view,
                raw,
            });
        }
    }

    /// Registers a live pure native Smart Pin window (`NSPanel` + `CALayer`).
    pub fn register_native(&self, id: u64, handle: Box<dyn NativePinWindow>) {
        if let Ok(mut list) = self.native_entries.lock() {
            list.push(RegisteredNativePin { id, handle });
        }
    }

    /// Returns a `Send + Sync` callback that unregisters a native pin by ID
    /// when closed from AppKit.
    #[must_use]
    pub fn native_unregister_callback(&self) -> Arc<dyn Fn(u64) + Send + Sync> {
        let native_entries = Arc::clone(&self.native_entries);
        Arc::new(move |id| {
            if let Ok(mut list) = native_entries.lock() {
                list.retain(|entry| entry.id != id);
            }
        })
    }

    /// Removes a Smart Pin entry when its window closes.
    pub fn unregister(&self, id: u64) {
        if let Ok(mut list) = self.gpui_entries.lock() {
            list.retain(|entry| entry.id != id);
        }
        if let Ok(mut list) = self.native_entries.lock() {
            list.retain(|entry| entry.id != id);
        }
    }

    /// Returns the number of currently registered Smart Pin windows.
    #[must_use]
    pub fn count(&self) -> usize {
        let gpui_n = self.gpui_entries.lock().map_or(0, |list| list.len());
        let native_n = self.native_entries.lock().map_or(0, |list| list.len());
        gpui_n + native_n
    }

    /// Returns global top-left bounds for live GPUI fallback Smart Pin windows.
    #[must_use]
    pub fn gpui_pin_bounds(&self, overlay_ext: &dyn WindowOverlayExt) -> Vec<(u64, LogicalRect)> {
        let raws: Vec<(u64, RawWindowHandle)> = self
            .gpui_entries
            .lock()
            .map(|list| {
                list.iter()
                    .filter_map(|e| e.raw.map(|raw| (e.id, raw)))
                    .collect()
            })
            .unwrap_or_default();
        raws.into_iter()
            .filter_map(|(id, raw)| {
                overlay_ext
                    .window_bounds(raw)
                    .ok()
                    .flatten()
                    .map(|rect| (id, rect))
            })
            .collect()
    }

    /// Logs and closes all active Smart Pin windows during app shutdown.
    pub fn log_and_close_all(&self, reason: &'static str) {
        let native = self
            .native_entries
            .lock()
            .map(|mut list| std::mem::take(&mut *list))
            .unwrap_or_default();
        for entry in native {
            tracing::info!(
                target: "captr::pin",
                pin_id = entry.id,
                reason,
                "pin_closed"
            );
            entry.handle.close();
        }
        let gpui_ids: Vec<u64> = self
            .gpui_entries
            .lock()
            .map(|list| list.iter().map(|e| e.id).collect())
            .unwrap_or_default();
        for pin_id in gpui_ids {
            tracing::info!(
                target: "captr::pin",
                pin_id,
                reason,
                "pin_closed"
            );
        }
    }

    /// Closes a specific Smart Pin window cleanly without OS animation flash.
    pub fn close_pin(&self, id: u64, overlay_ext: &dyn WindowOverlayExt, cx: &mut App) {
        let removed_native = match self.native_entries.lock() {
            Ok(mut list) => list
                .iter()
                .position(|e| e.id == id)
                .map(|pos| list.remove(pos)),
            Err(_) => None,
        };
        if let Some(entry) = removed_native {
            entry.handle.close();
            return;
        }

        let removed_gpui = match self.gpui_entries.lock() {
            Ok(mut list) => list
                .iter()
                .position(|e| e.id == id)
                .map(|pos| list.remove(pos)),
            Err(_) => None,
        };
        if let Some(entry) = removed_gpui {
            if let Some(raw) = entry.raw {
                let _ = overlay_ext.dismiss_window(raw);
            }
            let _ = entry.window.update(cx, |root, window, cx| {
                if let Ok(pin) = root.downcast::<SmartPinView>() {
                    pin.update(cx, |view, _| view.evict_gpu_images(window));
                }
                window.remove_window();
            });
        }
    }
}
