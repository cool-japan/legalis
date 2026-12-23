//! Worked examples from the statutes and property tests.
//!
//! Weekdays of the dates used were checked with Python's `datetime`
//! (`date.fromisoformat(..).strftime('%a')`): 2025-01-04 Sat, 2025-01-11 Sat,
//! 2025-01-12 Sun, 2025-01-13 Mon, 2024-12-23 Mon, 2024-12-27 Fri,
//! 2024-12-30 Mon, 2025-01-09 Thu, 2025-01-14 Tue, 2025-01-25 Sat,
//! 2025-01-27 Mon.

use chrono::{Datelike, NaiveDate, Weekday};
use proptest::prelude::*;

use super::age::{age_at_end_of, age_at_start_of, attainment_day};
use super::calendar::{EveryDayCalendar, HolidayCalendar, WeekendCalendar};
use super::clear_days;
use super::months::{add_months, add_years, days_in_month, whole_months_between};
use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn d(year: i32, month: u32, day: u32) -> Result<NaiveDate, Box<dyn std::error::Error>> {
    NaiveDate::from_ymd_opt(year, month, day).ok_or_else(|| "invalid test date".into())
}

fn end(
    rules: &PeriodRules,
    start: PeriodStart,
    length: PeriodLength,
    calendar: &dyn BusinessDayCalendar,
) -> Result<NaiveDate, PeriodError> {
    rules
        .period_end(start, length, calendar)
        .map(|e| e.last_day)
}

#[test]
fn one_month_from_15_january_ends_15_february_in_every_system() -> TestResult {
    let start = PeriodStart::Event(d(2025, 1, 15)?);
    for rules in [
        PeriodRules::japan_civil_code(),
        PeriodRules::germany_bgb(),
        PeriodRules::eu_regulation_1182_71(),
        PeriodRules::england_wales_cpr(),
    ] {
        assert_eq!(
            end(&rules, start, PeriodLength::months(1), &EveryDayCalendar)?,
            d(2025, 2, 15)?,
            "{}",
            rules.name
        );
    }
    Ok(())
}

#[test]
fn japan_and_germany_differ_after_the_end_of_february() -> TestResult {
    // The old code (days / 30) gives 30 days: 30 March for both.
    let start = PeriodStart::Event(d(2025, 2, 28)?);
    let month = PeriodLength::months(1);
    // Art. 143(2): first counted day 1 March, corresponding day 1 April.
    assert_eq!(
        end(
            &PeriodRules::japan_civil_code(),
            start,
            month,
            &EveryDayCalendar
        )?,
        d(2025, 3, 31)?
    );
    // § 188(2) first alternative: the 28th of the last month.
    assert_eq!(
        end(&PeriodRules::germany_bgb(), start, month, &EveryDayCalendar)?,
        d(2025, 3, 28)?
    );
    assert_eq!(
        end(
            &PeriodRules::eu_regulation_1182_71(),
            start,
            month,
            &EveryDayCalendar
        )?,
        d(2025, 3, 28)?
    );
    Ok(())
}

#[test]
fn missing_corresponding_day_ends_on_the_last_day_of_the_month() -> TestResult {
    let jp = PeriodRules::japan_civil_code();
    let de = PeriodRules::germany_bgb();
    let month = PeriodLength::months(1);
    // JP: first counted day 31 January, no 31 February.
    assert_eq!(
        end(
            &jp,
            PeriodStart::Event(d(2025, 1, 30)?),
            month,
            &EveryDayCalendar
        )?,
        d(2025, 2, 28)?
    );
    assert_eq!(
        end(
            &jp,
            PeriodStart::Event(d(2024, 1, 30)?),
            month,
            &EveryDayCalendar
        )?,
        d(2024, 2, 29)?
    );
    // JP: first counted day 1 February, day before 1 March.
    assert_eq!(
        end(
            &jp,
            PeriodStart::Event(d(2024, 1, 31)?),
            month,
            &EveryDayCalendar
        )?,
        d(2024, 2, 29)?
    );
    // BGB § 188(3).
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 30)?),
            month,
            &EveryDayCalendar
        )?,
        d(2025, 2, 28)?
    );
    // One year from 29 February 2024.
    let year = PeriodLength::years(1);
    assert_eq!(
        end(
            &jp,
            PeriodStart::Event(d(2024, 2, 29)?),
            year,
            &EveryDayCalendar
        )?,
        d(2025, 2, 28)?
    );
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2024, 2, 29)?),
            year,
            &EveryDayCalendar
        )?,
        d(2025, 2, 28)?
    );
    Ok(())
}

