//! Tamper-evident sealed audit logs.
//!
//! A [`SealedLog`] is a set of audit records, in order, under a
//! `legalis_crypto::sign` signature of the party that sealed it (hybrid
//! Ed25519 + ML-DSA-65 by default):
//!
//! * `merkle_root`: `sha256:<hex>`, the RFC 6962 Merkle tree hash over one
//!   leaf per record (`crate::integrity::record_set`, domain
//!   [`SEALED_LOG_RECORDS_DOMAIN`]: the record id and its `record_hash`).
//!   Every record's own hash is recomputed before it contributes a leaf, so
//!   an edited record, a reordered, added or removed record changes the
//!   root.
//! * `public_key`: the sealing key's `PublicKey` text form (unpadded
//!   base64url). Only the public key is stored: the private key never
//!   leaves the [`SealManager`] / the [`Signer`].
//! * `seal_signature`: `lgsl2.` followed by the `Signature` text, a
//!   signature under [`SEALED_LOG_SIGNATURE_CONTEXT`] over
//!   [`SealedLog::seal_digest`] - the canonical digest (domain
//!   [`SEALED_LOG_DIGEST_DOMAIN`]) of the format name, the seal id, the
//!   sealing time at full precision, the Merkle root, the record count,
//!   every metadata field (authority, purpose, jurisdiction, retention,
//!   custom entries) and the public key.
//!
//! # Who sealed it
//!
//! The embedded public key is part of the data: anyone can seal records of
//! their own with a key of their own, so a log that is consistent with its
//! embedded key says nothing about its origin. Authenticity is established
//! only against a key YOU trust: [`SealedLog::verify_with`] (a
//! `TrustStore`, with validity windows and revocation),
//! [`SealedLog::verify_with_key`] (one pinned key) or
//! [`SealManager::verify_seal`] (the manager's own key).
//! [`SealedLog::verify_integrity`] checks consistency only.
//!
//! `sealed_at` is the sealer's claim of time, covered by the signature; it
//! is not evidence of time (time-stamp the seal digest for that).
//!
//! # 0.1.6 seals
//!
//! 0.1.6 stored `pub_<private key>` as the "public key" (the secret
//! itself), a 64-bit polynomial checksum as the root and a formatted string
//! as the "signature": anyone could re-seal anything. Such logs still
//! deserialize, [`SealedLog::is_legacy_v016`] recognises them, and every
//! verification refuses them with a legacy-hash error
//! ([`AuditError::is_legacy_hash`]). Re-seal their records (after checking
//! them by other means) with a real key.

use crate::contexts::{
    SEALED_LOG_DIGEST_DOMAIN, SEALED_LOG_RECORDS_DOMAIN, SEALED_LOG_SIGNATURE_CONTEXT,
};
use crate::integrity::record_set::{records_root, root_text};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::sign::{
    PublicKey, PublicKeyId, Signature, SignatureAlgorithm, Signer, SigningKey, TrustStore,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::SystemTime;

/// Name of the sealed-log format written by this release (covered by the
/// seal signature).
pub const SEALED_LOG_FORMAT: &str = "legalis-audit-sealed-log/2";

/// Prefix of a current-format `seal_signature`.
pub const SEAL_SIGNATURE_PREFIX: &str = "lgsl2.";

/// Most records in one sealed log.
pub const MAX_SEALED_RECORDS: usize = crate::integrity::record_set::MAX_RECORD_SET;

/// A sealed audit log that is cryptographically protected against tampering.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedLog {
    /// Unique identifier for this sealed log
    pub seal_id: String,
    /// Timestamp when the log was sealed (the sealer's claim, signed)
    pub sealed_at: DateTime<Utc>,
    /// The sealed records
    pub records: Vec<AuditRecord>,
    /// RFC 6962 Merkle root of the records (`sha256:<hex>`)
    pub merkle_root: String,
    /// Seal signature (`lgsl2.<legalis-crypto signature>`)
    pub seal_signature: String,
    /// The sealing key's public key (legalis-crypto text form). It is not a
    /// trust anchor: see the module documentation.
    pub public_key: String,
    /// Metadata about the sealing process (signed)
    pub metadata: SealMetadata,
}

