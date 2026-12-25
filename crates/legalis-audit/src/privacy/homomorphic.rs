//! Paillier encryption for privacy-preserving audit aggregation.
//!
//! An aggregator encrypts counts and sums over audit records under the
//! public key of a key holder; ciphertexts can be added and scaled without
//! the secret key, and only the key holder can decrypt the result.
//!
//! The scheme is Paillier (1999) as implemented by
//! `legalis_crypto::paillier`: a modulus of 3072 bits by default
//! (2048 at least), `g = n + 1`, a fresh random `r ∈ Z*_n` for every
//! encryption (equal values give different ciphertexts), CRT decryption
//! with a fault check, and a public bound on every ciphertext so that a sum
//! that could have wrapped the modulus is an error, never a wrong total.
//! Negative values are encoded modulo `n`.
//!
//! Security, from the foundation's documentation: semantically secure
//! against passive adversaries (decisional composite residuosity);
//! malleable by design and therefore without integrity (sign an encrypted
//! aggregate if tampering matters); NOT post-quantum (Shor's algorithm
//! factors `n`, so use it only for values whose confidentiality has a
//! limited lifetime); no constant-time claim.
//!
//! # Failures
//!
//! The 0.1.6 entry points return plain values. Where the real operation can
//! fail (no randomness for key generation or encryption, a ciphertext made
//! under another key), they carry the failure inside the returned key or
//! ciphertext, and every later use reports it as an error - most directly
//! the `try_*` siblings, which return it at once.
//! [`PrivateKey::decrypt`] has no error path and is deprecated in favour of
//! [`PrivateKey::try_decrypt`].
//!
//! # Serialized forms
//!
//! [`PublicKey`] serializes as `{"paillier_public_key": "<base64url>"}` (the
//! foundation's `LGPP` encoding) and [`Ciphertext`] as
//! `{"paillier_ciphertext": "<base64url>"}` (`LGPC`, which names the key it
//! was made under). The 0.1.6 forms (`{n, n_squared, g}` with the fixed
//! toy primes 67 and 71, `{value, n_squared}`) still deserialize, into a key
//! or ciphertext that refuses every operation: 0.1.6 encryption was
//! deterministic and trivially breakable.

use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::paillier::{
    Ciphertext as PaillierCiphertext, PaillierPublicKey, PaillierSecretKey,
};
use legalis_crypto::rand::SecureRandom;
use legalis_crypto::secret::SecretBytes;
use legalis_crypto::sign::PublicKeyId;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::HashMap;
use std::sync::Arc;

/// What [`PrivateKey::decrypt`] (deprecated) returns when decryption fails.
/// [`PublicKey::encrypt`] refuses this value, so it is never a real
/// plaintext of that entry point.
pub const DECRYPT_FAILED: i64 = i64::MIN;

const LEGACY_KEY: &str = "0.1.6 Paillier key (fixed primes 67 and 71, n = 4757): insecure, \
                          generate a new key";
const LEGACY_CIPHERTEXT: &str = "0.1.6 ciphertext under the insecure toy key: re-encrypt the \
                                 value under a new key";

fn unusable(reason: &str) -> AuditError {
    AuditError::InvalidRecord(format!("homomorphic encryption: {reason}"))
}

/// Homomorphic encryption key pair
#[derive(Clone)]
pub struct HomomorphicKeyPair {
    public_key: PublicKey,
    private_key: PrivateKey,
}

impl std::fmt::Debug for HomomorphicKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HomomorphicKeyPair")
            .field("public_key", &self.public_key)
            .finish_non_exhaustive()
    }
}

impl HomomorphicKeyPair {
    /// Generates a key pair with a 3072-bit modulus from the system CSPRNG.
    /// If no randomness is available, the pair refuses every operation;
    /// [`HomomorphicKeyPair::try_generate`] reports it immediately.
    pub fn generate() -> Self {
        match Self::try_generate() {
            Ok(pair) => pair,
            Err(e) => {
                tracing::warn!("Paillier key generation failed: {e}");
                let reason = format!("key generation failed: {e}");
                Self {
                    public_key: PublicKey {
                        state: KeyState::Unusable(reason.clone()),
                    },
                    private_key: PrivateKey {
                        state: KeyState::Unusable(reason),
                    },
                }
            }
        }
    }

