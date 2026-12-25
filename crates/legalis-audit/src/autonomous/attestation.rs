//! Continuous compliance attestation.
//!
//! An [`AttestationEngine`] produces [`ComplianceAttestation`]s: statements
//! that, over a time window, a set of compliance checks held (or did not).
//! Each attestation
//!
//! - names the **window** and pins the **records** it covers with a SHA-256
//!   digest of their hashes ([`coverage_digest`]);
//! - records the **outcome of each [`AttestationCheck`]** and an overall
//!   [`AttestationVerdict`];
//! - carries a **hash** of all of that ([`ComplianceAttestation::try_compute_hash`])
//!   and the hash of the attestation before it, so that a sequence forms a
//!   chain;
//! - is **signed**: with a standardised post-quantum key of
//!   `legalis_crypto::sign` (SLH-DSA, ML-DSA or a hybrid) by
//!   [`AttestationEngine::attest_records_signed`], which gives a
//!   [`SignedAttestation`] and is the recommended way; or by an engine made
//!   with [`AttestationEngine::with_signing`] with this crate's own,
//!   not standardised one-time scheme ([`crate::quantum::signatures`]).
//!
//! # What the checks establish
//!
//! The hash and the chain show accidental changes only: anyone can compute
//! them. The public key inside an attestation shows nothing about its origin
//! either, because anyone can make a key. Get the engine's key
//! ([`AttestationEngine::public_key`]) over a trusted way and verify with
//! [`ComplianceAttestation::verify_with_key`] or
//! [`verify_attestation_chain_with_keys`]. A chain that ends early is still a
//! valid chain; compare its last hash with [`AttestationEngine::last_hash`].

use crate::autonomous::monitor::{ComplianceMonitor, MonitorReport, MonitorSeverity};
use crate::autonomous::signed::SignedAttestation;
use crate::contexts::ATTESTATION_HASH_DOMAIN;
use crate::quantum::{
    MerklePublicKey, MerkleSignature, PqHashAlgorithm, QuantumKeyStore, sha256, to_hex,
};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Duration, Utc};
use legalis_crypto::canonical::canonical_digest_with;
use legalis_crypto::hash::HashAlgorithm;
use legalis_crypto::sign::Signer;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The outcome of a single attested check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckOutcome {
    /// The check passed.
    Pass,
    /// The check failed.
    Fail,
    /// The check could not be evaluated (e.g. no data).
    Inconclusive,
}

impl CheckOutcome {
    fn label(self) -> &'static str {
        match self {
            CheckOutcome::Pass => "pass",
            CheckOutcome::Fail => "fail",
            CheckOutcome::Inconclusive => "inconclusive",
        }
    }
}

/// A single compliance check captured in an attestation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttestationCheck {
    /// Stable identifier (e.g. an invariant id or control id).
    pub id: String,
    /// Human-readable description.
    pub description: String,
    /// Outcome of the check.
    pub outcome: CheckOutcome,
    /// Optional supporting detail (observed value, message, ...).
    pub detail: Option<String>,
}

impl AttestationCheck {
    /// Builds a check.
    pub fn new(
        id: impl Into<String>,
        description: impl Into<String>,
        outcome: CheckOutcome,
    ) -> Self {
        Self {
            id: id.into(),
            description: description.into(),
            outcome,
            detail: None,
        }
    }

    /// Adds detail (builder style).
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// The overall verdict of an attestation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AttestationVerdict {
    /// All checks passed.
    Compliant,
    /// Some checks could not be evaluated, but none failed.
    PartiallyAttested,
    /// At least one check failed.
    NonCompliant,
}

impl AttestationVerdict {
    /// Derives a verdict from a slice of check outcomes.
    pub fn from_checks(checks: &[AttestationCheck]) -> Self {
        if checks.iter().any(|c| c.outcome == CheckOutcome::Fail) {
            AttestationVerdict::NonCompliant
        } else if checks
            .iter()
            .any(|c| c.outcome == CheckOutcome::Inconclusive)
        {
            AttestationVerdict::PartiallyAttested
        } else {
            AttestationVerdict::Compliant
        }
    }

    /// Stable lower-snake label.
    pub fn label(self) -> &'static str {
        match self {
            AttestationVerdict::Compliant => "compliant",
            AttestationVerdict::PartiallyAttested => "partially_attested",
            AttestationVerdict::NonCompliant => "non_compliant",
        }
    }
}

