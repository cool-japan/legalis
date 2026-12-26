//! What natural-language text says, for importers of documents and contract
//! templates: its modality and the conditions it states.
//!
//! Only a few fixed phrases are understood. Everything that looks like a
//! condition and is not one of them is kept as [`Condition::Custom`], which
//! no evaluator takes for fulfilled, and named in the report.

use crate::condition_expr::{self, excerpt};
use crate::{ConversionReport, InteropResult};
use legalis_core::{ComparisonOp, Condition, EffectType, Statute};

/// Reads a formal condition (`age >= 18 AND member`). Text that is not one
/// is kept as [`Condition::Custom`]; `None` only for `true`.
pub(crate) fn expression(text: &str, report: &mut ConversionReport) -> Option<Condition> {
    let text = text.trim();
    if text == PLACEHOLDER {
        return Some(kept(text, report));
    }
    match condition_expr::parse(text) {
        Ok(parsed) => {
            for atom in parsed.not_understood {
                note(&atom, report);
            }
            parsed.condition
        }
        Err(_) => Some(kept(text, report)),
    }
}

/// What legalis-interop 0.1.6 wrote for a condition that it could not express.
const PLACEHOLDER: &str = "custom_condition";

/// How [`requirement`] opens a line that holds a formal condition.
const FORMAL: &str = "Condition: [";

/// The line of a contract text that states `condition`. [`requirements`]
/// reads all but the ages, which [`conditions`] reads.
///
/// # Errors
///
/// As [`condition_expr::write`].
pub(crate) fn requirement(condition: &Condition) -> InteropResult<String> {
    Ok(match condition {
        Condition::Age { operator, value } => {
            let operator = match operator {
                ComparisonOp::GreaterOrEqual => "at least",
                ComparisonOp::LessThan => "less than",
                ComparisonOp::Equal => "exactly",
                ComparisonOp::GreaterThan => "greater than",
                ComparisonOp::LessOrEqual => "at most",
                ComparisonOp::NotEqual => "not equal to",
            };
            format!("The party must be {operator} {value} years of age.")
        }
        other => format!("{FORMAL}{}].", condition_expr::write(other)?.text),
    })
}

/// The conditions on the lines of `text` that [`requirement`] wrote, and the
/// other lines.
pub(crate) fn requirements(text: &str, report: &mut ConversionReport) -> (Vec<Condition>, String) {
    let mut found = Vec::new();
    let mut rest = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let formal = line.trim().strip_prefix(FORMAL);
        match formal.and_then(|l| l.strip_suffix("].")) {
            Some(formal) => found.extend(expression(formal, report)),
            None => rest.push_str(line),
        }
    }
    (found, rest)
}

/// Names the effect of `statute` in `report` when it is none that a sentence
/// about what somebody may, shall or shall not do can state.
pub(crate) fn report_effect(statute: &Statute, report: &mut ConversionReport) {
    let effect = &statute.effect.effect_type;
    if !matches!(
        effect,
        EffectType::Grant | EffectType::Obligation | EffectType::Prohibition
    ) {
        report.add_unsupported(format!(
            "the effect {effect:?} of statute '{}' is a sentence of the text; read back it is a \
             duty or a permission",
            statute.id
        ));
    }
}

/// The effect type that `text` opens with, as `Effect: PROHIBITION - ...`,
/// `Effect: Prohibition` or `PROHIBITION: ...`. The exporters of document
/// formats write it.
pub(crate) fn stated_effect(text: &str) -> Option<EffectType> {
    let text = text.trim_start();
    let labelled = text.strip_prefix("Effect: ");
    let rest = labelled.unwrap_or(text);
    let end = rest.find(|c: char| !(c.is_ascii_alphabetic() || c == '_'));
    let (word, after) = rest.split_at_checked(end.unwrap_or(rest.len()))?;
    let ends = match labelled {
        Some(_) => after.trim().is_empty() || after.starts_with(" - "),
        None => after.starts_with(": "),
    };
    [
        EffectType::Grant,
        EffectType::Revoke,
        EffectType::Obligation,
        EffectType::Prohibition,
        EffectType::MonetaryTransfer,
        EffectType::StatusChange,
        EffectType::Custom,
    ]
    .into_iter()
    .find(|effect| {
        ends && (word == effect.to_string()
            || (labelled.is_some() && word == format!("{effect:?}")))
    })
}

