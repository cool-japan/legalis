//! Forensic export packages of audit records.
//!
//! [`ForensicExporter`] builds a [`CourtAdmissiblePackage`]: the records, the
//! caller's evidence metadata and chain of custody, and an
//! [`IntegrityProof`]:
//!
//! * `merkle_root`: `sha256:<hex>`, the RFC 6962 Merkle tree hash over one
//!   leaf per record (record id and stored `record_hash`, domain
//!   [`crate::contexts::FORENSIC_RECORDS_DOMAIN`]), in order;
//! * `chain_verified`: whether every record's hash recomputes and every
//!   link holds, from a first record without a predecessor (or the
//!   predecessor hash given with [`ForensicExporter::continuing_after`]).
//!   A package of tampered records is still exported, with
//!   `chain_verified = false`;
//! * `timestamps`: RFC 3161 time-stamp tokens over the package content,
//!   from a [`PackageTimestamper`] (with feature `net`:
//!   [`Rfc3161PackageTimestamper`], checked against trust anchors you
//!   configure);
//! * `witness_signatures`: signatures of witnesses over the package content.
//!
//! The package `signature` is the exporter's `legalis_crypto::sign`
//! signature (hybrid post-quantum by default) over the package content
//! digest ([`CourtAdmissiblePackage::content_digest`]). Signing,
//! time-stamping and witnessing happen in [`ForensicExporter::export_with`];
//! [`ForensicExporter::export`] produces an UNSIGNED package without
//! time-stamps or witnesses (its `signature` is `None`). Check a package
//! with [`CourtAdmissiblePackage::verify_signature`],
//! [`CourtAdmissiblePackage::verify_witnesses`] and (feature `net`)
//! [`CourtAdmissiblePackage::verify_timestamps`].
//!
//! `exported_at` and every time in the metadata and custody events are the
//! exporter's claims, covered by the signature; only a verified time-stamp
//! is evidence of time. Revocation of the time-stamp authority's
//! certificate is not checked (see [`crate::integrity::timestamp::rfc3161`]).
//! Whether such a package is admissible is for the court and the
//! applicable rules of evidence to decide; this module supplies integrity
//! and origin evidence only.

use crate::{AuditError, AuditRecord, AuditResult, ComplianceReport};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use uuid::Uuid;

mod package;
mod render;
#[cfg(feature = "net")]
mod tsa;

pub use package::{
    FORENSIC_PACKAGE_FORMAT, ForensicExportOptions, PACKAGE_SIGNATURE_PREFIX, PackageTimestamper,
    TIMESTAMP_TOKEN_PREFIX, WITNESS_SIGNATURE_PREFIX, forensic_records_root,
    forensic_timestamp_data,
};
pub use render::{export_forensic_json_package, export_forensic_xml_package};
#[cfg(feature = "net")]
pub use tsa::Rfc3161PackageTimestamper;

/// The `format_version` written by [`EvidenceMetadata::for_records`].
pub const EVIDENCE_METADATA_FORMAT_VERSION: &str = "2.0";

/// Court-admissible evidence package format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CourtAdmissiblePackage {
    /// Metadata about the evidence package
    pub metadata: EvidenceMetadata,
    /// The audit records included in this package
    pub records: Vec<AuditRecord>,
    /// Chain of custody documentation
    pub chain_of_custody: Vec<CustodyEvent>,
    /// Integrity verification information
    pub integrity: IntegrityProof,
    /// Export timestamp (the exporter's claim)
    pub exported_at: DateTime<Utc>,
    /// The exporter's signature over the package content
    /// (`lgfp1.<legalis-crypto signature>`), `None` when unsigned
    pub signature: Option<String>,
}

