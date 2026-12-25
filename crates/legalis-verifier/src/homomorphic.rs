//! Encrypted statutes: sealed storage of a whole statute, and evaluation of
//! a statute whose thresholds are encrypted.
//!
//! # Sealed statutes ([`EncryptedStatute::seal`] / [`EncryptedStatute::open`])
//!
//! The statute's JSON (serde_json, exact for every integer) is sealed in a legalis-crypto
//! AEAD envelope (XChaCha20-Poly1305 by default) under a caller key, with
//! associated data [`ENCRYPTED_STATUTE_DOMAIN`]; its id is sealed separately
//! under [`ENCRYPTED_STATUTE_ID_DOMAIN`] so that it can be read without the
//! statute. The associated data of the statute also contains the sealed id
//! (its bytes, with their random nonce), so the two halves open only
//! together: the id of one sealing and the data of another, even of the same
//! statute under the same key, are refused. Replacing the *whole* object by
//! an older one is not detected; keep a version or digest elsewhere when
//! that matters. `public_params`
//! records the format version, the AEAD algorithm and the key id. Nothing can
//! be computed on a sealed statute: it is storage, not homomorphic
//! encryption.
//!
//! # Encrypted thresholds ([`EncryptedConditions`])
//!
//! For evaluation on encrypted data, the statute owner encrypts the
//! constants of the statute's age and income comparisons with its own
//! Paillier public key ([`legalis_crypto::paillier`]). The structure (which
//! fact each comparison reads, its operator, how comparisons combine, the
//! exceptions) stays public; the thresholds are hidden. An evaluator who
//! knows a subject's facts but not the thresholds computes, for each
//! comparison, the ciphertext of a blinded difference
//! `r·d + s` (`r` uniform in [1, 2³²], `s` uniform in [0, r), fresh for every
//! value, then re-randomised), where `d ≥ 0` exactly when the comparison
//! holds:
//!
//! | Operator | d |
//! |---|---|
//! | `x ≥ k` | `x − k` |
//! | `x > k` | `x − k − 1` |
//! | `x ≤ k` | `k − x` |
//! | `x < k` | `k − x − 1` |
//! | `x = k`, `x ≠ k` | both `x − k` and `k − x` |
//!
//! Since `d ≥ 0 ⇒ r·d + s ≥ 0` and `d ≤ −1 ⇒ r·d + s ≤ s − r < 0`, the sign
//! of the decrypted value is the comparison's truth value. Only the holder
//! of the Paillier secret key can decrypt; [`decrypt_verdict`] combines the
//! signs through the public structure into the statute's applicability.
//!
//! Who learns what: the evaluator learns nothing about the thresholds
//! (semantic security of Paillier). The key holder learns the subject's
//! verdict **and the truth value of every comparison**, plus the blinded
//! magnitudes, which hide `|d|` only up to the random factor `r` (they are
//! not information-theoretically hiding). The evaluator's facts are not
//! hidden from itself, and the evaluator is trusted to compute honestly:
//! Paillier is malleable and nothing here proves the computation. Paillier
//! is **not post-quantum**: ciphertexts recorded today can be decrypted once
//! the modulus can be factored.
//!
//! The applicability translation is the one of the multi-party evaluator
//! ([`crate::multiparty`]): age and income comparisons with `And`, `Or` and
//! `Not`; other condition kinds are [`VerifierError::Unsupported`].

use std::collections::HashMap;

use chrono::NaiveDate;
use legalis_core::{ComparisonOp, Statute};
use legalis_crypto::aead::{self, Envelope, KeyId, SymmetricKey};
use legalis_crypto::paillier::{Ciphertext, PaillierPublicKey, PaillierSecretKey};
use legalis_crypto::rand::SecureRandom;

use crate::error::VerifierError;
use crate::private_eval::{self, Attribute, Comparison, MAX_LEAVES, Program, Step};
use crate::{EncryptedStatute, EncryptedVerificationResult};

