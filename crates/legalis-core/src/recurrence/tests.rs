//! Expected dates come from python-dateutil 2.9 (`rrulestr`) for RRULEs,
//! from RFC 5545's own examples, and from a direct python `datetime` scan
//! for cron day rules (scripts kept with the change notes, not here).

use super::*;
use proptest::prelude::*;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap_or_default()
}

fn iso(dates: &[NaiveDate]) -> Vec<String> {
    dates.iter().map(|x| x.to_string()).collect()
}

/// The first `n` occurrences on or after `start`.
fn first_n(pattern: &RecurrencePattern, start: NaiveDate, n: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut after = start.pred_opt().unwrap_or(start);
    while out.len() < n {
        match pattern.next_occurrence(after, start, None) {
            Some(x) => {
                out.push(x);
                after = x;
            }
            None => break,
        }
    }
    iso(&out)
}

fn custom(text: &str) -> RecurrencePattern {
    RecurrencePattern::Custom {
        description: text.to_string(),
    }
}

#[test]
fn yearly_interval_two_finds_the_date_beyond_365_days() {
    // 0.1.6 searched 365 days and returned None.
    let p = RecurrencePattern::Yearly { interval: 2 };
    assert_eq!(
        p.next_occurrence(d(2024, 1, 15), d(2024, 1, 15), None),
        Some(d(2026, 1, 15))
    );
    let leap = RecurrencePattern::Yearly { interval: 1 };
    assert_eq!(
        leap.next_occurrence(d(2024, 2, 29), d(2024, 2, 29), None),
        Some(d(2028, 2, 29))
    );
    // dateutil: FREQ=YEARLY;INTERVAL=2 from 2024-02-29.
    assert_eq!(
        first_n(
            &RecurrencePattern::Yearly { interval: 2 },
            d(2024, 2, 29),
            3
        ),
        ["2024-02-29", "2028-02-29", "2032-02-29"]
    );
    // An end date before the next occurrence.
    assert_eq!(
        p.next_occurrence(d(2024, 1, 15), d(2024, 1, 15), Some(d(2026, 1, 14))),
        None
    );
}

#[test]
fn zero_intervals_are_errors_not_panics() {
    // 0.1.6 computed `% 0` and panicked.
    for p in [
        RecurrencePattern::Weekly { interval: 0 },
        RecurrencePattern::Monthly { interval: 0 },
        RecurrencePattern::Yearly { interval: 0 },
    ] {
        assert!(!p.matches(d(2024, 1, 1), d(2024, 1, 1)));
        assert!(matches!(
            p.try_matches(d(2024, 1, 1), d(2024, 1, 1)),
            Err(RecurrenceError::ZeroInterval { .. })
        ));
        assert_eq!(p.next_occurrence(d(2024, 1, 1), d(2024, 1, 1), None), None);
        assert!(p.validate().is_err());
    }
}

#[test]
fn builtin_patterns() {
    // dateutil: FREQ=MONTHLY;INTERVAL=3 from 2024-01-31 (April skipped).
    assert_eq!(
        first_n(
            &RecurrencePattern::Monthly { interval: 3 },
            d(2024, 1, 31),
            4
        ),
        ["2024-01-31", "2024-07-31", "2024-10-31", "2025-01-31"]
    );
    assert_eq!(
        first_n(&RecurrencePattern::Weekly { interval: 2 }, d(2024, 1, 3), 3),
        ["2024-01-03", "2024-01-17", "2024-01-31"]
    );
    let weekly = RecurrencePattern::Weekly { interval: 2 };
    assert!(weekly.matches(d(2024, 1, 17), d(2024, 1, 3)));
    assert!(!weekly.matches(d(2024, 1, 10), d(2024, 1, 3)));
    assert!(!weekly.matches(d(2023, 12, 20), d(2024, 1, 3)));
    // Weekends (2024-01-06 is a Saturday).
    let weekend = RecurrencePattern::DaysOfWeek { days: vec![0, 6] };
    assert_eq!(
        first_n(&weekend, d(2024, 1, 1), 3),
        ["2024-01-06", "2024-01-07", "2024-01-13"]
    );
    let none = RecurrencePattern::DaysOfWeek { days: vec![7, 9] };
    assert_eq!(
        none.next_occurrence(d(2024, 1, 1), d(2024, 1, 1), None),
        None
    );
    assert_eq!(
        RecurrencePattern::Daily.next_occurrence(d(2024, 1, 1), d(2024, 3, 1), None),
        Some(d(2024, 3, 1))
    );
}

