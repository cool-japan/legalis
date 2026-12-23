//! Statutory periods: where they start, where they end, and how a last day
//! that is not a business day moves.
//!
//! A computation takes a [`PeriodStart`] (an event during a day, or the
//! beginning of a day), a [`PeriodLength`] and a [`PeriodRules`] family,
//! plus an injected [`BusinessDayCalendar`]. The result is a [`PeriodEnd`]:
//! the period expires at the end of its `last_day` (Japanese Civil Code
//! art. 141, BGB § 188(1), Regulation 1182/71 art. 3(2)(b)).
//!
//! # The rules, by system
//!
//! | | first day | weeks / months / years end on | last day not a business day |
//! |---|---|---|---|
//! | Japan, Civil Code | art. 140: the day of the event is not counted, unless the period starts at 00:00 | art. 143(2): the day before the day corresponding to the first counted day; if the last month has no such day, its last day | art. 142: the next day, where by custom no transactions take place on that day (the calendar encodes the custom) |
//! | Germany, BGB | § 187(1): the event day is not counted; § 187(2): a day whose beginning is decisive counts | § 188(2) first alternative: the day corresponding to the event day; second alternative (start of day): the day before the day corresponding to the first day; § 188(3): last day of the month if absent | § 193: the next working day (Saturday, Sunday, public holiday) for declarations and performance |
//! | Germany, AO | § 108(1): BGB §§ 187-193 | as BGB | § 108(3): the next working day after a Sunday, public holiday or Saturday |
//! | EU, Regulation 1182/71 | art. 3(1): the day of the event is not counted | art. 3(2)(c): the day with the same date as the day from which the period runs; last day of the month if absent | art. 3(4): the following working day; art. 3(5): a period of two days or more includes at least two working days |
//! | England and Wales, CPR | r. 2.8(2)-(3): clear days, the day the period begins is not counted | r. 2.10 calendar month; corresponding date rule (*Dodds v Walker*) | r. 2.8(4): Saturdays, Sundays and bank holidays do not count in periods of five days or less; r. 2.8(5): the next day the court office is open |
//!
//! The first-day rule follows from the [`PeriodStart`] the caller gives:
//! [`PeriodStart::Event`] excludes the day of the event,
//! [`PeriodStart::BeginningOfDay`] counts the day. The other rules are
//! fields of [`PeriodRules`]; each preset sets them for one system and the
//! `with_*` methods change single rules.
//!
//! Japan and Germany agree on most periods but not all: a one-month period
//! from an event on 28 February 2025 ends on 31 March under Civil Code
//! art. 143(2) (counting starts on 1 March, the corresponding day is
//! 1 April) and on 28 March under BGB § 188(2).

use chrono::{Datelike, NaiveDate};

use super::calendar::{
    BusinessDayCalendar, business_days_between, next_business_day, nth_business_day,
};
use super::months::{corresponding_day, last_day_of_month, shift_month};
use super::{PeriodError, minus_days, plus_days};

/// Where a period starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum PeriodStart {
    /// The period runs from an event that happens during `date` (a notice
    /// is received, a decision is served). The day of the event is not
    /// counted: Civil Code art. 140 main clause, BGB § 187(1),
    /// Regulation 1182/71 art. 3(1) second subparagraph, CPR r. 2.8(3).
    Event(NaiveDate),
    /// The period starts at the beginning (00:00) of `date`, and that day
    /// is counted: Civil Code art. 140 proviso, BGB § 187(2).
    BeginningOfDay(NaiveDate),
}

impl PeriodStart {
    /// The first day that counts towards the period.
    ///
    /// # Errors
    ///
    /// [`PeriodError::OutOfRange`] at the end of chrono's range.
    pub fn first_counted_day(&self) -> Result<NaiveDate, PeriodError> {
        match *self {
            Self::Event(date) => plus_days(date, 1),
            Self::BeginningOfDay(date) => Ok(date),
        }
    }
}

/// The unit a period is expressed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum PeriodUnit {
    /// Calendar days (Saturdays, Sundays and holidays included unless the
    /// rules exclude them, e.g. CPR r. 2.8(4)).
    Days,
    /// Weeks of seven days.
    Weeks,
    /// Calendar months.
    Months,
    /// Calendar years (twelve calendar months).
    Years,
    /// Business (working) days of the injected calendar: Regulation
    /// 1182/71 art. 3(3) "expressed in working days".
    BusinessDays,
}

