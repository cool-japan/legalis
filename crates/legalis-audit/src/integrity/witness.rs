//! Witness signatures for external notarization.
//!
//! A witness - an independent party - signs an audit record with its own
//! `legalis_crypto::sign` key (hybrid Ed25519 + ML-DSA-65 by default). The
//! [`WitnessSignature`] keeps the record id, the witness id and name, the
//! signing time, the algorithm name (legalis-crypto's, for example
//! `ed25519+ml-dsa-65`), the signature and the public key, both in
//! legalis-crypto text form.
//!
//! # What is signed
//!
//! The witness signs, under the context [`WITNESS_SIGNATURE_CONTEXT`], the
//! 32-byte canonical digest (RFC 8785 JSON in a length-prefixed SHA-256
//! transcript, domain [`WITNESS_STATEMENT_DOMAIN`]) of the statement
//! `{format, signature_id, record_id, record_hash, witness_id,
//! witness_name, timestamp, metadata}`. `record_hash` is the record's own
//! SHA-256 hash, which covers every field of the record; the verifiers
//! recompute it, so a signature never verifies for an edited record, for
//! another record, under another witness name, or with changed metadata
//! (add metadata before signing: [`SimpleWitnessSigner::try_sign_with_metadata`]).
//!
//! # What the checks establish
//!
//! * [`WitnessSignature::verify`] / [`WitnessSignature::try_verify`]: the
//!   embedded public key signed this statement about this record. It does
//!   NOT say who holds that key - anyone can make a key and write any
//!   witness name next to it.
//! * [`WitnessSignature::verify_with`]: additionally, the key is the one
//!   registered for the witness id in a [`WitnessKeys`] store the verifier
//!   configured, valid and not revoked at a validation time the verifier
//!   chooses. Only this shows who witnessed the record.
//! * The signing `timestamp` is what the witness claimed; it is evidence of
//!   time only with a verified time-stamp ([`crate::integrity::timestamp`]).
//!
//! Signatures made by 0.1.6 (`algorithm` `"simple"`, a 64-bit hash of the
//! record id) and every other algorithm name never verify.

use crate::contexts::{WITNESS_SIGNATURE_CONTEXT, WITNESS_STATEMENT_DOMAIN};
use crate::evidence::CustodianKeys;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::hash::Digest;
use legalis_crypto::sign::{
    PublicKey, PublicKeyId, Signature, SignatureAlgorithm, SigningKey, Validity,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use std::time::SystemTime;
use uuid::Uuid;

/// The format version of the signed witness statement.
pub const WITNESS_STATEMENT_FORMAT: u32 = 1;

/// A witness signature on an audit record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WitnessSignature {
    /// Unique identifier for this signature
    pub id: Uuid,
    /// Record ID being witnessed
    pub record_id: Uuid,
    /// Witness identifier
    pub witness_id: String,
    /// Witness name or organization
    pub witness_name: String,
    /// Timestamp when signature was created (claimed by the witness)
    pub timestamp: DateTime<Utc>,
    /// Signature algorithm: the legalis-crypto algorithm name of the
    /// witness key (for example `ed25519+ml-dsa-65`)
    pub algorithm: String,
    /// The signature (legalis-crypto text form, base64url)
    pub signature: String,
    /// Public key of the witness (legalis-crypto text form)
    pub public_key: String,
    /// Additional metadata (covered by the signature)
    pub metadata: HashMap<String, String>,
}

#[derive(Serialize)]
struct Statement<'a> {
    format: u32,
    signature_id: &'a Uuid,
    record_id: &'a Uuid,
    record_hash: &'a str,
    witness_id: &'a str,
    witness_name: &'a str,
    timestamp: &'a DateTime<Utc>,
    metadata: BTreeMap<&'a str, &'a str>,
}

