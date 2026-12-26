//! Quantum-Ready Diff Algorithms
//!
//! [`QuantumSafeSignature`] signs diffs with the post-quantum algorithms of
//! [`legalis_crypto::sign`]. That is the only part of this module that has to
//! do with quantum computers; the other names are those of 0.1.6. Their
//! content is ordinary and classical:
//!
//! - [`quantum_similarity`] is the Jaccard index of two statutes, taken as
//!   sets of short pieces of their fields;
//! - [`QuantumFingerprint`] is a MinHash fingerprint, which estimates the same
//!   index from a few numbers for each statute;
//! - [`quantum_random_sample`] draws pseudo-random excerpts.

mod shingles;

use crate::crypto_contexts::QUANTUM_SAFE_SIGNATURE;
use crate::digests::{canonical_diff_bytes, statute_content_digest};
use crate::runtime::unix_seconds;
use crate::{DiffError, DiffResult, StatuteDiff};
use legalis_core::Statute;
use legalis_core::clock::Clock;
use legalis_core::sim_rng::SimRng;
use legalis_crypto::canonical::to_canonical_bytes;
use legalis_crypto::sign::{PublicKey, PublicKeyId, Signature, SigningKey, TrustStore};
use serde::{Deserialize, Serialize};
use shingles::Shingles;
use std::collections::HashMap;

/// Parameters of the similarity of 0.1.6.
///
/// The similarity is computed exactly since 0.1.7 and has no parameters: none
/// of these fields has an effect. In 0.1.6 they only controlled how far a
/// score was pushed towards 0 or 1.
#[derive(Debug, Clone)]
pub struct QuantumSimilarityConfig {
    /// Without effect since 0.1.7
    pub iterations: usize,
    /// Without effect since 0.1.7; the number of components of a fingerprint
    /// is given to [`QuantumFingerprint::new`]
    pub superposition_states: usize,
    /// Without effect since 0.1.7; compare the similarity itself
    pub measurement_threshold: f64,
}

impl Default for QuantumSimilarityConfig {
    fn default() -> Self {
        Self {
            iterations: 100,
            superposition_states: 16,
            measurement_threshold: 0.5,
        }
    }
}

/// A MinHash fingerprint of a statute.
///
/// Two fingerprints estimate [`quantum_similarity`] without the statutes. With
/// `size` components the standard error is `sqrt(J (1 - J) / size)` for a
/// similarity `J`: at most 0.125 with 16 components, 0.031 with 256.
///
/// Fingerprints of 0.1.6 deserialize, but say nothing about similarity: see
/// [`Self::is_legacy`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumFingerprint {
    /// Statute ID
    pub statute_id: String,
    /// The low 48 bits of the smallest hash of the statute under each hash
    /// function, as whole numbers
    pub components: Vec<f64>,
    /// Fingerprint size
    pub size: usize,
}

impl QuantumFingerprint {
    /// The fingerprint of a statute over all of its fields.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::quantum::QuantumFingerprint;
    ///
    /// let statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let fingerprint = QuantumFingerprint::new(&statute, 64);
    /// assert_eq!(fingerprint.size, 64);
    /// ```
    pub fn new(statute: &Statute, size: usize) -> Self {
        Self {
            statute_id: statute.id.clone(),
            components: Shingles::of(statute).min_hashes(size),
            size,
        }
    }

    /// Whether 0.1.6 wrote this fingerprint. Its components were a wave over
    /// one hash of the whole statute, so any change gave unrelated numbers.
    #[must_use]
    pub fn is_legacy(&self) -> bool {
        !self.components.iter().all(|c| shingles::is_min_hash(*c))
    }