#[test]
fn beginning_of_day_counts_the_first_day() -> TestResult {
    // BGB § 187(2) with § 188(2) second alternative: from 1 March, one
    // month ends on 31 March.
    let start = PeriodStart::BeginningOfDay(d(2025, 3, 1)?);
    assert_eq!(
        end(
            &PeriodRules::germany_bgb(),
            start,
            PeriodLength::months(1),
            &EveryDayCalendar
        )?,
        d(2025, 3, 31)?
    );
    assert_eq!(
        end(
            &PeriodRules::japan_civil_code(),
            start,
            PeriodLength::days(10),
            &EveryDayCalendar
        )?,
        d(2025, 3, 10)?
    );
    // Regulation 1182/71 defines periods from events only.
    assert!(matches!(
        PeriodRules::eu_regulation_1182_71().period_end(
            start,
            PeriodLength::months(1),
            &EveryDayCalendar
        ),
        Err(PeriodError::Undefined { .. })
    ));
    Ok(())
}

#[test]
fn days_and_weeks() -> TestResult {
    let de = PeriodRules::germany_bgb();
    // Event Monday 6 January 2025, ten days: 7..=16 January.
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 6)?),
            PeriodLength::days(10),
            &EveryDayCalendar
        )?,
        d(2025, 1, 16)?
    );
    // One week from Saturday 4 January ends Saturday 11 January.
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 4)?),
            PeriodLength::weeks(1),
            &EveryDayCalendar
        )?,
        d(2025, 1, 11)?
    );
    assert!(matches!(
        de.period_end(
            PeriodStart::Event(d(2025, 1, 4)?),
            PeriodLength::days(0),
            &EveryDayCalendar
        ),
        Err(PeriodError::Invalid(_))
    ));
    Ok(())
}

#[test]
fn bgb_193_moves_a_saturday_to_monday() -> TestResult {
    let calendar = WeekendCalendar::saturday_sunday();
    let result = PeriodRules::germany_bgb().period_end(
        PeriodStart::Event(d(2025, 1, 4)?),
        PeriodLength::weeks(1),
        &calendar,
    )?;
    assert_eq!(result.nominal_last_day, d(2025, 1, 11)?);
    assert_eq!(result.last_day, d(2025, 1, 13)?);
    assert!(result.was_adjusted());
    assert!(result.is_timely(d(2025, 1, 13)?));
    assert!(!result.is_timely(d(2025, 1, 14)?));
    // A notice period that must run in full is not moved.
    let notice = PeriodRules::germany_bgb().with_last_day(LastDayAdjustment::None);
    assert_eq!(
        end(
            &notice,
            PeriodStart::Event(d(2025, 1, 4)?),
            PeriodLength::weeks(1),
            &calendar
        )?,
        d(2025, 1, 11)?
    );
    Ok(())
}

#[test]
fn japan_142_moves_past_sunday_and_a_national_holiday() -> TestResult {
    // 13 January 2025 is Coming of Age Day (成人の日).
    let calendar = HolidayCalendar::new(&[Weekday::Sat, Weekday::Sun], [d(2025, 1, 13)?]);
    let result = PeriodRules::japan_civil_code().period_end(
        PeriodStart::Event(d(2025, 1, 5)?),
        PeriodLength::weeks(1),
        &calendar,
    )?;
    assert_eq!(result.first_day, d(2025, 1, 6)?);
    assert_eq!(result.nominal_last_day, d(2025, 1, 12)?);
    assert_eq!(result.last_day, d(2025, 1, 14)?);
    Ok(())
}

