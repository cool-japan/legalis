//! Digital evidence packaging for forensic use.
//!
//! * [`EvidencePackage`]: evidence containers with metadata. The package
//!   hash is SHA-256 over a canonical encoding of every field
//!   ([`EvidencePackage::try_verify`]); sealing signs the package content
//!   with a `legalis_crypto::sign` key ([`EvidencePackage::seal_with`],
//!   checked by [`EvidencePackage::verify_seal`] against keys the verifier
//!   trusts).
//! * [`ChainOfCustody`]: every entry is linked to the one before it by a
//!   SHA-256 link digest, and may be signed by its custodian
//!   ([`ChainOfCustody::add_signed_entry`],
//!   [`ChainOfCustody::validate_with`]).
//! * [`ForensicImage`]: the image file is hashed and compared with the
//!   recorded SHA-256 (and, for interoperability with imaging tools, SHA-1
//!   and MD5) ([`ForensicImage::verify_image`]).
//! * [`EvidenceExportWorkflow`]: JSON, legal text, PDF (cargo feature
//!   `pdf`) and ZIP exports with a SHA-256 manifest, optional gzip
//!   compression and encryption to a recipient's hybrid post-quantum key
//!   ([`EvidenceExportWorkflow::export_bytes`]).
//!
//! # What the hashes and signatures establish
//!
//! A hash without a key detects accidental corruption and edits by someone
//! who does not recompute it; anyone who rewrites a package or a custody
//! chain can recompute its hashes. Only a signature, checked against a key
//! the verifier trusts, shows who sealed a package or signed a custody
//! entry. Timestamps inside packages and entries are what the writer
//! claimed; they are evidence of time only together with a verified
//! time-stamp ([`crate::integrity::timestamp`]).

mod custody;
mod export;
mod image;
mod seal;

pub use custody::{CUSTODY_LINK_PREFIX, CustodianKeys, CustodyValidation};
pub use export::{
    EVIDENCE_EXPORT_FORMAT, EVIDENCE_EXPORT_VERSION, EvidenceExportInputs, open_evidence_export,
    open_evidence_export_from,
};
pub use image::{DigestCheck, ImageVerification};
pub use seal::audit_record_item_hash;

use crate::{AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Digital evidence package.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidencePackage {
    /// Package ID
    pub id: Uuid,
    /// Case identifier
    pub case_id: String,
    /// Package created timestamp
    pub created_at: DateTime<Utc>,
    /// Collector information
    pub collector: EvidenceCollector,
    /// Evidence items
    pub items: Vec<EvidenceItem>,
    /// Package metadata
    pub metadata: HashMap<String, String>,
    /// Digital signature (if sealed)
    pub signature: Option<String>,
    /// Package hash for integrity
    pub package_hash: String,
    /// Sealed status
    pub sealed: bool,
}

/// Evidence collector information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceCollector {
    /// Collector ID (badge number, employee ID, etc.)
    pub id: String,
    /// Collector name
    pub name: String,
    /// Organization
    pub organization: String,
    /// Contact information
    pub contact: Option<String>,
}

/// An individual evidence item.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvidenceItem {
    /// Item ID
    pub id: Uuid,
    /// Item type
    pub item_type: EvidenceType,
    /// Description
    pub description: String,
    /// Audit record (if applicable)
    pub audit_record: Option<AuditRecord>,
    /// File path (if file evidence)
    pub file_path: Option<String>,
    /// Item hash
    pub item_hash: String,
    /// Collection timestamp
    pub collected_at: DateTime<Utc>,
}

/// Type of evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EvidenceType {
    /// Audit trail record
    AuditRecord,
    /// Log file
    LogFile,
    /// Configuration file
    ConfigFile,
    /// Screenshot
    Screenshot,
    /// Database dump
    DatabaseDump,
    /// Other evidence
    Other(String),
}