#[test]
fn custom_patterns_no_longer_match_every_date() {
    // 0.1.6: `Custom { .. } => true`.
    let garbage = custom("whenever the minister says");
    assert!(!garbage.matches(d(2024, 1, 1), d(2024, 1, 1)));
    assert!(garbage.try_matches(d(2024, 1, 1), d(2024, 1, 1)).is_err());
    let monthly = custom("0 0 1 * *");
    assert!(monthly.matches(d(2024, 3, 1), d(2024, 1, 1)));
    assert!(!monthly.matches(d(2024, 3, 2), d(2024, 1, 1)));
    assert_eq!(
        monthly.next_occurrence(d(2024, 3, 2), d(2024, 1, 1), None),
        Some(d(2024, 4, 1))
    );
}

#[test]
fn cron_day_rule_is_or_when_both_fields_are_restricted() {
    // python datetime scan: day in {1, 15} or Monday, from 2024-01-02.
    assert_eq!(
        first_n(&custom("0 0 1,15 * 1"), d(2024, 1, 2), 6),
        [
            "2024-01-08",
            "2024-01-15",
            "2024-01-22",
            "2024-01-29",
            "2024-02-01",
            "2024-02-05"
        ]
    );
    // The 13th or a Friday (not "Friday the 13th").
    assert_eq!(
        first_n(&custom("0 0 13 * FRI"), d(2024, 1, 1), 6),
        [
            "2024-01-05",
            "2024-01-12",
            "2024-01-13",
            "2024-01-19",
            "2024-01-26",
            "2024-02-02"
        ]
    );
    // A starred day-of-month field: only the weekday counts; 7 is Sunday.
    assert_eq!(
        first_n(&custom("30 9 * * 5-7"), d(2024, 1, 1), 6),
        [
            "2024-01-05",
            "2024-01-06",
            "2024-01-07",
            "2024-01-12",
            "2024-01-13",
            "2024-01-14"
        ]
    );
    // `*/2` starts with `*`, so the fields combine with AND: odd days that
    // are Mondays.
    let odd_mondays = custom("0 0 */2 * MON");
    assert!(odd_mondays.matches(d(2024, 1, 1), d(2024, 1, 1)));
    assert!(!odd_mondays.matches(d(2024, 1, 8), d(2024, 1, 1)));
    assert!(odd_mondays.matches(d(2024, 1, 15), d(2024, 1, 1)));
}

#[test]
fn cron_leap_day_and_impossible_dates() {
    let leap = custom("0 0 29 2 *");
    assert_eq!(
        leap.next_occurrence(d(2024, 3, 1), d(2024, 1, 1), None),
        Some(d(2028, 2, 29))
    );
    // 30 February never exists: proven over one Gregorian cycle.
    let never = custom("0 0 30 2 *");
    assert_eq!(
        never.try_next_occurrence(d(2024, 1, 1), d(2024, 1, 1), None),
        Ok(None)
    );
    let yearly = custom("@annually");
    assert_eq!(
        yearly.next_occurrence(d(2024, 1, 1), d(2024, 1, 1), None),
        Some(d(2025, 1, 1))
    );
}

#[test]
fn cron_fires_at_checks_minute_and_hour() -> Result<(), RecurrenceError> {
    let business = CronSchedule::parse("*/15 9-17 * * MON-FRI")?;
    let at = |h, m| d(2024, 1, 2).and_hms_opt(h, m, 0).unwrap_or_default();
    assert!(business.fires_at(at(9, 45)));
    assert!(!business.fires_at(at(9, 50)));
    assert!(!business.fires_at(at(18, 0)));
    // Saturday.
    let sat = d(2024, 1, 6).and_hms_opt(10, 0, 0).unwrap_or_default();
    assert!(!business.fires_at(sat));
    Ok(())
}

#[test]
fn invalid_cron_expressions_are_rejected() {
    for bad in [
        "61 * * * *",
        "* * *",
        "* * * * * *",
        "0 0 0 * *",
        "0 0 * 13 *",
        "0 0 * * 8",
        "5-1 * * * *",
        "*/0 * * * *",
        "0 0 * * FUNDAY",
        "@reboot",
        "",
        "0 0 1-",
    ] {
        assert!(
            matches!(CustomRule::parse(bad), Err(RecurrenceError::Cron { .. })),
            "{bad:?}"
        );
    }
}

