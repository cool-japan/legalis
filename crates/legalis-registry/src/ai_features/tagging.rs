//! Tag suggestion by naive Bayes, learned from the registry's own tagged
//! statutes.
//!
//! Source: C. D. Manning, P. Raghavan and H. Schütze, *Introduction to
//! Information Retrieval*, Cambridge University Press 2008, chapter 13
//! ("Text classification and Naive Bayes"), section 13.2 (the multinomial
//! model, figure 13.2 TRAINMULTINOMIALNB / APPLYMULTINOMIALNB) and section
//! 14.5 (one-of versus any-of classification: an any-of problem is solved
//! with one binary classifier per class).
//!
//! Tags are any-of labels, so every tag `t` has its own two-class model,
//! "tagged t" versus "not tagged t", trained on the same documents:
//!
//! ```text
//! P(c)       = N_c / N
//! P(w | c)   = (T_cw + 1) / (sum_w' T_cw' + |V|)        (add-one smoothing)
//! score(c,d) = ln P(c) + sum_{w in d} ln P(w | c)        (words outside V are skipped)
//! P(t | d)   = 1 / (1 + exp(score(not t, d) - score(t, d)))
//! ```
//!
//! `N` counts the training documents, `N_c` those of class `c`, `T_cw` the
//! occurrences of word `w` in documents of class `c`, `V` is the training
//! vocabulary. A document is the text of a registry entry
//! (`statute_text::full_text`) tokenised by legalis-core's word
//! tokenizer; its labels are the entry's tags. A tag carried by every
//! training document has no negative class and gets probability 1.
//!
//! The reported probabilities are the model's posteriors. Naive Bayes is
//! known to push them towards 0 and 1 (Manning et al., section 13.4): they
//! rank tags well but are not calibrated frequencies.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use super::statute_text::{full_text, words};
use crate::StatuteEntry;

/// Word counts of one class.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct ClassCounts {
    documents: u64,
    tokens: u64,
    words: HashMap<String, u64>,
}

impl ClassCounts {
    fn add(&mut self, document: &[String]) {
        self.documents += 1;
        self.tokens += document.len() as u64;
        for word in document {
            *self.words.entry(word.clone()).or_insert(0) += 1;
        }
    }

    fn log_score(&self, total_documents: u64, vocabulary: usize, document: &[String]) -> f64 {
        if self.documents == 0 {
            return f64::NEG_INFINITY;
        }
        let mut score = (self.documents as f64 / total_documents as f64).ln();
        let denominator = (self.tokens + vocabulary as u64) as f64;
        for word in document {
            let count = self.words.get(word).copied().unwrap_or(0);
            score += ((count + 1) as f64 / denominator).ln();
        }
        score
    }
}

/// The two classes of one tag.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct TagModel {
    tagged: ClassCounts,
    untagged: ClassCounts,
}

/// A trained any-of naive Bayes tag model (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NaiveBayesTagModel {
    documents: u64,
    vocabulary: BTreeSet<String>,
    tags: BTreeMap<String, TagModel>,
}

/// A tag with its posterior probability.
#[derive(Debug, Clone, PartialEq)]
pub struct TagPosterior {
    /// The tag.
    pub tag: String,
    /// `P(tag | document)` under the model.
    pub probability: f64,
    /// Number of training documents that carry the tag.
    pub support: u64,
}

impl NaiveBayesTagModel {
    /// Trains on `(document words, tags)` pairs. Only tags in `restrict_to`
    /// are modelled when it is given.
    #[must_use]
    pub fn train_documents(
        documents: &[(Vec<String>, BTreeSet<String>)],
        restrict_to: Option<&BTreeSet<String>>,
    ) -> Self {
        let mut model = Self::default();
        let all_tags: BTreeSet<String> = documents
            .iter()
            .flat_map(|(_, tags)| tags.iter().cloned())
            .filter(|tag| restrict_to.is_none_or(|allowed| allowed.contains(tag)))
            .collect();
        for tag in &all_tags {
            model.tags.insert(tag.clone(), TagModel::default());
        }
        for (document, tags) in documents {
            model.documents += 1;
            model.vocabulary.extend(document.iter().cloned());
            for (tag, tag_model) in &mut model.tags {
                if tags.contains(tag) {
                    tag_model.tagged.add(document);
                } else {
                    tag_model.untagged.add(document);
                }
            }
        }
        model
    }

