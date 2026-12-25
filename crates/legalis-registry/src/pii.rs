//! Detection and masking of personal data in statute text and metadata.
//!
//! # What is found
//!
//! | kind | rule |
//! |---|---|
//! | [`Email`](PiiFieldType::Email) | ASCII `local@domain` with an alphabetic or `xn--` top-level domain |
//! | [`PhoneNumber`](PiiFieldType::PhoneNumber) | `+` and 8 to 15 digits (E.164), North American `ddd-ddd-dddd`, Japanese `0…` numbers; ten bare digits only after a word such as "tel" |
//! | [`IpAddress`](PiiFieldType::IpAddress) | IPv4 with octets up to 255 (not after "section", "version" and the like), IPv6 |
//! | [`NationalId`](PiiFieldType::NationalId) | US social security numbers in ranges the SSA issues; the Japanese individual number (My Number) with a correct check digit |
//! | [`DateOfBirth`](PiiFieldType::DateOfBirth) | a date that the text itself calls a date of birth |
//! | `Custom("credit_card")` | 13 to 19 digits with an issuer prefix and a correct Luhn check digit |
//!
//! Full-width digits and punctuation, as used in Japanese text, count as
//! their ASCII forms.
//!
//! # What is not found
//!
//! **Names and postal addresses are never reported.** Telling a person's name
//! from an ordinary word needs a language model or a directory; patterns
//! would either miss most of them or flag every capitalised term. A scan
//! without detections therefore does not show that a text is free of
//! personal data. Other countries' identity numbers and international
//! (non-ASCII) email addresses are not covered either.
//!
//! Confidences are fixed per rule. They order the rules by how specific they
//! are and are not measured probabilities.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::LazyLock;

use legalis_crypto::mac::hmac_sha256;
use legalis_crypto::secret::SecretBytes;
use regex::Regex;

use crate::crypto_contexts::PII_PSEUDONYM;
use crate::error::{ServiceError, ServiceResult};
use crate::{MaskingStrategy, PiiDetection, PiiDetector, PiiFieldType, PiiScanResult};

#[cfg(test)]
mod tests;

/// The [`PiiFieldType::Custom`] name of payment-card numbers.
pub const CREDIT_CARD_FIELD: &str = "credit_card";

/// The shortest key [`PiiDetector::with_pseudonym_key`] takes, in bytes.
pub const MIN_PSEUDONYM_KEY_BYTES: usize = 32;

/// A pattern written in this file. A pattern that did not compile would match
/// nothing; `every_pattern_compiles` keeps that from happening.
type Pattern = LazyLock<Option<Regex>>;

macro_rules! patterns {
    ($($name:ident = $pattern:expr;)*) => {
        $(static $name: Pattern = LazyLock::new(|| Regex::new($pattern).ok());)*
        #[cfg(test)]
        static ALL_PATTERNS: &[(&str, &Pattern)] = &[$((stringify!($name), &$name)),*];
    };
}

