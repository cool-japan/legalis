//! Time spans built from configured numbers. chrono's `Duration::days` and
//! friends, and `DateTime - Duration`, panic when out of range; a retention
//! period of "for ever" (`i64::MAX` days) is a legitimate setting. These
//! saturate instead.

use chrono::{DateTime, Duration, Utc};

fn saturate(value: Option<Duration>, count: i64) -> Duration {
    value.unwrap_or(if count < 0 {
        Duration::MIN
    } else {
        Duration::MAX
    })
}

/// `count` days, saturating at [`Duration::MIN`] / [`Duration::MAX`].
pub(crate) fn days(count: i64) -> Duration {
    saturate(Duration::try_days(count), count)
}

/// `count` hours, saturating.
pub(crate) fn hours(count: i64) -> Duration {
    saturate(Duration::try_hours(count), count)
}

/// `count` seconds, saturating.
pub(crate) fn seconds(count: i64) -> Duration {
    saturate(Duration::try_seconds(count), count)
}

/// `count` milliseconds, saturating.
pub(crate) fn milliseconds(count: i64) -> Duration {
    saturate(Duration::try_milliseconds(count), count)
}

/// `time + span`, saturating at the ends of the calendar.
pub(crate) fn after(time: DateTime<Utc>, span: Duration) -> DateTime<Utc> {
    time.checked_add_signed(span)
        .unwrap_or(if span < Duration::zero() {
            DateTime::<Utc>::MIN_UTC
        } else {
            DateTime::<Utc>::MAX_UTC
        })
}

/// `time - span`, saturating at the ends of the calendar.
pub(crate) fn before(time: DateTime<Utc>, span: Duration) -> DateTime<Utc> {
    time.checked_sub_signed(span)
        .unwrap_or(if span < Duration::zero() {
            DateTime::<Utc>::MAX_UTC
        } else {
            DateTime::<Utc>::MIN_UTC
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_and_sums_saturate() {
        assert_eq!(days(1), Duration::days(1));
        assert_eq!(days(i64::MAX), Duration::MAX);
        assert_eq!(hours(i64::MIN), Duration::MIN);
        let t = DateTime::<Utc>::UNIX_EPOCH;
        assert_eq!(before(t, Duration::MAX), DateTime::<Utc>::MIN_UTC);
        assert_eq!(before(t, Duration::MIN), DateTime::<Utc>::MAX_UTC);
        assert_eq!(after(t, Duration::MAX), DateTime::<Utc>::MAX_UTC);
        assert_eq!(after(t, Duration::MIN), DateTime::<Utc>::MIN_UTC);
        assert_eq!(after(t, seconds(5)) - t, Duration::seconds(5));
        assert_eq!(milliseconds(1), Duration::milliseconds(1));
    }
}
