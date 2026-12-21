//! Retry policy: attempts, exponential backoff with full jitter, elapsed
//! time budget and `Retry-After`.
//!
//! The delay before retry `n` (counting from 1) is drawn uniformly from
//! `[0, min(max_backoff, initial_backoff * 2^(n-1))]` ("full jitter").
//! A `Retry-After` header on a retryable response replaces the drawn delay
//! when [`RetryPolicy::honor_retry_after`] is on (the default); a server
//! asking for more than [`RetryPolicy::max_retry_after`] ends the retries.
//!
//! Only idempotent requests are retried: `GET`, `HEAD`, `PUT`, `DELETE`,
//! `OPTIONS`, and any request marked idempotent or carrying an idempotency
//! key (see [`super::Request::idempotent`] and
//! [`super::Request::idempotency_key`]).
//!
//! ```
//! use std::time::Duration;
//! use legalis_net::http::RetryPolicy;
//!
//! let policy = RetryPolicy::new()
//!     .max_attempts(5)
//!     .initial_backoff(Duration::from_millis(100))
//!     .max_backoff(Duration::from_secs(2));
//! assert_eq!(policy.backoff_ceiling(1), Duration::from_millis(100));
//! assert_eq!(policy.backoff_ceiling(3), Duration::from_millis(400));
//! assert_eq!(policy.backoff_ceiling(10), Duration::from_secs(2));
//! assert!(policy.is_retryable_status(503));
//! assert!(!policy.is_retryable_status(501));
//! ```

use std::time::{Duration, SystemTime};

use super::clock::RandomSource;

/// Default number of attempts (the first try plus two retries).
pub const DEFAULT_MAX_ATTEMPTS: u32 = 3;
/// Default ceiling of the first backoff delay.
pub const DEFAULT_INITIAL_BACKOFF: Duration = Duration::from_millis(200);
/// Default upper bound of any backoff delay.
pub const DEFAULT_MAX_BACKOFF: Duration = Duration::from_secs(10);
/// Default time after which no further attempt is started.
pub const DEFAULT_MAX_ELAPSED: Duration = Duration::from_secs(60);
/// Default longest `Retry-After` the client is willing to wait.
pub const DEFAULT_MAX_RETRY_AFTER: Duration = Duration::from_secs(60);
/// Statuses retried by default: request timeout, too early, too many
/// requests, and the transient server errors.
pub const DEFAULT_RETRYABLE_STATUSES: &[u16] = &[408, 425, 429, 500, 502, 503, 504];

/// When and how often a failed request is retried.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RetryPolicy {
    max_attempts: u32,
    initial_backoff: Duration,
    max_backoff: Duration,
    max_elapsed: Option<Duration>,
    honor_retry_after: bool,
    max_retry_after: Duration,
    retryable_statuses: Vec<u16>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self::new()
    }
}

impl RetryPolicy {
    /// The default policy: [`DEFAULT_MAX_ATTEMPTS`] attempts, backoff from
    /// [`DEFAULT_INITIAL_BACKOFF`] up to [`DEFAULT_MAX_BACKOFF`], no new
    /// attempt after [`DEFAULT_MAX_ELAPSED`], `Retry-After` honoured up to
    /// [`DEFAULT_MAX_RETRY_AFTER`], statuses [`DEFAULT_RETRYABLE_STATUSES`].
    pub fn new() -> Self {
        Self {
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            initial_backoff: DEFAULT_INITIAL_BACKOFF,
            max_backoff: DEFAULT_MAX_BACKOFF,
            max_elapsed: Some(DEFAULT_MAX_ELAPSED),
            honor_retry_after: true,
            max_retry_after: DEFAULT_MAX_RETRY_AFTER,
            retryable_statuses: DEFAULT_RETRYABLE_STATUSES.to_vec(),
        }
    }

    /// A policy that never retries (one attempt).
    pub fn no_retries() -> Self {
        Self::new().max_attempts(1)
    }

    /// Total attempts including the first; values below 1 are raised to 1.
    pub fn max_attempts(mut self, attempts: u32) -> Self {
        self.max_attempts = attempts.max(1);
        self
    }

