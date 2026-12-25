//! Durations given as plain numbers, for any number.
//!
//! chrono panics when a duration or a date leaves the range it can
//! represent; configuration values and arguments can be anything. These
//! helpers stop at the ends of the range instead: a window longer than the
//! calendar covers everything, a deadline after its last day never passes.

use chrono::{DateTime, Duration, Utc};

/// `value` in units of `seconds_per_unit`, at most [`Duration::MAX`] either
/// way.
fn saturating(value: i64, seconds_per_unit: i64) -> Duration {
    value
        .checked_mul(seconds_per_unit)
        .and_then(Duration::try_seconds)
        .unwrap_or(if value < 0 {
            Duration::MIN
        } else {
            Duration::MAX
        })
}

pub(crate) fn seconds(value: i64) -> Duration {
    saturating(value, 1)
}

pub(crate) fn hours(value: i64) -> Duration {
    saturating(value, 3_600)
}

pub(crate) fn days(value: i64) -> Duration {
    saturating(value, 86_400)
}

/// `start + delta`, or the first or last representable instant.
pub(crate) fn add(start: DateTime<Utc>, delta: Duration) -> DateTime<Utc> {
    start
        .checked_add_signed(delta)
        .unwrap_or(if delta < Duration::zero() {
            DateTime::<Utc>::MIN_UTC
        } else {
            DateTime::<Utc>::MAX_UTC
        })
}

/// `start - delta`, or the first or last representable instant.
pub(crate) fn sub(start: DateTime<Utc>, delta: Duration) -> DateTime<Utc> {
    start
        .checked_sub_signed(delta)
        .unwrap_or(if delta < Duration::zero() {
            DateTime::<Utc>::MAX_UTC
        } else {
            DateTime::<Utc>::MIN_UTC
        })
}

/// The instant `count` days before `now`; `None` when there is none in the
/// calendar. For decisions that a period outside the calendar must not
/// trigger.
pub(crate) fn days_before(now: DateTime<Utc>, count: i64) -> Option<DateTime<Utc>> {
    now.checked_sub_signed(Duration::try_days(count)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_values_are_exact() {
        assert_eq!(seconds(90), Duration::seconds(90));
        assert_eq!(hours(-3), Duration::hours(-3));
        assert_eq!(days(400), Duration::days(400));
        let start = DateTime::<Utc>::UNIX_EPOCH;
        assert_eq!(add(start, days(1)).timestamp(), 86_400);
        assert_eq!(sub(start, days(1)).timestamp(), -86_400);
        assert_eq!(days_before(start, 1).map(|t| t.timestamp()), Some(-86_400));
    }

    #[test]
    fn extreme_values_stop_at_the_ends_of_the_calendar() {
        let start = DateTime::<Utc>::UNIX_EPOCH;
        let units: [fn(i64) -> Duration; 3] = [seconds, hours, days];
        for unit in units {
            assert_eq!(add(start, unit(i64::MAX)), DateTime::<Utc>::MAX_UTC);
            assert_eq!(add(start, unit(i64::MIN)), DateTime::<Utc>::MIN_UTC);
            assert_eq!(sub(start, unit(i64::MAX)), DateTime::<Utc>::MIN_UTC);
            assert_eq!(sub(start, unit(i64::MIN)), DateTime::<Utc>::MAX_UTC);
        }
        for count in [i64::MAX, i64::MIN, 200_000_000, -200_000_000] {
            assert_eq!(days_before(start, count), None, "{count}");
        }
    }
}
