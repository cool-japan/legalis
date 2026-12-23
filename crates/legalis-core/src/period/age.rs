//! When a person attains an age.
//!
//! Legal systems disagree on the moment a person becomes `n` years old, and
//! the difference decides cases on the boundary (school entry, voting age,
//! majority, pension age) and for people born on 29 February.
//!
//! | rule | attained | 29 February births, common year |
//! |---|---|---|
//! | [`AgeRule::EndOfDayBeforeAnniversary`]: Japan, Act on the Calculation of Ages (年齢計算ニ関スル法律) art. 1 with Civil Code art. 143; Germany, BGB § 187(2) sentence 2 with § 188(2) second alternative and § 188(3) | at the end of the day before the anniversary | at the end of 28 February (the month has no corresponding day, so the period ends on its last day) |
//! | [`AgeRule::StartOfDayBeforeAnniversary`]: the older common-law rule, *Re Shurey* \[1918\] 1 Ch 263 | at the first moment of the day before the anniversary | depends on the anniversary the caller chooses |
//! | [`AgeRule::StartOfAnniversary`]: England and Wales, Family Law Reform Act 1969 s. 9 | at the commencement of the anniversary | the Act does not say; the caller chooses 28 February or 1 March |
//!
//! Every rule names an *attainment day*: the calendar day on (or at the
//! end of) which the age is attained ([`attainment_day`]). Because an age
//! can be attained at the end of a day, "how old is the person on day D"
//! has two answers, and both are provided: [`age_at_start_of`] and
//! [`age_at_end_of`]. Japanese statutes that test an age "on" a day treat
//! the attainment day as the day the age is reached, so they use
//! [`age_at_end_of`]:
//!
//! ```
//! use chrono::NaiveDate;
//! use legalis_core::period::age::{age_at_end_of, attainment_day, AgeRule};
//!
//! let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).ok_or("date");
//! let rule = AgeRule::EndOfDayBeforeAnniversary;
//! // Born on 11 July 2004; polling day 10 July 2022. The 18th year ends at
//! // the end of 10 July 2022, so the person is 18 on polling day (Public
//! // Offices Election Act art. 9: "満十八年以上").
//! assert_eq!(attainment_day(d(2004, 7, 11)?, 18, rule)?, d(2022, 7, 10)?);
//! assert_eq!(age_at_end_of(d(2004, 7, 11)?, d(2022, 7, 10)?, rule)?, 18);
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

use chrono::{Datelike, NaiveDate};

use super::months::{corresponding_day, last_day_of_month, shift_month};
use super::{PeriodError, minus_days};

/// Which day is the anniversary of a 29 February birth in a common year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum LeapDayBirthday {
    /// 28 February.
    February28,
    /// 1 March.
    March1,
}

/// When a person attains an age (see the [module documentation](self)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum AgeRule {
    /// At the end of the day before the anniversary (Japan: Act on the
    /// Calculation of Ages art. 1, Civil Code art. 143; Germany: BGB
    /// § 187(2) sentence 2, § 188(2) and (3)).
    EndOfDayBeforeAnniversary,
    /// At the first moment of the day before the anniversary (*Re Shurey*
    /// \[1918\] 1 Ch 263).
    StartOfDayBeforeAnniversary {
        /// The anniversary of a 29 February birth in a common year.
        leap_day: LeapDayBirthday,
    },
    /// At the commencement of the anniversary (Family Law Reform Act 1969
    /// s. 9).
    StartOfAnniversary {
        /// The anniversary of a 29 February birth in a common year.
        leap_day: LeapDayBirthday,
    },
}

impl AgeRule {
    /// Whether the age is attained at the end (rather than the start) of
    /// the attainment day.
    #[must_use]
    pub fn attained_at_end_of_day(self) -> bool {
        matches!(self, Self::EndOfDayBeforeAnniversary)
    }
}

fn anniversary(
    birth: NaiveDate,
    years: u32,
    leap_day: LeapDayBirthday,
) -> Result<NaiveDate, PeriodError> {
    let (year, month) = shift_month(birth.year(), birth.month(), i64::from(years) * 12)?;
    match corresponding_day(year, month, birth.day()) {
        Some(day) => Ok(day),
        None => match leap_day {
            LeapDayBirthday::February28 => last_day_of_month(year, month),
            LeapDayBirthday::March1 => {
                let last = last_day_of_month(year, month)?;
                super::plus_days(last, 1)
            }
        },
    }
}

/// The calendar day on which (at the start or end of which, see
/// [`AgeRule::attained_at_end_of_day`]) a person born on `birth` attains
/// `age` years. Age 0 is attained at birth.
///
/// # Errors
///
/// [`PeriodError::OutOfRange`] at the end of chrono's range.
pub fn attainment_day(birth: NaiveDate, age: u32, rule: AgeRule) -> Result<NaiveDate, PeriodError> {
    if age == 0 {
        return Ok(birth);
    }
    match rule {
        AgeRule::EndOfDayBeforeAnniversary => {
            // Civil Code art. 143(2) for a period starting at the beginning
            // of the day of birth (Act on the Calculation of Ages art. 1).
            let (year, month) = shift_month(birth.year(), birth.month(), i64::from(age) * 12)?;
            match corresponding_day(year, month, birth.day()) {
                Some(day) => minus_days(day, 1),
                None => last_day_of_month(year, month),
            }
        }
        AgeRule::StartOfDayBeforeAnniversary { leap_day } => {
            minus_days(anniversary(birth, age, leap_day)?, 1)
        }
        AgeRule::StartOfAnniversary { leap_day } => anniversary(birth, age, leap_day),
    }
}

fn completed_years(
    birth: NaiveDate,
    date: NaiveDate,
    rule: AgeRule,
    at_end: bool,
) -> Result<u32, PeriodError> {
    if date < birth {
        return Err(PeriodError::Invalid(format!(
            "date {date} is before the date of birth {birth}"
        )));
    }
    let span = date.year() - birth.year() + 1;
    let mut age = u32::try_from(span.max(0)).unwrap_or(0);
    while age > 0 {
        let day = attainment_day(birth, age, rule)?;
        let reached = if at_end || !rule.attained_at_end_of_day() {
            day <= date
        } else {
            day < date
        };
        if reached {
            break;
        }
        age -= 1;
    }
    Ok(age)
}

/// The age in completed years at the first moment of `date`.
///
/// # Errors
///
/// [`PeriodError::Invalid`] if `date` is before `birth`.
pub fn age_at_start_of(
    birth: NaiveDate,
    date: NaiveDate,
    rule: AgeRule,
) -> Result<u32, PeriodError> {
    completed_years(birth, date, rule, false)
}

/// The age in completed years at the end of `date`.
///
/// # Errors
///
/// [`PeriodError::Invalid`] if `date` is before `birth`.
pub fn age_at_end_of(birth: NaiveDate, date: NaiveDate, rule: AgeRule) -> Result<u32, PeriodError> {
    completed_years(birth, date, rule, true)
}
