//! `GeneralizedTime` in the form DER and RFC 3161 require
//! (`YYYYMMDDHHMMSS[.fraction]Z`), and the X.509 `Time` of RFC 5280
//! section 4.1.2.5: `UTCTime` (`YYMMDDHHMMSSZ`, years 1950 to 2049) or
//! `GeneralizedTime` without a fraction.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::Tag;
use crate::civil_time::CivilTime;
use crate::error::NetError;

/// Days from 1970-01-01 to the given proleptic Gregorian date.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(month);
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            if leap { 29 } else { 28 }
        }
    }
}

fn digits(text: &[u8]) -> Option<u32> {
    if text.is_empty() || !text.iter().all(u8::is_ascii_digit) {
        return None;
    }
    text.iter().try_fold(0_u32, |acc, d| {
        acc.checked_mul(10)?.checked_add(u32::from(d - b'0'))
    })
}

/// The `UTCTime` tag.
pub(crate) const UTC_TIME: Tag = Tag::universal(23);

/// Parse a DER `GeneralizedTime` (`YYYYMMDDHHMMSS[.f{1,9}]Z`).
pub(crate) fn parse_generalized_time(text: &[u8]) -> Option<SystemTime> {
    if text.len() < 15 || text.last() != Some(&b'Z') {
        return None;
    }
    let year = i64::from(digits(text.get(0..4)?)?);
    calendar(year, text.get(4..)?)
}

/// Parse a DER `UTCTime` as RFC 5280 profiles it: exactly `YYMMDDHHMMSSZ`,
/// `YY` below 50 meaning 20YY and from 50 meaning 19YY.
pub(crate) fn parse_utc_time(text: &[u8]) -> Option<SystemTime> {
    if text.len() != 13 || text.last() != Some(&b'Z') {
        return None;
    }
    let yy = i64::from(digits(text.get(0..2)?)?);
    let year = if yy < 50 { 2000 + yy } else { 1900 + yy };
    calendar(year, text.get(2..)?)
}

/// Parse an X.509 `Time` (RFC 5280 section 4.1.2.5): a `UTCTime`, or a
/// `GeneralizedTime` without fractional seconds.
pub(crate) fn parse_x509_time(tag: Tag, text: &[u8]) -> Option<SystemTime> {
    if tag == UTC_TIME {
        parse_utc_time(text)
    } else if tag == Tag::GENERALIZED_TIME && text.len() == 15 {
        parse_generalized_time(text)
    } else {
        None
    }
}

/// Encode `time` as RFC 5280 requires: `UTCTime` for the years 1950 to
/// 2049, `GeneralizedTime` otherwise, whole seconds (the fraction is
/// dropped).
pub(crate) fn format_x509_time(time: SystemTime) -> Result<(Tag, String), NetError> {
    let civil = CivilTime::from_system_time(time)?;
    let rest = format!(
        "{:02}{:02}{:02}{:02}{:02}Z",
        civil.month, civil.day, civil.hour, civil.minute, civil.second
    );
    if (1950..2050).contains(&civil.year) {
        Ok((UTC_TIME, format!("{:02}{rest}", civil.year % 100)))
    } else if (0..10_000).contains(&civil.year) {
        Ok((Tag::GENERALIZED_TIME, format!("{:04}{rest}", civil.year)))
    } else {
        Err(NetError::invalid_request(
            "a time outside the years 0 to 9999",
        ))
    }
}

/// `MMDDHHMMSS[.f]Z` after the year.
fn calendar(year: i64, text: &[u8]) -> Option<SystemTime> {
    let month = digits(text.get(0..2)?)?;
    let day = digits(text.get(2..4)?)?;
    let hour = digits(text.get(4..6)?)?;
    let minute = digits(text.get(6..8)?)?;
    let second = digits(text.get(8..10)?)?;
    let rest = text.get(10..text.len().checked_sub(1)?)?;
    let nanos = match rest {
        [] => 0,
        [b'.', fraction @ ..] => {
            // DER: at least one digit, no trailing zero, at most nanoseconds.
            if fraction.is_empty() || fraction.len() > 9 || fraction.last() == Some(&b'0') {
                return None;
            }
            let value = digits(fraction)?;
            let scale = 10_u32.checked_pow(9 - u32::try_from(fraction.len()).ok()?)?;
            value.checked_mul(scale)?
        }
        _ => return None,
    };
    if !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    let seconds = days * 86_400 + i64::from(hour * 3600 + minute * 60 + second);
    if seconds >= 0 {
        let secs = u64::try_from(seconds).ok()?;
        UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
    } else {
        let secs = u64::try_from(-seconds).ok()?;
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(secs))?
            .checked_add(Duration::from_nanos(u64::from(nanos)))
    }
}