/// The `scheme` of a statute sealed by [`EncryptedStatute::seal`].
pub const ENCRYPTED_STATUTE_SCHEME: &str = "legalis-aead-envelope/v1";
/// The `scheme` of the 0.1.6 encryption (XOR with a discarded random key:
/// nobody can decrypt it).
pub const LEGACY_XOR_SCHEME: &str = "Simplified-XOR";
/// The `scheme` of an [`EncryptedStatute::new`] result, which holds no
/// ciphertext.
pub const UNENCRYPTED_SCHEME: &str = "none";
/// The associated data of the sealed statute, followed there by a zero byte
/// and the sealed id.
pub const ENCRYPTED_STATUTE_DOMAIN: &str = "legalis/verifier/encrypted-statute/v2";
/// The associated data of the sealed statute id.
pub const ENCRYPTED_STATUTE_ID_DOMAIN: &str = "legalis/verifier/encrypted-statute-id/v2";
/// The format version recorded in `public_params`. Version 1 (drafts of
/// 0.1.7, never released) did not bind the two halves together and is
/// refused.
pub const ENCRYPTED_STATUTE_FORMAT_VERSION: u32 = 2;
/// The `scheme` of the results of [`EncryptedConditions::evaluate`].
pub const BLINDED_COMPARISON_SCHEME: &str = "paillier-blinded-comparison/v1";

/// `public_params` key of the format version.
pub const PARAM_FORMAT_VERSION: &str = "format_version";
/// `public_params` key of the AEAD algorithm.
pub const PARAM_ALGORITHM: &str = "aead";
/// `public_params` key of the key id.
pub const PARAM_KEY_ID: &str = "key_id";

const CONDITIONS_MAGIC: &[u8; 4] = b"LGHC";
const RESULT_MAGIC: &[u8; 4] = b"LGHR";
const ENCODING_VERSION: u8 = 1;
/// The largest encoding [`EncryptedConditions::from_bytes`] and
/// [`decrypt_verdict`] read.
pub const MAX_ENCODING_LEN: usize = 64 * 1024 * 1024;
const MAX_STEPS: usize = 4 * MAX_LEAVES + 8;
const BLIND_BITS: u32 = 32;

/// The associated data of the statute sealed together with `encrypted_id`.
fn data_aad(encrypted_id: &[u8]) -> Vec<u8> {
    let mut aad = ENCRYPTED_STATUTE_DOMAIN.as_bytes().to_vec();
    aad.push(0);
    aad.extend_from_slice(encrypted_id);
    aad
}

impl EncryptedStatute {
    /// Seals `statute` under `key` (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`VerifierError::Crypto`] when the statute cannot be canonicalised or
    /// sealing fails.
    pub fn seal(
        statute: &Statute,
        key: &SymmetricKey,
        key_id: &KeyId,
    ) -> Result<Self, VerifierError> {
        // serde_json, not RFC 8785: canonical JSON writes numbers as IEEE
        // doubles, which would change thresholds above 2^53.
        let data = serde_json::to_vec(statute)
            .map_err(|e| VerifierError::invalid_input(format!("statute: {e}")))?;
        let encrypted_id = aead::seal(
            key,
            key_id,
            statute.id.as_bytes(),
            ENCRYPTED_STATUTE_ID_DOMAIN.as_bytes(),
        )?
        .to_bytes();
        let data_envelope = aead::seal(key, key_id, &data, &data_aad(&encrypted_id))?;
        let mut public_params = HashMap::new();
        public_params.insert(
            PARAM_FORMAT_VERSION.to_string(),
            ENCRYPTED_STATUTE_FORMAT_VERSION.to_string(),
        );
        public_params.insert(
            PARAM_ALGORITHM.to_string(),
            format!("{:?}", key.algorithm()),
        );
        public_params.insert(PARAM_KEY_ID.to_string(), key_id.to_string());
        Ok(Self {
            encrypted_id,
            encrypted_data: data_envelope.to_bytes(),
            scheme: ENCRYPTED_STATUTE_SCHEME.to_string(),
            public_params,
        })
    }

    /// Whether this holds a sealed statute that [`EncryptedStatute::open`]
    /// can try to open.
    #[must_use]
    pub fn is_sealed(&self) -> bool {
        self.scheme == ENCRYPTED_STATUTE_SCHEME && !self.encrypted_data.is_empty()
    }

    fn key_id(&self) -> Result<KeyId, VerifierError> {
        let text = self
            .public_params
            .get(PARAM_KEY_ID)
            .ok_or_else(|| VerifierError::invalid_input("the sealed statute names no key id"))?;
        Ok(KeyId::new(text.as_str())?)
    }

