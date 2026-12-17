//! macOS heap page reclamation via `malloc_zone_pressure_relief`.
//!
//! Closing heavy surfaces (capture overlays, recording previews, Smart Pins,
//! scroll capture, or Preferences) frees Rust/AppKit allocations back to the
//! allocator, but Darwin's malloc zones retain free pages until memory pressure
//! occurs — keeping Activity Monitor's `phys_footprint` artificially elevated.
//! Scheduling a debounced `malloc_zone_pressure_relief(NULL, 0)` returns those
//! idle pages promptly with zero persistent background threads.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

const RELIEF_DELAY: Duration = Duration::from_millis(550);

static RELIEF_GENERATION: AtomicU64 = AtomicU64::new(0);
static RELIEF_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
}

/// Immediately asks Darwin's malloc zones to return idle free pages to the OS.
pub fn reclaim_idle_memory() {
    // SAFETY: Passing `NULL` for `zone` and `0` for `goal` is explicitly
    // documented by Darwin's `<malloc/malloc.h>` to advise all registered
    // malloc zones to release as many unused pages as possible.
    let _ = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
}

/// Schedules a debounced [`reclaim_idle_memory`] call after [`RELIEF_DELAY`].
///
/// Repeated calls within the debounce window coalesce into a single reclamation
/// pass and spawn at most one short-lived worker thread (zero idle threads).
pub fn schedule_memory_relief() {
    RELIEF_GENERATION.fetch_add(1, Ordering::AcqRel);
    if RELIEF_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("captr-mem-relief".to_string())
        .spawn(|| {
            loop {
                let target_gen = RELIEF_GENERATION.load(Ordering::Acquire);
                std::thread::sleep(RELIEF_DELAY);
                if RELIEF_GENERATION.load(Ordering::Acquire) != target_gen {
                    continue;
                }
                reclaim_idle_memory();
                RELIEF_IN_FLIGHT.store(false, Ordering::Release);
                // Re-check once after clearing `RELIEF_IN_FLIGHT` so a racing
                // `schedule_memory_relief()` call is never lost.
                if RELIEF_GENERATION.load(Ordering::Acquire) == target_gen {
                    break;
                }
                if RELIEF_IN_FLIGHT
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    break;
                }
            }
        });

    if spawned.is_err() {
        RELIEF_IN_FLIGHT.store(false, Ordering::Release);
    }
}