/// Metadata about a sealed log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealMetadata {
    /// Authority that sealed the log
    pub sealing_authority: String,
    /// Purpose of the seal
    pub purpose: String,
    /// Legal jurisdiction
    pub jurisdiction: Option<String>,
    /// Retention period in days
    pub retention_days: Option<u32>,
    /// Additional custom metadata
    pub custom: HashMap<String, String>,
}

impl SealMetadata {
    /// Creates new seal metadata.
    pub fn new(sealing_authority: String, purpose: String) -> Self {
        Self {
            sealing_authority,
            purpose,
            jurisdiction: None,
            retention_days: None,
            custom: HashMap::new(),
        }
    }

    /// Sets the jurisdiction.
    pub fn with_jurisdiction(mut self, jurisdiction: String) -> Self {
        self.jurisdiction = Some(jurisdiction);
        self
    }

    /// Sets the retention period.
    pub fn with_retention(mut self, retention_days: u32) -> Self {
        self.retention_days = Some(retention_days);
        self
    }

    /// Adds custom metadata.
    pub fn add_custom(mut self, key: String, value: String) -> Self {
        self.custom.insert(key, value);
        self
    }
}

/// What the seal signature signs.
#[derive(Serialize)]
struct SealView<'a> {
    format: &'static str,
    seal_id: &'a str,
    sealed_at: &'a DateTime<Utc>,
    merkle_root: &'a str,
    record_count: usize,
    metadata: &'a SealMetadata,
    public_key: &'a str,
}

fn tamper(seal_id: &str, what: &str) -> AuditError {
    AuditError::TamperDetected(format!("sealed log {seal_id}: {what}"))
}

/// Parses a private key given as text: unpadded base64url of
/// `SigningKey::export_secret`.
fn parse_private_key(text: &str) -> AuditResult<SigningKey> {
    let bytes = legalis_crypto::encoding::base64url_decode(text.trim()).map_err(|_| {
        AuditError::InvalidRecord(
            "sealing key: the text is not base64url of a legalis-crypto signing key".into(),
        )
    })?;
    SigningKey::from_secret_bytes(&bytes).map_err(|_| {
        AuditError::InvalidRecord(
            "sealing key: the bytes are not a legalis-crypto signing key (export_secret)".into(),
        )
    })
}

impl SealedLog {
    /// Seals `records` with the private key given as text: unpadded
    /// base64url of `legalis_crypto::sign::SigningKey::export_secret`
    /// (0.1.6 accepted any text and used it as the "key"). Uses the wall
    /// clock for `sealed_at`; see [`SealedLog::seal_with`].
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a text that is not a signing key,
    /// and the errors of [`SealedLog::seal_with`].
    pub fn seal(
        records: Vec<AuditRecord>,
        metadata: SealMetadata,
        private_key: &str,
    ) -> AuditResult<Self> {
        let key = parse_private_key(private_key)?;
        Self::seal_with(records, metadata, &key, &SystemClock)
    }

    /// Seals `records` with `signer`, at the time `clock` gives.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty set or one of more than
    /// [`MAX_SEALED_RECORDS`] records; the error of
    /// [`AuditRecord::try_verify`] for a record whose hash does not match
    /// its content (0.1.6 legacy hashes included: a record that cannot be
    /// shown intact is not sealed); the signer's errors.
    pub fn seal_with(
        records: Vec<AuditRecord>,
        metadata: SealMetadata,
        signer: &dyn Signer,
        clock: &dyn Clock,
    ) -> AuditResult<Self> {
        if records.is_empty() {
            return Err(AuditError::InvalidRecord(
                "Cannot seal empty record set".to_string(),
            ));
        }
        let merkle_root = root_text(&records_root(SEALED_LOG_RECORDS_DOMAIN, &records)?);
        let public_key = signer.public_key()?.to_string();
        let mut sealed = Self {
            seal_id: uuid::Uuid::new_v4().to_string(),
            sealed_at: clock.now(),
            records,
            merkle_root,
            seal_signature: String::new(),
            public_key,
            metadata,
        };
        let digest = sealed.seal_digest()?;
        let signature = signer.sign(SEALED_LOG_SIGNATURE_CONTEXT, &digest)?;
        sealed.seal_signature = format!("{SEAL_SIGNATURE_PREFIX}{signature}");
        Ok(sealed)
    }