/// A quantum-resistant signature over an attestation digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttestationSignature {
    /// The compact public key the signature verifies against.
    pub public_key: MerklePublicKey,
    /// The hash-based Merkle signature.
    pub signature: MerkleSignature,
}

/// A tamper-evident statement of compliance over a time window.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceAttestation {
    /// Stable identifier.
    pub id: Uuid,
    /// Inclusive start of the attested window.
    pub window_start: DateTime<Utc>,
    /// Exclusive (or inclusive) end of the attested window.
    pub window_end: DateTime<Utc>,
    /// Number of records covered.
    pub records_covered: usize,
    /// Digest of the covered records ([`coverage_digest`]).
    pub coverage_digest: String,
    /// The checks evaluated for this window.
    pub checks: Vec<AttestationCheck>,
    /// Overall verdict.
    pub verdict: AttestationVerdict,
    /// The hash algorithm used for the digest/chain.
    pub algorithm: PqHashAlgorithm,
    /// When the attestation was produced.
    pub generated_at: DateTime<Utc>,
    /// Hash of the previous attestation (chain linkage).
    pub previous_hash: Option<String>,
    /// Hash of this attestation's content
    /// ([`ComplianceAttestation::try_compute_hash`]).
    pub attestation_hash: String,
    /// Optional quantum-resistant signature over [`Self::attestation_hash`].
    pub signature: Option<AttestationSignature>,
}

/// Every field of an attestation except its hash and signature.
#[derive(Serialize)]
struct AttestationView<'a> {
    id: &'a Uuid,
    window_start: &'a DateTime<Utc>,
    window_end: &'a DateTime<Utc>,
    records_covered: usize,
    coverage_digest: &'a str,
    checks: &'a [AttestationCheck],
    verdict: AttestationVerdict,
    algorithm: PqHashAlgorithm,
    generated_at: &'a DateTime<Utc>,
    previous_hash: Option<&'a str>,
}

impl ComplianceAttestation {
    /// The hash of this attestation: `sha256:<hex>`, the canonical digest
    /// under [`ATTESTATION_HASH_DOMAIN`] of every field (times in full
    /// precision) except `attestation_hash` and `signature`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the attestation cannot be encoded.
    pub fn try_compute_hash(&self) -> AuditResult<String> {
        let Self {
            id,
            window_start,
            window_end,
            records_covered,
            coverage_digest,
            checks,
            verdict,
            algorithm,
            generated_at,
            previous_hash,
            attestation_hash: _,
            signature: _,
        } = self;
        let view = AttestationView {
            id,
            window_start,
            window_end,
            records_covered: *records_covered,
            coverage_digest,
            checks,
            verdict: *verdict,
            algorithm: *algorithm,
            generated_at,
            previous_hash: previous_hash.as_deref(),
        };
        canonical_digest_with(HashAlgorithm::Sha256, ATTESTATION_HASH_DOMAIN, &view)
            .map(|d| d.to_string())
            .map_err(|e| AuditError::InvalidRecord(format!("attestation cannot be hashed: {e}")))
    }

    /// The hash 0.1.6 wrote.
    fn legacy_v016_hash(&self) -> String {
        let mut buf = Vec::new();
        buf.extend_from_slice(self.id.as_bytes());
        buf.extend_from_slice(&self.window_start.timestamp().to_le_bytes());
        buf.extend_from_slice(&self.window_end.timestamp().to_le_bytes());
        buf.extend_from_slice(&(self.records_covered as u64).to_le_bytes());
        buf.extend_from_slice(self.coverage_digest.as_bytes());
        buf.extend_from_slice(self.verdict.label().as_bytes());
        if let Some(prev) = &self.previous_hash {
            buf.extend_from_slice(prev.as_bytes());
        }
        for c in &self.checks {
            buf.extend_from_slice(c.id.as_bytes());
            buf.extend_from_slice(c.outcome.label().as_bytes());
        }
        to_hex(&sha256(&buf))
    }

