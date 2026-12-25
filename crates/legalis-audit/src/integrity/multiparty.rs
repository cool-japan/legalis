//! Multi-party approval of audit records: k-of-n signatures by registered
//! parties.
//!
//! A [`ThresholdConfig`] names the parties, each with a legalis-crypto
//! [`PublicKey`] (its text form in [`Party::public_key`]), and the number of
//! distinct parties that must approve. It is turned into a
//! [`legalis_crypto::sign::quorum::QuorumPolicy`]
//! ([`ThresholdConfig::quorum_policy`]); every approval is a quorum share
//! of that policy, signed with the party's own key under
//! [`crate::contexts::MULTIPARTY_APPROVAL_CONTEXT`], and verification is the
//! quorum verification of legalis-crypto: a party counts once however often
//! it signs, only keys registered in the configuration count, and by default
//! only post-quantum (hybrid Ed25519 + ML-DSA, ML-DSA or SLH-DSA) signatures
//! count.
//!
//! What is approved is the digest of the record set
//! ([`MultiPartyVerifier::records_digest`]): the RFC 6962 Merkle root over
//! the records in order, each leaf binding a record id and its record hash
//! under [`crate::contexts::MULTIPARTY_RECORDS_DOMAIN`]. Every record's own
//! hash is recomputed first, so edited records never verify.
//!
//! This is a **quorum of independent signatures**, not a threshold
//! signature: the approval grows with the number of signers and reveals who
//! signed (see `legalis_crypto::sign::quorum`).
//!
//! # Formats
//!
//! [`PartySignature::signature`] is `lgmp1.<policy>.<signature>` (both
//! unpadded base64url: the encoded quorum policy the share was made for and
//! the legalis-crypto signature). 0.1.6 wrote `sig_<party>_<hash>` strings,
//! which anyone could compute; they never verify. The export of
//! [`MultiPartyVerifier::export_signatures`] is versioned
//! ([`MULTIPARTY_EXPORT_FORMAT`]); the 0.1.6 export (a bare map) still
//! imports, and its signatures never verify.

use crate::contexts::{
    MULTIPARTY_APPROVAL_CONTEXT, MULTIPARTY_POLICY_DOMAIN, MULTIPARTY_RECORDS_DOMAIN,
};
use crate::integrity::record_set;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::sign::quorum::{QuorumCertificate, QuorumPolicy};
use legalis_crypto::sign::{
    PublicKey, PublicKeyId, Signature, Signer, SigningKey, TrustStore, Validity,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::SystemTime;

/// The `format` value of [`MultiPartyVerifier::export_signatures`].
pub const MULTIPARTY_EXPORT_FORMAT: &str = "legalis-audit-multiparty";

/// The current `version` of [`MultiPartyVerifier::export_signatures`].
pub const MULTIPARTY_EXPORT_VERSION: u32 = 2;

/// Prefix of the text form of a party signature (format 1).
const SIGNATURE_PREFIX: &str = "lgmp1.";

/// Longest signature text accepted (a policy of the most parties and the
/// largest SLH-DSA hybrid signature fit well below it).
const MAX_SIGNATURE_TEXT: usize = 256 * 1024;

/// Most parties in one configuration (the bound of the quorum policy).
pub const MAX_PARTIES: usize = legalis_crypto::sign::quorum::MAX_QUORUM_MEMBERS;

/// A party that can participate in multi-party verification.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Party {
    /// Unique identifier for the party
    pub id: String,
    /// Human-readable name
    pub name: String,
    /// The party's legalis-crypto signature public key, in its text form
    /// (unpadded base64url of [`PublicKey::to_bytes`]).
    pub public_key: String,
}

impl Party {
    /// Creates a new party.
    pub fn new(id: String, name: String, public_key: String) -> Self {
        Self {
            id,
            name,
            public_key,
        }
    }

    /// A party whose key is `public_key`.
    pub fn with_key(
        id: impl Into<String>,
        name: impl Into<String>,
        public_key: &PublicKey,
    ) -> Self {
        Self::new(id.into(), name.into(), public_key.to_string())
    }

