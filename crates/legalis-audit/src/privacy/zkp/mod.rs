//! Proofs about an audit trail that do not reveal the records.
//!
//! An operator who keeps an audit trail often has to show a regulator or an
//! auditor *something* about it - that a decision was recorded, that the
//! trail is intact, that few decisions were overridden - without handing
//! over the decisions themselves. This module makes such proofs.
//!
//! [`ZkProofGenerator`] holds the operator's signing key
//! (`legalis_crypto::sign::SigningKey`, hybrid Ed25519 + ML-DSA-65 by
//! default); [`ZkProofVerifier`] holds the operator's public key, pinned by
//! the verifier. Every proof is bound to that key: a proof made under any
//! other key, or edited after it was made, does not verify.
//!
//! # What each proof shows, and how
//!
//! | [`ProofType`] | Made by | A verified proof means |
//! |---|---|---|
//! | `IntegrityProof` | [`ZkProofGenerator::prove_integrity`] | the key holder checked that the given records form an intact hash chain (every record hash and every link, see [`crate::chain`]) and committed to them in a Merkle root; signed attestation |
//! | `RecordExistence` | [`ZkProofGenerator::prove_record_in_trail`], [`ZkProofGenerator::prove_record_existence`] | the record with this id and timestamp is a leaf of a trail whose root the key holder signed; the content stays hidden |
//! | `CountRangeProof` | [`ZkProofGenerator::prove_count_range`] | the key holder committed to a count, and that count lies in `[min_count, max_count]`; the count stays hidden (zero-knowledge range proof) |
//! | `AttributeMembership` | [`ZkProofGenerator::prove_attribute_membership`] | the key holder committed to a value that is one of the published set; which one stays hidden (zero-knowledge OR-proof) |
//! | `ComplianceProof` | [`ZkProofGenerator::prove_compliance_with`] | the counts of [`COMPLIANCE_ATTRIBUTES`] over the given records, committed by the key holder, satisfy the policy's predicate; the counts stay hidden |
//!
//! The count-range, membership and compliance proofs are real
//! zero-knowledge proofs: `legalis_crypto::zk` (Pedersen commitments in
//! ristretto255, sigma protocols, Bulletproofs range proofs) inside an
//! issuer-signed credential. They show that the *committed* values satisfy
//! the statement; that the committed values are the true ones is the
//! signer's word, as for any attestation.
//!
//! The integrity and existence proofs are **not** zero-knowledge proofs of
//! the chain's validity: proving "I know records whose SHA-256 chain is
//! intact" without showing them needs a general-purpose proof system, which
//! the Pure Rust foundations of this crate do not provide. They are signed
//! attestations plus Merkle inclusion proofs over *blinded* leaves: each
//! leaf commits to a record's hash with a 32-byte secret salt derived from
//! the operator's key, so neither the root nor an inclusion path reveals
//! anything about a record's content. The record id, timestamp, the number
//! of records and the first and last timestamps are public. The salt of
//! one record can be handed over later ([`ZkProofGenerator::record_opening`])
//! to show that a disclosed record is the one in the trail
//! ([`ZkProofVerifier::verify_record_opening`]).
//!
//! # Limits a relying party must know
//!
//! * **Replay.** A proof carries no verifier nonce: anyone who has seen it
//!   can show it again. It proves what the key holder signed, not who
//!   presents it.
//! * **Post-quantum.** The signatures are hybrid (Ed25519 + ML-DSA-65) and
//!   survive a quantum adversary. The zero-knowledge proofs do not: their
//!   soundness rests on discrete logarithms in ristretto255. Their privacy
//!   survives. See the security model of `legalis_crypto::zk`.
//! * **Public statement.** The statement itself - `min_count`, `max_count`,
//!   the value set, the policy id - is public by design and is
//!   authenticated: a verifier rebuilds the statement from
//!   `public_params` and checks the proof against it, so a changed
//!   parameter makes the proof fail. Callers check that those parameters
//!   are the ones they asked about, or use the `verify_*` methods that take
//!   the expected values.
//! * **Truncation.** An integrity proof covers the records that were given.
//!   It does not show that no newer records exist; anchor the chain head
//!   for that ([`crate::integrity::blockchain`]).
//!
//! # Encoding (format 2)
//!
//! The fields of [`ZkProof`] keep their 0.1.6 names. Every proof carries
//! `public_params["zkp_format"] = "legalis-audit-zkp/2"`; proofs without it
//! (0.1.6, which proved nothing) never verify. `commitment` holds the
//! public commitment (hex), `challenge` the SHA-256 (hex) of the public
//! statement, `response` the proof material (a signature, or a
//! `legalis_crypto::zk::Presentation` in unpadded base64url). For an
//! existence proof `challenge` is the Merkle inclusion path (hex digests,
//! comma-separated, empty for a trail of one record). The exact parameters
//! of each type are listed on the `prove_*` methods; a proof with any other
//! parameter does not verify.