#[cfg(any(test, feature = "test-util"))]
/// Format `time` as a DER `GeneralizedTime` with up to microsecond
/// precision (trailing zeros of the fraction removed).
pub(crate) fn format_generalized_time(time: SystemTime) -> Result<String, NetError> {
    let civil = CivilTime::from_system_time(time)?;
    let mut out = format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        civil.year, civil.month, civil.day, civil.hour, civil.minute, civil.second
    );
    if civil.micros != 0 {
        let fraction = format!("{:06}", civil.micros);
        out.push('.');
        out.push_str(fraction.trim_end_matches('0'));
    }
    out.push('Z');
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats() -> Result<(), NetError> {
        let t = parse_generalized_time(b"20261222120000Z");
        assert_eq!(
            t,
            UNIX_EPOCH.checked_add(Duration::from_secs(1_797_940_800))
        );
        let fractional = parse_generalized_time(b"20261222120000.123Z");
        assert_eq!(
            fractional,
            UNIX_EPOCH.checked_add(Duration::new(1_797_940_800, 123_000_000))
        );
        assert_eq!(
            parse_generalized_time(b"19691231235959Z"),
            UNIX_EPOCH.checked_sub(Duration::from_secs(1))
        );
        for bad in [
            &b"20261222120000"[..],
            b"20261222120000.Z",
            b"20261222120000.10Z",
            b"20261322120000Z",
            b"20260230120000Z",
            b"20261222126000Z",
            b"2026122212000Z",
            b"20261222120000+0100",
        ] {
            assert_eq!(parse_generalized_time(bad), None, "{bad:?}");
        }
        assert!(parse_generalized_time(b"20240229000000Z").is_some());

        // UTCTime: the RFC 5280 century window.
        assert_eq!(
            parse_utc_time(b"261222120000Z"),
            UNIX_EPOCH.checked_add(Duration::from_secs(1_797_940_800))
        );
        assert_eq!(
            parse_utc_time(b"500101000000Z"),
            UNIX_EPOCH.checked_sub(Duration::from_secs(631_152_000))
        );
        for bad in [
            &b"2612221200Z"[..],
            b"261222120000",
            b"2612221200000Z",
            b"261222120000+0100",
            b"261322120000Z",
        ] {
            assert_eq!(parse_utc_time(bad), None, "{bad:?}");
        }
        assert!(parse_x509_time(Tag::GENERALIZED_TIME, b"20261222120000.5Z").is_none());
        assert!(parse_x509_time(UTC_TIME, b"261222120000Z").is_some());
        let (tag, text) = format_x509_time(UNIX_EPOCH + Duration::from_secs(1_797_940_800))?;
        assert_eq!((tag, text.as_str()), (UTC_TIME, "261222120000Z"));
        let far = UNIX_EPOCH + Duration::from_secs(2_556_144_000);
        let (tag, text) = format_x509_time(far)?;
        assert_eq!(
            (tag, text.as_str()),
            (Tag::GENERALIZED_TIME, "20510101000000Z")
        );
        assert!(parse_generalized_time(b"21000229000000Z").is_none());

        let time = UNIX_EPOCH + Duration::new(1_797_940_800, 120_000_000);
        assert_eq!(format_generalized_time(time)?, "20261222120000.12Z");
        assert_eq!(
            parse_generalized_time(format_generalized_time(time)?.as_bytes()),
            Some(time)
        );
        Ok(())
    }
}