patterns! {
    EMAIL = r"[A-Za-z0-9._%+'-]+@(?:[A-Za-z0-9-]+\.)+[A-Za-z0-9-]+";
    INTERNATIONAL = r"\+[1-9](?:[ .-]?\(?[0-9]+\)?)+";
    NANP = r"(?:1[ .-]?)?(?:\([2-9][0-9]{2}\) ?|[2-9][0-9]{2}[ .-])[0-9]{3}[ .-][0-9]{4}";
    JAPAN = r"0[0-9]{1,4}(?:-[0-9]{1,4}-|\([0-9]{1,4}\))[0-9]{3,4}";
    JAPAN_MOBILE = r"0[789]0[0-9]{8}";
    PHONE_WORD = r"(?i)(?:\btel|\btelephone|\bphone|\bmobile|\bfax|\bcall|電話|携帯|ファックス)[^0-9A-Za-z]{0,8}$";
    BARE_TEN = r"[0-9]{10,11}";
    IPV4 = r"[0-9]{1,3}(?:\.[0-9]{1,3}){3}";
    IPV6 = r"[0-9A-Fa-f:]*:[0-9A-Fa-f:]*:[0-9A-Fa-f:.]*";
    NUMBERED_PART = r"(?i)(?:\b(?:section|sections|sec\.?|article|articles|art\.?|clause|paragraph|para\.?|rule|part|chapter|annex|version|ver\.?|release|build)|§|第|条)\s*$";
    SSN = r"[0-9]{3}-[0-9]{2}-[0-9]{4}";
    BARE_NINE = r"[0-9]{9}";
    SSN_WORD = r"(?i)(?:\bssn|social security (?:number|no\.?))[^0-9A-Za-z]{0,8}$";
    MY_NUMBER = r"[0-9]{4}[ -]?[0-9]{4}[ -]?[0-9]{4}";
    MY_NUMBER_WORD = r"(?i)(?:my ?number|individual number|マイナンバー|個人番号)[^0-9A-Za-z]{0,8}$";
    DIGIT_GROUPS = r"[0-9]+(?:[ -][0-9]+)*";
    BIRTH_BEFORE = r"(?ix)
        (?: \bdate\ of\ birth | \bbirth\ ?date | \bdob | \bborn(?:\ on)? | 生年月日 | 誕生日 )
        \s* (?: is | was | は | : | = )? \s*
        (?P<date>
            [0-9]{4}[-/.][0-9]{1,2}[-/.][0-9]{1,2}
          | [0-9]{1,2}[-/.][0-9]{1,2}[-/.][0-9]{4}
          | [0-9]{1,2}\ (?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?,?\ [0-9]{4}
          | (?:jan|feb|mar|apr|may|jun|jul|aug|sep|oct|nov|dec)[a-z]*\.?\ [0-9]{1,2},?\ [0-9]{4}
          | (?:[0-9]{4}|(?:明治|大正|昭和|平成|令和)(?:[0-9]{1,2}|元))年[0-9]{1,2}月[0-9]{1,2}日
        )";
    BIRTH_AFTER = r"(?P<date>(?:[0-9]{4}|(?:明治|大正|昭和|平成|令和)(?:[0-9]{1,2}|元))年[0-9]{1,2}月[0-9]{1,2}日)(?:生まれ|生(?:[\s、。,.)]|$))";
}

/// `content` with full-width ASCII forms (U+FF01 to U+FF5E, U+3000) and the
/// dashes used in numbers replaced by ASCII, and the way back to byte
/// offsets of the original.
struct Folded {
    text: String,
    /// `(offset in text, offset in the original)` where the two shift.
    shifts: Vec<(usize, usize)>,
}

impl Folded {
    fn new(content: &str) -> Self {
        let mut text = String::with_capacity(content.len());
        let mut shifts = vec![(0, 0)];
        for (at, c) in content.char_indices() {
            let folded = match c {
                '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
                '\u{3000}' => ' ',
                '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
                other => other,
            };
            text.push(folded);
            if folded != c {
                shifts.push((text.len(), at + c.len_utf8()));
            }
        }
        Self { text, shifts }
    }

    /// The original offset of a match boundary in `text`.
    fn original(&self, offset: usize) -> usize {
        let index = self.shifts.partition_point(|(t, _)| *t <= offset);
        match index.checked_sub(1).and_then(|i| self.shifts.get(i)) {
            Some((text, original)) => original + (offset - text),
            None => offset,
        }
    }
}

struct Candidate {
    kind: PiiFieldType,
    span: Range<usize>,
    confidence: f64,
}

/// Every detection in `content`: ordered by position, without overlaps (the
/// more confident, then the longer candidate wins).
pub(crate) fn detect(content: &str) -> Vec<PiiDetection> {
    let folded = Folded::new(content);
    let text = folded.text.as_str();
    let mut found = Vec::new();
    emails(text, &mut found);
    addresses_of_hosts(text, &mut found);
    national_ids(text, &mut found);
    cards(text, &mut found);
    births(text, &mut found);
    phones(text, &mut found);

    found.sort_by(|a, b| {
        b.confidence
            .total_cmp(&a.confidence)
            .then(b.span.len().cmp(&a.span.len()))
            .then(a.span.start.cmp(&b.span.start))
    });
    let mut kept: std::collections::BTreeMap<usize, Candidate> = std::collections::BTreeMap::new();
    for candidate in found {
        // Kept spans are disjoint, so only the last one that starts before
        // this one's end can overlap it.
        let overlaps = kept
            .range(..candidate.span.end)
            .next_back()
            .is_some_and(|(_, k)| k.span.end > candidate.span.start);
        if !overlaps {
            kept.insert(candidate.span.start, candidate);
        }
    }
    kept.into_values()
        .filter_map(|c| {
            let start = folded.original(c.span.start);
            let end = folded.original(c.span.end);
            let value = content.get(start..end)?.to_string();
            Some(PiiDetection::new(c.kind, value, start, c.confidence))
        })
        .collect()
}

fn matches<'a>(pattern: &'a Pattern, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
    pattern
        .as_ref()
        .into_iter()
        .flat_map(move |re| re.find_iter(text).map(|m| m.range()))
}