    /// The estimated similarity of the two statutes, from 0 to 1: the share of
    /// equal components.
    ///
    /// A value of 1 does not prove that the statutes are equal; compare
    /// [`crate::digests::statute_content_digest`] for that.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::quantum::QuantumFingerprint;
    ///
    /// let s1 = Statute::new("law", "Title1", Effect::new(EffectType::Grant, "Benefit"));
    /// let s2 = Statute::new("law", "Title2", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let similarity = QuantumFingerprint::new(&s1, 64)
    ///     .try_fidelity(&QuantumFingerprint::new(&s2, 64))?;
    /// assert!(similarity > 0.5);
    /// # Ok::<(), legalis_diff::DiffError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] for fingerprints that cannot be
    /// compared: of different or no size, with another number of components
    /// than their size, or written by 0.1.6.
    pub fn try_fidelity(&self, other: &QuantumFingerprint) -> DiffResult<f64> {
        let refuse = |reason: String| Err(DiffError::InvalidComparison(reason));
        if self.size != other.size {
            return refuse(format!(
                "fingerprints of {} and {} components",
                self.size, other.size
            ));
        }
        if self.size == 0 {
            return refuse("fingerprints without components".to_string());
        }
        for fingerprint in [self, other] {
            if fingerprint.components.len() != fingerprint.size {
                return refuse(format!(
                    "a fingerprint of size {} has {} components",
                    fingerprint.size,
                    fingerprint.components.len()
                ));
            }
            if fingerprint.is_legacy() {
                return refuse("a fingerprint of 0.1.6 holds no similarity".to_string());
            }
        }
        let equal = self
            .components
            .iter()
            .zip(&other.components)
            .filter(|(ours, theirs)| ours == theirs)
            .count();
        Ok(equal as f64 / self.size as f64)
    }

    /// [`Self::try_fidelity`], with 0 for fingerprints that cannot be
    /// compared.
    pub fn fidelity(&self, other: &QuantumFingerprint) -> f64 {
        self.try_fidelity(other).unwrap_or(0.0)
    }

    /// `1 - fidelity`
    pub fn distance(&self, other: &QuantumFingerprint) -> f64 {
        1.0 - self.fidelity(other)
    }
}

/// The similarity of two statutes, from 0 to 1: the Jaccard index of the sets
/// of their shingles (every three consecutive characters of a text, every
/// number and truth value, each together with the field it is in).
///
/// All fields count, the id included. The result is 1 for equal statutes and
/// only for them; two statutes that differ in the order of a list alone are
/// very similar. It compares wording, not legal meaning. The configuration
/// has no effect.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::quantum::{quantum_similarity, QuantumSimilarityConfig};
///
/// let s1 = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let s2 = Statute::new("law", "Titles", Effect::new(EffectType::Grant, "Benefit"));
///
/// let config = QuantumSimilarityConfig::default();
/// assert_eq!(quantum_similarity(&s1, &s1, &config), 1.0);
/// let similarity = quantum_similarity(&s1, &s2, &config);
/// assert!(similarity > 0.5 && similarity < 1.0);
/// ```
pub fn quantum_similarity(s1: &Statute, s2: &Statute, _config: &QuantumSimilarityConfig) -> f64 {
    Shingles::of(s1).jaccard(&Shingles::of(s2))
}

/// Quantum-safe signature for diff integrity
///
/// The signature covers the diff, the algorithm, the key id and the time.
/// Objects of 0.1.6 (algorithm `CRYSTALS-Dilithium`) hold no signature: they
/// still deserialize and are refused by every verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuantumSafeSignature {
    /// Algorithm used, by its name in [`legalis_crypto::sign`], for example
    /// `ed25519+ml-dsa-65`
    pub algorithm: String,
    /// Signature data
    pub signature: Vec<u8>,
    /// Public key hash: the id of the public key, in hex
    pub public_key_hash: String,
    /// Timestamp: when the diff was signed, in seconds since 1970
    pub timestamp: u64,
}

/// The algorithm name of a signature object that holds no signature.
const UNSIGNED: &str = "unsigned";

