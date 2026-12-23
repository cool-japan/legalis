//! Rule-based recognisers of the named-entity recogniser.
//!
//! Every rule is a pattern with a validation step behind it; a candidate
//! that fails validation is not an entity (`2021-02-30` is not a date,
//! `平成31年5月1日` does not exist because 令和 began that day). The
//! `confidence` of an entity is the strength of the rule that found it,
//! not a probability: an exact validated format scores higher than a
//! heuristic one. Every entity records the rule in its metadata (`rule`).
//!
//! | Rule | Entity | Notes |
//! |---|---|---|
//! | `date.iso`, `date.month_name`, `date.numeric`, `date.japanese`, `date.japanese_era` | `Date` | metadata `iso` with the Gregorian date |
//! | `money.symbol`, `money.code`, `money.word`, `money.yen` | `Money` | metadata `amount` (decimal) and `currency` (ISO 4217; `currency_assumed` for `$`, `¥`, "dollars") |
//! | `duration.en`, `duration.ja` | `Duration` | metadata `value`, `unit` (minute, hour, day, week, month, year) and `business` |
//! | `court` | `Court` | English and Japanese court names |
//! | `person.title` | `Person` | an honorific or judicial title and the name after it |
//! | `organization.suffix`, `organization.prefix`, `organization.ja` | `Organization` | company suffixes, "Department of ...", Japanese company forms |
//! | `statute.act`, `statute.ja`, `statute.us_code`, `statute.eu` | `Statute` | named acts, 民法第709条, US Code and EU instruments |
//! | `case.name`, `case.reporter` | `Case` | `A v. B` and reporter citations |
//!
//! Japanese eras: 明治 from 1868-10-23 (dates before 1873-01-01 are refused,
//! because Japan then used a lunisolar calendar), 大正 from 1912-07-30,
//! 昭和 from 1926-12-25, 平成 from 1989-01-08, 令和 from 2019-05-01.

use super::citation::{self, CitationKind, pattern};
use super::numerals::{ENGLISH_NUMBER_WORDS, parse_english_number, parse_japanese_number};
use super::{EntityType, NamedEntity};
use crate::money::Decimal;
use chrono::{Datelike, NaiveDate};
use regex::{Captures, Regex};
use std::sync::OnceLock;

/// The groups of rule-based recognisers that can be switched on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuleKind {
    /// Dates (ISO, month names, numeric, Japanese).
    Date,
    /// Monetary amounts.
    Money,
    /// Durations ("thirty (30) days", "3か月").
    Duration,
    /// Court names.
    Court,
    /// Persons introduced by a title.
    Person,
    /// Organisations.
    Organization,
    /// Statute names and citations.
    Statute,
    /// Case names and reporter citations.
    Case,
}

impl RuleKind {
    /// Every rule group.
    pub const ALL: [RuleKind; 8] = [
        RuleKind::Date,
        RuleKind::Money,
        RuleKind::Duration,
        RuleKind::Court,
        RuleKind::Person,
        RuleKind::Organization,
        RuleKind::Statute,
        RuleKind::Case,
    ];
}

fn entity(
    text: &str,
    start: usize,
    end: usize,
    entity_type: EntityType,
    confidence: f64,
    rule: &str,
) -> NamedEntity {
    NamedEntity::new(&text[start..end], entity_type, start, end)
        .with_confidence(confidence)
        .with_metadata("rule", rule)
}

/// Runs the enabled rule groups over `text`.
pub(crate) fn run(text: &str, enabled: &[RuleKind]) -> Vec<NamedEntity> {
    let mut out = Vec::new();
    for kind in RuleKind::ALL {
        if !enabled.contains(&kind) {
            continue;
        }
        match kind {
            RuleKind::Date => dates(text, &mut out),
            RuleKind::Money => money(text, &mut out),
            RuleKind::Duration => durations(text, &mut out),
            RuleKind::Court => courts(text, &mut out),
            RuleKind::Person => persons(text, &mut out),
            RuleKind::Organization => organizations(text, &mut out),
            RuleKind::Statute => statutes(text, &mut out),
            RuleKind::Case => cases(text, &mut out),
        }
    }
    out
}

// ---------------------------------------------------------------- dates

const MONTHS: &str = r"Jan(?:uary)?|Feb(?:ruary)?|Mar(?:ch)?|Apr(?:il)?|May|June?|July?|Aug(?:ust)?|Sep(?:t(?:ember)?)?|Oct(?:ober)?|Nov(?:ember)?|Dec(?:ember)?";
const JP_N: &str = r"[0-9０-９〇一二三四五六七八九十百千]+";

