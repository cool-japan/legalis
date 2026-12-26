//! Sentence alignment of the language versions of a text.

use super::gale_church::{Bead, align};
use crate::sentences::split_sentences;
use crate::service_error::{ServiceError, ServiceResult};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Longest text that is aligned, in bytes.
const MAX_TEXT: usize = 4 << 20;

/// How [`align_translations`] works.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AlignmentOptions {
    /// Expected number of characters of a translation for one character of
    /// the reference. 1.0 suits pairs of European languages; a pair such as
    /// English and Japanese needs its own value (below 1 when the translation
    /// is shorter).
    pub length_ratio: f64,
}

impl Default for AlignmentOptions {
    fn default() -> Self {
        Self { length_ratio: 1.0 }
    }
}

impl AlignmentOptions {
    /// Options with another [`AlignmentOptions::length_ratio`].
    #[must_use]
    pub fn with_length_ratio(mut self, ratio: f64) -> Self {
        self.length_ratio = ratio;
        self
    }
}

/// Sentences of the two texts that correspond.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct AlignedPair {
    /// Sentences of the reference text (none, one or two).
    pub reference: Vec<String>,
    /// Sentences of the translation (none, one or two).
    pub translation: Vec<String>,
    /// Probability that a translation differs in length at least as much as
    /// this one from what is expected (1 for the expected length); 0 for a
    /// sentence without a counterpart.
    pub probability: f64,
}

/// The alignment of one translation with the reference.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct TranslationAlignment {
    /// The pairs in the order of the texts.
    pub pairs: Vec<AlignedPair>,
    /// Mean of the pair probabilities, weighted by the characters of each
    /// pair. From lengths only.
    pub confidence: f64,
}

/// Aligns every text with the one in `reference_language` by the method of
/// Gale and Church (1993), which uses the lengths of sentences in characters.
///
/// ```
/// use legalis_diff::cross_jurisdiction::{AlignmentOptions, align_translations};
/// use std::collections::HashMap;
///
/// let texts = HashMap::from([
///     ("en".to_string(), "The law applies. It is in force.".to_string()),
///     ("fr".to_string(), "La loi s'applique. Elle est en vigueur.".to_string()),
/// ]);
/// let aligned = align_translations("en", &texts, &AlignmentOptions::default())?;
/// assert_eq!(aligned["fr"].pairs.len(), 2);
/// # Ok::<(), legalis_diff::service_error::ServiceError>(())
/// ```
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] without a text in the reference language or
/// with an empty one, for a ratio that is not finite and positive, and for
/// texts beyond the limits of size (4 MiB, or 4 million sentence pairs).
pub fn align_translations(
    reference_language: &str,
    translations: &HashMap<String, String>,
    options: &AlignmentOptions,
) -> ServiceResult<BTreeMap<String, TranslationAlignment>> {
    let ratio = options.length_ratio;
    if !(ratio.is_finite() && ratio > 0.0) {
        return Err(ServiceError::invalid("the length ratio must be positive"));
    }
    if translations.values().any(|text| text.len() > MAX_TEXT) {
        return Err(ServiceError::invalid("a text is too long to be aligned"));
    }
    let reference = translations
        .get(reference_language)
        .map(|text| split_sentences(text))
        .filter(|sentences| !sentences.is_empty())
        .ok_or_else(|| {
            ServiceError::invalid(format!("no text in {reference_language:?} to align with"))
        })?;
    let lengths = |sentences: &[&str]| -> Vec<usize> {
        sentences.iter().map(|s| s.chars().count()).collect()
    };
    let reference_lengths = lengths(&reference);
    let mut result = BTreeMap::new();
    for (language, text) in translations {
        if language == reference_language {
            continue;
        }
        let sentences = split_sentences(text);
        let beads = align(&reference_lengths, &lengths(&sentences), ratio)
            .ok_or_else(|| ServiceError::invalid("too many sentences to align"))?;
        result.insert(language.clone(), collect(&beads, &reference, &sentences));
    }
    Ok(result)
}

fn collect(beads: &[Bead], reference: &[&str], translation: &[&str]) -> TranslationAlignment {
    let (mut weighted, mut total) = (0.0, 0usize);
    let pairs = beads
        .iter()
        .map(|bead| {
            let side = |all: &[&str], range: &std::ops::Range<usize>| -> Vec<String> {
                all[range.clone()]
                    .iter()
                    .map(|s| (*s).to_string())
                    .collect()
            };
            let pair = AlignedPair {
                reference: side(reference, &bead.reference),
                translation: side(translation, &bead.translation),
                probability: bead.probability,
            };
            let characters: usize = pair
                .reference
                .iter()
                .chain(&pair.translation)
                .map(|s| s.chars().count())
                .sum();
            weighted += bead.probability * characters as f64;
            total += characters;
            pair
        })
        .collect();
    TranslationAlignment {
        pairs,
        confidence: if total == 0 {
            0.0
        } else {
            weighted / total as f64
        },
    }
}