impl QuantumSafeSignature {
    /// Signs a diff with a post-quantum key, at the time of a clock.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::clock::SystemClock;
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_crypto::sign::SigningKey;
    /// use legalis_diff::{diff, quantum::QuantumSafeSignature};
    ///
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    /// let diff_result = diff(&old, &new)?;
    ///
    /// let key = SigningKey::generate(Default::default())?;
    /// let signature = QuantumSafeSignature::sign_with_key(&diff_result, &key, &SystemClock)?;
    /// assert_eq!(signature.algorithm, "ed25519+ml-dsa-65");
    /// signature.verify_with_key(&diff_result, key.public_key())?;
    ///
    /// let other = diff(&new, &old)?;
    /// assert!(signature.verify_with_key(&other, key.public_key()).is_err());
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`DiffError::InvalidComparison`] for a key that does not resist a
    /// quantum computer (plain Ed25519), and when signing fails.
    pub fn sign_with_key(
        diff: &StatuteDiff,
        key: &SigningKey,
        clock: &dyn Clock,
    ) -> DiffResult<Self> {
        if !key.algorithm().is_post_quantum() {
            return Err(DiffError::InvalidComparison(format!(
                "{} is not a post-quantum signature algorithm",
                key.algorithm().name()
            )));
        }
        let mut signed = Self {
            algorithm: key.algorithm().name().to_string(),
            signature: Vec::new(),
            public_key_hash: key.key_id().to_hex(),
            timestamp: unix_seconds(clock),
        };
        let message = signed.message(diff)?;
        signed.signature = key.sign(QUANTUM_SAFE_SIGNATURE, &message)?.to_bytes();
        Ok(signed)
    }

    /// Checks that the holder of `trusted` signed exactly this diff.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] when that is not proven.
    pub fn verify_with_key(&self, diff: &StatuteDiff, trusted: &PublicKey) -> DiffResult<()> {
        let signature = self.parsed(trusted.key_id())?;
        Ok(trusted.verify(QUANTUM_SAFE_SIGNATURE, &self.message(diff)?, &signature)?)
    }

    /// Checks the signature against the keys the caller trusts, at the time
    /// of signing that the signer stated, and returns the key.
    ///
    /// # Errors
    ///
    /// [`DiffError::AuthenticationFailed`] when no trusted key signed exactly
    /// this diff.
    pub fn verify_with(&self, diff: &StatuteDiff, trusted: &TrustStore) -> DiffResult<PublicKeyId> {
        let at = std::time::SystemTime::UNIX_EPOCH
            .checked_add(std::time::Duration::from_secs(self.timestamp))
            .ok_or_else(|| refused("the time of signing is out of range"))?;
        let named = Signature::from_bytes(&self.signature)
            .map_err(|_| refused("not a signature; objects of 0.1.6 hold none"))?
            .key_id();
        let signature = self.parsed(named)?;
        Ok(trusted.verify_at(at, QUANTUM_SAFE_SIGNATURE, &self.message(diff)?, &signature)?)
    }

    /// The signature, if its label is the one of the signature itself.
    fn parsed(&self, key_id: PublicKeyId) -> DiffResult<Signature> {
        let signature = Signature::from_bytes(&self.signature)
            .map_err(|_| refused("not a signature; objects of 0.1.6 hold none"))?;
        if !signature.algorithm().is_post_quantum() {
            return Err(refused("the algorithm is not post-quantum"));
        }
        if signature.key_id() != key_id
            || self.public_key_hash != key_id.to_hex()
            || self.algorithm != signature.algorithm().name()
        {
            return Err(refused("the signature is of another key or algorithm"));
        }
        Ok(signature)
    }

    fn message(&self, diff: &StatuteDiff) -> DiffResult<Vec<u8>> {
        let diff = String::from_utf8(canonical_diff_bytes(diff)?)
            .map_err(|err| DiffError::SerializationError(err.to_string()))?;
        Ok(to_canonical_bytes(&(
            diff,
            &self.algorithm,
            &self.public_key_hash,
            self.timestamp.to_string(),
        ))?)
    }

    /// Returns an object without a signature, which no verification accepts:
    /// a text is not a signing key.
    #[deprecated(
        since = "0.1.7",
        note = "a text is not a key: the result is unsigned; use sign_with_key"
    )]
    pub fn sign(_diff: &StatuteDiff, _private_key: &str) -> Self {
        Self {
            algorithm: UNSIGNED.to_string(),
            signature: Vec::new(),
            public_key_hash: String::new(),
            timestamp: unix_seconds(&legalis_core::clock::SystemClock),
        }
    }

    /// Always `false`: the hash of a key is not enough to verify a signature.
    #[deprecated(
        since = "0.1.7",
        note = "always false: no public key; use verify_with_key or verify_with"
    )]
    pub fn verify(&self, _diff: &StatuteDiff, _public_key_hash: &str) -> bool {
        false
    }
}