    /// Generates a key pair with a 3072-bit modulus.
    ///
    /// # Errors
    ///
    /// The generation error (no randomness).
    pub fn try_generate() -> AuditResult<Self> {
        Ok(Self::from_secret_key(PaillierSecretKey::generate()?))
    }

    /// Generates a key pair with a modulus of exactly `modulus_bits` bits
    /// (even, 2048 to 8192) from `rng`.
    ///
    /// # Errors
    ///
    /// An unsupported size; no randomness.
    pub fn try_generate_with(rng: &mut dyn SecureRandom, modulus_bits: u32) -> AuditResult<Self> {
        Ok(Self::from_secret_key(PaillierSecretKey::generate_with(
            rng,
            modulus_bits,
        )?))
    }

    /// A key pair around an existing secret key.
    #[must_use]
    pub fn from_secret_key(secret: PaillierSecretKey) -> Self {
        let public = Arc::new(secret.public_key().clone());
        Self {
            public_key: PublicKey {
                state: KeyState::Ready(public),
            },
            private_key: PrivateKey {
                state: KeyState::Ready(Arc::new(secret)),
            },
        }
    }

    /// Parses the secret encoding of [`HomomorphicKeyPair::to_secret_bytes`].
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a malformed or unsupported key.
    pub fn from_secret_bytes(bytes: &[u8]) -> AuditResult<Self> {
        Ok(Self::from_secret_key(PaillierSecretKey::from_secret_bytes(
            bytes,
        )?))
    }

    /// The secret encoding (`LGPS`): whoever holds it can decrypt.
    ///
    /// # Errors
    ///
    /// When the pair is unusable, or the encoding fails.
    pub fn to_secret_bytes(&self) -> AuditResult<SecretBytes> {
        Ok(self.private_key.secret()?.to_secret_bytes()?)
    }

    /// Get the public key
    pub fn public_key(&self) -> &PublicKey {
        &self.public_key
    }

    /// Get the private key
    pub fn private_key(&self) -> &PrivateKey {
        &self.private_key
    }
}

#[derive(Clone)]
enum KeyState<K> {
    Ready(Arc<K>),
    Unusable(String),
}

/// Public key for homomorphic encryption
#[derive(Clone)]
pub struct PublicKey {
    state: KeyState<PaillierPublicKey>,
}

impl std::fmt::Debug for PublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.state {
            KeyState::Ready(key) => f
                .debug_struct("PublicKey")
                .field("modulus_bits", &key.modulus_bits())
                .field("key_id", &key.key_id())
                .finish(),
            KeyState::Unusable(reason) => f
                .debug_struct("PublicKey")
                .field("unusable", reason)
                .finish(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PublicKeyRepr {
    Current {
        paillier_public_key: String,
    },
    Legacy {
        #[allow(dead_code)]
        n: i64,
        #[allow(dead_code)]
        n_squared: i64,
        #[allow(dead_code)]
        g: i64,
    },
    Unusable {
        unusable: String,
    },
}

impl Serialize for PublicKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match &self.state {
            KeyState::Ready(key) => PublicKeyRepr::Current {
                paillier_public_key: legalis_crypto::encoding::base64url_encode(&key.to_bytes()),
            },
            KeyState::Unusable(reason) => PublicKeyRepr::Unusable {
                unusable: reason.clone(),
            },
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PublicKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state = match PublicKeyRepr::deserialize(deserializer)? {
            PublicKeyRepr::Current {
                paillier_public_key,
            } => {
                let bytes = legalis_crypto::encoding::base64url_decode(&paillier_public_key)
                    .map_err(serde::de::Error::custom)?;
                KeyState::Ready(Arc::new(
                    PaillierPublicKey::from_bytes(&bytes).map_err(serde::de::Error::custom)?,
                ))
            }
            PublicKeyRepr::Legacy { .. } => KeyState::Unusable(LEGACY_KEY.into()),
            PublicKeyRepr::Unusable { unusable } => KeyState::Unusable(unusable),
        };
        Ok(Self { state })
    }
}

impl PublicKey {
    fn key(&self) -> AuditResult<&PaillierPublicKey> {
        match &self.state {
            KeyState::Ready(key) => Ok(key),
            KeyState::Unusable(reason) => Err(unusable(reason)),
        }
    }