impl EvidencePackage {
    /// Creates a new evidence package.
    pub fn new(case_id: String, collector: EvidenceCollector) -> Self {
        let mut package = Self {
            id: Uuid::new_v4(),
            case_id,
            created_at: Utc::now(),
            collector,
            items: Vec::new(),
            metadata: HashMap::new(),
            signature: None,
            package_hash: String::new(),
            sealed: false,
        };
        package.package_hash = package.compute_hash();
        package
    }

    /// Adds an evidence item to the package.
    pub fn add_item(&mut self, item: EvidenceItem) -> AuditResult<()> {
        if self.sealed {
            return Err(crate::AuditError::InvalidRecord(
                "Cannot add items to sealed package".to_string(),
            ));
        }

        self.items.push(item);
        self.package_hash = self.compute_hash();
        Ok(())
    }

    /// Adds an audit record as evidence.
    pub fn add_audit_record(
        &mut self,
        record: AuditRecord,
        description: String,
    ) -> AuditResult<()> {
        let item = EvidenceItem {
            id: Uuid::new_v4(),
            item_type: EvidenceType::AuditRecord,
            description,
            audit_record: Some(record.clone()),
            file_path: None,
            item_hash: audit_record_item_hash(&record)?,
            collected_at: Utc::now(),
        };
        self.add_item(item)
    }

    /// Adds metadata to the package.
    pub fn add_metadata(&mut self, key: String, value: String) -> AuditResult<()> {
        if self.sealed {
            return Err(crate::AuditError::InvalidRecord(
                "Cannot modify sealed package".to_string(),
            ));
        }

        self.metadata.insert(key, value);
        self.package_hash = self.compute_hash();
        Ok(())
    }

    /// Seals the package (makes it read-only) with a signature made
    /// elsewhere over [`EvidencePackage::seal_digest`] under
    /// [`crate::contexts::EVIDENCE_SEAL_SIGNATURE_CONTEXT`].
    ///
    /// The text must be a `legalis_crypto::sign::Signature` (its base64url
    /// form); it is not checked here - [`EvidencePackage::verify_seal`]
    /// checks it against the keys the verifier trusts. 0.1.6 stored any
    /// text here; free text is now refused.
    ///
    /// # Errors
    ///
    /// [`crate::AuditError::InvalidRecord`] when the package is already
    /// sealed, its hash does not verify, or the text is not a signature.
    #[deprecated(
        since = "0.1.7",
        note = "sign with EvidencePackage::seal_with(&signer); check with verify_seal"
    )]
    pub fn seal(&mut self, signature: String) -> AuditResult<()> {
        self.attach_seal(signature)
    }

    /// Verifies the integrity of the package: its hash and the hashes of
    /// its audit-record items. `false` for 0.1.6 packages (see
    /// [`EvidencePackage::try_verify`] for the reason). This is no proof of
    /// origin: see [`EvidencePackage::verify_seal`].
    pub fn verify(&self) -> bool {
        self.try_verify().is_ok()
    }

    /// Exports package to JSON format.
    pub fn to_json(&self) -> AuditResult<String> {
        serde_json::to_string_pretty(self)
            .map_err(|e| crate::AuditError::ExportError(e.to_string()))
    }

    /// Exports package to legal-friendly text format.
    pub fn to_legal_format(&self) -> String {
        let mut output = String::new();

        output.push_str("=== DIGITAL EVIDENCE PACKAGE ===\n\n");
        output.push_str(&format!("Package ID: {}\n", self.id));
        output.push_str(&format!("Case ID: {}\n", self.case_id));
        output.push_str(&format!(
            "Created: {}\n",
            self.created_at.format("%Y-%m-%d %H:%M:%S UTC")
        ));
        output.push_str(&format!(
            "Status: {}\n\n",
            if self.sealed { "SEALED" } else { "UNSEALED" }
        ));

        output.push_str("Collector Information:\n");
        output.push_str(&format!("  ID: {}\n", self.collector.id));
        output.push_str(&format!("  Name: {}\n", self.collector.name));
        output.push_str(&format!(
            "  Organization: {}\n",
            self.collector.organization
        ));
        if let Some(contact) = &self.collector.contact {
            output.push_str(&format!("  Contact: {}\n", contact));
        }
        output.push('\n');

        if !self.metadata.is_empty() {
            output.push_str("Package Metadata:\n");
            for (key, value) in &self.metadata {
                output.push_str(&format!("  {}: {}\n", key, value));
            }
            output.push('\n');
        }

        output.push_str(&format!("Evidence Items ({}):\n\n", self.items.len()));
        for (idx, item) in self.items.iter().enumerate() {
            output.push_str(&format!("Item #{}\n", idx + 1));
            output.push_str(&format!("  ID: {}\n", item.id));
            output.push_str(&format!("  Type: {:?}\n", item.item_type));
            output.push_str(&format!("  Description: {}\n", item.description));
            output.push_str(&format!(
                "  Collected: {}\n",
                item.collected_at.format("%Y-%m-%d %H:%M:%S UTC")
            ));
            output.push_str(&format!("  Hash: {}\n", item.item_hash));
            if let Some(path) = &item.file_path {
                output.push_str(&format!("  File: {}\n", path));
            }
            output.push('\n');
        }

        output.push_str(&format!("Package Hash: {}\n", self.package_hash));
        if let Some(signature) = &self.signature {
            output.push_str(&format!("Digital Signature: {}\n", signature));
        }

        output.push_str("\n=== END OF EVIDENCE PACKAGE ===\n");

        output
    }

    /// Creates a manifest file listing all evidence.
    pub fn create_manifest(&self) -> String {
        let mut manifest = String::new();

        manifest.push_str("EVIDENCE MANIFEST\n");
        manifest.push_str(&format!("Package: {}\n", self.id));
        manifest.push_str(&format!("Case: {}\n", self.case_id));
        manifest.push_str(&format!("Date: {}\n\n", self.created_at.format("%Y-%m-%d")));

        manifest.push_str("ITEMS:\n");
        for (idx, item) in self.items.iter().enumerate() {
            manifest.push_str(&format!(
                "{}. {} - {} ({})\n",
                idx + 1,
                item.id,
                item.description,
                item.item_hash
            ));
        }

        manifest.push_str(&format!("\nPackage Hash: {}\n", self.package_hash));
        manifest.push_str(&format!("Sealed: {}\n", self.sealed));

        manifest
    }
}