/// Metadata describing the evidence package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceMetadata {
    /// Unique identifier for this evidence package
    pub package_id: Uuid,
    /// Case number or reference
    pub case_reference: Option<String>,
    /// Jurisdiction where evidence was collected
    pub jurisdiction: String,
    /// Purpose of the evidence collection
    pub purpose: String,
    /// Exporting authority/organization
    pub authority: String,
    /// Contact information for questions
    pub contact: String,
    /// Legal basis for collection
    pub legal_basis: String,
    /// Time range of included records
    pub time_range: TimeRange,
    /// Total number of records
    pub record_count: usize,
    /// Version of the export format
    pub format_version: String,
}

impl EvidenceMetadata {
    /// Metadata for `records` with the given descriptive fields: a fresh
    /// package id, the time range and count taken from the records, and
    /// [`EVIDENCE_METADATA_FORMAT_VERSION`].
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] for an empty record set or an empty
    /// descriptive field.
    pub fn for_records(
        records: &[AuditRecord],
        jurisdiction: impl Into<String>,
        purpose: impl Into<String>,
        authority: impl Into<String>,
        contact: impl Into<String>,
        legal_basis: impl Into<String>,
    ) -> AuditResult<Self> {
        let (Some(start), Some(end)) = (
            records.iter().map(|r| r.timestamp).min(),
            records.iter().map(|r| r.timestamp).max(),
        ) else {
            return Err(AuditError::ExportError(
                "evidence metadata: a forensic package needs at least one record".into(),
            ));
        };
        let metadata = Self {
            package_id: Uuid::new_v4(),
            case_reference: None,
            jurisdiction: jurisdiction.into(),
            purpose: purpose.into(),
            authority: authority.into(),
            contact: contact.into(),
            legal_basis: legal_basis.into(),
            time_range: TimeRange { start, end },
            record_count: records.len(),
            format_version: EVIDENCE_METADATA_FORMAT_VERSION.into(),
        };
        metadata.check_descriptive()?;
        Ok(metadata)
    }

    /// Sets the case reference.
    #[must_use]
    pub fn with_case_reference(mut self, reference: impl Into<String>) -> Self {
        self.case_reference = Some(reference.into());
        self
    }

    fn check_descriptive(&self) -> AuditResult<()> {
        for (name, value) in [
            ("jurisdiction", &self.jurisdiction),
            ("purpose", &self.purpose),
            ("authority", &self.authority),
            ("contact", &self.contact),
            ("legal_basis", &self.legal_basis),
            ("format_version", &self.format_version),
        ] {
            if value.trim().is_empty() {
                return Err(AuditError::ExportError(format!(
                    "evidence metadata: {name} must be supplied"
                )));
            }
        }
        Ok(())
    }

    /// Checks the metadata against the records it describes: every
    /// descriptive field present, the record count, and a time range that
    /// contains every record.
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] naming the first mismatch.
    pub fn check_against(&self, records: &[AuditRecord]) -> AuditResult<()> {
        self.check_descriptive()?;
        if self.record_count != records.len() {
            return Err(AuditError::ExportError(format!(
                "evidence metadata: record_count is {} but the package holds {} records",
                self.record_count,
                records.len()
            )));
        }
        if self.time_range.start > self.time_range.end {
            return Err(AuditError::ExportError(
                "evidence metadata: the time range ends before it starts".into(),
            ));
        }
        if let Some(outside) = records
            .iter()
            .find(|r| r.timestamp < self.time_range.start || r.timestamp > self.time_range.end)
        {
            return Err(AuditError::ExportError(format!(
                "evidence metadata: record {} lies outside the time range",
                outside.id
            )));
        }
        Ok(())
    }
}

/// Time range for evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
}

/// Chain of custody event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyEvent {
    /// When this custody event occurred
    pub timestamp: DateTime<Utc>,
    /// Type of custody event
    pub event_type: CustodyEventType,
    /// Person or system that performed the action
    pub actor: String,
    /// Role/title of the actor
    pub role: String,
    /// Description of the action taken
    pub description: String,
    /// Hash of the evidence at this point (for events made by
    /// [`CustodyEvent::for_records`]: the package's Merkle root)
    pub evidence_hash: String,
}

