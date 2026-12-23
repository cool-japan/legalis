//! A day-level subset of RFC 5545 recurrence rules (section 3.3.10).
//!
//! Supported rule parts: `FREQ` (`DAILY`, `WEEKLY`, `MONTHLY`, `YEARLY`;
//! required), `INTERVAL` (at least 1, default 1), `COUNT`, `UNTIL` (a date
//! `YYYYMMDD` or a date-time `YYYYMMDDTHHMMSS[Z]`, of which the date
//! counts, inclusive), `BYMONTH`, `BYMONTHDAY` (`±1`–`±31`), `BYDAY`
//! (`MO`–`SU`, with an ordinal `±1`–`±53` only under `MONTHLY` and
//! `YEARLY`) and `WKST`. `COUNT` and `UNTIL` together are an error, as are
//! `BYMONTHDAY` under `WEEKLY` and ordinals under `DAILY` / `WEEKLY`
//! (RFC 5545). The time-of-day and positional parts (`BYSECOND`,
//! `BYMINUTE`, `BYHOUR`, `BYYEARDAY`, `BYWEEKNO`, `BYSETPOS`) are refused
//! with [`RecurrenceError::RRule`] rather than ignored.
//!
//! Expansion follows the table of RFC 5545 page 44: under `DAILY` every
//! `BY` part limits; under `WEEKLY` `BYDAY` expands within the week (which
//! starts on `WKST`, default Monday) and `BYMONTH` limits; under `MONTHLY`
//! `BYMONTHDAY` and `BYDAY` expand within the month (`BYDAY` limits when
//! `BYMONTHDAY` is present) and `BYMONTH` limits; under `YEARLY` `BYMONTH`,
//! `BYMONTHDAY` and `BYDAY` expand, an ordinal `BYDAY` counting within the
//! month when `BYMONTH` is present and within the year otherwise. Parts
//! that are absent take their value from the start date (`WEEKLY`: its
//! weekday; `MONTHLY`: its day; `YEARLY`: its month and day). Invalid
//! dates (30 February) are skipped.
//!
//! The start date is an occurrence only when the rule generates it (the
//! behaviour of python-dateutil's `rrule`; iCalendar additionally counts a
//! `DTSTART` that does not match, which this crate does not).

use super::{
    CYCLE_DAYS, CYCLE_MONTHS, CYCLE_WEEKS, CYCLE_YEARS, RecurrenceError, add_days,
    date_at_month_index, days_in_month, month_index,
};
use chrono::{Datelike, NaiveDate, Weekday};

/// How often an [`RRule`] repeats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Frequency {
    /// Every `INTERVAL` days.
    Daily,
    /// Every `INTERVAL` weeks.
    Weekly,
    /// Every `INTERVAL` months.
    Monthly,
    /// Every `INTERVAL` years.
    Yearly,
}

/// A parsed recurrence rule (see the [module documentation](self)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RRule {
    freq: Frequency,
    interval: u32,
    count: Option<u32>,
    until: Option<NaiveDate>,
    by_month: Vec<u32>,
    by_month_day: Vec<i32>,
    by_day: Vec<(Option<i32>, Weekday)>,
    week_start: Weekday,
}

/// The longest rule accepted (a bound on what is parsed).
const MAX_RULE_LEN: usize = 2048;

fn weekday(code: &str) -> Option<Weekday> {
    Some(match code {
        "MO" => Weekday::Mon,
        "TU" => Weekday::Tue,
        "WE" => Weekday::Wed,
        "TH" => Weekday::Thu,
        "FR" => Weekday::Fri,
        "SA" => Weekday::Sat,
        "SU" => Weekday::Sun,
        _ => return None,
    })
}

