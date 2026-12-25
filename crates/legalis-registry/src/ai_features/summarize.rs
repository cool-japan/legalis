//! How [`super::SummarizationEngine`] summarises.
//!
//! * Without a language model ([`super::AiProvider::Mock`], the default) the
//!   summary is extractive: the statute's text units
//!   ([`super::statute_text`]) are ranked with TextRank
//!   ([`super::textrank`]) and the best [`sentence_budget`] of them are
//!   returned in reading order. Every sentence of such a summary is text of
//!   the statute.
//! * With a language model the summary is the model's answer to a prompt
//!   that contains the statute's text units and the requested length.
//!
//! In both cases [`super::StatuteSummary::confidence`] is the lexical
//! coverage of the summary ([`coverage`]): the share of the distinct words
//! of the statute's text that occur in the summary. It measures how much of
//! the source the summary reflects; it is not a probability that the
//! summary is correct. `model_used` names the method
//! ([`EXTRACTIVE_METHOD`]) or the model as the provider reported it.

use std::collections::HashSet;

use super::statute_text::{TextUnit, statute_units, words};
use super::textrank::{textrank_scores, top_sentences};
use super::{AiConfig, AiError, AiResult, StatuteSummary, SummaryLength};
use crate::StatuteEntry;
use crate::model_provider::{CompletionModel, CompletionRequest};

/// `model_used` of an extractive summary.
pub const EXTRACTIVE_METHOD: &str = "extractive-textrank/v1";

/// Number of text units an extractive summary of `length` keeps (`None`:
/// all of them).
#[must_use]
pub fn sentence_budget(length: SummaryLength) -> Option<usize> {
    match length {
        SummaryLength::Brief => Some(1),
        SummaryLength::Standard => Some(3),
        SummaryLength::Detailed => Some(6),
        SummaryLength::Comprehensive => None,
    }
}

/// The share of the distinct words of `source` that occur in `summary`, in
/// `[0, 1]` (0 for a source without words).
#[must_use]
pub fn coverage(source: &str, summary: &str) -> f32 {
    let source_words: HashSet<String> = words(source).into_iter().collect();
    if source_words.is_empty() {
        return 0.0;
    }
    let summary_words: HashSet<String> = words(summary).into_iter().collect();
    let covered = source_words.intersection(&summary_words).count();
    (covered as f64 / source_words.len() as f64) as f32
}