    /// Whether `attestation_hash` is the hash of the content. This is not
    /// proof of origin ([`Self::verify_with_key`]). Attestations of 0.1.6 (a
    /// hash without the `sha256:` prefix) never verify; see
    /// [`Self::verify_legacy_v016_hash`].
    pub fn verify_hash(&self) -> bool {
        self.try_compute_hash()
            .is_ok_and(|hash| hash == self.attestation_hash)
    }

    /// Whether `attestation_hash` is what 0.1.6 wrote for this attestation.
    /// That hash does not cover the descriptions and details of the checks,
    /// the algorithm and the time of generation, so those may have been
    /// changed.
    #[must_use]
    pub fn verify_legacy_v016_hash(&self) -> bool {
        self.legacy_v016_hash() == self.attestation_hash
    }

    /// Verifies that the holder of `key` signed exactly this attestation.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unsigned attestation;
    /// [`AuditError::TamperDetected`] when the content does not match its
    /// hash, the attestation is signed with another key, or the signature
    /// does not verify.
    pub fn verify_with_key(&self, key: &MerklePublicKey) -> AuditResult<()> {
        self.verify_with_keys(std::slice::from_ref(key))
    }

    fn verify_with_keys(&self, keys: &[MerklePublicKey]) -> AuditResult<()> {
        let tampered =
            |what: &str| AuditError::TamperDetected(format!("attestation {}: {what}", self.id));
        if self.try_compute_hash()? != self.attestation_hash {
            return Err(tampered("the content does not match its hash"));
        }
        let Some(signature) = &self.signature else {
            return Err(AuditError::InvalidRecord(format!(
                "attestation {} is not signed",
                self.id
            )));
        };
        let Some(key) = keys.iter().find(|k| **k == signature.public_key) else {
            return Err(tampered("it is signed with a key that is not trusted"));
        };
        if !key.verify(self.attestation_hash.as_bytes(), &signature.signature) {
            return Err(tampered("the signature does not verify"));
        }
        Ok(())
    }

    /// `Ok(false)` when the content does not match its hash or the signature
    /// does not verify under the public key inside the attestation. Anything
    /// better cannot be said without a trusted key, so this is never
    /// `Ok(true)` (0.1.6 answered so for unsigned attestations and for
    /// foreign keys).
    ///
    /// # Errors
    ///
    /// [`AuditError::not_configured`] when nothing contradicts the
    /// attestation but its origin is unknown.
    #[deprecated(
        since = "0.1.7",
        note = "cannot know the signer; use verify_with_key, or verify_hash for the content alone"
    )]
    pub fn verify_signature(&self) -> AuditResult<bool> {
        if !self.verify_hash() {
            return Ok(false);
        }
        if let Some(sig) = &self.signature
            && !sig
                .public_key
                .verify(self.attestation_hash.as_bytes(), &sig.signature)
        {
            return Ok(false);
        }
        Err(AuditError::not_configured(
            "trusted attestation key (use verify_with_key)",
        ))
    }

    /// Whether `records` are exactly the attested records (in any order).
    /// The hash of every record is recomputed.
    pub fn verify_coverage(&self, records: &[AuditRecord]) -> bool {
        records.len() == self.records_covered && coverage_digest(records) == self.coverage_digest
    }
}

/// What a record contributes to [`coverage_digest`]: its stored hash when
/// that is the hash of its content, otherwise also the hash of its content.
fn coverage_token(record: &AuditRecord) -> String {
    let intact = record.try_verify().is_ok()
        || crate::chain::legacy_v016_hash_matches(record).unwrap_or(false);
    if intact {
        return record.record_hash.clone();
    }
    let mut actual = record.clone();
    match actual.try_relink(record.previous_hash.clone()) {
        Ok(()) => format!("broken:{}:{}", record.record_hash, actual.record_hash),
        Err(e) => {
            tracing::warn!(record = %record.id, error = %e, "record cannot be hashed");
            // Never equal to the token of any other record or call.
            format!("unhashable:{}", Uuid::new_v4())
        }
    }
}

/// An order-independent SHA-256 digest over the sorted hashes of a record
/// set: two attestations of the same records, in any order, have the same
/// digest. A record whose stored hash is not the hash of its content
/// contributes both, so an edit is never hidden by a kept hash.
pub fn coverage_digest(records: &[AuditRecord]) -> String {
    let mut hashes: Vec<String> = records.iter().map(coverage_token).collect();
    hashes.sort();
    let mut buf = Vec::new();
    buf.extend_from_slice(&(hashes.len() as u64).to_le_bytes());
    for h in &hashes {
        buf.extend_from_slice(&(h.len() as u64).to_le_bytes());
        buf.extend_from_slice(h.as_bytes());
    }
    to_hex(&sha256(&buf))
}