/// Evidence package builder.
pub struct EvidencePackageBuilder {
    case_id: String,
    collector: EvidenceCollector,
    items: Vec<EvidenceItem>,
    metadata: HashMap<String, String>,
}

impl EvidencePackageBuilder {
    /// Creates a new evidence package builder.
    pub fn new(case_id: String, collector: EvidenceCollector) -> Self {
        Self {
            case_id,
            collector,
            items: Vec::new(),
            metadata: HashMap::new(),
        }
    }

    /// Adds an audit record to the package.
    pub fn add_audit_record(
        mut self,
        record: AuditRecord,
        description: String,
    ) -> AuditResult<Self> {
        let item_hash = audit_record_item_hash(&record)?;
        let item = EvidenceItem {
            id: Uuid::new_v4(),
            item_type: EvidenceType::AuditRecord,
            description,
            audit_record: Some(record),
            file_path: None,
            item_hash,
            collected_at: Utc::now(),
        };
        self.items.push(item);
        Ok(self)
    }

    /// Adds metadata.
    pub fn add_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }

    /// Builds the evidence package.
    pub fn build(self) -> EvidencePackage {
        let mut package = EvidencePackage::new(self.case_id, self.collector);
        package.items = self.items;
        package.metadata = self.metadata;
        package.package_hash = package.compute_hash();
        package
    }
}

/// Chain of custody entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustodyEntry {
    /// Entry ID
    pub id: Uuid,
    /// Timestamp
    pub timestamp: DateTime<Utc>,
    /// Custodian information
    pub custodian: Custodian,
    /// Action performed
    pub action: CustodyAction,
    /// Location
    pub location: Option<String>,
    /// Notes
    pub notes: Option<String>,
    /// Signature/verification
    pub signature: Option<String>,
}