    /// The size of the modulus in bits.
    ///
    /// # Errors
    ///
    /// When the key is unusable (a 0.1.6 key, failed generation).
    pub fn modulus_bits(&self) -> AuditResult<u32> {
        Ok(self.key()?.modulus_bits())
    }

    /// The key id every ciphertext under this key carries.
    ///
    /// # Errors
    ///
    /// When the key is unusable.
    pub fn key_id(&self) -> AuditResult<PublicKeyId> {
        Ok(self.key()?.key_id())
    }

    fn lift(result: AuditResult<Ciphertext>) -> Ciphertext {
        result.unwrap_or_else(|e| {
            tracing::warn!("homomorphic operation failed: {e}");
            Ciphertext {
                state: CtState::Failed(e.to_string()),
            }
        })
    }

    /// Encrypts `plaintext` with fresh randomness.
    ///
    /// # Errors
    ///
    /// When the key is unusable or no randomness is available;
    /// [`DECRYPT_FAILED`] (`i64::MIN`) is refused.
    pub fn try_encrypt(&self, plaintext: i64) -> AuditResult<Ciphertext> {
        if plaintext == DECRYPT_FAILED {
            return Err(unusable("i64::MIN is reserved (DECRYPT_FAILED)"));
        }
        Ok(Ciphertext::ready(self.key()?.encrypt_i64(plaintext)?))
    }

    /// Encrypts a value (see [`PublicKey::try_encrypt`]; a failure is
    /// carried in the ciphertext and reported when it is used).
    pub fn encrypt(&self, plaintext: i64) -> Ciphertext {
        Self::lift(self.try_encrypt(plaintext))
    }

    /// Encrypts an `i128` (for sums that may exceed `i64`).
    ///
    /// # Errors
    ///
    /// As [`PublicKey::try_encrypt`].
    pub fn try_encrypt_i128(&self, plaintext: i128) -> AuditResult<Ciphertext> {
        Ok(Ciphertext::ready(self.key()?.encrypt_i128(plaintext)?))
    }

    /// Adds two ciphertexts (the plaintexts add).
    ///
    /// # Errors
    ///
    /// When the key is unusable, a ciphertext is failed, a 0.1.6 one or
    /// made under another key.
    pub fn try_add(&self, c1: &Ciphertext, c2: &Ciphertext) -> AuditResult<Ciphertext> {
        let key = self.key()?;
        let (a, b) = (c1.resolve(key)?, c2.resolve(key)?);
        Ok(Ciphertext::ready(key.add(&a, &b)?))
    }

    /// Add two ciphertexts homomorphically (see [`PublicKey::try_add`]; a
    /// failure is carried in the result).
    pub fn add(&self, c1: &Ciphertext, c2: &Ciphertext) -> Ciphertext {
        Self::lift(self.try_add(c1, c2))
    }

    /// Multiplies the plaintext of `c` by `constant`.
    ///
    /// # Errors
    ///
    /// As [`PublicKey::try_add`].
    pub fn try_multiply_constant(&self, c: &Ciphertext, constant: i64) -> AuditResult<Ciphertext> {
        let key = self.key()?;
        let a = c.resolve(key)?;
        Ok(Ciphertext::ready(key.mul_i128(&a, i128::from(constant))?))
    }

    /// Multiply ciphertext by a plaintext constant (see
    /// [`PublicKey::try_multiply_constant`]; a failure is carried in the
    /// result).
    pub fn multiply_constant(&self, c: &Ciphertext, constant: i64) -> Ciphertext {
        Self::lift(self.try_multiply_constant(c, constant))
    }
}

/// Private key for homomorphic decryption
#[derive(Clone)]
pub struct PrivateKey {
    state: KeyState<PaillierSecretKey>,
}

impl std::fmt::Debug for PrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.state {
            KeyState::Ready(_) => f.write_str("PrivateKey(<redacted>)"),
            KeyState::Unusable(reason) => f
                .debug_struct("PrivateKey")
                .field("unusable", reason)
                .finish(),
        }
    }
}

