//! Statutes as sets of shingles, and MinHash fingerprints of such sets.
//!
//! The similarity is the Jaccard index `|A ∩ B| / |A ∪ B|` of two shingle
//! sets, the "resemblance" of A. Broder, "On the resemblance and containment
//! of documents", Proc. Compression and Complexity of Sequences 1997. For a
//! random hash function `h`, `min h(A) = min h(B)` holds with a probability of
//! the Jaccard index, so the share of equal minima over `k` functions
//! estimates it with a standard error of `sqrt(J (1 - J) / k)`.
//!
//! # What a shingle is
//!
//! A statute is read as its JSON value. Every number, truth value and text in
//! it is a leaf; its path is made of the object keys that lead to it, without
//! the positions in lists. A text of more than three characters gives every
//! three consecutive characters of it, any other leaf is one gram. A shingle
//! is a path, a gram and how often that gram occurred before on that path.
//! One more shingle stands for the whole content with all positions: it makes
//! the index of two different statutes smaller than 1.
//!
//! Fingerprints are stored, so everything here is frozen: the tests pin it to
//! an independent implementation.

use crate::crypto_contexts::{MINHASH_FAMILY, SHINGLE};
use crate::hashing::sha256_words;
use legalis_core::{MAX_CONDITION_DEPTH, Statute};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};

/// The Mersenne prime 2^61 - 1, the modulus of the hash functions.
const P: u64 = (1 << 61) - 1;
/// Characters of a gram.
const GRAM: usize = 3;
/// Bits of a minimum that a fingerprint keeps. Integers of this size survive
/// every way of writing an `f64` as text.
const KEPT_BITS: u32 = 48;

struct Leaf {
    /// The keys that lead here, separated by `/`.
    path: String,
    /// The same with the positions in lists.
    place: String,
    text: String,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Text,
    Scalar,
    /// Null or an empty list or object: part of the content, but no gram.
    Nothing,
}

fn collect(value: &Value, path: &str, place: &str, leaves: &mut Vec<Leaf>) {
    let mut leaf = |text: String, kind: Kind| {
        leaves.push(Leaf {
            path: path.to_string(),
            place: place.to_string(),
            text,
            kind,
        });
    };
    match value {
        Value::String(text) => leaf(text.clone(), Kind::Text),
        Value::Number(number) => leaf(number.to_string(), Kind::Scalar),
        Value::Bool(truth) => leaf(truth.to_string(), Kind::Scalar),
        Value::Null => leaf("null".to_string(), Kind::Nothing),
        Value::Array(items) if items.is_empty() => leaf("[]".to_string(), Kind::Nothing),
        Value::Object(map) if map.is_empty() => leaf("{}".to_string(), Kind::Nothing),
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                collect(item, path, &format!("{place}/{index}"), leaves);
            }
        }
        Value::Object(map) => {
            let mut entries: Vec<_> = map.iter().collect();
            entries.sort_unstable_by_key(|(key, _)| *key);
            for (key, item) in entries {
                collect(
                    item,
                    &format!("{path}/{key}"),
                    &format!("{place}/{key}"),
                    leaves,
                );
            }
        }
    }
}

fn leaves(statute: &Statute) -> Vec<Leaf> {
    let too_deep =
        |condition: &legalis_core::Condition| condition.exceeds_nesting(MAX_CONDITION_DEPTH);
    let value = if statute.preconditions.iter().any(too_deep)
        || statute.exceptions.iter().any(|e| too_deep(&e.condition))
    {
        None
    } else {
        serde_json::to_value(statute).ok()
    };
    let mut leaves = Vec::new();
    match value {
        Some(value) => collect(&value, "", "", &mut leaves),
        // Nested deeper than any evaluator accepts; `Debug` does not recurse.
        None => leaves.push(Leaf {
            path: String::new(),
            place: String::new(),
            text: crate::fields::statute_text(statute),
            kind: Kind::Text,
        }),
    }
    leaves
}

