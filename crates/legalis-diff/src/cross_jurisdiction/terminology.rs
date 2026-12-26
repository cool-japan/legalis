//! Terminology of the legal systems, applied to statutes before they are
//! compared.
//!
//! The tables are small lists of English terms with a well established
//! counterpart. They are a normalization for comparison, not a translation:
//! a term that has no entry stays as it is.

use super::{JurisdictionalStatute, NormalizationStrategy};
use legalis_core::Condition;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Common-law term and civil-law term, replaced in either direction.
const COMMON_CIVIL: &[(&str, &str)] = &[
    ("tort", "delict"),
    ("torts", "delicts"),
    ("personal property", "movable property"),
    ("real property", "immovable property"),
    ("mortgage", "hypothec"),
    ("mortgages", "hypothecs"),
    ("life estate", "usufruct"),
    ("joint and several liability", "solidary liability"),
];

/// Common-law terms whose civil-law word has other meanings (`security
/// deposit`, `benefits claimant`, `involuntary servitude`), so that they are
/// not replaced back.
const TO_CIVIL_ONLY: &[(&str, &str)] = &[
    ("easement", "servitude"),
    ("easements", "servitudes"),
    ("bailment", "deposit"),
    ("plaintiff", "claimant"),
    ("plaintiffs", "claimants"),
];

/// Term of either system and the neutral term of international instruments.
const INTERNATIONAL: &[(&str, &str)] = &[
    ("tort", "wrongful act"),
    ("torts", "wrongful acts"),
    ("delict", "wrongful act"),
    ("delicts", "wrongful acts"),
    ("felony", "serious crime"),
    ("felonies", "serious crimes"),
    ("misdemeanor", "minor offence"),
    ("misdemeanors", "minor offences"),
    ("plaintiff", "claimant"),
    ("plaintiffs", "claimants"),
    ("statute of limitations", "limitation period"),
    ("real property", "immovable property"),
    ("personal property", "movable property"),
    ("solidary liability", "joint and several liability"),
];

/// One term that was replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TermMapping {
    /// The term as the table has it.
    pub from: String,
    /// What replaced it.
    pub to: String,
    /// Where: `title`, `effect`, `discretion logic`, `exception <id>`,
    /// `condition`.
    pub field: String,
    /// How often in that place.
    pub count: usize,
}

/// What [`super::normalize_with_report`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct NormalizationReport {
    /// The replacements, sorted by field and term.
    pub mappings: Vec<TermMapping>,
    /// Set to the language of the statute when the tables do not cover it;
    /// nothing was changed then.
    pub unsupported_language: Option<String>,
    /// Conditions left as they are because they are nested deeper than
    /// [`legalis_core::MAX_CONDITION_DEPTH`].
    pub skipped_conditions: usize,
}

type Counts = BTreeMap<(String, &'static str, &'static str), usize>;

struct Table {
    /// Longest term first.
    entries: Vec<(&'static str, &'static str)>,
}

impl Table {
    fn new(strategy: NormalizationStrategy) -> Option<Self> {
        let mut entries: Vec<(&str, &str)> = match strategy {
            NormalizationStrategy::None => return None,
            NormalizationStrategy::CivilLaw => [COMMON_CIVIL, TO_CIVIL_ONLY].concat(),
            NormalizationStrategy::CommonLaw => COMMON_CIVIL.iter().map(|&(a, b)| (b, a)).collect(),
            NormalizationStrategy::International => INTERNATIONAL.to_vec(),
        };
        entries.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        Some(Self { entries })
    }

