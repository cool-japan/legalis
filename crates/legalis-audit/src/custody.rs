//! Chain-of-custody tracking for forensic audit trails.
//!
//! A [`CustodyChain`] records who handled the evidence for one audit record,
//! when, where and what they did. Each [`CustodyRecord`] is hashed and
//! linked to the record before it:
//!
//! * `record_hash` is `sha256:<64 hex digits>`, the canonical digest (RFC
//!   8785 JSON in a length-prefixed SHA-256 transcript, domain
//!   [`CUSTODY_RECORD_DOMAIN`]) of every field except `signature` and
//!   `record_hash` itself: id, audit record id, timestamp, event, the whole
//!   handler (id, name, role, organization), location, notes and
//!   `previous_hash`. Changing any of them, or inserting, removing or
//!   reordering a record, breaks the hash or a link.
//! * `signature` (optional) is the handler's `legalis_crypto::sign`
//!   signature (hybrid Ed25519 + ML-DSA-65 by default) over the 32 bytes of
//!   that digest under [`CUSTODY_SIGNATURE_CONTEXT`], in the text form
//!   `lgcs-sig1:<base64url signature>`. Sign with [`CustodyRecord::sign_with`]
//!   after the record has been linked into its chain
//!   ([`CustodyManager::add_signed_custody_record`] does both).
//!
//! # What the checks establish
//!
//! [`CustodyChain::verify_integrity`] recomputes every hash and link and
//! checks that signatures are well formed; it uses no key, so it detects
//! edits by someone who does not recompute the hashes, not a rewrite of the
//! whole chain. [`CustodyChain::verify_integrity_with`] also verifies every
//! signature against the key registered for the record's handler id in a
//! [`CustodianKeys`] store, at a validation time the verifier chooses, and
//! requires every record to be signed: that shows who attested each step.
//! Record timestamps are what the writer claimed.
//!
//! Records written by 0.1.6 carry a 64-bit polynomial hash that covered
//! neither the location, the notes nor the handler's name, role and
//! organization; they never verify. [`CustodyRecord::verify_legacy_v016`]
//! checks such a hash read-only and [`CustodyChain::migrate_v016`] re-hashes
//! a 0.1.6 chain (which starts tamper evidence from the migration on).

use crate::contexts::{CUSTODY_RECORD_DOMAIN, CUSTODY_SIGNATURE_CONTEXT};
pub use crate::evidence::CustodianKeys;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::hash::Digest;
use legalis_crypto::sign::{PublicKeyId, Signature, Signer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::str::FromStr;
use std::time::SystemTime;
use uuid::Uuid;

/// The prefix of [`CustodyRecord::record_hash`] in this release.
pub const CUSTODY_HASH_PREFIX: &str = "sha256:";

/// The prefix of a handler signature in [`CustodyRecord::signature`].
pub const CUSTODY_SIGNATURE_PREFIX: &str = "lgcs-sig1:";

/// Chain-of-custody record for audit evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyRecord {
    /// Unique identifier for this custody record
    pub id: Uuid,
    /// The audit record being tracked
    pub audit_record_id: Uuid,
    /// Timestamp of custody event
    pub timestamp: DateTime<Utc>,
    /// Type of custody event
    pub event: CustodyEvent,
    /// Handler information
    pub handler: CustodyHandler,
    /// Location where event occurred
    pub location: String,
    /// Notes or comments
    pub notes: Option<String>,
    /// The handler's signature over the record hash
    /// (`lgcs-sig1:<signature>`, see the module documentation).
    pub signature: Option<String>,
    /// Hash of previous custody record
    pub previous_hash: Option<String>,
    /// Hash of this custody record (`sha256:<hex>` over every other field
    /// except the signature)
    pub record_hash: String,
}

/// Type of custody event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CustodyEvent {
    /// Evidence collected
    Collected,
    /// Evidence transferred to another handler
    Transferred,
    /// Evidence examined
    Examined,
    /// Evidence sealed
    Sealed,
    /// Evidence unsealed
    Unsealed,
    /// Evidence stored
    Stored,
    /// Evidence retrieved
    Retrieved,
    /// Evidence returned
    Returned,
    /// Evidence disposed
    Disposed,
}