fn month_number(name: &str) -> Option<u32> {
    let key: String = name.chars().take(3).collect::<String>().to_lowercase();
    [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ]
    .iter()
    .position(|m| *m == key)
    .and_then(|i| u32::try_from(i + 1).ok())
}

/// (era name, first day, year offset: era year 1 is Gregorian offset+1)
const ERAS: [(&str, (i32, u32, u32), i32); 5] = [
    ("令和", (2019, 5, 1), 2018),
    ("平成", (1989, 1, 8), 1988),
    ("昭和", (1926, 12, 25), 1925),
    ("大正", (1912, 7, 30), 1911),
    ("明治", (1868, 10, 23), 1867),
];

fn era_start(era: &str) -> Option<NaiveDate> {
    ERAS.iter()
        .find(|(name, _, _)| *name == era)
        .and_then(|(_, (y, m, d), _)| NaiveDate::from_ymd_opt(*y, *m, *d))
}

/// The Gregorian date of a day in a Japanese era, if that day exists in
/// that era.
pub(crate) fn japanese_era_date(era: &str, year: u32, month: u32, day: u32) -> Option<NaiveDate> {
    let (_, _, offset) = ERAS.iter().find(|(name, _, _)| *name == era)?;
    let gregorian = offset.checked_add(i32::try_from(year).ok()?)?;
    let date = NaiveDate::from_ymd_opt(gregorian, month, day)?;
    let start = era_start(era)?;
    if date < start {
        return None;
    }
    // The next era (the one listed before this one) must not have begun.
    let index = ERAS.iter().position(|(name, _, _)| *name == era)?;
    if index > 0 {
        let next = era_start(ERAS[index - 1].0)?;
        if date >= next {
            return None;
        }
    }
    if era == "明治" && date < NaiveDate::from_ymd_opt(1873, 1, 1)? {
        return None;
    }
    Some(date)
}

fn iso_date_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(&CELL, r"\b(\d{4})-(\d{2})-(\d{2})\b")
}
fn month_first_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"\b({MONTHS})\.?\s+(\d{{1,2}})(?:st|nd|rd|th)?,?\s+(\d{{4}})\b"),
    )
}
fn day_first_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"\b(\d{{1,2}})(?:st|nd|rd|th)?\s+(?:of\s+)?({MONTHS})\.?,?\s+(\d{{4}})\b"),
    )
}
fn numeric_date_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(&CELL, r"\b(\d{1,2})/(\d{1,2})/(\d{4})\b")
}
fn japanese_date_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"(令和|平成|昭和|大正|明治|西暦)?(元|{JP_N})年({JP_N})月({JP_N})日"),
    )
}

fn push_date(
    out: &mut Vec<NamedEntity>,
    text: &str,
    start: usize,
    end: usize,
    date: NaiveDate,
    confidence: f64,
    rule: &str,
) {
    out.push(
        entity(text, start, end, EntityType::Date, confidence, rule)
            .with_metadata("iso", date.format("%Y-%m-%d").to_string()),
    );
}