mod attest;
mod trail;

#[cfg(test)]
mod tests;

use crate::{AuditError, AuditRecord, AuditResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::sign::{PublicKey, SigningKey, TrustStore, Validity};
use legalis_crypto::zk::Predicate;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::SystemTime;

pub use attest::{COMPLIANCE_ATTRIBUTES, MAX_COMPLIANCE_RECORDS, compliance_counts};
pub use trail::{MAX_TRAIL_RECORDS, RecordOpening};

/// The `public_params` key that names the proof format.
pub const ZKP_FORMAT_KEY: &str = "zkp_format";

/// The proof format written by this release.
pub const ZKP_FORMAT_V2: &str = "legalis-audit-zkp/2";

/// Default validity of the credentials behind count-range, membership and
/// compliance proofs: one year from the time of proving.
pub const DEFAULT_PROOF_VALIDITY: std::time::Duration =
    std::time::Duration::from_secs(365 * 86_400);

/// A proof about an audit trail. See the [module documentation](self) for
/// what each field holds in format 2.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ZkProof {
    /// Type of proof
    pub proof_type: ProofType,
    /// Public commitment (hex).
    pub commitment: String,
    /// Digest of the public statement, or the inclusion path of an
    /// existence proof.
    pub challenge: String,
    /// The proof material: a signature or an encoded presentation.
    pub response: String,
    /// Public parameters (the statement); authenticated by the proof.
    pub public_params: HashMap<String, String>,
}

/// Types of proofs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProofType {
    /// A record is part of a signed trail, without revealing its content.
    RecordExistence,
    /// The key holder attests that the given records form an intact chain.
    IntegrityProof,
    /// Counts derived from the records satisfy a policy's predicate.
    ComplianceProof,
    /// A committed count lies within a public range.
    CountRangeProof,
    /// A committed value is one of a public set.
    AttributeMembership,
}

/// Makes proofs with the operator's signing key.
pub struct ZkProofGenerator {
    key: Result<SigningKey, String>,
    clock: Arc<dyn Clock>,
    validity: std::time::Duration,
}

impl ZkProofGenerator {
    /// A generator from the operator's encoded signing key (the bytes of
    /// `legalis_crypto::sign::SigningKey::export_secret`). The bytes are
    /// wiped after parsing.
    ///
    /// Bytes that are not such a key do not fail here (the signature of
    /// this 0.1.6 constructor has no error path): every `prove_*` method of
    /// the generator then returns [`AuditError::InvalidRecord`] naming the
    /// problem. Use [`ZkProofGenerator::from_signing_key`] for a key that is
    /// already parsed.
    pub fn new(secret_key: Vec<u8>) -> Self {
        let mut secret_key = secret_key;
        let key = SigningKey::from_secret_bytes(&secret_key)
            .map_err(|e| format!("zk proof generator: the secret key does not parse: {e}"));
        secret_key.fill(0);
        Self {
            key,
            clock: Arc::new(SystemClock),
            validity: DEFAULT_PROOF_VALIDITY,
        }
    }

    /// A generator with an already parsed signing key.
    pub fn from_signing_key(key: SigningKey) -> Self {
        Self {
            key: Ok(key),
            clock: Arc::new(SystemClock),
            validity: DEFAULT_PROOF_VALIDITY,
        }
    }

    /// Uses `clock` for the validity period of issued credentials.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets how long count-range, membership and compliance proofs stay
    /// valid after they are made (default [`DEFAULT_PROOF_VALIDITY`]).
    #[must_use]
    pub fn with_validity(mut self, validity: std::time::Duration) -> Self {
        self.validity = validity;
        self
    }

    /// The public key a verifier pins to check this generator's proofs.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the generator was built from bytes
    /// that are not a signing key.
    pub fn public_key(&self) -> AuditResult<&PublicKey> {
        Ok(self.key()?.public_key())
    }

