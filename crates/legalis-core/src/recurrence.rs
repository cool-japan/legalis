//! Recurrence rules for [`crate::RecurrencePattern`]: day-level evaluation
//! of the built-in patterns, five-field cron expressions and a subset of
//! RFC 5545 recurrence rules (`RRULE`).
//!
//! # Built-in patterns
//!
//! * `Daily`: every day (from `start` for [`next_occurrence`]).
//! * `Weekly { interval }`: `start`, then every `7 * interval` days.
//! * `Monthly { interval }`: the day of the month of `start`, every
//!   `interval` months from the month of `start`; months without that day
//!   are skipped (as RFC 5545 skips invalid dates).
//! * `Yearly { interval }`: the month and day of `start`, every `interval`
//!   years; a 29 February recurs only in leap years.
//! * `DaysOfWeek { days }`: the listed days (0 = Sunday … 6 = Saturday);
//!   other numbers never match.
//! * `Custom { description }`: a cron expression or an RRULE, parsed by
//!   [`CustomRule::parse`].
//!
//! An `interval` of 0 is invalid ([`RecurrenceError::ZeroInterval`]); 0.1.6
//! divided by it and panicked.
//!
//! # Searching
//!
//! [`next_occurrence`] computes the next date arithmetically, period by
//! period, never day by day over a fixed horizon (0.1.6 gave up after 365
//! days, so a two-yearly rule never found its next date). The search ends
//! after one full cycle of the Gregorian calendar: 400 years are exactly
//! 146 097 days or 20 871 weeks, so month lengths, leap days and weekdays
//! repeat with that period, and a rule that has no occurrence in one cycle
//! of its periods (400 years, 4 800 months, 20 871 weeks or 146 097 days)
//! has none at all. The answer `None` is therefore exact.

pub mod cron;
pub mod rrule;

pub use cron::CronSchedule;
pub use rrule::{Frequency, RRule};

use crate::RecurrencePattern;
use chrono::{Datelike, Duration, NaiveDate};

/// Why a recurrence pattern is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecurrenceError {
    /// `Weekly`, `Monthly` or `Yearly` with interval 0.
    #[error("recurrence interval must be at least 1 ({pattern})")]
    ZeroInterval {
        /// The pattern kind.
        pattern: &'static str,
    },
    /// A cron expression that does not parse.
    #[error("invalid cron expression {expression:?}: {reason}")]
    Cron {
        /// The expression.
        expression: String,
        /// What is wrong.
        reason: String,
    },
    /// An RRULE that does not parse or uses a part this crate does not
    /// evaluate.
    #[error("invalid or unsupported RRULE {rule:?}: {reason}")]
    RRule {
        /// The rule.
        rule: String,
        /// What is wrong.
        reason: String,
    },
}

/// A parsed `Custom` recurrence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CustomRule {
    /// A five-field cron expression.
    Cron(CronSchedule),
    /// An RFC 5545 recurrence rule.
    RRule(RRule),
}

impl CustomRule {
    /// Parses a `Custom` description: an RRULE when it starts with
    /// `RRULE:` or contains `=` (which no cron expression does), a cron
    /// expression otherwise.
    ///
    /// ```
    /// use legalis_core::recurrence::CustomRule;
    /// assert!(matches!(CustomRule::parse("0 0 1 * *"), Ok(CustomRule::Cron(_))));
    /// assert!(matches!(CustomRule::parse("FREQ=YEARLY;INTERVAL=2"), Ok(CustomRule::RRule(_))));
    /// assert!(CustomRule::parse("every now and then").is_err());
    /// ```
    ///
    /// # Errors
    ///
    /// [`RecurrenceError::Cron`] or [`RecurrenceError::RRule`].
    pub fn parse(description: &str) -> Result<Self, RecurrenceError> {
        let text = description.trim();
        if text.to_ascii_uppercase().starts_with("RRULE:") || text.contains('=') {
            RRule::parse(text).map(Self::RRule)
        } else {
            CronSchedule::parse(text).map(Self::Cron)
        }
    }
}

/// Checks a pattern without evaluating it.
///
/// # Errors
///
/// [`RecurrenceError`] for interval 0 and for `Custom` descriptions that do
/// not parse.
pub fn validate(pattern: &RecurrencePattern) -> Result<(), RecurrenceError> {
    match pattern {
        RecurrencePattern::Weekly { interval: 0 } => {
            Err(RecurrenceError::ZeroInterval { pattern: "Weekly" })
        }
        RecurrencePattern::Monthly { interval: 0 } => {
            Err(RecurrenceError::ZeroInterval { pattern: "Monthly" })
        }
        RecurrencePattern::Yearly { interval: 0 } => {
            Err(RecurrenceError::ZeroInterval { pattern: "Yearly" })
        }
        RecurrencePattern::Custom { description } => CustomRule::parse(description).map(|_| ()),
        _ => Ok(()),
    }
}