/// The length of a period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PeriodLength {
    amount: u32,
    unit: PeriodUnit,
    half_month: bool,
}

impl PeriodLength {
    /// `amount` units.
    #[must_use]
    pub fn new(amount: u32, unit: PeriodUnit) -> Self {
        Self {
            amount,
            unit,
            half_month: false,
        }
    }

    /// `n` calendar days.
    #[must_use]
    pub fn days(n: u32) -> Self {
        Self::new(n, PeriodUnit::Days)
    }

    /// `n` weeks.
    #[must_use]
    pub fn weeks(n: u32) -> Self {
        Self::new(n, PeriodUnit::Weeks)
    }

    /// `n` calendar months.
    #[must_use]
    pub fn months(n: u32) -> Self {
        Self::new(n, PeriodUnit::Months)
    }

    /// `n` calendar years.
    #[must_use]
    pub fn years(n: u32) -> Self {
        Self::new(n, PeriodUnit::Years)
    }

    /// `n` business days.
    #[must_use]
    pub fn business_days(n: u32) -> Self {
        Self::new(n, PeriodUnit::BusinessDays)
    }

    /// Half a year: six months (BGB § 189(1)).
    #[must_use]
    pub fn half_year() -> Self {
        Self::months(6)
    }

    /// A quarter of a year: three months (BGB § 189(1)).
    #[must_use]
    pub fn quarter_year() -> Self {
        Self::months(3)
    }

    /// Half a month. Only defined by rules with
    /// [`PeriodRules::half_month_days`] (BGB § 189(1): fifteen days).
    #[must_use]
    pub fn half_month() -> Self {
        Self {
            amount: 0,
            unit: PeriodUnit::Months,
            half_month: true,
        }
    }

    /// `n` whole months and a half month; the half month is counted last
    /// (BGB § 189(2)).
    #[must_use]
    pub fn months_and_a_half(n: u32) -> Self {
        Self {
            amount: n,
            unit: PeriodUnit::Months,
            half_month: true,
        }
    }

    /// The number of units.
    #[must_use]
    pub fn amount(&self) -> u32 {
        self.amount
    }

    /// The unit.
    #[must_use]
    pub fn unit(&self) -> PeriodUnit {
        self.unit
    }

    /// Whether a half month is added after the whole months.
    #[must_use]
    pub fn has_half_month(&self) -> bool {
        self.half_month
    }
}

/// On which day a period of weeks, months or years ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum CorrespondingDay {
    /// The day of the last month (or year) with the same number as the day
    /// of the event; the last day of that month if it has no such day.
    /// BGB § 188(2) first alternative with § 188(3), Regulation 1182/71
    /// art. 3(2)(c), *Dodds v Walker* \[1981\] 1 WLR 1027 (HL). Defined only
    /// for [`PeriodStart::Event`].
    EventDay,
    /// The day before the day of the last month (or year) with the same
    /// number as the first counted day; the last day of that month if it
    /// has no such day. Civil Code art. 143(2), BGB § 188(2) second
    /// alternative with § 188(3).
    DayBeforeFirstCountedDay,
    /// BGB § 188(2) as a whole: [`CorrespondingDay::EventDay`] for a period
    /// starting with an event (§ 187(1)),
    /// [`CorrespondingDay::DayBeforeFirstCountedDay`] for one starting at
    /// the beginning of a day (§ 187(2)).
    Bgb188,
}

/// What happens when the last day of a period is not a business day.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum LastDayAdjustment {
    /// The period ends on its last day whatever day that is.
    None,
    /// The period ends at the end of the next business day.
    NextBusinessDay,
}

/// A family of rules for computing periods. Start from a preset and change
/// single rules with the `with_*` methods.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct PeriodRules {
    /// Name of the rule family, used in errors.
    pub name: &'static str,
    /// Where periods of weeks, months and years end.
    pub corresponding_day: CorrespondingDay,
    /// What happens when the last day is not a business day.
    pub last_day: LastDayAdjustment,
    /// A period of two days or more must include at least this many
    /// business days (Regulation 1182/71 art. 3(5): two).
    pub minimum_business_days: Option<u32>,
    /// Periods of at most this many days count business days only (CPR
    /// r. 2.8(4): five).
    pub short_period_business_days_up_to: Option<u32>,
    /// Length of half a month in days (BGB § 189(1): fifteen), if the rules
    /// define it.
    pub half_month_days: Option<u32>,
}