    fn key(&self) -> AuditResult<&SigningKey> {
        self.key
            .as_ref()
            .map_err(|e| AuditError::InvalidRecord(e.clone()))
    }

    /// Proves that `record` exists, as a trail of one record: the same as
    /// [`ZkProofGenerator::prove_record_in_trail`] with `&[record]` and
    /// index 0. A verifier learns the record's id and timestamp and that the
    /// key holder signed a commitment to it; the content stays hidden.
    ///
    /// # Errors
    ///
    /// As [`ZkProofGenerator::prove_record_in_trail`].
    pub fn prove_record_existence(&self, record: &AuditRecord) -> AuditResult<ZkProof> {
        self.prove_record_in_trail(std::slice::from_ref(record), 0)
    }

    /// Proves that `records[index]` is part of the trail `records`.
    ///
    /// Parameters: `zkp_format`, `record_id`, `timestamp`, `leaf_index`,
    /// `record_count`, `first_timestamp`, `last_timestamp`, `trail_root`.
    /// The response is the key holder's signature over the trail statement
    /// (the same statement as [`ZkProofGenerator::prove_integrity`] signs).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an index outside the trail, an
    /// empty trail, more than [`MAX_TRAIL_RECORDS`] records or an unusable
    /// key; the errors of [`crate::chain::verify_record`] and
    /// [`AuditError::TamperDetected`] when the records are not an intact
    /// chain segment.
    pub fn prove_record_in_trail(
        &self,
        records: &[AuditRecord],
        index: usize,
    ) -> AuditResult<ZkProof> {
        trail::prove_existence(self.key()?, records, index)
    }

    /// Proves the integrity of `records`, a contiguous segment of an audit
    /// trail: every record hash verifies and every record links to the one
    /// before it (the first record's own link is not checked, so a segment
    /// from the middle of a trail is accepted). A broken segment is refused.
    ///
    /// Parameters: `zkp_format`, `record_count`, `first_timestamp`,
    /// `last_timestamp`, `trail_root`; `commitment` is the trail root.
    ///
    /// # Errors
    ///
    /// As [`ZkProofGenerator::prove_record_in_trail`].
    pub fn prove_integrity(&self, records: &[AuditRecord]) -> AuditResult<ZkProof> {
        trail::prove_integrity(self.key()?, records)
    }

    /// The salt that opens the blinded commitment of `record` in this
    /// generator's trail proofs. Hand it over together with the record to
    /// let a verifier check that a disclosed record is the committed one;
    /// it reveals nothing about any other record.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unusable key.
    pub fn record_opening(&self, record: &AuditRecord) -> AuditResult<RecordOpening> {
        trail::opening(self.key()?, record)
    }

    /// 0.1.6 entry point of compliance proofs. It cannot be honest: it
    /// names a policy but no condition, and "compliant" has no meaning
    /// without one. Always returns an error; use
    /// [`ZkProofGenerator::prove_compliance_with`] with the policy's
    /// predicate.
    ///
    /// # Errors
    ///
    /// Always [`AuditError::InvalidRecord`].
    pub fn prove_compliance(
        &self,
        records: &[AuditRecord],
        policy_id: &str,
    ) -> AuditResult<ZkProof> {
        Err(AuditError::InvalidRecord(format!(
            "a compliance proof for policy {policy_id:?} over {} records needs the policy's \
             predicate: use ZkProofGenerator::prove_compliance_with",
            records.len()
        )))
    }

    /// Proves that the counts of [`COMPLIANCE_ATTRIBUTES`] over `records`
    /// satisfy `predicate`, without revealing the counts. Every record hash
    /// is checked first.
    ///
    /// Parameters: `zkp_format`, `policy_id`, `verified_records` (the
    /// number of records, public).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the counts do not satisfy the
    /// predicate, the predicate names another attribute or is not supported
    /// by `legalis_crypto::zk`, for more than [`MAX_COMPLIANCE_RECORDS`]
    /// records or an unusable key; the errors of
    /// [`crate::chain::verify_record`].
    pub fn prove_compliance_with(
        &self,
        records: &[AuditRecord],
        policy_id: &str,
        predicate: Predicate,
    ) -> AuditResult<ZkProof> {
        attest::prove_compliance(self, records, policy_id, predicate)
    }