/// The effect of a provision: [`stated_effect`], else its [`modality`].
pub(crate) fn effect(text: &str, what: &str, report: &mut ConversionReport) -> EffectType {
    stated_effect(text).unwrap_or_else(|| modality(text, what, report))
}

/// A stretch of a text between two marks.
pub(crate) struct Tag<'t> {
    /// The text between the marks.
    pub(crate) inside: &'t str,
    /// Where the opening mark starts and the closing one ends.
    pub(crate) range: std::ops::Range<usize>,
}

/// The stretches from `open` to the next `close` that is not inside
/// quotation marks. Marks and quotations do not go beyond their line.
pub(crate) fn tags<'t>(text: &'t str, open: &str, close: &str) -> Vec<Tag<'t>> {
    let mut found = Vec::new();
    let mut line_start = 0;
    for line in text.split_inclusive('\n') {
        let mut at = 0;
        let mut open_ended = [false; 2];
        while let Some(start) = line.get(at..).and_then(|l| l.find(open)).map(|n| at + n) {
            let from = start + open.len();
            let rest = line.get(from..).unwrap_or_default();
            let Some(end) = end_of_tag(rest, close, &mut open_ended) else {
                break;
            };
            let next = from + end + close.len();
            found.push(Tag {
                inside: rest.get(..end).unwrap_or_default(),
                range: line_start + start..line_start + next,
            });
            at = next;
        }
        line_start += line.len();
    }
    found
}

/// Where the first `close` in `text` starts that is not in a quotation. A mark
/// without an end on the line opens none, nor do the later ones like it
/// (`open_ended`).
fn end_of_tag(text: &str, close: &str, open_ended: &mut [bool; 2]) -> Option<usize> {
    let mut at = 0;
    loop {
        let rest = text.get(at..)?;
        let end = rest.find(close)?;
        let head = rest.get(..end)?;
        let quote = head
            .char_indices()
            .find_map(|(n, c)| match (c, *open_ended) {
                ('"', [false, _]) => Some((n, c, 0)),
                ('`', [_, false]) => Some((n, c, 1)),
                _ => None,
            });
        let Some((start, mark, kind)) = quote else {
            return Some(at + end);
        };
        match condition_expr::closing(text, at + start, mark) {
            Some(closed) => at = closed + 1,
            None => {
                if let Some(open) = open_ended.get_mut(kind) {
                    *open = true;
                }
            }
        }
    }
}

fn note(text: &str, report: &mut ConversionReport) {
    report.add_unsupported(format!(
        "condition kept as text, no program can decide it: {}",
        excerpt(text)
    ));
}

fn kept(text: &str, report: &mut ConversionReport) -> Condition {
    note(text, report);
    Condition::custom(text)
}

/// Moves `word` to `words`, in lower case. `May` after a number is the month.
fn end_word(word: &mut String, words: &mut Vec<String>) {
    if word.is_empty() {
        return;
    }
    let after_number = words
        .last()
        .is_some_and(|w| w.chars().all(|c| c.is_ascii_digit()));
    words.push(if word == "May" && after_number {
        "(month)".to_string()
    } else {
        word.to_lowercase()
    });
    word.clear();
}

/// The words of `text` in lower case, with comparison signs and sentence
/// ends as words of their own.
fn words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let next = chars.peek().copied();
        let inside = c.is_alphanumeric()
            || matches!(c, '\'' | '’')
            || (matches!(c, ',' | '.')
                && word.ends_with(|w: char| w.is_ascii_digit())
                && next.is_some_and(|n| n.is_ascii_digit()));
        if inside {
            word.push(c);
            continue;
        }
        end_word(&mut word, &mut words);
        match c {
            '>' | '<' | '=' | '!' if next == Some('=') => {
                chars.next();
                words.push(format!("{c}="));
            }
            '<' if next == Some('>') => {
                chars.next();
                words.push("<>".to_string());
            }
            '>' | '<' | '=' | '≥' | '≤' | '.' | ';' | ',' => words.push(c.to_string()),
            _ => {}
        }
    }
    end_word(&mut word, &mut words);
    words
}