fn dates(text: &str, out: &mut Vec<NamedEntity>) {
    if let Some(re) = iso_date_re() {
        for cap in re.captures_iter(text) {
            if let Some((whole, date)) = ymd(&cap, 1, 2, 3) {
                push_date(out, text, whole.0, whole.1, date, 0.97, "date.iso");
            }
        }
    }
    if let Some(re) = month_first_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(month), Some(day), Some(year)) =
                (cap.get(0), cap.get(1), cap.get(2), cap.get(3))
            else {
                continue;
            };
            if let Some(date) = month_number(month.as_str())
                .zip(day.as_str().parse::<u32>().ok())
                .zip(year.as_str().parse::<i32>().ok())
                .and_then(|((m, d), y)| NaiveDate::from_ymd_opt(y, m, d))
            {
                push_date(
                    out,
                    text,
                    whole.start(),
                    whole.end(),
                    date,
                    0.95,
                    "date.month_name",
                );
            }
        }
    }
    if let Some(re) = day_first_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(day), Some(month), Some(year)) =
                (cap.get(0), cap.get(1), cap.get(2), cap.get(3))
            else {
                continue;
            };
            if let Some(date) = month_number(month.as_str())
                .zip(day.as_str().parse::<u32>().ok())
                .zip(year.as_str().parse::<i32>().ok())
                .and_then(|((m, d), y)| NaiveDate::from_ymd_opt(y, m, d))
            {
                push_date(
                    out,
                    text,
                    whole.start(),
                    whole.end(),
                    date,
                    0.95,
                    "date.month_name",
                );
            }
        }
    }
    if let Some(re) = numeric_date_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(a), Some(b), Some(year)) =
                (cap.get(0), cap.get(1), cap.get(2), cap.get(3))
            else {
                continue;
            };
            let (Ok(a), Ok(b), Ok(y)) = (
                a.as_str().parse::<u32>(),
                b.as_str().parse::<u32>(),
                year.as_str().parse::<i32>(),
            ) else {
                continue;
            };
            // Month first unless that is impossible and day first works.
            let (month, day, ambiguous) = if a > 12 {
                (b, a, false)
            } else {
                (a, b, a != b && b <= 12)
            };
            if let Some(date) = NaiveDate::from_ymd_opt(y, month, day) {
                let confidence = if ambiguous { 0.6 } else { 0.85 };
                let mut e = entity(
                    text,
                    whole.start(),
                    whole.end(),
                    EntityType::Date,
                    confidence,
                    "date.numeric",
                )
                .with_metadata("iso", date.format("%Y-%m-%d").to_string());
                if ambiguous {
                    e = e.with_metadata("ambiguous", "month/day or day/month; read as month/day");
                }
                out.push(e);
            }
        }
    }
    if let Some(re) = japanese_date_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(year), Some(month), Some(day)) =
                (cap.get(0), cap.get(2), cap.get(3), cap.get(4))
            else {
                continue;
            };
            let year_value = if year.as_str() == "元" {
                Some(1)
            } else {
                parse_japanese_number(year.as_str())
            };
            let (Some(year_value), Some(month), Some(day)) = (
                year_value,
                parse_japanese_number(month.as_str()),
                parse_japanese_number(day.as_str()),
            ) else {
                continue;
            };
            let (Ok(year_value), Ok(month), Ok(day)) = (
                u32::try_from(year_value),
                u32::try_from(month),
                u32::try_from(day),
            ) else {
                continue;
            };
            match cap.get(1).map(|m| m.as_str()) {
                Some("西暦") | None => {
                    // A bare "N年M月D日" with a small N is not a Gregorian
                    // year (it is probably an era year whose era name was
                    // cut off): require four digits.
                    if year_value < 1000 {
                        continue;
                    }
                    let Some(date) = i32::try_from(year_value)
                        .ok()
                        .and_then(|y| NaiveDate::from_ymd_opt(y, month, day))
                    else {
                        continue;
                    };
                    push_date(
                        out,
                        text,
                        whole.start(),
                        whole.end(),
                        date,
                        0.9,
                        "date.japanese",
                    );
                }
                Some(era) => {
                    if let Some(date) = japanese_era_date(era, year_value, month, day) {
                        push_date(
                            out,
                            text,
                            whole.start(),
                            whole.end(),
                            date,
                            0.95,
                            "date.japanese_era",
                        );
                    }
                }
            }
        }
    }
}

fn ymd(cap: &Captures<'_>, y: usize, m: usize, d: usize) -> Option<((usize, usize), NaiveDate)> {
    let whole = cap.get(0)?;
    let year = cap.get(y)?.as_str().parse::<i32>().ok()?;
    let month = cap.get(m)?.as_str().parse::<u32>().ok()?;
    let day = cap.get(d)?.as_str().parse::<u32>().ok()?;
    let date = NaiveDate::from_ymd_opt(year, month, day)?;
    (date.year() == year).then_some(((whole.start(), whole.end()), date))
}

// ---------------------------------------------------------------- money

const AMOUNT: &str = r"\d{1,3}(?:,\d{3})+(?:\.\d+)?|\d+(?:\.\d+)?";
const MULTIPLIER: &str = r"\s(?:million|billion|thousand)\b|(?:[kKmM]|bn)\b";
const CODES: &str = "USD|EUR|GBP|JPY|CHF|CAD|AUD|CNY";

fn money_symbol_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(&CELL, &format!(r"([$€£¥])\s?({AMOUNT})({MULTIPLIER})?"))
}
fn money_code_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(&CELL, &format!(r"\b({CODES})\s?({AMOUNT})({MULTIPLIER})?"))
}
fn money_word_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(
            r"\b({AMOUNT})(\s(?:million|billion|thousand))?\s(dollars|euros|pounds|yen|{CODES})\b"
        ),
    )
}
fn money_yen_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"([0-9０-９][0-9,０-９]*|[〇一二三四五六七八九十百千]+)(万|億)?円",
    )
}

