//! Digest, signatures and checks of a forensic package.
//!
//! * Content digest ([`CourtAdmissiblePackage::content_digest`]): the
//!   legalis-crypto canonical digest (RFC 8785 JSON in a domain-separated
//!   SHA-256 transcript, domain [`FORENSIC_PACKAGE_DOMAIN`]) of the format
//!   name [`FORENSIC_PACKAGE_FORMAT`], the metadata, the records, the
//!   chain of custody, the Merkle root, `chain_verified` and
//!   `exported_at`. Time-stamps, witness signatures and the package
//!   signature are not part of it.
//! * Time-stamps: the RFC 3161 imprint of [`forensic_timestamp_data`] of the
//!   content digest.
//! * Package signature: `lgfp1.` + a signature under
//!   [`FORENSIC_SIGNATURE_CONTEXT`] over the 32-byte content digest.
//! * Witness signature: `lgfw1.` + a signature under
//!   [`FORENSIC_WITNESS_CONTEXT`] over the canonical JSON of
//!   `{package_digest (hex), witness_id, witness_name, signed_at}`.

use super::{CourtAdmissiblePackage, TimestampToken, WitnessSignature};
use crate::contexts::{
    FORENSIC_PACKAGE_DOMAIN, FORENSIC_RECORDS_DOMAIN, FORENSIC_SIGNATURE_CONTEXT,
    FORENSIC_TIMESTAMP_DOMAIN, FORENSIC_WITNESS_CONTEXT,
};
use crate::integrity::record_set::{pairs_root, root_text};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::Clock;
use legalis_crypto::canonical::{canonical_digest, to_canonical_bytes};
use legalis_crypto::sign::{PublicKeyId, Signature, Signer, TrustStore};
use serde::Serialize;
use std::str::FromStr;
use std::time::SystemTime;
use uuid::Uuid;

/// Name of the package format covered by the content digest.
pub const FORENSIC_PACKAGE_FORMAT: &str = "legalis-audit-forensic-package/1";

/// Prefix of a package signature.
pub const PACKAGE_SIGNATURE_PREFIX: &str = "lgfp1.";

/// Prefix of a witness signature.
pub const WITNESS_SIGNATURE_PREFIX: &str = "lgfw1.";

/// Prefix of a stored RFC 3161 token (followed by base64 DER).
pub const TIMESTAMP_TOKEN_PREFIX: &str = "rfc3161.";

/// The forensic Merkle root of `records` (`sha256:<hex>`): RFC 6962 over
/// `SHA-256(0x00 || FORENSIC_RECORDS_DOMAIN || 0x00 || id || record_hash)`
/// leaves, with the STORED record hashes (a tampered record still gets a
/// root; `chain_verified` reports the tampering).
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] for an empty set or one too large.
pub fn forensic_records_root(records: &[AuditRecord]) -> AuditResult<String> {
    let pairs: Vec<(Uuid, &str)> = records
        .iter()
        .map(|r| (r.id, r.record_hash.as_str()))
        .collect();
    Ok(root_text(&pairs_root(FORENSIC_RECORDS_DOMAIN, &pairs)?))
}

/// The data whose RFC 3161 imprint is time-stamped for a package:
/// `FORENSIC_TIMESTAMP_DOMAIN || 0x00 || content digest`.
#[must_use]
pub fn forensic_timestamp_data(content_digest: &[u8; 32]) -> Vec<u8> {
    let mut data = Vec::with_capacity(FORENSIC_TIMESTAMP_DOMAIN.len() + 33);
    data.extend_from_slice(FORENSIC_TIMESTAMP_DOMAIN.as_bytes());
    data.push(0);
    data.extend_from_slice(content_digest);
    data
}

/// Whether every record's hash recomputes and every link holds, the first
/// record linking to `start` (`None`: it starts a chain).
pub(super) fn chain_verifies(records: &[AuditRecord], start: Option<&str>) -> bool {
    let mut previous = start;
    for record in records {
        if crate::chain::verify_record(record).is_err()
            || record.previous_hash.as_deref() != previous
        {
            return false;
        }
        previous = Some(&record.record_hash);
    }
    true
}