/// The deontic effect that `text` states, as far as its words tell.
///
/// With several modalities the first one counts and the report says so;
/// with none the statute is a grant, as a rule without a duty, and the
/// report says that too. A negation that may or may not belong to the
/// modality is named in the report.
pub(crate) fn modality(text: &str, what: &str, report: &mut ConversionReport) -> EffectType {
    let words = words(text);
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let before = |at: usize, back: usize| at.checked_sub(back).map_or("", word);
    // `in no event`, `under no circumstances`, `at no time`
    let never = |at: usize| {
        matches!(
            (word(at), word(at + 1), word(at + 2)),
            ("in", "no", "event" | "case" | "way")
                | ("under", "no", "circumstance" | "circumstances")
                | ("at", "no", "time")
        )
    };
    let mut found: Vec<EffectType> = Vec::new();
    // `No person shall ...` prohibits.
    let mut nobody = false;
    // A `no` that negates something else, or perhaps the modality.
    let mut unclear = false;
    let mut doubtful = false;
    // `must be at least 18 years of age` is a condition, and a duty only
    // when the text says nothing else.
    let mut qualification = false;
    // `Prohibition of smoking`: a noun, when there is no verb.
    let mut noun = None;
    for at in 0..words.len() {
        let effect = match word(at) {
            "." | ";" => {
                (nobody, unclear) = (false, false);
                continue;
            }
            "nobody" => {
                nobody = true;
                continue;
            }
            "no" | "neither" | "none" => {
                let starts = matches!(
                    before(at, 1),
                    "" | "." | ";" | "," | "then" | "and" | "but" | "or" | "that"
                );
                let measure = matches!(
                    word(at + 1),
                    "later" | "more" | "less" | "fewer" | "earlier" | "longer" | "greater"
                );
                if at.checked_sub(1).is_some_and(never) || (starts && !measure) {
                    nobody = true;
                } else if !measure {
                    unclear = true;
                }
                continue;
            }
            // `No person, except a judge, may` and `No objection having been
            // made, he may` look the same.
            "," => {
                unclear |= nobody;
                continue;
            }
            // A month: `May 2026`.
            "may" if word(at + 1).starts_with(|c: char| c.is_ascii_digit()) => continue,
            "shall" | "must" if is_age_limit(&words, at) => {
                qualification = true;
                continue;
            }
            "shall" | "must" | "may" => {
                let not = matches!(word(at + 1), "not" | "never") || never(at + 1);
                let lifted = word(at + 1 + usize::from(not)) == "be"
                    && matches!(
                        word(at + 2 + usize::from(not)),
                        "required" | "obliged" | "prohibited" | "forbidden"
                    );
                // A negation further on: `shall, however, not`.
                doubtful |= !not
                    && (at + 2..at + 5).any(|n| {
                        matches!(word(n), "not" | "never" | "neither" | "nor") || never(n)
                    });
                doubtful |= not && nobody;
                match (not || nobody, lifted, word(at)) {
                    (true, true, _) => EffectType::Grant,
                    (true, false, _) => EffectType::Prohibition,
                    (false, _, "may") => EffectType::Grant,
                    (false, ..) => EffectType::Obligation,
                }
            }
            "cannot" | "shan't" | "mustn't" => {
                doubtful |= nobody;
                EffectType::Prohibition
            }
            other => {
                let plain = match other {
                    "prohibited" | "forbidden" | "prohibits" | "prohibit" => {
                        EffectType::Prohibition
                    }
                    "required" | "requires" | "require" | "obliged" | "obligation" => {
                        EffectType::Obligation
                    }
                    "permitted" | "permits" | "permit" | "entitled" | "grants" | "grant"
                    | "granted" => EffectType::Grant,
                    _ => {
                        let named = match other {
                            "prohibition" | "prohibitions" => EffectType::Prohibition,
                            "duty" | "duties" | "obligations" => EffectType::Obligation,
                            "permission" | "permissions" => EffectType::Grant,
                            _ => continue,
                        };
                        if !nobody && !matches!(before(at, 1), "no" | "not" | "without") {
                            noun.get_or_insert(named);
                        }
                        continue;
                    }
                };
                let not = |w: &str| matches!(w, "not" | "no" | "never" | "without");
                let negated = nobody
                    || not(before(at, 1))
                    || (before(at, 1) == "be" && not(before(at, 2)))
                    || (before(at, 1) == "longer" && before(at, 2) == "no");
                match (negated, plain) {
                    (true, EffectType::Grant) => EffectType::Prohibition,
                    (true, _) => EffectType::Grant,
                    (false, plain) => plain,
                }
            }
        };
        doubtful |= unclear;
        if !found.contains(&effect) {
            found.push(effect);
        }
    }
    if doubtful {
        report.add_unsupported(format!(
            "{what} has a negation that may change its modality: {}",
            excerpt(text)
        ));
    }
    if found.is_empty() {
        found.extend(noun.or(qualification.then_some(EffectType::Obligation)));
    }
    match found.as_slice() {
        [] => {
            report.add_warning(format!(
                "{what} names no duty, permission or prohibition; imported as a grant"
            ));
            EffectType::Grant
        }
        [only] => only.clone(),
        [first, ..] => {
            report.add_unsupported(format!(
                "{what} has several modalities ({}); only the first is imported",
                found
                    .iter()
                    .map(|e| format!("{e:?}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
            first.clone()
        }
    }
}

/// Whether the `must` or `shall` at `at` goes on `be`, an age limit and the
/// end of the sentence.
fn is_age_limit(words: &[String], at: usize) -> bool {
    let is_end = |w: &String| matches!(w.as_str(), "." | ";");
    let sentence = words.get(at..).unwrap_or_default();
    let end = sentence.iter().position(is_end).unwrap_or(sentence.len());
    // No limit has more words than this one: `must be greater than or equal
    // to 18 years of age`.
    if end > 12 || sentence.get(1).is_none_or(|w| w != "be") {
        return false;
    }
    let limit = sentence.get(2..end).unwrap_or_default();
    comparison(limit).is_some_and(|found| found.start == 0 && found.end == limit.len())
}

const COMPARISONS: [(&[&str], ComparisonOp); 40] = [
    (
        &["greater", "than", "or", "equal", "to"],
        ComparisonOp::GreaterOrEqual,
    ),
    (
        &["less", "than", "or", "equal", "to"],
        ComparisonOp::LessOrEqual,
    ),
    (&["not", "less", "than"], ComparisonOp::GreaterOrEqual),
    (&["no", "less", "than"], ComparisonOp::GreaterOrEqual),
    (&["not", "more", "than"], ComparisonOp::LessOrEqual),
    (&["no", "more", "than"], ComparisonOp::LessOrEqual),
    (&["not", "greater", "than"], ComparisonOp::LessOrEqual),
    (&["no", "greater", "than"], ComparisonOp::LessOrEqual),
    (&["not", "equal", "to"], ComparisonOp::NotEqual),
    (&["greater", "than"], ComparisonOp::GreaterThan),
    (&[">"], ComparisonOp::GreaterThan),
    (&["<"], ComparisonOp::LessThan),
    (&["="], ComparisonOp::Equal),
    (&["=="], ComparisonOp::Equal),
    (&["!="], ComparisonOp::NotEqual),
    (&["<>"], ComparisonOp::NotEqual),
    (&["not", "under"], ComparisonOp::GreaterOrEqual),
    (&["not", "over"], ComparisonOp::LessOrEqual),
    (&["at", "least"], ComparisonOp::GreaterOrEqual),
    (&["minimum", "of"], ComparisonOp::GreaterOrEqual),
    (&["minimum"], ComparisonOp::GreaterOrEqual),
    (&["attained"], ComparisonOp::GreaterOrEqual),
    (&["reached"], ComparisonOp::GreaterOrEqual),
    (&[">="], ComparisonOp::GreaterOrEqual),
    (&["≥"], ComparisonOp::GreaterOrEqual),
    (&["at", "most"], ComparisonOp::LessOrEqual),
    (&["maximum", "of"], ComparisonOp::LessOrEqual),
    (&["maximum"], ComparisonOp::LessOrEqual),
    (&["<="], ComparisonOp::LessOrEqual),
    (&["≤"], ComparisonOp::LessOrEqual),
    (&["more", "than"], ComparisonOp::GreaterThan),
    (&["older", "than"], ComparisonOp::GreaterThan),
    (&["over"], ComparisonOp::GreaterThan),
    (&["above"], ComparisonOp::GreaterThan),
    (&["less", "than"], ComparisonOp::LessThan),
    (&["younger", "than"], ComparisonOp::LessThan),
    (&["under"], ComparisonOp::LessThan),
    (&["below"], ComparisonOp::LessThan),
    (&["exactly"], ComparisonOp::Equal),
    (&["not"], ComparisonOp::NotEqual),
];

/// A comparison found in words `start..end`.
struct Found {
    condition: Condition,
    start: usize,
    end: usize,
}

/// The first comparison of an age or an income in `words`.
fn comparison(words: &[String]) -> Option<Found> {
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let number = |at: usize| word(at).replace(',', "").parse::<u64>().ok();
    // `years`, `years old`, `years of age` after a number.
    let years = |mut at: usize| {
        let mut age = false;
        if matches!(word(at), "year" | "years") {
            at += 1;
            if word(at) == "old" {
                (at, age) = (at + 1, true);
            } else if word(at) == "of" && word(at + 1) == "age" {
                (at, age) = (at + 2, true);
            }
        }
        (at, age)
    };
    for start in 0..words.len() {
        // `18 years or older`
        if let Some(value) = number(start) {
            let (at, _) = years(start + 1);
            let operator = match (word(at), word(at + 1)) {
                ("or", "older" | "over" | "above") => ComparisonOp::GreaterOrEqual,
                ("or", "younger" | "under" | "below") => ComparisonOp::LessOrEqual,
                _ => continue,
            };
            return Some(Found {
                condition: Condition::age(operator, u32::try_from(value).ok()?),
                start,
                end: at + 2,
            });
        }
        let Some((phrase, operator)) = COMPARISONS.iter().find(|(phrase, _)| {
            phrase
                .iter()
                .enumerate()
                .all(|(n, expected)| word(start + n) == *expected)
        }) else {
            continue;
        };
        let mut at = start + phrase.len();
        let mut age = false;
        while matches!(word(at), "the" | "an" | "a" | "age" | "of") {
            age |= word(at) == "age";
            at += 1;
        }
        let Some(value) = number(at) else { continue };
        let (end, years_of_age) = years(at + 1);
        // The subject: `age [is|of|must be] at least 18`.
        let mut first = start;
        let mut income = false;
        while let Some(before) = first.checked_sub(1) {
            match word(before) {
                "is" | "of" | "be" | "must" | "years" => {}
                "age" | "aged" => age = true,
                "income" => income = true,
                _ => break,
            }
            first = before;
            if age || income {
                break;
            }
        }
        let condition = if income {
            Condition::income(*operator, value)
        } else if age || years_of_age {
            Condition::age(*operator, u32::try_from(value).ok()?)
        } else {
            continue;
        };
        return Some(Found {
            condition,
            start: if age || income { first } else { start },
            end,
        });
    }
    None
}

/// Whether `words` has a comparison phrase before a number, whatever is
/// compared.
fn has_threshold(words: &[String]) -> bool {
    let word = |at: usize| words.get(at).map_or("", String::as_str);
    let number = |at: usize| word(at).starts_with(|c: char| c.is_ascii_digit());
    (0..words.len()).any(|start| {
        COMPARISONS.iter().any(|(phrase, _)| {
            let same = phrase
                .iter()
                .enumerate()
                .all(|(n, expected)| word(start + n) == *expected);
            if !same {
                return false;
            }
            let mut at = start + phrase.len();
            while matches!(word(at), "the" | "an" | "a" | "age" | "of") {
                at += 1;
            }
            number(at)
        })
    })
}

/// Words that narrow down who or what is meant.
const QUALIFIERS: [&str; 10] = [
    "who", "whose", "whom", "which", "with", "without", "holding", "having", "being", "resident",
];

/// Words that may stand around a comparison without being a condition.
const HARMLESS: [&str; 27] = [
    "the",
    "a",
    "an",
    "person",
    "persons",
    "applicant",
    "party",
    "buyer",
    "seller",
    "employee",
    "tenant",
    "s",
    "his",
    "her",
    "their",
    "its",
    "is",
    "are",
    "has",
    "who",
    "must",
    "shall",
    "be",
    "anyone",
    "every",
    "any",
    "individual",
];

/// Words that open a condition.
const OPENERS: [&str; 14] = [
    "if", "when", "whenever", "where", "wherever", "unless", "except", "provided", "only", "until",
    "subject", "case", "assuming", "upon",
];

/// The conditions that a text states.
///
/// Read are ages and incomes with a comparison, and lists of them after
/// `if`, `when` or `where`. Any other conditional sentence or part of one
/// becomes a [`Condition::Custom`].
pub(crate) fn conditions(text: &str, report: &mut ConversionReport) -> Vec<Condition> {
    let mut found = Vec::new();
    for sentence in sentences(text) {
        let words = words(sentence);
        // `Additional conditions apply.` is what 0.1.6 wrote for what it
        // could not say, and is no text to pass over in a contract either.
        let applies = |w: &String| matches!(w.as_str(), "apply" | "applies");
        if words.iter().any(applies)
            && words
                .iter()
                .any(|w| matches!(w.as_str(), "condition" | "conditions"))
        {
            found.push(kept(sentence, report));
            continue;
        }
        let opener = words.iter().position(|w| OPENERS.contains(&w.as_str()));
        let Some(opener) = opener else {
            if let Some(one) = comparison(&words) {
                // `not` before it, a second comparison or any other property
                // of the subject changes the sense.
                let rest = words.get(one.end..).unwrap_or_default();
                let before = words.get(..one.start).unwrap_or_default();
                let modal = ["may", "shall", "must", "can", "cannot", "is", "are"];
                let plain = before.iter().all(|w| {
                    HARMLESS.contains(&w.as_str()) || ["admission", "for"].contains(&w.as_str())
                }) && rest.first().is_none_or(|w| modal.contains(&w.as_str()))
                    && comparison(rest).is_none()
                    && !rest
                        .iter()
                        .any(|w| w == "or" || QUALIFIERS.contains(&w.as_str()));
                found.push(if plain {
                    one.condition
                } else {
                    kept(sentence, report)
                });
            } else if has_threshold(&words) {
                // A limit of something that has no condition of its own.
                found.push(kept(sentence, report));
            } else if words.windows(2).any(
                |w| matches!(w, [a, n] if (a == "age" || a == "aged") && n.parse::<u32>().is_ok()),
            ) || words.windows(3).any(
                |w| matches!(w, [a, of, n] if a == "age" && of == "of" && n.parse::<u32>().is_ok()),
            ) {
                // An age without a comparison: a threshold, but which way?
                found.push(kept(sentence, report));
            }
            continue;
        };
        match clause(&words, opener) {
            Some(list) => found.extend(list),
            None => found.push(kept(sentence, report)),
        }
    }
    found
}

/// The comparisons of `if A and B, ...`, when the clause is nothing else
/// and the sentence has no other condition.
fn clause(words: &[String], opener: usize) -> Option<Vec<Condition>> {
    let is = |at: usize, set: &[&str]| words.get(at).is_some_and(|w| set.contains(&w.as_str()));
    if !is(opener, &["if", "when", "where"]) {
        return None;
    }
    let mut at = opener + 1;
    let mut list = Vec::new();
    loop {
        let rest = words.get(at..)?;
        let next = comparison(rest)?;
        // Before the comparison only its subject may stand.
        let subject = rest.get(..next.start)?;
        if !subject.iter().all(|w| HARMLESS.contains(&w.as_str())) {
            return None;
        }
        list.push(next.condition);
        at += next.end;
        if is(at, &["and"]) {
            at += 1;
            continue;
        }
        if at < words.len() && !is(at, &[",", "then"]) {
            return None;
        }
        break;
    }
    // `if A, and B, then`: the clause goes on after the comma.
    if is(at, &[","]) && is(at + 1, &["and", "or", "but", "nor", "who", "which", "that"]) {
        return None;
    }
    let rest = words.get(at..)?;
    let then = rest.iter().position(|w| w == "then");
    let more = then.is_some_and(|then| rest.iter().take(then).any(|w| w != ","))
        || rest
            .iter()
            .any(|w| OPENERS.contains(&w.as_str()) || QUALIFIERS.contains(&w.as_str()))
        || comparison(rest).is_some()
        || has_threshold(rest);
    (!more).then_some(list)
}

/// `text` cut at sentence ends and semicolons, not inside numbers.
fn sentences(text: &str) -> Vec<&str> {
    let mut sentences = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = chars.peek().map(|&(_, n)| n);
        let ends = c == ';' || (c == '.' && next.is_none_or(char::is_whitespace));
        // An empty line separates paragraphs without punctuation.
        if ends || (c == '\n' && next == Some('\n')) {
            sentences.push(text.get(start..at).unwrap_or_default());
            start = at + c.len_utf8();
        }
    }
    sentences.push(text.get(start..).unwrap_or_default());
    sentences.retain(|s| !s.trim().is_empty());
    sentences.iter().map(|s| s.trim()).collect()
}

/// Adds the guards in the bodies of functions to the statutes of these
/// functions, as conditions in the words of the source.
///
/// `function` gives the name of the function that a line declares, `guard`
/// the text of the guard on a line. The importers of contract languages read
/// declarations only, so all other statements are named in the report.
pub(crate) fn add_guards(
    source: &str,
    functions: &[(usize, Option<usize>)],
    guard: impl Fn(&str) -> Option<String>,
    statutes: &mut [Statute],
    report: &mut ConversionReport,
) {
    for (number, line) in source.lines().map(str::trim).enumerate() {
        // `functions` is in the order of the source.
        let before = functions.partition_point(|&(at, _)| at < number);
        if functions.get(before).is_some_and(|&(at, _)| at == number) {
            continue;
        }
        let Some(guard) = guard(line) else {
            continue;
        };
        let statute = before
            .checked_sub(1)
            .and_then(|last| functions.get(last))
            .and_then(|&(_, statute)| statute)
            .and_then(|n| statutes.get_mut(n));
        match statute {
            Some(statute) => {
                let condition = kept(&format!("Requires: {guard}"), report);
                statute.preconditions.push(condition);
            }
            None => report.add_unsupported(format!("guard outside an imported function: {guard}")),
        }
    }
    if !statutes.is_empty() {
        report.add_warning("The statements in the bodies of the functions are not imported");
    }
}

/// The texts between `open` and the next `close`, trimmed.
pub(crate) fn between<'t>(text: &'t str, open: &str, close: &str) -> Vec<&'t str> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once(open) {
        let Some((inside, after)) = after.split_once(close) else {
            break;
        };
        found.push(inside.trim());
        rest = after;
    }
    found
}