impl PrivateKey {
    fn secret(&self) -> AuditResult<&PaillierSecretKey> {
        match &self.state {
            KeyState::Ready(key) => Ok(key),
            KeyState::Unusable(reason) => Err(unusable(reason)),
        }
    }

    /// Decrypts `ciphertext` to an `i64`.
    ///
    /// # Errors
    ///
    /// When the key is unusable; the ciphertext is failed, a 0.1.6 one or
    /// made under another key; the plaintext may have wrapped the modulus;
    /// the value does not fit an `i64`.
    pub fn try_decrypt(&self, ciphertext: &Ciphertext) -> AuditResult<i64> {
        let secret = self.secret()?;
        let ct = ciphertext.resolve(secret.public_key())?;
        Ok(secret.decrypt(&ct)?.to_i64()?)
    }

    /// Decrypts `ciphertext` to an `i128`.
    ///
    /// # Errors
    ///
    /// As [`PrivateKey::try_decrypt`], with the `i128` range.
    pub fn try_decrypt_i128(&self, ciphertext: &Ciphertext) -> AuditResult<i128> {
        let secret = self.secret()?;
        let ct = ciphertext.resolve(secret.public_key())?;
        Ok(secret.decrypt(&ct)?.to_i128()?)
    }

    /// Decrypts a ciphertext, returning [`DECRYPT_FAILED`] when that fails
    /// (the error is logged).
    #[deprecated(
        since = "0.1.7",
        note = "it cannot report errors; use PrivateKey::try_decrypt"
    )]
    pub fn decrypt(&self, ciphertext: &Ciphertext) -> i64 {
        self.try_decrypt(ciphertext).unwrap_or_else(|e| {
            tracing::warn!("Paillier decryption failed: {e}");
            DECRYPT_FAILED
        })
    }
}

#[derive(Clone)]
enum CtState {
    Ready(PaillierCiphertext),
    /// Read from its serialized form; parsed against the key when used.
    Encoded(Vec<u8>),
    Failed(String),
}

/// Encrypted value
#[derive(Clone)]
pub struct Ciphertext {
    state: CtState,
}

impl std::fmt::Debug for Ciphertext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.state {
            CtState::Ready(ct) => f
                .debug_struct("Ciphertext")
                .field("key_id", &ct.key_id())
                .finish_non_exhaustive(),
            CtState::Encoded(bytes) => f
                .debug_struct("Ciphertext")
                .field("encoded_len", &bytes.len())
                .finish(),
            CtState::Failed(reason) => f
                .debug_struct("Ciphertext")
                .field("failed", reason)
                .finish(),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum CiphertextRepr {
    Current {
        paillier_ciphertext: String,
    },
    Legacy {
        #[allow(dead_code)]
        value: i64,
        #[allow(dead_code)]
        n_squared: i64,
    },
    Failed {
        failed: String,
    },
}

impl Serialize for Ciphertext {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let bytes = match &self.state {
            CtState::Ready(ct) => ct.to_bytes(),
            CtState::Encoded(bytes) => bytes.clone(),
            CtState::Failed(reason) => {
                return CiphertextRepr::Failed {
                    failed: reason.clone(),
                }
                .serialize(serializer);
            }
        };
        CiphertextRepr::Current {
            paillier_ciphertext: legalis_crypto::encoding::base64url_encode(&bytes),
        }
        .serialize(serializer)
    }
}

/// Largest encoded ciphertext accepted when deserializing (a ciphertext
/// under the largest accepted modulus, with its header and bound).
const MAX_CIPHERTEXT_BYTES: usize = 2 * 8192 / 8 + 1024;

impl<'de> Deserialize<'de> for Ciphertext {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state = match CiphertextRepr::deserialize(deserializer)? {
            CiphertextRepr::Current {
                paillier_ciphertext,
            } => {
                if paillier_ciphertext.len() > MAX_CIPHERTEXT_BYTES * 4 / 3 + 4 {
                    return Err(serde::de::Error::custom("Paillier ciphertext too long"));
                }
                CtState::Encoded(
                    legalis_crypto::encoding::base64url_decode(&paillier_ciphertext)
                        .map_err(serde::de::Error::custom)?,
                )
            }
            CiphertextRepr::Legacy { .. } => CtState::Failed(LEGACY_CIPHERTEXT.into()),
            CiphertextRepr::Failed { failed } => CtState::Failed(failed),
        };
        Ok(Self { state })
    }
}