/// Custodian information.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Custodian {
    /// Custodian ID
    pub id: String,
    /// Name
    pub name: String,
    /// Role/title
    pub role: String,
    /// Organization
    pub organization: String,
}

/// Custody action type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CustodyAction {
    /// Evidence collected
    Collected,
    /// Evidence transferred
    Transferred { from: String, to: String },
    /// Evidence analyzed
    Analyzed { method: String },
    /// Evidence stored
    Stored { location: String },
    /// Evidence retrieved
    Retrieved { location: String },
    /// Evidence sealed
    Sealed,
    /// Evidence returned
    Returned { to: String },
    /// Other action
    Other(String),
}

/// Chain of custody tracker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChainOfCustody {
    /// Evidence ID
    pub evidence_id: Uuid,
    /// Evidence description
    pub description: String,
    /// Chain entries
    pub entries: Vec<CustodyEntry>,
    /// Chain intact (no breaks detected)
    pub intact: bool,
}

impl ChainOfCustody {
    /// Creates a new chain of custody.
    pub fn new(evidence_id: Uuid, description: String) -> Self {
        Self {
            evidence_id,
            description,
            entries: Vec::new(),
            intact: true,
        }
    }

    /// Adds a custody entry, linked to the entry before it.
    ///
    /// The `signature` field belongs to the chain: it is replaced by the
    /// entry's link (`lgcs1:<link digest>`, see [`CUSTODY_LINK_PREFIX`]).
    /// A signature written by the caller is discarded; use
    /// [`ChainOfCustody::add_signed_entry`] to sign an entry. Sets
    /// [`ChainOfCustody::intact`] to the result of
    /// [`ChainOfCustody::validate`].
    pub fn add_entry(&mut self, entry: CustodyEntry) {
        self.push_linked(entry);
    }

    /// Records evidence collection.
    pub fn record_collection(
        &mut self,
        custodian: Custodian,
        location: Option<String>,
        notes: Option<String>,
    ) {
        let entry = CustodyEntry {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            custodian,
            action: CustodyAction::Collected,
            location,
            notes,
            signature: None,
        };
        self.add_entry(entry);
    }

    /// Records evidence transfer.
    pub fn record_transfer(
        &mut self,
        from: String,
        to: String,
        custodian: Custodian,
        notes: Option<String>,
    ) {
        let entry = CustodyEntry {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            custodian,
            action: CustodyAction::Transferred { from, to },
            location: None,
            notes,
            signature: None,
        };
        self.add_entry(entry);
    }

    /// Gets the current custodian.
    pub fn current_custodian(&self) -> Option<&Custodian> {
        self.entries.last().map(|e| &e.custodian)
    }

    /// Validates the chain's links without keys: the chain is not empty,
    /// in chronological order, and every entry's link digest matches its
    /// content and the entry before it, so an edited, inserted, removed or
    /// reordered entry is detected. `false` for 0.1.6 chains, whose entries
    /// carry no link ([`ChainOfCustody::migrate_v016`]).
    ///
    /// Without keys this cannot detect a chain that was rewritten as a
    /// whole with recomputed links, nor entries cut off at the end; check
    /// custodian signatures with [`ChainOfCustody::validate_with`] and
    /// compare [`ChainOfCustody::head`] with a value kept elsewhere.
    pub fn validate(&self) -> bool {
        self.try_validate().is_ok()
    }