impl WitnessSignature {
    /// Creates a witness signature from its parts, timestamped with the
    /// wall clock. Nothing is checked here: a signature built from text
    /// that is not a legalis-crypto signature and key never verifies. Sign
    /// with [`SimpleWitnessSigner`].
    pub fn new(
        record_id: Uuid,
        witness_id: String,
        witness_name: String,
        algorithm: String,
        signature: String,
        public_key: String,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            record_id,
            witness_id,
            witness_name,
            timestamp: Utc::now(),
            algorithm,
            signature,
            public_key,
            metadata: HashMap::new(),
        }
    }

    /// Adds metadata to the signature. Metadata is covered by the
    /// signature: adding it after signing makes the signature fail.
    pub fn with_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }

    /// The digest the witness signs, for `record_hash`.
    fn statement_digest(&self, record_hash: &str) -> AuditResult<Digest<32>> {
        let statement = Statement {
            format: WITNESS_STATEMENT_FORMAT,
            signature_id: &self.id,
            record_id: &self.record_id,
            record_hash,
            witness_id: &self.witness_id,
            witness_name: &self.witness_name,
            timestamp: &self.timestamp,
            metadata: self
                .metadata
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect(),
        };
        canonical_digest(WITNESS_STATEMENT_DOMAIN, &statement).map_err(|e| {
            AuditError::InvalidRecord(format!("witness statement cannot be encoded: {e}"))
        })
    }

    /// The embedded public key, its signature and the digest, after the
    /// record checks.
    fn parts(&self, record: &AuditRecord) -> AuditResult<(PublicKey, Signature, Digest<32>)> {
        let tamper = |what: &str| {
            AuditError::TamperDetected(format!("witness signature {}: {what}", self.id))
        };
        if record.id != self.record_id {
            return Err(tamper("it is for another record"));
        }
        record.try_verify()?;
        let algorithm = SignatureAlgorithm::from_str(&self.algorithm)
            .map_err(|_| tamper(&format!("unknown algorithm {:?}", self.algorithm)))?;
        let key = PublicKey::from_str(&self.public_key)
            .ok()
            .filter(|k| k.to_string() == self.public_key)
            .ok_or_else(|| tamper("the public key is malformed"))?;
        if key.algorithm() != algorithm {
            return Err(tamper("the algorithm does not match the key"));
        }
        let signature = Signature::from_str(&self.signature)
            .ok()
            .filter(|s| s.to_string() == self.signature)
            .ok_or_else(|| tamper("the signature is malformed"))?;
        let digest = self.statement_digest(&record.record_hash)?;
        Ok((key, signature, digest))
    }

    /// Verifies this signature against a record: the record's hash
    /// recomputes, and the embedded public key signed the statement about
    /// it (see the module documentation). Does NOT establish who the
    /// witness is: use [`WitnessSignature::verify_with`] for that.
    pub fn verify(&self, record: &AuditRecord) -> bool {
        self.try_verify(record).is_ok()
    }

    /// [`WitnessSignature::verify`] with the reason of a failure; returns
    /// the id of the embedded key.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for another record, an edited record,
    /// an unknown algorithm, a malformed key or signature, or a signature
    /// that does not verify; the record hash errors of
    /// [`AuditRecord::try_verify`].
    pub fn try_verify(&self, record: &AuditRecord) -> AuditResult<PublicKeyId> {
        let (key, signature, digest) = self.parts(record)?;
        key.verify(WITNESS_SIGNATURE_CONTEXT, digest.as_bytes(), &signature)?;
        Ok(key.key_id())
    }

    /// Verifies this signature and that it was made by the key registered
    /// in `keys` for `witness_id`, valid and not revoked at `at`. Returns
    /// the key's id.
    ///
    /// # Errors
    ///
    /// As [`WitnessSignature::try_verify`]; [`AuditError::TamperDetected`]
    /// when the embedded key is not the registered one; the trust store's
    /// errors (unknown, expired or revoked key).
    pub fn verify_with(
        &self,
        record: &AuditRecord,
        keys: &WitnessKeys,
        at: SystemTime,
    ) -> AuditResult<PublicKeyId> {
        let (key, signature, digest) = self.parts(record)?;
        if signature.key_id() != key.key_id() {
            return Err(AuditError::TamperDetected(format!(
                "witness signature {}: made by another key than the one embedded",
                self.id
            )));
        }
        keys.0.verify_holder(
            &self.witness_id,
            at,
            WITNESS_SIGNATURE_CONTEXT,
            digest.as_bytes(),
            &signature,
        )
    }
}