    /// Ceiling of the delay before the first retry.
    pub fn initial_backoff(mut self, delay: Duration) -> Self {
        self.initial_backoff = delay;
        self
    }

    /// Upper bound of every backoff delay.
    pub fn max_backoff(mut self, delay: Duration) -> Self {
        self.max_backoff = delay;
        self
    }

    /// No retry is started once this much time has passed since the first
    /// attempt began, or when the pause before it would cross that point.
    pub fn max_elapsed(mut self, limit: Duration) -> Self {
        self.max_elapsed = Some(limit);
        self
    }

    /// Remove the elapsed-time limit (attempts are still bounded by
    /// [`Self::max_attempts`] and by the client's total timeout).
    pub fn no_max_elapsed(mut self) -> Self {
        self.max_elapsed = None;
        self
    }

    /// Whether a `Retry-After` header replaces the computed backoff.
    pub fn honor_retry_after(mut self, honor: bool) -> Self {
        self.honor_retry_after = honor;
        self
    }

    /// The longest `Retry-After` the client waits; a longer one ends the
    /// retries: the last failure is returned (as
    /// [`crate::NetError::RetryExhausted`] when earlier attempts were made,
    /// otherwise as the plain [`crate::NetError::Status`]).
    pub fn max_retry_after(mut self, limit: Duration) -> Self {
        self.max_retry_after = limit;
        self
    }

    /// Replace the list of statuses that are retried.
    pub fn retryable_statuses(mut self, statuses: impl IntoIterator<Item = u16>) -> Self {
        self.retryable_statuses = statuses.into_iter().collect();
        self
    }

    /// Configured attempts.
    pub fn max_attempts_value(&self) -> u32 {
        self.max_attempts
    }

    /// Configured first backoff ceiling.
    pub fn initial_backoff_value(&self) -> Duration {
        self.initial_backoff
    }

    /// Configured backoff bound.
    pub fn max_backoff_value(&self) -> Duration {
        self.max_backoff
    }

    /// Configured elapsed-time limit.
    pub fn max_elapsed_value(&self) -> Option<Duration> {
        self.max_elapsed
    }

    /// Whether `Retry-After` is honoured.
    pub fn honors_retry_after(&self) -> bool {
        self.honor_retry_after
    }

    /// Configured `Retry-After` limit.
    pub fn max_retry_after_value(&self) -> Duration {
        self.max_retry_after
    }

    /// Whether a response with `status` is retried.
    pub fn is_retryable_status(&self, status: u16) -> bool {
        self.retryable_statuses.contains(&status)
    }

    /// The upper bound of the delay before retry `retry_number` (1 for the
    /// first retry): `min(max_backoff, initial_backoff * 2^(retry_number-1))`.
    pub fn backoff_ceiling(&self, retry_number: u32) -> Duration {
        let exponent = retry_number.saturating_sub(1).min(63);
        let factor = 1_u128 << exponent;
        let nanos = self.initial_backoff.as_nanos().saturating_mul(factor);
        let ceiling = duration_from_nanos(nanos);
        ceiling.min(self.max_backoff)
    }

    /// The delay before retry `retry_number`, drawn uniformly from
    /// `[0, backoff_ceiling(retry_number)]` with `random`. If the random
    /// source fails, the ceiling itself is used (the most conservative
    /// choice).
    pub fn backoff_delay(&self, retry_number: u32, random: &dyn RandomSource) -> Duration {
        let ceiling = self.backoff_ceiling(retry_number);
        let ceiling_nanos = ceiling.as_nanos().min(u128::from(u64::MAX - 1));
        match random.next_u64() {
            Some(value) => {
                let span = ceiling_nanos + 1;
                let nanos = u128::from(value) % span;
                duration_from_nanos(nanos)
            }
            None => ceiling,
        }
    }
}

fn duration_from_nanos(nanos: u128) -> Duration {
    let secs = nanos / 1_000_000_000;
    let sub = (nanos % 1_000_000_000) as u32;
    match u64::try_from(secs) {
        Ok(secs) => Duration::new(secs, sub),
        Err(_) => Duration::MAX,
    }
}