#[test]
fn eu_two_working_days_minimum() -> TestResult {
    // Two days from Monday 23 December 2024 with 24-26 December holidays:
    // nominal 24-25 December, art. 3(4) moves to Friday 27 December, which
    // leaves one working day; art. 3(5) extends to Monday 30 December.
    let calendar = HolidayCalendar::new(
        &[Weekday::Sat, Weekday::Sun],
        [d(2024, 12, 24)?, d(2024, 12, 25)?, d(2024, 12, 26)?],
    );
    let eu = PeriodRules::eu_regulation_1182_71();
    let result = eu.period_end(
        PeriodStart::Event(d(2024, 12, 23)?),
        PeriodLength::days(2),
        &calendar,
    )?;
    assert_eq!(result.nominal_last_day, d(2024, 12, 25)?);
    assert_eq!(result.last_day, d(2024, 12, 30)?);
    let without_3_5 = eu.clone().with_minimum_business_days(None);
    assert_eq!(
        end(
            &without_3_5,
            PeriodStart::Event(d(2024, 12, 23)?),
            PeriodLength::days(2),
            &calendar
        )?,
        d(2024, 12, 27)?
    );
    // Working days (art. 3(3)): three working days from Monday 23 December.
    assert_eq!(
        end(
            &eu,
            PeriodStart::Event(d(2024, 12, 23)?),
            PeriodLength::business_days(3),
            &calendar
        )?,
        d(2024, 12, 31)?
    );
    Ok(())
}

#[test]
fn cpr_short_periods_skip_weekends() -> TestResult {
    let calendar = WeekendCalendar::saturday_sunday();
    let cpr = PeriodRules::england_wales_cpr();
    // Three days from Thursday 9 January: Fri 10, Mon 13, Tue 14.
    assert_eq!(
        end(
            &cpr,
            PeriodStart::Event(d(2025, 1, 9)?),
            PeriodLength::days(3),
            &calendar
        )?,
        d(2025, 1, 14)?
    );
    // Seven days count every day: Fri 10 .. Thu 16.
    assert_eq!(
        end(
            &cpr,
            PeriodStart::Event(d(2025, 1, 9)?),
            PeriodLength::days(7),
            &calendar
        )?,
        d(2025, 1, 16)?
    );
    Ok(())
}

#[test]
fn bgb_189_half_months() -> TestResult {
    let de = PeriodRules::germany_bgb();
    // One and a half months from 10 January: one month to 10 February,
    // then fifteen days to 25 February.
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 10)?),
            PeriodLength::months_and_a_half(1),
            &EveryDayCalendar
        )?,
        d(2025, 2, 25)?
    );
    // Half a month = fifteen days: 11..=25 January, a Saturday.
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 10)?),
            PeriodLength::half_month(),
            &EveryDayCalendar
        )?,
        d(2025, 1, 25)?
    );
    assert_eq!(
        end(
            &de,
            PeriodStart::Event(d(2025, 1, 10)?),
            PeriodLength::half_month(),
            &WeekendCalendar::saturday_sunday()
        )?,
        d(2025, 1, 27)?
    );
    assert!(matches!(
        PeriodRules::japan_civil_code().period_end(
            PeriodStart::Event(d(2025, 1, 10)?),
            PeriodLength::half_month(),
            &EveryDayCalendar
        ),
        Err(PeriodError::Undefined { .. })
    ));
    assert_eq!(PeriodLength::half_year(), PeriodLength::months(6));
    assert_eq!(PeriodLength::quarter_year(), PeriodLength::months(3));
    Ok(())
}

#[test]
fn backward_periods() -> TestResult {
    // Companies Act (会社法) art. 299(1): notice two weeks before a
    // meeting on Thursday 26 June 2025 is due by Wednesday 11 June.
    let jp = PeriodRules::japan_civil_code();
    let back = jp.period_before(d(2025, 6, 26)?, PeriodLength::weeks(2), &EveryDayCalendar)?;
    assert_eq!(back.last_day, d(2025, 6, 25)?);
    assert_eq!(back.first_day, d(2025, 6, 12)?);
    assert_eq!(back.latest_act_day, d(2025, 6, 11)?);
    // "Three months before the end of the year" (BGB, period ending with
    // 31 December): notice by 30 September.
    let de = PeriodRules::germany_bgb();
    let back = de.period_before(d(2026, 1, 1)?, PeriodLength::months(3), &EveryDayCalendar)?;
    assert_eq!(back.first_day, d(2025, 10, 1)?);
    assert_eq!(back.latest_act_day, d(2025, 9, 30)?);
    // Fourteen clear days agree with the clear-days helpers.
    let cpr = PeriodRules::england_wales_cpr();
    let back = cpr.period_before(d(2026, 6, 30)?, PeriodLength::days(14), &EveryDayCalendar)?;
    assert_eq!(
        back.latest_act_day,
        clear_days::latest_notice_day(d(2026, 6, 30)?, 14)?
    );
    assert!(matches!(
        PeriodRules::eu_regulation_1182_71().period_before(
            d(2026, 6, 30)?,
            PeriodLength::months(1),
            &EveryDayCalendar
        ),
        Err(PeriodError::Undefined { .. })
    ));
    Ok(())
}