/// Whether the text just before `at` (up to 64 bytes) ends with `pattern`.
fn preceded_by(pattern: &Pattern, text: &str, at: usize) -> bool {
    let mut from = at.saturating_sub(64);
    while !text.is_char_boundary(from) {
        from += 1;
    }
    pattern
        .as_ref()
        .zip(text.get(from..at))
        .is_some_and(|(re, before)| re.is_match(before))
}

/// Whether the match stands alone, rather than being a piece of a longer
/// identifier or number (`AB-123…`, `1.555-…`, `…4567-89`).
fn stands_alone(text: &str, span: &Range<usize>) -> bool {
    fn free(neighbours: &mut dyn Iterator<Item = char>) -> bool {
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let next = neighbours.next();
        match (next, neighbours.next()) {
            (Some(c), _) if word(c) || c == '+' => false,
            (Some('-'), Some(c)) => !word(c),
            (Some('.' | '/' | ':'), Some(c)) => !c.is_ascii_digit(),
            _ => true,
        }
    }
    let (Some(before), Some(after)) = (text.get(..span.start), text.get(span.end..)) else {
        return false;
    };
    free(&mut before.chars().rev()) && free(&mut after.chars())
}

/// Whether a group of digits precedes or follows after one space.
fn continues(text: &str, span: &Range<usize>) -> bool {
    let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
    let before = text.get(..span.start).and_then(|t| t.strip_suffix(' '));
    let after = text.get(span.end..).and_then(|t| t.strip_prefix(' '));
    before.is_some_and(|t| digit(t.chars().next_back()))
        || after.is_some_and(|t| digit(t.chars().next()))
}

fn digits(text: &str) -> Vec<u32> {
    text.chars().filter_map(|c| c.to_digit(10)).collect()
}

fn emails(text: &str, out: &mut Vec<Candidate>) {
    for span in matches(&EMAIL, text) {
        let Some(found) = text.get(span.clone()) else {
            continue;
        };
        let Some((local, domain)) = found.split_once('@') else {
            continue;
        };
        // Quotes, dots and dashes around the address belong to the sentence.
        let trimmed = local.trim_start_matches(['.', '\'', '-']);
        let start = span.start + (local.len() - trimmed.len());
        let last = domain.rsplit('.').next().unwrap_or_default();
        let tld_ok = (last.len() >= 2 && last.bytes().all(|b| b.is_ascii_alphabetic()))
            || last.to_ascii_lowercase().starts_with("xn--");
        let labels_ok = domain
            .split('.')
            .all(|l| (1..=63).contains(&l.len()) && !l.starts_with('-') && !l.ends_with('-'));
        // RFC 5321 section 4.5.3.1 limits; RFC 5322 dot-atom.
        if (1..=64).contains(&trimmed.len())
            && domain.len() <= 255
            && !trimmed.ends_with('.')
            && !trimmed.contains("..")
            && tld_ok
            && labels_ok
        {
            out.push(Candidate {
                kind: PiiFieldType::Email,
                span: start..span.end,
                confidence: 0.95,
            });
        }
    }
}

