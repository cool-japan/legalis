//! Time sources for claim validation.

use std::fmt::Debug;
use std::time::{SystemTime, UNIX_EPOCH};

/// A source of the current time, in whole seconds since the Unix epoch.
///
/// Injected into [`super::JwtVerifier`] so that `exp` / `nbf` / `iat`
/// checks are testable and can follow a trusted time source.
pub trait Clock: Send + Sync + Debug {
    /// Seconds since 1970-01-01T00:00:00Z.
    fn now(&self) -> u64;
}

/// The operating-system clock. A clock before 1970 reads as `0`.
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::{Clock, SystemClock};
///
/// assert!(SystemClock.now() > 1_700_000_000);
/// ```
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}

/// A clock that always reads the same instant (tests, replay of archived
/// tokens at their historical validation time).
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::{Clock, FixedClock};
///
/// assert_eq!(FixedClock::new(1_300_000_000).now(), 1_300_000_000);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixedClock(u64);

impl FixedClock {
    /// A clock fixed at `unix_seconds`.
    #[must_use]
    pub const fn new(unix_seconds: u64) -> Self {
        Self(unix_seconds)
    }
}

impl Clock for FixedClock {
    fn now(&self) -> u64 {
        self.0
    }
}