#[test]
fn clear_days_examples() -> TestResult {
    assert_eq!(
        clear_days::earliest_event_day(d(2026, 6, 15)?, 14)?,
        d(2026, 6, 30)?
    );
    assert_eq!(
        clear_days::clear_days_between(d(2026, 6, 15)?, d(2026, 6, 16)?),
        0
    );
    assert_eq!(
        clear_days::clear_days_between(d(2026, 6, 16)?, d(2026, 6, 15)?),
        0
    );
    Ok(())
}

#[test]
fn japanese_school_entry_for_1_april_birthdays() -> TestResult {
    // School Education Act (学校教育法) art. 17(1): the first school year
    // (starting 1 April) beginning after the day following the day the
    // child reaches six.
    fn school_entry(birth: NaiveDate) -> Result<NaiveDate, Box<dyn std::error::Error>> {
        let reached = attainment_day(birth, 6, AgeRule::EndOfDayBeforeAnniversary)?;
        let next = reached.succ_opt().ok_or("date")?;
        let april = d(next.year(), 4, 1)?;
        Ok(if april >= next {
            april
        } else {
            d(next.year() + 1, 4, 1)?
        })
    }
    assert_eq!(school_entry(d(2019, 4, 1)?)?, d(2025, 4, 1)?);
    assert_eq!(school_entry(d(2019, 4, 2)?)?, d(2026, 4, 1)?);
    Ok(())
}

#[test]
fn age_boundaries_differ_between_rules() -> TestResult {
    let jp = AgeRule::EndOfDayBeforeAnniversary;
    let uk = AgeRule::StartOfAnniversary {
        leap_day: LeapDayBirthday::March1,
    };
    let shurey = AgeRule::StartOfDayBeforeAnniversary {
        leap_day: LeapDayBirthday::March1,
    };
    let birth = d(2019, 4, 1)?;
    assert_eq!(age_at_start_of(birth, d(2025, 3, 31)?, jp)?, 5);
    assert_eq!(age_at_end_of(birth, d(2025, 3, 31)?, jp)?, 6);
    assert_eq!(age_at_start_of(birth, d(2025, 4, 1)?, jp)?, 6);
    assert_eq!(age_at_end_of(birth, d(2025, 3, 31)?, uk)?, 5);
    assert_eq!(age_at_start_of(birth, d(2025, 4, 1)?, uk)?, 6);
    assert_eq!(age_at_start_of(birth, d(2025, 3, 31)?, shurey)?, 6);
    assert_eq!(age_at_start_of(birth, birth, jp)?, 0);
    assert!(matches!(
        age_at_start_of(birth, d(2019, 3, 31)?, jp),
        Err(PeriodError::Invalid(_))
    ));
    Ok(())
}

#[test]
fn leap_day_births() -> TestResult {
    let birth = d(2004, 2, 29)?;
    let jp = AgeRule::EndOfDayBeforeAnniversary;
    assert_eq!(attainment_day(birth, 18, jp)?, d(2022, 2, 28)?);
    assert_eq!(attainment_day(birth, 20, jp)?, d(2024, 2, 28)?);
    let uk_march = AgeRule::StartOfAnniversary {
        leap_day: LeapDayBirthday::March1,
    };
    let uk_feb = AgeRule::StartOfAnniversary {
        leap_day: LeapDayBirthday::February28,
    };
    assert_eq!(attainment_day(birth, 18, uk_march)?, d(2022, 3, 1)?);
    assert_eq!(attainment_day(birth, 18, uk_feb)?, d(2022, 2, 28)?);
    assert_eq!(attainment_day(birth, 20, uk_march)?, d(2024, 2, 29)?);
    let shurey = AgeRule::StartOfDayBeforeAnniversary {
        leap_day: LeapDayBirthday::March1,
    };
    assert_eq!(attainment_day(birth, 18, shurey)?, d(2022, 2, 28)?);
    // On 28 February 2022: JP 18 at the end of the day, UK (1 March) 17.
    assert_eq!(age_at_end_of(birth, d(2022, 2, 28)?, jp)?, 18);
    assert_eq!(age_at_end_of(birth, d(2022, 2, 28)?, uk_march)?, 17);
    Ok(())
}