/// The keys of the witnesses a verifier trusts: which key may sign for
/// which witness id, with validity windows and revocation.
#[derive(Debug, Clone, Default)]
pub struct WitnessKeys(CustodianKeys);

impl WitnessKeys {
    /// No keys.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers `key` as the key of witness `witness_id`, valid within
    /// `validity`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a key that is registered already for
    /// another witness or with another validity
    /// ([`CustodianKeys::register`]).
    pub fn register(
        &mut self,
        witness_id: impl Into<String>,
        key: PublicKey,
        validity: Validity,
    ) -> AuditResult<PublicKeyId> {
        self.0.register(witness_id, key, validity)
    }

    /// Revokes the key of `witness_id` from time `at` on.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown witness.
    pub fn revoke(&mut self, witness_id: &str, at: SystemTime) -> AuditResult<()> {
        self.0.revoke(witness_id, at)
    }
}

/// Registry of witness signatures for audit records.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WitnessRegistry {
    /// Signatures indexed by record ID
    signatures: HashMap<Uuid, Vec<WitnessSignature>>,
}

impl WitnessRegistry {
    /// Creates a new witness registry.
    pub fn new() -> Self {
        Self {
            signatures: HashMap::new(),
        }
    }

    /// Adds a witness signature to the registry (unchecked).
    pub fn add_signature(&mut self, signature: WitnessSignature) {
        self.signatures
            .entry(signature.record_id)
            .or_default()
            .push(signature);
    }