    /// The party's public key.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when [`Party::public_key`] is not a
    /// legalis-crypto public key.
    pub fn parsed_key(&self) -> AuditResult<PublicKey> {
        self.public_key.parse::<PublicKey>().map_err(|e| {
            AuditError::InvalidRecord(format!(
                "party {:?}: public key is not a legalis-crypto public key: {e}",
                self.id
            ))
        })
    }
}

/// A signature from a single party.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartySignature {
    /// The party that created this signature
    pub party_id: String,
    /// The signature in the text form `lgmp1.<policy>.<signature>` (see the
    /// [module documentation](self)).
    pub signature: String,
    /// When the signer says it signed. A claim of the signer, not evidence
    /// of time.
    pub signed_at: DateTime<Utc>,
}

/// The parts of a parsed party signature.
struct ParsedShare {
    policy: QuorumPolicy,
    signature: Signature,
}

fn parse_share(text: &str) -> AuditResult<ParsedShare> {
    if text.len() > MAX_SIGNATURE_TEXT {
        return Err(AuditError::InvalidRecord(
            "party signature is too long".into(),
        ));
    }
    let rest = text.strip_prefix(SIGNATURE_PREFIX).ok_or_else(|| {
        AuditError::InvalidRecord("party signature is not in the lgmp1 format".into())
    })?;
    let (policy_text, signature_text) = rest
        .split_once('.')
        .ok_or_else(|| AuditError::InvalidRecord("party signature has no signature part".into()))?;
    let policy_bytes = legalis_crypto::encoding::base64url_decode(policy_text)?;
    let policy = QuorumPolicy::from_bytes(&policy_bytes)?;
    let signature = signature_text.parse::<Signature>()?;
    Ok(ParsedShare { policy, signature })
}

impl PartySignature {
    /// Creates a new party signature.
    ///
    /// A share can only be made for a configuration (it is bound to the
    /// quorum policy), which this constructor does not have: the result
    /// carries an empty signature that never verifies. 0.1.6 returned the
    /// string `sig_<party>_<hash>`, which anyone could compute.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot sign; use PartySignature::sign with the ThresholdConfig and the party's Signer"
    )]
    pub fn new(party_id: String, data_hash: &str, _private_key: &str) -> Self {
        tracing::warn!(
            party = %party_id,
            data_hash,
            "PartySignature::new cannot sign without a threshold configuration; the signature never verifies"
        );
        Self {
            party_id,
            signature: String::new(),
            signed_at: SystemClock.now(),
        }
    }

    /// Party `party_id` of `config` approves `data_hash`, signing with
    /// `signer` (whose key must be the party's registered key); `signed_at`
    /// is recorded as the party's claim.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown party or a signer whose
    /// key is not the party's; the configuration's errors
    /// ([`ThresholdConfig::quorum_policy`]); the signer's errors.
    pub fn sign(
        config: &ThresholdConfig,
        party_id: &str,
        data_hash: &str,
        signer: &dyn Signer,
        signed_at: DateTime<Utc>,
    ) -> AuditResult<Self> {
        let expected = config.party_key_id(party_id)?;
        if signer.key_id() != expected {
            return Err(AuditError::InvalidRecord(format!(
                "the signing key is not the registered key of party {party_id:?}"
            )));
        }
        let policy = config.quorum_policy()?;
        let signature = policy.sign(signer, MULTIPARTY_APPROVAL_CONTEXT, data_hash.as_bytes())?;
        Ok(Self {
            party_id: party_id.to_string(),
            signature: format!(
                "{SIGNATURE_PREFIX}{}.{signature}",
                legalis_crypto::encoding::base64url_encode(&policy.to_bytes())
            ),
            signed_at,
        })
    }

    /// Verifies this signature against a party's public key: `public_key`
    /// (text form) made it, over `data_hash`, as a member of the quorum
    /// policy the signature names. It does not say which configuration that
    /// policy belongs to: use [`PartySignature::verify_for`] to check a
    /// signature for a configuration. 0.1.6 compared a string anyone could
    /// compute; such strings never verify.
    pub fn verify(&self, data_hash: &str, public_key: &str) -> bool {
        let Ok(key) = public_key.parse::<PublicKey>() else {
            return false;
        };
        let Ok(share) = parse_share(&self.signature) else {
            return false;
        };
        if share.signature.key_id() != key.key_id() || !share.policy.is_member(&key.key_id()) {
            return false;
        }
        let mut trust = TrustStore::new();
        if trust.insert(key, Validity::unbounded()).is_err() {
            return false;
        }
        let mut certificate = QuorumCertificate::new(&share.policy);
        if certificate.add(share.signature).is_err() {
            return false;
        }
        share
            .policy
            .examine(
                &trust,
                SystemTime::now(),
                MULTIPARTY_APPROVAL_CONTEXT,
                data_hash.as_bytes(),
                &certificate,
            )
            .is_ok_and(|report| report.rejected().is_empty() && report.signers().len() == 1)
    }

    /// Verifies this signature as party [`PartySignature::party_id`] of
    /// `config` over `data_hash`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown party or a malformed
    /// signature; [`AuditError::TamperDetected`] when the signature is not
    /// the party's valid share for this configuration.
    pub fn verify_for(&self, config: &ThresholdConfig, data_hash: &str) -> AuditResult<()> {
        let mut single = MultiPartySignature::new(data_hash.to_string());
        single.signatures.push(self.clone());
        let report = single.examine(config, &config.trust_store()?, SystemTime::now())?;
        if report.valid.contains(&self.party_id) {
            Ok(())
        } else {
            Err(AuditError::TamperDetected(format!(
                "signature of party {:?} does not verify: {}",
                self.party_id,
                report.reasons.join("; ")
            )))
        }
    }
}