/// Handler who takes custody of evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyHandler {
    /// Handler ID (badge number, employee ID, etc.)
    pub id: String,
    /// Handler name
    pub name: String,
    /// Handler role (investigator, analyst, custodian, etc.)
    pub role: String,
    /// Organization
    pub organization: String,
}

/// Everything a custody record hash covers.
#[derive(Serialize)]
struct HashView<'a> {
    id: &'a Uuid,
    audit_record_id: &'a Uuid,
    timestamp: &'a DateTime<Utc>,
    event: &'a CustodyEvent,
    handler: &'a CustodyHandler,
    location: &'a str,
    notes: Option<&'a str>,
    previous_hash: Option<&'a str>,
}

impl CustodyRecord {
    /// Creates a new custody record, timestamped with the wall clock. See
    /// [`CustodyRecord::new_at`].
    pub fn new(
        audit_record_id: Uuid,
        event: CustodyEvent,
        handler: CustodyHandler,
        location: String,
        notes: Option<String>,
        previous_hash: Option<String>,
    ) -> Self {
        Self::new_at(
            audit_record_id,
            event,
            handler,
            location,
            notes,
            previous_hash,
            Utc::now(),
        )
    }

    /// Creates a new custody record with the given timestamp. When the
    /// record cannot be hashed (which only an encoding failure causes) its
    /// `record_hash` is empty and it never verifies.
    pub fn new_at(
        audit_record_id: Uuid,
        event: CustodyEvent,
        handler: CustodyHandler,
        location: String,
        notes: Option<String>,
        previous_hash: Option<String>,
        timestamp: DateTime<Utc>,
    ) -> Self {
        let mut record = Self {
            id: Uuid::new_v4(),
            audit_record_id,
            timestamp,
            event,
            handler,
            location,
            notes,
            signature: None,
            previous_hash,
            record_hash: String::new(),
        };
        record.record_hash = record.compute_hash();
        record
    }

    fn digest(&self) -> AuditResult<Digest<32>> {
        let view = HashView {
            id: &self.id,
            audit_record_id: &self.audit_record_id,
            timestamp: &self.timestamp,
            event: &self.event,
            handler: &self.handler,
            location: &self.location,
            notes: self.notes.as_deref(),
            previous_hash: self.previous_hash.as_deref(),
        };
        canonical_digest(CUSTODY_RECORD_DOMAIN, &view)
            .map_err(|e| AuditError::InvalidRecord(format!("custody record cannot be hashed: {e}")))
    }

    /// The hash this record should carry (`sha256:<hex>`).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the record cannot be encoded.
    pub fn try_compute_hash(&self) -> AuditResult<String> {
        Ok(format!("{CUSTODY_HASH_PREFIX}{}", self.digest()?.to_hex()))
    }

    /// Computes the hash for this custody record (empty when it cannot be
    /// encoded, which never verifies).
    fn compute_hash(&self) -> String {
        self.try_compute_hash().unwrap_or_else(|e| {
            tracing::error!(custody_record = %self.id, error = %e, "custody hash not computable");
            String::new()
        })
    }

    /// Recomputes the hash after a change of `previous_hash` (or any other
    /// field) and drops a signature, which no longer covers the record.
    fn rehash(&mut self) {
        self.signature = None;
        self.record_hash = self.compute_hash();
    }

    /// Verifies the integrity of this custody record: the stored hash is
    /// the current-format hash of every field. A 0.1.6 record gives
    /// `false` (see [`CustodyRecord::verify_legacy_v016`]).
    pub fn verify(&self) -> bool {
        self.try_verify().is_ok()
    }

    /// [`CustodyRecord::verify`] with the reason of a failure.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] with the `legacy hash: ` prefix for a
    /// 0.1.6 hash ([`AuditError::is_legacy_hash`]);
    /// [`AuditError::TamperDetected`] when the hash does not match, or the
    /// signature field is not a well-formed signature.
    pub fn try_verify(&self) -> AuditResult<()> {
        if !self.record_hash.starts_with(CUSTODY_HASH_PREFIX) {
            if self.verify_legacy_v016() {
                return Err(AuditError::legacy_hash(format!(
                    "custody record {} carries a 0.1.6 hash (see CustodyChain::migrate_v016)",
                    self.id
                )));
            }
            return Err(AuditError::TamperDetected(format!(
                "custody record {} has an invalid hash",
                self.id
            )));
        }
        if self.try_compute_hash()? != self.record_hash {
            return Err(AuditError::TamperDetected(format!(
                "custody record {} has an invalid hash",
                self.id
            )));
        }
        if self.signature.is_some() {
            self.parsed_signature()?;
        }
        Ok(())
    }