/// A source of RFC 3161 time-stamps for package content digests.
pub trait PackageTimestamper {
    /// Obtains a verified time-stamp token over
    /// [`forensic_timestamp_data`] of `content_digest`.
    ///
    /// # Errors
    ///
    /// The source's errors; a token is never returned unverified.
    fn timestamp_package(&self, content_digest: &[u8; 32]) -> AuditResult<TimestampToken>;
}

struct Witness<'a> {
    id: String,
    name: String,
    signer: &'a dyn Signer,
}

/// What [`super::ForensicExporter::export_with`] adds to a package.
#[derive(Default)]
pub struct ForensicExportOptions<'a> {
    signer: Option<&'a dyn Signer>,
    witnesses: Vec<Witness<'a>>,
    timestamper: Option<&'a dyn PackageTimestamper>,
}

impl std::fmt::Debug for ForensicExportOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForensicExportOptions")
            .field("signer", &self.signer.map(|s| s.key_id()))
            .field(
                "witnesses",
                &self.witnesses.iter().map(|w| &w.id).collect::<Vec<_>>(),
            )
            .field("timestamper", &self.timestamper.is_some())
            .finish()
    }
}

#[derive(Serialize)]
struct WitnessView<'a> {
    package_digest: String,
    witness_id: &'a str,
    witness_name: &'a str,
    signed_at: &'a DateTime<Utc>,
}

fn witness_message(
    digest: &[u8; 32],
    id: &str,
    name: &str,
    signed_at: &DateTime<Utc>,
) -> AuditResult<Vec<u8>> {
    to_canonical_bytes(&WitnessView {
        package_digest: legalis_crypto::encoding::hex_encode(digest),
        witness_id: id,
        witness_name: name,
        signed_at,
    })
    .map_err(|e| AuditError::InvalidRecord(format!("witness statement: {e}")))
}

impl<'a> ForensicExportOptions<'a> {
    /// Nothing added: an unsigned package.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signs the package with `signer`.
    #[must_use]
    pub fn sign_with(mut self, signer: &'a dyn Signer) -> Self {
        self.signer = Some(signer);
        self
    }

    /// Adds a witness signature by `signer` under the given id and name.
    #[must_use]
    pub fn witness(
        mut self,
        id: impl Into<String>,
        name: impl Into<String>,
        signer: &'a dyn Signer,
    ) -> Self {
        self.witnesses.push(Witness {
            id: id.into(),
            name: name.into(),
            signer,
        });
        self
    }

    /// Time-stamps the package content with `timestamper`.
    #[must_use]
    pub fn timestamp_with(mut self, timestamper: &'a dyn PackageTimestamper) -> Self {
        self.timestamper = Some(timestamper);
        self
    }

    pub(super) fn apply(
        &self,
        package: &mut CourtAdmissiblePackage,
        clock: &dyn Clock,
    ) -> AuditResult<()> {
        let digest = package.content_digest()?;
        if let Some(timestamper) = self.timestamper {
            let token = timestamper.timestamp_package(&digest)?;
            package.integrity.timestamps.push(token);
        }
        if let Some(signer) = self.signer {
            let signature = signer.sign(FORENSIC_SIGNATURE_CONTEXT, &digest)?;
            package.signature = Some(format!("{PACKAGE_SIGNATURE_PREFIX}{signature}"));
        }
        for witness in &self.witnesses {
            let signed_at = clock.now();
            let message = witness_message(&digest, &witness.id, &witness.name, &signed_at)?;
            let signature = witness.signer.sign(FORENSIC_WITNESS_CONTEXT, &message)?;
            package.integrity.witness_signatures.push(WitnessSignature {
                witness_id: witness.id.clone(),
                witness_name: witness.name.clone(),
                signature: format!("{WITNESS_SIGNATURE_PREFIX}{signature}"),
                signed_at,
            });
        }
        Ok(())
    }
}

#[derive(Serialize)]
struct ContentView<'a> {
    format: &'static str,
    metadata: &'a super::EvidenceMetadata,
    records: &'a [AuditRecord],
    chain_of_custody: &'a [super::CustodyEvent],
    merkle_root: &'a str,
    chain_verified: bool,
    exported_at: &'a DateTime<Utc>,
}

