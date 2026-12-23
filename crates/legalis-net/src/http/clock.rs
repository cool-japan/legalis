//! Injected time and randomness for the retry layer.
//!
//! [`HttpClient`](super::HttpClient) never reads the system clock, sleeps
//! or draws random numbers directly: it asks a [`Clock`] and a
//! [`RandomSource`]. Production code uses [`SystemClock`] and
//! [`OsRandom`]; tests inject a manual clock that advances instantly (see
//! `legalis_net::test_util::ManualClock` with the `test-util` feature) and
//! a scripted random source, so backoff sequences are deterministic and
//! tests do not wait.
//!
//! ```
//! use legalis_net::http::{Clock, SystemClock};
//!
//! let clock = SystemClock;
//! let before = clock.now();
//! assert!(clock.now() >= before);
//! ```

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::{Duration, Instant, SystemTime};

/// A boxed, sendable future resolving to `()`.
pub type SleepFuture = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Source of monotonic time, wall-clock time and sleeping.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current monotonic instant.
    fn now(&self) -> Instant;

    /// The current wall-clock time (used for `Retry-After` HTTP dates and
    /// signature timestamps).
    fn wall_time(&self) -> SystemTime;

    /// A future that completes after `duration`.
    fn sleep(&self, duration: Duration) -> SleepFuture;
}

/// The real clock: [`Instant::now`], [`SystemTime::now`] and
/// `tokio::time::sleep` (requires a Tokio runtime with the time driver,
/// which every reqwest-based client needs anyway).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn wall_time(&self) -> SystemTime {
        SystemTime::now()
    }

    fn sleep(&self, duration: Duration) -> SleepFuture {
        Box::pin(tokio::time::sleep(duration))
    }
}

/// Source of uniformly distributed random numbers for backoff jitter.
pub trait RandomSource: Send + Sync + fmt::Debug {
    /// A uniformly distributed `u64`, or `None` if the source failed.
    fn next_u64(&self) -> Option<u64>;
}

/// Random numbers from the operating system's CSPRNG, through
/// `legalis_crypto::rand`.
#[derive(Debug, Clone, Copy, Default)]
pub struct OsRandom;

impl RandomSource for OsRandom {
    fn next_u64(&self) -> Option<u64> {
        match legalis_crypto::rand::random_u64() {
            Ok(value) => Some(value),
            Err(err) => {
                tracing::warn!(error = %err, "random source failed; using the full backoff delay");
                None
            }
        }
    }
}
