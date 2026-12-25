//! The text of a registry entry as the AI features see it.
//!
//! A [`legalis_core::Statute`] has no prose body: its text is its title, its
//! effect (type, description, parameters), its preconditions, its
//! discretion note and its exceptions. Registry entries may carry the
//! enacted wording in their metadata under one of
//! [`SOURCE_TEXT_METADATA_KEYS`]. `statute_units` turns all of this into
//! ordered text units (one per element, the metadata text split into
//! sentences); the summariser ranks them, the tagger, the query expander and
//! the duplicate detector tokenise them.

use legalis_core::text::normalize::NormalizationOptions;
use legalis_core::text::tokenize::{Tokenizer, WordTokenizer};

use crate::StatuteEntry;

/// Metadata keys whose values are read as the statute's own wording, in
/// this order.
pub const SOURCE_TEXT_METADATA_KEYS: &[&str] = &["text", "full_text", "body"];

/// Longest metadata text read per key, in bytes (longer text is cut at a
/// character boundary).
pub(crate) const MAX_SOURCE_TEXT_BYTES: usize = 1 << 20;

/// Which element of the statute a unit comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitKind {
    Title,
    Effect,
    Parameter,
    Precondition,
    Discretion,
    Exception,
    SourceText,
}

/// One text unit of a statute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TextUnit {
    pub(crate) kind: UnitKind,
    pub(crate) text: String,
}

/// The words of `text`: UAX #29 words after compatibility and case folding
/// (legalis-core's [`WordTokenizer`]).
pub(crate) fn words(text: &str) -> Vec<String> {
    WordTokenizer::new(NormalizationOptions::default()).tokenize(text)
}

fn cut(text: &str, limit: usize) -> &str {
    if text.len() <= limit {
        return text;
    }
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Splits prose into sentences at `.`, `!`, `?` followed by whitespace or the
/// end, and at the ideographic full stop `。`.
pub(crate) fn split_sentences(text: &str) -> Vec<String> {
    let mut sentences = Vec::new();
    let mut current = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        current.push(c);
        let ends = match c {
            '。' | '！' | '？' => true,
            '.' | '!' | '?' => chars.peek().is_none_or(|next| next.is_whitespace()),
            _ => false,
        };
        if ends {
            let sentence = current.trim();
            if !sentence.is_empty() {
                sentences.push(sentence.to_string());
            }
            current.clear();
        }
    }
    let rest = current.trim();
    if !rest.is_empty() {
        sentences.push(rest.to_string());
    }
    sentences
}

/// The text units of `entry`, in reading order.
pub(crate) fn statute_units(entry: &StatuteEntry) -> Vec<TextUnit> {
    let statute = &entry.statute;
    let mut units = Vec::new();
    let mut push = |kind, text: String| {
        let text = text.trim().to_string();
        if !text.is_empty() {
            units.push(TextUnit { kind, text });
        }
    };
    push(UnitKind::Title, statute.title.clone());
    push(
        UnitKind::Effect,
        format!(
            "{:?}: {}",
            statute.effect.effect_type, statute.effect.description
        ),
    );
    let mut parameters: Vec<_> = statute.effect.parameters.iter().collect();
    parameters.sort();
    for (key, value) in parameters {
        push(UnitKind::Parameter, format!("{key}: {value}"));
    }
    for condition in &statute.preconditions {
        push(UnitKind::Precondition, format!("Applies if {condition}"));
    }
    if let Some(discretion) = &statute.discretion_logic {
        push(UnitKind::Discretion, discretion.clone());
    }
    for exception in &statute.exceptions {
        push(
            UnitKind::Exception,
            format!(
                "Exception: {} (when {})",
                exception.description, exception.condition
            ),
        );
    }
    for key in SOURCE_TEXT_METADATA_KEYS {
        if let Some(text) = entry.metadata.get(*key) {
            for sentence in split_sentences(cut(text, MAX_SOURCE_TEXT_BYTES)) {
                push(UnitKind::SourceText, sentence);
            }
        }
    }
    units
}

/// The units of `entry` without its title: what the statute says, as
/// opposed to what it is called.
pub(crate) fn body_units(entry: &StatuteEntry) -> Vec<TextUnit> {
    statute_units(entry)
        .into_iter()
        .filter(|unit| unit.kind != UnitKind::Title)
        .collect()
}

/// All text of `entry` as one string (units separated by newlines).
pub(crate) fn full_text(entry: &StatuteEntry) -> String {
    statute_units(entry)
        .into_iter()
        .map(|unit| unit.text)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

    #[test]
    fn units_cover_every_element_in_order() {
        let statute = Statute::new(
            "S",
            "Child Benefit Act",
            Effect::new(EffectType::Grant, "monthly benefit").with_parameter("amount", "200"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::LessThan,
            value: 18,
        })
        .with_discretion("The agency may waive the deadline");
        let mut entry = StatuteEntry::new(statute, "DE");
        entry.metadata.insert(
            "text".into(),
            "Every parent receives the benefit. It is paid monthly!".into(),
        );
        let kinds: Vec<_> = statute_units(&entry).iter().map(|u| u.kind).collect();
        assert_eq!(
            kinds,
            vec![
                UnitKind::Title,
                UnitKind::Effect,
                UnitKind::Parameter,
                UnitKind::Precondition,
                UnitKind::Discretion,
                UnitKind::SourceText,
                UnitKind::SourceText,
            ]
        );
        assert!(body_units(&entry).iter().all(|u| u.kind != UnitKind::Title));
    }

    #[test]
    fn sentences_split_at_terminal_punctuation_only() {
        assert_eq!(
            split_sentences("Sec. 3.5 applies. Then this! 第一条。次"),
            vec!["Sec.", "3.5 applies.", "Then this!", "第一条。", "次"]
        );
        assert!(split_sentences("  ").is_empty());
    }
}