    /// The signature in the record, parsed.
    fn parsed_signature(&self) -> AuditResult<Option<Signature>> {
        let Some(text) = self.signature.as_deref() else {
            return Ok(None);
        };
        let malformed = || {
            AuditError::TamperDetected(format!(
                "custody record {} carries a malformed signature",
                self.id
            ))
        };
        let body = text
            .strip_prefix(CUSTODY_SIGNATURE_PREFIX)
            .ok_or_else(malformed)?;
        let signature = Signature::from_str(body)
            .ok()
            .filter(|s| s.to_string() == body)
            .ok_or_else(malformed)?;
        Ok(Some(signature))
    }

    /// Stores `signature` as this record's signature, unchecked.
    ///
    /// Only the text form `lgcs-sig1:<legalis-crypto signature>` is
    /// accepted by the verifiers: anything else makes
    /// [`CustodyRecord::try_verify`] and [`CustodyChain::verify_integrity`]
    /// report tampering, and the signature is checked against the
    /// handler's key only by [`CustodyChain::verify_integrity_with`]. Sign
    /// with [`CustodyRecord::sign_with`] instead.
    pub fn sign(&mut self, signature: String) {
        self.signature = Some(signature);
    }

    /// Signs the record hash with `signer` (the handler's key) and stores
    /// the signature. Sign after the record has been linked into its chain:
    /// a later change of `previous_hash` voids it.
    ///
    /// # Errors
    ///
    /// The hash errors of [`CustodyRecord::try_verify`] (the record must
    /// verify before it is signed) and the signer's errors.
    pub fn sign_with(&mut self, signer: &dyn Signer) -> AuditResult<()> {
        self.signature = None;
        self.try_verify()?;
        let digest = self.digest()?;
        let signature = signer.sign(CUSTODY_SIGNATURE_CONTEXT, digest.as_bytes())?;
        self.signature = Some(format!("{CUSTODY_SIGNATURE_PREFIX}{signature}"));
        Ok(())
    }

    /// Verifies the record and its signature at time `at`: the record must
    /// be signed by the key registered in `keys` for its handler id, valid
    /// and not revoked at `at`. Returns the key's id.
    ///
    /// # Errors
    ///
    /// As [`CustodyRecord::try_verify`]; [`AuditError::TamperDetected`] for
    /// an unsigned record, a signature that does not verify or one by
    /// another key; the trust store's errors (unknown, expired or revoked
    /// key).
    pub fn verify_signature(
        &self,
        keys: &CustodianKeys,
        at: SystemTime,
    ) -> AuditResult<PublicKeyId> {
        self.try_verify()?;
        let signature = self.parsed_signature()?.ok_or_else(|| {
            AuditError::TamperDetected(format!("custody record {} is not signed", self.id))
        })?;
        let digest = self.digest()?;
        keys.verify_holder(
            &self.handler.id,
            at,
            CUSTODY_SIGNATURE_CONTEXT,
            digest.as_bytes(),
            &signature,
        )
        .map_err(|e| match e {
            AuditError::TamperDetected(m) => {
                AuditError::TamperDetected(format!("custody record {}: {m}", self.id))
            }
            other => other,
        })
    }

    /// The 0.1.6 hash: a 64-bit polynomial over id, audit record id,
    /// timestamp seconds, event, handler id and previous hash.
    fn legacy_v016_hash(&self) -> String {
        let data = format!(
            "{}{}{}{:?}{}{}",
            self.id,
            self.audit_record_id,
            self.timestamp.timestamp(),
            self.event,
            self.handler.id,
            self.previous_hash.as_deref().unwrap_or("")
        );
        let mut hash: u64 = 0;
        for byte in data.bytes() {
            hash = hash.wrapping_mul(31).wrapping_add(u64::from(byte));
        }
        format!("{hash:x}")
    }