fn addresses_of_hosts(text: &str, out: &mut Vec<Candidate>) {
    for span in matches(&IPV4, text) {
        let valid = text
            .get(span.clone())
            .is_some_and(|t| t.parse::<Ipv4Addr>().is_ok());
        if valid && stands_alone(text, &span) && !preceded_by(&NUMBERED_PART, text, span.start) {
            out.push(Candidate {
                kind: PiiFieldType::IpAddress,
                span,
                confidence: 0.95,
            });
        }
    }
    for mut span in matches(&IPV6, text) {
        // The pattern takes the full stop or colon that ends a sentence.
        while let Some(t) = text.get(span.clone())
            && (t.ends_with('.') || (t.ends_with(':') && !t.ends_with("::")))
        {
            span.end -= 1;
        }
        let valid = text.get(span.clone()).is_some_and(|t| {
            t.len() >= 4 && t.bytes().any(|b| b.is_ascii_digit()) && t.parse::<Ipv6Addr>().is_ok()
        });
        if valid && stands_alone(text, &span) {
            out.push(Candidate {
                kind: PiiFieldType::IpAddress,
                span,
                confidence: 0.95,
            });
        }
    }
}

/// The SSA has never issued area 000, 666 or 900 to 999, group 00 or
/// serial 0000 (POMS RM 10201.035).
fn is_ssn(d: &[u32]) -> bool {
    let number = |part: &[u32]| part.iter().fold(0, |n, x| n * 10 + x);
    d.len() == 9
        && !matches!(number(&d[..3]), 0 | 666 | 900..)
        && number(&d[3..5]) != 0
        && number(&d[5..]) != 0
}

/// The check digit of the individual number: ordinance of the Ministry of
/// Internal Affairs and Communications No. 85 of 2014, article 5. With `P_n`
/// the n-th digit from the right of the first eleven and `Q_n = n + 1` for
/// n up to 6, `n - 5` above, it is `11 - (sum(P_n * Q_n) mod 11)`, or 0 when
/// the remainder is 0 or 1.
fn is_my_number(d: &[u32]) -> bool {
    let Some((check, body)) = d.split_last() else {
        return false;
    };
    if body.len() != 11 {
        return false;
    }
    let sum: u32 = (1u32..)
        .zip(body.iter().rev())
        .map(|(n, p)| p * if n <= 6 { n + 1 } else { n - 5 })
        .sum();
    let expected = match sum % 11 {
        0 | 1 => 0,
        r => 11 - r,
    };
    *check == expected
}

fn national_ids(text: &str, out: &mut Vec<Candidate>) {
    let mut push = |span: Range<usize>, confidence| {
        out.push(Candidate {
            kind: PiiFieldType::NationalId,
            span,
            confidence,
        });
    };
    for (pattern, bare) in [(&SSN, false), (&BARE_NINE, true)] {
        for span in matches(pattern, text) {
            let named = preceded_by(&SSN_WORD, text, span.start);
            if (named || !bare)
                && stands_alone(text, &span)
                && text.get(span.clone()).is_some_and(|t| is_ssn(&digits(t)))
            {
                push(span, if named { 0.98 } else { 0.85 });
            }
        }
    }
    for span in matches(&MY_NUMBER, text) {
        let Some(found) = text.get(span.clone()) else {
            continue;
        };
        let named = preceded_by(&MY_NUMBER_WORD, text, span.start);
        // One in eleven random numbers has a fitting check digit: without
        // the word, only the printed grouping counts as evidence.
        let grouped = found.len() == 14 && !continues(text, &span);
        if (named || grouped) && stands_alone(text, &span) && is_my_number(&digits(found)) {
            push(span, if named { 0.98 } else { 0.75 });
        }
    }
}

/// ISO/IEC 7812-1 annex B (Luhn).
fn luhn(d: &[u32]) -> bool {
    let sum: u32 = d
        .iter()
        .rev()
        .enumerate()
        .map(|(i, &x)| match (i % 2, x) {
            (0, x) => x,
            (_, x) if x > 4 => 2 * x - 9,
            (_, x) => 2 * x,
        })
        .sum();
    sum.is_multiple_of(10)
}