#[test]
fn rrules_match_dateutil() {
    let cases: [(&str, NaiveDate, &[&str]); 11] = [
        (
            "FREQ=MONTHLY;BYDAY=-1FR",
            d(2024, 1, 1),
            &[
                "2024-01-26",
                "2024-02-23",
                "2024-03-29",
                "2024-04-26",
                "2024-05-31",
            ],
        ),
        (
            "RRULE:FREQ=YEARLY;BYMONTH=11;BYDAY=4TH",
            d(2024, 1, 1),
            &["2024-11-28", "2025-11-27", "2026-11-26"],
        ),
        (
            "FREQ=WEEKLY;INTERVAL=2;BYDAY=MO,WE",
            d(2024, 1, 3),
            &[
                "2024-01-03",
                "2024-01-15",
                "2024-01-17",
                "2024-01-29",
                "2024-01-31",
            ],
        ),
        (
            "FREQ=DAILY;COUNT=3",
            d(2024, 1, 1),
            &["2024-01-01", "2024-01-02", "2024-01-03"],
        ),
        (
            "FREQ=MONTHLY;BYMONTHDAY=-1;UNTIL=20240430",
            d(2024, 1, 15),
            &["2024-01-31", "2024-02-29", "2024-03-31", "2024-04-30"],
        ),
        (
            "FREQ=YEARLY;BYDAY=20MO",
            d(2024, 1, 1),
            &["2024-05-13", "2025-05-19", "2026-05-18"],
        ),
        (
            "FREQ=MONTHLY;BYMONTHDAY=13;BYDAY=FR",
            d(2024, 1, 1),
            &["2024-09-13", "2024-12-13", "2025-06-13", "2026-02-13"],
        ),
        (
            "FREQ=YEARLY;BYMONTHDAY=1,-1;BYDAY=MO",
            d(2024, 1, 1),
            &[
                "2024-01-01",
                "2024-04-01",
                "2024-07-01",
                "2024-09-30",
                "2025-03-31",
            ],
        ),
        (
            "FREQ=DAILY;INTERVAL=10;BYMONTH=2",
            d(2024, 1, 1),
            &["2024-02-10", "2024-02-20", "2025-02-04", "2025-02-14"],
        ),
        (
            "FREQ=YEARLY;BYMONTH=1,7",
            d(2024, 3, 5),
            &["2024-07-05", "2025-01-05", "2025-07-05"],
        ),
        (
            // RFC 5545 section 3.8.5.3 (WKST example).
            "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
            d(1997, 8, 5),
            &["1997-08-05", "1997-08-17", "1997-08-19", "1997-08-31"],
        ),
    ];
    for (rule, start, expected) in cases {
        let got = first_n(&custom(rule), start, expected.len() + 1);
        let bounded = rule.contains("COUNT") || rule.contains("UNTIL");
        if bounded {
            assert_eq!(got, expected, "{rule}");
        } else {
            assert_eq!(&got[..expected.len()], expected, "{rule}");
        }
    }
    let mo = first_n(
        &custom("FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=MO"),
        d(1997, 8, 5),
        5,
    );
    assert_eq!(mo, ["1997-08-05", "1997-08-10", "1997-08-19", "1997-08-24"]);
    let never = custom("FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=30");
    assert_eq!(
        never.next_occurrence(d(2024, 1, 1), d(2024, 1, 1), None),
        None
    );
    assert!(custom("FREQ=MONTHLY;BYDAY=-1FR").matches(d(2024, 3, 29), d(2024, 1, 1)));
    assert!(!custom("FREQ=MONTHLY;BYDAY=-1FR").matches(d(2024, 3, 22), d(2024, 1, 1)));
}

#[test]
fn invalid_or_unsupported_rrules_are_rejected() {
    for bad in [
        "FREQ=HOURLY",
        "INTERVAL=2",
        "FREQ=DAILY;INTERVAL=0",
        "FREQ=DAILY;COUNT=2;UNTIL=20240101",
        "FREQ=WEEKLY;BYMONTHDAY=1",
        "FREQ=DAILY;BYDAY=1MO",
        "FREQ=MONTHLY;BYDAY=6MO",
        "FREQ=YEARLY;BYSETPOS=1",
        "FREQ=YEARLY;BYMONTH=13",
        "FREQ=YEARLY;FREQ=DAILY",
        "FREQ=DAILY;UNTIL=2024",
        "FREQ=DAILY;UNTIL=20240101T12",
        "FREQ=MONTHLY;BYDAY=é",
        "FREQ=DAILY;X-NAME=1",
    ] {
        assert!(
            matches!(CustomRule::parse(bad), Err(RecurrenceError::RRule { .. })),
            "{bad:?}"
        );
    }
}

