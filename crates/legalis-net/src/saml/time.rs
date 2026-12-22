//! `xs:dateTime` in the UTC form SAML 2.0 requires (SAML Core section
//! 1.3.3): `YYYY-MM-DDThh:mm:ss[.fraction]Z`.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::saml::error::SamlError;

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's
/// `days_from_civil`).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year.rem_euclid(400);
    let month = i64::from(month);
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        _ => 28,
    }
}

fn digits(text: &str, what: &str) -> Result<u32, SamlError> {
    if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SamlError::structure(format!(
            "invalid {what} in a date-time"
        )));
    }
    text.parse()
        .map_err(|_| SamlError::structure(format!("invalid {what} in a date-time")))
}

/// Parse a UTC `xs:dateTime`. Fractions beyond nanoseconds are truncated;
/// times before 1970 are refused.
pub(crate) fn parse_datetime(text: &str) -> Result<SystemTime, SamlError> {
    let invalid = || SamlError::structure("a date-time that is not YYYY-MM-DDThh:mm:ss[.s]Z");
    let body = text.strip_suffix('Z').ok_or_else(invalid)?;
    let (date, time) = body.split_once('T').ok_or_else(invalid)?;
    let mut date_parts = date.split('-');
    let (Some(year), Some(month), Some(day), None) = (
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
        date_parts.next(),
    ) else {
        return Err(invalid());
    };
    if year.len() != 4 || month.len() != 2 || day.len() != 2 {
        return Err(invalid());
    }
    let (clock, fraction) = match time.split_once('.') {
        Some((clock, fraction)) => (clock, Some(fraction)),
        None => (time, None),
    };
    let mut clock_parts = clock.split(':');
    let (Some(hour), Some(minute), Some(second), None) = (
        clock_parts.next(),
        clock_parts.next(),
        clock_parts.next(),
        clock_parts.next(),
    ) else {
        return Err(invalid());
    };
    if hour.len() != 2 || minute.len() != 2 || second.len() != 2 {
        return Err(invalid());
    }
    let year = i64::from(digits(year, "year")?);
    let month = digits(month, "month")?;
    let day = digits(day, "day")?;
    let hour = digits(hour, "hour")?;
    let minute = digits(minute, "minute")?;
    let second = digits(second, "second")?;
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return Err(invalid());
    }
    let nanos = match fraction {
        Some(fraction) => {
            if fraction.is_empty()
                || fraction.len() > 12
                || !fraction.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(invalid());
            }
            // Every digit is checked; digits beyond nanoseconds are dropped.
            let kept: String = fraction.chars().take(9).collect();
            let value = digits(&kept, "fraction")?;
            value * 10u32.pow(9 - u32::try_from(kept.len()).map_err(|_| invalid())?)
        }
        None => 0,
    };
    let days = days_from_civil(year, month, day);
    let seconds =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second);
    let seconds = u64::try_from(seconds).map_err(|_| invalid())?;
    Ok(UNIX_EPOCH + Duration::new(seconds, nanos))
}

/// Format a time as `YYYY-MM-DDThh:mm:ssZ` (whole seconds; SAML
/// processors compare at second precision).
pub(crate) fn format_datetime(time: SystemTime) -> Result<String, SamlError> {
    let civil = crate::civil_time::CivilTime::from_system_time(time)
        .map_err(|_| SamlError::structure("a time outside 1970..9999"))?;
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        civil.year, civil.month, civil.day, civil.hour, civil.minute, civil.second
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let time = parse_datetime("2026-12-22T09:05:07Z").unwrap_or(UNIX_EPOCH);
        assert_eq!(
            time.duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            1_797_930_307
        );
        assert_eq!(
            format_datetime(time).unwrap_or_default(),
            "2026-12-22T09:05:07Z"
        );
        let fraction = parse_datetime("2026-12-22T09:05:07.123Z").unwrap_or(UNIX_EPOCH);
        assert_eq!(
            fraction
                .duration_since(time)
                .map(|d| d.as_millis())
                .unwrap_or(0),
            123
        );
    }

    #[test]
    fn refuses_other_forms() {
        for bad in [
            "2026-12-22T09:05:07",
            "2026-12-22T09:05:07+01:00",
            "2026-02-30T00:00:00Z",
            "2026-12-22 09:05:07Z",
            "26-12-22T09:05:07Z",
            "2026-12-22T24:00:00Z",
            "2026-12-22T09:05:07.Z",
            "1969-12-31T23:59:59Z",
            "+2026-12-22T09:05:07Z",
            "2026-12-22T10:00:00.123456789xyZ",
            "2026-12-22T10:00:00.1234567890aZ",
            "2026-12-22T10:00:00.12a4Z",
            "2026-12-22T10:00:00.1234567891234Z",
        ] {
            assert!(parse_datetime(bad).is_err(), "{bad}");
        }
        assert!(parse_datetime("2024-02-29T00:00:00Z").is_ok());
    }
}
