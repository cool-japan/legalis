//! The optional process heap gauge used by the Rhai engine to enforce the
//! `memory_limit` permission on total heap growth.
//!
//! Rhai runs in-process and has no allocator of its own, so the engine can
//! only see the heap through a gauge the host program provides: a function
//! returning the number of live heap bytes of the whole process. The
//! `legalis` binary registers its `#[global_allocator]`
//! ([`crate::profiling::GLOBAL_TRACKING_ALLOCATOR`]) at start-up. Library
//! users without such an allocator register nothing and keep the per-value
//! caps only.
//!
//! The gauge reads the whole process, so allocations made by other threads
//! during a run count against the running script; the `legalis` binary
//! runs one script at a time.

use std::sync::OnceLock;

static GAUGE: OnceLock<fn() -> u64> = OnceLock::new();

/// Register the process heap gauge: a function returning the live heap
/// bytes of the whole process (for example
/// `|| legalis::profiling::GLOBAL_TRACKING_ALLOCATOR.live()` in a binary
/// that installs that allocator as its `#[global_allocator]`).
///
/// Only the first registration takes effect; returns `false` when a gauge
/// was already registered. A gauge must only be registered when it really
/// measures the heap (a tracking allocator that is not the global allocator
/// always reads zero, which would make the limit ineffective).
pub fn register_heap_gauge(gauge: fn() -> u64) -> bool {
    GAUGE.set(gauge).is_ok()
}

/// The registered gauge, if any.
pub(crate) fn registered() -> Option<fn() -> u64> {
    GAUGE.get().copied()
}