    /// Generates chain of custody report.
    pub fn generate_report(&self) -> String {
        let mut report = String::new();

        report.push_str("=== CHAIN OF CUSTODY REPORT ===\n\n");
        report.push_str(&format!("Evidence ID: {}\n", self.evidence_id));
        report.push_str(&format!("Description: {}\n", self.description));
        report.push_str(&format!("Total Entries: {}\n", self.entries.len()));
        report.push_str(&format!("Chain Status: {}\n\n", self.link_status()));

        report.push_str("CUSTODY HISTORY:\n\n");
        for (idx, entry) in self.entries.iter().enumerate() {
            report.push_str(&format!("Entry #{}\n", idx + 1));
            report.push_str(&format!("  ID: {}\n", entry.id));
            report.push_str(&format!(
                "  Timestamp: {}\n",
                entry.timestamp.format("%Y-%m-%d %H:%M:%S UTC")
            ));
            report.push_str(&format!(
                "  Custodian: {} ({})\n",
                entry.custodian.name, entry.custodian.id
            ));
            report.push_str(&format!("  Action: {:?}\n", entry.action));
            if let Some(loc) = &entry.location {
                report.push_str(&format!("  Location: {}\n", loc));
            }
            if let Some(notes) = &entry.notes {
                report.push_str(&format!("  Notes: {}\n", notes));
            }
            report.push('\n');
        }

        report.push_str("=== END OF CHAIN OF CUSTODY ===\n");
        report
    }
}

/// Forensic image metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ForensicImage {
    /// Image ID
    pub id: Uuid,
    /// Source description
    pub source: String,
    /// Image format (DD, E01, AFF, etc.)
    pub format: ImageFormat,
    /// Image file path
    pub file_path: String,
    /// Image size in bytes
    pub size_bytes: u64,
    /// Hash values
    pub hashes: ImageHashes,
    /// Creation timestamp
    pub created_at: DateTime<Utc>,
    /// Created by
    pub created_by: String,
    /// Imaging tool/method
    pub imaging_tool: String,
    /// Verification status
    pub verified: bool,
    /// Additional metadata
    pub metadata: HashMap<String, String>,
}

/// Forensic image format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ImageFormat {
    /// Raw DD format
    DD,
    /// EnCase Evidence File
    E01,
    /// Advanced Forensic Format
    AFF,
    /// Expert Witness Format
    EWF,
    /// Other format
    Other(String),
}

/// Image hash values for integrity.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageHashes {
    /// MD5 hash
    pub md5: Option<String>,
    /// SHA1 hash
    pub sha1: Option<String>,
    /// SHA256 hash
    pub sha256: Option<String>,
}

impl ForensicImage {
    /// Creates a new forensic image record.
    pub fn new(
        source: String,
        format: ImageFormat,
        file_path: String,
        size_bytes: u64,
        created_by: String,
        imaging_tool: String,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            source,
            format,
            file_path,
            size_bytes,
            hashes: ImageHashes {
                md5: None,
                sha1: None,
                sha256: None,
            },
            created_at: Utc::now(),
            created_by,
            imaging_tool,
            verified: false,
            metadata: HashMap::new(),
        }
    }

    /// Sets the recorded hashes. They have not been compared with the image,
    /// so `verified` is set to false.
    pub fn set_hashes(
        &mut self,
        md5: Option<String>,
        sha1: Option<String>,
        sha256: Option<String>,
    ) {
        self.hashes.md5 = md5;
        self.hashes.sha1 = sha1;
        self.hashes.sha256 = sha256;
        self.verified = false;
    }

    /// Verifies the image file against the recorded hashes and sets
    /// [`ForensicImage::verified`] to the outcome; 0.1.6 set it to `true`
    /// without reading the file. A failure (unreadable file, mismatch) is
    /// logged and leaves `verified` false.
    #[deprecated(
        since = "0.1.7",
        note = "use ForensicImage::verify_image, which reports what was compared"
    )]
    pub fn mark_verified(&mut self) {
        if let Err(e) = self.verify_image() {
            tracing::warn!("forensic image {} could not be verified: {e}", self.id);
            self.verified = false;
        }
    }

    /// Adds metadata.
    pub fn add_metadata(&mut self, key: String, value: String) {
        self.metadata.insert(key, value);
    }

    /// Generates imaging report.
    pub fn generate_report(&self) -> String {
        let mut report = String::new();

        report.push_str("=== FORENSIC IMAGE REPORT ===\n\n");
        report.push_str(&format!("Image ID: {}\n", self.id));
        report.push_str(&format!("Source: {}\n", self.source));
        report.push_str(&format!("Format: {:?}\n", self.format));
        report.push_str(&format!("File Path: {}\n", self.file_path));
        report.push_str(&format!("Size: {} bytes\n", self.size_bytes));
        report.push_str(&format!(
            "Created: {}\n",
            self.created_at.format("%Y-%m-%d %H:%M:%S UTC")
        ));
        report.push_str(&format!("Created By: {}\n", self.created_by));
        report.push_str(&format!("Imaging Tool: {}\n", self.imaging_tool));
        report.push_str(&format!(
            "Verified: {}\n\n",
            if self.verified { "YES" } else { "NO" }
        ));

        report.push_str("Hash Values:\n");
        if let Some(md5) = &self.hashes.md5 {
            report.push_str(&format!("  MD5: {}\n", md5));
        }
        if let Some(sha1) = &self.hashes.sha1 {
            report.push_str(&format!("  SHA1: {}\n", sha1));
        }
        if let Some(sha256) = &self.hashes.sha256 {
            report.push_str(&format!("  SHA256: {}\n", sha256));
        }

        if !self.metadata.is_empty() {
            report.push_str("\nMetadata:\n");
            for (key, value) in &self.metadata {
                report.push_str(&format!("  {}: {}\n", key, value));
            }
        }

        report.push_str("\n=== END OF REPORT ===\n");
        report
    }
}