fn multiplier(token: &str) -> u64 {
    match token.trim() {
        "thousand" | "k" | "K" => 1_000,
        "million" | "m" | "M" => 1_000_000,
        "billion" | "bn" => 1_000_000_000,
        _ => 1,
    }
}

fn amount_text(amount: &str, mult: u64) -> Option<String> {
    let plain: String = amount.chars().filter(|c| *c != ',').collect();
    let value: Decimal = plain.parse().ok()?;
    let scaled = value
        .checked_mul(Decimal::from_int(i64::try_from(mult).ok()?))
        .ok()?;
    Some(scaled.normalized().to_string())
}

fn money(text: &str, out: &mut Vec<NamedEntity>) {
    if let Some(re) = money_symbol_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(symbol), Some(amount)) = (cap.get(0), cap.get(1), cap.get(2))
            else {
                continue;
            };
            let mult = cap.get(3).map_or(1, |m| multiplier(m.as_str()));
            let Some(value) = amount_text(amount.as_str(), mult) else {
                continue;
            };
            let (currency, assumed) = match symbol.as_str() {
                "$" => ("USD", true),
                "€" => ("EUR", false),
                "£" => ("GBP", false),
                _ => ("JPY", true),
            };
            let mut e = entity(
                text,
                whole.start(),
                whole.end(),
                EntityType::Money,
                0.92,
                "money.symbol",
            )
            .with_metadata("amount", value)
            .with_metadata("currency", currency);
            if assumed {
                e = e.with_metadata("currency_assumed", "true");
            }
            out.push(e);
        }
    }
    if let Some(re) = money_code_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(code), Some(amount)) = (cap.get(0), cap.get(1), cap.get(2))
            else {
                continue;
            };
            let mult = cap.get(3).map_or(1, |m| multiplier(m.as_str()));
            let Some(value) = amount_text(amount.as_str(), mult) else {
                continue;
            };
            out.push(
                entity(
                    text,
                    whole.start(),
                    whole.end(),
                    EntityType::Money,
                    0.95,
                    "money.code",
                )
                .with_metadata("amount", value)
                .with_metadata("currency", code.as_str()),
            );
        }
    }
    if let Some(re) = money_word_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(amount), Some(unit)) = (cap.get(0), cap.get(1), cap.get(3))
            else {
                continue;
            };
            let mult = cap.get(2).map_or(1, |m| multiplier(m.as_str()));
            let Some(value) = amount_text(amount.as_str(), mult) else {
                continue;
            };
            let (currency, assumed) = match unit.as_str() {
                "dollars" => ("USD", true),
                "euros" => ("EUR", false),
                "pounds" => ("GBP", true),
                "yen" => ("JPY", false),
                code => (code, false),
            };
            let mut e = entity(
                text,
                whole.start(),
                whole.end(),
                EntityType::Money,
                0.85,
                "money.word",
            )
            .with_metadata("amount", value)
            .with_metadata("currency", currency);
            if assumed {
                e = e.with_metadata("currency_assumed", "true");
            }
            out.push(e);
        }
    }
    if let Some(re) = money_yen_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(amount)) = (cap.get(0), cap.get(1)) else {
                continue;
            };
            let plain: String = amount.as_str().chars().filter(|c| *c != ',').collect();
            let Some(base) = parse_japanese_number(&plain) else {
                continue;
            };
            let mult: u64 = match cap.get(2).map(|m| m.as_str()) {
                Some("万") => 10_000,
                Some("億") => 100_000_000,
                _ => 1,
            };
            let Some(total) = base.checked_mul(mult) else {
                continue;
            };
            out.push(
                entity(
                    text,
                    whole.start(),
                    whole.end(),
                    EntityType::Money,
                    0.93,
                    "money.yen",
                )
                .with_metadata("amount", total.to_string())
                .with_metadata("currency", "JPY"),
            );
        }
    }
}

// ------------------------------------------------------------ durations

fn duration_en_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(
            r"(?i)\b(\d+|(?:{ENGLISH_NUMBER_WORDS})(?:[\s-]+(?:{ENGLISH_NUMBER_WORDS}|and))*)(?:\s*\((\d+)\))?\s+(business\s+|working\s+|calendar\s+|consecutive\s+)?(minute|hour|day|week|month|year)s?\b"
        ),
    )
}
fn duration_ja_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"({JP_N})(営業日|日間|日以内|日|週間|か月|ヶ月|箇月|カ月|ケ月|年間|時間|分間)"),
    )
}