impl Ciphertext {
    fn ready(ct: PaillierCiphertext) -> Self {
        Self {
            state: CtState::Ready(ct),
        }
    }

    /// The ciphertext under `key`.
    fn resolve(&self, key: &PaillierPublicKey) -> AuditResult<PaillierCiphertext> {
        let ct = match &self.state {
            CtState::Ready(ct) => ct.clone(),
            CtState::Encoded(bytes) => PaillierCiphertext::from_bytes(key, bytes)?,
            CtState::Failed(reason) => return Err(unusable(reason)),
        };
        if ct.key_id() != key.key_id() {
            return Err(unusable("the ciphertext was made under another key"));
        }
        Ok(ct)
    }

    /// The failure this ciphertext carries, if any (a failed operation or a
    /// 0.1.6 ciphertext).
    #[must_use]
    pub fn failure(&self) -> Option<&str> {
        match &self.state {
            CtState::Failed(reason) => Some(reason),
            _ => None,
        }
    }
}

/// Homomorphic aggregator for audit records
pub struct HomomorphicAggregator {
    keypair: HomomorphicKeyPair,
}

impl std::fmt::Debug for HomomorphicAggregator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HomomorphicAggregator")
            .field("keypair", &self.keypair)
            .finish()
    }
}

impl HomomorphicAggregator {
    /// Create a new homomorphic aggregator with a fresh 3072-bit key pair
    /// (see [`HomomorphicKeyPair::generate`]).
    pub fn new() -> Self {
        Self {
            keypair: HomomorphicKeyPair::generate(),
        }
    }

    /// Like [`HomomorphicAggregator::new`], reporting a key-generation
    /// failure.
    ///
    /// # Errors
    ///
    /// The generation error.
    pub fn try_new() -> AuditResult<Self> {
        Ok(Self {
            keypair: HomomorphicKeyPair::try_generate()?,
        })
    }

    /// Create with a specific key pair
    pub fn with_keypair(keypair: HomomorphicKeyPair) -> Self {
        Self { keypair }
    }

    /// Get the public key for sharing
    pub fn public_key(&self) -> &PublicKey {
        self.keypair.public_key()
    }

    /// Encrypts the number of `records` that satisfy `predicate` (one
    /// encryption with fresh randomness).
    ///
    /// # Errors
    ///
    /// The encryption errors.
    pub fn try_encrypted_count<F>(
        &self,
        records: &[AuditRecord],
        predicate: F,
    ) -> AuditResult<EncryptedAggregation>
    where
        F: Fn(&AuditRecord) -> bool,
    {
        let count = records.iter().filter(|r| predicate(r)).count();
        let count = i128::try_from(count).map_err(|_| unusable("count too large"))?;
        Ok(EncryptedAggregation {
            ciphertext: self.keypair.public_key().try_encrypt_i128(count)?,
            operation: AggregationType::Count,
            record_count: records.len(),
        })
    }

    /// Encrypt and aggregate count of records matching a condition (see
    /// [`HomomorphicAggregator::try_encrypted_count`]; a failure is carried
    /// in the ciphertext).
    pub fn encrypted_count<F>(&self, records: &[AuditRecord], predicate: F) -> EncryptedAggregation
    where
        F: Fn(&AuditRecord) -> bool,
    {
        self.try_encrypted_count(records, predicate)
            .unwrap_or_else(|e| failed_aggregation(e, AggregationType::Count, records.len()))
    }

    /// Encrypts the sum of `extractor` over `records` (exact, in `i128`).
    ///
    /// # Errors
    ///
    /// The encryption errors; a sum outside `i128`.
    pub fn try_encrypted_sum<F>(
        &self,
        records: &[AuditRecord],
        extractor: F,
    ) -> AuditResult<EncryptedAggregation>
    where
        F: Fn(&AuditRecord) -> i64,
    {
        let mut sum: i128 = 0;
        for record in records {
            sum = sum
                .checked_add(i128::from(extractor(record)))
                .ok_or_else(|| unusable("sum overflows i128"))?;
        }
        Ok(EncryptedAggregation {
            ciphertext: self.keypair.public_key().try_encrypt_i128(sum)?,
            operation: AggregationType::Sum,
            record_count: records.len(),
        })
    }