/// Parse a `Retry-After` header value: either delta-seconds (`"120"`) or an
/// HTTP date (`"Wed, 21 Oct 2015 07:28:00 GMT"`), relative to `now`.
/// A date in the past yields zero, and delta-seconds too large to represent
/// yield [`Duration::MAX`] (an effectively infinite wait, which no policy
/// waits for). Returns `None` for malformed values.
///
/// ```
/// use std::time::{Duration, SystemTime, UNIX_EPOCH};
/// use legalis_net::http::parse_retry_after;
///
/// let now = UNIX_EPOCH + Duration::from_secs(1_445_412_470);
/// assert_eq!(parse_retry_after("7", now), Some(Duration::from_secs(7)));
/// assert_eq!(
///     parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now),
///     Some(Duration::from_secs(10))
/// );
/// assert_eq!(parse_retry_after("99999999999999999999", now), Some(Duration::MAX));
/// assert_eq!(parse_retry_after("soon", now), None);
/// ```
pub fn parse_retry_after(value: &str, now: SystemTime) -> Option<Duration> {
    let value = value.trim();
    if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
        // All digits: the only possible parse failure is overflow.
        return Some(
            value
                .parse::<u64>()
                .map(Duration::from_secs)
                .unwrap_or(Duration::MAX),
        );
    }
    let at = httpdate::parse_http_date(value).ok()?;
    Some(at.duration_since(now).unwrap_or(Duration::ZERO))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[derive(Debug)]
    struct Fixed(Mutex<Vec<Option<u64>>>);

    impl RandomSource for Fixed {
        fn next_u64(&self) -> Option<u64> {
            self.0.lock().ok().and_then(|mut v| v.pop()).flatten()
        }
    }

    #[test]
    fn ceiling_doubles_and_saturates() {
        let p = RetryPolicy::new()
            .initial_backoff(Duration::from_millis(100))
            .max_backoff(Duration::from_secs(1));
        assert_eq!(p.backoff_ceiling(0), Duration::from_millis(100));
        assert_eq!(p.backoff_ceiling(1), Duration::from_millis(100));
        assert_eq!(p.backoff_ceiling(2), Duration::from_millis(200));
        assert_eq!(p.backoff_ceiling(4), Duration::from_millis(800));
        assert_eq!(p.backoff_ceiling(5), Duration::from_secs(1));
        assert_eq!(p.backoff_ceiling(u32::MAX), Duration::from_secs(1));
    }

    #[test]
    fn full_jitter_spans_zero_to_ceiling() {
        let p = RetryPolicy::new()
            .initial_backoff(Duration::from_nanos(10))
            .max_backoff(Duration::from_secs(1));
        // ceiling for retry 1 is 10 ns: span 11.
        let r = Fixed(Mutex::new(vec![Some(10), Some(11), Some(0)]));
        assert_eq!(p.backoff_delay(1, &r), Duration::ZERO);
        assert_eq!(p.backoff_delay(1, &r), Duration::ZERO);
        assert_eq!(p.backoff_delay(1, &r), Duration::from_nanos(10));
        // A failed source yields the ceiling.
        let failing = Fixed(Mutex::new(vec![None]));
        assert_eq!(p.backoff_delay(2, &failing), Duration::from_nanos(20));
    }

    #[test]
    fn attempts_never_drop_below_one() {
        assert_eq!(RetryPolicy::new().max_attempts(0).max_attempts_value(), 1);
        assert_eq!(RetryPolicy::no_retries().max_attempts_value(), 1);
    }

    #[test]
    fn retry_after_forms() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(1_445_412_480);
        assert_eq!(parse_retry_after(" 0 ", now), Some(Duration::ZERO));
        assert_eq!(
            parse_retry_after("Wed, 21 Oct 2015 07:28:00 GMT", now),
            Some(Duration::ZERO)
        );
        assert_eq!(parse_retry_after("-1", now), None);
        assert_eq!(parse_retry_after("", now), None);
        assert_eq!(
            parse_retry_after("99999999999999999999999", now),
            Some(Duration::MAX)
        );
    }
}