/// Legal hold notice.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LegalHold {
    /// Hold ID
    pub id: Uuid,
    /// Case/matter ID
    pub case_id: String,
    /// Hold name/title
    pub title: String,
    /// Description
    pub description: String,
    /// Issued by
    pub issued_by: String,
    /// Issue date
    pub issued_at: DateTime<Utc>,
    /// Expiration date (if any)
    pub expires_at: Option<DateTime<Utc>>,
    /// Status
    pub status: LegalHoldStatus,
    /// Custodians under hold
    pub custodians: Vec<String>,
    /// Scope/criteria
    pub scope: Vec<String>,
    /// Related evidence IDs
    pub evidence_ids: Vec<Uuid>,
}

/// Legal hold status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum LegalHoldStatus {
    /// Hold is active
    Active,
    /// Hold is released
    Released,
    /// Hold is suspended
    Suspended,
}

impl LegalHold {
    /// Creates a new legal hold.
    pub fn new(case_id: String, title: String, description: String, issued_by: String) -> Self {
        Self {
            id: Uuid::new_v4(),
            case_id,
            title,
            description,
            issued_by,
            issued_at: Utc::now(),
            expires_at: None,
            status: LegalHoldStatus::Active,
            custodians: Vec::new(),
            scope: Vec::new(),
            evidence_ids: Vec::new(),
        }
    }

    /// Adds a custodian to the hold.
    pub fn add_custodian(&mut self, custodian_id: String) {
        if !self.custodians.contains(&custodian_id) {
            self.custodians.push(custodian_id);
        }
    }

    /// Adds evidence to the hold.
    pub fn add_evidence(&mut self, evidence_id: Uuid) {
        if !self.evidence_ids.contains(&evidence_id) {
            self.evidence_ids.push(evidence_id);
        }
    }

    /// Adds scope criteria.
    pub fn add_scope(&mut self, criteria: String) {
        self.scope.push(criteria);
    }

    /// Releases the hold.
    pub fn release(&mut self) {
        self.status = LegalHoldStatus::Released;
    }

    /// Suspends the hold.
    pub fn suspend(&mut self) {
        self.status = LegalHoldStatus::Suspended;
    }

    /// Checks if hold is active.
    pub fn is_active(&self) -> bool {
        self.status == LegalHoldStatus::Active
    }

    /// Checks if hold has expired.
    pub fn is_expired(&self) -> bool {
        if let Some(expires_at) = self.expires_at {
            Utc::now() > expires_at
        } else {
            false
        }
    }