/// Threshold signature configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThresholdConfig {
    /// Minimum number of signatures required
    pub threshold: usize,
    /// All parties that can participate
    pub parties: Vec<Party>,
}

impl ThresholdConfig {
    /// Creates a new threshold configuration.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a threshold of 0 or above the
    /// number of parties, more than [`MAX_PARTIES`] parties, a repeated
    /// party id or key, and a party whose key is not a legalis-crypto
    /// public key (0.1.6 accepted any string as a key).
    pub fn new(threshold: usize, parties: Vec<Party>) -> AuditResult<Self> {
        if threshold == 0 {
            return Err(AuditError::InvalidRecord(
                "Threshold must be at least 1".to_string(),
            ));
        }
        if threshold > parties.len() {
            return Err(AuditError::InvalidRecord(
                "Threshold cannot exceed number of parties".to_string(),
            ));
        }
        let config = Self { threshold, parties };
        config.validate()?;
        Ok(config)
    }

    /// Checks the configuration (see [`ThresholdConfig::new`]); the fields
    /// are public, so a configuration may have been built without `new`.
    ///
    /// # Errors
    ///
    /// As [`ThresholdConfig::new`].
    pub fn validate(&self) -> AuditResult<()> {
        self.keys().map(|_| ())
    }

    fn keys(&self) -> AuditResult<Vec<(String, PublicKey)>> {
        if self.threshold == 0 || self.threshold > self.parties.len() {
            return Err(AuditError::InvalidRecord(
                "threshold must be between 1 and the number of parties".into(),
            ));
        }
        if self.parties.len() > MAX_PARTIES {
            return Err(AuditError::InvalidRecord(format!(
                "at most {MAX_PARTIES} parties"
            )));
        }
        let mut ids = HashSet::new();
        let mut key_ids = HashSet::new();
        let mut keys = Vec::with_capacity(self.parties.len());
        for party in &self.parties {
            if !ids.insert(party.id.as_str()) {
                return Err(AuditError::InvalidRecord(format!(
                    "party {:?} is listed twice",
                    party.id
                )));
            }
            let key = party.parsed_key()?;
            if !key_ids.insert(key.key_id()) {
                return Err(AuditError::InvalidRecord(format!(
                    "party {:?} shares its key with another party",
                    party.id
                )));
            }
            keys.push((party.id.clone(), key));
        }
        Ok(keys)
    }