    /// Read-only check of a hash written by 0.1.6. NOT tamper-evident: the
    /// 0.1.6 hash ignored location, notes and most handler fields, and a
    /// 64-bit polynomial is easy to forge.
    pub fn verify_legacy_v016(&self) -> bool {
        self.legacy_v016_hash() == self.record_hash
    }
}

/// Chain of custody for an audit record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyChain {
    /// The audit record being tracked
    pub audit_record_id: Uuid,
    /// Custody records in chronological order
    pub records: Vec<CustodyRecord>,
    /// Current handler (if in custody)
    pub current_handler: Option<CustodyHandler>,
    /// Current location
    pub current_location: Option<String>,
    /// Status of the evidence
    pub status: CustodyStatus,
}

/// Status of evidence in custody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustodyStatus {
    /// Evidence is in custody
    InCustody,
    /// Evidence is sealed
    Sealed,
    /// Evidence has been returned
    Returned,
    /// Evidence has been disposed
    Disposed,
}

impl CustodyChain {
    /// Creates a new custody chain.
    pub fn new(audit_record_id: Uuid) -> Self {
        Self {
            audit_record_id,
            records: Vec::new(),
            current_handler: None,
            current_location: None,
            status: CustodyStatus::InCustody,
        }
    }

    /// The hash of the last record (what the next record links to).
    #[must_use]
    pub fn head(&self) -> Option<&str> {
        self.records.last().map(|r| r.record_hash.as_str())
    }

    /// Adds a custody record to the chain, linking it to the last record
    /// (the first record links to nothing). A record whose
    /// `previous_hash` differs from the chain head is re-linked and
    /// re-hashed; a signed record must already be linked correctly, since
    /// re-hashing would void its signature.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a record of another audit record,
    /// a signed record that does not link to the head, or a record that is
    /// earlier than the last one; the errors of
    /// [`CustodyRecord::try_verify`] for a record whose hash does not
    /// match.
    pub fn add_record(&mut self, mut record: CustodyRecord) -> AuditResult<()> {
        if record.audit_record_id != self.audit_record_id {
            return Err(AuditError::InvalidRecord(
                "Custody record is for a different audit record".to_string(),
            ));
        }
        if let Some(last) = self.records.last()
            && record.timestamp < last.timestamp
        {
            return Err(AuditError::InvalidRecord(format!(
                "custody record {} is earlier than the last record of the chain",
                record.id
            )));
        }
        let head = self.head().map(str::to_owned);
        if record.previous_hash != head {
            if record.signature.is_some() {
                return Err(AuditError::InvalidRecord(format!(
                    "custody record {} is signed but does not link to the chain head; \
                     link it first, then sign it",
                    record.id
                )));
            }
            record.previous_hash = head;
            record.rehash();
        }
        record.try_verify()?;

        self.current_handler = Some(record.handler.clone());
        self.current_location = Some(record.location.clone());
        match record.event {
            CustodyEvent::Sealed => self.status = CustodyStatus::Sealed,
            CustodyEvent::Returned => self.status = CustodyStatus::Returned,
            CustodyEvent::Disposed => self.status = CustodyStatus::Disposed,
            CustodyEvent::Unsealed => self.status = CustodyStatus::InCustody,
            _ => {}
        }

        self.records.push(record);
        Ok(())
    }