/// Whether `pattern` (anchored at `start`) occurs on `date`, with the
/// meaning of [`RecurrencePattern::matches`].
///
/// # Errors
///
/// As [`validate`].
pub fn matches(
    pattern: &RecurrencePattern,
    date: NaiveDate,
    start: NaiveDate,
) -> Result<bool, RecurrenceError> {
    validate(pattern)?;
    Ok(match pattern {
        RecurrencePattern::Daily => true,
        RecurrencePattern::DaysOfWeek { days } => {
            days.contains(&date.weekday().num_days_from_sunday())
        }
        RecurrencePattern::Custom { description } => match CustomRule::parse(description)? {
            CustomRule::Cron(cron) => date >= start && cron.matches_date(date),
            CustomRule::RRule(rule) => rule.first_on_or_after(date, start) == Some(date),
        },
        _ => first_builtin_on_or_after(pattern, date, start) == Some(date),
    })
}

/// The first occurrence strictly after `after`, not before `start` and not
/// after `end` (inclusive), with the meaning of
/// [`RecurrencePattern::next_occurrence`].
///
/// # Errors
///
/// As [`validate`].
pub fn next_occurrence(
    pattern: &RecurrencePattern,
    after: NaiveDate,
    start: NaiveDate,
    end: Option<NaiveDate>,
) -> Result<Option<NaiveDate>, RecurrenceError> {
    validate(pattern)?;
    let Some(from) = after.succ_opt() else {
        return Ok(None);
    };
    let from = from.max(start);
    let found = match pattern {
        RecurrencePattern::Custom { description } => match CustomRule::parse(description)? {
            CustomRule::Cron(cron) => cron.first_on_or_after(from),
            CustomRule::RRule(rule) => rule.first_on_or_after(from, start),
        },
        _ => first_builtin_on_or_after(pattern, from, start),
    };
    Ok(found.filter(|d| end.is_none_or(|e| *d <= e)))
}

/// Gregorian cycle lengths in each unit (400 years).
pub(crate) const CYCLE_DAYS: i64 = 146_097;
pub(crate) const CYCLE_WEEKS: i64 = 20_871;
pub(crate) const CYCLE_MONTHS: i64 = 4_800;
pub(crate) const CYCLE_YEARS: i64 = 400;

/// Months since year 0 (`year * 12 + month0`).
pub(crate) fn month_index(d: NaiveDate) -> i64 {
    i64::from(d.year()) * 12 + i64::from(d.month0())
}

/// The date with month index `mi` and day `day`, if it exists.
pub(crate) fn date_at_month_index(mi: i64, day: u32) -> Option<NaiveDate> {
    let year = i32::try_from(mi.div_euclid(12)).ok()?;
    let month = u32::try_from(mi.rem_euclid(12)).ok()? + 1;
    NaiveDate::from_ymd_opt(year, month, day)
}

/// Number of days in the month of `mi`.
pub(crate) fn days_in_month(mi: i64) -> Option<u32> {
    let first = date_at_month_index(mi, 1)?;
    let next = date_at_month_index(mi.checked_add(1)?, 1)?;
    u32::try_from((next - first).num_days()).ok()
}

/// `d + days`, checked.
pub(crate) fn add_days(d: NaiveDate, days: i64) -> Option<NaiveDate> {
    d.checked_add_signed(Duration::try_days(days)?)
}

/// The smallest `k >= 0` with `k * step >= need` (`need` may be negative).
fn ceil_steps(need: i64, step: i64) -> i64 {
    if need <= 0 {
        0
    } else {
        (need + step - 1) / step
    }
}

/// The first occurrence of a built-in (non-`Custom`) pattern on or after
/// `from`, which is not before `start` for every pattern but `Daily` and
/// `DaysOfWeek`.
fn first_builtin_on_or_after(
    pattern: &RecurrencePattern,
    from: NaiveDate,
    start: NaiveDate,
) -> Option<NaiveDate> {
    match pattern {
        RecurrencePattern::Daily => Some(from),
        RecurrencePattern::DaysOfWeek { days } => (0..7).find_map(|k| {
            let d = add_days(from, k)?;
            days.contains(&d.weekday().num_days_from_sunday())
                .then_some(d)
        }),
        RecurrencePattern::Weekly { interval } => {
            let step = 7 * i64::from(*interval);
            let need = (from - start).num_days();
            let k = ceil_steps(need, step);
            add_days(start, k.checked_mul(step)?)
        }
        RecurrencePattern::Monthly { interval } => {
            let step = i64::from(*interval);
            let base = month_index(start);
            let k0 = ceil_steps(month_index(from) - base, step);
            (0..CYCLE_MONTHS).find_map(|j| {
                let mi = base.checked_add(k0.checked_add(j)?.checked_mul(step)?)?;
                date_at_month_index(mi, start.day()).filter(|d| *d >= from && *d >= start)
            })
        }
        RecurrencePattern::Yearly { interval } => {
            let step = i64::from(*interval);
            let base = i64::from(start.year());
            let k0 = ceil_steps(i64::from(from.year()) - base, step);
            (0..CYCLE_YEARS).find_map(|j| {
                let y = base.checked_add(k0.checked_add(j)?.checked_mul(step)?)?;
                let y = i32::try_from(y).ok()?;
                NaiveDate::from_ymd_opt(y, start.month(), start.day())
                    .filter(|d| *d >= from && *d >= start)
            })
        }
        RecurrencePattern::Custom { .. } => None,
    }
}

#[cfg(test)]
mod tests;