    /// Replaces whole words in one pass; `_` and `-` separate words. The
    /// capitals of the first letter (or of the whole term) are kept.
    fn apply(&self, text: &str, field: &str, counts: &mut Counts) -> String {
        let is_word = |c: char| c.is_alphanumeric();
        let mut out = String::with_capacity(text.len());
        let mut at = 0;
        let mut after_word = false;
        'text: while at < text.len() {
            let rest = &text[at..];
            if !after_word {
                for &(from, to) in &self.entries {
                    // The terms are ASCII, so a byte comparison is enough.
                    let Some(head) = rest.get(..from.len()) else {
                        continue;
                    };
                    if head.eq_ignore_ascii_case(from) && !rest[from.len()..].starts_with(is_word) {
                        out.push_str(&recase(head, to));
                        *counts.entry((field.to_string(), from, to)).or_default() += 1;
                        at += from.len();
                        after_word = true;
                        continue 'text;
                    }
                }
            }
            let Some(c) = rest.chars().next() else { break };
            out.push(c);
            after_word = is_word(c);
            at += c.len_utf8();
        }
        out
    }

    /// Attribute names are renamed; values, patterns, formulas, identifiers
    /// of regions and entities stay.
    fn apply_condition(&self, condition: &mut Condition, counts: &mut Counts) {
        match condition {
            Condition::HasAttribute { key } | Condition::AttributeEquals { key, .. } => {
                *key = self.apply(key, "condition", counts);
            }
            Condition::SetMembership { attribute, .. }
            | Condition::Pattern { attribute, .. }
            | Condition::Fuzzy { attribute, .. } => {
                *attribute = self.apply(attribute, "condition", counts);
            }
            Condition::And(a, b) | Condition::Or(a, b) => {
                self.apply_condition(a, counts);
                self.apply_condition(b, counts);
            }
            Condition::Not(inner) => self.apply_condition(inner, counts),
            Condition::Composite { conditions, .. } => {
                for (_, inner) in conditions {
                    self.apply_condition(inner, counts);
                }
            }
            Condition::Probabilistic { condition, .. } => self.apply_condition(condition, counts),
            Condition::Threshold { attributes, .. } => {
                for (name, _) in attributes {
                    *name = self.apply(name, "condition", counts);
                }
            }
            Condition::Custom { description } => {
                *description = self.apply(description, "condition", counts);
            }
            _ => {}
        }
    }
}

fn recase(found: &str, replacement: &str) -> String {
    let letters = || found.chars().filter(|c| c.is_alphabetic());
    if letters().count() > 1 && letters().all(char::is_uppercase) {
        return replacement.to_uppercase();
    }
    let mut chars = replacement.chars();
    match (letters().next(), chars.next()) {
        (Some(first), Some(head)) if first.is_uppercase() => {
            head.to_uppercase().chain(chars).collect()
        }
        _ => replacement.to_string(),
    }
}

pub(super) fn normalize(
    statute: &JurisdictionalStatute,
    strategy: NormalizationStrategy,
) -> (JurisdictionalStatute, NormalizationReport) {
    let mut result = statute.clone();
    let mut report = NormalizationReport::default();
    let Some(table) = Table::new(strategy) else {
        return (result, report);
    };
    let language = statute.language.to_ascii_lowercase();
    if !(language == "en" || language.starts_with("en-")) {
        report.unsupported_language = Some(statute.language.clone());
        return (result, report);
    }
    let mut counts = Counts::new();
    let target = &mut result.statute;
    target.title = table.apply(&target.title, "title", &mut counts);
    target.effect.description = table.apply(&target.effect.description, "effect", &mut counts);
    if let Some(logic) = &mut target.discretion_logic {
        *logic = table.apply(logic, "discretion logic", &mut counts);
    }
    for exception in &mut target.exceptions {
        let field = format!("exception {}", exception.id);
        exception.description = table.apply(&exception.description, &field, &mut counts);
    }
    let conditions = target
        .exceptions
        .iter_mut()
        .map(|exception| &mut exception.condition)
        .chain(target.preconditions.iter_mut());
    for condition in conditions {
        if condition.exceeds_nesting(legalis_core::MAX_CONDITION_DEPTH) {
            report.skipped_conditions += 1;
        } else {
            table.apply_condition(condition, &mut counts);
        }
    }
    report.mappings = counts
        .into_iter()
        .map(|((field, from, to), count)| TermMapping {
            from: from.to_string(),
            to: to.to_string(),
            field,
            count,
        })
        .collect();
    (result, report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_words_only_and_case_is_kept() {
        let table = Table::new(NormalizationStrategy::CivilLaw).expect("table");
        let mut counts = Counts::new();
        let text = "Tort and TORTS; a tortious act, retort, tort_claim, Personal Property";
        assert_eq!(
            table.apply(text, "title", &mut counts),
            "Delict and DELICTS; a tortious act, retort, delict_claim, Movable property"
        );
        let back = Table::new(NormalizationStrategy::CommonLaw).expect("table");
        assert_eq!(back.apply("a delict", "title", &mut counts), "a tort");
        assert!(Table::new(NormalizationStrategy::None).is_none());
    }
}