    fn check_scheme(&self) -> Result<(), VerifierError> {
        match self.scheme.as_str() {
            ENCRYPTED_STATUTE_SCHEME => {}
            LEGACY_XOR_SCHEME => {
                return Err(VerifierError::unsupported(
                    "a 0.1.6 Simplified-XOR statute cannot be opened: its key was discarded",
                ));
            }
            UNENCRYPTED_SCHEME => {
                return Err(VerifierError::invalid_input(
                    "this EncryptedStatute holds no ciphertext (made by EncryptedStatute::new)",
                ));
            }
            other => {
                return Err(VerifierError::unsupported(format!(
                    "encrypted statute scheme {other:?}"
                )));
            }
        }
        match self.public_params.get(PARAM_FORMAT_VERSION) {
            Some(v) if *v == ENCRYPTED_STATUTE_FORMAT_VERSION.to_string() => Ok(()),
            other => Err(VerifierError::unsupported(format!(
                "encrypted statute format version {other:?}"
            ))),
        }
    }

    /// The statute id, opened with `key`.
    ///
    /// # Errors
    ///
    /// As [`EncryptedStatute::open`].
    pub fn open_id(&self, key: &SymmetricKey) -> Result<String, VerifierError> {
        self.check_scheme()?;
        let envelope = Envelope::from_bytes(&self.encrypted_id)?;
        let bytes = aead::open(
            key,
            &self.key_id()?,
            &envelope,
            ENCRYPTED_STATUTE_ID_DOMAIN.as_bytes(),
        )?;
        String::from_utf8(bytes)
            .map_err(|_| VerifierError::invalid_input("the sealed statute id is not UTF-8"))
    }

    /// Opens the sealed statute with `key`.
    ///
    /// # Errors
    ///
    /// [`VerifierError::Unsupported`] for the 0.1.6 XOR form (unrecoverable)
    /// and unknown schemes or versions; [`VerifierError::InvalidInput`] for
    /// an object made by [`EncryptedStatute::new`], a missing key id, a
    /// statute that does not parse, or a sealed id that is not the sealed
    /// statute's; [`VerifierError::Crypto`] for another key, edited bytes
    /// (authentication fails) or malformed envelopes.
    pub fn open(&self, key: &SymmetricKey) -> Result<Statute, VerifierError> {
        self.check_scheme()?;
        let id = self.open_id(key)?;
        let envelope = Envelope::from_bytes(&self.encrypted_data)?;
        let bytes = aead::open(
            key,
            &self.key_id()?,
            &envelope,
            &data_aad(&self.encrypted_id),
        )?;
        let statute: Statute = serde_json::from_slice(&bytes)
            .map_err(|e| VerifierError::invalid_input(format!("sealed statute: {e}")))?;
        if statute.id != id {
            return Err(VerifierError::invalid_input(
                "the sealed id and the sealed statute do not belong together",
            ));
        }
        Ok(statute)
    }
}

/// The facts of a subject that an evaluator knows (in plain text).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SubjectFacts {
    /// The subject's age in years.
    pub age: Option<u32>,
    /// The subject's income.
    pub income: Option<u64>,
}

impl SubjectFacts {
    /// Facts with an age and an income.
    #[must_use]
    pub fn new(age: Option<u32>, income: Option<u64>) -> Self {
        Self { age, income }
    }

    fn get(&self, attribute: Attribute) -> Option<u64> {
        match attribute {
            Attribute::Age => self.age.map(u64::from),
            Attribute::Income => self.income,
        }
    }
}

/// A statute's applicability with encrypted thresholds (see the
/// [module documentation](self)).
#[derive(Clone)]
pub struct EncryptedConditions {
    public_key: PaillierPublicKey,
    comparisons: Vec<(Attribute, ComparisonOp)>,
    thresholds: Vec<Ciphertext>,
    steps: Vec<Step>,
}

impl std::fmt::Debug for EncryptedConditions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EncryptedConditions")
            .field("key_id", &self.public_key.key_id().to_string())
            .field("comparisons", &self.comparisons.len())
            .field("steps", &self.steps.len())
            .finish()
    }
}

fn number_of_values(op: ComparisonOp) -> usize {
    match op {
        ComparisonOp::Equal | ComparisonOp::NotEqual => 2,
        _ => 1,
    }
}