fn durations(text: &str, out: &mut Vec<NamedEntity>) {
    if let Some(re) = duration_en_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(number), Some(unit)) = (cap.get(0), cap.get(1), cap.get(4))
            else {
                continue;
            };
            let value = number
                .as_str()
                .parse::<u64>()
                .ok()
                .or_else(|| parse_english_number(number.as_str()));
            let Some(value) = value else { continue };
            let business = cap.get(3).is_some_and(|m| {
                matches!(
                    m.as_str().trim().to_lowercase().as_str(),
                    "business" | "working"
                )
            });
            let mut e = entity(
                text,
                whole.start(),
                whole.end(),
                EntityType::Duration,
                0.9,
                "duration.en",
            )
            .with_metadata("value", value.to_string())
            .with_metadata("unit", unit.as_str().to_lowercase())
            .with_metadata("business", business.to_string());
            if let Some(Ok(written)) = cap.get(2).map(|m| m.as_str().parse::<u64>())
                && written != value
            {
                e = e.with_metadata("inconsistent_numeral", written.to_string());
            }
            out.push(e);
        }
    }
    if let Some(re) = duration_ja_re() {
        for cap in re.captures_iter(text) {
            let (Some(whole), Some(number), Some(unit)) = (cap.get(0), cap.get(1), cap.get(2))
            else {
                continue;
            };
            // "令和3年" is an era year, not a duration; "第3日" an ordinal.
            let before = &text[..whole.start()];
            if ERAS.iter().any(|(era, _, _)| before.ends_with(era)) || before.ends_with('第') {
                continue;
            }
            let Some(value) = parse_japanese_number(number.as_str()) else {
                continue;
            };
            let (unit_name, business) = match unit.as_str() {
                "営業日" => ("day", true),
                "日間" | "日以内" | "日" => ("day", false),
                "週間" => ("week", false),
                "年間" => ("year", false),
                "時間" => ("hour", false),
                "分間" => ("minute", false),
                _ => ("month", false),
            };
            out.push(
                entity(
                    text,
                    whole.start(),
                    whole.end(),
                    EntityType::Duration,
                    0.85,
                    "duration.ja",
                )
                .with_metadata("value", value.to_string())
                .with_metadata("unit", unit_name)
                .with_metadata("business", business.to_string()),
            );
        }
    }
}

// --------------------------------------------------------------- courts

fn court_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(?:(?:Supreme|District|Circuit|Appellate|Superior|Bankruptcy|High|Crown|County|Family|Constitutional|Federal)\s+Court(?:\s+of\s+Appeals?(?:\s+for\s+the\s+[A-Z][a-z]+\s+Circuit)?)?|Court\s+of\s+Appeals?(?:\s+for\s+the\s+[A-Z][a-z]+\s+Circuit)?|European\s+Court\s+of\s+(?:Justice|Human\s+Rights)|International\s+Court\s+of\s+Justice)\b",
    )
}
fn court_ja_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"(?:最高|[\p{Han}]{0,3}(?:高等|地方|家庭|簡易))裁判所",
    )
}

fn courts(text: &str, out: &mut Vec<NamedEntity>) {
    for re in [court_re(), court_ja_re()].into_iter().flatten() {
        for m in re.find_iter(text) {
            out.push(entity(
                text,
                m.start(),
                m.end(),
                EntityType::Court,
                0.9,
                "court",
            ));
        }
    }
}

// -------------------------------------------------------------- persons

fn person_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(Mr|Mrs|Ms|Mx|Dr|Prof|Hon|Judge|Justice|Chief Justice|Senator|Sen|Rep|President|Attorney General)\.?\s+((?:[A-Z]\.\s+)?[A-Z][a-z'\-]+(?:\s+(?:[A-Z]\.|[A-Z][a-z'\-]+)){0,2})",
    )
}

fn persons(text: &str, out: &mut Vec<NamedEntity>) {
    let Some(re) = person_re() else { return };
    for cap in re.captures_iter(text) {
        let (Some(whole), Some(title)) = (cap.get(0), cap.get(1)) else {
            continue;
        };
        out.push(
            entity(
                text,
                whole.start(),
                whole.end(),
                EntityType::Person,
                0.85,
                "person.title",
            )
            .with_metadata("title", title.as_str()),
        );
    }
}

// -------------------------------------------------------- organisations