    /// Gets all signatures for a specific record.
    pub fn get_signatures(&self, record_id: Uuid) -> Vec<&WitnessSignature> {
        self.signatures
            .get(&record_id)
            .map(|sigs| sigs.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all signatures from a specific witness.
    pub fn get_witness_signatures(&self, witness_id: &str) -> Vec<&WitnessSignature> {
        self.signatures
            .values()
            .flatten()
            .filter(|sig| sig.witness_id == witness_id)
            .collect()
    }

    /// Whether the record has at least one signature and every signature
    /// for it verifies ([`WitnessSignature::verify`]: self-consistency, not
    /// the witness's identity). A record without signatures gives `false`
    /// (0.1.6 answered `true`). Use [`WitnessRegistry::verify_record_with`]
    /// to check the witnesses' keys.
    pub fn verify_record(&self, record: &AuditRecord) -> bool {
        let signatures = self.get_signatures(record.id);
        !signatures.is_empty() && signatures.iter().all(|sig| sig.verify(record))
    }

    /// Verifies every signature for `record` against the registered
    /// witness keys at `at` ([`WitnessSignature::verify_with`]) and returns
    /// the ids of the witnesses whose signatures verified, sorted and
    /// without repetition.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the record has no signatures; the
    /// first signature that fails.
    pub fn verify_record_with(
        &self,
        record: &AuditRecord,
        keys: &WitnessKeys,
        at: SystemTime,
    ) -> AuditResult<Vec<String>> {
        let signatures = self.get_signatures(record.id);
        if signatures.is_empty() {
            return Err(AuditError::InvalidRecord(format!(
                "record {} has no witness signatures",
                record.id
            )));
        }
        let mut witnesses = Vec::new();
        for sig in signatures {
            sig.verify_with(record, keys, at)?;
            witnesses.push(sig.witness_id.clone());
        }
        witnesses.sort_unstable();
        witnesses.dedup();
        Ok(witnesses)
    }

    /// Gets the total number of signatures.
    pub fn signature_count(&self) -> usize {
        self.signatures.values().map(|v| v.len()).sum()
    }

    /// Gets the number of unique witnesses.
    pub fn witness_count(&self) -> usize {
        let witnesses: HashSet<&str> = self
            .signatures
            .values()
            .flatten()
            .map(|sig| sig.witness_id.as_str())
            .collect();
        witnesses.len()
    }

    /// Whether a record has signatures from at least `min_signatures`
    /// distinct witness ids. The signatures are NOT verified here: use
    /// [`NotarizationPolicy::check`] for a verified quorum.
    pub fn has_quorum(&self, record_id: Uuid, min_signatures: usize) -> bool {
        let witnesses: HashSet<&str> = self
            .get_signatures(record_id)
            .into_iter()
            .map(|s| s.witness_id.as_str())
            .collect();
        !witnesses.is_empty() && witnesses.len() >= min_signatures
    }
}

/// Witness notarization policy.
#[derive(Debug, Clone)]
pub struct NotarizationPolicy {
    /// Minimum number of required signatures (from distinct witnesses)
    pub min_signatures: usize,
    /// Required witnesses (empty = any witness accepted)
    pub required_witnesses: Vec<String>,
    /// Maximum age of signature (in seconds)
    pub max_signature_age: Option<i64>,
}

impl Default for NotarizationPolicy {
    fn default() -> Self {
        Self {
            min_signatures: 1,
            required_witnesses: Vec::new(),
            max_signature_age: None,
        }
    }
}

impl NotarizationPolicy {
    /// Creates a new notarization policy.
    pub fn new(min_signatures: usize) -> Self {
        Self {
            min_signatures,
            ..Default::default()
        }
    }

    /// Sets the required witnesses.
    pub fn with_required_witnesses(mut self, witnesses: Vec<String>) -> Self {
        self.required_witnesses = witnesses;
        self
    }

    /// Sets the maximum signature age in seconds.
    pub fn with_max_age(mut self, max_age_seconds: i64) -> Self {
        self.max_signature_age = Some(max_age_seconds);
        self
    }

    /// Checks the counts, the required witnesses and the ages of
    /// `signatures` against the wall clock. The signatures are NOT
    /// verified: see [`NotarizationPolicy::check`].
    pub fn is_satisfied(&self, signatures: &[&WitnessSignature]) -> bool {
        self.is_satisfied_at(signatures, Utc::now())
    }

    /// [`NotarizationPolicy::is_satisfied`] at time `now`. A witness that
    /// signed several times counts once; a signature dated after `now` is
    /// refused.
    pub fn is_satisfied_at(&self, signatures: &[&WitnessSignature], now: DateTime<Utc>) -> bool {
        let witnesses: HashSet<&str> = signatures.iter().map(|s| s.witness_id.as_str()).collect();
        if witnesses.len() < self.min_signatures {
            return false;
        }
        if !self
            .required_witnesses
            .iter()
            .all(|r| witnesses.contains(r.as_str()))
        {
            return false;
        }
        signatures.iter().all(|sig| {
            let age = now.signed_duration_since(sig.timestamp).num_seconds();
            age >= 0 && self.max_signature_age.is_none_or(|max| age <= max)
        })
    }

    /// Verifies every signature in `signatures` for `record` against the
    /// registered keys at `at` and applies the policy to the verified ones,
    /// with `at` as the current time for the age limit; the minimum counts
    /// distinct keys as well as distinct witnesses. Returns the witnesses
    /// that count, sorted.
    ///
    /// # Errors
    ///
    /// The first signature that fails ([`WitnessSignature::verify_with`]);
    /// [`AuditError::InvalidRecord`] when the verified signatures do not
    /// satisfy the policy.
    pub fn check(
        &self,
        record: &AuditRecord,
        signatures: &[&WitnessSignature],
        keys: &WitnessKeys,
        at: SystemTime,
    ) -> AuditResult<Vec<String>> {
        let mut signers = HashSet::new();
        for sig in signatures {
            signers.insert(sig.verify_with(record, keys, at)?);
        }
        if signers.len() < self.min_signatures
            || !self.is_satisfied_at(signatures, DateTime::<Utc>::from(at))
        {
            return Err(AuditError::InvalidRecord(format!(
                "the witness signatures of record {} do not satisfy the notarization policy",
                record.id
            )));
        }
        let mut witnesses: Vec<String> = signatures.iter().map(|s| s.witness_id.clone()).collect();
        witnesses.sort_unstable();
        witnesses.dedup();
        Ok(witnesses)
    }
}

/// A witness signer that holds a `legalis_crypto::sign` key.
pub struct SimpleWitnessSigner {
    witness_id: String,
    witness_name: String,
    key: Option<SigningKey>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SimpleWitnessSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SimpleWitnessSigner")
            .field("witness_id", &self.witness_id)
            .field("witness_name", &self.witness_name)
            .field("key_id", &self.key.as_ref().map(SigningKey::key_id))
            .finish_non_exhaustive()
    }
}

impl SimpleWitnessSigner {
    /// A signer with a freshly generated key of the default algorithm
    /// (hybrid Ed25519 + ML-DSA-65), held only in memory: register
    /// [`SimpleWitnessSigner::public_key`] with the verifiers, or use
    /// [`SimpleWitnessSigner::with_key`] for a long-lived key. When no key
    /// can be generated (no system randomness), every signature it makes is
    /// empty and never verifies.
    pub fn new(witness_id: String, witness_name: String) -> Self {
        let key = SigningKey::generate(SignatureAlgorithm::default())
            .map_err(|e| tracing::error!("witness key generation failed: {e}"))
            .ok();
        Self {
            witness_id,
            witness_name,
            key,
            clock: Arc::new(SystemClock),
        }
    }