    /// Proves that `actual_count` lies in `[min, max]` (both ends included)
    /// without revealing it.
    ///
    /// Parameters: `zkp_format`, `min_count`, `max_count`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the count is outside the range,
    /// for an unusable key, or when a value does not fit in 64 bits.
    pub fn prove_count_range(
        &self,
        actual_count: usize,
        min: usize,
        max: usize,
    ) -> AuditResult<ZkProof> {
        attest::prove_count_range(self, actual_count, min, max)
    }

    /// Proves that `attribute_value` is one of `allowed_values` without
    /// revealing which. The set is public; duplicates are removed and the
    /// values are sorted.
    ///
    /// Parameters: `zkp_format`, `set_size`, `set_hash`, `set_values` (a
    /// JSON array of the sorted values).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the value is not in the set, for
    /// an empty set or one larger than `legalis_crypto::zk::MAX_SET_SIZE`,
    /// a value longer than `legalis_crypto::zk::MAX_TEXT_LEN`, or an unusable
    /// key.
    pub fn prove_attribute_membership(
        &self,
        attribute_value: &str,
        allowed_values: &[String],
    ) -> AuditResult<ZkProof> {
        attest::prove_membership(self, attribute_value, allowed_values)
    }
}

/// Checks proofs against the operator's pinned public key.
pub struct ZkProofVerifier {
    key: Result<PublicKey, String>,
    clock: Arc<dyn Clock>,
    policies: BTreeMap<String, Predicate>,
}

impl ZkProofVerifier {
    /// A verifier for the operator key encoded in `public_key` (the bytes
    /// of `legalis_crypto::sign::PublicKey::to_bytes`).
    ///
    /// Bytes that are not such a key do not fail here (the 0.1.6 signature
    /// has no error path): [`ZkProofVerifier::verify`] then returns
    /// [`AuditError::InvalidRecord`] for every proof.
    pub fn new(public_key: Vec<u8>) -> Self {
        let key = PublicKey::from_bytes(&public_key)
            .map_err(|e| format!("zk proof verifier: the public key does not parse: {e}"));
        Self {
            key,
            clock: Arc::new(SystemClock),
            policies: BTreeMap::new(),
        }
    }

    /// A verifier for an already parsed key.
    pub fn from_public_key(key: PublicKey) -> Self {
        Self {
            key: Ok(key),
            clock: Arc::new(SystemClock),
            policies: BTreeMap::new(),
        }
    }

    /// Uses `clock` for the validity check of [`ZkProofVerifier::verify`].
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Registers the predicate of a compliance policy, so that
    /// [`ZkProofVerifier::verify`] can check compliance proofs for it.
    #[must_use]
    pub fn with_policy(mut self, policy_id: impl Into<String>, predicate: Predicate) -> Self {
        self.policies.insert(policy_id.into(), predicate);
        self
    }

    fn key(&self) -> AuditResult<&PublicKey> {
        self.key
            .as_ref()
            .map_err(|e| AuditError::InvalidRecord(e.clone()))
    }

    fn trust(&self) -> AuditResult<TrustStore> {
        let mut trust = TrustStore::new();
        trust.insert(self.key()?.clone(), Validity::unbounded())?;
        Ok(trust)
    }

    /// Verifies `proof` at the time of the verifier's clock.
    ///
    /// `Ok(true)`: the proof was made with the pinned key and shows the
    /// statement in its `public_params` (see the [module
    /// documentation](self) for what that means per type). `Ok(false)`: it
    /// does not - another key, an edited field, an expired credential, a
    /// 0.1.6 proof, any malformed part.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the verifier's key bytes do not
    /// parse; a "not configured" [`AuditError::ExportError`]
    /// ([`AuditError::is_not_configured`]) for a compliance proof of a
    /// policy that was not registered with
    /// [`ZkProofVerifier::with_policy`].
    pub fn verify(&self, proof: &ZkProof) -> AuditResult<bool> {
        self.verify_at(proof, SystemTime::from(self.clock.now()))
    }