fn valid_texts() -> Vec<&'static str> {
    vec![
        "0 0 1,15 * 1",
        "*/15 9-17 * * MON-FRI",
        "@weekly",
        "FREQ=MONTHLY;BYDAY=-1FR",
        "FREQ=YEARLY;BYMONTH=11;BYDAY=4TH;UNTIL=20301231T000000Z",
        "FREQ=WEEKLY;INTERVAL=2;COUNT=4;BYDAY=TU,SU;WKST=SU",
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Mutated valid rules never panic, and whatever parses gives a next
    /// date that matches.
    #[test]
    fn mutated_rules_never_panic(
        which in 0usize..6,
        pos in 0usize..64,
        byte in any::<u8>(),
        delete in any::<bool>(),
        start_days in 0i64..20_000,
    ) {
        let texts = valid_texts();
        let mut bytes = texts[which % texts.len()].as_bytes().to_vec();
        let at = pos % (bytes.len() + 1);
        if delete && at < bytes.len() {
            bytes.remove(at);
        } else {
            bytes.insert(at, byte);
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let start = add_days(d(1970, 1, 1), start_days).unwrap_or_default();
        let p = custom(&text);
        if let Ok(Some(next)) = p.try_next_occurrence(start, start, None) {
            prop_assert!(next > start);
            prop_assert_eq!(p.try_matches(next, start), Ok(true));
        }
    }

    /// Built-in patterns: the next occurrence matches and nothing between
    /// matches.
    #[test]
    fn builtin_next_is_the_first_match(
        kind in 0u8..3,
        interval in 1u32..30,
        start_days in 0i64..20_000,
        after_days in 0i64..2_000,
    ) {
        let p = match kind {
            0 => RecurrencePattern::Weekly { interval },
            1 => RecurrencePattern::Monthly { interval },
            _ => RecurrencePattern::Yearly { interval },
        };
        let start = add_days(d(1970, 1, 1), start_days).unwrap_or_default();
        let after = add_days(start, after_days).unwrap_or_default();
        let next = p.next_occurrence(after, start, None);
        prop_assert!(next.is_some());
        let next = next.unwrap_or_default();
        prop_assert!(p.matches(next, start));
        let mut x = after.succ_opt().unwrap_or_default();
        let mut steps = 0;
        while x < next && steps < 400 {
            prop_assert!(!p.matches(x, start));
            x = x.succ_opt().unwrap_or_default();
            steps += 1;
        }
    }
}

#[test]
fn extreme_ordinals_are_rejected_not_negated() {
    // Review finding: `n.abs()` overflowed for i32::MIN (a panic in debug
    // builds; in release builds the rule was accepted and never fired).
    for rule in [
        "FREQ=MONTHLY;BYDAY=-2147483648MO",
        "FREQ=YEARLY;BYDAY=-2147483648MO",
        "FREQ=MONTHLY;BYMONTHDAY=-2147483648",
        "FREQ=YEARLY;BYMONTH=-2147483648",
        "FREQ=MONTHLY;BYDAY=2147483647MO",
        "FREQ=MONTHLY;BYMONTHDAY=2147483647",
    ] {
        assert!(rrule::RRule::parse(rule).is_err(), "{rule}");
        assert!(
            custom(rule)
                .try_matches(d(2026, 1, 5), d(2026, 1, 1))
                .is_err(),
            "{rule}"
        );
    }
    assert!(rrule::RRule::parse("FREQ=MONTHLY;BYDAY=-5MO").is_ok());
    assert!(rrule::RRule::parse("FREQ=MONTHLY;BYDAY=-6MO").is_err());
    assert!(rrule::RRule::parse("FREQ=YEARLY;BYDAY=-53MO").is_ok());
    assert!(rrule::RRule::parse("FREQ=YEARLY;BYDAY=-54MO").is_err());
    assert!(rrule::RRule::parse("FREQ=MONTHLY;BYMONTHDAY=-31").is_ok());
    assert!(rrule::RRule::parse("FREQ=MONTHLY;BYMONTHDAY=-32").is_err());
}

proptest! {
    /// Any i32 in a numeric rule part parses or is refused; never a panic.
    #[test]
    fn any_i32_in_a_rule_part_never_panics(n in any::<i32>(), part in 0usize..3) {
        let rule = match part {
            0 => format!("FREQ=MONTHLY;BYDAY={n}MO"),
            1 => format!("FREQ=MONTHLY;BYMONTHDAY={n}"),
            _ => format!("FREQ=YEARLY;BYMONTH={n}"),
        };
        let _ = rrule::RRule::parse(&rule);
    }
}

/// Periods a counted search may enumerate: one block of the Gregorian
/// cycle to count its occurrences, the rest of the blocks before `from`,
/// and at most one cycle of empty periods after it.
const MAX_COUNTED_VISITS: u64 = 4 * CYCLE_DAYS as u64 + 4;

#[test]
fn counted_rules_skip_whole_cycles() -> Result<(), RecurrenceError> {
    let rule = RRule::parse("FREQ=DAILY;COUNT=4294967295")?;
    let (found, visits) = rule.search(d(9999, 12, 31), d(1, 1, 1), true);
    assert_eq!(found, Some(d(9999, 12, 31)));
    assert!(visits <= MAX_COUNTED_VISITS, "{visits} periods enumerated");
    // The count runs out long before 9999: 1,000 days from 0001-01-01.
    let short = RRule::parse("FREQ=DAILY;COUNT=1000")?;
    let (found, visits) = short.search(d(9999, 12, 31), d(1, 1, 1), true);
    assert_eq!(found, None);
    assert!(visits <= MAX_COUNTED_VISITS, "{visits} periods enumerated");
    // The 3,000,000th occurrence is 0001-01-01 plus 2,999,999 days.
    let exact = RRule::parse("FREQ=DAILY;COUNT=3000000")?;
    let last = add_days(d(1, 1, 1), 2_999_999).ok_or(RecurrenceError::RRule {
        rule: String::new(),
        reason: "date".into(),
    })?;
    assert_eq!(exact.first_on_or_after(last, d(1, 1, 1)), Some(last));
    assert_eq!(
        exact.first_on_or_after(last.succ_opt().unwrap_or(last), d(1, 1, 1)),
        None
    );
    for text in [
        "FREQ=WEEKLY;BYDAY=MO,FR;COUNT=4000000000",
        "FREQ=MONTHLY;BYMONTHDAY=31;COUNT=4000000000",
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29;COUNT=4000000000",
    ] {
        let rule = RRule::parse(text)?;
        let (_, visits) = rule.search(d(9999, 12, 31), d(1, 1, 1), true);
        assert!(
            visits <= MAX_COUNTED_VISITS,
            "{text}: {visits} periods enumerated"
        );
    }
    Ok(())
}

#[test]
fn cycle_skipping_agrees_with_plain_enumeration() -> Result<(), RecurrenceError> {
    let rules = [
        "FREQ=DAILY;COUNT=500000",
        "FREQ=DAILY;INTERVAL=7;BYDAY=TU;COUNT=40000",
        "FREQ=DAILY;INTERVAL=3;BYMONTH=2;COUNT=90000",
        "FREQ=WEEKLY;INTERVAL=3;BYDAY=MO,SU;COUNT=60000",
        "FREQ=WEEKLY;WKST=SU;BYDAY=SA;COUNT=150000",
        "FREQ=MONTHLY;BYMONTHDAY=31;COUNT=9000",
        "FREQ=MONTHLY;INTERVAL=5;BYDAY=-1FR;COUNT=5000",
        "FREQ=MONTHLY;INTERVAL=96;BYDAY=2MO;COUNT=200",
        "FREQ=YEARLY;BYMONTH=2;BYMONTHDAY=29;COUNT=800",
        "FREQ=YEARLY;INTERVAL=3;BYDAY=20MO;COUNT=1000",
        "FREQ=YEARLY;INTERVAL=400;COUNT=20",
    ];
    let starts = [d(1600, 2, 29), d(1903, 7, 15), d(2024, 1, 31)];
    let froms = [
        d(1999, 1, 1),
        d(2600, 3, 1),
        d(3100, 12, 31),
        d(4500, 6, 30),
        d(6000, 2, 28),
        d(9999, 12, 31),
    ];
    for text in rules {
        let rule = RRule::parse(text)?;
        for start in starts {
            for from in froms {
                let (skipped, _) = rule.search(from, start, true);
                let (plain, _) = rule.search(from, start, false);
                assert_eq!(skipped, plain, "{text} from {from} starting {start}");
            }
        }
    }
    Ok(())
}