/// The content of a statute as text: a line `path: value` for each value.
pub(super) fn text(statute: &Statute) -> String {
    leaves(statute)
        .iter()
        .filter(|leaf| leaf.kind != Kind::Nothing)
        .map(|leaf| format!("{}: {}", leaf.path.trim_start_matches('/'), leaf.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The shingles of a statute, each as its hash.
pub(super) struct Shingles(BTreeSet<u64>);

impl Shingles {
    pub(super) fn of(statute: &Statute) -> Self {
        let leaves = leaves(statute);
        let mut hashes = BTreeSet::new();
        let mut occurrences: HashMap<(&str, &str), u64> = HashMap::new();
        for leaf in leaves.iter().filter(|leaf| leaf.kind != Kind::Nothing) {
            for gram in grams(leaf) {
                let seen = occurrences.entry((&leaf.path, gram)).or_default();
                hashes.insert(shingle(&[
                    b"gram",
                    leaf.path.as_bytes(),
                    gram.as_bytes(),
                    &seen.to_be_bytes(),
                ]));
                *seen += 1;
            }
        }
        let mut whole: Vec<&[u8]> = vec![b"content"];
        for leaf in &leaves {
            whole.push(leaf.place.as_bytes());
            whole.push(match leaf.kind {
                Kind::Text => b"text",
                Kind::Scalar => b"scalar",
                Kind::Nothing => b"nothing",
            });
            whole.push(leaf.text.as_bytes());
        }
        hashes.insert(shingle(&whole));
        Self(hashes)
    }

    /// The Jaccard index of two sets.
    pub(super) fn jaccard(&self, other: &Self) -> f64 {
        let common = self.0.intersection(&other.0).count();
        let all = self.0.len() + other.0.len() - common;
        common as f64 / all as f64
    }

    /// The low bits of the minimum of the set under each of `count` hash
    /// functions `x -> (a x + b) mod P` with constants from SHA-256.
    pub(super) fn min_hashes(&self, count: usize) -> Vec<f64> {
        let mut minima = Vec::new();
        for pair in 0..count.div_ceil(2) as u64 {
            let words = sha256_words(&[MINHASH_FAMILY.as_bytes(), &pair.to_be_bytes()]);
            for [a, b] in [[words[0], words[1]], [words[2], words[3]]] {
                let (a, b) = (a % (P - 1) + 1, b % P);
                let minimum = self.0.iter().map(|x| permute(a, *x, b)).min();
                minima.push((minimum.unwrap_or(P) & ((1 << KEPT_BITS) - 1)) as f64);
            }
        }
        minima.truncate(count);
        minima
    }
}

/// Whether a component can come from [`Shingles::min_hashes`].
pub(super) fn is_min_hash(component: f64) -> bool {
    component.fract() == 0.0 && (0.0..(1_u64 << KEPT_BITS) as f64).contains(&component)
}

fn permute(a: u64, x: u64, b: u64) -> u64 {
    let value = (u128::from(a) * u128::from(x) + u128::from(b)) % u128::from(P);
    // Smaller than P.
    value as u64
}

fn shingle(parts: &[&[u8]]) -> u64 {
    let mut all: Vec<&[u8]> = vec![SHINGLE.as_bytes()];
    all.extend_from_slice(parts);
    sha256_words(&all)[0] % P
}

fn grams(leaf: &Leaf) -> Vec<&str> {
    let text = leaf.text.as_str();
    let mut starts: Vec<usize> = text.char_indices().map(|(at, _)| at).collect();
    starts.push(text.len());
    if leaf.kind != Kind::Text || starts.len() <= GRAM + 1 {
        return vec![text];
    }
    starts
        .windows(GRAM + 1)
        .map(|window| &text[window[0]..window[GRAM]])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::quantum::QuantumFingerprint;
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType};

    const PINNED: [f64; 5] = [
        265731350585184.0,
        43279323210701.0,
        232209338871152.0,
        5990427283824.0,
        70149785819524.0,
    ];
    /// Shingles of the old and the new version, common and all ones.
    const SIZES: (usize, usize, usize, usize) = (36, 36, 33, 39);

    fn civil_code() -> Statute {
        let mut effect = Effect::new(EffectType::Grant, "Benefit");
        effect.parameters.insert("a".into(), "1".into());
        effect.parameters.insert("b".into(), "2".into());
        let mut statute = Statute::new("law-1", "民法 aaaaaa", effect)
            .with_precondition(Condition::age(ComparisonOp::GreaterOrEqual, 18));
        statute.version = 3;
        statute.jurisdiction = Some("JP".into());
        statute
    }

    /// The expected values are those of a Python program written from the
    /// documentation of this module (hashlib, json).
    #[test]
    fn output_is_frozen() {
        let old = civil_code();
        let mut new = old.clone();
        new.title = "民法 aaaaab".into();
        new.version = 4;
        let (a, b) = (Shingles::of(&old), Shingles::of(&new));
        assert_eq!(a.min_hashes(5), PINNED);
        assert_eq!((a.0.len(), b.0.len()), (SIZES.0, SIZES.1));
        assert_eq!(a.0.intersection(&b.0).count(), SIZES.2);
        assert_eq!(a.jaccard(&b), SIZES.2 as f64 / SIZES.3 as f64);
    }

    #[test]
    fn only_equal_content_has_equal_shingles() {
        let old = civil_code().with_precondition(Condition::age(ComparisonOp::LessThan, 65));
        let mut reordered = old.clone();
        reordered.preconditions.reverse();
        let index = Shingles::of(&old).jaccard(&Shingles::of(&reordered));
        assert!(index > 0.9 && index < 1.0, "{index}");
        let mut empty = old.clone();
        empty.discretion_logic = Some(String::new());
        assert!(Shingles::of(&old).jaccard(&Shingles::of(&empty)) < 1.0);
        assert_eq!(Shingles::of(&old).jaccard(&Shingles::of(&old.clone())), 1.0);
    }

    #[test]
    fn the_estimate_is_close_to_the_index() {
        let words = [
            "housing",
            "senior",
            "citizen",
            "family",
            "municipal",
            "dwelling",
            "income",
            "tax",
        ];
        // Each statute shares a longer and longer beginning with the first.
        let title = |shared: usize| -> String {
            (0..40)
                .map(|i| words[(i * i + if i < shared { 0 } else { i + 3 }) % 8])
                .collect::<Vec<_>>()
                .join(" ")
        };
        let statute = |shared: usize| {
            Statute::new(
                "law",
                title(shared),
                Effect::new(EffectType::Grant, "Benefit"),
            )
        };
        let reference = statute(40);
        let print = QuantumFingerprint::new(&reference, 1024);
        let mut indices = Vec::new();
        for shared in 0..=40 {
            let other = statute(shared);
            let exact = Shingles::of(&reference).jaccard(&Shingles::of(&other));
            let estimate = print.fidelity(&QuantumFingerprint::new(&other, 1024));
            // More than six standard errors.
            assert!(
                (exact - estimate).abs() < 0.1,
                "{shared}: {exact} {estimate}"
            );
            indices.push(exact);
        }
        assert!(indices[0] < 0.7 && indices[40] == 1.0, "{indices:?}");
    }

    #[test]
    fn a_statute_nested_too_deep_is_read_without_recursion() {
        let mut condition = Condition::age(ComparisonOp::GreaterOrEqual, 18);
        for _ in 0..5_000 {
            condition = Condition::Not(Box::new(condition));
        }
        let mut deep = civil_code();
        deep.preconditions = vec![condition];
        assert!(Shingles::of(&deep).jaccard(&Shingles::of(&civil_code())) < 0.5);
        for condition in deep.preconditions.drain(..) {
            condition.drop_deep();
        }
    }
}