impl EncryptedConditions {
    /// Encrypts the thresholds of `statute`'s applicability on `as_of` under
    /// `public_key` (the statute owner's key), drawing the encryption
    /// randomness from `rng`.
    ///
    /// # Errors
    ///
    /// As the multi-party evaluator's translation:
    /// [`VerifierError::Unsupported`] for condition kinds other than Age,
    /// Income, And, Or and Not; [`VerifierError::InvalidInput`] for a period
    /// of validity without `as_of`; [`VerifierError::Crypto`] when
    /// encryption fails.
    pub fn encrypt(
        statute: &Statute,
        as_of: Option<NaiveDate>,
        public_key: &PaillierPublicKey,
        rng: &mut dyn SecureRandom,
    ) -> Result<Self, VerifierError> {
        let program = private_eval::compile(statute, as_of)?;
        let mut thresholds = Vec::with_capacity(program.leaves.len());
        for comparison in &program.leaves {
            thresholds.push(public_key.encrypt_i128_with(rng, i128::from(comparison.value))?);
        }
        Ok(Self {
            public_key: public_key.clone(),
            comparisons: program.leaves.iter().map(|c| (c.attribute, c.op)).collect(),
            thresholds,
            steps: program.steps,
        })
    }

    /// The public key the thresholds are encrypted under.
    pub fn public_key(&self) -> &PaillierPublicKey {
        &self.public_key
    }

    /// The program without thresholds (all constants 0): the public
    /// structure.
    fn skeleton(&self) -> Program {
        Program {
            leaves: self
                .comparisons
                .iter()
                .map(|&(attribute, op)| Comparison {
                    attribute,
                    op,
                    value: 0,
                })
                .collect(),
            steps: self.steps.clone(),
        }
    }

    /// The blinded encrypted differences for the subject `facts` (see the
    /// [module documentation](self)): computed without the secret key.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when a fact a comparison reads is
    /// missing (the answer would be undetermined);
    /// [`VerifierError::Crypto`] when randomness or the ciphertext
    /// arithmetic fails.
    pub fn evaluate(
        &self,
        facts: &SubjectFacts,
        rng: &mut dyn SecureRandom,
    ) -> Result<EncryptedVerificationResult, VerifierError> {
        let pk = &self.public_key;
        let mut values = Vec::new();
        for (&(attribute, op), threshold) in self.comparisons.iter().zip(&self.thresholds) {
            let x = i128::from(facts.get(attribute).ok_or_else(|| {
                VerifierError::invalid_input(format!(
                    "the subject's {} is not known: the comparison is undetermined",
                    attribute.name()
                ))
            })?);
            // Enc(x - k - c) and Enc(k - x - c).
            let x_minus_k = |c: i128| -> Result<Ciphertext, VerifierError> {
                let negated = pk.mul_i128(threshold, -1)?;
                Ok(pk.add_i128(&negated, x - c)?)
            };
            let k_minus_x = |c: i128| -> Result<Ciphertext, VerifierError> {
                Ok(pk.add_i128(threshold, -(x + c))?)
            };
            let differences = match op {
                ComparisonOp::GreaterOrEqual => vec![x_minus_k(0)?],
                ComparisonOp::GreaterThan => vec![x_minus_k(1)?],
                ComparisonOp::LessOrEqual => vec![k_minus_x(0)?],
                ComparisonOp::LessThan => vec![k_minus_x(1)?],
                ComparisonOp::Equal | ComparisonOp::NotEqual => vec![x_minus_k(0)?, k_minus_x(0)?],
            };
            for difference in differences {
                values.push(blind(pk, &difference, rng)?);
            }
        }
        let mut encoded = Vec::new();
        encoded.extend_from_slice(RESULT_MAGIC);
        encoded.push(ENCODING_VERSION);
        put_u32(&mut encoded, values.len())?;
        for value in &values {
            put_bytes(&mut encoded, &value.to_bytes())?;
        }
        Ok(EncryptedVerificationResult {
            encrypted_result: encoded,
            scheme: BLINDED_COMPARISON_SCHEME.to_string(),
        })
    }