fn refused(reason: &str) -> DiffError {
    DiffError::AuthenticationFailed(reason.to_string())
}

/// Hybrid classical-quantum diff engine
pub struct HybridQuantumDiffer {
    quantum_config: QuantumSimilarityConfig,
    use_quantum: bool,
}

impl HybridQuantumDiffer {
    /// Creates a new hybrid differ
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::quantum::{HybridQuantumDiffer, QuantumSimilarityConfig};
    ///
    /// let config = QuantumSimilarityConfig::default();
    /// let differ = HybridQuantumDiffer::new(config, true);
    /// ```
    pub fn new(config: QuantumSimilarityConfig, use_quantum: bool) -> Self {
        Self {
            quantum_config: config,
            use_quantum,
        }
    }

    /// Computes the diff of two statutes: always the result of
    /// [`crate::diff`]. A similarity never decides that two statutes do not
    /// differ; [`Self::similarity`] gives it separately.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::quantum::{HybridQuantumDiffer, QuantumSimilarityConfig};
    ///
    /// let differ = HybridQuantumDiffer::new(QuantumSimilarityConfig::default(), true);
    /// let old = Statute::new("law", "Old", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let result = differ.diff(&old, &new).unwrap();
    /// ```
    pub fn diff(&self, old: &Statute, new: &Statute) -> DiffResult<StatuteDiff> {
        crate::diff(old, new)
    }

    /// The similarity that `use_quantum` asks for; `None` without it.
    #[must_use]
    pub fn similarity(&self, old: &Statute, new: &Statute) -> Option<f64> {
        self.use_quantum
            .then(|| quantum_similarity(old, new, &self.quantum_config))
    }
}

/// Characters of an excerpt of [`random_sample`].
const EXCERPT: usize = 10;

/// Pseudo-random excerpts of a statute: always `sample_size` of them, and the
/// same ones for the same statute, because the seed is made of its content.
/// [`random_sample`] takes the generator from the caller.
///
/// # Examples
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::quantum::quantum_random_sample;
///
/// let statute = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
/// let samples = quantum_random_sample(&statute, 10);
/// assert_eq!(samples.len(), 10);
/// ```
pub fn quantum_random_sample(statute: &Statute, sample_size: usize) -> Vec<String> {
    let text = shingles::text(statute);
    let seed = crate::hashing::sha256_words(&[text.as_bytes()])[0];
    excerpts(&text, sample_size, &mut SimRng::seed_from_u64(seed))
}

/// `sample_size` excerpts of ten characters, each from a uniformly chosen
/// place (with replacement) of the content of a statute, which is written as
/// one line `path: value` for each value.
///
/// # Examples
///
/// ```
/// use legalis_core::sim_rng::SimRng;
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_diff::quantum::random_sample;
///
/// let statute = Statute::new("law", "民法", Effect::new(EffectType::Grant, "Benefit"));
/// let samples = random_sample(&statute, 3, &mut SimRng::seed_from_u64(7));
/// assert_eq!(samples.len(), 3);
/// assert!(samples.iter().all(|sample| sample.chars().count() == 10));
/// ```
#[must_use]
pub fn random_sample(statute: &Statute, sample_size: usize, rng: &mut SimRng) -> Vec<String> {
    excerpts(&shingles::text(statute), sample_size, rng)
}

fn excerpts(text: &str, count: usize, rng: &mut SimRng) -> Vec<String> {
    let characters: Vec<char> = text.chars().collect();
    let places = characters.len().saturating_sub(EXCERPT) + 1;
    (0..count)
        .map(|_| {
            let start = rng.gen_index(places).unwrap_or(0);
            characters.iter().skip(start).take(EXCERPT).collect()
        })
        .collect()
}

/// Pairs that [`QuantumBatchSimilarity`] remembers.
const MAX_CACHED_PAIRS: usize = 100_000;

