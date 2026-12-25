//! Near-duplicate detection over the full text of statutes.
//!
//! * A statute's body (everything but its id, title and version:
//!   `statute_text::body_units`) is cut into word shingles of
//!   [`SHINGLE_WORDS`] consecutive words (A. Z. Broder, "On the resemblance
//!   and containment of documents", *Compression and Complexity of
//!   Sequences* 1997, section 2: the resemblance of two documents is the
//!   Jaccard coefficient of their shingle sets). Each unit is shingled on
//!   its own, so no shingle spans two elements; a unit shorter than a
//!   shingle is one shingle.
//! * [`resemblance`] is the exact Jaccard coefficient of two shingle sets.
//! * [`MinHashSignature`] estimates it (Broder, section 3): for
//!   [`MINHASH_PERMUTATIONS`] hash functions `h_i(x) = (a_i x + b_i) mod p`
//!   over the 61-bit Mersenne prime `p`, the probability that two sets
//!   share their minimum is their Jaccard coefficient.
//! * [`LshIndex`] finds candidate pairs by banding the signatures
//!   (J. Leskovec, A. Rajaraman and J. D. Ullman, *Mining of Massive
//!   Datasets*, 3rd ed., section 3.4.2): with `b` bands of `r` rows, two
//!   sets of Jaccard coefficient `s` become candidates with probability
//!   `1 - (1 - s^r)^b` ([`candidate_probability`]).
//!
//! Shingles are hashed with SHA-256 (first eight bytes); the coefficients
//! `a_i`, `b_i` are derived from SHA-256 of a fixed domain string and `i`,
//! so signatures are the same in every process and release.

use std::collections::{BTreeSet, HashMap};

use legalis_crypto::hash::sha256;

use super::statute_text::{body_units, words};
use crate::StatuteEntry;

/// Words per shingle.
pub const SHINGLE_WORDS: usize = 3;

/// Number of hash functions of a [`MinHashSignature`].
pub const MINHASH_PERMUTATIONS: usize = 128;

/// Default bands of an [`LshIndex`] (`bands * rows` must equal
/// [`MINHASH_PERMUTATIONS`]).
pub const DEFAULT_BANDS: usize = 32;

/// The Mersenne prime 2^61 - 1.
const MERSENNE_61: u64 = (1 << 61) - 1;

/// Domain of the hash coefficients.
const COEFFICIENT_DOMAIN: &[u8] = b"legalis/registry/minhash-coefficients/v1";

fn shingle_hash(words: &[String]) -> u64 {
    let joined = words.join("\u{1f}");
    let digest = sha256(joined.as_bytes());
    let bytes = digest.as_bytes();
    let mut first = [0u8; 8];
    first.copy_from_slice(&bytes[..8]);
    u64::from_be_bytes(first)
}

/// The shingle set of a statute's body (hashed shingles).
#[must_use]
pub fn body_shingles(entry: &StatuteEntry) -> BTreeSet<u64> {
    let mut shingles = BTreeSet::new();
    for unit in body_units(entry) {
        let tokens = words(&unit.text);
        if tokens.is_empty() {
            continue;
        }
        if tokens.len() < SHINGLE_WORDS {
            shingles.insert(shingle_hash(&tokens));
        } else {
            for window in tokens.windows(SHINGLE_WORDS) {
                shingles.insert(shingle_hash(window));
            }
        }
    }
    shingles
}

/// The Jaccard coefficient `|A ∩ B| / |A ∪ B|` (0 for two empty sets).
#[must_use]
pub fn resemblance(a: &BTreeSet<u64>, b: &BTreeSet<u64>) -> f64 {
    let union = a.union(b).count();
    if union == 0 {
        return 0.0;
    }
    a.intersection(b).count() as f64 / union as f64
}

fn coefficients() -> Vec<(u64, u64)> {
    (0..MINHASH_PERMUTATIONS as u64)
        .map(|i| {
            let mut input = COEFFICIENT_DOMAIN.to_vec();
            input.extend_from_slice(&i.to_be_bytes());
            let digest = sha256(&input);
            let bytes = digest.as_bytes();
            let mut a = [0u8; 8];
            let mut b = [0u8; 8];
            a.copy_from_slice(&bytes[..8]);
            b.copy_from_slice(&bytes[8..16]);
            let a = u64::from_be_bytes(a) % (MERSENNE_61 - 1) + 1;
            let b = u64::from_be_bytes(b) % MERSENNE_61;
            (a, b)
        })
        .collect()
}

fn permute(x: u64, a: u64, b: u64) -> u64 {
    let x = u128::from(x % MERSENNE_61);
    let value = (u128::from(a) * x + u128::from(b)) % u128::from(MERSENNE_61);
    // value < p < 2^61, so it fits.
    u64::try_from(value).unwrap_or(u64::MAX)
}

/// A MinHash signature (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinHashSignature(Vec<u64>);

impl MinHashSignature {
    /// The signature of a shingle set (all `u64::MAX` for an empty set).
    #[must_use]
    pub fn of(shingles: &BTreeSet<u64>) -> Self {
        let coefficients = coefficients();
        Self::with_coefficients(shingles, &coefficients)
    }