    /// Verifies the integrity of the entire custody chain without keys:
    /// every record belongs to this chain, carries the current-format hash
    /// of all its fields, links to the record before it, is not earlier
    /// than it, and carries either no signature or a well-formed one.
    /// Signatures are NOT checked against keys here: see
    /// [`CustodyChain::verify_integrity_with`].
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] naming the first record that fails;
    /// a legacy-hash error ([`AuditError::is_legacy_hash`]) for a 0.1.6
    /// chain.
    pub fn verify_integrity(&self) -> AuditResult<bool> {
        self.check(None)?;
        Ok(true)
    }

    /// [`CustodyChain::verify_integrity`], and every record must be signed
    /// by the key registered in `keys` for its handler id, valid at `at`.
    /// Returns the signing key of each record, in order.
    ///
    /// # Errors
    ///
    /// As [`CustodyChain::verify_integrity`] and
    /// [`CustodyRecord::verify_signature`].
    pub fn verify_integrity_with(
        &self,
        keys: &CustodianKeys,
        at: SystemTime,
    ) -> AuditResult<Vec<PublicKeyId>> {
        self.check(Some((keys, at)))
    }

    fn check(&self, keys: Option<(&CustodianKeys, SystemTime)>) -> AuditResult<Vec<PublicKeyId>> {
        let mut expected_prev_hash: Option<&str> = None;
        let mut previous_time: Option<DateTime<Utc>> = None;
        let mut signers = Vec::new();
        for record in &self.records {
            if record.audit_record_id != self.audit_record_id {
                return Err(AuditError::TamperDetected(format!(
                    "Custody record {} belongs to another audit record",
                    record.id
                )));
            }
            record.try_verify()?;
            if record.previous_hash.as_deref() != expected_prev_hash {
                return Err(AuditError::TamperDetected(format!(
                    "Custody record {} has broken chain link",
                    record.id
                )));
            }
            if previous_time.is_some_and(|t| record.timestamp < t) {
                return Err(AuditError::TamperDetected(format!(
                    "Custody record {} is earlier than the record before it",
                    record.id
                )));
            }
            if let Some((keys, at)) = keys {
                signers.push(record.verify_signature(keys, at)?);
            }
            expected_prev_hash = Some(&record.record_hash);
            previous_time = Some(record.timestamp);
        }
        Ok(signers)
    }

    /// Re-hashes a chain written by 0.1.6 in its present order, after
    /// checking its 0.1.6 hashes and links, and returns how many records
    /// were migrated. This attests nothing about the chain's past (the 0.1.6
    /// hashes were forgeable): it starts tamper evidence from now on.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when a record carries a signature or a
    /// current-format hash; [`AuditError::TamperDetected`] when a 0.1.6
    /// hash or link does not match.
    pub fn migrate_v016(&mut self) -> AuditResult<usize> {
        let mut previous: Option<String> = None;
        for record in &self.records {
            if record.signature.is_some() || record.record_hash.starts_with(CUSTODY_HASH_PREFIX) {
                return Err(AuditError::InvalidRecord(format!(
                    "custody record {} was not written by 0.1.6 without a signature",
                    record.id
                )));
            }
            if !record.verify_legacy_v016() || record.previous_hash != previous {
                return Err(AuditError::TamperDetected(format!(
                    "custody record {} does not match its 0.1.6 hash or link",
                    record.id
                )));
            }
            previous = Some(record.record_hash.clone());
        }
        let mut head: Option<String> = None;
        for record in &mut self.records {
            record.previous_hash = head.clone();
            record.rehash();
            head = Some(record.record_hash.clone());
        }
        self.verify_integrity()?;
        Ok(self.records.len())
    }

    /// Gets the custody timeline.
    pub fn timeline(&self) -> Vec<CustodyTimelineEntry> {
        self.records
            .iter()
            .map(|r| CustodyTimelineEntry {
                timestamp: r.timestamp,
                event: format!("{:?}", r.event),
                handler: r.handler.name.clone(),
                role: r.handler.role.clone(),
                location: r.location.clone(),
                notes: r.notes.clone(),
            })
            .collect()
    }

    /// Gets all handlers who have had custody.
    pub fn handlers(&self) -> Vec<&CustodyHandler> {
        let mut handlers = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for record in &self.records {
            if seen.insert(record.handler.id.clone()) {
                handlers.push(&record.handler);
            }
        }

        handlers
    }

    /// Gets the duration of custody (from first to last record).
    pub fn custody_duration(&self) -> Option<chrono::Duration> {
        let (first, last) = (self.records.first()?, self.records.last()?);
        if self.records.len() < 2 {
            return None;
        }
        Some(last.timestamp.signed_duration_since(first.timestamp))
    }
}

/// Entry in custody timeline.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyTimelineEntry {
    pub timestamp: DateTime<Utc>,
    pub event: String,
    pub handler: String,
    pub role: String,
    pub location: String,
    pub notes: Option<String>,
}

/// Chain-of-custody manager.
pub struct CustodyManager {
    chains: HashMap<Uuid, CustodyChain>,
}

impl CustodyManager {
    /// Creates a new custody manager.
    pub fn new() -> Self {
        Self {
            chains: HashMap::new(),
        }
    }

