//! Measured durations through an injectable monotonic stopwatch.
//!
//! Benchmarks and hybrid comparisons time real work with a [`Stopwatch`].
//! [`MonotonicStopwatch`] reads [`std::time::Instant`]; tests inject a
//! stopwatch with scripted readings so that reported durations can be
//! checked exactly.

use std::fmt;
use std::time::{Duration, Instant};

/// A monotonic time source: the time elapsed since an arbitrary, fixed
/// origin. Readings never decrease.
pub trait Stopwatch: Send + Sync + fmt::Debug {
    /// The time since the origin.
    fn elapsed(&self) -> Duration;
}

/// The system's monotonic clock ([`Instant`]).
#[derive(Debug, Clone, Copy)]
pub struct MonotonicStopwatch {
    origin: Instant,
}

impl MonotonicStopwatch {
    /// A stopwatch whose origin is now.
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicStopwatch {
    fn default() -> Self {
        Self::new()
    }
}

impl Stopwatch for MonotonicStopwatch {
    fn elapsed(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Runs `work` and returns its value with the duration the stopwatch
/// measured (zero if the stopwatch went backwards).
pub(crate) fn timed<T>(stopwatch: &dyn Stopwatch, work: impl FnOnce() -> T) -> (T, Duration) {
    let start = stopwatch.elapsed();
    let value = work();
    let end = stopwatch.elapsed();
    (value, end.saturating_sub(start))
}

/// `d` in whole milliseconds, rounded to the nearest (halves up).
pub(crate) fn rounded_millis(d: Duration) -> u64 {
    let micros = d.as_micros();
    u64::try_from((micros + 500) / 1000).unwrap_or(u64::MAX)
}

/// `numerator / denominator` of two durations; `1.0` for two zero
/// durations and infinity for a zero denominator only.
pub(crate) fn duration_ratio(numerator: Duration, denominator: Duration) -> f64 {
    let n = numerator.as_secs_f64();
    let d = denominator.as_secs_f64();
    if d == 0.0 {
        if n == 0.0 { 1.0 } else { f64::INFINITY }
    } else {
        n / d
    }
}

/// The mean of `runs` (zero for none).
pub(crate) fn mean(runs: &[Duration]) -> Duration {
    if runs.is_empty() {
        return Duration::ZERO;
    }
    let total: u128 = runs.iter().map(Duration::as_nanos).sum();
    let mean = total / runs.len() as u128;
    Duration::from_nanos(u64::try_from(mean).unwrap_or(u64::MAX))
}
