//! Content similarity of conditions and statutes.
//!
//! Used by [`crate::CrossJurisdictionAnalyzer::calculate_similarity`]. All
//! scores are in `[0, 1]`; 1 means equal content in the respect measured.
//!
//! * [`condition_similarity`] compares two condition trees recursively.
//!   Equal conditions score 1. `And` / `Or` nodes of the same kind score the
//!   better of the two child alignments (the operand order does not matter);
//!   `Not` scores its operand. Two comparisons of the same quantity with the
//!   same operator (`age >= 21`, `age >= 18`) score the closeness of the
//!   thresholds, `1 - |a - b| / max(a, b)`; with different operators half of
//!   that. Attribute conditions score by the similarity of the keys (and
//!   values) with a discount; different kinds of condition score 0. A
//!   composite compared with a single condition scores half of the best
//!   operand: the composite demands more.
//! * [`precondition_similarity`] matches the two precondition lists greedily
//!   by descending pairwise similarity and divides the sum by the longer
//!   list's length, so an unmatched condition costs as much as a mismatch.
//! * [`text_similarity`] is the TF-IDF cosine of two texts (see
//!   [`crate::text::ranking::TfIdfIndex`]), the corpus being the two texts.
//! * [`statute_similarity`] combines: 0.3 effect (the effect types must be
//!   equal, then the text similarity of the descriptions), 0.5
//!   preconditions, 0.2 the Jaccard overlap of `applies_to` (caseless).
//!
//! The nesting depth of conditions that is compared is limited to 100
//! levels; deeper parts are compared by equality only.

use crate::text::distance::grapheme_similarity;
use crate::text::normalize::matching_key;
use crate::text::ranking::TfIdfIndex;
use crate::text::tokenize::WordTokenizer;
use crate::{Condition, Statute};
use std::collections::BTreeSet;

const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// Weight of the effect in [`statute_similarity`].
pub const EFFECT_WEIGHT: f64 = 0.3;
/// Weight of the preconditions in [`statute_similarity`].
pub const CONDITION_WEIGHT: f64 = 0.5;
/// Weight of the applicable entity types in [`statute_similarity`].
pub const ENTITY_WEIGHT: f64 = 0.2;

fn closeness(a: f64, b: f64) -> f64 {
    let scale = a.abs().max(b.abs());
    if scale == 0.0 {
        1.0
    } else {
        (1.0 - (a - b).abs() / scale).clamp(0.0, 1.0)
    }
}

/// Similarity of two condition trees (see the [module documentation](self)).
#[must_use]
pub fn condition_similarity(a: &Condition, b: &Condition) -> f64 {
    similarity_at(a, b, 0)
}

fn pair(a1: &Condition, a2: &Condition, b1: &Condition, b2: &Condition, depth: usize) -> f64 {
    let straight = (similarity_at(a1, b1, depth + 1) + similarity_at(a2, b2, depth + 1)) / 2.0;
    let crossed = (similarity_at(a1, b2, depth + 1) + similarity_at(a2, b1, depth + 1)) / 2.0;
    straight.max(crossed)
}