impl RRule {
    /// Parses a rule, with or without the `RRULE:` prefix.
    ///
    /// ```
    /// use legalis_core::recurrence::{Frequency, RRule};
    /// use chrono::NaiveDate;
    ///
    /// // The last Friday of every month.
    /// let rule = RRule::parse("RRULE:FREQ=MONTHLY;BYDAY=-1FR")?;
    /// assert_eq!(rule.frequency(), Frequency::Monthly);
    /// let start = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    /// assert_eq!(
    ///     rule.first_on_or_after(start, start),
    ///     NaiveDate::from_ymd_opt(2024, 1, 26)
    /// );
    /// # Ok::<(), legalis_core::recurrence::RecurrenceError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`RecurrenceError::RRule`] naming what is wrong or unsupported.
    pub fn parse(rule: &str) -> Result<Self, RecurrenceError> {
        let err = |reason: String| RecurrenceError::RRule {
            rule: rule.chars().take(80).collect(),
            reason,
        };
        if rule.len() > MAX_RULE_LEN {
            return Err(err(format!("longer than {MAX_RULE_LEN} bytes")));
        }
        let mut text = rule.trim();
        if text
            .get(..6)
            .is_some_and(|p| p.eq_ignore_ascii_case("RRULE:"))
        {
            text = text.get(6..).unwrap_or("");
        }
        let mut freq = None;
        let mut interval = None;
        let mut count = None;
        let mut until = None;
        let mut by_month = None;
        let mut by_month_day = None;
        let mut by_day = None;
        let mut week_start = None;
        for part in text.split(';').filter(|p| !p.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| err(format!("{part:?} is not NAME=VALUE")))?;
            let key = key.to_ascii_uppercase();
            let value = value.to_ascii_uppercase();
            let dup = || err(format!("{key} given twice"));
            match key.as_str() {
                "FREQ" => {
                    let f = match value.as_str() {
                        "DAILY" => Frequency::Daily,
                        "WEEKLY" => Frequency::Weekly,
                        "MONTHLY" => Frequency::Monthly,
                        "YEARLY" => Frequency::Yearly,
                        "SECONDLY" | "MINUTELY" | "HOURLY" => {
                            return Err(err(format!("FREQ={value} is below day level")));
                        }
                        _ => return Err(err(format!("unknown FREQ {value}"))),
                    };
                    if freq.replace(f).is_some() {
                        return Err(dup());
                    }
                }
                "INTERVAL" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| err(format!("INTERVAL {value} is not a number")))?;
                    if n == 0 {
                        return Err(err("INTERVAL must be at least 1".into()));
                    }
                    if interval.replace(n).is_some() {
                        return Err(dup());
                    }
                }
                "COUNT" => {
                    let n: u32 = value
                        .parse()
                        .map_err(|_| err(format!("COUNT {value} is not a number")))?;
                    if count.replace(n).is_some() {
                        return Err(dup());
                    }
                }
                "UNTIL" => {
                    let digits = value.get(..8).unwrap_or("");
                    let d = NaiveDate::parse_from_str(digits, "%Y%m%d")
                        .map_err(|_| err(format!("UNTIL {value} is not a date")))?;
                    let rest = value.get(digits.len()..).unwrap_or("");
                    let time_ok = rest.is_empty()
                        || (rest.starts_with('T')
                            && rest
                                .get(1..7)
                                .is_some_and(|t| t.bytes().all(|b| b.is_ascii_digit()))
                            && matches!(rest.get(7..), Some("" | "Z")));
                    if !time_ok {
                        return Err(err(format!("UNTIL {value} is not a date or date-time")));
                    }
                    if until.replace(d).is_some() {
                        return Err(dup());
                    }
                }
                "BYMONTH" => {
                    let list = numbers(&value, 1, 12, false).map_err(&err)?;
                    if by_month.replace(list).is_some() {
                        return Err(dup());
                    }
                }
                "BYMONTHDAY" => {
                    let list = numbers(&value, 1, 31, true).map_err(&err)?;
                    if by_month_day.replace(list).is_some() {
                        return Err(dup());
                    }
                }
                "BYDAY" => {
                    let mut list = Vec::new();
                    for item in value.split(',') {
                        let (num, code) = item
                            .len()
                            .checked_sub(2)
                            .and_then(|i| Some((item.get(..i)?, item.get(i..)?)))
                            .ok_or_else(|| err(format!("BYDAY item {item:?}")))?;
                        let day =
                            weekday(code).ok_or_else(|| err(format!("BYDAY weekday {code:?}")))?;
                        let ordinal = if num.is_empty() {
                            None
                        } else {
                            let n: i32 = num
                                .parse()
                                .map_err(|_| err(format!("BYDAY ordinal {num:?}")))?;
                            if n == 0 || !(-53..=53).contains(&n) {
                                return Err(err(format!("BYDAY ordinal {n} outside ±1..53")));
                            }
                            Some(n)
                        };
                        list.push((ordinal, day));
                    }
                    if by_day.replace(list).is_some() {
                        return Err(dup());
                    }
                }
                "WKST" => {
                    let d = weekday(&value).ok_or_else(|| err(format!("WKST {value:?}")))?;
                    if week_start.replace(d).is_some() {
                        return Err(dup());
                    }
                }
                "BYSECOND" | "BYMINUTE" | "BYHOUR" | "BYYEARDAY" | "BYWEEKNO" | "BYSETPOS" => {
                    return Err(err(format!("{key} is not supported")));
                }
                _ => return Err(err(format!("unknown rule part {key}"))),
            }
        }
        let freq = freq.ok_or_else(|| err("FREQ is required".into()))?;
        if count.is_some() && until.is_some() {
            return Err(err("COUNT and UNTIL must not both be given".into()));
        }
        let by_month_day: Vec<i32> = by_month_day.unwrap_or_default();
        let by_day: Vec<(Option<i32>, Weekday)> = by_day.unwrap_or_default();
        if freq == Frequency::Weekly && !by_month_day.is_empty() {
            return Err(err("BYMONTHDAY must not be used with FREQ=WEEKLY".into()));
        }
        if matches!(freq, Frequency::Daily | Frequency::Weekly)
            && by_day.iter().any(|(n, _)| n.is_some())
        {
            return Err(err("BYDAY ordinals need FREQ=MONTHLY or YEARLY".into()));
        }
        if freq == Frequency::Monthly
            && by_day
                .iter()
                .any(|(n, _)| n.is_some_and(|n| !(-5..=5).contains(&n)))
        {
            return Err(err("BYDAY ordinal beyond ±5 within a month".into()));
        }
        Ok(Self {
            freq,
            interval: interval.unwrap_or(1),
            count,
            until,
            by_month: by_month
                .unwrap_or_default()
                .into_iter()
                .filter_map(|m| u32::try_from(m).ok())
                .collect(),
            by_month_day,
            by_day,
            week_start: week_start.unwrap_or(Weekday::Mon),
        })
    }

    /// The rule's frequency.
    #[must_use]
    pub fn frequency(&self) -> Frequency {
        self.freq
    }

    /// The rule's interval (at least 1).
    #[must_use]
    pub fn interval(&self) -> u32 {
        self.interval
    }

    /// The first occurrence on or after `from` of the rule started at
    /// `start`, or `None` when there is none (exact: see
    /// [`crate::recurrence`]).
    #[must_use]
    pub fn first_on_or_after(&self, from: NaiveDate, start: NaiveDate) -> Option<NaiveDate> {
        self.search(from, start, true).0
    }

    /// [`Self::first_on_or_after`], with the number of periods it
    /// enumerated; `skip_cycles` enables skipping whole Gregorian cycles
    /// for rules with `COUNT` (off only to check the skipping against
    /// plain enumeration).
    pub(super) fn search(
        &self,
        from: NaiveDate,
        start: NaiveDate,
        skip_cycles: bool,
    ) -> (Option<NaiveDate>, u64) {
        let mut visits = 0;
        let found = self.search_counted(from, start, skip_cycles, &mut visits);
        (found, visits)
    }

    fn search_counted(
        &self,
        from: NaiveDate,
        start: NaiveDate,
        skip_cycles: bool,
        visits: &mut u64,
    ) -> Option<NaiveDate> {
        let from = from.max(start);
        let cycle = match self.freq {
            Frequency::Daily => CYCLE_DAYS,
            Frequency::Weekly => CYCLE_WEEKS,
            Frequency::Monthly => CYCLE_MONTHS,
            Frequency::Yearly => CYCLE_YEARS,
        };
        // With COUNT every occurrence from the start is counted.
        let first_period = if self.count.is_some() {
            0
        } else {
            self.period_offset(start, from)? / i64::from(self.interval)
        };
        let mut seen: u64 = 0;
        let mut empty_run: i64 = 0;
        let mut p = first_period;
        if let (Some(count), true) = (self.count, skip_cycles) {
            match self.skip_blocks(from, start, cycle, visits)? {
                Skip::None => {}
                Skip::To {
                    period,
                    occurrences,
                } => {
                    if occurrences >= u64::from(count) {
                        // Every occurrence lies before `from`.
                        return None;
                    }
                    p = period;
                    seen = occurrences;
                }
                Skip::NoneAfterStartPeriod => return None,
            }
        }
        loop {
            *visits += 1;
            let dates = self.dates_in_period(start, p)?;
            let mut any = false;
            for d in dates {
                if d < start {
                    continue;
                }
                if self.until.is_some_and(|u| d > u) {
                    return None;
                }
                any = true;
                if let Some(count) = self.count {
                    if seen >= u64::from(count) {
                        return None;
                    }
                    seen += 1;
                }
                if d >= from {
                    return Some(d);
                }
            }
            if any {
                empty_run = 0;
            } else {
                empty_run += 1;
                if empty_run > cycle {
                    return None;
                }
            }
            p = p.checked_add(1)?;
        }
    }

    /// For a rule with `COUNT`, the whole blocks of periods before the
    /// period of `from` that need not be enumerated.
    ///
    /// Shifting a period by `block = cycle / gcd(cycle, INTERVAL)` periods
    /// shifts its dates by a whole number of 400-year Gregorian cycles,
    /// which keeps weekdays, month lengths and leap days, so every block of
    /// `block` periods from period 1 on holds the same number of
    /// occurrences (period 0 is different: it can hold dates before the
    /// start, which do not count). `COUNT` excludes `UNTIL`, so no date
    /// bound applies. Every date of a period before the period of `from`
    /// is before `from`, so the skipped occurrences are all counted and
    /// none is the answer.
    fn skip_blocks(
        &self,
        from: NaiveDate,
        start: NaiveDate,
        cycle: i64,
        visits: &mut u64,
    ) -> Option<Skip> {
        let interval = i64::from(self.interval);
        let target = self.period_offset(start, from)? / interval;
        let block = cycle / gcd(cycle, interval);
        // Skipping costs one block of enumeration; only worth it beyond two.
        if target <= block.checked_mul(2)?.checked_add(1)? {
            return Some(Skip::None);
        }
        let mut first_period: u64 = 0;
        *visits += 1;
        for d in self.dates_in_period(start, 0)? {
            if d >= start {
                first_period += 1;
            }
        }
        let mut per_block: u64 = 0;
        for q in 1..=block {
            *visits += 1;
            let n = self.dates_in_period(start, q)?.len();
            per_block = per_block.saturating_add(u64::try_from(n).ok()?);
        }
        if per_block == 0 {
            // Nothing after period 0, whose dates are all before `from`.
            return Some(Skip::NoneAfterStartPeriod);
        }
        let blocks = (target - 1) / block;
        Some(Skip::To {
            period: blocks.checked_mul(block)?.checked_add(1)?,
            occurrences: first_period
                .saturating_add(u64::try_from(blocks).ok()?.saturating_mul(per_block)),
        })
    }

    /// How many base units (days, weeks, months, years) `date`'s period
    /// lies after `start`'s (0 or more when `date >= start`).
    fn period_offset(&self, start: NaiveDate, date: NaiveDate) -> Option<i64> {
        Some(match self.freq {
            Frequency::Daily => (date - start).num_days(),
            Frequency::Weekly => {
                let ws = self.week_of(start)?;
                (self.week_of(date)? - ws).num_days() / 7
            }
            Frequency::Monthly => month_index(date) - month_index(start),
            Frequency::Yearly => i64::from(date.year()) - i64::from(start.year()),
        })
    }

    /// The first day of the week (starting on `WKST`) containing `d`.
    fn week_of(&self, d: NaiveDate) -> Option<NaiveDate> {
        let back = (7 + i64::from(d.weekday().num_days_from_monday())
            - i64::from(self.week_start.num_days_from_monday()))
            % 7;
        add_days(d, -back)
    }

    /// The candidate dates of period `p` (the `p * INTERVAL`-th period
    /// after the start's), sorted and without duplicates.
    fn dates_in_period(&self, start: NaiveDate, p: i64) -> Option<Vec<NaiveDate>> {
        let n = p.checked_mul(i64::from(self.interval))?;
        let mut out = match self.freq {
            Frequency::Daily => {
                let d = add_days(start, n)?;
                let keep = self.month_ok(d)
                    && self.month_day_ok(d)
                    && (self.by_day.is_empty()
                        || self.by_day.iter().any(|(_, w)| *w == d.weekday()));
                if keep { vec![d] } else { Vec::new() }
            }
            Frequency::Weekly => {
                let ws = add_days(self.week_of(start)?, n.checked_mul(7)?)?;
                let mut v = Vec::new();
                for k in 0..7 {
                    let d = add_days(ws, k)?;
                    let day_ok = if self.by_day.is_empty() {
                        d.weekday() == start.weekday()
                    } else {
                        self.by_day.iter().any(|(_, w)| *w == d.weekday())
                    };
                    if day_ok && self.month_ok(d) {
                        v.push(d);
                    }
                }
                v
            }
            Frequency::Monthly => {
                let mi = month_index(start).checked_add(n)?;
                let first = date_at_month_index(mi, 1)?;
                if !self.month_ok(first) {
                    Vec::new()
                } else {
                    self.month_dates(mi, start, true)?
                }
            }
            Frequency::Yearly => {
                let year = i64::from(start.year()).checked_add(n)?;
                self.year_dates(year, start)?
            }
        };
        out.sort();
        out.dedup();
        Some(out)
    }

    fn month_ok(&self, d: NaiveDate) -> bool {
        self.by_month.is_empty() || self.by_month.contains(&d.month())
    }

    fn month_day_ok(&self, d: NaiveDate) -> bool {
        if self.by_month_day.is_empty() {
            return true;
        }
        let len = days_in_month(month_index(d)).unwrap_or(31);
        self.by_month_day
            .iter()
            .any(|&md| resolve_month_day(md, len) == Some(d.day()))
    }

    /// The dates of month `mi` for a `MONTHLY` rule, or for a `YEARLY` rule
    /// with `BYMONTH` (`default_day`: use the start's day when no day part
    /// is given).
    fn month_dates(&self, mi: i64, start: NaiveDate, default_day: bool) -> Option<Vec<NaiveDate>> {
        let len = days_in_month(mi)?;
        let first = date_at_month_index(mi, 1)?;
        let last = date_at_month_index(mi, len)?;
        let mut v = Vec::new();
        if !self.by_month_day.is_empty() {
            for &md in &self.by_month_day {
                if let Some(day) = resolve_month_day(md, len) {
                    let d = date_at_month_index(mi, day)?;
                    if self.by_day.is_empty() || self.by_day_in(d, first, last) {
                        v.push(d);
                    }
                }
            }
        } else if !self.by_day.is_empty() {
            for day in 1..=len {
                let d = date_at_month_index(mi, day)?;
                if self.by_day_in(d, first, last) {
                    v.push(d);
                }
            }
        } else if default_day {
            v.extend(date_at_month_index(mi, start.day()));
        }
        Some(v)
    }

    /// The dates of `year` for a `YEARLY` rule.
    fn year_dates(&self, year: i64, start: NaiveDate) -> Option<Vec<NaiveDate>> {
        let y = i32::try_from(year).ok()?;
        let base = year.checked_mul(12)?;
        if !self.by_month.is_empty() {
            let mut v = Vec::new();
            for &m in &self.by_month {
                let mi = base.checked_add(i64::from(m) - 1)?;
                if self.by_month_day.is_empty() && self.by_day.is_empty() {
                    v.extend(date_at_month_index(mi, start.day()));
                } else {
                    v.extend(self.month_dates(mi, start, false)?);
                }
            }
            return Some(v);
        }
        if !self.by_month_day.is_empty() {
            // Every month; an ordinal BYDAY limits within the year.
            let first = NaiveDate::from_ymd_opt(y, 1, 1)?;
            let last = NaiveDate::from_ymd_opt(y, 12, 31)?;
            let mut v = Vec::new();
            for m in 0..12 {
                let mi = base.checked_add(m)?;
                let len = days_in_month(mi)?;
                for &md in &self.by_month_day {
                    if let Some(day) = resolve_month_day(md, len) {
                        let d = date_at_month_index(mi, day)?;
                        if self.by_day.is_empty() || self.by_day_in(d, first, last) {
                            v.push(d);
                        }
                    }
                }
            }
            return Some(v);
        }
        if !self.by_day.is_empty() {
            let first = NaiveDate::from_ymd_opt(y, 1, 1)?;
            let last = NaiveDate::from_ymd_opt(y, 12, 31)?;
            let mut v = Vec::new();
            let mut d = first;
            while d <= last {
                if self.by_day_in(d, first, last) {
                    v.push(d);
                }
                d = d.succ_opt()?;
            }
            return Some(v);
        }
        Some(
            NaiveDate::from_ymd_opt(y, start.month(), start.day())
                .into_iter()
                .collect(),
        )
    }

    /// Whether `d` satisfies `BYDAY` within the scope `first..=last` (a
    /// month or a year): a plain weekday matches every such day, an
    /// ordinal `n` only the n-th (from the end when negative).
    fn by_day_in(&self, d: NaiveDate, first: NaiveDate, last: NaiveDate) -> bool {
        self.by_day.iter().any(|&(ordinal, w)| {
            if d.weekday() != w {
                return false;
            }
            match ordinal {
                None => true,
                Some(n) if n > 0 => (d - first).num_days() / 7 + 1 == i64::from(n),
                Some(n) => -((last - d).num_days() / 7 + 1) == i64::from(n),
            }
        })
    }
}