/// The first broken link of a chain that should start without a predecessor.
pub(super) fn check_links<'a>(
    attestations: impl IntoIterator<Item = &'a ComplianceAttestation>,
) -> AuditResult<()> {
    let mut previous: Option<&str> = None;
    for a in attestations {
        if a.previous_hash.as_deref() != previous {
            return Err(AuditError::TamperDetected(format!(
                "attestation {} does not follow the one before it",
                a.id
            )));
        }
        previous = Some(&a.attestation_hash);
    }
    Ok(())
}

/// Verifies a chain of attestations from its first one: every attestation is
/// signed with one of the `trusted` keys (several, when the engine's key was
/// replaced), matches its hash and names its predecessor.
///
/// Attestations missing at the end are not noticed: compare the last hash
/// with [`AttestationEngine::last_hash`].
///
/// # Errors
///
/// The errors of [`ComplianceAttestation::verify_with_key`];
/// [`AuditError::TamperDetected`] for a broken link.
pub fn verify_attestation_chain_with_keys(
    attestations: &[ComplianceAttestation],
    trusted: &[MerklePublicKey],
) -> AuditResult<()> {
    for a in attestations {
        a.verify_with_keys(trusted)?;
    }
    check_links(attestations)
}

/// `Ok(false)` when a hash, a link or a signature of the chain is wrong.
/// Without a trusted key nothing better can be said, so this is never
/// `Ok(true)` (except for an empty chain).
///
/// # Errors
///
/// [`AuditError::not_configured`] when nothing contradicts the chain but its
/// origin is unknown.
#[deprecated(
    since = "0.1.7",
    note = "cannot know the signer; use verify_attestation_chain_with_keys"
)]
pub fn verify_attestation_chain(attestations: &[ComplianceAttestation]) -> AuditResult<bool> {
    if attestations.is_empty() {
        return Ok(true);
    }
    if check_links(attestations).is_err() {
        return Ok(false);
    }
    let mut unknown = None;
    for a in attestations {
        #[allow(deprecated)]
        match a.verify_signature() {
            Ok(false) => return Ok(false),
            Ok(true) => {}
            Err(e) => unknown = Some(e),
        }
    }
    unknown.map_or(Ok(true), Err)
}

/// Produces a continuous chain of compliance attestations.
///
/// The engine owns an optional [`QuantumKeyStore`] signing key; when present,
/// every attestation is signed (consuming one one-time Merkle leaf — size the
/// key's height to the number of attestations expected before rotation).
pub struct AttestationEngine {
    monitor: ComplianceMonitor,
    algorithm: PqHashAlgorithm,
    last_hash: Option<String>,
    key_store: Option<QuantumKeyStore>,
    signing_key: Option<Uuid>,
}

impl AttestationEngine {
    /// Creates an unsigned engine using the supplied monitor and SHA-256.
    pub fn new(monitor: ComplianceMonitor) -> Self {
        Self {
            monitor,
            algorithm: PqHashAlgorithm::Sha256,
            last_hash: None,
            key_store: None,
            signing_key: None,
        }
    }

    /// Creates an engine with the default monitor invariant set.
    pub fn with_defaults() -> Self {
        Self::new(ComplianceMonitor::with_defaults())
    }

    /// Enables signing with a freshly generated key of this crate's own
    /// hash-based scheme ([`crate::quantum::signatures`], not standardised) of
    /// the given Merkle `height` (`2^height` attestations before exhaustion).
    /// The key lives in this engine only and is gone with it. For keys that
    /// last, and signatures that other software can verify, use
    /// [`Self::attest_records_signed`].
    pub fn with_signing(mut self, height: u32) -> AuditResult<Self> {
        let mut store = QuantumKeyStore::new();
        let key = store.generate(self.algorithm, height)?;
        self.key_store = Some(store);
        self.signing_key = Some(key);
        Ok(self)
    }

