//! Injected time.
//!
//! Code in this crate that needs "now" takes a [`Clock`] instead of reading
//! the wall clock, so that a decision can be reproduced and tested:
//!
//! * [`SystemClock`]: the operating system's clock (production).
//! * [`FixedClock`]: a clock that returns a set instant and moves only when
//!   told to (tests, replays, "as of" evaluation).
//!
//! The trait is object safe: store an `Arc<dyn Clock>` where a component
//! keeps a clock.
//!
//! # Example
//!
//! ```
//! use legalis_core::clock::{Clock, FixedClock};
//! use chrono::{TimeZone, Utc};
//!
//! let clock = FixedClock::new(Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap());
//! assert_eq!(clock.today().to_string(), "2026-04-01");
//! clock.advance(chrono::Duration::days(1));
//! assert_eq!(clock.today().to_string(), "2026-04-02");
//! assert_eq!(clock.unix_seconds(), 1_775_120_400);
//! ```

use chrono::{DateTime, NaiveDate, Utc};
use std::sync::Mutex;

/// A source of the current time.
pub trait Clock:
    Send + Sync + std::fmt::Debug + std::panic::UnwindSafe + std::panic::RefUnwindSafe
{
    /// The current instant.
    fn now(&self) -> DateTime<Utc>;

    /// The current date in UTC.
    fn today(&self) -> NaiveDate {
        self.now().date_naive()
    }

    /// The current instant as whole seconds since the Unix epoch.
    fn unix_seconds(&self) -> i64 {
        self.now().timestamp()
    }

    /// The current instant as milliseconds since the Unix epoch.
    fn unix_millis(&self) -> i64 {
        self.now().timestamp_millis()
    }
}

/// `clock`'s Unix seconds as `u64`; 0 for an instant before 1970.
pub(crate) fn unix_seconds_u64(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

/// The operating system's clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that returns a set instant until it is moved.
///
/// Moving it ([`FixedClock::set`], [`FixedClock::advance`]) is visible to
/// every holder of a reference, so one `FixedClock` can drive a whole test.
#[derive(Debug)]
pub struct FixedClock {
    instant: Mutex<DateTime<Utc>>,
}

impl FixedClock {
    /// A clock stopped at `instant`.
    #[must_use]
    pub fn new(instant: DateTime<Utc>) -> Self {
        Self {
            instant: Mutex::new(instant),
        }
    }

    /// A clock stopped at `seconds` after the Unix epoch, or `None` when
    /// `seconds` is outside the range chrono can represent.
    #[must_use]
    pub fn from_unix_seconds(seconds: i64) -> Option<Self> {
        DateTime::<Utc>::from_timestamp(seconds, 0).map(Self::new)
    }

    /// Moves the clock to `instant`.
    pub fn set(&self, instant: DateTime<Utc>) {
        *self.lock() = instant;
    }

    /// Moves the clock by `delta` (which may be negative). Saturates at the
    /// limits chrono can represent.
    pub fn advance(&self, delta: chrono::Duration) {
        let mut guard = self.lock();
        if let Some(next) = guard.checked_add_signed(delta) {
            *guard = next;
        } else if delta > chrono::Duration::zero() {
            *guard = DateTime::<Utc>::MAX_UTC;
        } else {
            *guard = DateTime::<Utc>::MIN_UTC;
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, DateTime<Utc>> {
        // A poisoned lock only means another thread panicked while holding
        // a plain value; the value itself is still a valid instant.
        self.instant
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Clone for FixedClock {
    fn clone(&self) -> Self {
        Self::new(self.now())
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        *self.lock()
    }
}

impl<C: Clock + ?Sized> Clock for std::sync::Arc<C> {
    fn now(&self) -> DateTime<Utc> {
        (**self).now()
    }
}

impl<C: Clock + ?Sized> Clock for &C {
    fn now(&self) -> DateTime<Utc> {
        (**self).now()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn fixed_clock_moves_only_when_told() {
        let start = Utc
            .with_ymd_and_hms(2025, 12, 31, 23, 0, 0)
            .single()
            .unwrap_or(DateTime::<Utc>::MIN_UTC);
        let clock = FixedClock::new(start);
        assert_eq!(clock.now(), start);
        assert_eq!(clock.now(), start);
        clock.advance(chrono::Duration::hours(2));
        assert_eq!(
            clock.today(),
            NaiveDate::from_ymd_opt(2026, 1, 1).unwrap_or_default()
        );
        clock.set(start);
        assert_eq!(clock.unix_seconds(), start.timestamp());
    }

    #[test]
    fn advance_saturates() {
        let clock = FixedClock::new(DateTime::<Utc>::MAX_UTC);
        clock.advance(chrono::Duration::days(1));
        assert_eq!(clock.now(), DateTime::<Utc>::MAX_UTC);
    }

    #[test]
    fn dyn_clock_is_usable() {
        let clock: std::sync::Arc<dyn Clock> = std::sync::Arc::new(
            FixedClock::from_unix_seconds(86_400)
                .unwrap_or_else(|| FixedClock::new(DateTime::<Utc>::MIN_UTC)),
        );
        assert_eq!(clock.today().to_string(), "1970-01-02");
        assert_eq!(clock.unix_millis(), 86_400_000);
    }
}