    /// Generates legal hold notice.
    pub fn generate_notice(&self) -> String {
        let mut notice = String::new();

        notice.push_str("=== LEGAL HOLD NOTICE ===\n\n");
        notice.push_str(&format!("Hold ID: {}\n", self.id));
        notice.push_str(&format!("Case ID: {}\n", self.case_id));
        notice.push_str(&format!("Title: {}\n", self.title));
        notice.push_str(&format!("Description: {}\n\n", self.description));
        notice.push_str(&format!("Issued By: {}\n", self.issued_by));
        notice.push_str(&format!(
            "Issued Date: {}\n",
            self.issued_at.format("%Y-%m-%d")
        ));
        if let Some(expires) = self.expires_at {
            notice.push_str(&format!("Expires: {}\n", expires.format("%Y-%m-%d")));
        }
        notice.push_str(&format!("Status: {:?}\n\n", self.status));

        if !self.custodians.is_empty() {
            notice.push_str("Custodians:\n");
            for custodian in &self.custodians {
                notice.push_str(&format!("  - {}\n", custodian));
            }
            notice.push('\n');
        }

        if !self.scope.is_empty() {
            notice.push_str("Scope:\n");
            for criteria in &self.scope {
                notice.push_str(&format!("  - {}\n", criteria));
            }
            notice.push('\n');
        }

        notice.push_str(&format!("Evidence Items: {}\n", self.evidence_ids.len()));

        notice.push_str("\n=== END OF NOTICE ===\n");
        notice
    }
}

/// Evidence search query.
#[derive(Debug, Clone)]
pub struct EvidenceSearchQuery {
    /// Case ID filter
    pub case_id: Option<String>,
    /// Evidence type filter
    pub evidence_type: Option<EvidenceType>,
    /// Collector ID filter
    pub collector_id: Option<String>,
    /// Date range start
    pub date_from: Option<DateTime<Utc>>,
    /// Date range end
    pub date_to: Option<DateTime<Utc>>,
    /// Sealed status filter
    pub sealed: Option<bool>,
    /// Text search in descriptions
    pub text_search: Option<String>,
}

impl EvidenceSearchQuery {
    /// Creates a new search query.
    pub fn new() -> Self {
        Self {
            case_id: None,
            evidence_type: None,
            collector_id: None,
            date_from: None,
            date_to: None,
            sealed: None,
            text_search: None,
        }
    }

    /// Sets case ID filter.
    pub fn with_case_id(mut self, case_id: String) -> Self {
        self.case_id = Some(case_id);
        self
    }

    /// Sets collector ID filter.
    pub fn with_collector_id(mut self, collector_id: String) -> Self {
        self.collector_id = Some(collector_id);
        self
    }

    /// Sets date range filter.
    pub fn with_date_range(mut self, from: DateTime<Utc>, to: DateTime<Utc>) -> Self {
        self.date_from = Some(from);
        self.date_to = Some(to);
        self
    }

    /// Sets sealed status filter.
    pub fn with_sealed(mut self, sealed: bool) -> Self {
        self.sealed = Some(sealed);
        self
    }

    /// Sets text search filter.
    pub fn with_text_search(mut self, text: String) -> Self {
        self.text_search = Some(text);
        self
    }

    /// Executes search on a collection of packages.
    pub fn search<'a>(&self, packages: &'a [EvidencePackage]) -> Vec<&'a EvidencePackage> {
        packages
            .iter()
            .filter(|pkg| {
                // Case ID filter
                if let Some(ref case_id) = self.case_id
                    && &pkg.case_id != case_id
                {
                    return false;
                }

                // Collector ID filter
                if let Some(ref collector_id) = self.collector_id
                    && &pkg.collector.id != collector_id
                {
                    return false;
                }

                // Date range filter
                if let Some(from) = self.date_from
                    && pkg.created_at < from
                {
                    return false;
                }
                if let Some(to) = self.date_to
                    && pkg.created_at > to
                {
                    return false;
                }

                // Sealed status filter
                if let Some(sealed) = self.sealed
                    && pkg.sealed != sealed
                {
                    return false;
                }

                // Text search filter
                if let Some(ref text) = self.text_search {
                    let search_lower = text.to_lowercase();
                    let mut found = false;

                    // Search in package metadata
                    for (key, value) in &pkg.metadata {
                        if key.to_lowercase().contains(&search_lower)
                            || value.to_lowercase().contains(&search_lower)
                        {
                            found = true;
                            break;
                        }
                    }

                    // Search in items
                    if !found {
                        for item in &pkg.items {
                            if item.description.to_lowercase().contains(&search_lower) {
                                found = true;
                                break;
                            }
                        }
                    }

                    if !found {
                        return false;
                    }
                }

                true
            })
            .collect()
    }
}