fn source_text(units: &[TextUnit]) -> String {
    units
        .iter()
        .map(|u| u.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

fn no_text(entry: &StatuteEntry) -> AiError {
    AiError::InsufficientData(format!(
        "statute {} has no text to summarise",
        entry.statute.id
    ))
}

/// The extractive summary of `entry`.
///
/// # Errors
///
/// [`AiError::InsufficientData`] for a statute without any text.
pub fn extractive_summary(entry: &StatuteEntry, length: SummaryLength) -> AiResult<StatuteSummary> {
    let units = statute_units(entry);
    if units.is_empty() {
        return Err(no_text(entry));
    }
    let tokens: Vec<Vec<String>> = units.iter().map(|u| words(&u.text)).collect();
    let scores = textrank_scores(&tokens);
    let chosen = match sentence_budget(length) {
        Some(count) => top_sentences(&scores, count),
        None => (0..units.len()).collect(),
    };
    let selected: Vec<&str> = chosen.iter().map(|&i| units[i].text.as_str()).collect();
    let summary = match length {
        SummaryLength::Comprehensive | SummaryLength::Detailed => selected.join("\n"),
        _ => selected.join(" "),
    };
    // Key points: the best-ranked units, best first.
    let mut ranked = top_sentences(&scores, 5);
    ranked.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    let confidence = coverage(&source_text(&units), &summary);
    Ok(StatuteSummary::new(&entry.statute.id, summary, length)
        .with_key_points(ranked.into_iter().map(|i| units[i].text.clone()).collect())
        .with_confidence(confidence)
        .with_model(EXTRACTIVE_METHOD))
}

fn length_instruction(length: SummaryLength) -> &'static str {
    match length {
        SummaryLength::Brief => "in one or two sentences",
        SummaryLength::Standard => "in three to five sentences",
        SummaryLength::Detailed => "in one or two paragraphs",
        SummaryLength::Comprehensive => {
            "as a full analysis covering every condition, effect and exception"
        }
    }
}

/// The prompt sent to a language model for `entry`.
#[must_use]
pub fn summary_request(
    entry: &StatuteEntry,
    length: SummaryLength,
    config: &AiConfig,
) -> CompletionRequest {
    let units = statute_units(entry);
    let mut prompt = format!(
        "Summarise the following statute {}. Use only the text given; do not add facts.\n\n",
        length_instruction(length)
    );
    prompt.push_str(&format!("Jurisdiction: {}\n", entry.jurisdiction));
    for unit in &units {
        prompt.push_str("- ");
        prompt.push_str(&unit.text);
        prompt.push('\n');
    }
    let mut request = CompletionRequest::new(prompt)
        .with_system("You summarise statutes for legal professionals, accurately and neutrally.")
        .with_max_tokens(u32::try_from(config.max_tokens).unwrap_or(u32::MAX).max(1));
    if config.temperature.is_finite() {
        request = request.with_temperature(config.temperature);
    }
    request
}

/// The summary `model` writes for `entry`.
///
/// # Errors
///
/// [`AiError::InsufficientData`] for a statute without text; the model's
/// errors converted from [`crate::ServiceError`].
pub fn model_summary(
    entry: &StatuteEntry,
    length: SummaryLength,
    config: &AiConfig,
    model: &dyn CompletionModel,
) -> AiResult<StatuteSummary> {
    let units = statute_units(entry);
    if units.is_empty() {
        return Err(no_text(entry));
    }
    let completion = model.complete(&summary_request(entry, length, config))?;
    let text = completion.text.trim().to_string();
    let confidence = coverage(&source_text(&units), &text);
    Ok(StatuteSummary::new(&entry.statute.id, text, length)
        .with_confidence(confidence)
        .with_model(completion.model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};

    #[test]
    fn coverage_is_the_share_of_source_words() {
        // Source words {a, b, c, d}; summary has a, c (and e, not in source).
        assert!((coverage("a b c d", "a c e") - 0.5).abs() < 1e-6);
        assert_eq!(coverage("", "x"), 0.0);
        assert_eq!(coverage("A b", "a B"), 1.0);
    }

    #[test]
    fn extractive_summary_is_made_of_statute_units() {
        let statute = Statute::new(
            "CB-1",
            "Child Benefit Act",
            Effect::new(EffectType::Grant, "monthly child benefit for parents"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::LessThan,
            value: 18,
        });
        let mut entry = StatuteEntry::new(statute, "DE");
        entry.metadata.insert(
            "text".into(),
            "Parents receive a monthly child benefit. The benefit ends when the child turns \
             eighteen. Appeals go to the social court."
                .into(),
        );
        let units: Vec<String> = statute_units(&entry).into_iter().map(|u| u.text).collect();
        for length in [
            SummaryLength::Brief,
            SummaryLength::Standard,
            SummaryLength::Detailed,
        ] {
            let summary = extractive_summary(&entry, length).expect("summary");
            assert_eq!(summary.model_used, EXTRACTIVE_METHOD);
            let expected = sentence_budget(length)
                .unwrap_or(units.len())
                .min(units.len());
            let chosen: Vec<&String> = units
                .iter()
                .filter(|u| summary.summary.contains(u.as_str()))
                .collect();
            assert!(chosen.len() >= expected, "{length:?}: {}", summary.summary);
        }
        let full = extractive_summary(&entry, SummaryLength::Comprehensive).expect("summary");
        assert_eq!(full.summary, units.join("\n"));
        assert_eq!(full.confidence, 1.0, "the whole text covers itself");
        let brief = extractive_summary(&entry, SummaryLength::Brief).expect("summary");
        assert!(brief.confidence < full.confidence);
        assert!((brief.confidence - coverage(&units.join("\n"), &brief.summary)).abs() < 1e-6);
    }
}
