//! The common-law "clear days" convention.
//!
//! "Clear days" excludes both the day from which the period is counted and
//! the day on which it ends. Companies Act 2006 s. 360(2): in the provisions
//! on notice of meetings, periods of notice are "clear days", excluding the
//! day of the meeting and the day on which the notice is given. CPR
//! r. 2.8(3) uses the same definition for procedural periods whose end is
//! defined by an event. A statute that requires "not less than 14 clear
//! days' notice" of a meeting on day `M` therefore needs notice on or
//! before `M - 15`.
//!
//! When a notice is treated as given (for example the deemed delivery
//! rules of Companies Act 2006 s. 1147) is a separate question; these
//! functions take the day of giving as input.
//!
//! ```
//! use chrono::NaiveDate;
//! use legalis_core::period::clear_days;
//!
//! let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).ok_or("date");
//! // Fourteen clear days before a meeting on 30 June: notice by 15 June.
//! assert_eq!(clear_days::latest_notice_day(d(2026, 6, 30)?, 14)?, d(2026, 6, 15)?);
//! assert_eq!(clear_days::clear_days_between(d(2026, 6, 15)?, d(2026, 6, 30)?), 14);
//! assert!(clear_days::has_clear_days(d(2026, 6, 15)?, d(2026, 6, 30)?, 14));
//! assert!(!clear_days::has_clear_days(d(2026, 6, 16)?, d(2026, 6, 30)?, 14));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use chrono::NaiveDate;

use super::{PeriodError, minus_days, plus_days};

/// The number of whole days strictly between `notice` and `event` (0 if
/// `event` is not at least two days after `notice`).
#[must_use]
pub fn clear_days_between(notice: NaiveDate, event: NaiveDate) -> u64 {
    let gap = event.signed_duration_since(notice).num_days() - 1;
    u64::try_from(gap).unwrap_or(0)
}

/// Whether at least `days` clear days lie between `notice` and `event`.
#[must_use]
pub fn has_clear_days(notice: NaiveDate, event: NaiveDate, days: u32) -> bool {
    clear_days_between(notice, event) >= u64::from(days)
}

/// The latest day on which notice can be given so that `days` clear days
/// remain before `event`: `event - days - 1`.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] at the start of chrono's range.
pub fn latest_notice_day(event: NaiveDate, days: u32) -> Result<NaiveDate, PeriodError> {
    minus_days(event, u64::from(days) + 1)
}

/// The earliest day for an event so that `days` clear days follow notice
/// given on `notice`: `notice + days + 1`.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] at the end of chrono's range.
pub fn earliest_event_day(notice: NaiveDate, days: u32) -> Result<NaiveDate, PeriodError> {
    plus_days(notice, u64::from(days) + 1)
}