/// What [`RRule::skip_blocks`] found.
enum Skip {
    /// Nothing to skip: enumerate from period 0.
    None,
    /// Continue at `period`, with `occurrences` counted before it.
    To { period: i64, occurrences: u64 },
    /// No period after the start's holds a date.
    NoneAfterStartPeriod,
}

/// The greatest common divisor of two positive numbers.
fn gcd(mut a: i64, mut b: i64) -> i64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a.max(1)
}

/// A list of integers within `lo..=hi` (also negative when `signed`).
fn numbers(text: &str, lo: i32, hi: i32, signed: bool) -> Result<Vec<i32>, String> {
    text.split(',')
        .map(|item| {
            let n: i32 = item
                .parse()
                .map_err(|_| format!("{item:?} is not a number"))?;
            // unsigned_abs: i32::MIN has no i32 absolute value.
            let a = n.unsigned_abs();
            let in_range = match (u32::try_from(lo), u32::try_from(hi)) {
                (Ok(lo), Ok(hi)) => (lo..=hi).contains(&a),
                _ => false,
            };
            let ok = in_range && (signed || n > 0);
            if ok {
                Ok(n)
            } else {
                Err(format!("{n} is out of range"))
            }
        })
        .collect()
}

/// The day of a month of `len` days named by a `BYMONTHDAY` value.
fn resolve_month_day(md: i32, len: u32) -> Option<u32> {
    let len = i32::try_from(len).ok()?;
    let day = if md > 0 { md } else { len + 1 + md };
    if (1..=len).contains(&day) {
        u32::try_from(day).ok()
    } else {
        None
    }
}
