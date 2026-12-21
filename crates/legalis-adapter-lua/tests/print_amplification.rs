//! `print` must not let a script make the host allocate far more than the
//! script's own Lua memory limit.
//!
//! This test binary installs a counting global allocator (mlua's Lua
//! allocator goes through the Rust global allocator too), so it measures
//! the peak heap use of the whole process while one script runs. It holds a
//! single test so that no other test pollutes the measurement.

mod common;

use common::{expect_error, expect_ok, run_with, test_limits};
use legalis_adapter_lua::protocol::ErrorKind;
use serde_json::json;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn record_growth(bytes: usize) {
    let now = CURRENT.fetch_add(bytes, Ordering::SeqCst) + bytes;
    PEAK.fetch_max(now, Ordering::SeqCst);
}

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged; the counters are only bookkeeping.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `alloc`'s contract.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record_growth(layout.size());
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: forwarded unchanged; the caller upholds `dealloc`'s contract.
        unsafe { System.dealloc(ptr, layout) };
        CURRENT.fetch_sub(layout.size(), Ordering::SeqCst);
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: forwarded unchanged; the caller upholds `realloc`'s contract.
        let new_ptr = unsafe { System.realloc(ptr, layout, new_size) };
        if !new_ptr.is_null() {
            if new_size >= layout.size() {
                record_growth(new_size - layout.size());
            } else {
                CURRENT.fetch_sub(layout.size() - new_size, Ordering::SeqCst);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const MIB: usize = 1024 * 1024;

#[test]
fn print_does_not_amplify_memory_beyond_the_limits() {
    // 16 MiB Lua memory limit, 64 KiB output cap. The script holds one
    // 1 MiB string and passes 300 references to it to a single print call:
    // a print that builds the whole line before checking the cap would
    // allocate at least 300 MiB outside the Lua allocator.
    let limits = test_limits();
    let script = "local s = string.rep('x', 1024 * 1024) \
                  local t = {} for i = 1, 300 do t[i] = s end \
                  print(table.unpack(t))";

    let baseline = CURRENT.load(Ordering::SeqCst);
    PEAK.store(baseline, Ordering::SeqCst);
    let response = run_with(script, limits.clone());
    let peak_growth = PEAK.load(Ordering::SeqCst).saturating_sub(baseline);

    expect_error(&response, ErrorKind::OutputLimit);
    assert!(response.output_truncated);
    assert_eq!(response.output.len(), 64 * 1024);
    assert!(
        peak_growth < 48 * MIB,
        "print made the process grow by {} MiB",
        peak_growth / MIB
    );

    // The process is still alive and serves the next request.
    assert_eq!(expect_ok(&run_with("return 1 + 1", limits)), json!(2));
}