    /// A signer with the given key.
    pub fn with_key(witness_id: String, witness_name: String, key: SigningKey) -> Self {
        Self {
            witness_id,
            witness_name,
            key: Some(key),
            clock: Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for the signing time.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The public key of the signer, if it has one.
    pub fn public_key(&self) -> Option<&PublicKey> {
        self.key.as_ref().map(SigningKey::public_key)
    }

    /// Signs an audit record. When signing fails (no key, or a record whose
    /// hash does not verify) the result carries an empty signature and
    /// public key and never verifies; [`SimpleWitnessSigner::try_sign`]
    /// reports the reason.
    pub fn sign(&self, record: &AuditRecord) -> WitnessSignature {
        self.try_sign(record).unwrap_or_else(|e| {
            tracing::warn!(record = %record.id, "witness signature not made: {e}");
            let mut unsigned = WitnessSignature::new(
                record.id,
                self.witness_id.clone(),
                self.witness_name.clone(),
                String::new(),
                String::new(),
                String::new(),
            );
            unsigned.timestamp = self.clock.now();
            unsigned
        })
    }

    /// Signs an audit record (see the module documentation).
    ///
    /// # Errors
    ///
    /// [`AuditError::not_configured`] without a key; the record hash
    /// errors of [`AuditRecord::try_verify`]; the signer's errors.
    pub fn try_sign(&self, record: &AuditRecord) -> AuditResult<WitnessSignature> {
        self.try_sign_with_metadata(record, HashMap::new())
    }

    /// [`SimpleWitnessSigner::try_sign`] with metadata covered by the
    /// signature.
    ///
    /// # Errors
    ///
    /// As [`SimpleWitnessSigner::try_sign`].
    pub fn try_sign_with_metadata(
        &self,
        record: &AuditRecord,
        metadata: HashMap<String, String>,
    ) -> AuditResult<WitnessSignature> {
        let key = self
            .key
            .as_ref()
            .ok_or_else(|| AuditError::not_configured("witness signing key"))?;
        record.try_verify()?;
        let mut signature = WitnessSignature {
            id: Uuid::new_v4(),
            record_id: record.id,
            witness_id: self.witness_id.clone(),
            witness_name: self.witness_name.clone(),
            timestamp: self.clock.now(),
            algorithm: key.algorithm().name().to_string(),
            signature: String::new(),
            public_key: key.public_key().to_string(),
            metadata,
        };
        let digest = signature.statement_digest(&record.record_hash)?;
        signature.signature = key
            .sign(WITNESS_SIGNATURE_CONTEXT, digest.as_bytes())?
            .to_string();
        Ok(signature)
    }
}

#[cfg(test)]
#[path = "witness_tests.rs"]
mod tests;