    /// The 32-byte digest the seal signature signs (see the module
    /// documentation).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the seal cannot be canonically
    /// encoded.
    pub fn seal_digest(&self) -> AuditResult<[u8; 32]> {
        let view = SealView {
            format: SEALED_LOG_FORMAT,
            seal_id: &self.seal_id,
            sealed_at: &self.sealed_at,
            merkle_root: &self.merkle_root,
            record_count: self.records.len(),
            metadata: &self.metadata,
            public_key: &self.public_key,
        };
        canonical_digest(SEALED_LOG_DIGEST_DOMAIN, &view)
            .map(|d| d.into_bytes())
            .map_err(|e| AuditError::InvalidRecord(format!("sealed log digest: {e}")))
    }

    /// Whether this log was sealed by 0.1.6 (a `seal_sig_` signature or a
    /// `pub_` "public key", which was the private key itself).
    #[must_use]
    pub fn is_legacy_v016(&self) -> bool {
        self.seal_signature.starts_with("seal_sig_") || self.public_key.starts_with("pub_")
    }

    fn signature(&self) -> AuditResult<Signature> {
        if self.is_legacy_v016() {
            return Err(AuditError::legacy_hash(format!(
                "sealed log {} was sealed by 0.1.6 with a formatted string, not a signature; \
                 it cannot be authenticated (re-seal its records with a real key)",
                self.seal_id
            )));
        }
        let text = self
            .seal_signature
            .strip_prefix(SEAL_SIGNATURE_PREFIX)
            .ok_or_else(|| {
                AuditError::InvalidRecord(format!(
                    "sealed log {}: the seal signature has an unknown format",
                    self.seal_id
                ))
            })?;
        Signature::from_str(text).map_err(|_| {
            AuditError::InvalidRecord(format!(
                "sealed log {}: the seal signature is not a signature",
                self.seal_id
            ))
        })
    }

    fn embedded_key(&self) -> AuditResult<PublicKey> {
        PublicKey::from_str(&self.public_key).map_err(|_| {
            AuditError::InvalidRecord(format!(
                "sealed log {}: the public key is not a legalis-crypto public key",
                self.seal_id
            ))
        })
    }

    /// Checks the records and the root: every record's own hash, the Merkle
    /// root over them, and the record count bound.
    fn check_records(&self) -> AuditResult<()> {
        if !self.merkle_root.starts_with("sha256:") && self.is_legacy_v016() {
            return Err(AuditError::legacy_hash(format!(
                "sealed log {} carries a 0.1.6 polynomial root",
                self.seal_id
            )));
        }
        let root = root_text(&records_root(SEALED_LOG_RECORDS_DOMAIN, &self.records)?);
        if root != self.merkle_root {
            return Err(tamper(
                &self.seal_id,
                "the records do not match the Merkle root",
            ));
        }
        Ok(())
    }

    /// Checks that the log is internally consistent: every record's hash,
    /// the Merkle root, and the seal signature under the EMBEDDED public
    /// key.
    ///
    /// This does not show who sealed the log - anyone can seal records with
    /// a key of their own. Use [`SealedLog::verify_with`] or
    /// [`SealedLog::verify_with_key`] for that.
    ///
    /// # Errors
    ///
    /// A legacy-hash error for a 0.1.6 seal; [`AuditError::TamperDetected`]
    /// when a record, the root or the signature does not verify;
    /// [`AuditError::InvalidRecord`] for malformed fields.
    pub fn verify_integrity(&self) -> AuditResult<()> {
        let signature = self.signature()?;
        self.check_records()?;
        let key = self.embedded_key()?;
        key.verify(
            SEALED_LOG_SIGNATURE_CONTEXT,
            &self.seal_digest()?,
            &signature,
        )?;
        Ok(())
    }