    /// [`ZkProofVerifier::verify`] at an explicit time.
    ///
    /// # Errors
    ///
    /// As [`ZkProofVerifier::verify`].
    pub fn verify_at(&self, proof: &ZkProof, at: SystemTime) -> AuditResult<bool> {
        let key = self.key()?;
        if param(proof, ZKP_FORMAT_KEY) != Some(ZKP_FORMAT_V2) {
            return Ok(false);
        }
        match proof.proof_type {
            ProofType::RecordExistence => Ok(trail::verify_existence(key, proof)),
            ProofType::IntegrityProof => Ok(trail::verify_integrity(key, proof)),
            ProofType::CountRangeProof => {
                Ok(attest::verify_count_range(&self.trust()?, at, proof, None))
            }
            ProofType::AttributeMembership => {
                Ok(attest::verify_membership(&self.trust()?, at, proof, None))
            }
            ProofType::ComplianceProof => {
                let Some(policy_id) = param(proof, "policy_id") else {
                    return Ok(false);
                };
                let Some(predicate) = self.policies.get(policy_id) else {
                    return Err(AuditError::not_configured(format!(
                        "the predicate of compliance policy {policy_id:?} \
                         (register it with ZkProofVerifier::with_policy)"
                    )));
                };
                Ok(attest::verify_compliance(
                    &self.trust()?,
                    at,
                    proof,
                    policy_id,
                    predicate,
                ))
            }
        }
    }

    /// Verifies a count-range proof for exactly the range `[min, max]`.
    ///
    /// # Errors
    ///
    /// As [`ZkProofVerifier::verify`].
    pub fn verify_count_range(&self, proof: &ZkProof, min: u64, max: u64) -> AuditResult<bool> {
        let at = SystemTime::from(self.clock.now());
        self.key()?;
        Ok(proof.proof_type == ProofType::CountRangeProof
            && param(proof, ZKP_FORMAT_KEY) == Some(ZKP_FORMAT_V2)
            && attest::verify_count_range(&self.trust()?, at, proof, Some((min, max))))
    }

    /// Verifies a membership proof for exactly the set `allowed` (order
    /// and duplicates do not matter).
    ///
    /// # Errors
    ///
    /// As [`ZkProofVerifier::verify`].
    pub fn verify_attribute_membership(
        &self,
        proof: &ZkProof,
        allowed: &[String],
    ) -> AuditResult<bool> {
        let at = SystemTime::from(self.clock.now());
        self.key()?;
        Ok(proof.proof_type == ProofType::AttributeMembership
            && param(proof, ZKP_FORMAT_KEY) == Some(ZKP_FORMAT_V2)
            && attest::verify_membership(&self.trust()?, at, proof, Some(allowed)))
    }

    /// Verifies a compliance proof for `policy_id` against `predicate`.
    ///
    /// # Errors
    ///
    /// As [`ZkProofVerifier::verify`].
    pub fn verify_compliance(
        &self,
        proof: &ZkProof,
        policy_id: &str,
        predicate: &Predicate,
    ) -> AuditResult<bool> {
        let at = SystemTime::from(self.clock.now());
        self.key()?;
        Ok(proof.proof_type == ProofType::ComplianceProof
            && param(proof, ZKP_FORMAT_KEY) == Some(ZKP_FORMAT_V2)
            && attest::verify_compliance(&self.trust()?, at, proof, policy_id, predicate))
    }

    /// Checks that a disclosed `record` is the one an existence proof
    /// commits to: the proof verifies, the record's own hash verifies, and
    /// its id, timestamp and blinded commitment match the proof.
    ///
    /// # Errors
    ///
    /// As [`ZkProofVerifier::verify`].
    pub fn verify_record_opening(
        &self,
        proof: &ZkProof,
        record: &AuditRecord,
        opening: &RecordOpening,
    ) -> AuditResult<bool> {
        let key = self.key()?;
        Ok(proof.proof_type == ProofType::RecordExistence
            && param(proof, ZKP_FORMAT_KEY) == Some(ZKP_FORMAT_V2)
            && trail::verify_existence(key, proof)
            && trail::opening_matches(proof, record, opening))
    }
}

/// The value of a public parameter.
fn param<'a>(proof: &'a ZkProof, key: &str) -> Option<&'a str> {
    proof.public_params.get(key).map(String::as_str)
}

/// Whether the proof carries exactly the parameters `expected`.
fn params_are(proof: &ZkProof, expected: &BTreeMap<String, String>) -> bool {
    proof.public_params.len() == expected.len()
        && expected
            .iter()
            .all(|(k, v)| proof.public_params.get(k) == Some(v))
}

/// Builds a parameter map from pairs, with the format key.
fn params_with_format(pairs: &[(&str, String)]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    map.insert(ZKP_FORMAT_KEY.to_string(), ZKP_FORMAT_V2.to_string());
    for (k, v) in pairs {
        map.insert((*k).to_string(), v.clone());
    }
    map
}