fn similarity_at(a: &Condition, b: &Condition, depth: usize) -> f64 {
    if a == b {
        return 1.0;
    }
    if depth > MAX_DEPTH {
        return 0.0;
    }
    use Condition::{And, Not, Or};
    match (a, b) {
        (And(a1, a2), And(b1, b2)) | (Or(a1, a2), Or(b1, b2)) => pair(a1, a2, b1, b2, depth),
        (Not(x), Not(y)) => similarity_at(x, y, depth + 1),
        (And(x, y) | Or(x, y), leaf) | (leaf, And(x, y) | Or(x, y))
            if !matches!(leaf, And(..) | Or(..)) =>
        {
            0.5 * similarity_at(x, leaf, depth + 1).max(similarity_at(y, leaf, depth + 1))
        }
        (And(..), Or(..)) | (Or(..), And(..)) => 0.0,
        (
            Condition::Age {
                operator: o1,
                value: v1,
            },
            Condition::Age {
                operator: o2,
                value: v2,
            },
        ) => {
            let c = closeness(f64::from(*v1), f64::from(*v2));
            if o1 == o2 { c } else { 0.5 * c }
        }
        (
            Condition::Income {
                operator: o1,
                value: v1,
            },
            Condition::Income {
                operator: o2,
                value: v2,
            },
        ) => {
            let c = closeness(*v1 as f64, *v2 as f64);
            if o1 == o2 { c } else { 0.5 * c }
        }
        (Condition::HasAttribute { key: k1 }, Condition::HasAttribute { key: k2 }) => {
            0.5 * key_similarity(k1, k2)
        }
        (
            Condition::AttributeEquals { key: k1, value: v1 },
            Condition::AttributeEquals { key: k2, value: v2 },
        ) => {
            let keys = key_similarity(k1, k2);
            let values = if matching_key(v1) == matching_key(v2) {
                1.0
            } else {
                0.3
            };
            0.5 * keys * values
        }
        (
            Condition::ResidencyDuration {
                operator: o1,
                months: m1,
            },
            Condition::ResidencyDuration {
                operator: o2,
                months: m2,
            },
        ) => {
            let c = closeness(f64::from(*m1), f64::from(*m2));
            if o1 == o2 { c } else { 0.5 * c }
        }
        (
            Condition::Duration {
                operator: o1,
                value: v1,
                unit: u1,
            },
            Condition::Duration {
                operator: o2,
                value: v2,
                unit: u2,
            },
        ) if u1 == u2 => {
            let c = closeness(f64::from(*v1), f64::from(*v2));
            if o1 == o2 { c } else { 0.5 * c }
        }
        (
            Condition::Percentage {
                operator: o1,
                value: v1,
                context: c1,
            },
            Condition::Percentage {
                operator: o2,
                value: v2,
                context: c2,
            },
        ) => {
            let c = closeness(f64::from(*v1), f64::from(*v2)) * key_similarity(c1, c2);
            if o1 == o2 { c } else { 0.5 * c }
        }
        (Condition::Custom { description: d1 }, Condition::Custom { description: d2 }) => {
            0.5 * key_similarity(d1, d2)
        }
        _ => 0.0,
    }
}

fn key_similarity(a: &str, b: &str) -> f64 {
    grapheme_similarity(&matching_key(a), &matching_key(b))
}

/// Similarity of two precondition lists (see the [module
/// documentation](self)): 1 when both are empty, 0 when only one is.
#[must_use]
pub fn precondition_similarity(a: &[Condition], b: &[Condition]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut pairs: Vec<(f64, usize, usize)> = Vec::with_capacity(a.len() * b.len());
    for (i, x) in a.iter().enumerate() {
        for (j, y) in b.iter().enumerate() {
            pairs.push((condition_similarity(x, y), i, j));
        }
    }
    pairs.sort_by(|p, q| q.0.total_cmp(&p.0).then(p.1.cmp(&q.1)).then(p.2.cmp(&q.2)));
    let mut used_a = vec![false; a.len()];
    let mut used_b = vec![false; b.len()];
    let mut total = 0.0;
    for (score, i, j) in pairs {
        if score <= 0.0 {
            break;
        }
        if used_a.get(i).copied().unwrap_or(true) || used_b.get(j).copied().unwrap_or(true) {
            continue;
        }
        if let (Some(ua), Some(ub)) = (used_a.get_mut(i), used_b.get_mut(j)) {
            *ua = true;
            *ub = true;
        }
        total += score;
    }
    total / a.len().max(b.len()) as f64
}

/// TF-IDF cosine similarity of two texts; two empty texts are equal (1), an
/// empty text and a non-empty one are not (0).
#[must_use]
pub fn text_similarity(a: &str, b: &str) -> f64 {
    let ka = matching_key(a);
    let kb = matching_key(b);
    if ka == kb {
        return 1.0;
    }
    let mut index = TfIdfIndex::new(WordTokenizer::default());
    index.add_document("a", a);
    index.add_document("b", b);
    index.similarity(a, b).clamp(0.0, 1.0)
}

/// Similarity of two statutes (see the [module documentation](self)).
#[must_use]
pub fn statute_similarity(s1: &Statute, s2: &Statute) -> f64 {
    let effect = if s1.effect.effect_type == s2.effect.effect_type {
        text_similarity(&s1.effect.description, &s2.effect.description)
    } else {
        0.0
    };
    let conditions = precondition_similarity(&s1.preconditions, &s2.preconditions);
    let keys = |s: &Statute| -> BTreeSet<String> {
        s.applies_to.iter().map(|t| matching_key(t)).collect()
    };
    let (e1, e2) = (keys(s1), keys(s2));
    let entities = if e1.is_empty() && e2.is_empty() {
        1.0
    } else {
        let union = e1.union(&e2).count() as f64;
        e1.intersection(&e2).count() as f64 / union
    };
    EFFECT_WEIGHT * effect + CONDITION_WEIGHT * conditions + ENTITY_WEIGHT * entities
}

#[cfg(test)]
mod tests;