    /// Verifies the log against one key you trust: the embedded public key
    /// must be `key`, the signature must verify under it, and every record
    /// and the root must be intact.
    ///
    /// # Errors
    ///
    /// As [`SealedLog::verify_integrity`]; [`AuditError::TamperDetected`]
    /// when the log was sealed with another key.
    pub fn verify_with_key(&self, key: &PublicKey) -> AuditResult<()> {
        let signature = self.signature()?;
        if self.embedded_key()? != *key || signature.key_id() != key.key_id() {
            return Err(tamper(&self.seal_id, "sealed with another key"));
        }
        self.check_records()?;
        key.verify(
            SEALED_LOG_SIGNATURE_CONTEXT,
            &self.seal_digest()?,
            &signature,
        )?;
        Ok(())
    }

    /// Verifies the log against the keys in `trust` at time `at` (key
    /// validity windows and revocation apply) and returns the id of the key
    /// that sealed it. The embedded public key must be that key.
    ///
    /// # Errors
    ///
    /// As [`SealedLog::verify_with_key`]; the trust store's errors (unknown,
    /// revoked or expired key).
    pub fn verify_with(&self, trust: &TrustStore, at: SystemTime) -> AuditResult<PublicKeyId> {
        let signature = self.signature()?;
        self.check_records()?;
        let id = trust.verify_at(
            at,
            SEALED_LOG_SIGNATURE_CONTEXT,
            &self.seal_digest()?,
            &signature,
        )?;
        if self.embedded_key()?.key_id() != id {
            return Err(tamper(
                &self.seal_id,
                "the embedded public key is not the key that signed",
            ));
        }
        Ok(id)
    }