fn parse_signature(text: &str, prefix: &str, what: &str) -> AuditResult<Signature> {
    let body = text.strip_prefix(prefix).ok_or_else(|| {
        AuditError::InvalidRecord(format!("{what}: not a legalis-audit signature"))
    })?;
    Signature::from_str(body)
        .map_err(|_| AuditError::InvalidRecord(format!("{what}: not a signature")))
}

impl CourtAdmissiblePackage {
    /// The 32-byte content digest (see the module documentation of
    /// [`crate::forensic`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package cannot be canonically
    /// encoded.
    pub fn content_digest(&self) -> AuditResult<[u8; 32]> {
        let view = ContentView {
            format: FORENSIC_PACKAGE_FORMAT,
            metadata: &self.metadata,
            records: &self.records,
            chain_of_custody: &self.chain_of_custody,
            merkle_root: &self.integrity.merkle_root,
            chain_verified: self.integrity.chain_verified,
            exported_at: &self.exported_at,
        };
        canonical_digest(FORENSIC_PACKAGE_DOMAIN, &view)
            .map(|d| d.into_bytes())
            .map_err(|e| AuditError::InvalidRecord(format!("forensic package digest: {e}")))
    }

    /// Recomputes what the package claims about its records: the metadata
    /// matches them, the Merkle root is theirs, and `chain_verified = true`
    /// only if every record hash and the links between the records verify
    /// (the first record's link to its predecessor outside the package
    /// cannot be checked from the package).
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for a root or a `chain_verified`
    /// claim that does not hold; [`AuditError::ExportError`] for metadata
    /// that does not match the records.
    pub fn verify_integrity(&self) -> AuditResult<()> {
        self.metadata.check_against(&self.records)?;
        if forensic_records_root(&self.records)? != self.integrity.merkle_root {
            return Err(AuditError::TamperDetected(
                "forensic package: the records do not match the Merkle root".into(),
            ));
        }
        let start = self
            .records
            .first()
            .and_then(|r| r.previous_hash.as_deref());
        if self.integrity.chain_verified && !chain_verifies(&self.records, start) {
            return Err(AuditError::TamperDetected(
                "forensic package: claims a verified chain, but a record hash or link does not verify"
                    .into(),
            ));
        }
        Ok(())
    }

    /// Verifies the exporter's signature against the keys in `trust` at
    /// `at` (after [`CourtAdmissiblePackage::verify_integrity`]) and returns
    /// the signing key's id.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an unsigned package or a malformed
    /// signature; [`AuditError::TamperDetected`] when it does not verify;
    /// the trust store's errors; the errors of `verify_integrity`.
    pub fn verify_signature(&self, trust: &TrustStore, at: SystemTime) -> AuditResult<PublicKeyId> {
        self.verify_integrity()?;
        let text = self.signature.as_deref().ok_or_else(|| {
            AuditError::InvalidRecord("forensic package: the package is not signed".into())
        })?;
        let signature = parse_signature(text, PACKAGE_SIGNATURE_PREFIX, "package signature")?;
        let digest = self.content_digest()?;
        Ok(trust.verify_at(at, FORENSIC_SIGNATURE_CONTEXT, &digest, &signature)?)
    }

    /// Verifies every witness signature against the keys in `trust` at
    /// `at` and returns the witnesses' key ids, in order.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the package has no witness
    /// signature or one is malformed; [`AuditError::TamperDetected`] when
    /// one does not verify; the trust store's errors.
    pub fn verify_witnesses(
        &self,
        trust: &TrustStore,
        at: SystemTime,
    ) -> AuditResult<Vec<PublicKeyId>> {
        self.verify_integrity()?;
        if self.integrity.witness_signatures.is_empty() {
            return Err(AuditError::InvalidRecord(
                "forensic package: no witness signatures".into(),
            ));
        }
        let digest = self.content_digest()?;
        self.integrity
            .witness_signatures
            .iter()
            .map(|w| {
                let signature =
                    parse_signature(&w.signature, WITNESS_SIGNATURE_PREFIX, "witness signature")?;
                let message =
                    witness_message(&digest, &w.witness_id, &w.witness_name, &w.signed_at)?;
                Ok(trust.verify_at(at, FORENSIC_WITNESS_CONTEXT, &message, &signature)?)
            })
            .collect()
    }
}