impl PeriodRules {
    /// Rules named `name` ending periods of months on `corresponding_day`,
    /// with no business-day adjustment.
    #[must_use]
    pub fn custom(name: &'static str, corresponding_day: CorrespondingDay) -> Self {
        Self {
            name,
            corresponding_day,
            last_day: LastDayAdjustment::None,
            minimum_business_days: None,
            short_period_business_days_up_to: None,
            half_month_days: None,
        }
    }

    /// Japanese Civil Code (民法) arts. 138-143.
    ///
    /// * art. 140: use [`PeriodStart::Event`] for a period that does not
    ///   start at 00:00 (the first day is not counted) and
    ///   [`PeriodStart::BeginningOfDay`] for one that does.
    /// * art. 141: the period expires at the end of the last day.
    /// * art. 142: if the last day is a Sunday, a national holiday or
    ///   another holiday and by custom no transactions take place on it,
    ///   the period expires on the next day. The injected calendar decides
    ///   which days those are; a calendar marking only such days applies
    ///   the article exactly.
    /// * art. 143: weeks, months and years are counted by the calendar;
    ///   the period ends on the day before the day corresponding to the
    ///   first counted day, or on the last day of the last month if that
    ///   month has no corresponding day.
    #[must_use]
    pub fn japan_civil_code() -> Self {
        Self {
            name: "Japanese Civil Code arts. 138-143",
            corresponding_day: CorrespondingDay::DayBeforeFirstCountedDay,
            last_day: LastDayAdjustment::NextBusinessDay,
            minimum_business_days: None,
            short_period_business_days_up_to: None,
            half_month_days: None,
        }
    }

    /// German Civil Code (BGB) §§ 187-193.
    ///
    /// * § 187(1) / (2): [`PeriodStart::Event`] or
    ///   [`PeriodStart::BeginningOfDay`].
    /// * § 188(1): a period of days ends at the end of its last day;
    ///   § 188(2) and (3): see [`CorrespondingDay::Bgb188`].
    /// * § 189: [`PeriodLength::half_year`], [`PeriodLength::quarter_year`],
    ///   [`PeriodLength::half_month`] (fifteen days),
    ///   [`PeriodLength::months_and_a_half`] (the fifteen days last).
    /// * § 193: when a declaration is to be made or performance rendered
    ///   on a day or within a period, and that day is a Sunday, a public
    ///   holiday recognised at the place of declaration or performance, or
    ///   a Saturday, the next working day takes its place. § 193 concerns
    ///   declarations and performance only; for periods it does not cover
    ///   (in particular periods of notice that must run in full), use
    ///   `with_last_day(LastDayAdjustment::None)`.
    #[must_use]
    pub fn germany_bgb() -> Self {
        Self {
            name: "BGB §§ 187-193",
            corresponding_day: CorrespondingDay::Bgb188,
            last_day: LastDayAdjustment::NextBusinessDay,
            minimum_business_days: None,
            short_period_business_days_up_to: None,
            half_month_days: Some(15),
        }
    }

    /// German Fiscal Code (Abgabenordnung) § 108: §§ 187-193 BGB apply
    /// (§ 108(1)), and when the end of a period falls on a Sunday, a public
    /// holiday or a Saturday the period ends at the end of the next working
    /// day (§ 108(3)).
    #[must_use]
    pub fn germany_ao() -> Self {
        Self {
            name: "AO § 108",
            ..Self::germany_bgb()
        }
    }

    /// Regulation (EEC, Euratom) No 1182/71 determining the rules
    /// applicable to periods, dates and time limits, art. 3.
    ///
    /// * art. 3(1): the day of the event is not counted
    ///   ([`PeriodStart::Event`]); the regulation defines periods by
    ///   reference to an event, so [`PeriodStart::BeginningOfDay`] with
    ///   weeks, months or years is reported as
    ///   [`PeriodError::Undefined`].
    /// * art. 3(2)(c): weeks, months and years end on the day with the same
    ///   weekday or date as the day from which the period runs, or on the
    ///   last day of the last month if it has no such date.
    /// * art. 3(3): periods include holidays, Saturdays and Sundays unless
    ///   expressed in working days ([`PeriodLength::business_days`]).
    /// * art. 3(4): a last day that is a public holiday, Saturday or Sunday
    ///   moves to the following working day (not for periods counted
    ///   backward; see [`PeriodRules::period_before`]).
    /// * art. 3(5): a period of two days or more includes at least two
    ///   working days.
    #[must_use]
    pub fn eu_regulation_1182_71() -> Self {
        Self {
            name: "Regulation (EEC, Euratom) No 1182/71 art. 3",
            corresponding_day: CorrespondingDay::EventDay,
            last_day: LastDayAdjustment::NextBusinessDay,
            minimum_business_days: Some(2),
            short_period_business_days_up_to: None,
            half_month_days: None,
        }
    }

