//! Thesaurus and corpus statistics for query expansion.
//!
//! * [`Thesaurus`]: concepts in the SKOS model (W3C, *SKOS Simple Knowledge
//!   Organization System Reference*, 2009): each concept has preferred and
//!   alternative labels (synonyms of one another, section 5) and semantic
//!   relations to other concepts (`skos:broader`, `skos:narrower`,
//!   `skos:related`, section 8). Load one with
//!   `Thesaurus::from_skos_rdf_xml` (cargo feature `skos`; e.g. EuroVoc's
//!   RDF/XML distribution) or build one with [`Thesaurus::add_concept`].
//! * [`CooccurrenceModel`]: words that occur together in the registry's own
//!   text, scored by positive pointwise mutual information (K. W. Church and
//!   P. Hanks, "Word Association Norms, Mutual Information, and
//!   Lexicography", *Computational Linguistics* 16(1), 1990, equation (1)):
//!
//!   ```text
//!   PMI(x, y) = ln( P(x, y) / (P(x) P(y)) ),   P(x) = f(x)/N,  P(x, y) = f(x, y)/N
//!   ```
//!
//!   where a context is one text unit of one statute
//!   ([`super::statute_text`]), `N` counts contexts, `f(x)` the contexts
//!   that contain `x` and `f(x, y)` those that contain both. Only pairs seen
//!   in at least [`CooccurrenceModel::min_count`] contexts and with
//!   PMI > 0 are kept: Church and Hanks note that the estimate is unstable
//!   for small counts.
//!
//! Co-occurring words are associations, not synonyms: the expander reports
//! them as related concepts.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use legalis_core::text::normalize::matching_key;

use super::statute_text::{statute_units, words};
use crate::StatuteEntry;

/// One SKOS concept.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkosConcept {
    /// The concept's IRI (or any unique name).
    pub uri: String,
    /// `skos:prefLabel` values.
    pub pref_labels: Vec<String>,
    /// `skos:altLabel` values.
    pub alt_labels: Vec<String>,
    /// IRIs of `skos:broader` concepts.
    pub broader: Vec<String>,
    /// IRIs of `skos:narrower` concepts.
    pub narrower: Vec<String>,
    /// IRIs of `skos:related` concepts.
    pub related: Vec<String>,
}

impl SkosConcept {
    /// A concept with a preferred label.
    pub fn new(uri: impl Into<String>, pref_label: impl Into<String>) -> Self {
        Self {
            uri: uri.into(),
            pref_labels: vec![pref_label.into()],
            ..Self::default()
        }
    }

    /// Adds alternative labels.
    #[must_use]
    pub fn with_alt_labels<I, S>(mut self, labels: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.alt_labels.extend(labels.into_iter().map(Into::into));
        self
    }

    /// Adds a `skos:related` concept.
    #[must_use]
    pub fn with_related(mut self, uri: impl Into<String>) -> Self {
        self.related.push(uri.into());
        self
    }

    /// Adds a `skos:broader` concept.
    #[must_use]
    pub fn with_broader(mut self, uri: impl Into<String>) -> Self {
        self.broader.push(uri.into());
        self
    }

    /// Adds a `skos:narrower` concept.
    #[must_use]
    pub fn with_narrower(mut self, uri: impl Into<String>) -> Self {
        self.narrower.push(uri.into());
        self
    }

    fn labels(&self) -> impl Iterator<Item = &String> {
        self.pref_labels.iter().chain(&self.alt_labels)
    }
}

/// A set of SKOS concepts, looked up by label (compared with
/// legalis-core's `matching_key`: compatibility- and case-folded).
#[derive(Debug, Clone, Default)]
pub struct Thesaurus {
    concepts: Vec<SkosConcept>,
    by_uri: HashMap<String, usize>,
    by_label: HashMap<String, Vec<usize>>,
}