    /// Gets a party by ID.
    pub fn get_party(&self, party_id: &str) -> Option<&Party> {
        self.parties.iter().find(|p| p.id == party_id)
    }

    /// The key id of party `party_id`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown party or an unusable
    /// key.
    pub fn party_key_id(&self, party_id: &str) -> AuditResult<PublicKeyId> {
        let party = self
            .get_party(party_id)
            .ok_or_else(|| AuditError::InvalidRecord(format!("Unknown party: {party_id}")))?;
        Ok(party.parsed_key()?.key_id())
    }

    /// The quorum policy of this configuration: the parties' keys as
    /// members, the threshold, invalid entries rejected, post-quantum
    /// signatures only, named [`MULTIPARTY_POLICY_DOMAIN`].
    ///
    /// # Errors
    ///
    /// As [`ThresholdConfig::new`].
    pub fn quorum_policy(&self) -> AuditResult<QuorumPolicy> {
        let keys = self.keys()?;
        let threshold = u16::try_from(self.threshold)
            .map_err(|_| AuditError::InvalidRecord("threshold is too large".into()))?;
        Ok(QuorumPolicy::builder(MULTIPARTY_POLICY_DOMAIN)
            .members(keys.iter().map(|(_, k)| k.key_id()))
            .threshold(threshold)
            .build()?)
    }

    /// A trust store holding every party's key without a validity limit.
    /// Callers with key validity windows or revocations build their own
    /// store and use [`MultiPartySignature::verify_with`].
    ///
    /// # Errors
    ///
    /// As [`ThresholdConfig::new`].
    pub fn trust_store(&self) -> AuditResult<TrustStore> {
        let mut trust = TrustStore::new();
        for (_, key) in self.keys()? {
            trust.insert(key, Validity::unbounded())?;
        }
        Ok(trust)
    }
}

/// A multi-party signature that satisfies a threshold.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MultiPartySignature {
    /// The hash of the data that was signed
    pub data_hash: String,
    /// Individual signatures from parties
    pub signatures: Vec<PartySignature>,
    /// When the signature that brought the number of distinct parties to
    /// the threshold says it was made (the signer's claim; collected, not
    /// verified: see [`MultiPartySignature::verify`]).
    pub completed_at: Option<DateTime<Utc>>,
}

/// Which collected signatures count (see [`MultiPartySignature::examine`]).
struct Examination {
    /// Parties whose signature verified.
    valid: BTreeSet<String>,
    /// Why the others did not count.
    reasons: Vec<String>,
}

impl MultiPartySignature {
    /// Creates a new multi-party signature.
    pub fn new(data_hash: String) -> Self {
        Self {
            data_hash,
            signatures: Vec::new(),
            completed_at: None,
        }
    }

    /// Adds a signature from a party, without verifying it. A second
    /// signature of a party that has already signed is ignored (0.1.6
    /// counted it again). `completed_at` is set from the signature that
    /// brings the number of distinct parties to `threshold`.
    pub fn add_signature(&mut self, signature: PartySignature, threshold: usize) {
        if self
            .signatures
            .iter()
            .any(|s| s.party_id == signature.party_id)
        {
            tracing::debug!(party = %signature.party_id, "ignoring a repeated party signature");
            return;
        }
        let signed_at = signature.signed_at;
        self.signatures.push(signature);
        if self.completed_at.is_none() && self.signatures.len() >= threshold {
            self.completed_at = Some(signed_at);
        }
    }

    /// Verifies `signature` for `config` and adds it; returns whether the
    /// threshold of verified parties is now met.
    ///
    /// # Errors
    ///
    /// As [`PartySignature::verify_for`]; [`AuditError::InvalidRecord`]
    /// when the party has already signed.
    pub fn try_add_signature(
        &mut self,
        signature: PartySignature,
        config: &ThresholdConfig,
    ) -> AuditResult<bool> {
        if self
            .signatures
            .iter()
            .any(|s| s.party_id == signature.party_id)
        {
            return Err(AuditError::InvalidRecord(format!(
                "party {:?} has already signed",
                signature.party_id
            )));
        }
        signature.verify_for(config, &self.data_hash)?;
        self.add_signature(signature, config.threshold);
        self.verify(config)
    }