    /// Civil Procedure Rules (England and Wales) r. 2.8 and r. 2.10.
    ///
    /// * r. 2.8(2)-(3): days are clear days; the day on which the period
    ///   begins is not counted ([`PeriodStart::Event`]). For a period whose
    ///   end is defined by an event, see [`PeriodRules::period_before`] and
    ///   the [`clear_days`](super::clear_days) module. Weeks, months and
    ///   years end on the corresponding day of the event, so
    ///   [`PeriodStart::BeginningOfDay`] with them is reported as
    ///   [`PeriodError::Undefined`].
    /// * r. 2.8(4): in a period of five days or less, a Saturday, Sunday,
    ///   bank holiday, Christmas Day or Good Friday does not count (the
    ///   calendar marks those days).
    /// * r. 2.8(5): an act at the court office whose period ends on a day
    ///   the office is closed is in time on the next day it is open.
    /// * r. 2.10: a month is a calendar month; it ends on the corresponding
    ///   date (*Dodds v Walker* \[1981\] 1 WLR 1027 (HL)), or the last day of
    ///   the month without one.
    #[must_use]
    pub fn england_wales_cpr() -> Self {
        Self {
            name: "CPR rr. 2.8 and 2.10",
            corresponding_day: CorrespondingDay::EventDay,
            last_day: LastDayAdjustment::NextBusinessDay,
            minimum_business_days: None,
            short_period_business_days_up_to: Some(5),
            half_month_days: None,
        }
    }

    /// The same rules with `name`.
    #[must_use]
    pub fn with_name(mut self, name: &'static str) -> Self {
        self.name = name;
        self
    }

    /// The same rules with another end-of-period rule.
    #[must_use]
    pub fn with_corresponding_day(mut self, rule: CorrespondingDay) -> Self {
        self.corresponding_day = rule;
        self
    }

    /// The same rules with another last-day adjustment.
    #[must_use]
    pub fn with_last_day(mut self, adjustment: LastDayAdjustment) -> Self {
        self.last_day = adjustment;
        self
    }

    /// The same rules with another minimum number of business days.
    #[must_use]
    pub fn with_minimum_business_days(mut self, minimum: Option<u32>) -> Self {
        self.minimum_business_days = minimum;
        self
    }

    /// The same rules with another short-period threshold.
    #[must_use]
    pub fn with_short_period_business_days_up_to(mut self, days: Option<u32>) -> Self {
        self.short_period_business_days_up_to = days;
        self
    }

    /// The same rules with another half-month length.
    #[must_use]
    pub fn with_half_month_days(mut self, days: Option<u32>) -> Self {
        self.half_month_days = days;
        self
    }

