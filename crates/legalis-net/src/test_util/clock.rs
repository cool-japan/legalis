//! A manual clock and a scripted random source for deterministic retry
//! tests.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use crate::http::{Clock, RandomSource, SleepFuture};

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct ManualState {
    offset: Duration,
    sleeps: Vec<Duration>,
}

/// A [`Clock`] whose time only moves when told to: [`Clock::sleep`]
/// returns immediately after advancing the clock by the requested
/// duration and recording it, so retry tests run instantly and can assert
/// the exact pauses.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::http::Clock;
/// use legalis_net::test_util::ManualClock;
///
/// let clock = ManualClock::new();
/// let start = clock.now();
/// clock.advance(Duration::from_secs(3));
/// assert_eq!(clock.now() - start, Duration::from_secs(3));
/// assert!(clock.sleeps().is_empty());
/// ```
#[derive(Debug)]
pub struct ManualClock {
    base_instant: Instant,
    base_wall: SystemTime,
    state: Mutex<ManualState>,
}

impl Default for ManualClock {
    fn default() -> Self {
        Self::new()
    }
}

impl ManualClock {
    /// A clock starting at the current wall time.
    pub fn new() -> Self {
        Self::starting_at(SystemTime::now())
    }

    /// A clock whose wall time starts at `wall`.
    pub fn starting_at(wall: SystemTime) -> Self {
        Self {
            base_instant: Instant::now(),
            base_wall: wall,
            state: Mutex::new(ManualState::default()),
        }
    }

    /// Move time forward by `by` (not recorded as a sleep).
    pub fn advance(&self, by: Duration) {
        let mut state = lock(&self.state);
        state.offset = state.offset.saturating_add(by);
    }

    /// Time advanced since creation.
    pub fn elapsed(&self) -> Duration {
        lock(&self.state).offset
    }

    /// Every duration passed to [`Clock::sleep`], in order.
    pub fn sleeps(&self) -> Vec<Duration> {
        lock(&self.state).sleeps.clone()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        let offset = lock(&self.state).offset;
        self.base_instant
            .checked_add(offset)
            .unwrap_or(self.base_instant)
    }

    fn wall_time(&self) -> SystemTime {
        let offset = lock(&self.state).offset;
        self.base_wall.checked_add(offset).unwrap_or(self.base_wall)
    }

    fn sleep(&self, duration: Duration) -> SleepFuture {
        {
            let mut state = lock(&self.state);
            state.offset = state.offset.saturating_add(duration);
            state.sleeps.push(duration);
        }
        // Over at once, but not without giving way: a task that only sleeps in
        // a loop would otherwise never return to the scheduler, and could
        // neither be aborted nor let its runtime shut down.
        let mut yielded = false;
        Box::pin(std::future::poll_fn(move |cx| {
            if std::mem::replace(&mut yielded, true) {
                return std::task::Poll::Ready(());
            }
            cx.waker().wake_by_ref();
            std::task::Poll::Pending
        }))
    }
}

/// A [`RandomSource`] returning scripted values in order, then repeating
/// the last one.
///
/// ```
/// use legalis_net::http::RandomSource;
/// use legalis_net::test_util::ScriptedRandom;
///
/// let random = ScriptedRandom::new([1, u64::MAX]);
/// assert_eq!(random.next_u64(), Some(1));
/// assert_eq!(random.next_u64(), Some(u64::MAX));
/// assert_eq!(random.next_u64(), Some(u64::MAX));
/// ```
#[derive(Debug)]
pub struct ScriptedRandom {
    values: Mutex<VecDeque<u64>>,
    last: Mutex<Option<u64>>,
}

impl ScriptedRandom {
    /// Return `values` in order; an empty script behaves as a failing
    /// source (`None`).
    pub fn new(values: impl IntoIterator<Item = u64>) -> Self {
        Self {
            values: Mutex::new(values.into_iter().collect()),
            last: Mutex::new(None),
        }
    }

    /// Always return `value`.
    pub fn constant(value: u64) -> Self {
        Self::new([value])
    }
}

impl RandomSource for ScriptedRandom {
    fn next_u64(&self) -> Option<u64> {
        let next = lock(&self.values).pop_front();
        let mut last = lock(&self.last);
        if let Some(value) = next {
            *last = Some(value);
        }
        *last
    }
}
