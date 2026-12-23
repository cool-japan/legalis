//! Similarity of statutes for harmonisation.
//!
//! The similarity of two statutes is a weighted sum in `[0, 1]`:
//!
//! | Part | Weight | Definition |
//! |---|---|---|
//! | text | 0.5 | TF-IDF cosine similarity of `title + effect description`, with the inverse document frequencies of the whole harmonizer corpus (`ln((1+N)/(1+df)) + 1`, [`crate::text::ranking::TfIdfIndex`]); words for scripts with spaces, character bigrams for Japanese and Chinese |
//! | conditions | 0.3 | soft Jaccard similarity of the leaf conditions of the preconditions (see below); 1.0 when both have none |
//! | effect type | 0.2 | 1 when the effect types are equal, else 0 |
//!
//! The conditions are flattened to their leaves through `And`, `Or`, `Not`,
//! `Composite` and `Probabilistic`. The similarity of two leaves is 1 when
//! they are equal, half their numeric closeness `1 - |x - y| / max(x, y)`
//! when they have the same kind, operator and (where there is one) unit or
//! context but different numbers (age, income, residency months, durations,
//! percentages), and 0 otherwise. With `s(a, b)` that leaf similarity the
//! overlap of the two sets `A` and `B` is
//! `m = (Σ_a max_b s(a, b) + Σ_b max_a s(a, b)) / 2` and the similarity
//! `m / (|A| + |B| - m)`, which is the Jaccard index when every leaf
//! similarity is 0 or 1.

use super::Statute;
use crate::Condition;
use crate::text::ranking::TfIdfIndex;
use crate::text::tokenize::{CharNgramTokenizer, Tokenizer, WordTokenizer};

/// Weight of the text similarity.
pub(crate) const TEXT_WEIGHT: f64 = 0.5;
/// Weight of the condition similarity.
pub(crate) const CONDITION_WEIGHT: f64 = 0.3;
/// Weight of the effect-type equality.
pub(crate) const EFFECT_WEIGHT: f64 = 0.2;

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3040}'..='\u{30ff}' | '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}')
}

fn tokens(text: &str) -> Vec<String> {
    if text.chars().any(is_cjk) {
        CharNgramTokenizer::bigrams().tokenize(text)
    } else {
        WordTokenizer::default().tokenize(text)
    }
}

/// The text of a statute that is compared.
pub(crate) fn statute_text(statute: &Statute) -> String {
    format!("{} {}", statute.title, statute.effect.description)
}

/// The leaves of a condition tree.
pub(crate) fn leaves<'a>(condition: &'a Condition, out: &mut Vec<&'a Condition>) {
    match condition {
        Condition::And(a, b) | Condition::Or(a, b) => {
            leaves(a, out);
            leaves(b, out);
        }
        Condition::Not(inner) => leaves(inner, out),
        Condition::Probabilistic { condition, .. } => leaves(condition, out),
        Condition::Composite { conditions, .. } => {
            for (_, c) in conditions {
                leaves(c, out);
            }
        }
        other => out.push(other),
    }
}

fn closeness(x: f64, y: f64) -> f64 {
    let max = x.max(y);
    if max <= 0.0 {
        1.0
    } else {
        1.0 - (x - y).abs() / max
    }
}

/// The similarity of two leaf conditions (see the module documentation).
pub(crate) fn leaf_similarity(a: &Condition, b: &Condition) -> f64 {
    if a == b {
        return 1.0;
    }
    let numeric = match (a, b) {
        (
            Condition::Age {
                operator: oa,
                value: va,
            },
            Condition::Age {
                operator: ob,
                value: vb,
            },
        ) if oa == ob => Some((f64::from(*va), f64::from(*vb))),
        (
            Condition::Income {
                operator: oa,
                value: va,
            },
            Condition::Income {
                operator: ob,
                value: vb,
            },
        ) if oa == ob => Some((*va as f64, *vb as f64)),
        (
            Condition::ResidencyDuration {
                operator: oa,
                months: va,
            },
            Condition::ResidencyDuration {
                operator: ob,
                months: vb,
            },
        ) if oa == ob => Some((f64::from(*va), f64::from(*vb))),
        (
            Condition::Duration {
                operator: oa,
                value: va,
                unit: ua,
            },
            Condition::Duration {
                operator: ob,
                value: vb,
                unit: ub,
            },
        ) if oa == ob && ua == ub => Some((f64::from(*va), f64::from(*vb))),
        (
            Condition::Percentage {
                operator: oa,
                value: va,
                context: ca,
            },
            Condition::Percentage {
                operator: ob,
                value: vb,
                context: cb,
            },
        ) if oa == ob && ca == cb => Some((f64::from(*va), f64::from(*vb))),
        _ => None,
    };
    numeric.map_or(0.0, |(x, y)| 0.5 * closeness(x, y))
}

/// The soft Jaccard similarity of two sets of conditions.
pub(crate) fn condition_similarity(a: &[Condition], b: &[Condition]) -> f64 {
    let mut leaves_a = Vec::new();
    for c in a {
        leaves(c, &mut leaves_a);
    }
    let mut leaves_b = Vec::new();
    for c in b {
        leaves(c, &mut leaves_b);
    }
    if leaves_a.is_empty() && leaves_b.is_empty() {
        return 1.0;
    }
    if leaves_a.is_empty() || leaves_b.is_empty() {
        return 0.0;
    }
    let best = |from: &[&Condition], to: &[&Condition]| -> f64 {
        from.iter()
            .map(|x| to.iter().map(|y| leaf_similarity(x, y)).fold(0.0, f64::max))
            .sum()
    };
    let overlap = (best(&leaves_a, &leaves_b) + best(&leaves_b, &leaves_a)) / 2.0;
    let union = leaves_a.len() as f64 + leaves_b.len() as f64 - overlap;
    if union <= 0.0 { 1.0 } else { overlap / union }
}

/// TF-IDF weights over a corpus of statutes.
#[derive(Debug)]
pub(crate) struct SimilarityModel {
    index: TfIdfIndex,
}

impl SimilarityModel {
    /// A model with the term statistics of `corpus`.
    pub(crate) fn new<'a>(corpus: impl IntoIterator<Item = &'a Statute>) -> Self {
        let mut index = TfIdfIndex::new(tokens);
        for statute in corpus {
            index.add_document(statute.id.clone(), &statute_text(statute));
        }
        Self { index }
    }

    /// The cosine similarity of two texts.
    pub(crate) fn text_similarity(&self, a: &str, b: &str) -> f64 {
        self.index.similarity(a, b)
    }

    /// The similarity of two statutes.
    pub(crate) fn statute_similarity(&self, a: &Statute, b: &Statute) -> f64 {
        let text = self
            .text_similarity(&statute_text(a), &statute_text(b))
            .clamp(0.0, 1.0);
        let conditions = condition_similarity(&a.preconditions, &b.preconditions);
        let effect = if a.effect.effect_type == b.effect.effect_type {
            1.0
        } else {
            0.0
        };
        TEXT_WEIGHT * text + CONDITION_WEIGHT * conditions + EFFECT_WEIGHT * effect
    }
}