    /// Encrypt and aggregate sum of extracted values (see
    /// [`HomomorphicAggregator::try_encrypted_sum`]; a failure is carried in
    /// the ciphertext).
    pub fn encrypted_sum<F>(&self, records: &[AuditRecord], extractor: F) -> EncryptedAggregation
    where
        F: Fn(&AuditRecord) -> i64,
    {
        self.try_encrypted_sum(records, extractor)
            .unwrap_or_else(|e| failed_aggregation(e, AggregationType::Sum, records.len()))
    }

    /// Decrypts an encrypted aggregation.
    ///
    /// # Errors
    ///
    /// The errors of [`PrivateKey::try_decrypt`] (a ciphertext under
    /// another key, a failed or 0.1.6 ciphertext, a value outside `i64`).
    pub fn decrypt(&self, aggregation: &EncryptedAggregation) -> AuditResult<i64> {
        self.keypair
            .private_key()
            .try_decrypt(&aggregation.ciphertext)
    }

    /// Adds several encrypted aggregations.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty list; the errors of
    /// [`PublicKey::try_add`] (another key, a failed ciphertext).
    pub fn combine(
        &self,
        aggregations: &[EncryptedAggregation],
    ) -> AuditResult<EncryptedAggregation> {
        let Some((first, rest)) = aggregations.split_first() else {
            return Err(AuditError::InvalidRecord(
                "No aggregations to combine".to_string(),
            ));
        };
        let pub_key = self.keypair.public_key();
        let mut combined = pub_key.try_multiply_constant(&first.ciphertext, 1)?;
        let mut total_records = first.record_count;
        for agg in rest {
            combined = pub_key.try_add(&combined, &agg.ciphertext)?;
            total_records = total_records.saturating_add(agg.record_count);
        }
        Ok(EncryptedAggregation {
            ciphertext: combined,
            operation: AggregationType::Combined,
            record_count: total_records,
        })
    }

    /// Create encrypted histogram buckets (one encrypted count per key).
    pub fn encrypted_histogram<F, K>(
        &self,
        records: &[AuditRecord],
        extractor: F,
    ) -> HashMap<K, EncryptedAggregation>
    where
        F: Fn(&AuditRecord) -> K,
        K: Eq + std::hash::Hash + Clone,
    {
        let mut buckets: HashMap<K, usize> = HashMap::new();
        for record in records {
            *buckets.entry(extractor(record)).or_default() += 1;
        }
        buckets
            .into_iter()
            .map(|(key, count)| {
                let aggregation = i128::try_from(count)
                    .map_err(|_| unusable("count too large"))
                    .and_then(|c| self.keypair.public_key().try_encrypt_i128(c))
                    .map(|ciphertext| EncryptedAggregation {
                        ciphertext,
                        operation: AggregationType::Count,
                        record_count: count,
                    })
                    .unwrap_or_else(|e| failed_aggregation(e, AggregationType::Count, count));
                (key, aggregation)
            })
            .collect()
    }
}

fn failed_aggregation(
    error: AuditError,
    operation: AggregationType,
    record_count: usize,
) -> EncryptedAggregation {
    tracing::warn!("homomorphic aggregation failed: {error}");
    EncryptedAggregation {
        ciphertext: Ciphertext {
            state: CtState::Failed(error.to_string()),
        },
        operation,
        record_count,
    }
}

impl Default for HomomorphicAggregator {
    fn default() -> Self {
        Self::new()
    }
}

/// Encrypted aggregation result
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EncryptedAggregation {
    pub ciphertext: Ciphertext,
    pub operation: AggregationType,
    pub record_count: usize,
}

/// Type of aggregation operation
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub enum AggregationType {
    Count,
    Sum,
    Average,
    Combined,
}

#[cfg(test)]
mod tests;