/// The text of the first heading (`# Title`).
pub(crate) fn heading(text: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix('#'))
        .map(|title| title.trim_start_matches('#').trim().to_string())
        .filter(|title| !title.is_empty())
}

/// An id made of a title.
pub(crate) fn id_of(title: &str) -> String {
    title
        .to_lowercase()
        .replace(|c: char| !c.is_alphanumeric(), "-")
        .trim_matches('-')
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LegalFormat;
    use proptest::prelude::*;

    fn report() -> ConversionReport {
        ConversionReport::new(LegalFormat::Cicero, LegalFormat::Legalis)
    }

    #[test]
    fn the_modality_is_that_of_the_sentence() {
        for (text, expected) in [
            ("The tenant shall not sublet.", EffectType::Prohibition),
            ("No person may enter.", EffectType::Prohibition),
            ("Smoking is prohibited.", EffectType::Prohibition),
            ("The tenant shall pay.", EffectType::Obligation),
            ("A deposit is required.", EffectType::Obligation),
            ("The tenant may keep a cat.", EffectType::Grant),
            ("No fee is due. The tenant may leave.", EffectType::Grant),
            ("He shall not be required to pay.", EffectType::Grant),
            ("A deposit is not required.", EffectType::Grant),
            ("No person shall be required to pay.", EffectType::Grant),
            ("Smoking is not permitted.", EffectType::Prohibition),
            ("No person is permitted to smoke.", EffectType::Prohibition),
            (
                "The tenant is not entitled to sublet.",
                EffectType::Prohibition,
            ),
            ("Subletting is not prohibited.", EffectType::Grant),
            ("The party must never disclose.", EffectType::Prohibition),
            (
                "The seller shall in no event be liable.",
                EffectType::Prohibition,
            ),
            (
                "In no event shall the seller be liable.",
                EffectType::Prohibition,
            ),
            ("At no time may the tenant smoke.", EffectType::Prohibition),
            (
                "No later than 30 days after receipt, the buyer shall pay.",
                EffectType::Obligation,
            ),
            (
                "From 1 May 2026 rent shall be paid.",
                EffectType::Obligation,
            ),
        ] {
            let mut report = report();
            assert_eq!(modality(text, "x", &mut report), expected, "{text}");
            assert!(report.is_lossless(), "{text}: {report:?}");
        }
        // Read as it seems, but not without a word about the negation.
        for (text, expected) in [
            (
                "If no objection is filed, the tenant must pay.",
                EffectType::Obligation,
            ),
            (
                "A person with no income shall receive aid.",
                EffectType::Obligation,
            ),
            (
                "No person, except a judge, may enter.",
                EffectType::Prohibition,
            ),
            (
                "The tenant shall, however, not sublet.",
                EffectType::Obligation,
            ),
        ] {
            let mut report = report();
            assert_eq!(modality(text, "x", &mut report), expected, "{text}");
            assert!(!report.is_lossless(), "{text}");
        }
        let mut several = report();
        let first = modality("He shall pay and may leave.", "x", &mut several);
        assert_eq!(
            (first, several.is_lossless()),
            (EffectType::Obligation, false)
        );
        let mut none = report();
        assert_eq!(
            modality("Mayor of Shallot", "x", &mut none),
            EffectType::Grant
        );
        assert!(!none.is_lossless());
    }

    #[test]
    fn comparisons_keep_their_direction() {
        use ComparisonOp::*;
        for (text, operator, value) in [
            (
                "The buyer must be at least 18 years of age.",
                GreaterOrEqual,
                18,
            ),
            (
                "Where age at least 18 years, then may vote",
                GreaterOrEqual,
                18,
            ),
            ("if age >= 21", GreaterOrEqual, 21),
            ("Persons under the age of 16 may enter free.", LessThan, 16),
            ("The applicant is under 18 years of age.", LessThan, 18),
            ("age more than 64 years", GreaterThan, 64),
            (
                "Admission for persons 65 years or older.",
                GreaterOrEqual,
                65,
            ),
            ("anyone who has attained the age of 20", GreaterOrEqual, 20),
        ] {
            let mut report = report();
            assert_eq!(
                conditions(text, &mut report),
                [Condition::age(operator, value)],
                "{text}"
            );
            assert!(report.is_lossless(), "{text}");
        }
        let mut report = report();
        assert_eq!(
            conditions(
                "Where age at least 65 years and income less than $50,000, then x",
                &mut report
            ),
            [
                Condition::age(GreaterOrEqual, 65),
                Condition::income(LessThan, 50_000)
            ]
        );
        assert!(conditions("The fee of 5 euros is due within 3 days.", &mut report).is_empty());
        assert!(report.is_lossless());
    }

    #[test]
    fn a_condition_that_is_not_understood_is_kept() {
        for text in [
            "The tenant may leave unless the rent is due",
            "A person of age 18 may vote",
            "If the applicant is a resident and age at least 18, then x",
            "If age at least 18 or a guardian agrees, then x",
            "The buyer must not be at least 18 years of age",
            "Persons at least 18 years of age and under 65 years of age may work",
            "If age at least 18, then x, except on Sundays",
            "If age is at least 18, and the person is a citizen, aid is granted",
            "If age is at least 18, a citizen, then aid is granted",
            "If age is at least 18, a person who holds a licence may drive",
            "A person over 18 years of age and resident in the city may vote",
            "A person at least 18 years old who holds a licence may drive",
            "A person over 18 years of age in the city may vote",
            "A citizen over 18 years of age may vote",
            "No child under 16 may enter",
            "A dog over 40 kilograms must be leashed",
        ] {
            let mut report = report();
            assert_eq!(
                conditions(&format!("{text}."), &mut report),
                [Condition::custom(text)],
                "{text}"
            );
            assert!(!report.is_lossless());
        }
    }

    proptest! {
        #[test]
        fn no_text_makes_it_panic(text in "(if|age|at least|18|not|may|1,0|[.,;>=<年 \n$]|[a-z]{1,4}| ){0,30}") {
            let mut report = report();
            let _ = modality(&text, "x", &mut report);
            let _ = conditions(&text, &mut report);
            let _ = expression(&text, &mut report);
        }
    }
}