fn org_suffix_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(?:[A-Z][A-Za-z&'\-]*\s+){1,4}(?:(?:Inc|Corp|Ltd|Co|LLC|LLP|plc|PLC|GmbH|AG)\b\.?|(?:Incorporated|Corporation|Limited|Company|Association|Foundation|Bank|University|Agency|Commission)\b)",
    )
}
fn org_prefix_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(?:Department|Ministry|Bureau|Office|Commission|Agency|Council)\s+of\s+(?:the\s+)?[A-Z][a-z]+(?:\s+(?:and\s+)?[A-Z][a-z]+)*",
    )
}
fn org_ja_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"(?:(?:株式会社|有限会社|合同会社|一般社団法人|一般財団法人|公益財団法人|独立行政法人)[\p{Han}\p{Katakana}\p{Hiragana}ー]{1,12}|[\p{Han}\p{Katakana}ー]{1,12}(?:株式会社|有限会社|合同会社))",
    )
}

/// Leading words that begin a sentence and are not part of a name.
const LEADING: &[&str] = &[
    "The", "A", "An", "See", "Also", "In", "On", "At", "By", "For", "Under", "Per", "And", "But",
    "If", "When", "Because", "Since", "After", "Before", "Then", "Cf", "Compare", "Held",
];

fn strip_leading(text: &str, start: usize, end: usize) -> usize {
    let mut s = start;
    loop {
        let rest = &text[s..end];
        let Some((word, _)) = rest.split_once(char::is_whitespace) else {
            return s;
        };
        if LEADING.contains(&word) {
            s += rest.len() - rest[word.len()..].trim_start().len();
        } else {
            return s;
        }
    }
}

fn organizations(text: &str, out: &mut Vec<NamedEntity>) {
    if let Some(re) = org_suffix_re() {
        for m in re.find_iter(text) {
            let start = strip_leading(text, m.start(), m.end());
            // A suffix word alone ("The Bank") is not a named organisation.
            if text[start..m.end()].split_whitespace().count() < 2 {
                continue;
            }
            out.push(entity(
                text,
                start,
                m.end(),
                EntityType::Organization,
                0.8,
                "organization.suffix",
            ));
        }
    }
    if let Some(re) = org_prefix_re() {
        for m in re.find_iter(text) {
            out.push(entity(
                text,
                m.start(),
                m.end(),
                EntityType::Organization,
                0.8,
                "organization.prefix",
            ));
        }
    }
    if let Some(re) = org_ja_re() {
        for m in re.find_iter(text) {
            out.push(entity(
                text,
                m.start(),
                m.end(),
                EntityType::Organization,
                0.85,
                "organization.ja",
            ));
        }
    }
}

// ------------------------------------------------- statutes and cases

fn act_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        r"\b(?:[A-Z][A-Za-z\-]*\s+){1,5}Act(?:\s+of)?(?:\s+\d{4})?\b|\b(?:[A-Z][A-Za-z\-]*\s+){1,3}Code\b",
    )
}
fn law_ja_re() -> Option<&'static Regex> {
    static CELL: OnceLock<Option<Regex>> = OnceLock::new();
    pattern(
        &CELL,
        &format!(r"[\p{{Han}}]{{1,12}}法第{JP_N}条(?:の{JP_N})*(?:第{JP_N}項)?(?:第{JP_N}号)?"),
    )
}

fn statutes(text: &str, out: &mut Vec<NamedEntity>) {
    if let Some(re) = act_re() {
        for m in re.find_iter(text) {
            let start = strip_leading(text, m.start(), m.end());
            // "Act" alone after a stripped word is not a name.
            if text[start..m.end()].split_whitespace().count() < 2 {
                continue;
            }
            out.push(entity(
                text,
                start,
                m.end(),
                EntityType::Statute,
                0.8,
                "statute.act",
            ));
        }
    }
    if let Some(re) = law_ja_re() {
        for m in re.find_iter(text) {
            out.push(entity(
                text,
                m.start(),
                m.end(),
                EntityType::Statute,
                0.9,
                "statute.ja",
            ));
        }
    }
    for c in citation::scan(text) {
        let (rule, confidence) = match c.kind {
            CitationKind::UsCode => ("statute.us_code", 0.95),
            CitationKind::EuInstrument => ("statute.eu", 0.95),
            _ => continue,
        };
        let mut e = entity(text, c.start, c.end, EntityType::Statute, confidence, rule);
        if let Some(code) = &c.code {
            e = e.with_metadata("code", code.clone());
        }
        if let Some(section) = &c.section {
            e = e.with_metadata("section", section.clone());
        }
        out.push(e);
    }
}