    /// Initializes a custody chain for an audit record.
    pub fn init_chain(&mut self, audit_record_id: Uuid) {
        self.chains
            .insert(audit_record_id, CustodyChain::new(audit_record_id));
    }

    /// Adds an unsigned custody record, timestamped with the wall clock.
    pub fn add_custody_record(
        &mut self,
        audit_record_id: Uuid,
        event: CustodyEvent,
        handler: CustodyHandler,
        location: String,
        notes: Option<String>,
    ) -> AuditResult<Uuid> {
        self.add(
            audit_record_id,
            CustodyRecord::new(audit_record_id, event, handler, location, notes, None),
            None,
        )
    }

    /// Adds a custody record with the given timestamp, linked to the chain
    /// and signed by `signer` (the handler's key).
    ///
    /// # Errors
    ///
    /// As [`CustodyChain::add_record`] and [`CustodyRecord::sign_with`];
    /// the chain is unchanged on error.
    #[allow(clippy::too_many_arguments)]
    pub fn add_signed_custody_record(
        &mut self,
        audit_record_id: Uuid,
        event: CustodyEvent,
        handler: CustodyHandler,
        location: String,
        notes: Option<String>,
        timestamp: DateTime<Utc>,
        signer: &dyn Signer,
    ) -> AuditResult<Uuid> {
        let record = CustodyRecord::new_at(
            audit_record_id,
            event,
            handler,
            location,
            notes,
            None,
            timestamp,
        );
        self.add(audit_record_id, record, Some(signer))
    }

    fn add(
        &mut self,
        audit_record_id: Uuid,
        mut record: CustodyRecord,
        signer: Option<&dyn Signer>,
    ) -> AuditResult<Uuid> {
        let chain = self
            .chains
            .entry(audit_record_id)
            .or_insert_with(|| CustodyChain::new(audit_record_id));
        record.previous_hash = chain.head().map(str::to_owned);
        record.rehash();
        if let Some(signer) = signer {
            record.sign_with(signer)?;
        }
        let record_id = record.id;
        chain.add_record(record)?;
        Ok(record_id)
    }

    /// Gets a custody chain.
    pub fn get_chain(&self, audit_record_id: Uuid) -> Option<&CustodyChain> {
        self.chains.get(&audit_record_id)
    }

    /// Verifies all custody chains without keys (see
    /// [`CustodyChain::verify_integrity`]).
    pub fn verify_all(&self) -> AuditResult<bool> {
        for chain in self.chains.values() {
            chain.verify_integrity()?;
        }
        Ok(true)
    }

    /// Verifies all custody chains and every signature against `keys` at
    /// `at` (see [`CustodyChain::verify_integrity_with`]).
    ///
    /// # Errors
    ///
    /// The first failure of any chain.
    pub fn verify_all_with(&self, keys: &CustodianKeys, at: SystemTime) -> AuditResult<()> {
        for chain in self.chains.values() {
            chain.verify_integrity_with(keys, at)?;
        }
        Ok(())
    }

    /// Exports custody chains for audit records.
    pub fn export_chains(&self, audit_records: &[AuditRecord]) -> Vec<CustodyChain> {
        audit_records
            .iter()
            .filter_map(|r| self.chains.get(&r.id).cloned())
            .collect()
    }

    /// Generates a custody report.
    pub fn generate_report(&self) -> CustodyReport {
        let with = |status| self.chains.values().filter(|c| c.status == status).count();
        CustodyReport {
            total_chains: self.chains.len(),
            total_custody_records: self.chains.values().map(|c| c.records.len()).sum(),
            chains_in_custody: with(CustodyStatus::InCustody),
            chains_sealed: with(CustodyStatus::Sealed),
            chains_returned: with(CustodyStatus::Returned),
            chains_disposed: with(CustodyStatus::Disposed),
        }
    }
}

impl Default for CustodyManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Custody report summary.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyReport {
    pub total_chains: usize,
    pub total_custody_records: usize,
    pub chains_in_custody: usize,
    pub chains_sealed: usize,
    pub chains_returned: usize,
    pub chains_disposed: usize,
}

#[cfg(test)]
#[path = "custody_tests.rs"]
mod tests;