/// Similarities of many statutes, remembered by the content of each pair.
pub struct QuantumBatchSimilarity {
    config: QuantumSimilarityConfig,
    /// Keyed by the content digests of a pair, the smaller one first.
    cache: HashMap<(String, String), f64>,
}

impl QuantumBatchSimilarity {
    /// Creates a new batch similarity computer
    pub fn new(config: QuantumSimilarityConfig) -> Self {
        Self {
            config,
            cache: HashMap::new(),
        }
    }

    /// The similarity ([`quantum_similarity`]) of every pair of statutes.
    ///
    /// A pair that was compared before is not compared again, unless one of
    /// the two has changed.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::quantum::{QuantumBatchSimilarity, QuantumSimilarityConfig};
    ///
    /// let mut batch = QuantumBatchSimilarity::new(QuantumSimilarityConfig::default());
    /// let s1 = Statute::new("law1", "Title1", Effect::new(EffectType::Grant, "Benefit"));
    /// let s2 = Statute::new("law2", "Title2", Effect::new(EffectType::Grant, "Benefit"));
    ///
    /// let statutes = vec![s1, s2];
    /// let matrix = batch.similarity_matrix(&statutes);
    /// assert_eq!(matrix.len(), 2);
    /// ```
    pub fn similarity_matrix(&mut self, statutes: &[Statute]) -> Vec<Vec<f64>> {
        let n = statutes.len();
        // A statute without a digest is compared each time.
        let digests: Vec<Option<String>> = statutes
            .iter()
            .map(|statute| statute_content_digest(statute).ok())
            .collect();
        let mut sets: Vec<Option<Shingles>> = statutes.iter().map(|_| None).collect();
        let mut matrix = vec![vec![1.0; n]; n];
        for i in 0..n {
            for j in i + 1..n {
                let key = digests[i].clone().zip(digests[j].clone());
                let key = key.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
                let known = key.as_ref().and_then(|key| self.cache.get(key)).copied();
                let similarity = known.unwrap_or_else(|| {
                    for at in [i, j] {
                        sets[at].get_or_insert_with(|| Shingles::of(&statutes[at]));
                    }
                    match (&sets[i], &sets[j]) {
                        (Some(ours), Some(theirs)) => ours.jaccard(theirs),
                        _ => quantum_similarity(&statutes[i], &statutes[j], &self.config),
                    }
                });
                if let (None, Some(key)) = (known, key) {
                    if self.cache.len() >= MAX_CACHED_PAIRS {
                        self.cache.clear();
                    }
                    self.cache.insert(key, similarity);
                }
                matrix[i][j] = similarity;
                matrix[j][i] = similarity;
            }
        }
        matrix
    }