impl Default for EvidenceSearchQuery {
    fn default() -> Self {
        Self::new()
    }
}

/// Evidence export workflow.
#[derive(Debug, Clone)]
pub struct EvidenceExportWorkflow {
    /// Export ID
    pub id: Uuid,
    /// Export format
    pub format: ExportFormat,
    /// Include chain of custody
    pub include_custody: bool,
    /// Include forensic images
    pub include_images: bool,
    /// Encryption enabled
    pub encrypt: bool,
    /// Compression enabled
    pub compress: bool,
}

/// Export format for evidence.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ExportFormat {
    /// JSON format
    JSON,
    /// Legal text format
    LegalText,
    /// PDF format
    PDF,
    /// ZIP archive
    ZipArchive,
    /// Custom format
    Custom(String),
}

impl EvidenceExportWorkflow {
    /// Creates a new export workflow.
    pub fn new(format: ExportFormat) -> Self {
        Self {
            id: Uuid::new_v4(),
            format,
            include_custody: true,
            include_images: false,
            encrypt: false,
            compress: false,
        }
    }

    /// Sets whether to include chain of custody.
    pub fn with_custody(mut self, include: bool) -> Self {
        self.include_custody = include;
        self
    }

    /// Sets whether to include forensic images.
    pub fn with_images(mut self, include: bool) -> Self {
        self.include_images = include;
        self
    }

    /// Sets whether to encrypt export.
    pub fn with_encryption(mut self, encrypt: bool) -> Self {
        self.encrypt = encrypt;
        self
    }

    /// Sets whether to compress export.
    pub fn with_compression(mut self, compress: bool) -> Self {
        self.compress = compress;
        self
    }

    /// Exports a package as text.
    ///
    /// Only the text formats without encryption or compression fit in a
    /// `String`: JSON gives [`EvidencePackage::to_json`], legal text gives
    /// [`EvidencePackage::to_legal_format`]. Custody chains and forensic
    /// images are not part of a package, so this entry point has none to
    /// include whatever `include_custody` / `include_images` say; pass them
    /// to [`EvidenceExportWorkflow::export_bytes`].
    ///
    /// # Errors
    ///
    /// [`crate::AuditError::ExportError`] for PDF and ZIP, and whenever
    /// `encrypt` or `compress` is set (binary output: use
    /// [`EvidenceExportWorkflow::export_bytes`]); an "unsupported" error
    /// ([`crate::AuditError::is_unsupported`]) for a custom format. 0.1.6
    /// returned placeholder text for these.
    pub fn export_package(&self, package: &EvidencePackage) -> AuditResult<String> {
        if self.encrypt || self.compress {
            return Err(crate::AuditError::ExportError(
                "an encrypted or compressed evidence export is binary: use \
                 EvidenceExportWorkflow::export_bytes"
                    .into(),
            ));
        }
        match self.format {
            ExportFormat::JSON => package.to_json(),
            ExportFormat::LegalText => Ok(package.to_legal_format()),
            ExportFormat::PDF | ExportFormat::ZipArchive => {
                Err(crate::AuditError::ExportError(format!(
                    "a {:?} evidence export is binary: use EvidenceExportWorkflow::export_bytes",
                    self.format
                )))
            }
            ExportFormat::Custom(ref format) => Err(export::custom_unsupported(format)),
        }
    }
}

#[cfg(test)]
mod tests;