    /// The end of a period of `length` starting at `start`.
    ///
    /// # Errors
    ///
    /// [`PeriodError::Invalid`] for a period of length zero,
    /// [`PeriodError::Undefined`] when these rules do not define the
    /// computation (a half month without [`PeriodRules::half_month_days`],
    /// [`CorrespondingDay::EventDay`] with [`PeriodStart::BeginningOfDay`]
    /// for weeks, months or years),
    /// [`PeriodError::NoBusinessDay`] when the calendar has no business
    /// day to move to, [`PeriodError::OutOfRange`] at the end of chrono's
    /// range.
    pub fn period_end(
        &self,
        start: PeriodStart,
        length: PeriodLength,
        calendar: &dyn BusinessDayCalendar,
    ) -> Result<PeriodEnd, PeriodError> {
        if length.amount == 0 && !length.half_month {
            return Err(PeriodError::Invalid("a period of length zero".to_string()));
        }
        if length.half_month && length.unit != PeriodUnit::Months {
            return Err(PeriodError::Invalid(
                "a half month added to a unit other than months".to_string(),
            ));
        }
        let first = start.first_counted_day()?;
        let amount = u64::from(length.amount);
        let nominal = match length.unit {
            PeriodUnit::Days => match self.short_period_business_days_up_to {
                Some(limit) if length.amount <= limit => {
                    nth_business_day(calendar, first, length.amount)?
                }
                _ => plus_days(first, amount - 1)?,
            },
            PeriodUnit::Weeks => {
                // Every rule ends n weeks on the day before the weekday of
                // the first counted day, which is the event's weekday when
                // the period runs from an event; without an event
                // `EventDay` has no weekday to refer to.
                if self.resolved_rule(start) == CorrespondingDay::EventDay
                    && matches!(start, PeriodStart::BeginningOfDay(_))
                {
                    return Err(PeriodError::Undefined {
                        rules: self.name,
                        what: "a period of weeks starting at the beginning of a day".to_string(),
                    });
                }
                plus_days(first, 7 * amount - 1)?
            }
            PeriodUnit::BusinessDays => nth_business_day(calendar, first, length.amount)?,
            PeriodUnit::Months | PeriodUnit::Years => {
                let months = if length.unit == PeriodUnit::Years {
                    i64::from(length.amount) * 12
                } else {
                    i64::from(length.amount)
                };
                let whole_end = if months == 0 {
                    minus_days(first, 1)?
                } else {
                    self.month_period_end(start, first, months)?
                };
                if length.half_month {
                    let half = self.half_month_days.ok_or_else(|| PeriodError::Undefined {
                        rules: self.name,
                        what: "a half month".to_string(),
                    })?;
                    plus_days(whole_end, u64::from(half))?
                } else {
                    whole_end
                }
            }
        };
        let mut last = nominal;
        if self.last_day == LastDayAdjustment::NextBusinessDay {
            last = next_business_day(calendar, last)?;
        }
        if let Some(minimum) = self.minimum_business_days {
            let nominal_days = nominal.signed_duration_since(first).num_days() + 1;
            if nominal_days >= 2
                && business_days_between(calendar, first, last) < u64::from(minimum)
            {
                last = nth_business_day(calendar, first, minimum)?;
            }
        }
        Ok(PeriodEnd {
            first_day: first,
            nominal_last_day: nominal,
            last_day: last,
        })
    }

    /// A period of `length` counted backward from an event on `event` (a
    /// meeting, a hearing): "notice must be given at least two weeks
    /// before the meeting" (会日の二週間前までに), "not less than 14 clear
    /// days before".
    ///
    /// The day of the event is not counted; the period consists of the
    /// days `first_day..=last_day` immediately before it, and an act that
    /// must precede the whole period is in time on or before
    /// [`BackwardPeriod::latest_act_day`]. Days and weeks are counted as
    /// forward periods are. Months and years mirror the
    /// day-before-the-corresponding-day rule (Civil Code art. 143(2), BGB
    /// § 188(2) second alternative), the analogous application that
    /// Japanese and German doctrine use for backward periods: the period
    /// starts on the day after the day corresponding to its last day, or on
    /// the first day of the following month if the month has no such day.
    /// [`CorrespondingDay::EventDay`] has no published backward form and is
    /// reported as [`PeriodError::Undefined`] for months and years.
    ///
    /// No business-day adjustment is applied: Regulation 1182/71 art. 3(4)
    /// does not apply to periods calculated retroactively, and statutes
    /// that move such a day (usually to an earlier business day) say so
    /// themselves; apply
    /// [`previous_business_day`](super::calendar::previous_business_day)
    /// in that case. A short-period rule
    /// ([`PeriodRules::short_period_business_days_up_to`]) and
    /// [`PeriodUnit::BusinessDays`] count business days backward.
    ///
    /// # Errors
    ///
    /// As for [`PeriodRules::period_end`]; a half month is not supported
    /// backward ([`PeriodError::Undefined`]).
    pub fn period_before(
        &self,
        event: NaiveDate,
        length: PeriodLength,
        calendar: &dyn BusinessDayCalendar,
    ) -> Result<BackwardPeriod, PeriodError> {
        if length.amount == 0 {
            return Err(PeriodError::Invalid("a period of length zero".to_string()));
        }
        if length.half_month {
            return Err(PeriodError::Undefined {
                rules: self.name,
                what: "a half month counted backward".to_string(),
            });
        }
        let last = minus_days(event, 1)?;
        let amount = u64::from(length.amount);
        let first = match length.unit {
            PeriodUnit::Days => match self.short_period_business_days_up_to {
                Some(limit) if length.amount <= limit => {
                    nth_business_day_backward(calendar, last, length.amount)?
                }
                _ => minus_days(event, amount)?,
            },
            PeriodUnit::Weeks => minus_days(event, 7 * amount)?,
            PeriodUnit::BusinessDays => nth_business_day_backward(calendar, last, length.amount)?,
            PeriodUnit::Months | PeriodUnit::Years => {
                if self.corresponding_day == CorrespondingDay::EventDay {
                    return Err(PeriodError::Undefined {
                        rules: self.name,
                        what: "a period of months or years counted backward".to_string(),
                    });
                }
                let months = if length.unit == PeriodUnit::Years {
                    i64::from(length.amount) * 12
                } else {
                    i64::from(length.amount)
                };
                let (year, month) = shift_month(last.year(), last.month(), -months)?;
                match corresponding_day(year, month, last.day()) {
                    Some(day) => plus_days(day, 1)?,
                    None => plus_days(last_day_of_month(year, month)?, 1)?,
                }
            }
        };
        Ok(BackwardPeriod {
            first_day: first,
            last_day: last,
            latest_act_day: minus_days(first, 1)?,
        })
    }

