//! Business-day calendars, injected into period computations.
//!
//! Which days are not business days is a question of fact and of local law
//! (national holidays, Saturdays, court office closures, local customs under
//! Japanese Civil Code art. 142). This module ships no holiday table: the
//! caller supplies the calendar, either [`WeekendCalendar`] (fixed weekly
//! rest days), [`HolidayCalendar`] (rest days plus a set of dated holidays)
//! or its own implementation of [`BusinessDayCalendar`].

use std::collections::BTreeSet;

use chrono::{Datelike, NaiveDate, Weekday};

use super::{PeriodError, minus_days, plus_days};

/// How many days [`next_business_day`] and the other searches look at
/// before they give up with [`PeriodError::NoBusinessDay`]: ten years.
pub const MAX_BUSINESS_DAY_SEARCH: u32 = 3_660;

/// Which days are business days.
pub trait BusinessDayCalendar: Send + Sync + std::fmt::Debug {
    /// Whether `date` is a business day (a working day).
    fn is_business_day(&self, date: NaiveDate) -> bool;
}

/// A calendar on which every day is a business day (no adjustment ever
/// happens).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EveryDayCalendar;

impl BusinessDayCalendar for EveryDayCalendar {
    fn is_business_day(&self, _date: NaiveDate) -> bool {
        true
    }
}

/// A calendar with fixed weekly rest days and no holidays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WeekendCalendar {
    /// `rest[d]` is true when the weekday with
    /// [`Weekday::num_days_from_monday`] `d` is a rest day.
    rest: [bool; 7],
}

impl WeekendCalendar {
    /// Rest on the given weekdays.
    #[must_use]
    pub fn new(rest_days: &[Weekday]) -> Self {
        let mut rest = [false; 7];
        for day in rest_days {
            if let Some(slot) = rest.get_mut(day.num_days_from_monday() as usize) {
                *slot = true;
            }
        }
        Self { rest }
    }

    /// Saturday and Sunday are rest days.
    #[must_use]
    pub fn saturday_sunday() -> Self {
        Self::new(&[Weekday::Sat, Weekday::Sun])
    }

    /// Only Sunday is a rest day.
    #[must_use]
    pub fn sunday_only() -> Self {
        Self::new(&[Weekday::Sun])
    }

    /// Friday and Saturday are rest days.
    #[must_use]
    pub fn friday_saturday() -> Self {
        Self::new(&[Weekday::Fri, Weekday::Sat])
    }

    /// Whether `weekday` is a rest day.
    #[must_use]
    pub fn is_rest_day(&self, weekday: Weekday) -> bool {
        self.rest
            .get(weekday.num_days_from_monday() as usize)
            .copied()
            .unwrap_or(false)
    }
}

impl BusinessDayCalendar for WeekendCalendar {
    fn is_business_day(&self, date: NaiveDate) -> bool {
        !self.is_rest_day(date.weekday())
    }
}

/// Weekly rest days plus a set of dated holidays.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct HolidayCalendar {
    rest_days: Vec<Weekday>,
    holidays: BTreeSet<NaiveDate>,
}

impl HolidayCalendar {
    /// A calendar resting on `rest_days` and on each of `holidays`.
    #[must_use]
    pub fn new(rest_days: &[Weekday], holidays: impl IntoIterator<Item = NaiveDate>) -> Self {
        Self {
            rest_days: rest_days.to_vec(),
            holidays: holidays.into_iter().collect(),
        }
    }

    /// Adds a holiday.
    pub fn add_holiday(&mut self, date: NaiveDate) {
        self.holidays.insert(date);
    }

    /// Whether `date` is one of the dated holidays.
    #[must_use]
    pub fn is_holiday(&self, date: NaiveDate) -> bool {
        self.holidays.contains(&date)
    }

    /// The dated holidays in order.
    pub fn holidays(&self) -> impl Iterator<Item = NaiveDate> + '_ {
        self.holidays.iter().copied()
    }
}

impl BusinessDayCalendar for HolidayCalendar {
    fn is_business_day(&self, date: NaiveDate) -> bool {
        !self.rest_days.contains(&date.weekday()) && !self.holidays.contains(&date)
    }
}

/// The first business day on or after `date`.
///
/// # Errors
///
/// [`PeriodError::NoBusinessDay`] if none falls within
/// [`MAX_BUSINESS_DAY_SEARCH`] days, [`PeriodError::OutOfRange`] at the end
/// of chrono's range.
pub fn next_business_day(
    calendar: &dyn BusinessDayCalendar,
    date: NaiveDate,
) -> Result<NaiveDate, PeriodError> {
    let mut day = date;
    for _ in 0..MAX_BUSINESS_DAY_SEARCH {
        if calendar.is_business_day(day) {
            return Ok(day);
        }
        day = plus_days(day, 1)?;
    }
    Err(PeriodError::NoBusinessDay {
        from: date,
        searched: MAX_BUSINESS_DAY_SEARCH,
    })
}

/// The last business day on or before `date`.
///
/// # Errors
///
/// As for [`next_business_day`].
pub fn previous_business_day(
    calendar: &dyn BusinessDayCalendar,
    date: NaiveDate,
) -> Result<NaiveDate, PeriodError> {
    let mut day = date;
    for _ in 0..MAX_BUSINESS_DAY_SEARCH {
        if calendar.is_business_day(day) {
            return Ok(day);
        }
        day = minus_days(day, 1)?;
    }
    Err(PeriodError::NoBusinessDay {
        from: date,
        searched: MAX_BUSINESS_DAY_SEARCH,
    })
}

/// The `n`-th business day counted from `first` inclusive (`n` >= 1): the
/// last day of a period of `n` business days whose first counted day is
/// `first`.
///
/// # Errors
///
/// [`PeriodError::Invalid`] for `n == 0`; otherwise as for
/// [`next_business_day`] for each step.
pub fn nth_business_day(
    calendar: &dyn BusinessDayCalendar,
    first: NaiveDate,
    n: u32,
) -> Result<NaiveDate, PeriodError> {
    if n == 0 {
        return Err(PeriodError::Invalid("zero business days".to_string()));
    }
    let mut day = next_business_day(calendar, first)?;
    for _ in 1..n {
        day = next_business_day(calendar, plus_days(day, 1)?)?;
    }
    Ok(day)
}

/// Number of business days in the closed range `from..=to` (0 if `to` is
/// before `from`).
#[must_use]
pub fn business_days_between(
    calendar: &dyn BusinessDayCalendar,
    from: NaiveDate,
    to: NaiveDate,
) -> u64 {
    from.iter_days()
        .take_while(|day| *day <= to)
        .filter(|day| calendar.is_business_day(*day))
        .count() as u64
}
