//! Five-field cron expressions (POSIX `crontab`, with the Vixie / cronie
//! extensions), evaluated per day.
//!
//! Syntax of `minute hour day-of-month month day-of-week`, as specified by
//! POSIX.1-2017 `crontab` and extended by Vixie cron's `crontab(5)`:
//!
//! * each field is a comma-separated list of items; an item is `*`, a
//!   number, or a range `a-b` (`a <= b`), optionally followed by `/step`
//!   (`step >= 1`); `a/step` means `a-max/step` (cronie);
//! * ranges: minute 0–59, hour 0–23, day of month 1–31, month 1–12 or
//!   `JAN`–`DEC`, day of week 0–7 or `SUN`–`SAT` (0 and 7 are Sunday);
//!   names are not case-sensitive and are allowed as single values and
//!   range ends;
//! * the macros `@yearly` / `@annually`, `@monthly`, `@weekly`, `@daily` /
//!   `@midnight` and `@hourly` stand for `0 0 1 1 *`, `0 0 1 * *`,
//!   `0 0 * * 0`, `0 0 * * *` and `0 * * * *`; `@reboot` is not a schedule
//!   and is rejected.
//!
//! **Day rule** (`crontab(5)`): when both the day-of-month and the
//! day-of-week field are restricted (do not start with `*`), a day matches
//! when *either* matches; otherwise both must match (an unrestricted field
//! matches every day). So `0 0 1,15 * 1` fires on the 1st, the 15th and
//! every Monday.
//!
//! A date matches when the schedule fires at some time of that day, which
//! is the case exactly when its month and day rule match (the minute and
//! hour fields are never empty).

use super::{CYCLE_MONTHS, RecurrenceError, date_at_month_index, days_in_month, month_index};
use chrono::{Datelike, NaiveDate, NaiveDateTime, Timelike};

/// A parsed cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: u64,
    hours: u32,
    days_of_month: u32,
    months: u16,
    days_of_week: u8,
    dom_restricted: bool,
    dow_restricted: bool,
}

const MONTH_NAMES: [&str; 12] = [
    "JAN", "FEB", "MAR", "APR", "MAY", "JUN", "JUL", "AUG", "SEP", "OCT", "NOV", "DEC",
];
const DAY_NAMES: [&str; 7] = ["SUN", "MON", "TUE", "WED", "THU", "FRI", "SAT"];

/// The longest expression accepted (a bound on what is parsed).
const MAX_EXPRESSION_LEN: usize = 1024;

struct Field {
    min: u32,
    max: u32,
    names: &'static [&'static str],
    /// Value of the first name (1 for months, 0 for days).
    name_base: u32,
}

impl CronSchedule {
    /// Parses a cron expression (see the [module documentation](self)).
    ///
    /// ```
    /// use legalis_core::recurrence::CronSchedule;
    /// use chrono::NaiveDate;
    ///
    /// let monthly = CronSchedule::parse("0 0 1 * *")?;
    /// let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
    /// assert!(monthly.matches_date(d(2024, 3, 1)));
    /// assert!(!monthly.matches_date(d(2024, 3, 2)));
    /// assert_eq!(monthly.first_on_or_after(d(2024, 3, 2)), Some(d(2024, 4, 1)));
    /// # Ok::<(), legalis_core::recurrence::RecurrenceError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`RecurrenceError::Cron`] naming what is wrong.
    pub fn parse(expression: &str) -> Result<Self, RecurrenceError> {
        let err = |reason: String| RecurrenceError::Cron {
            expression: expression.chars().take(80).collect(),
            reason,
        };
        if expression.len() > MAX_EXPRESSION_LEN {
            return Err(err(format!("longer than {MAX_EXPRESSION_LEN} bytes")));
        }
        let text = expression.trim();
        let expanded = match text.to_ascii_lowercase().as_str() {
            "@yearly" | "@annually" => "0 0 1 1 *".to_string(),
            "@monthly" => "0 0 1 * *".to_string(),
            "@weekly" => "0 0 * * 0".to_string(),
            "@daily" | "@midnight" => "0 0 * * *".to_string(),
            "@hourly" => "0 * * * *".to_string(),
            other if other.starts_with('@') => {
                return Err(err(format!("{other} is not a schedule")));
            }
            _ => text.to_string(),
        };
        let fields: Vec<&str> = expanded.split_whitespace().collect();
        if fields.len() != 5 {
            return Err(err(format!("expected 5 fields, found {}", fields.len())));
        }
        let minute = Field {
            min: 0,
            max: 59,
            names: &[],
            name_base: 0,
        };
        let hour = Field {
            min: 0,
            max: 23,
            names: &[],
            name_base: 0,
        };
        let dom = Field {
            min: 1,
            max: 31,
            names: &[],
            name_base: 0,
        };
        let month = Field {
            min: 1,
            max: 12,
            names: &MONTH_NAMES,
            name_base: 1,
        };
        let dow = Field {
            min: 0,
            max: 7,
            names: &DAY_NAMES,
            name_base: 0,
        };
        let minutes = parse_field(fields[0], &minute).map_err(|r| err(format!("minute: {r}")))?;
        let hours = parse_field(fields[1], &hour).map_err(|r| err(format!("hour: {r}")))?;
        let doms = parse_field(fields[2], &dom).map_err(|r| err(format!("day of month: {r}")))?;
        let months = parse_field(fields[3], &month).map_err(|r| err(format!("month: {r}")))?;
        let dows = parse_field(fields[4], &dow).map_err(|r| err(format!("day of week: {r}")))?;
        // 7 is Sunday as well as 0.
        let mut dow_bits = dows & 0x7f;
        if dows & (1 << 7) != 0 {
            dow_bits |= 1;
        }
        Ok(Self {
            minutes,
            hours: u32::try_from(hours).map_err(|_| err("hour out of range".into()))?,
            days_of_month: u32::try_from(doms).map_err(|_| err("day out of range".into()))?,
            months: u16::try_from(months).map_err(|_| err("month out of range".into()))?,
            days_of_week: u8::try_from(dow_bits).map_err(|_| err("weekday out of range".into()))?,
            dom_restricted: !fields[2].starts_with('*'),
            dow_restricted: !fields[4].starts_with('*'),
        })
    }