    /// The position of the candidate that is most similar to `query`, the
    /// first one of several; `None` without candidates.
    pub fn find_most_similar(&mut self, query: &Statute, candidates: &[Statute]) -> Option<usize> {
        let query = Shingles::of(query);
        let mut best: Option<(usize, f64)> = None;
        for (index, candidate) in candidates.iter().enumerate() {
            let similarity = query.jaccard(&Shingles::of(candidate));
            if best.is_none_or(|(_, highest)| similarity > highest) {
                best = Some((index, similarity));
            }
        }
        best.map(|(index, _)| index)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn create_test_statute(id: &str, title: &str) -> Statute {
        Statute::new(id, title, Effect::new(EffectType::Grant, "Test benefit"))
    }

    #[test]
    fn test_quantum_fingerprint() {
        let statute = create_test_statute("law", "Title");
        let fingerprint = QuantumFingerprint::new(&statute, 64);

        assert_eq!(fingerprint.size, 64);
        assert_eq!(fingerprint.components.len(), 64);
    }

    #[test]
    fn test_fingerprint_fidelity() {
        let s1 = create_test_statute("law", "Title");
        let s2 = create_test_statute("law", "Title");

        let fp1 = QuantumFingerprint::new(&s1, 64);
        let fp2 = QuantumFingerprint::new(&s2, 64);

        let fidelity = fp1.fidelity(&fp2);
        assert!((0.0..=1.0).contains(&fidelity));
    }

    #[test]
    fn test_quantum_similarity() {
        let s1 = create_test_statute("law", "Title1");
        let s2 = create_test_statute("law", "Title2");

        let config = QuantumSimilarityConfig::default();
        let similarity = quantum_similarity(&s1, &s2, &config);

        assert!((0.0..=1.0).contains(&similarity));
    }

    #[test]
    fn a_signature_binds_diff_key_and_time() {
        let old = create_test_statute("law", "Old");
        let new = create_test_statute("law", "New");
        let diff = crate::diff(&old, &new).unwrap();
        let other = crate::diff(&new, &old).unwrap();
        let clock = legalis_core::clock::FixedClock::from_unix_seconds(1_700_000_000).unwrap();
        let key = SigningKey::generate(Default::default()).unwrap();
        let stranger = SigningKey::generate(Default::default()).unwrap();
        let mut trusted = TrustStore::new();
        trusted
            .insert(key.public_key().clone(), Default::default())
            .unwrap();

        let signed = QuantumSafeSignature::sign_with_key(&diff, &key, &clock).unwrap();
        assert_eq!(signed.timestamp, 1_700_000_000);
        assert!(signed.verify_with_key(&diff, key.public_key()).is_ok());
        assert_eq!(signed.verify_with(&diff, &trusted).unwrap(), key.key_id());
        assert!(signed.verify_with_key(&other, key.public_key()).is_err());
        assert!(signed.verify_with(&other, &trusted).is_err());
        assert!(
            signed
                .verify_with_key(&diff, stranger.public_key())
                .is_err()
        );
        assert!(signed.verify_with(&diff, &TrustStore::new()).is_err());
        let tamper: [fn(&mut QuantumSafeSignature); 4] = [
            |s| s.timestamp += 1,
            |s| s.algorithm = "ml-dsa-65".into(),
            |s| s.public_key_hash.push('0'),
            |s| {
                let last = s.signature.len() - 1;
                s.signature[last] ^= 1;
            },
        ];
        for change in tamper {
            let mut forged = signed.clone();
            change(&mut forged);
            assert!(forged.verify_with_key(&diff, key.public_key()).is_err());
            assert!(forged.verify_with(&diff, &trusted).is_err());
        }

        let classical =
            SigningKey::generate(legalis_crypto::sign::SignatureAlgorithm::Ed25519).unwrap();
        assert!(QuantumSafeSignature::sign_with_key(&diff, &classical, &clock).is_err());
    }

    #[test]
    #[allow(deprecated)]
    fn the_old_entry_points_claim_nothing() {
        let statute = create_test_statute("law", "Old");
        let diff = crate::diff(&statute, &statute).unwrap();
        for key in ["", "secret-key"] {
            let unsigned = QuantumSafeSignature::sign(&diff, key);
            assert!(unsigned.signature.is_empty());
            assert!(!unsigned.verify(&diff, &unsigned.public_key_hash));
        }
    }

    #[test]
    fn a_similar_statute_is_not_an_equal_one() {
        let differ = HybridQuantumDiffer::new(QuantumSimilarityConfig::default(), true);
        let old = create_test_statute("law", &"All citizens are equal before the law. ".repeat(40));
        let new = create_test_statute("law", &format!("{}.", old.title));
        let similarity = differ.similarity(&old, &new).unwrap();
        assert!(similarity > 0.99 && similarity < 1.0, "{similarity}");
        assert_eq!(differ.diff(&old, &new).unwrap().changes.len(), 1);
        let plain = HybridQuantumDiffer::new(QuantumSimilarityConfig::default(), false);
        assert!(plain.similarity(&old, &new).is_none());
    }

    #[test]
    fn test_hybrid_quantum_differ() {
        let config = QuantumSimilarityConfig::default();
        let differ = HybridQuantumDiffer::new(config, true);

        let old = create_test_statute("law", "Old");
        let new = create_test_statute("law", "New");

        let result = differ.diff(&old, &new);
        assert!(result.is_ok());
    }

    #[test]
    fn samples_are_excerpts_from_everywhere() {
        let statute = create_test_statute("law", "民法");
        let text = shingles::text(&statute);
        assert_eq!(
            text,
            "effect/description: Test benefit\neffect/effect_type: Grant\n\
             id: law\ntitle: 民法\nversion: 1"
        );
        let mut rng = SimRng::seed_from_u64(1);
        let samples = random_sample(&statute, 2_000, &mut rng);
        assert!(samples.iter().all(|sample| text.contains(sample.as_str())));
        let different: std::collections::BTreeSet<&String> = samples.iter().collect();
        let windows: Vec<char> = text.chars().collect();
        let possible: std::collections::BTreeSet<String> =
            windows.windows(10).map(|w| w.iter().collect()).collect();
        assert_eq!(different.len(), possible.len());

        assert_eq!(
            quantum_random_sample(&statute, 5),
            quantum_random_sample(&statute, 5)
        );
        assert_eq!(excerpts("短い", 2, &mut rng), ["短い", "短い"]);
        assert!(quantum_random_sample(&statute, 0).is_empty());
    }

    #[test]
    fn test_batch_similarity_matrix() {
        let mut batch = QuantumBatchSimilarity::new(QuantumSimilarityConfig::default());

        let s1 = create_test_statute("law1", "Title1");
        let s2 = create_test_statute("law2", "Title2");
        let s3 = create_test_statute("law3", "Title3");

        let statutes = vec![s1, s2, s3];
        let matrix = batch.similarity_matrix(&statutes);

        assert_eq!(matrix.len(), 3);
        assert_eq!(matrix[0].len(), 3);
        assert_eq!(matrix[0][0], 1.0); // Self-similarity
        assert_eq!(matrix[1][2], matrix[2][1]);
        assert_eq!(batch.cache.len(), 3);
        assert_eq!(batch.similarity_matrix(&statutes), matrix);
        assert_eq!(batch.cache.len(), 3);
    }

    #[test]
    fn test_find_most_similar() {
        let mut batch = QuantumBatchSimilarity::new(QuantumSimilarityConfig::default());

        let query = create_test_statute("query", "Act on the housing of senior citizens");
        let candidates = vec![
            create_test_statute("law1", "Fishing quota"),
            create_test_statute("law2", "Act on housing for senior citizens"),
            create_test_statute("law3", "Road traffic"),
        ];

        assert_eq!(batch.find_most_similar(&query, &candidates), Some(1));
        assert_eq!(batch.find_most_similar(&query, &[]), None);
    }

    #[test]
    fn test_fingerprint_distance() {
        let s1 = create_test_statute("law", "Title1");
        let s2 = create_test_statute("law", "Title2");

        let fp1 = QuantumFingerprint::new(&s1, 64);
        let fp2 = QuantumFingerprint::new(&s2, 64);

        let distance = fp1.distance(&fp2);
        assert!((0.0..=1.0).contains(&distance));
        assert_eq!(fp1.distance(&fp1), 0.0);
    }

    #[test]
    fn fingerprints_that_say_nothing_are_refused() {
        let print = |size| QuantumFingerprint::new(&create_test_statute("law", "Title"), size);
        assert!(print(8).try_fidelity(&print(8)).is_ok());
        assert!(print(8).try_fidelity(&print(9)).is_err());
        assert!(print(0).try_fidelity(&print(0)).is_err());
        assert_eq!(print(0).fidelity(&print(0)), 0.0);
        let mut short = print(8);
        short.components.pop();
        assert!(print(8).try_fidelity(&short).is_err());
        assert!(short.try_fidelity(&print(8)).is_err());
        for component in [0.5, -1.0, f64::NAN, f64::INFINITY, 2f64.powi(48)] {
            let mut other = print(8);
            other.components[3] = component;
            assert!(other.is_legacy() && other.try_fidelity(&print(8)).is_err());
        }
    }

    #[test]
    fn a_fingerprint_survives_json() {
        let print = QuantumFingerprint::new(&create_test_statute("law", "Title"), 512);
        let json = serde_json::to_string(&print).unwrap();
        let read: QuantumFingerprint = serde_json::from_str(&json).unwrap();
        assert_eq!(read.components, print.components);
    }
}