/// Issuer prefixes and the lengths they are issued in.
fn is_card(d: &[u32]) -> bool {
    if !(13..=19).contains(&d.len()) {
        return false;
    }
    let prefix = d[..4].iter().fold(0, |n, x| n * 10 + x);
    let issued = match prefix {
        4000..=4999 => matches!(d.len(), 13 | 16 | 19),
        5100..=5599 | 2221..=2720 => d.len() == 16,
        3400..=3499 | 3700..=3799 => d.len() == 15,
        3528..=3589 => (16..=19).contains(&d.len()),
        3000..=3059 | 3600..=3699 | 3800..=3999 => (14..=19).contains(&d.len()),
        6011 | 6440..=6599 | 6200..=6299 => (16..=19).contains(&d.len()),
        _ => false,
    };
    issued && luhn(d)
}

fn cards(text: &str, out: &mut Vec<Candidate>) {
    for run in matches(&DIGIT_GROUPS, text) {
        let Some(found) = text.get(run.clone()) else {
            continue;
        };
        // A card is one to five whole groups of the run, so a number that
        // stands before or after it does not hide it.
        let mut groups = Vec::new();
        let mut at = run.start;
        for group in found.split([' ', '-']) {
            groups.push(at..at + group.len());
            at += group.len() + 1;
        }
        for (first, start) in groups.iter().enumerate() {
            for end in groups.iter().skip(first).take(5) {
                let span = start.start..end.end;
                if span.len() > 23 {
                    break;
                }
                if text.get(span.clone()).is_some_and(|t| is_card(&digits(t)))
                    && stands_alone(text, &span)
                {
                    out.push(Candidate {
                        kind: PiiFieldType::Custom(CREDIT_CARD_FIELD.to_string()),
                        span,
                        confidence: 0.9,
                    });
                }
            }
        }
    }
}

/// Whether month and day of a written date are in range. The order of
/// `a/b/yyyy` is not known, so either reading may fit.
fn is_plausible_date(date: &str) -> bool {
    let numbers: Vec<u32> = date
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse().ok())
        .collect();
    let day = |d: u32| (1..=31).contains(&d);
    let month = |m: u32| (1..=12).contains(&m);
    match (numbers.as_slice(), date.contains('元')) {
        ([m, d], true) => month(*m) && day(*d),
        ([d, year], false) | ([year, d], false) if *year > 31 => day(*d),
        ([y, m, d], false) if *y > 31 || date.contains('年') => month(*m) && day(*d),
        ([a, b, _], false) => (month(*a) && day(*b)) || (day(*a) && month(*b)),
        _ => false,
    }
}

fn births(text: &str, out: &mut Vec<Candidate>) {
    for pattern in [&BIRTH_BEFORE, &BIRTH_AFTER] {
        let Some(re) = pattern.as_ref() else { continue };
        for date in re.captures_iter(text).filter_map(|c| c.name("date")) {
            if is_plausible_date(date.as_str()) {
                out.push(Candidate {
                    kind: PiiFieldType::DateOfBirth,
                    span: date.range(),
                    confidence: 0.9,
                });
            }
        }
    }
}

fn phones(text: &str, out: &mut Vec<Candidate>) {
    let mut push = |span: Range<usize>, confidence| {
        out.push(Candidate {
            kind: PiiFieldType::PhoneNumber,
            span,
            confidence,
        });
    };
    let count = |span: &Range<usize>| {
        text.get(span.clone())
            .map_or(0, |t| t.bytes().filter(u8::is_ascii_digit).count())
    };
    for span in matches(&INTERNATIONAL, text) {
        // ITU-T E.164: at most 15 digits including the country code.
        if (8..=15).contains(&count(&span)) && stands_alone(text, &span) {
            push(span, 0.9);
        }
    }
    for span in matches(&NANP, text) {
        if stands_alone(text, &span) {
            push(span, 0.8);
        }
    }
    for span in matches(&JAPAN, text) {
        if matches!(count(&span), 10 | 11) && stands_alone(text, &span) {
            push(span, 0.85);
        }
    }
    for span in matches(&JAPAN_MOBILE, text) {
        if stands_alone(text, &span) {
            push(span, 0.75);
        }
    }
    for span in matches(&BARE_TEN, text) {
        if stands_alone(text, &span) && preceded_by(&PHONE_WORD, text, span.start) {
            push(span, 0.8);
        }
    }
}