    /// Trains on registry entries: the text of each entry, labelled with its
    /// tags. Entries without tags are negative examples for every tag.
    #[must_use]
    pub fn train(entries: &[StatuteEntry], restrict_to: Option<&BTreeSet<String>>) -> Self {
        let documents: Vec<(Vec<String>, BTreeSet<String>)> = entries
            .iter()
            .map(|entry| {
                (
                    words(&full_text(entry)),
                    entry.tags.iter().cloned().collect(),
                )
            })
            .collect();
        Self::train_documents(&documents, restrict_to)
    }

    /// Number of training documents.
    #[must_use]
    pub fn document_count(&self) -> u64 {
        self.documents
    }

    /// The modelled tags.
    pub fn tags(&self) -> impl Iterator<Item = &str> {
        self.tags.keys().map(String::as_str)
    }

    /// Whether the model knows no tag.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// The posterior of every tag for `document`, most probable first (ties
    /// by tag name).
    #[must_use]
    pub fn posteriors(&self, document: &[String]) -> Vec<TagPosterior> {
        let known: Vec<String> = document
            .iter()
            .filter(|w| self.vocabulary.contains(*w))
            .cloned()
            .collect();
        let vocabulary = self.vocabulary.len();
        let mut result: Vec<TagPosterior> = self
            .tags
            .iter()
            .map(|(tag, model)| {
                let positive = model.tagged.log_score(self.documents, vocabulary, &known);
                let negative = model.untagged.log_score(self.documents, vocabulary, &known);
                let probability = if negative == f64::NEG_INFINITY {
                    1.0
                } else if positive == f64::NEG_INFINITY {
                    0.0
                } else {
                    1.0 / (1.0 + (negative - positive).exp())
                };
                TagPosterior {
                    tag: tag.clone(),
                    probability,
                    support: model.tagged.documents,
                }
            })
            .collect();
        result.sort_by(|a, b| {
            b.probability
                .total_cmp(&a.probability)
                .then_with(|| a.tag.cmp(&b.tag))
        });
        result
    }

    /// The posteriors for a registry entry.
    #[must_use]
    pub fn posteriors_for(&self, entry: &StatuteEntry) -> Vec<TagPosterior> {
        self.posteriors(&words(&full_text(entry)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(text: &str, tags: &[&str]) -> (Vec<String>, BTreeSet<String>) {
        (
            text.split_whitespace().map(str::to_string).collect(),
            tags.iter().map(|t| t.to_string()).collect(),
        )
    }

    #[test]
    fn posterior_matches_the_textbook_example() {
        // Manning et al., example 13.1 (table 13.1): class "China" vs. not.
        // Training: d1 "Chinese Beijing Chinese" (c), d2 "Chinese Chinese
        // Shanghai" (c), d3 "Chinese Macao" (c), d4 "Tokyo Japan Chinese"
        // (not c). Test d5 "Chinese Chinese Chinese Tokyo Japan".
        // The book: P(c|d5) ∝ 3/4 · (3/7)^3 · 1/14 · 1/14 ≈ 0.0003,
        // P(not c|d5) ∝ 1/4 · (2/9)^3 · 2/9 · 2/9 ≈ 0.0001.
        let documents = vec![
            doc("Chinese Beijing Chinese", &["china"]),
            doc("Chinese Chinese Shanghai", &["china"]),
            doc("Chinese Macao", &["china"]),
            doc("Tokyo Japan Chinese", &[]),
        ];
        let model = NaiveBayesTagModel::train_documents(&documents, None);
        let test: Vec<String> = "Chinese Chinese Chinese Tokyo Japan"
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let posterior = model.posteriors(&test);
        let positive: f64 = 0.75 * (3f64 / 7.0).powi(3) * (1.0 / 14.0) * (1.0 / 14.0);
        let negative: f64 = 0.25 * (2f64 / 9.0).powi(3) * (2.0 / 9.0) * (2.0 / 9.0);
        assert!((positive - 0.0003).abs() < 0.00005, "book value");
        assert!((negative - 0.0001).abs() < 0.00005, "book value");
        let expected = positive / (positive + negative);
        assert_eq!(posterior.len(), 1);
        assert!(
            (posterior[0].probability - expected).abs() < 1e-12,
            "{posterior:?} vs {expected}"
        );
        assert_eq!(posterior[0].support, 3);
    }

    #[test]
    fn a_tag_on_every_document_is_certain_and_unknown_words_are_skipped() {
        let documents = vec![doc("tax levy", &["fiscal"]), doc("tax duty", &["fiscal"])];
        let model = NaiveBayesTagModel::train_documents(&documents, None);
        let posterior = model.posteriors(&["unseen".to_string()]);
        assert_eq!(posterior[0].probability, 1.0);
        let restricted = NaiveBayesTagModel::train_documents(
            &documents,
            Some(&["other".to_string()].into_iter().collect()),
        );
        assert!(restricted.is_empty());
    }
}