    fn examine(
        &self,
        config: &ThresholdConfig,
        trust: &TrustStore,
        at: SystemTime,
    ) -> AuditResult<Examination> {
        let policy = config.quorum_policy()?;
        let mut valid = BTreeSet::new();
        let mut reasons = Vec::new();
        let mut seen = HashSet::new();
        for sig in &self.signatures {
            let expected = config.party_key_id(&sig.party_id)?;
            if !seen.insert(sig.party_id.as_str()) {
                reasons.push(format!("party {:?} signed more than once", sig.party_id));
                continue;
            }
            let share = match parse_share(&sig.signature) {
                Ok(share) => share,
                Err(e) => {
                    reasons.push(format!("party {:?}: {e}", sig.party_id));
                    continue;
                }
            };
            if share.signature.key_id() != expected {
                reasons.push(format!(
                    "party {:?}: signed with a key that is not the party's",
                    sig.party_id
                ));
                continue;
            }
            if share.policy != policy {
                reasons.push(format!(
                    "party {:?}: signed for another configuration",
                    sig.party_id
                ));
                continue;
            }
            let mut certificate = QuorumCertificate::new(&policy);
            certificate.add(share.signature)?;
            let report = policy.examine(
                trust,
                at,
                MULTIPARTY_APPROVAL_CONTEXT,
                self.data_hash.as_bytes(),
                &certificate,
            )?;
            if report.signers().contains(&expected) {
                valid.insert(sig.party_id.clone());
            } else {
                let why = report
                    .rejected()
                    .first()
                    .map(|r| format!("{:?}", r.reason()))
                    .unwrap_or_else(|| "not counted".into());
                reasons.push(format!("party {:?}: {why}", sig.party_id));
            }
        }
        Ok(Examination { valid, reasons })
    }

    /// Verifies all signatures against the threshold config: `Ok(true)`
    /// when at least `threshold` distinct parties made valid signatures and
    /// no collected signature is invalid; `Ok(false)` otherwise.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a signature of a party the
    /// configuration does not know, or an invalid configuration.
    pub fn verify(&self, config: &ThresholdConfig) -> AuditResult<bool> {
        self.verify_with(config, &config.trust_store()?, SystemTime::now())
    }

    /// Like [`MultiPartySignature::verify`], with the parties' keys taken
    /// from `trust` at time `at` (validity windows and revocations apply).
    ///
    /// # Errors
    ///
    /// As [`MultiPartySignature::verify`].
    pub fn verify_with(
        &self,
        config: &ThresholdConfig,
        trust: &TrustStore,
        at: SystemTime,
    ) -> AuditResult<bool> {
        let report = self.examine(config, trust, at)?;
        if !report.reasons.is_empty() {
            tracing::warn!(reasons = ?report.reasons, "multi-party signature has entries that do not count");
            return Ok(false);
        }
        Ok(report.valid.len() >= config.threshold)
    }

    /// The parties whose signatures verify for `config`.
    ///
    /// # Errors
    ///
    /// As [`MultiPartySignature::verify`].
    pub fn verified_parties(&self, config: &ThresholdConfig) -> AuditResult<Vec<String>> {
        let report = self.examine(config, &config.trust_store()?, SystemTime::now())?;
        Ok(report.valid.into_iter().collect())
    }

    /// Gets the list of parties that have signed (collected, not verified),
    /// each once.
    pub fn signed_parties(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        self.signatures
            .iter()
            .filter(|s| seen.insert(s.party_id.as_str()))
            .map(|s| s.party_id.clone())
            .collect()
    }

    /// Whether signatures of at least `threshold` distinct parties have
    /// been collected. This does not verify them: use
    /// [`MultiPartySignature::verify`] before relying on the approval.
    pub fn is_complete(&self, threshold: usize) -> bool {
        self.signed_parties().len() >= threshold
    }
}

/// Manager for multi-party verification of audit trails.
pub struct MultiPartyVerifier {
    config: ThresholdConfig,
    signatures: HashMap<String, MultiPartySignature>,
}