    /// 0.1.6 entry point. A log cannot be authenticated without a key you
    /// trust, so this never answers `Ok(true)`: it returns `Ok(false)` when
    /// the log is inconsistent (a record, the root or the signature under
    /// the embedded key does not verify, or a 0.1.6 seal) and a
    /// not-configured error ([`AuditError::is_not_configured`]) when it is
    /// consistent.
    ///
    /// # Errors
    ///
    /// The not-configured error described above; errors other than a
    /// verification failure.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot tell who sealed the log; use verify_with (a TrustStore), verify_with_key or SealManager::verify_seal"
    )]
    pub fn verify(&self) -> AuditResult<bool> {
        match self.verify_integrity() {
            Ok(()) => Err(AuditError::not_configured(
                "trusted sealing key (use SealedLog::verify_with or verify_with_key)",
            )),
            Err(e) if is_verification_failure(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Whether the retention period has passed at `now`.
    #[must_use]
    pub fn is_expired_at(&self, now: DateTime<Utc>) -> bool {
        self.metadata.retention_days.is_some_and(|days| {
            self.sealed_at
                .checked_add_signed(chrono::Duration::days(i64::from(days)))
                .is_some_and(|expiry| now > expiry)
        })
    }

    /// Checks if the seal has expired based on retention policy (wall
    /// clock; see [`SealedLog::is_expired_at`]).
    pub fn is_expired(&self) -> bool {
        self.is_expired_at(Utc::now())
    }

    /// The age of the seal in whole days at `now`.
    #[must_use]
    pub fn age_days_at(&self, now: DateTime<Utc>) -> i64 {
        (now - self.sealed_at).num_days()
    }

    /// Gets the age of the seal in days (wall clock; see
    /// [`SealedLog::age_days_at`]).
    pub fn age_days(&self) -> i64 {
        self.age_days_at(Utc::now())
    }

    /// Exports the sealed log to JSON.
    pub fn to_json(&self) -> AuditResult<String> {
        serde_json::to_string_pretty(self).map_err(AuditError::SerializationError)
    }

    /// Imports a sealed log from JSON (0.1.6 logs included; they never
    /// verify).
    pub fn from_json(json: &str) -> AuditResult<Self> {
        serde_json::from_str(json).map_err(AuditError::SerializationError)
    }
}

/// Whether `e` says "this does not verify" (as opposed to "cannot check").
fn is_verification_failure(e: &AuditError) -> bool {
    matches!(e, AuditError::TamperDetected(_))
        || e.is_legacy_hash()
        || matches!(e, AuditError::InvalidRecord(_))
}

/// Manager for creating and verifying sealed logs with one signing key.
pub struct SealManager {
    key: Option<SigningKey>,
    key_problem: Option<String>,
    public_key: String,
    sealed_logs: Vec<SealedLog>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SealManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealManager")
            .field("public_key", &self.public_key)
            .field("key_problem", &self.key_problem)
            .field("sealed_logs", &self.sealed_logs.len())
            .finish_non_exhaustive()
    }
}

impl SealManager {
    fn from_key(key: Result<SigningKey, String>) -> Self {
        let (key, key_problem) = match key {
            Ok(key) => (Some(key), None),
            Err(problem) => {
                tracing::warn!("seal manager without a usable key: {problem}");
                (None, Some(problem))
            }
        };
        Self {
            public_key: key
                .as_ref()
                .map(|k| k.public_key().to_string())
                .unwrap_or_default(),
            key,
            key_problem,
            sealed_logs: Vec::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Creates a seal manager with a fresh signing key (the legalis-crypto
    /// default, hybrid Ed25519 + ML-DSA-65, from the system CSPRNG). If no
    /// randomness is available the manager has no key and every seal fails
    /// with a not-configured error; [`SealManager::try_new`] reports it
    /// immediately.
    pub fn new() -> Self {
        Self::from_key(
            SigningKey::generate(SignatureAlgorithm::default()).map_err(|e| e.to_string()),
        )
    }

    /// Like [`SealManager::new`], reporting a key-generation failure.
    ///
    /// # Errors
    ///
    /// The key-generation error (no randomness).
    pub fn try_new() -> AuditResult<Self> {
        let key = SigningKey::generate(SignatureAlgorithm::default())?;
        Ok(Self::with_signing_key(key))
    }

    /// A seal manager signing with `key`.
    #[must_use]
    pub fn with_signing_key(key: SigningKey) -> Self {
        Self::from_key(Ok(key))
    }

    /// Creates a seal manager with an existing private key: unpadded
    /// base64url of `SigningKey::export_secret`. A text that is not such a
    /// key gives a manager without a key, whose seals fail with a
    /// not-configured error; [`SealManager::try_with_private_key`] reports
    /// it immediately.
    pub fn with_private_key(private_key: String) -> Self {
        Self::from_key(parse_private_key(&private_key).map_err(|e| e.to_string()))
    }

    /// Like [`SealManager::with_private_key`], reporting a bad key.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the text is not a signing key.
    pub fn try_with_private_key(private_key: &str) -> AuditResult<Self> {
        Ok(Self::with_signing_key(parse_private_key(private_key)?))
    }

    /// Uses `clock` for sealing times and expiry.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    fn signing_key(&self) -> AuditResult<&SigningKey> {
        self.key.as_ref().ok_or_else(|| {
            AuditError::not_configured(format!(
                "sealing key ({})",
                self.key_problem.as_deref().unwrap_or("no key")
            ))
        })
    }

    /// Seals a set of audit records with the manager's key.
    ///
    /// # Errors
    ///
    /// A not-configured error when the manager has no key; the errors of
    /// [`SealedLog::seal_with`].
    pub fn seal_records(
        &mut self,
        records: Vec<AuditRecord>,
        metadata: SealMetadata,
    ) -> AuditResult<SealedLog> {
        let key = self.signing_key()?;
        let sealed = SealedLog::seal_with(records, metadata, key, self.clock.as_ref())?;
        self.sealed_logs.push(sealed.clone());
        Ok(sealed)
    }

    /// Verifies a sealed log against the manager's own key
    /// ([`SealedLog::verify_with_key`]): `Ok(true)` only for a log this key
    /// sealed whose records are intact; `Ok(false)` for a log sealed with
    /// another key, a tampered or a 0.1.6 log.
    ///
    /// # Errors
    ///
    /// A not-configured error when the manager has no key.
    pub fn verify_seal(&self, sealed_log: &SealedLog) -> AuditResult<bool> {
        let key = self.signing_key()?;
        match sealed_log.verify_with_key(key.public_key()) {
            Ok(()) => Ok(true),
            Err(e) if is_verification_failure(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Gets all sealed logs managed by this manager.
    pub fn get_all_seals(&self) -> &[SealedLog] {
        &self.sealed_logs
    }

    /// Gets the seals whose retention has passed (at the manager's clock).
    pub fn get_expired_seals(&self) -> Vec<&SealedLog> {
        let now = self.clock.now();
        self.sealed_logs
            .iter()
            .filter(|s| s.is_expired_at(now))
            .collect()
    }

    /// The public key for verification (legalis-crypto text form), or an
    /// empty string when the manager has no key.
    pub fn public_key(&self) -> &str {
        &self.public_key
    }

    /// The verifying key, when the manager has one.
    #[must_use]
    pub fn verifying_key(&self) -> Option<&PublicKey> {
        self.key.as_ref().map(SigningKey::public_key)
    }
}

impl Default for SealManager {
    fn default() -> Self {
        Self::new()
    }
}

/// A verification report for a sealed log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealVerificationReport {
    /// The seal ID
    pub seal_id: String,
    /// Whether the seal is valid
    pub is_valid: bool,
    /// Whether the seal has expired
    pub is_expired: bool,
    /// Age of the seal in days
    pub age_days: i64,
    /// Number of records in the seal
    pub record_count: usize,
    /// Verification timestamp
    pub verified_at: DateTime<Utc>,
    /// Error message if verification failed
    pub error: Option<String>,
}

impl SealVerificationReport {
    fn build(sealed_log: &SealedLog, outcome: AuditResult<()>, now: DateTime<Utc>) -> Self {
        Self {
            seal_id: sealed_log.seal_id.clone(),
            is_valid: outcome.is_ok(),
            is_expired: sealed_log.is_expired_at(now),
            age_days: sealed_log.age_days_at(now),
            record_count: sealed_log.records.len(),
            verified_at: now,
            error: outcome.err().map(|e| e.to_string()),
        }
    }

    /// A report on `sealed_log` verified against `trust` at `now`
    /// ([`SealedLog::verify_with`]).
    #[must_use]
    pub fn verify_with(sealed_log: &SealedLog, trust: &TrustStore, now: DateTime<Utc>) -> Self {
        let outcome = sealed_log
            .verify_with(trust, SystemTime::from(now))
            .map(|_| ());
        Self::build(sealed_log, outcome, now)
    }

    /// A report on `sealed_log` verified against one pinned key at `now`
    /// ([`SealedLog::verify_with_key`]).
    #[must_use]
    pub fn verify_with_key(sealed_log: &SealedLog, key: &PublicKey, now: DateTime<Utc>) -> Self {
        Self::build(sealed_log, sealed_log.verify_with_key(key), now)
    }

    /// 0.1.6 entry point. Without a trusted key nothing can be established
    /// about who sealed the log, so the report is never valid: `error`
    /// names the replacement (or the integrity failure).
    #[deprecated(
        since = "0.1.7",
        note = "it has no trusted key; use SealVerificationReport::verify_with or verify_with_key"
    )]
    pub fn verify(sealed_log: &SealedLog) -> Self {
        let outcome = sealed_log.verify_integrity().and_then(|()| {
            Err(AuditError::not_configured(
                "trusted sealing key (use SealVerificationReport::verify_with)",
            ))
        });
        Self::build(sealed_log, outcome, Utc::now())
    }
}

#[cfg(test)]
mod tests;