    /// The fingerprint of the last attestation produced, if any.
    pub fn last_hash(&self) -> Option<&str> {
        self.last_hash.as_deref()
    }

    /// The key that verifies this engine's attestations
    /// ([`ComplianceAttestation::verify_with_key`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::not_configured`] for an engine that does not sign.
    pub fn public_key(&self) -> AuditResult<MerklePublicKey> {
        match (&self.key_store, self.signing_key) {
            (Some(store), Some(key)) => store.public_key(key),
            _ => Err(AuditError::not_configured("attestation signing key")),
        }
    }

    /// `true` when this engine signs its attestations.
    pub fn is_signing(&self) -> bool {
        self.signing_key.is_some()
    }

    /// Produces an attestation over `records` for the trailing `window`
    /// (relative to the latest record). Records outside the window are excluded.
    pub fn attest_window(
        &mut self,
        records: &[AuditRecord],
        window: Duration,
    ) -> AuditResult<ComplianceAttestation> {
        let now = Utc::now();
        if records.is_empty() {
            return self.attest_records(&[], now, now);
        }
        let latest = records.iter().map(|r| r.timestamp).max().unwrap_or(now);
        let start = latest - window;
        let scoped: Vec<AuditRecord> = records
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= latest)
            .cloned()
            .collect();
        self.attest_records(&scoped, start, latest)
    }

    /// Produces an attestation over an explicit set of records and an explicit
    /// window `[start, end]`.
    pub fn attest_records(
        &mut self,
        records: &[AuditRecord],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<ComplianceAttestation> {
        let mut attestation = self.unsigned_attestation(records, start, end)?;

        // Sign the fingerprint if a key is configured.
        if let (Some(store), Some(key)) = (self.key_store.as_mut(), self.signing_key) {
            let public_key = store.public_key(key)?;
            let signature = store.sign_next(key, attestation.attestation_hash.as_bytes())?;
            attestation.signature = Some(AttestationSignature {
                public_key,
                signature,
            });
        }

        self.last_hash = Some(attestation.attestation_hash.clone());
        Ok(attestation)
    }

    /// As [`Self::attest_records`], signed by `signer`: a post-quantum key of
    /// `legalis_crypto::sign`. The attestation takes its place in this
    /// engine's chain once it is signed.
    ///
    /// ```
    /// use chrono::Utc;
    /// use legalis_audit::autonomous::AttestationEngine;
    /// use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};
    ///
    /// let key = SigningKey::generate(SignatureAlgorithm::SlhDsaSha2_128f)?;
    /// let now = Utc::now();
    /// let mut engine = AttestationEngine::with_defaults();
    /// let signed = engine.attest_records_signed(&[], now, now, &key)?;
    /// signed.verify_with(key.public_key())?;
    /// # Ok::<(), Box<dyn std::error::Error>>(())
    /// ```
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a signer whose algorithm is not
    /// post-quantum; the signer's errors.
    pub fn attest_records_signed(
        &mut self,
        records: &[AuditRecord],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        signer: &dyn Signer,
    ) -> AuditResult<SignedAttestation> {
        let attestation = self.unsigned_attestation(records, start, end)?;
        let signed = SignedAttestation::sign(attestation, signer)?;
        self.last_hash = Some(signed.attestation().attestation_hash.clone());
        Ok(signed)
    }

    fn unsigned_attestation(
        &self,
        records: &[AuditRecord],
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<ComplianceAttestation> {
        let now = Utc::now();
        let report = self.monitor.evaluate(records);
        let checks = Self::build_checks(records, &report);
        let verdict = AttestationVerdict::from_checks(&checks);

        let mut attestation = ComplianceAttestation {
            id: Uuid::new_v4(),
            window_start: start,
            window_end: end,
            records_covered: records.len(),
            coverage_digest: coverage_digest(records),
            checks,
            verdict,
            algorithm: self.algorithm,
            generated_at: now,
            previous_hash: self.last_hash.clone(),
            attestation_hash: String::new(),
            signature: None,
        };
        attestation.attestation_hash = attestation.try_compute_hash()?;
        Ok(attestation)
    }

    /// Turns a monitor report into a set of attestation checks: one per
    /// invariant (pass when not in the findings; fail when present), plus a
    /// chain-integrity and a coverage check.
    fn build_checks(records: &[AuditRecord], report: &MonitorReport) -> Vec<AttestationCheck> {
        let mut checks = Vec::new();

        // One check per configured invariant outcome captured in the report:
        // a violated invariant becomes a Fail; everything else is Pass.
        // We reconstruct the invariant universe from the report's findings plus
        // the metrics it computed (findings carry the invariant id).
        for finding in &report.findings {
            let outcome = if finding.severity >= MonitorSeverity::Critical {
                CheckOutcome::Fail
            } else {
                // Warnings still count as a failed *attestation* check for that
                // invariant, but we annotate severity.
                CheckOutcome::Fail
            };
            checks.push(
                AttestationCheck::new(
                    finding.invariant_id.clone(),
                    finding.invariant_name.clone(),
                    outcome,
                )
                .with_detail(finding.message.clone()),
            );
        }

        // Chain-integrity check (independent of invariants).
        let integrity_outcome = if records.is_empty() {
            CheckOutcome::Inconclusive
        } else if report.metrics.chain_integrity {
            CheckOutcome::Pass
        } else {
            CheckOutcome::Fail
        };
        checks.push(
            AttestationCheck::new(
                "attest-chain-integrity",
                "Audit hash chain verified end-to-end",
                integrity_outcome,
            )
            .with_detail(format!(
                "{} broken record hash(es)",
                report.metrics.broken_record_hashes
            )),
        );

        // If there were no findings and there are records, add an explicit
        // "no invariant violations" pass so a clean window is positively
        // attested rather than vacuously compliant.
        if report.findings.is_empty() {
            let outcome = if records.is_empty() {
                CheckOutcome::Inconclusive
            } else {
                CheckOutcome::Pass
            };
            checks.push(AttestationCheck::new(
                "attest-no-violations",
                "No monitored invariant violations in window",
                outcome,
            ));
        }

        checks
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::autonomous::monitor::{Comparator, Invariant, MonitoredMetric};
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap as StdHashMap;

    fn det(ts: DateTime<Utc>) -> AuditRecord {
        let mut r = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "engine".to_string(),
            },
            "s".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: StdHashMap::new(),
            },
            None,
        );
        r.timestamp = ts;
        r.relink(None);
        r
    }

    fn voided(ts: DateTime<Utc>) -> AuditRecord {
        let mut r = det(ts);
        r.result = DecisionResult::Void {
            reason: "logic error".to_string(),
        };
        r.relink(None);
        r
    }

    fn chain(records: &mut [AuditRecord]) {
        let mut prev: Option<String> = None;
        for r in records.iter_mut() {
            r.relink(prev.clone());
            prev = Some(r.record_hash.clone());
        }
    }

    #[test]
    fn test_clean_window_is_compliant() {
        let now = Utc::now();
        let mut records = vec![det(now), det(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults();
        let att = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("attest");
        assert_eq!(att.verdict, AttestationVerdict::Compliant);
        assert!(att.verify_hash());
        assert!(att.verify_coverage(&records));
    }

    #[test]
    fn test_voided_window_is_non_compliant() {
        let now = Utc::now();
        let mut records = vec![voided(now), voided(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults();
        let att = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("attest");
        assert_eq!(att.verdict, AttestationVerdict::NonCompliant);
        assert!(att.checks.iter().any(|c| c.outcome == CheckOutcome::Fail));
    }

    #[test]
    fn test_signed_attestation_verifies() {
        let now = Utc::now();
        let mut records = vec![det(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults()
            .with_signing(4)
            .expect("signing");
        assert!(engine.is_signing());
        let att = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("attest");
        assert!(att.signature.is_some());
        let key = engine.public_key().expect("key");
        att.verify_with_key(&key).expect("verify");
    }

    #[test]
    fn test_tampered_signed_attestation_fails() {
        let now = Utc::now();
        let mut records = vec![det(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults()
            .with_signing(4)
            .expect("signing");
        let mut att = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("attest");
        // Tamper with the verdict after signing.
        att.verdict = AttestationVerdict::Compliant;
        att.records_covered = 999;
        assert!(!att.verify_hash());
        let key = engine.public_key().expect("key");
        assert!(matches!(
            att.verify_with_key(&key),
            Err(AuditError::TamperDetected(_))
        ));
    }

    #[test]
    fn test_attestation_chain_links_and_verifies() {
        let now = Utc::now();
        let mut records = vec![det(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults()
            .with_signing(4)
            .expect("signing");
        let a1 = engine
            .attest_records(&records, now - Duration::hours(2), now - Duration::hours(1))
            .expect("a1");
        let a2 = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("a2");
        assert_eq!(
            a2.previous_hash.as_deref(),
            Some(a1.attestation_hash.as_str())
        );
        let key = engine.public_key().expect("key");
        let keys = std::slice::from_ref(&key);
        let chain = [a1, a2];
        verify_attestation_chain_with_keys(&chain, keys).expect("chain");
        // Reordered, without the first one, unsigned, another key.
        let reversed = [chain[1].clone(), chain[0].clone()];
        assert!(verify_attestation_chain_with_keys(&reversed, keys).is_err());
        assert!(verify_attestation_chain_with_keys(&chain[1..], keys).is_err());
        let mut unsigned = chain.clone();
        unsigned[1].signature = None;
        assert!(verify_attestation_chain_with_keys(&unsigned, keys).is_err());
        assert!(verify_attestation_chain_with_keys(&chain, &[]).is_err());
    }

    #[test]
    fn test_broken_chain_fails() {
        let now = Utc::now();
        let mut records = vec![det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults();
        let a1 = engine
            .attest_records(&records, now - Duration::hours(2), now - Duration::hours(1))
            .expect("a1");
        let mut a2 = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("a2");
        // Break linkage.
        a2.previous_hash = Some("nope".to_string());
        assert!(check_links(&[a1.clone(), a2.clone()]).is_err());
        #[allow(deprecated)]
        let answer = verify_attestation_chain(&[a1, a2]);
        assert!(!answer.expect("chain"));
    }

    #[test]
    fn test_coverage_digest_order_independent() {
        let now = Utc::now();
        let mut records = vec![det(now), det(now), det(now)];
        chain(&mut records);
        let d1 = coverage_digest(&records);
        records.reverse();
        let d2 = coverage_digest(&records);
        assert_eq!(d1, d2);
    }

    #[test]
    fn test_coverage_detects_different_records() {
        let now = Utc::now();
        let mut a = vec![det(now), det(now)];
        chain(&mut a);
        let mut b = vec![det(now), det(now), det(now)];
        chain(&mut b);
        let mut engine = AttestationEngine::with_defaults();
        let att = engine
            .attest_records(&a, now - Duration::hours(1), now)
            .expect("attest");
        assert!(att.verify_coverage(&a));
        assert!(!att.verify_coverage(&b));
    }

    #[test]
    fn test_attest_window_scopes() {
        let now = Utc::now();
        let mut records = vec![voided(now - Duration::days(10)), det(now), det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::with_defaults();
        // Last day: only clean records.
        let att = engine
            .attest_window(&records, Duration::days(1))
            .expect("attest");
        assert_eq!(att.records_covered, 2);
        assert_eq!(att.verdict, AttestationVerdict::Compliant);
    }

    #[test]
    fn test_empty_window_inconclusive() {
        let mut engine = AttestationEngine::with_defaults();
        let att = engine
            .attest_records(&[], Utc::now(), Utc::now())
            .expect("attest");
        // No data -> partially attested (inconclusive checks, no failures).
        assert_eq!(att.verdict, AttestationVerdict::PartiallyAttested);
    }

    #[test]
    fn test_unsigned_attestation_has_a_valid_hash_only() {
        let now = Utc::now();
        let mut records = vec![det(now)];
        chain(&mut records);
        let mut engine = AttestationEngine::new(ComplianceMonitor::new().add_invariant(
            Invariant::new(MonitoredMetric::OverrideRate, Comparator::GreaterThan, 0.9),
        ));
        let att = engine
            .attest_records(&records, now - Duration::hours(1), now)
            .expect("attest");
        assert!(att.signature.is_none());
        assert!(att.verify_hash());
        assert!(engine.public_key().is_err());
        let key = AttestationEngine::with_defaults()
            .with_signing(1)
            .and_then(|e| e.public_key())
            .expect("key");
        assert!(matches!(
            att.verify_with_key(&key),
            Err(AuditError::InvalidRecord(_))
        ));
    }
}