impl CustodyEvent {
    /// An event whose `evidence_hash` is the forensic Merkle root of
    /// `records` ([`forensic_records_root`]), the value a package of these
    /// records carries as its `merkle_root`.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an empty record set.
    pub fn for_records(
        records: &[AuditRecord],
        timestamp: DateTime<Utc>,
        event_type: CustodyEventType,
        actor: impl Into<String>,
        role: impl Into<String>,
        description: impl Into<String>,
    ) -> AuditResult<Self> {
        Ok(Self {
            timestamp,
            event_type,
            actor: actor.into(),
            role: role.into(),
            description: description.into(),
            evidence_hash: forensic_records_root(records)?,
        })
    }
}

/// Type of chain of custody event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CustodyEventType {
    /// Evidence was collected/created
    Collection,
    /// Evidence was transferred to another party
    Transfer,
    /// Evidence was accessed/viewed
    Access,
    /// Evidence was verified
    Verification,
    /// Evidence was sealed/locked
    Seal,
    /// Evidence packaging for export
    Export,
}

/// Integrity proof for the evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IntegrityProof {
    /// RFC 6962 Merkle root of all records (`sha256:<hex>`)
    pub merkle_root: String,
    /// Whether every record hash and chain link verified at export
    pub chain_verified: bool,
    /// RFC 3161 time-stamp tokens over the package content
    pub timestamps: Vec<TimestampToken>,
    /// Witness signatures over the package content
    pub witness_signatures: Vec<WitnessSignature>,
}

/// RFC 3161 timestamp token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimestampToken {
    /// Timestamp authority that issued this token
    pub authority: String,
    /// The token: `rfc3161.` followed by the base64 DER of the RFC 3161
    /// `TimeStampToken`
    pub token: String,
    /// When the timestamp was issued (the verified `genTime`)
    pub issued_at: DateTime<Utc>,
}

/// Witness signature for evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WitnessSignature {
    /// Witness identifier
    pub witness_id: String,
    /// Witness name/organization
    pub witness_name: String,
    /// Signature (`lgfw1.<legalis-crypto signature>`) over the package
    /// content digest, the witness id and name and `signed_at`
    pub signature: String,
    /// When the signature was created (the witness's claim, signed)
    pub signed_at: DateTime<Utc>,
}

/// Builder for creating court-admissible evidence packages.
pub struct ForensicExporter {
    records: Vec<AuditRecord>,
    metadata: Option<EvidenceMetadata>,
    custody_chain: Vec<CustodyEvent>,
    chain_start: Option<String>,
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for ForensicExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ForensicExporter")
            .field("records", &self.records.len())
            .field("metadata", &self.metadata)
            .field("custody_chain", &self.custody_chain.len())
            .field("chain_start", &self.chain_start)
            .finish_non_exhaustive()
    }
}

impl ForensicExporter {
    /// Creates a new forensic exporter.
    pub fn new(records: Vec<AuditRecord>) -> Self {
        Self {
            records,
            metadata: None,
            custody_chain: Vec::new(),
            chain_start: None,
            clock: Arc::new(SystemClock),
        }
    }

    /// Sets the evidence metadata.
    pub fn with_metadata(mut self, metadata: EvidenceMetadata) -> Self {
        self.metadata = Some(metadata);
        self
    }

    /// Sets the case reference (only once metadata is set).
    pub fn with_case_reference(mut self, reference: String) -> Self {
        if let Some(ref mut meta) = self.metadata {
            meta.case_reference = Some(reference);
        }
        self
    }

    /// Sets the jurisdiction (only once metadata is set).
    pub fn with_jurisdiction(mut self, jurisdiction: String) -> Self {
        if let Some(ref mut meta) = self.metadata {
            meta.jurisdiction = jurisdiction;
        }
        self
    }

