//! UTC calendar fields from a [`SystemTime`], for the date formats of
//! RFC 5322 (`Date:` header) and RFC 3339 / RFC 5424 (syslog timestamps).

use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::NetError;

/// A UTC instant broken into calendar fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CivilTime {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) hour: u32,
    pub(crate) minute: u32,
    pub(crate) second: u32,
    pub(crate) micros: u32,
    /// 0 = Sunday.
    pub(crate) weekday: u32,
}

const DAY_NAMES: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

impl CivilTime {
    /// Break `time` into UTC fields.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] for times before 1970 or after
    /// year 9999 (neither RFC 3339 nor RFC 5322 dates can express them in
    /// the forms used here).
    pub(crate) fn from_system_time(time: SystemTime) -> Result<Self, NetError> {
        let since = time
            .duration_since(UNIX_EPOCH)
            .map_err(|_| NetError::invalid_request("the clock reports a time before 1970-01-01"))?;
        let secs = since.as_secs();
        let days = i64::try_from(secs / 86_400)
            .map_err(|_| NetError::invalid_request("the clock reports a time beyond year 9999"))?;
        let rem = secs % 86_400;
        let (year, month, day) = civil_from_days(days);
        if year > 9999 {
            return Err(NetError::invalid_request(
                "the clock reports a time beyond year 9999",
            ));
        }
        // 1970-01-01 was a Thursday (4).
        let weekday = u32::try_from((days + 4).rem_euclid(7)).unwrap_or(0);
        Ok(Self {
            year,
            month,
            day,
            hour: u32::try_from(rem / 3600).unwrap_or(0),
            minute: u32::try_from((rem % 3600) / 60).unwrap_or(0),
            second: u32::try_from(rem % 60).unwrap_or(0),
            micros: since.subsec_micros(),
            weekday,
        })
    }

    /// RFC 5322 `date-time` in UTC: `Tue, 22 Dec 2026 09:05:00 +0000`.
    pub(crate) fn rfc5322(&self) -> String {
        let day_name = DAY_NAMES
            .get(self.weekday as usize)
            .copied()
            .unwrap_or("Sun");
        let month_name = MONTH_NAMES
            .get(self.month.saturating_sub(1) as usize)
            .copied()
            .unwrap_or("Jan");
        format!(
            "{day_name}, {:02} {month_name} {:04} {:02}:{:02}:{:02} +0000",
            self.day, self.year, self.hour, self.minute, self.second
        )
    }

    /// RFC 3339 timestamp in UTC with microseconds, as RFC 5424 allows:
    /// `2026-12-22T09:05:00.123456Z`.
    pub(crate) fn rfc3339_micros(&self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:06}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.micros
        )
    }
}

/// Days since 1970-01-01 to (year, month, day) in the proleptic Gregorian
/// calendar (Howard Hinnant's `civil_from_days`).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (
        year,
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(secs: u64, micros: u32) -> Result<CivilTime, NetError> {
        CivilTime::from_system_time(
            UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_micros(u64::from(micros)),
        )
    }

    #[test]
    fn epoch_and_known_dates() -> Result<(), NetError> {
        assert_eq!(at(0, 0)?.rfc5322(), "Thu, 01 Jan 1970 00:00:00 +0000");
        // 2000-02-29 12:34:56 UTC (leap day).
        assert_eq!(
            at(951_827_696, 0)?.rfc5322(),
            "Tue, 29 Feb 2000 12:34:56 +0000"
        );
        // 2026-12-22 09:05:00.000042 UTC.
        let t = at(1_797_930_300, 42)?;
        assert_eq!(t.rfc3339_micros(), "2026-12-22T09:05:00.000042Z");
        assert_eq!(t.rfc5322(), "Tue, 22 Dec 2026 09:05:00 +0000");
        Ok(())
    }

    #[test]
    fn agrees_with_httpdate_for_many_instants() -> Result<(), NetError> {
        let mut secs = 0_u64;
        while secs < 4_102_444_800 {
            let time = UNIX_EPOCH + Duration::from_secs(secs);
            let ours = CivilTime::from_system_time(time)?.rfc5322();
            let theirs = httpdate::fmt_http_date(time).replace("GMT", "+0000");
            assert_eq!(ours, theirs);
            secs += 7_777_777;
        }
        Ok(())
    }

    #[test]
    fn rejects_times_before_the_epoch() {
        let before = UNIX_EPOCH - Duration::from_secs(1);
        assert!(CivilTime::from_system_time(before).is_err());
    }
}