impl Thesaurus {
    /// An empty thesaurus.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `concept`; a concept with the same IRI is merged into it.
    pub fn add_concept(&mut self, concept: SkosConcept) {
        let index = match self.by_uri.get(&concept.uri) {
            Some(&index) => {
                let existing = &mut self.concepts[index];
                for (target, source) in [
                    (&mut existing.pref_labels, &concept.pref_labels),
                    (&mut existing.alt_labels, &concept.alt_labels),
                    (&mut existing.broader, &concept.broader),
                    (&mut existing.narrower, &concept.narrower),
                    (&mut existing.related, &concept.related),
                ] {
                    for value in source {
                        if !target.contains(value) {
                            target.push(value.clone());
                        }
                    }
                }
                index
            }
            None => {
                let index = self.concepts.len();
                self.by_uri.insert(concept.uri.clone(), index);
                self.concepts.push(concept);
                index
            }
        };
        let keys: Vec<String> = self.concepts[index]
            .labels()
            .map(|l| matching_key(l))
            .collect();
        for key in keys {
            let slot = self.by_label.entry(key).or_default();
            if !slot.contains(&index) {
                slot.push(index);
            }
        }
    }

    /// Number of concepts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.concepts.len()
    }

    /// Whether the thesaurus is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.concepts.is_empty()
    }

    /// The concepts.
    #[must_use]
    pub fn concepts(&self) -> &[SkosConcept] {
        &self.concepts
    }

    /// The concept with this IRI.
    #[must_use]
    pub fn concept(&self, uri: &str) -> Option<&SkosConcept> {
        self.by_uri.get(uri).map(|&i| &self.concepts[i])
    }

    /// The concepts that have `label` as a preferred or alternative label.
    #[must_use]
    pub fn lookup(&self, label: &str) -> Vec<&SkosConcept> {
        self.by_label
            .get(&matching_key(label))
            .map(|indexes| indexes.iter().map(|&i| &self.concepts[i]).collect())
            .unwrap_or_default()
    }

    /// The other labels of the concepts labelled `label` (its synonyms), in
    /// thesaurus order, without duplicates.
    #[must_use]
    pub fn synonyms(&self, label: &str) -> Vec<String> {
        let key = matching_key(label);
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        for concept in self.lookup(label) {
            for other in concept.labels() {
                let other_key = matching_key(other);
                if other_key != key && seen.insert(other_key) {
                    result.push(other.clone());
                }
            }
        }
        result
    }

    /// The preferred labels of the concepts broader, narrower or related to
    /// the concepts labelled `label`.
    #[must_use]
    pub fn related(&self, label: &str) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut result = Vec::new();
        for concept in self.lookup(label) {
            for uri in concept
                .broader
                .iter()
                .chain(&concept.narrower)
                .chain(&concept.related)
            {
                if let Some(target) = self.concept(uri)
                    && let Some(pref) = target.pref_labels.first()
                    && seen.insert(matching_key(pref))
                {
                    result.push(pref.clone());
                }
            }
        }
        result
    }
}

/// Largest number of distinct words of one context counted for pairs.
pub const MAX_CONTEXT_WORDS: usize = 128;

/// An association of two words in a corpus.
#[derive(Debug, Clone, PartialEq)]
pub struct Association {
    /// The associated word.
    pub word: String,
    /// `PMI(query word, word)`, natural logarithm.
    pub pmi: f64,
    /// Number of contexts that contain both words.
    pub count: u64,
}

/// Word associations of a corpus (see the module documentation).
#[derive(Debug, Clone, Default)]
pub struct CooccurrenceModel {
    contexts: u64,
    word_counts: HashMap<String, u64>,
    pair_counts: HashMap<String, BTreeMap<String, u64>>,
    min_count: u64,
}

impl CooccurrenceModel {
    /// Minimum co-occurrence count of a reported association.
    pub const DEFAULT_MIN_COUNT: u64 = 2;

    /// Counts the contexts of `entries` (one per text unit).
    #[must_use]
    pub fn from_entries(entries: &[StatuteEntry]) -> Self {
        let contexts: Vec<Vec<String>> = entries
            .iter()
            .flat_map(statute_units)
            .map(|unit| words(&unit.text))
            .collect();
        Self::from_contexts(&contexts)
    }

    /// Counts tokenised contexts.
    #[must_use]
    pub fn from_contexts(contexts: &[Vec<String>]) -> Self {
        let mut model = Self {
            min_count: Self::DEFAULT_MIN_COUNT,
            ..Self::default()
        };
        for context in contexts {
            let distinct: BTreeSet<&String> = context.iter().collect();
            if distinct.is_empty() {
                continue;
            }
            model.contexts += 1;
            let distinct: Vec<&String> = distinct.into_iter().take(MAX_CONTEXT_WORDS).collect();
            for word in &distinct {
                *model.word_counts.entry((*word).clone()).or_insert(0) += 1;
            }
            for (i, a) in distinct.iter().enumerate() {
                for b in &distinct[i + 1..] {
                    for (x, y) in [(a, b), (b, a)] {
                        *model
                            .pair_counts
                            .entry((**x).clone())
                            .or_default()
                            .entry((**y).clone())
                            .or_insert(0) += 1;
                    }
                }
            }
        }
        model
    }