/// The versioned export of [`MultiPartyVerifier::export_signatures`].
#[derive(Serialize, Deserialize)]
struct Export {
    format: String,
    version: u32,
    signatures: HashMap<String, MultiPartySignature>,
}

impl MultiPartyVerifier {
    /// Creates a new multi-party verifier.
    pub fn new(config: ThresholdConfig) -> Self {
        Self {
            config,
            signatures: HashMap::new(),
        }
    }

    /// The digest the parties sign for `records` (in this order):
    /// `sha256:<hex>` of the RFC 6962 root described in the
    /// [module documentation](self).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty record set; the error of
    /// [`AuditRecord::try_verify`] for a record whose hash does not match
    /// its content.
    pub fn records_digest(records: &[AuditRecord]) -> AuditResult<String> {
        Ok(record_set::root_text(&record_set::records_root(
            MULTIPARTY_RECORDS_DOMAIN,
            records,
        )?))
    }

    /// Signs a set of audit records as a specific party. `private_key` is
    /// the party's legalis-crypto secret key in unpadded base64url
    /// ([`SigningKey::export_secret`]); prefer
    /// [`MultiPartyVerifier::sign_records_with`], which takes any
    /// [`Signer`] (a key store, a remote signer).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unknown party or a key that is
    /// not a legalis-crypto secret key; as
    /// [`MultiPartyVerifier::sign_records_with`].
    pub fn sign_records(
        &mut self,
        records: &[AuditRecord],
        party_id: &str,
        private_key: &str,
    ) -> AuditResult<()> {
        self.config.party_key_id(party_id)?;
        let bytes = legalis_crypto::encoding::base64url_decode(private_key.trim())
            .map_err(|_| AuditError::InvalidRecord("the private key is not base64url".into()))?;
        let key = SigningKey::from_secret_bytes(&bytes).map_err(|e| {
            AuditError::InvalidRecord(format!(
                "the private key is not a legalis-crypto secret key: {e}"
            ))
        })?;
        self.sign_records_with(records, party_id, &key)
    }

    /// Signs `records` as party `party_id` with `signer`, recording the
    /// system time as the signing claim.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyVerifier::sign_records_at`].
    pub fn sign_records_with(
        &mut self,
        records: &[AuditRecord],
        party_id: &str,
        signer: &dyn Signer,
    ) -> AuditResult<()> {
        self.sign_records_at(records, party_id, signer, SystemClock.now())
    }

    /// Signs `records` as party `party_id` with `signer`, recording
    /// `signed_at` as the signing claim.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyVerifier::records_digest`] and
    /// [`PartySignature::sign`]; [`AuditError::InvalidRecord`] when the
    /// party has already signed these records.
    pub fn sign_records_at(
        &mut self,
        records: &[AuditRecord],
        party_id: &str,
        signer: &dyn Signer,
        signed_at: DateTime<Utc>,
    ) -> AuditResult<()> {
        let data_hash = Self::records_digest(records)?;
        let signature =
            PartySignature::sign(&self.config, party_id, &data_hash, signer, signed_at)?;
        let multi_sig = self
            .signatures
            .entry(data_hash.clone())
            .or_insert_with(|| MultiPartySignature::new(data_hash));
        if multi_sig.signed_parties().iter().any(|p| p == party_id) {
            return Err(AuditError::InvalidRecord(format!(
                "party {party_id:?} has already signed these records"
            )));
        }
        multi_sig.add_signature(signature, self.config.threshold);
        Ok(())
    }

    /// Verifies that a set of records has sufficient signatures.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyVerifier::records_digest`];
    /// [`AuditError::InvalidRecord`] when no signatures were collected for
    /// these records; as [`MultiPartySignature::verify`].
    pub fn verify_records(&self, records: &[AuditRecord]) -> AuditResult<bool> {
        self.verify_records_at(records, SystemTime::now())
    }