    /// The records continue a chain: the first record's `previous_hash`
    /// must be `previous_hash` (the record hash of the record before them,
    /// obtained from a source you trust) for `chain_verified`. Without it,
    /// the first record must start a chain.
    #[must_use]
    pub fn continuing_after(mut self, previous_hash: impl Into<String>) -> Self {
        self.chain_start = Some(previous_hash.into());
        self
    }

    /// Uses `clock` for `exported_at` and witness signing times.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Adds a chain of custody event.
    pub fn add_custody_event(mut self, event: CustodyEvent) -> Self {
        self.custody_chain.push(event);
        self
    }

    /// Exports an UNSIGNED package: real Merkle root and chain check, no
    /// signature, no time-stamps, no witnesses. Use
    /// [`ForensicExporter::export_with`] to sign it.
    ///
    /// # Errors
    ///
    /// As [`ForensicExporter::export_with`].
    pub fn export(self) -> AuditResult<CourtAdmissiblePackage> {
        self.export_with(&ForensicExportOptions::new())
    }

    /// Exports the package, then time-stamps, signs and witnesses it as
    /// `options` say, in that order (see the module documentation).
    ///
    /// # Errors
    ///
    /// [`AuditError::ExportError`] when metadata is missing or does not
    /// match the records ([`EvidenceMetadata::check_against`]) or the
    /// record set is empty; the errors of the time-stamp source and the
    /// signers (a time-stamp or signature that cannot be obtained fails the
    /// export: a package never claims one it does not have).
    pub fn export_with(
        self,
        options: &ForensicExportOptions<'_>,
    ) -> AuditResult<CourtAdmissiblePackage> {
        let metadata = self
            .metadata
            .ok_or_else(|| AuditError::ExportError("Evidence metadata not provided".to_string()))?;
        metadata.check_against(&self.records)?;
        let merkle_root = forensic_records_root(&self.records)?;
        let chain_verified = package::chain_verifies(&self.records, self.chain_start.as_deref());
        let mut package = CourtAdmissiblePackage {
            metadata,
            records: self.records,
            chain_of_custody: self.custody_chain,
            integrity: IntegrityProof {
                merkle_root,
                chain_verified,
                timestamps: Vec::new(),
                witness_signatures: Vec::new(),
            },
            exported_at: self.clock.now(),
            signature: None,
        };
        options.apply(&mut package, self.clock.as_ref())?;
        Ok(package)
    }
}

/// 0.1.6 entry point. Its arguments carry no authority, contact, purpose
/// or legal basis, and 0.1.6 filled them with made-up values; it now
/// returns an error.
///
/// # Errors
///
/// Always a not-configured error ([`AuditError::is_not_configured`])
/// naming the replacement.
#[deprecated(
    since = "0.1.7",
    note = "build the package with ForensicExporter and EvidenceMetadata::for_records, then render it with export_forensic_json_package"
)]
pub fn export_forensic_json(
    _records: &[AuditRecord],
    _report: &ComplianceReport,
    _case_reference: Option<String>,
    _jurisdiction: String,
) -> AuditResult<String> {
    Err(AuditError::not_configured(
        "evidence metadata (authority, contact, purpose, legal basis): build the package \
         with ForensicExporter and render it with export_forensic_json_package",
    ))
}

/// 0.1.6 entry point; as [`export_forensic_json`] it returns an error.
///
/// # Errors
///
/// Always a not-configured error ([`AuditError::is_not_configured`])
/// naming the replacement.
#[deprecated(
    since = "0.1.7",
    note = "build the package with ForensicExporter and EvidenceMetadata::for_records, then render it with export_forensic_xml_package"
)]
pub fn export_forensic_xml(
    _records: &[AuditRecord],
    _report: &ComplianceReport,
    _case_reference: Option<String>,
    _jurisdiction: String,
) -> AuditResult<String> {
    Err(AuditError::not_configured(
        "evidence metadata (authority, contact, purpose, legal basis): build the package \
         with ForensicExporter and render it with export_forensic_xml_package",
    ))
}

#[cfg(test)]
mod tests;