#[test]
fn month_arithmetic_examples() -> TestResult {
    assert_eq!(
        add_months(d(2025, 12, 31)?, 2, EndOfMonth::Clamp)?,
        d(2026, 2, 28)?
    );
    assert_eq!(
        add_months(d(2025, 1, 15)?, -13, EndOfMonth::Clamp)?,
        d(2023, 12, 15)?
    );
    assert_eq!(
        add_years(d(2024, 2, 29)?, 4, EndOfMonth::Clamp)?,
        d(2028, 2, 29)?
    );
    assert_eq!(
        add_years(d(2024, 2, 29)?, 1, EndOfMonth::KeepEndOfMonth)?,
        d(2025, 2, 28)?
    );
    assert_eq!(
        add_years(d(2023, 2, 28)?, 1, EndOfMonth::KeepEndOfMonth)?,
        d(2024, 2, 29)?
    );
    assert_eq!(whole_months_between(d(2025, 1, 31)?, d(2025, 2, 28)?)?, 1);
    assert_eq!(whole_months_between(d(2025, 1, 31)?, d(2025, 2, 27)?)?, 0);
    assert_eq!(whole_months_between(d(2025, 3, 15)?, d(2025, 1, 15)?)?, -2);
    assert!(add_months(NaiveDate::MAX, 1, EndOfMonth::Clamp).is_err());
    assert_eq!(days_in_month(2100, 2), Some(28));
    assert_eq!(days_in_month(2000, 2), Some(29));
    Ok(())
}

fn date_strategy() -> impl Strategy<Value = NaiveDate> {
    (1900i32..2200, 1u32..=12, 1u32..=31).prop_map(|(y, m, day)| {
        let last = days_in_month(y, m).unwrap_or(28);
        NaiveDate::from_ymd_opt(y, m, day.min(last)).unwrap_or(NaiveDate::MIN)
    })
}