    /// Like [`MultiPartyVerifier::verify_records`] at time `at`.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyVerifier::verify_records`].
    pub fn verify_records_at(&self, records: &[AuditRecord], at: SystemTime) -> AuditResult<bool> {
        let data_hash = Self::records_digest(records)?;
        let multi_sig = self
            .signatures
            .get(&data_hash)
            .ok_or_else(|| AuditError::InvalidRecord("No signatures found".to_string()))?;
        multi_sig.verify_with(&self.config, &self.config.trust_store()?, at)
    }

    /// Gets the collection status for a set of records (collected
    /// signatures, not verified; [`MultiPartyVerifier::verify_records`]
    /// verifies). `None` when nothing was collected or the records cannot
    /// be digested (see [`MultiPartyVerifier::records_digest`]).
    pub fn get_signature_status(&self, records: &[AuditRecord]) -> Option<SignatureStatus> {
        let data_hash = Self::records_digest(records).ok()?;
        self.signatures.get(&data_hash).map(|sig| {
            let signed_parties = sig.signed_parties();
            SignatureStatus {
                threshold: self.config.threshold,
                current_signatures: signed_parties.len(),
                is_complete: signed_parties.len() >= self.config.threshold,
                signed_parties,
                completed_at: sig.completed_at,
            }
        })
    }

    /// The status for `records` counting only signatures that verify.
    ///
    /// # Errors
    ///
    /// As [`MultiPartyVerifier::verify_records`].
    pub fn verified_signature_status(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<SignatureStatus> {
        let data_hash = Self::records_digest(records)?;
        let multi_sig = self
            .signatures
            .get(&data_hash)
            .ok_or_else(|| AuditError::InvalidRecord("No signatures found".to_string()))?;
        let signed_parties = multi_sig.verified_parties(&self.config)?;
        let is_complete = multi_sig.verify(&self.config)?;
        Ok(SignatureStatus {
            threshold: self.config.threshold,
            current_signatures: signed_parties.len(),
            signed_parties,
            is_complete,
            completed_at: if is_complete {
                multi_sig.completed_at
            } else {
                None
            },
        })
    }

    /// Gets all signatures.
    pub fn all_signatures(&self) -> &HashMap<String, MultiPartySignature> {
        &self.signatures
    }

    /// Exports signatures to JSON:
    /// `{"format": "legalis-audit-multiparty", "version": 2, "signatures": {..}}`.
    ///
    /// # Errors
    ///
    /// [`AuditError::SerializationError`].
    pub fn export_signatures(&self) -> AuditResult<String> {
        serde_json::to_string_pretty(&Export {
            format: MULTIPARTY_EXPORT_FORMAT.into(),
            version: MULTIPARTY_EXPORT_VERSION,
            signatures: self.signatures.clone(),
        })
        .map_err(AuditError::SerializationError)
    }

    /// Imports signatures from JSON: the versioned export, or the 0.1.6
    /// export (a bare map), whose signatures never verify.
    ///
    /// # Errors
    ///
    /// [`AuditError::SerializationError`] for malformed JSON;
    /// [`AuditError::InvalidRecord`] for an unknown format or version.
    pub fn import_signatures(&mut self, json: &str) -> AuditResult<()> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(AuditError::SerializationError)?;
        let signatures = if value.get("format").is_some() {
            let export: Export =
                serde_json::from_value(value).map_err(AuditError::SerializationError)?;
            if export.format != MULTIPARTY_EXPORT_FORMAT
                || export.version != MULTIPARTY_EXPORT_VERSION
            {
                return Err(AuditError::InvalidRecord(format!(
                    "unsupported multi-party export {:?} version {}",
                    export.format, export.version
                )));
            }
            export.signatures
        } else {
            serde_json::from_value(value).map_err(AuditError::SerializationError)?
        };
        self.signatures = signatures;
        Ok(())
    }
}

/// Status of a multi-party signature.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignatureStatus {
    /// Required threshold
    pub threshold: usize,
    /// Number of distinct parties counted
    pub current_signatures: usize,
    /// Parties counted
    pub signed_parties: Vec<String>,
    /// Whether threshold is met
    pub is_complete: bool,
    /// When threshold was completed (the signer's claim)
    pub completed_at: Option<DateTime<Utc>>,
}

#[cfg(test)]
#[path = "multiparty_tests.rs"]
mod tests;