    /// Sets the minimum co-occurrence count.
    #[must_use]
    pub fn with_min_count(mut self, min_count: u64) -> Self {
        self.min_count = min_count.max(1);
        self
    }

    /// The minimum co-occurrence count.
    #[must_use]
    pub fn min_count(&self) -> u64 {
        self.min_count
    }

    /// Number of contexts.
    #[must_use]
    pub fn context_count(&self) -> u64 {
        self.contexts
    }

    /// `PMI(x, y)`, or `None` when the pair was never seen.
    #[must_use]
    pub fn pmi(&self, x: &str, y: &str) -> Option<f64> {
        let joint = *self.pair_counts.get(x)?.get(y)?;
        let fx = *self.word_counts.get(x)?;
        let fy = *self.word_counts.get(y)?;
        let n = self.contexts as f64;
        Some(((joint as f64) * n / (fx as f64 * fy as f64)).ln())
    }

    /// The `limit` strongest positive associations of `word` with at least
    /// [`CooccurrenceModel::min_count`] co-occurrences, strongest first
    /// (ties: more co-occurrences, then alphabetical).
    #[must_use]
    pub fn associations(&self, word: &str, limit: usize) -> Vec<Association> {
        let Some(partners) = self.pair_counts.get(word) else {
            return Vec::new();
        };
        let mut result: Vec<Association> = partners
            .iter()
            .filter(|(_, count)| **count >= self.min_count)
            .filter_map(|(other, &count)| {
                let pmi = self.pmi(word, other)?;
                (pmi > 0.0).then(|| Association {
                    word: other.clone(),
                    pmi,
                    count,
                })
            })
            .collect();
        result.sort_by(|a, b| {
            b.pmi
                .total_cmp(&a.pmi)
                .then(b.count.cmp(&a.count))
                .then_with(|| a.word.cmp(&b.word))
        });
        result.truncate(limit);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contexts(texts: &[&str]) -> Vec<Vec<String>> {
        texts
            .iter()
            .map(|t| t.split_whitespace().map(str::to_string).collect())
            .collect()
    }

    #[test]
    fn pmi_follows_church_and_hanks() {
        let model = CooccurrenceModel::from_contexts(&contexts(&[
            "income tax rate",
            "income tax return",
            "tax court",
            "child benefit",
            "child benefit income",
        ]));
        // N = 5; f(income) = 3, f(tax) = 3, f(income, tax) = 2.
        // PMI = ln(2 * 5 / (3 * 3)) = ln(10/9).
        let pmi = model.pmi("income", "tax").expect("seen");
        assert!((pmi - (10f64 / 9.0).ln()).abs() < 1e-12);
        // f(child) = 2, f(benefit) = 2, f(child, benefit) = 2: ln(2*5/4).
        let assoc = model.associations("child", 5);
        assert_eq!(assoc.len(), 1);
        assert_eq!(assoc[0].word, "benefit");
        assert!((assoc[0].pmi - 2.5f64.ln()).abs() < 1e-12);
        // "court" co-occurs with tax once: below the minimum count.
        assert!(model.associations("court", 5).is_empty());
        assert!(model.pmi("court", "child").is_none());
    }

    #[test]
    fn thesaurus_lookup_is_caseless_and_merges_concepts() {
        let mut thesaurus = Thesaurus::new();
        thesaurus.add_concept(
            SkosConcept::new("ex:tax", "Taxation")
                .with_alt_labels(["tax", "levy"])
                .with_related("ex:revenue"),
        );
        thesaurus.add_concept(SkosConcept::new("ex:revenue", "Public revenue"));
        thesaurus.add_concept(SkosConcept::new("ex:tax", "Taxation").with_alt_labels(["duty"]));
        assert_eq!(thesaurus.len(), 2);
        assert_eq!(thesaurus.synonyms("TAX"), vec!["Taxation", "levy", "duty"]);
        assert_eq!(thesaurus.related("levy"), vec!["Public revenue"]);
        assert!(thesaurus.synonyms("unknown").is_empty());
    }
}
