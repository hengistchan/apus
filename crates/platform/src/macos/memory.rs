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
const TASK_VM_INFO: u32 = 22;
const TASK_VM_INFO_REV1_COUNT: u32 = (std::mem::size_of::<TaskVmInfoRev1>() / 4) as u32;

static RELIEF_GENERATION: AtomicU64 = AtomicU64::new(0);
static RELIEF_IN_FLIGHT: AtomicBool = AtomicBool::new(false);

/// Snapshot of the current process's macOS memory footprint in MiB.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessMemorySnapshot {
    /// Physical memory footprint (`task_vm_info.phys_footprint`, matching Activity Monitor).
    pub phys_footprint_mb: f64,
    /// Resident set size (`task_vm_info.resident_size`).
    pub resident_mb: f64,
}

#[repr(C)]
#[derive(Default)]
struct TaskVmInfoRev1 {
    virtual_size: u64,
    region_count: i32,
    page_size: i32,
    resident_size: u64,
    resident_size_peak: u64,
    device: u64,
    device_peak: u64,
    internal: u64,
    internal_peak: u64,
    external: u64,
    external_peak: u64,
    reusable: u64,
    reusable_peak: u64,
    purgeable_volatile_pmap: u64,
    purgeable_volatile_resident: u64,
    purgeable_volatile_virtual: u64,
    compressed: u64,
    compressed_peak: u64,
    compressed_lifetime: u64,
    phys_footprint: u64,
}

// SAFETY: Darwin `libsystem_malloc` and Mach `task_info` C ABI declarations on macOS.
unsafe extern "C" {
    fn malloc_zone_pressure_relief(zone: *mut c_void, goal: usize) -> usize;
    static mach_task_self_: u32;
    fn task_info(
        target_task: u32,
        flavor: u32,
        task_info_out: *mut TaskVmInfoRev1,
        task_info_out_cnt: *mut u32,
    ) -> i32;
}

/// Returns the current process's `phys_footprint` and `resident_size` in MiB.
#[must_use]
pub fn process_memory_snapshot() -> ProcessMemorySnapshot {
    let mut info = TaskVmInfoRev1::default();
    let mut count = TASK_VM_INFO_REV1_COUNT;
    // SAFETY: `mach_task_self_` is the current Mach task port, `TASK_VM_INFO`
    // (22) with `TASK_VM_INFO_REV1_COUNT` (38) writes at most `size_of::<TaskVmInfoRev1>()`
    // bytes into `info`.
    let kr = unsafe { task_info(mach_task_self_, TASK_VM_INFO, &mut info, &mut count) };
    if kr != 0 {
        return ProcessMemorySnapshot::default();
    }
    const MIB: f64 = 1024.0 * 1024.0;
    ProcessMemorySnapshot {
        phys_footprint_mb: info.phys_footprint as f64 / MIB,
        resident_mb: info.resident_size as f64 / MIB,
    }
}

/// Immediately asks Darwin's malloc zones to return idle free pages to the OS.
pub fn reclaim_idle_memory() {
    let before = process_memory_snapshot();
    // SAFETY: Passing `NULL` for `zone` and `0` for `goal` is explicitly
    // documented by Darwin's `<malloc/malloc.h>` to advise all registered
    // malloc zones to release as many unused pages as possible.
    let _ = unsafe { malloc_zone_pressure_relief(std::ptr::null_mut(), 0) };
    let after = process_memory_snapshot();
    tracing::info!(
        target: "apus::mem",
        before_footprint_mb = format_args!("{:.1}", before.phys_footprint_mb),
        after_footprint_mb = format_args!("{:.1}", after.phys_footprint_mb),
        reclaimed_mb = format_args!("{:.1}", before.phys_footprint_mb - after.phys_footprint_mb),
        after_rss_mb = format_args!("{:.1}", after.resident_mb),
        "malloc_zone_pressure_relief"
    );
}

/// Schedules a debounced [`reclaim_idle_memory`] call after `RELIEF_DELAY` (550 ms).
///
/// Repeated calls within the debounce window coalesce into a single reclamation
/// pass and spawn at most one short-lived worker thread (zero idle threads).
pub fn schedule_memory_relief() {
    RELIEF_GENERATION.fetch_add(1, Ordering::SeqCst);
    if RELIEF_IN_FLIGHT
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }

    let spawned = std::thread::Builder::new()
        .name("apus-mem-relief".to_string())
        .spawn(|| {
            loop {
                let target_gen = RELIEF_GENERATION.load(Ordering::SeqCst);
                std::thread::sleep(RELIEF_DELAY);
                if RELIEF_GENERATION.load(Ordering::SeqCst) != target_gen {
                    continue;
                }
                reclaim_idle_memory();
                RELIEF_IN_FLIGHT.store(false, Ordering::SeqCst);
                // Re-check once after clearing `RELIEF_IN_FLIGHT` (SeqCst
                // prevents Store-Load reordering in this Dekker handoff).
                if RELIEF_GENERATION.load(Ordering::SeqCst) == target_gen {
                    break;
                }
                if RELIEF_IN_FLIGHT
                    .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                    .is_err()
                {
                    break;
                }
            }
        });

    if spawned.is_err() {
        RELIEF_IN_FLIGHT.store(false, Ordering::SeqCst);
    }
}