proptest! {
    #[test]
    fn clamp_round_trip_is_exact_up_to_day_28(date in date_strategy(), months in -600i64..600) {
        let there = add_months(date, months, EndOfMonth::Clamp);
        prop_assert!(there.is_ok());
        let there = there.unwrap_or(date);
        let back = add_months(there, -months, EndOfMonth::Clamp).unwrap_or(there);
        if date.day() <= 28 {
            prop_assert_eq!(back, date);
        } else {
            prop_assert!(back <= date);
            prop_assert_eq!((back.year(), back.month()), (date.year(), date.month()));
        }
        // Clamped day and exact month count.
        let expected_day = date.day().min(days_in_month(there.year(), there.month()).unwrap_or(0));
        prop_assert_eq!(there.day(), expected_day);
        let index = |x: NaiveDate| i64::from(x.year()) * 12 + i64::from(x.month());
        prop_assert_eq!(index(there) - index(date), months);
    }

    #[test]
    fn keep_end_of_month_maps_month_ends_to_month_ends(date in date_strategy(), months in -600i64..600) {
        let there = add_months(date, months, EndOfMonth::KeepEndOfMonth).unwrap_or(date);
        if months::is_last_day_of_month(date) {
            prop_assert!(months::is_last_day_of_month(there));
        } else {
            prop_assert_eq!(there, add_months(date, months, EndOfMonth::Clamp).unwrap_or(date));
        }
    }

    #[test]
    fn bgb_event_months_equal_clamped_addition(date in date_strategy(), n in 1u32..240) {
        let result = end(&PeriodRules::germany_bgb(), PeriodStart::Event(date), PeriodLength::months(n), &EveryDayCalendar);
        prop_assert_eq!(result.ok(), add_months(date, i64::from(n), EndOfMonth::Clamp).ok());
    }

    #[test]
    fn japan_months_end_the_day_before_the_corresponding_day(date in date_strategy(), n in 1u32..240) {
        let rules = PeriodRules::japan_civil_code();
        let result = rules.period_end(PeriodStart::Event(date), PeriodLength::months(n), &EveryDayCalendar);
        prop_assert!(result.is_ok());
        let Ok(result) = result else { return Ok(()); };
        let first = result.first_day;
        if first.day() <= 28 {
            let next = result.last_day.succ_opt().unwrap_or(result.last_day);
            prop_assert_eq!(Some(next), add_months(first, i64::from(n), EndOfMonth::Clamp).ok());
        } else {
            prop_assert!(result.last_day <= add_months(first, i64::from(n), EndOfMonth::Clamp).unwrap_or(first));
        }
        // Days: n days from the event end n days after it.
        let days = rules.period_end(PeriodStart::Event(date), PeriodLength::days(n), &EveryDayCalendar);
        prop_assert_eq!(days.ok().map(|e| e.last_day.signed_duration_since(date).num_days()), Some(i64::from(n)));
    }

    #[test]
    fn next_business_day_never_lands_on_a_weekend(date in date_strategy(), n in 1u32..60) {
        let calendar = WeekendCalendar::saturday_sunday();
        let result = PeriodRules::germany_bgb().period_end(PeriodStart::Event(date), PeriodLength::days(n), &calendar);
        prop_assert!(result.is_ok());
        let Ok(result) = result else { return Ok(()); };
        prop_assert!(calendar.is_business_day(result.last_day));
        prop_assert!(result.last_day >= result.nominal_last_day);
        prop_assert!(result.last_day.signed_duration_since(result.nominal_last_day).num_days() <= 2);
    }

    #[test]
    fn uk_age_equals_naive_completed_years(birth in date_strategy(), offset in 0i64..40_000) {
        prop_assume!(!(birth.month() == 2 && birth.day() == 29));
        let date = birth.checked_add_signed(chrono::Duration::days(offset)).unwrap_or(birth);
        let rule = AgeRule::StartOfAnniversary { leap_day: LeapDayBirthday::March1 };
        let naive = date.year() - birth.year() - i32::from((date.month(), date.day()) < (birth.month(), birth.day()));
        prop_assert_eq!(age_at_start_of(birth, date, rule).ok(), u32::try_from(naive).ok());
    }

    #[test]
    fn ages_grow_by_one_on_the_attainment_day(birth in date_strategy(), offset in 0i64..40_000) {
        let date = birth.checked_add_signed(chrono::Duration::days(offset)).unwrap_or(birth);
        let next = date.succ_opt().unwrap_or(date);
        for rule in [
            AgeRule::EndOfDayBeforeAnniversary,
            AgeRule::StartOfAnniversary { leap_day: LeapDayBirthday::February28 },
            AgeRule::StartOfDayBeforeAnniversary { leap_day: LeapDayBirthday::March1 },
        ] {
            let at_start = age_at_start_of(birth, date, rule).unwrap_or(u32::MAX);
            let at_end = age_at_end_of(birth, date, rule).unwrap_or(u32::MAX);
            let next_start = age_at_start_of(birth, next, rule).unwrap_or(u32::MAX);
            if rule.attained_at_end_of_day() {
                prop_assert!(at_end == at_start || at_end == at_start + 1);
                prop_assert_eq!(next_start, at_end);
            } else {
                prop_assert_eq!(at_end, at_start);
                prop_assert!(next_start == at_end || next_start == at_end + 1);
            }
        }
    }
}

/// Regulation 1182/71 art. 3(2)(c) and CPR r. 2.10 end a period of weeks on
/// the weekday of the event; a period that starts at the beginning of a
/// day has no event, so the computation is undefined there, as for months.
/// The BGB counts the first day in full (§ 187(2)) and ends weeks on the
/// day before the corresponding weekday (§ 188(2) second alternative).
#[test]
fn weeks_from_the_beginning_of_a_day_follow_the_rules() -> TestResult {
    let start = PeriodStart::BeginningOfDay(d(2024, 3, 4)?);
    for rules in [
        PeriodRules::eu_regulation_1182_71(),
        PeriodRules::england_wales_cpr(),
    ] {
        for length in [PeriodLength::weeks(1), PeriodLength::months(1)] {
            let result = rules.period_end(start, length, &EveryDayCalendar);
            assert!(
                matches!(result, Err(PeriodError::Undefined { .. })),
                "{}: {length:?} gave {result:?}",
                rules.name
            );
        }
        // From an event, weeks are defined.
        let from_event = rules.period_end(
            PeriodStart::Event(d(2024, 3, 4)?),
            PeriodLength::weeks(1),
            &EveryDayCalendar,
        )?;
        assert_eq!(from_event.nominal_last_day, d(2024, 3, 11)?);
    }
    let bgb =
        PeriodRules::germany_bgb().period_end(start, PeriodLength::weeks(1), &EveryDayCalendar)?;
    assert_eq!(bgb.nominal_last_day, d(2024, 3, 10)?);
    Ok(())
}
