//! The dates of XBRL periods: `xs:date` and `xs:dateTime` of XML Schema 1.0
//! (part 2, sections 3.2.7 and 3.2.9), read as a whole.

use chrono::{Days, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

/// A point in time of a period.
#[derive(Clone, Copy)]
pub(super) struct Moment {
    /// The written date and time; midnight for a date.
    time: NaiveDateTime,
    has_time: bool,
    zone: Option<FixedOffset>,
}

/// The number that the digits of `text` form, if they are `count`.
fn digits(text: &str, count: usize) -> Option<u32> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// `Z`, `+hh:mm` or `-hh:mm`, up to 14 hours.
fn zone(text: &str) -> Option<FixedOffset> {
    if text == "Z" {
        return FixedOffset::east_opt(0);
    }
    let (sign, rest) = match text.strip_prefix('+') {
        Some(rest) => (1, rest),
        None => (-1, text.strip_prefix('-')?),
    };
    let (hours, minutes) = rest.split_once(':')?;
    let (hours, minutes) = (digits(hours, 2)?, digits(minutes, 2)?);
    let minutes = i32::try_from(hours * 60 + minutes)
        .ok()
        .filter(|&all| all <= 14 * 60 && minutes < 60)?;
    FixedOffset::east_opt(sign * minutes * 60)
}

/// `text` as a date or a date and time; `None` when it is anything else or
/// more than that.
pub(super) fn parse(text: &str) -> Option<Moment> {
    let (day, rest) = text.split_at_checked(10)?;
    let mut parts = day.splitn(3, '-');
    let year = digits(parts.next()?, 4)?;
    let month = digits(parts.next()?, 2)?;
    let day = digits(parts.next()?, 2)?;
    let mut date = NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)?;
    let Some(rest) = rest.strip_prefix('T') else {
        return Some(Moment {
            time: date.and_time(NaiveTime::MIN),
            has_time: false,
            zone: if rest.is_empty() {
                None
            } else {
                Some(zone(rest)?)
            },
        });
    };
    let end = rest.find(['Z', '+', '-']).unwrap_or(rest.len());
    let (time, offset) = rest.split_at_checked(end)?;
    let mut parts = time.splitn(3, ':');
    let hour = digits(parts.next()?, 2)?;
    let minute = digits(parts.next()?, 2)?;
    let seconds = parts.next()?;
    let (second, fraction) = match seconds.split_once('.') {
        Some((second, fraction)) => (second, Some(fraction)),
        None => (seconds, None),
    };
    let second = digits(second, 2)?;
    let nanos = match fraction {
        None => 0,
        Some(f) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => {
            // More digits than nanoseconds do not matter for the order.
            let kept: String = f.chars().chain("000000000".chars()).take(9).collect();
            digits(&kept, 9)?
        }
        Some(_) => return None,
    };
    // `24:00:00` is the end of the day.
    let time = if (hour, minute, second, nanos) == (24, 0, 0, 0) {
        date = date.checked_add_days(Days::new(1))?;
        NaiveTime::MIN
    } else {
        NaiveTime::from_hms_nano_opt(hour, minute, second, nanos)?
    };
    Some(Moment {
        time: date.and_time(time),
        has_time: true,
        zone: if offset.is_empty() {
            None
        } else {
            Some(zone(offset)?)
        },
    })
}

/// Whether a period from `start` to `end` ends after it starts. A start
/// without a time is the beginning of the day, an end the end of the day
/// (XBRL 2.1, section 4.7.2).
pub(super) fn in_order(start: Moment, end: Moment) -> bool {
    let end_time = if end.has_time {
        Some(end.time)
    } else {
        end.time.checked_add_days(Days::new(1))
    };
    // The last day of the calendar: nothing is after it.
    let Some(end_time) = end_time else {
        return true;
    };
    let utc = |time: NaiveDateTime, zone: Option<FixedOffset>| {
        let offset = zone.map_or(0, |zone| zone.local_minus_utc());
        time.checked_sub_signed(TimeDelta::seconds(i64::from(offset)))
            .unwrap_or(time)
    };
    let (start_time, end_time) = (utc(start.time, start.zone), utc(end_time, end.zone));
    if start.zone.is_some() == end.zone.is_some() {
        return start_time < end_time;
    }
    // With one zone unknown the order is only known beyond 14 hours.
    end_time - start_time > TimeDelta::hours(-14)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_whole_dates_are_dates() {
        for good in [
            "2019-03-31",
            "2019-03-31Z",
            "2019-03-31+09:00",
            "2019-03-31T24:00:00",
            "2019-03-31T12:30:00.5-14:00",
        ] {
            assert!(parse(good).is_some(), "{good}");
        }
        for bad in [
            "",
            "2019-02-29",
            "2019-3-31",
            "2019-03-31 or so",
            "2019-03-31garbage",
            "2019-03-31T",
            "2019-03-31T12:30",
            "2019-03-31T24:00:01",
            "2019-03-31T12:30:00.",
            "2019-03-31T12:30:00+15:00",
            "2019-03-31T12:30:00Z ",
            "2019-03-3é",
        ] {
            assert!(parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn a_period_has_an_order() {
        let order = |a: &str, b: &str| in_order(parse(a).expect(a), parse(b).expect(b));
        assert!(order("2019-01-01", "2019-01-01"));
        assert!(order("2019-01-01", "2019-12-31"));
        assert!(!order("2019-12-31", "2019-01-01"));
        assert!(!order("2019-01-01T10:00:00", "2019-01-01T10:00:00"));
        assert!(order("2019-01-01T10:00:00+09:00", "2019-01-01T02:00:00Z"));
        assert!(!order("2019-01-01T10:00:00Z", "2019-01-01T10:00:00+09:00"));
    }
}