    /// The versioned byte encoding: magic `LGHC`, version 1, the public
    /// key, then the comparisons (fact, operator, threshold ciphertext) and
    /// the steps of the public structure. Lengths are `u32` big-endian.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] when a length exceeds `u32`.
    pub fn to_bytes(&self) -> Result<Vec<u8>, VerifierError> {
        let mut out = Vec::new();
        out.extend_from_slice(CONDITIONS_MAGIC);
        out.push(ENCODING_VERSION);
        put_bytes(&mut out, &self.public_key.to_bytes())?;
        put_u32(&mut out, self.comparisons.len())?;
        for (&(attribute, op), threshold) in self.comparisons.iter().zip(&self.thresholds) {
            out.push(attribute.code());
            out.push(private_eval::op_code(op));
            put_bytes(&mut out, &threshold.to_bytes())?;
        }
        put_u32(&mut out, self.steps.len())?;
        for step in &self.steps {
            match *step {
                Step::Leaf(i) => {
                    out.push(1);
                    put_u32(&mut out, i)?;
                }
                Step::Const(b) => {
                    out.push(2);
                    out.push(u8::from(b));
                }
                Step::And => out.push(3),
                Step::Or => out.push(4),
                Step::Not => out.push(5),
            }
        }
        Ok(out)
    }

    /// Reads [`EncryptedConditions::to_bytes`]. Never panics; refuses
    /// trailing bytes, unknown codes, out-of-range indices and malformed
    /// programs.
    ///
    /// # Errors
    ///
    /// [`VerifierError::InvalidInput`] or [`VerifierError::Crypto`] for
    /// malformed input.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VerifierError> {
        if bytes.len() > MAX_ENCODING_LEN {
            return Err(VerifierError::invalid_input(
                "encrypted conditions too long",
            ));
        }
        let mut r = Reader::new(bytes);
        r.magic(CONDITIONS_MAGIC)?;
        let public_key = PaillierPublicKey::from_bytes(r.bytes()?)?;
        let count = r.count(MAX_LEAVES)?;
        let mut comparisons = Vec::with_capacity(count);
        let mut thresholds = Vec::with_capacity(count);
        for _ in 0..count {
            let attribute = Attribute::from_code(r.u8()?)
                .ok_or_else(|| VerifierError::invalid_input("unknown fact code"))?;
            let op = private_eval::op_from_code(r.u8()?)
                .ok_or_else(|| VerifierError::invalid_input("unknown operator code"))?;
            comparisons.push((attribute, op));
            thresholds.push(Ciphertext::from_bytes(&public_key, r.bytes()?)?);
        }
        let step_count = r.count(MAX_STEPS)?;
        let mut steps = Vec::with_capacity(step_count);
        for _ in 0..step_count {
            steps.push(match r.u8()? {
                1 => Step::Leaf(r.u32()? as usize),
                2 => match r.u8()? {
                    0 => Step::Const(false),
                    1 => Step::Const(true),
                    _ => return Err(VerifierError::invalid_input("bad constant")),
                },
                3 => Step::And,
                4 => Step::Or,
                5 => Step::Not,
                _ => return Err(VerifierError::invalid_input("unknown step code")),
            });
        }
        r.end()?;
        let conditions = Self {
            public_key,
            comparisons,
            thresholds,
            steps,
        };
        // The structure must be a well-formed program.
        let skeleton = conditions.skeleton();
        skeleton.evaluate(&vec![false; skeleton.leaves.len()])?;
        Ok(conditions)
    }
}

/// `Enc(r·d + s)` for a fresh `r ∈ [1, 2³²]` and `s ∈ [0, r)`, re-randomised.
fn blind(
    pk: &PaillierPublicKey,
    difference: &Ciphertext,
    rng: &mut dyn SecureRandom,
) -> Result<Ciphertext, VerifierError> {
    let mut buf = [0u8; 8];
    rng.fill_bytes(&mut buf)?;
    let r = 1 + (u64::from_be_bytes(buf) % (1u64 << BLIND_BITS));
    rng.fill_bytes(&mut buf)?;
    let s = u64::from_be_bytes(buf) % r;
    let scaled = pk.mul_i128(difference, i128::from(r))?;
    let shifted = pk.add_i128(&scaled, i128::from(s))?;
    Ok(pk.rerandomize_with(rng, &shifted)?)
}