fn cases(text: &str, out: &mut Vec<NamedEntity>) {
    for c in citation::scan(text) {
        if c.kind != CitationKind::Case {
            continue;
        }
        let (rule, confidence) = if c.name.is_some() {
            ("case.name", 0.85)
        } else {
            ("case.reporter", 0.9)
        };
        let mut e = entity(text, c.start, c.end, EntityType::Case, confidence, rule);
        if let Some(name) = &c.name {
            e = e.with_metadata("name", name.clone());
        }
        if let Some(reporter) = &c.reporter {
            e = e.with_metadata("reporter", reporter.clone());
        }
        out.push(e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(text: &str, kind: RuleKind) -> Vec<NamedEntity> {
        let mut v = run(text, &[kind]);
        v.sort_by_key(|e| e.start);
        v
    }

    fn meta<'a>(e: &'a NamedEntity, key: &str) -> Option<&'a str> {
        e.metadata.get(key).map(String::as_str)
    }

    #[test]
    fn patterns_compile() {
        assert!(citation::all_patterns_compile());
        let all = [
            iso_date_re(),
            month_first_re(),
            day_first_re(),
            numeric_date_re(),
            japanese_date_re(),
            money_symbol_re(),
            money_code_re(),
            money_word_re(),
            money_yen_re(),
            duration_en_re(),
            duration_ja_re(),
            court_re(),
            court_ja_re(),
            person_re(),
            org_suffix_re(),
            org_prefix_re(),
            org_ja_re(),
            act_re(),
            law_ja_re(),
        ];
        assert!(all.iter().all(Option::is_some));
    }

    #[test]
    fn era_conversion() {
        // Independently from python's datetime: era year + offset.
        let d = |era, y, m, day| japanese_era_date(era, y, m, day).map(|d| d.to_string());
        assert_eq!(d("令和", 3, 4, 1).as_deref(), Some("2021-04-01"));
        assert_eq!(d("令和", 1, 5, 1).as_deref(), Some("2019-05-01"));
        assert_eq!(d("平成", 31, 4, 30).as_deref(), Some("2019-04-30"));
        assert_eq!(d("昭和", 64, 1, 7).as_deref(), Some("1989-01-07"));
        assert_eq!(d("昭和", 20, 8, 15).as_deref(), Some("1945-08-15"));
        assert_eq!(d("明治", 45, 7, 29).as_deref(), Some("1912-07-29"));
        assert_eq!(d("大正", 15, 12, 24).as_deref(), Some("1926-12-24"));
        // Days outside the era, and impossible dates, are refused.
        assert_eq!(d("平成", 31, 5, 1), None);
        assert_eq!(d("昭和", 64, 1, 8), None);
        assert_eq!(d("令和", 1, 4, 30), None);
        assert_eq!(d("令和", 3, 2, 30), None);
        assert_eq!(d("明治", 1, 1, 1), None);
    }

    #[test]
    fn dates_of_all_formats() {
        let text = "Signed 2021-03-04, amended March 5, 2022, effective 6th of April 2023, \
                    filed 13/02/2020 and 7/8/2019; 令和3年4月1日, 平成元年1月8日, 2020年5月5日.";
        let dates = found(text, RuleKind::Date);
        let isos: Vec<(&str, &str)> = dates
            .iter()
            .map(|e| (e.text.as_str(), meta(e, "iso").unwrap_or("")))
            .collect();
        assert_eq!(
            isos,
            vec![
                ("2021-03-04", "2021-03-04"),
                ("March 5, 2022", "2022-03-05"),
                ("6th of April 2023", "2023-04-06"),
                ("13/02/2020", "2020-02-13"),
                ("7/8/2019", "2019-07-08"),
                ("令和3年4月1日", "2021-04-01"),
                ("平成元年1月8日", "1989-01-08"),
                ("2020年5月5日", "2020-05-05"),
            ]
        );
        // Spans are byte offsets of the text.
        for e in &dates {
            assert_eq!(&text[e.start..e.end], e.text);
        }
        // 7/8/2019 is ambiguous and says so; 13/02/2020 is not.
        assert!(meta(&dates[4], "ambiguous").is_some());
        assert!(meta(&dates[3], "ambiguous").is_none());
        assert!(dates[3].confidence > dates[4].confidence);
    }

    #[test]
    fn impossible_dates_are_not_entities() {
        let text =
            "On 2021-02-30, February 31, 2020, 平成31年5月1日 and 昭和64年1月8日, 99/99/2020.";
        assert!(found(text, RuleKind::Date).is_empty());
    }

    #[test]
    fn money_amounts() {
        let text = "pay $1,250,000.50, €3 million, USD 40k, 12 dollars, 5 billion yen, 3万円, 1,200円, 三百万円";
        let m = found(text, RuleKind::Money);
        let got: Vec<(&str, &str, &str)> = m
            .iter()
            .map(|e| {
                (
                    e.text.as_str(),
                    meta(e, "amount").unwrap_or(""),
                    meta(e, "currency").unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("$1,250,000.50", "1250000.5", "USD"),
                ("€3 million", "3000000", "EUR"),
                ("USD 40k", "40000", "USD"),
                ("12 dollars", "12", "USD"),
                ("5 billion yen", "5000000000", "JPY"),
                ("3万円", "30000", "JPY"),
                ("1,200円", "1200", "JPY"),
                ("三百万円", "3000000", "JPY"),
            ]
        );
        assert_eq!(meta(&m[0], "currency_assumed"), Some("true"));
        assert_eq!(meta(&m[1], "currency_assumed"), None);
    }

    #[test]
    fn durations_in_two_languages() {
        let text = "within thirty (30) days, ten business days, twenty-one days, 2 years, one hundred eighty days; \
                    30日以内, 3か月, 令和3年, 二週間";
        let d = found(text, RuleKind::Duration);
        let got: Vec<(&str, &str, &str, &str)> = d
            .iter()
            .map(|e| {
                (
                    e.text.as_str(),
                    meta(e, "value").unwrap_or(""),
                    meta(e, "unit").unwrap_or(""),
                    meta(e, "business").unwrap_or(""),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("thirty (30) days", "30", "day", "false"),
                ("ten business days", "10", "day", "true"),
                ("twenty-one days", "21", "day", "false"),
                ("2 years", "2", "year", "false"),
                ("one hundred eighty days", "180", "day", "false"),
                ("30日以内", "30", "day", "false"),
                ("3か月", "3", "month", "false"),
                ("二週間", "2", "week", "false"),
            ]
        );
    }

    #[test]
    fn mismatched_numerals_are_flagged() {
        let d = found("within thirty (35) days", RuleKind::Duration);
        assert_eq!(d.len(), 1);
        assert_eq!(meta(&d[0], "inconsistent_numeral"), Some("35"));
    }

    #[test]
    fn courts_persons_organizations() {
        let text = "Justice Roberts of the Supreme Court, Judge Ann B. Smith, Dr. J. Doe; \
                    Acme Holdings Inc. sued the Department of Justice; Court of Appeals for the Ninth Circuit; \
                    東京地方裁判所, 株式会社ヤマト";
        let courts: Vec<String> = found(text, RuleKind::Court)
            .into_iter()
            .map(|e| e.text)
            .collect();
        assert_eq!(
            courts,
            vec![
                "Supreme Court",
                "Court of Appeals for the Ninth Circuit",
                "東京地方裁判所"
            ]
        );
        let persons: Vec<String> = found(text, RuleKind::Person)
            .into_iter()
            .map(|e| e.text)
            .collect();
        assert_eq!(
            persons,
            vec!["Justice Roberts", "Judge Ann B. Smith", "Dr. J. Doe"]
        );
        let orgs: Vec<String> = found(text, RuleKind::Organization)
            .into_iter()
            .map(|e| e.text)
            .collect();
        assert_eq!(
            orgs,
            vec![
                "Acme Holdings Inc.",
                "Department of Justice",
                "株式会社ヤマト"
            ]
        );
    }

    #[test]
    fn statutes_and_cases() {
        let text = "Under the Data Protection Act 2025 and 5 U.S.C. § 552, 民法第709条, \
                    Regulation (EU) 2016/679; Brown v. Board of Education, 347 U.S. 483 (1954) and 410 U.S. 113.";
        let statutes: Vec<String> = found(text, RuleKind::Statute)
            .into_iter()
            .map(|e| e.text)
            .collect();
        assert_eq!(
            statutes,
            vec![
                "Data Protection Act 2025",
                "5 U.S.C. § 552",
                "民法第709条",
                "Regulation (EU) 2016/679"
            ]
        );
        let cases = found(text, RuleKind::Case);
        assert_eq!(cases.len(), 2);
        assert_eq!(meta(&cases[0], "name"), Some("Brown v. Board of Education"));
        assert_eq!(meta(&cases[1], "reporter"), Some("410 U.S. 113"));
    }
}