    fn with_coefficients(shingles: &BTreeSet<u64>, coefficients: &[(u64, u64)]) -> Self {
        let mut minima = vec![u64::MAX; coefficients.len()];
        for &shingle in shingles {
            for (slot, &(a, b)) in minima.iter_mut().zip(coefficients) {
                let value = permute(shingle, a, b);
                if value < *slot {
                    *slot = value;
                }
            }
        }
        Self(minima)
    }

    /// The estimated Jaccard coefficient: the share of equal positions.
    #[must_use]
    pub fn estimate(&self, other: &Self) -> f64 {
        let n = self.0.len().min(other.0.len());
        if n == 0 {
            return 0.0;
        }
        let equal = self
            .0
            .iter()
            .zip(&other.0)
            .filter(|(a, b)| a == b && **a != u64::MAX)
            .count();
        equal as f64 / n as f64
    }

    /// The minima.
    #[must_use]
    pub fn values(&self) -> &[u64] {
        &self.0
    }
}

/// `1 - (1 - s^rows)^bands`: the probability that two sets of Jaccard
/// coefficient `s` share at least one band.
#[must_use]
pub fn candidate_probability(s: f64, bands: usize, rows: usize) -> f64 {
    let rows = i32::try_from(rows).unwrap_or(i32::MAX);
    let bands = i32::try_from(bands).unwrap_or(i32::MAX);
    1.0 - (1.0 - s.powi(rows)).powi(bands)
}

/// Banded signatures for finding candidate pairs.
#[derive(Debug, Clone)]
pub struct LshIndex {
    bands: usize,
    rows: usize,
    buckets: Vec<HashMap<Vec<u64>, Vec<usize>>>,
    len: usize,
}

impl LshIndex {
    /// An index with `bands` bands; `None` unless `bands` divides
    /// [`MINHASH_PERMUTATIONS`].
    #[must_use]
    pub fn new(bands: usize) -> Option<Self> {
        if bands == 0 || !MINHASH_PERMUTATIONS.is_multiple_of(bands) {
            return None;
        }
        Some(Self {
            bands,
            rows: MINHASH_PERMUTATIONS / bands,
            buckets: vec![HashMap::new(); bands],
            len: 0,
        })
    }

    /// Rows per band.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Adds a signature; returns its position.
    pub fn insert(&mut self, signature: &MinHashSignature) -> usize {
        let position = self.len;
        self.len += 1;
        if signature.0.iter().all(|v| *v == u64::MAX) {
            return position;
        }
        for (band, bucket) in self.buckets.iter_mut().enumerate() {
            let start = band * self.rows;
            let Some(key) = signature.0.get(start..start + self.rows) else {
                continue;
            };
            bucket.entry(key.to_vec()).or_default().push(position);
        }
        position
    }

    /// Every pair of positions that share a band, `(i, j)` with `i < j`,
    /// sorted.
    #[must_use]
    pub fn candidate_pairs(&self) -> Vec<(usize, usize)> {
        let mut pairs = BTreeSet::new();
        for bucket in &self.buckets {
            for members in bucket.values() {
                for (k, &i) in members.iter().enumerate() {
                    for &j in &members[k + 1..] {
                        pairs.insert((i.min(j), i.max(j)));
                    }
                }
            }
        }
        pairs.into_iter().collect()
    }

    /// Number of bands.
    #[must_use]
    pub fn bands(&self) -> usize {
        self.bands
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn candidate_probability_matches_the_book() {
        // Leskovec et al., example 3.11 (b = 20, r = 5): s = 0.8 gives
        // 0.99965 (computed independently: 1 - (1 - 0.8**5)**20 in python3).
        assert!((candidate_probability(0.8, 20, 5) - 0.999_644_6).abs() < 1e-6);
        assert!((candidate_probability(0.3, 20, 5) - 0.047_494_7).abs() < 1e-6);
    }

    #[test]
    fn jaccard_and_its_estimate() {
        let a: BTreeSet<u64> = (0..100).collect();
        let b: BTreeSet<u64> = (50..150).collect();
        // |A ∩ B| = 50, |A ∪ B| = 150.
        assert!((resemblance(&a, &b) - 1.0 / 3.0).abs() < 1e-12);
        let estimate = MinHashSignature::of(&a).estimate(&MinHashSignature::of(&b));
        // Standard error sqrt(J(1-J)/128) ≈ 0.042: allow four of them.
        assert!((estimate - 1.0 / 3.0).abs() < 0.17, "{estimate}");
        assert_eq!(
            MinHashSignature::of(&a).estimate(&MinHashSignature::of(&a)),
            1.0
        );
        let empty = BTreeSet::new();
        assert_eq!(
            MinHashSignature::of(&empty).estimate(&MinHashSignature::of(&empty)),
            0.0
        );
        assert_eq!(resemblance(&empty, &empty), 0.0);
    }

    #[test]
    fn permutation_is_modular_affine() {
        // (3 * 10 + 7) mod p and wrap-around near p, checked by hand.
        assert_eq!(permute(10, 3, 7), 37);
        assert_eq!(permute(MERSENNE_61 - 1, 2, 0), MERSENNE_61 - 2);
        assert!(LshIndex::new(0).is_none());
        assert!(LshIndex::new(3).is_none());
        assert_eq!(LshIndex::new(DEFAULT_BANDS).map(|i| i.rows()), Some(4));
    }
}