/// Decrypts an [`EncryptedConditions::evaluate`] result with the statute
/// owner's secret key and returns whether the statute applies.
///
/// # Errors
///
/// [`VerifierError::InvalidInput`] for another scheme, a malformed or
/// truncated encoding, or a number of values that does not fit the
/// conditions; [`VerifierError::Crypto`] for a secret key that is not the
/// conditions' key, ciphertexts under another key, or a decryption failure.
pub fn decrypt_verdict(
    secret_key: &PaillierSecretKey,
    conditions: &EncryptedConditions,
    result: &EncryptedVerificationResult,
) -> Result<bool, VerifierError> {
    if result.scheme != BLINDED_COMPARISON_SCHEME {
        return Err(VerifierError::invalid_input(format!(
            "result scheme {:?} is not {BLINDED_COMPARISON_SCHEME:?}",
            result.scheme
        )));
    }
    if secret_key.public_key().key_id() != conditions.public_key.key_id() {
        return Err(VerifierError::Crypto(
            "the secret key is not the key of the encrypted conditions".to_string(),
        ));
    }
    let bytes = &result.encrypted_result;
    if bytes.len() > MAX_ENCODING_LEN {
        return Err(VerifierError::invalid_input("encrypted result too long"));
    }
    let expected: usize = conditions
        .comparisons
        .iter()
        .map(|&(_, op)| number_of_values(op))
        .sum();
    let mut r = Reader::new(bytes);
    r.magic(RESULT_MAGIC)?;
    let count = r.count(2 * MAX_LEAVES)?;
    if count != expected {
        return Err(VerifierError::invalid_input(format!(
            "{count} encrypted values for {expected} expected"
        )));
    }
    let mut signs = Vec::with_capacity(count);
    for _ in 0..count {
        let ciphertext = Ciphertext::from_bytes(&conditions.public_key, r.bytes()?)?;
        let value = secret_key.decrypt(&ciphertext)?.to_i128()?;
        signs.push(value >= 0);
    }
    r.end()?;
    let mut truths = Vec::with_capacity(conditions.comparisons.len());
    let mut next = signs.iter();
    for &(_, op) in &conditions.comparisons {
        let mut take = || {
            next.next()
                .copied()
                .ok_or_else(|| VerifierError::invalid_input("missing encrypted value"))
        };
        truths.push(match op {
            ComparisonOp::Equal => take()? & take()?,
            ComparisonOp::NotEqual => !(take()? & take()?),
            _ => take()?,
        });
    }
    conditions.skeleton().evaluate(&truths)
}

fn put_u32(out: &mut Vec<u8>, n: usize) -> Result<(), VerifierError> {
    let n = u32::try_from(n).map_err(|_| VerifierError::invalid_input("length above u32"))?;
    out.extend_from_slice(&n.to_be_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), VerifierError> {
    put_u32(out, bytes.len())?;
    out.extend_from_slice(bytes);
    Ok(())
}

/// A bounded reader of the encodings above.
struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], VerifierError> {
        let end = self
            .at
            .checked_add(n)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| VerifierError::invalid_input("truncated encoding"))?;
        let slice = self
            .bytes
            .get(self.at..end)
            .ok_or_else(|| VerifierError::invalid_input("truncated encoding"))?;
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, VerifierError> {
        Ok(self.take(1)?.first().copied().unwrap_or(0))
    }

    fn u32(&mut self) -> Result<u32, VerifierError> {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(self.take(4)?);
        Ok(u32::from_be_bytes(buf))
    }

    fn count(&mut self, max: usize) -> Result<usize, VerifierError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(VerifierError::invalid_input(format!(
                "count {n} above the limit {max}"
            )));
        }
        Ok(n)
    }

    fn bytes(&mut self) -> Result<&'a [u8], VerifierError> {
        let n = self.u32()? as usize;
        self.take(n)
    }

    fn magic(&mut self, magic: &[u8; 4]) -> Result<(), VerifierError> {
        if self.take(4)? != magic {
            return Err(VerifierError::invalid_input("wrong magic"));
        }
        if self.u8()? != ENCODING_VERSION {
            return Err(VerifierError::unsupported("encoding version"));
        }
        Ok(())
    }

    fn end(&self) -> Result<(), VerifierError> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(VerifierError::invalid_input("trailing bytes"))
        }
    }
}

#[cfg(test)]
mod tests;