fn type_name(field_type: &PiiFieldType) -> &str {
    match field_type {
        PiiFieldType::Name => "name",
        PiiFieldType::Email => "email",
        PiiFieldType::PhoneNumber => "phone_number",
        PiiFieldType::NationalId => "national_id",
        PiiFieldType::Address => "address",
        PiiFieldType::DateOfBirth => "date_of_birth",
        PiiFieldType::IpAddress => "ip_address",
        PiiFieldType::Custom(name) => name,
    }
}

/// The keyed pseudonym of a value: the first 128 bits, in hexadecimal, of
/// HMAC-SHA-256 over `F(context) || F(type) || F(value)` with
/// `F(x) = u64be(len(x)) || x`.
fn pseudonym(key: &SecretBytes, field_type: &PiiFieldType, value: &str) -> ServiceResult<String> {
    let mut message = Vec::new();
    for part in [PII_PSEUDONYM, type_name(field_type), value] {
        message.extend_from_slice(&(part.len() as u64).to_be_bytes());
        message.extend_from_slice(part.as_bytes());
    }
    let tag = hmac_sha256(key.expose(), &message)?;
    Ok(tag.as_bytes()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

impl PiiDetector {
    /// Sets the key of [`MaskingStrategy::Hash`].
    ///
    /// Email addresses, phone and identity numbers come from sets small
    /// enough to enumerate, so an unkeyed hash of one is reversed by hashing
    /// them all. With a key the same value gets the same token (records stay
    /// linkable) and only the key's holder can test a guess. This is
    /// pseudonymisation: the tokens are still personal data for whoever holds
    /// the key (GDPR Art. 4(5)).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a key shorter than
    /// [`MIN_PSEUDONYM_KEY_BYTES`].
    pub fn with_pseudonym_key(mut self, key: SecretBytes) -> ServiceResult<Self> {
        if key.len() < MIN_PSEUDONYM_KEY_BYTES {
            return Err(ServiceError::invalid(format!(
                "a pseudonym key needs at least {MIN_PSEUDONYM_KEY_BYTES} bytes, not {}",
                key.len()
            )));
        }
        self.pseudonym_key = Some(key);
        Ok(self)
    }

    /// Scans text for personal data: email addresses, phone numbers, IP
    /// addresses, US and Japanese national identity numbers, payment cards
    /// and dates the text calls dates of birth.
    ///
    /// Names and postal addresses are **not** detected, so an empty result
    /// does not show that the text holds no personal data. Each detection's
    /// `position` and `length` count bytes of `content`; detections are in
    /// order and do not overlap.
    pub fn scan(&self, statute_id: &str, content: &str) -> PiiScanResult {
        let detections = if self.enabled {
            detect(content)
        } else {
            Vec::new()
        };
        PiiScanResult::new(statute_id.to_string(), detections)
    }

    /// Masks the detections of `scan_result` that reach the minimum
    /// confidence.
    ///
    /// Never leaves such a value readable: when a detection does not fit
    /// `content` at its position (the result of another text), every
    /// occurrence of its value is masked instead. [`MaskingStrategy::Hash`]
    /// without a key gives the type marker (`[EMAIL]`), because no hash can
    /// be made; [`PiiDetector::try_mask`] reports both cases as errors.
    pub fn mask(&self, content: &str, scan_result: &PiiScanResult) -> String {
        let (mut spans, strays) = self.spans(content, scan_result);
        for stray in strays {
            spans.extend(
                content
                    .match_indices(stray.value.as_str())
                    .map(|(at, found)| (at..at + found.len(), &stray.field_type)),
            );
        }
        replace(content, spans, |value, kind| {
            self.masked(value, kind)
                .unwrap_or_else(|_| type_marker(kind))
        })
    }

    /// [`PiiDetector::mask`], refusing what it would have to work around.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for [`MaskingStrategy::Hash`] without
    /// a key ([`PiiDetector::with_pseudonym_key`]);
    /// [`ServiceError::InvalidInput`] when `scan_result` is not of `content`.
    pub fn try_mask(&self, content: &str, scan_result: &PiiScanResult) -> ServiceResult<String> {
        if self.masking_strategy == MaskingStrategy::Hash && self.pseudonym_key.is_none() {
            return Err(no_key());
        }
        let (spans, strays) = self.spans(content, scan_result);
        if let Some(stray) = strays.first() {
            return Err(ServiceError::invalid(format!(
                "the scan result is of another text: no such {} at byte {}",
                type_name(&stray.field_type),
                stray.position
            )));
        }
        let mut failure = None;
        let masked = replace(content, spans, |value, kind| {
            self.masked(value, kind).unwrap_or_else(|err| {
                failure = Some(err);
                String::new()
            })
        });
        failure.map_or(Ok(masked), Err)
    }

    /// The spans to mask, and the detections that do not fit `content`.
    #[allow(clippy::type_complexity)]
    fn spans<'a>(
        &self,
        content: &str,
        scan_result: &'a PiiScanResult,
    ) -> (Vec<(Range<usize>, &'a PiiFieldType)>, Vec<&'a PiiDetection>) {
        let mut spans = Vec::new();
        let mut strays = Vec::new();
        for detection in &scan_result.detections {
            if !detection.is_confident(self.min_confidence) || detection.value.is_empty() {
                continue;
            }
            let end = detection.position.saturating_add(detection.value.len());
            if content.get(detection.position..end) == Some(detection.value.as_str()) {
                spans.push((detection.position..end, &detection.field_type));
            } else {
                strays.push(detection);
            }
        }
        (spans, strays)
    }

    fn masked(&self, value: &str, kind: &PiiFieldType) -> ServiceResult<String> {
        let length = value.chars().count();
        Ok(match self.masking_strategy {
            MaskingStrategy::Asterisks => "*".repeat(length.min(8)),
            MaskingStrategy::Redacted => "[REDACTED]".to_string(),
            MaskingStrategy::TypeMarker => type_marker(kind),
            MaskingStrategy::Hash => {
                let key = self.pseudonym_key.as_ref().ok_or_else(no_key)?;
                format!("[HASH:{}]", pseudonym(key, kind, value)?)
            }
            MaskingStrategy::Partial if length <= 4 => "*".repeat(length),
            MaskingStrategy::Partial => value
                .chars()
                .enumerate()
                .map(|(i, c)| if i == 0 || i + 1 == length { c } else { '*' })
                .collect(),
        })
    }
}

fn no_key() -> ServiceError {
    ServiceError::not_configured("pseudonym key of MaskingStrategy::Hash (with_pseudonym_key)")
}

fn type_marker(kind: &PiiFieldType) -> String {
    match kind {
        PiiFieldType::Custom(name) => format!("[{}]", name.to_uppercase()),
        known => format!("[{known:?}]").to_uppercase(),
    }
}

/// Replaces the spans of `content`; overlapping ones are replaced as one.
fn replace(
    content: &str,
    mut spans: Vec<(Range<usize>, &PiiFieldType)>,
    mut mask: impl FnMut(&str, &PiiFieldType) -> String,
) -> String {
    spans.sort_by_key(|(span, _)| (span.start, std::cmp::Reverse(span.end)));
    let mut merged: Vec<(Range<usize>, &PiiFieldType)> = Vec::with_capacity(spans.len());
    for (span, kind) in spans {
        match merged.last_mut() {
            Some((last, _)) if span.start < last.end => last.end = last.end.max(span.end),
            _ => merged.push((span, kind)),
        }
    }
    let mut out = String::with_capacity(content.len());
    let mut done = 0;
    for (span, kind) in merged {
        // Both ends are character boundaries: they delimit matched text.
        out.push_str(content.get(done..span.start).unwrap_or_default());
        out.push_str(&mask(content.get(span.clone()).unwrap_or_default(), kind));
        done = span.end;
    }
    out.push_str(content.get(done..).unwrap_or_default());
    out
}
