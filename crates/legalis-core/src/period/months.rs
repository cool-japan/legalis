//! Adding and subtracting calendar months and years.
//!
//! A calendar month has 28 to 31 days, so "one month after 31 January" needs
//! a rule for the day that does not exist. [`EndOfMonth`] names the two rules
//! in use:
//!
//! * [`EndOfMonth::Clamp`]: the missing day becomes the last day of the
//!   target month (31 January + 1 month = 28 or 29 February). This is the
//!   rule of the statutes on periods: Japanese Civil Code art. 143(2)
//!   proviso, BGB § 188(3), Regulation 1182/71 art. 3(2)(c) second
//!   subparagraph, and the corresponding date rule of *Dodds v Walker*
//!   \[1981\] 1 WLR 1027 (HL).
//! * [`EndOfMonth::KeepEndOfMonth`]: a date that is the last day of its
//!   month moves to the last day of the target month (28 February 2025 + 1
//!   month = 31 March 2025); any other date is clamped. This is the
//!   end-of-month convention of financial-market schedules. It is not a
//!   statutory rule for legal periods.
//!
//! Neither rule makes adding and subtracting inverse operations: under
//! `Clamp`, 31 January + 1 month - 1 month is 28 January. For days 1 to 28
//! the round trip is exact.

use chrono::{Datelike, NaiveDate};

use super::PeriodError;

/// What happens when the target month has no day with the start's number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum EndOfMonth {
    /// The last day of the target month replaces a day it does not have
    /// (statutory rule; see the [module documentation](self)).
    #[default]
    Clamp,
    /// The last day of a month maps to the last day of the target month;
    /// other days are clamped (financial-market convention).
    KeepEndOfMonth,
}

/// Number of days in `month` (1-12) of `year`, or `None` for an invalid
/// month or a year outside chrono's range.
#[must_use]
pub fn days_in_month(year: i32, month: u32) -> Option<u32> {
    let first = NaiveDate::from_ymd_opt(year, month, 1)?;
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year.checked_add(1)?, 1, 1)?
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)?
    };
    u32::try_from(next.signed_duration_since(first).num_days()).ok()
}

/// The last day of `month` of `year`.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] for an invalid month or a year outside
/// chrono's range.
pub fn last_day_of_month(year: i32, month: u32) -> Result<NaiveDate, PeriodError> {
    days_in_month(year, month)
        .and_then(|days| NaiveDate::from_ymd_opt(year, month, days))
        .ok_or_else(|| PeriodError::OutOfRange(format!("month {year}-{month:02}")))
}

/// Whether `date` is the last day of its month.
#[must_use]
pub fn is_last_day_of_month(date: NaiveDate) -> bool {
    date.succ_opt()
        .is_none_or(|next| next.month() != date.month())
}

/// The year and month `months` calendar months after (or before, if
/// negative) `year`-`month`.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] if the year leaves the range of `i32`.
pub fn shift_month(year: i32, month: u32, months: i64) -> Result<(i32, u32), PeriodError> {
    let index = i64::from(year) * 12 + i64::from(month) - 1;
    let shifted = index
        .checked_add(months)
        .ok_or_else(|| PeriodError::OutOfRange(format!("{year}-{month:02} + {months} months")))?;
    let new_year = i32::try_from(shifted.div_euclid(12))
        .map_err(|_| PeriodError::OutOfRange(format!("{year}-{month:02} + {months} months")))?;
    // rem_euclid(12) is in 0..12, so the cast cannot truncate.
    let new_month = u32::try_from(shifted.rem_euclid(12) + 1)
        .map_err(|_| PeriodError::OutOfRange(format!("{year}-{month:02} + {months} months")))?;
    Ok((new_year, new_month))
}

/// The day numbered `day` in `month` of `year` if that month has it
/// ("the corresponding day", 応当日, entsprechender Tag), else `None`.
#[must_use]
pub fn corresponding_day(year: i32, month: u32, day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(year, month, day)
}

/// `date` plus `months` calendar months (negative to subtract) under the
/// end-of-month rule `rule`.
///
/// ```
/// use chrono::NaiveDate;
/// use legalis_core::period::months::{add_months, EndOfMonth};
///
/// let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).ok_or("date");
/// assert_eq!(add_months(d(2024, 1, 31)?, 1, EndOfMonth::Clamp)?, d(2024, 2, 29)?);
/// assert_eq!(add_months(d(2025, 1, 31)?, 1, EndOfMonth::Clamp)?, d(2025, 2, 28)?);
/// assert_eq!(add_months(d(2025, 2, 28)?, 1, EndOfMonth::Clamp)?, d(2025, 3, 28)?);
/// assert_eq!(add_months(d(2025, 2, 28)?, 1, EndOfMonth::KeepEndOfMonth)?, d(2025, 3, 31)?);
/// assert_eq!(add_months(d(2025, 3, 31)?, -1, EndOfMonth::Clamp)?, d(2025, 2, 28)?);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] if the result is outside chrono's range.
pub fn add_months(
    date: NaiveDate,
    months: i64,
    rule: EndOfMonth,
) -> Result<NaiveDate, PeriodError> {
    let (year, month) = shift_month(date.year(), date.month(), months)?;
    let last = last_day_of_month(year, month)?;
    if rule == EndOfMonth::KeepEndOfMonth && is_last_day_of_month(date) {
        return Ok(last);
    }
    Ok(corresponding_day(year, month, date.day()).unwrap_or(last))
}

/// `date` plus `years` calendar years (negative to subtract): twelve
/// months per year under `rule`, so 29 February + 1 year is 28 February
/// under both rules.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] if the result is outside chrono's range.
pub fn add_years(date: NaiveDate, years: i64, rule: EndOfMonth) -> Result<NaiveDate, PeriodError> {
    let months = years
        .checked_mul(12)
        .ok_or_else(|| PeriodError::OutOfRange(format!("{date} + {years} years")))?;
    add_months(date, months, rule)
}

/// Whole calendar months from `from` to `to` under [`EndOfMonth::Clamp`]:
/// the largest `n` with `add_months(from, n) <= to` (negative if `to` is
/// before `from`, then the smallest `n` with `add_months(from, n) >= to`).
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] if an intermediate date leaves chrono's
/// range.
pub fn whole_months_between(from: NaiveDate, to: NaiveDate) -> Result<i64, PeriodError> {
    let estimate = (i64::from(to.year()) - i64::from(from.year())) * 12 + i64::from(to.month())
        - i64::from(from.month());
    if to >= from {
        let mut n = estimate.max(0) + 1;
        while n > 0 && add_months(from, n, EndOfMonth::Clamp)? > to {
            n -= 1;
        }
        Ok(n)
    } else {
        let mut n = estimate.min(0) - 1;
        while n < 0 && add_months(from, n, EndOfMonth::Clamp)? < to {
            n += 1;
        }
        Ok(n)
    }
}
