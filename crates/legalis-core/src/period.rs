//! Legal period arithmetic: calendar months and years, statutory periods,
//! business-day adjustment, clear days and ages.
//!
//! Statutes count time in calendar units with rules that differ between
//! legal systems. A month is not 30 days and a year is not 365 days; whether
//! the first day counts, on which day a period of months ends, and what
//! happens when that day is a Sunday are fixed by law. This module models
//! the published rules exactly and lets the caller choose which family of
//! rules applies. It works on dates: periods expressed in hours (Japanese
//! Civil Code art. 139, Regulation 1182/71 art. 3(2)(a)) are not modelled.
//!
//! # Contents
//!
//! * [`months`]: adding calendar months and years with an explicit
//!   end-of-month rule ([`EndOfMonth`]).
//! * [`calendar`]: the injected business-day calendar
//!   ([`BusinessDayCalendar`]) with weekend and holiday-set implementations;
//!   no national holiday table is built in.
//! * [`rules`]: periods running forward from an event or from the beginning
//!   of a day ([`PeriodRules::period_end`]) and backward from an event
//!   ([`PeriodRules::period_before`]), with named rule families:
//!   * Japanese Civil Code (民法) arts. 138-143,
//!     [`PeriodRules::japan_civil_code`];
//!   * BGB §§ 187-193, [`PeriodRules::germany_bgb`];
//!   * Abgabenordnung § 108, [`PeriodRules::germany_ao`];
//!   * Regulation (EEC, Euratom) No 1182/71, art. 3,
//!     [`PeriodRules::eu_regulation_1182_71`];
//!   * Civil Procedure Rules r. 2.8 and r. 2.10 with the corresponding date
//!     rule of *Dodds v Walker* \[1981\] 1 WLR 1027 (HL),
//!     [`PeriodRules::england_wales_cpr`].
//! * [`clear_days`]: the common-law "clear days" convention (Companies Act
//!   2006 s. 360, CPR r. 2.8(3)).
//! * [`age`]: when a person attains an age ([`AgeRule`]): Japan's Act on
//!   the Calculation of Ages (年齢計算ニ関スル法律) with Civil Code art. 143,
//!   BGB § 187(2) sentence 2, the Family Law Reform Act 1969 s. 9 and the
//!   older common-law rule of *Re Shurey* \[1918\] 1 Ch 263.
//!
//! # Example
//!
//! ```
//! use chrono::NaiveDate;
//! use legalis_core::period::{
//!     PeriodLength, PeriodRules, PeriodStart, calendar::EveryDayCalendar,
//! };
//!
//! let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).ok_or("date");
//! // A contract concluded during 28 February 2025 with a one-month period.
//! let start = PeriodStart::Event(d(2025, 2, 28)?);
//! let month = PeriodLength::months(1);
//! let jp = PeriodRules::japan_civil_code().period_end(start, month, &EveryDayCalendar)?;
//! let de = PeriodRules::germany_bgb().period_end(start, month, &EveryDayCalendar)?;
//! // Civil Code art. 143(2): counting starts on 1 March, the period ends on
//! // the day before 1 April. BGB § 188(2): it ends on the 28th of March.
//! assert_eq!(jp.last_day, d(2025, 3, 31)?);
//! assert_eq!(de.last_day, d(2025, 3, 28)?);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

pub mod age;
pub mod calendar;
pub mod clear_days;
pub mod months;
pub mod rules;

#[cfg(test)]
mod tests;

pub use age::{AgeRule, LeapDayBirthday};
pub use calendar::BusinessDayCalendar;
pub use months::EndOfMonth;
pub use rules::{
    BackwardPeriod, CorrespondingDay, LastDayAdjustment, PeriodEnd, PeriodLength, PeriodRules,
    PeriodStart, PeriodUnit,
};

use chrono::NaiveDate;

/// Why a period could not be computed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PeriodError {
    /// A date left the range that [`chrono::NaiveDate`] can represent.
    #[error("date out of range: {0}")]
    OutOfRange(String),
    /// The business-day calendar had no business day in the searched span.
    #[error("no business day within {searched} days from {from}")]
    NoBusinessDay {
        /// The date from which the search started.
        from: NaiveDate,
        /// How many days were searched.
        searched: u32,
    },
    /// The selected rules do not define the requested computation.
    #[error("{rules} does not define {what}")]
    Undefined {
        /// Name of the rule family.
        rules: &'static str,
        /// What is not defined.
        what: String,
    },
    /// The input is not a period (for example a length of zero, or a date
    /// of birth after the date asked about).
    #[error("invalid period: {0}")]
    Invalid(String),
}

/// `date + days`, as a [`PeriodError::OutOfRange`] instead of `None`.
pub(crate) fn plus_days(date: NaiveDate, days: u64) -> Result<NaiveDate, PeriodError> {
    date.checked_add_days(chrono::Days::new(days))
        .ok_or_else(|| PeriodError::OutOfRange(format!("{date} + {days} days")))
}

/// `date - days`, as a [`PeriodError::OutOfRange`] instead of `None`.
pub(crate) fn minus_days(date: NaiveDate, days: u64) -> Result<NaiveDate, PeriodError> {
    date.checked_sub_days(chrono::Days::new(days))
        .ok_or_else(|| PeriodError::OutOfRange(format!("{date} - {days} days")))
}