    /// The end-of-period rule for a period starting at `start`: BGB § 188(2)
    /// chooses between its two alternatives by the start.
    fn resolved_rule(&self, start: PeriodStart) -> CorrespondingDay {
        match (self.corresponding_day, start) {
            (CorrespondingDay::Bgb188, PeriodStart::Event(_)) => CorrespondingDay::EventDay,
            (CorrespondingDay::Bgb188, PeriodStart::BeginningOfDay(_)) => {
                CorrespondingDay::DayBeforeFirstCountedDay
            }
            (rule, _) => rule,
        }
    }

    fn month_period_end(
        &self,
        start: PeriodStart,
        first: NaiveDate,
        months: i64,
    ) -> Result<NaiveDate, PeriodError> {
        match (self.resolved_rule(start), start) {
            (CorrespondingDay::EventDay, PeriodStart::Event(event)) => {
                let (year, month) = shift_month(event.year(), event.month(), months)?;
                match corresponding_day(year, month, event.day()) {
                    Some(day) => Ok(day),
                    None => last_day_of_month(year, month),
                }
            }
            (CorrespondingDay::EventDay, PeriodStart::BeginningOfDay(_)) => {
                Err(PeriodError::Undefined {
                    rules: self.name,
                    what: "a period of months or years starting at the beginning of a day"
                        .to_string(),
                })
            }
            _ => {
                let (year, month) = shift_month(first.year(), first.month(), months)?;
                match corresponding_day(year, month, first.day()) {
                    Some(day) => minus_days(day, 1),
                    None => last_day_of_month(year, month),
                }
            }
        }
    }
}

fn nth_business_day_backward(
    calendar: &dyn BusinessDayCalendar,
    last: NaiveDate,
    n: u32,
) -> Result<NaiveDate, PeriodError> {
    use super::calendar::previous_business_day;
    let mut day = previous_business_day(calendar, last)?;
    for _ in 1..n {
        day = previous_business_day(calendar, minus_days(day, 1)?)?;
    }
    Ok(day)
}

/// The result of [`PeriodRules::period_end`]. The period expires at the end
/// of `last_day`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct PeriodEnd {
    /// The first day counted towards the period.
    pub first_day: NaiveDate,
    /// The last day before any business-day adjustment.
    pub nominal_last_day: NaiveDate,
    /// The last day after the adjustments of the rules: the period expires
    /// at its end.
    pub last_day: NaiveDate,
}

impl PeriodEnd {
    /// Whether an act done on `date` is within the period (on or before
    /// the last day).
    #[must_use]
    pub fn is_timely(&self, date: NaiveDate) -> bool {
        date <= self.last_day
    }

    /// Whether the last day was moved by a business-day rule.
    #[must_use]
    pub fn was_adjusted(&self) -> bool {
        self.last_day != self.nominal_last_day
    }
}

/// The result of [`PeriodRules::period_before`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BackwardPeriod {
    /// The earliest day of the period.
    pub first_day: NaiveDate,
    /// The latest day of the period: the day before the event.
    pub last_day: NaiveDate,
    /// The latest day on which an act that must precede the whole period
    /// can be done: the day before `first_day`.
    pub latest_act_day: NaiveDate,
}