    /// Whether the schedule fires at some time on `date`.
    #[must_use]
    pub fn matches_date(&self, date: NaiveDate) -> bool {
        if self.months & (1 << date.month()) == 0 {
            return false;
        }
        let dom = self.days_of_month & (1 << date.day()) != 0;
        let dow = self.days_of_week & (1 << date.weekday().num_days_from_sunday()) != 0;
        if self.dom_restricted && self.dow_restricted {
            dom || dow
        } else {
            dom && dow
        }
    }

    /// Whether the schedule fires at `at` (to the minute).
    #[must_use]
    pub fn fires_at(&self, at: NaiveDateTime) -> bool {
        self.matches_date(at.date())
            && self.hours & (1 << at.hour()) != 0
            && self.minutes & (1 << at.minute()) != 0
    }

    /// The first date on or after `from` on which the schedule fires, or
    /// `None` when there is none (exact: one Gregorian cycle is searched,
    /// see [`crate::recurrence`]).
    #[must_use]
    pub fn first_on_or_after(&self, from: NaiveDate) -> Option<NaiveDate> {
        let base = month_index(from);
        for j in 0..=CYCLE_MONTHS {
            let mi = base.checked_add(j)?;
            let first = date_at_month_index(mi, 1)?;
            if self.months & (1 << first.month()) == 0 {
                continue;
            }
            let start_day = if j == 0 { from.day() } else { 1 };
            for day in start_day..=days_in_month(mi)? {
                let d = date_at_month_index(mi, day)?;
                if self.matches_date(d) {
                    return Some(d);
                }
            }
        }
        None
    }
}

/// Parses one field into a bit set (bit `v` set for value `v`).
fn parse_field(text: &str, field: &Field) -> Result<u64, String> {
    if text.is_empty() {
        return Err("empty field".into());
    }
    let mut bits = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .parse()
                    .map_err(|_| format!("step {s:?} is not a number"))?;
                if step == 0 {
                    return Err("step 0".into());
                }
                (r, Some(step))
            }
            None => (item, None),
        };
        let (lo, hi) = if range == "*" {
            (field.min, field.max)
        } else if let Some((a, b)) = range.split_once('-') {
            let lo = value(a, field)?;
            let hi = value(b, field)?;
            if lo > hi {
                return Err(format!("range {range:?} runs backwards"));
            }
            (lo, hi)
        } else {
            let v = value(range, field)?;
            // `a/step` runs to the end of the field (cronie).
            if step.is_some() {
                (v, field.max)
            } else {
                (v, v)
            }
        };
        let step = step.unwrap_or(1);
        let mut v = lo;
        while v <= hi {
            bits |= 1u64 << v;
            v = v.saturating_add(step);
        }
    }
    Ok(bits)
}

/// One value: a number in range or a name.
fn value(text: &str, field: &Field) -> Result<u32, String> {
    let upper = text.to_ascii_uppercase();
    if let Some(i) = field.names.iter().position(|n| *n == upper) {
        let i = u32::try_from(i).map_err(|_| "name index".to_string())?;
        return Ok(field.name_base + i);
    }
    let v: u32 = text
        .parse()
        .map_err(|_| format!("{text:?} is not a number or name"))?;
    if v < field.min || v > field.max {
        return Err(format!("{v} is outside {}-{}", field.min, field.max));
    }
    Ok(v)
}
