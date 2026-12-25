//! Legalis-Audit: Audit trail and decision logging for Legalis-RS.
//!
//! This crate provides comprehensive audit logging for legal decisions with:
//!
//! ## Core Features
//! - **Decision recording** with full context (actor, statute, subject, etc.)
//! - **Hash chain integrity**: every record carries a SHA-256 digest
//!   (`sha256:<hex>`, through legalis-crypto) over the canonical encoding of
//!   all of its fields and the previous record's digest, so a change to any
//!   field of any record, or a removed, inserted or reordered record, is
//!   detected by [`AuditTrail::verify_integrity`]. See [`chain`] for the
//!   format, its limits (truncation of the newest records needs an anchored
//!   head) and the read-only check of logs written by 0.1.6, whose hash was
//!   not cryptographic.
//! - **Compliance reporting** with detailed statistics
//!
//! ## Storage Backends
//! - **In-memory**: Fast, ephemeral storage for testing/development
//! - **JSONL**: Durable file-based storage with human-readable format;
//!   appends are atomic across processes (file lock, one write per record,
//!   fsync) and corrupt lines are reported by line number
//!   ([`storage::jsonl`])
//! - **SQLite** (Pure Rust) and **PostgreSQL** (TLS) with a monotonic
//!   sequence per record and atomic appends
//! - **Custom**: Implement `AuditStorage` trait for your own backend
//!
//! ## Query System
//! Use the [`query::QueryBuilder`] for flexible filtering:
//! - Filter by statute ID, subject ID, event type
//! - Filter by actor type (System, User, External)
//! - Date range queries
//! - Pagination support
//!
//! ## Export Formats
//! - CSV for spreadsheet analysis
//! - JSON for programmatic access
//! - JSON-LD for semantic web compatibility
//!
//! ## Analysis & Anomaly Detection
//! Use [`analysis::DecisionAnalyzer`] for pattern analysis:
//! - Decision distribution by statute, actor, event type
//! - Temporal distribution and trend analysis
//! - Anomaly detection (volume spikes, unusual override rates)
//! - Compliance summary generation
//!
//! ## Decision Replay
//! Use [`replay::DecisionReplayer`] for historical analysis:
//! - Point-in-time reconstruction of audit trail state
//! - Subject and statute history tracking
//! - Timeline comparison between two points
//! - What-if analysis by filtering decisions
//!
//! ## GDPR Compliance
//! Use [`retention`] module for GDPR compliance:
//! - Data subject access requests (Article 15)
//! - Right to explanation for automated decisions (Article 22)
//! - Retention policies with statute exemptions
//! - Erasure analysis (right to be forgotten)
//!
//! ## Autonomous Compliance
//! Use the [`autonomous`] module for self-governing compliance:
//! - Self-monitoring against declarative invariants
//!   ([`autonomous::ComplianceMonitor`])
//! - Predictive compliance — drift forecasting
//!   ([`autonomous::ComplianceForecaster`])
//! - Adaptive audit policies that retune under risk
//!   ([`autonomous::AdaptiveAuditPolicy`])
//! - Rule-based auto-remediation with dry-run/apply
//!   ([`autonomous::RemediationEngine`])
//! - Continuous, signed compliance attestation
//!   ([`autonomous::AttestationEngine`])
//! - A closed-loop [`autonomous::AutonomousComplianceEngine`]
//!
//! ## International Standards & Multi-Jurisdiction Compliance
//! Use the [`federation`] module to map and evaluate across regimes:
//! - International standard mapping ([`federation::StandardMapping`])
//! - Multi-jurisdiction compliance evaluation
//!   ([`federation::MultiJurisdictionEvaluator`])
//!
//! ## Example Usage
//!
//! ```rust
//! use legalis_audit::{AuditTrail, AuditRecord, EventType, Actor, DecisionContext, DecisionResult};
//! use std::collections::HashMap;
//! use uuid::Uuid;
//!
//! // Create an in-memory audit trail
//! let mut trail = AuditTrail::new();
//!
//! // Or use JSONL file storage
//! // let mut trail = AuditTrail::with_jsonl_file("/path/to/audit.jsonl").unwrap();
//!
//! // Record a decision
//! let record = AuditRecord::new(
//!     EventType::AutomaticDecision,
//!     Actor::System { component: "engine".to_string() },
//!     "statute-123".to_string(),
//!     Uuid::new_v4(),
//!     DecisionContext::default(),
//!     DecisionResult::Deterministic {
//!         effect_applied: "approved".to_string(),
//!         parameters: HashMap::new(),
//!     },
//!     None,
//! );
//!
//! let id = trail.record(record).unwrap();
//!
//! // Query records
//! let records = trail.query_by_statute("statute-123").unwrap();
//!
//! // Verify integrity
//! assert!(trail.verify_integrity().unwrap());
//!
//! // Generate compliance report
//! let report = trail.generate_report().unwrap();
//! println!("Total decisions: {}", report.total_decisions);
//! ```

pub mod aggregate;
pub mod analysis;
pub mod archival;
pub mod async_batch;
pub mod autonomous;
pub mod batch;
pub mod behavioral;
pub mod bias;
pub mod bloom;
pub(crate) mod bridge;
pub mod chain;
pub mod clustering;
pub mod comparison;
pub mod compliance;
pub mod compression;
pub mod contexts;
pub mod custody;
pub mod dashboard;
pub mod datadog;
pub mod delivery;
pub mod distributed;
pub mod elasticsearch;
pub mod encryption;
mod errors;
pub mod evidence;
pub mod export;
#[cfg(feature = "pdf")]
mod export_pdf;
pub mod federation;
pub mod forensic;
pub mod incident_response;
pub mod insights;
pub mod integrity;
pub mod integrity_checker;
pub mod interactive;
pub mod jira;
pub mod join;
pub mod lineage;
pub mod ml_anomaly;
#[cfg(feature = "net")]
mod net_export;
pub mod newrelic;
pub mod notifications;
pub mod predictive;
pub mod privacy;
#[cfg(test)]
mod probes_review;
#[cfg(test)]
mod probes_review_hashes;
#[cfg(test)]
mod probes_review_peers;
#[cfg(test)]
mod probes_review_reports;
#[cfg(test)]
mod probes_review_storage;
#[cfg(test)]
mod probes_s06;
#[cfg(test)]
mod probes_s07;
#[cfg(test)]
mod probes_s08;
pub mod quantum;
pub mod query;
pub mod query_plan;
pub mod realtime_alert;
pub mod regulator;
pub mod regulatory_automation;
pub mod replay;
pub mod response;
pub mod retention;
pub mod risk_scoring;
pub mod scale;
pub mod scheduler;
#[cfg(test)]
mod scheduler_pdf_tests;
pub mod search;
pub mod servicenow;
pub mod siem;
pub mod splunk;
pub(crate) mod stats;
pub mod storage;
pub mod streaming;
pub mod telemetry;
pub mod templates;
pub mod tenant;
mod text;
pub mod timeline;
pub mod timeseries;
mod timespan;
pub mod trend_forecast;
pub mod watchdog;
pub mod webhook;
mod xlsx;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use thiserror::Error;
use uuid::Uuid;

/// Errors during audit operations.
#[derive(Debug, Error)]
pub enum AuditError {
    #[error("Record not found: {0}")]
    RecordNotFound(Uuid),

    #[error("Invalid record: {0}")]
    InvalidRecord(String),

    #[error("Storage error: {0}")]
    StorageError(String),

    #[error("Tamper detected: {0}")]
    TamperDetected(String),

    #[error("IO error: {0}")]
    IoError(#[from] std::io::Error),

    #[error("Serialization error: {0}")]
    SerializationError(#[from] serde_json::Error),

    #[error("Export error: {0}")]
    ExportError(String),

    #[error("Query error: {0}")]
    QueryError(String),

    #[error("Database error: {0}")]
    DatabaseError(#[from] oxisql_core::OxiSqlError),
}

/// Result type for audit operations.
pub type AuditResult<T> = Result<T, AuditError>;

/// An audit record for a legal decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditRecord {
    /// Unique identifier for this record
    pub id: Uuid,
    /// Timestamp of the decision
    pub timestamp: DateTime<Utc>,
    /// Type of event
    pub event_type: EventType,
    /// Actor who triggered the decision (system, user ID, etc.)
    pub actor: Actor,
    /// The statute that was applied
    pub statute_id: String,
    /// Entity the decision was made about
    pub subject_id: Uuid,
    /// The input context (attributes, parameters)
    pub context: DecisionContext,
    /// The result of the decision
    pub result: DecisionResult,
    /// Hash of previous record (for chain integrity)
    pub previous_hash: Option<String>,
    /// Hash of this record
    pub record_hash: String,
}

impl AuditRecord {
    /// Creates a new audit record.
    pub fn new(
        event_type: EventType,
        actor: Actor,
        statute_id: String,
        subject_id: Uuid,
        context: DecisionContext,
        result: DecisionResult,
        previous_hash: Option<String>,
    ) -> Self {
        let mut record = Self {
            id: Uuid::new_v4(),
            timestamp: Utc::now(),
            event_type,
            actor,
            statute_id,
            subject_id,
            context,
            result,
            previous_hash,
            record_hash: String::new(),
        };
        record.record_hash = record.compute_hash();
        record
    }

    /// Computes the current-format hash of this record (see [`chain`]).
    ///
    /// A record that cannot be canonically encoded gets an empty hash, which
    /// never verifies; [`AuditRecord::try_relink`] reports the error.
    fn compute_hash(&self) -> String {
        match chain::compute_record_hash(self) {
            Ok(hash) => hash,
            Err(e) => {
                tracing::error!(record = %self.id, error = %e, "record hash not computable");
                String::new()
            }
        }
    }

    /// Verifies the hash of this record: `true` exactly when `record_hash`
    /// is a current-format digest (`sha256:<hex>`) of every field of the
    /// record.
    ///
    /// Records written by 0.1.6 carry a non-cryptographic hash and answer
    /// `false` here (0.1.6 answered `true`); check them read-only with
    /// [`AuditRecord::verify_legacy_v016`]. [`AuditRecord::try_verify`] says
    /// why a record does not verify.
    pub fn verify(&self) -> bool {
        chain::verify_record(self).is_ok()
    }

    /// Verifies the hash of this record, with the reason when it does not
    /// verify (see [`chain::verify_record`]).
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for a hash that does not match; an
    /// [`AuditError::InvalidRecord`] with [`AuditError::is_legacy_hash`] for
    /// a 0.1.6 hash; [`AuditError::InvalidRecord`] for an unrecognised hash.
    pub fn try_verify(&self) -> AuditResult<()> {
        chain::verify_record(self)
    }

    /// Read-only check of a hash written by 0.1.6. NOT tamper-proof: see
    /// [`chain::legacy_v016_hash_matches`].
    ///
    /// # Errors
    ///
    /// As [`chain::legacy_v016_hash_matches`].
    pub fn verify_legacy_v016(&self) -> AuditResult<bool> {
        chain::legacy_v016_hash_matches(self)
    }

    /// Re-links this record onto the given previous hash and recomputes its
    /// record hash.
    ///
    /// This is for callers outside the default [`AuditTrail::record`] path that
    /// need to (re-)insert a record into a hash chain — for example the
    /// per-tenant chains maintained by [`crate::tenant`], or chain re-anchoring
    /// after a retention purge. A record that cannot be hashed is left with an
    /// empty hash that never verifies; use [`AuditRecord::try_relink`] to see
    /// the error.
    pub fn relink(&mut self, previous_hash: Option<String>) {
        self.previous_hash = previous_hash;
        self.record_hash = self.compute_hash();
    }

    /// [`AuditRecord::relink`] that reports a record that cannot be hashed.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the record cannot be canonically
    /// encoded; the record is then left with an empty hash.
    pub fn try_relink(&mut self, previous_hash: Option<String>) -> AuditResult<()> {
        self.previous_hash = previous_hash;
        match chain::compute_record_hash(self) {
            Ok(hash) => {
                self.record_hash = hash;
                Ok(())
            }
            Err(e) => {
                self.record_hash = String::new();
                Err(e)
            }
        }
    }
}

/// Type of audit event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EventType {
    /// Automatic decision by the system
    AutomaticDecision,
    /// Decision requiring human review
    DiscretionaryReview,
    /// Human override of automatic decision
    HumanOverride,
    /// Appeal or review request
    Appeal,
    /// Statute was modified
    StatuteModified,
    /// Simulation run
    SimulationRun,
}

/// Actor who triggered the event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Actor {
    /// Automated system
    System { component: String },
    /// Human user
    User { user_id: String, role: String },
    /// External system
    External { system_id: String },
}

/// Context for a decision.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DecisionContext {
    /// Input attributes used in the decision
    pub attributes: HashMap<String, String>,
    /// Additional metadata
    pub metadata: HashMap<String, String>,
    /// Conditions that were evaluated
    pub evaluated_conditions: Vec<EvaluatedCondition>,
}

/// A condition that was evaluated.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvaluatedCondition {
    /// Description of the condition
    pub description: String,
    /// Result of evaluation
    pub result: bool,
    /// Input value used
    pub input_value: Option<String>,
    /// Threshold/expected value
    pub threshold: Option<String>,
}

/// Result of a decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum DecisionResult {
    /// Deterministic result
    Deterministic {
        effect_applied: String,
        parameters: HashMap<String, String>,
    },
    /// Requires discretion
    RequiresDiscretion {
        issue: String,
        narrative_hint: Option<String>,
        assigned_to: Option<String>,
    },
    /// Void due to logical error
    Void { reason: String },
    /// Overridden by human
    Overridden {
        original_result: Box<DecisionResult>,
        new_result: Box<DecisionResult>,
        justification: String,
    },
}

/// Audit trail storage.
pub struct AuditTrail {
    storage: Box<dyn storage::AuditStorage>,
}

impl AuditTrail {
    /// Creates a new audit trail with in-memory storage.
    pub fn new() -> Self {
        Self {
            storage: Box::new(storage::memory::MemoryStorage::new()),
        }
    }

    /// Creates a new audit trail with custom storage.
    pub fn with_storage(storage: Box<dyn storage::AuditStorage>) -> Self {
        Self { storage }
    }

    /// Creates a new audit trail with JSONL file storage.
    pub fn with_jsonl_file<P: AsRef<std::path::Path>>(path: P) -> AuditResult<Self> {
        Ok(Self {
            storage: Box::new(storage::jsonl::JsonlStorage::new(path)?),
        })
    }

    /// Creates a new audit trail with SQLite storage.
    pub fn with_sqlite<P: AsRef<std::path::Path>>(path: P) -> AuditResult<Self> {
        Ok(Self {
            storage: Box::new(storage::sqlite::SqliteStorage::new(path)?),
        })
    }

    /// Creates a new audit trail with append-only log storage.
    pub fn with_append_only<P: AsRef<std::path::Path>>(path: P) -> AuditResult<Self> {
        Ok(Self {
            storage: Box::new(storage::append_only::AppendOnlyStorage::new(path)?),
        })
    }

    /// Creates a new audit trail with append-only log storage and rotation.
    pub fn with_append_only_rotation<P: AsRef<std::path::Path>>(
        path: P,
        max_size_bytes: u64,
    ) -> AuditResult<Self> {
        Ok(Self {
            storage: Box::new(storage::append_only::AppendOnlyStorage::with_rotation(
                path,
                max_size_bytes,
            )?),
        })
    }

    /// Creates a new audit trail with encrypted in-memory storage.
    pub fn with_encrypted_memory(key: encryption::EncryptionKey) -> Self {
        Self {
            storage: Box::new(storage::encrypted::EncryptedStorage::new(key)),
        }
    }

    /// Creates a new audit trail with cached storage.
    pub fn with_cached_storage(
        storage: Box<dyn storage::AuditStorage>,
        config: storage::cached::CacheConfig,
    ) -> Self {
        Self {
            storage: Box::new(storage::cached::CachedStorage::new(storage, config)),
        }
    }

    /// Records a new decision.
    ///
    /// The record is linked onto the storage's current chain head and stored
    /// in one step ([`storage::AuditStorage::append_linked`]): the storage
    /// back ends of this crate do this atomically (a transaction, or a file
    /// lock), so a crash or a concurrent writer cannot leave a stored record
    /// without its head or two records on the same predecessor.
    pub fn record(&mut self, record: AuditRecord) -> AuditResult<Uuid> {
        let stored = self.storage.append_linked(record)?;
        tracing::info!("Audit record created: {}", stored.id);
        Ok(stored.id)
    }

    /// Gets a record by ID.
    pub fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.storage.get(id)
    }

    /// Queries records by statute ID.
    pub fn query_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        self.storage.get_by_statute(statute_id)
    }

    /// Queries records by subject ID.
    pub fn query_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.storage.get_by_subject(subject_id)
    }

    /// Queries records within a time range.
    pub fn query_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.storage.get_by_time_range(start, end)
    }

    /// Queries records using a query builder.
    pub fn query(&self, query: &query::QueryBuilder) -> AuditResult<Vec<AuditRecord>> {
        let all_records = self.storage.get_all()?;
        Ok(query.execute(&all_records))
    }

    /// Verifies the integrity of the entire audit trail.
    ///
    /// Checks every record's hash (current format only, see [`chain`]), every
    /// link, that the storage's recorded head is the last record, and that
    /// the storage reports no unreadable entries
    /// ([`storage::AuditStorage::storage_faults`]). Returns `Ok(true)` or an
    /// error; never `Ok(false)`.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for a changed, removed, inserted or
    /// reordered record, a head that is not the last record, or unreadable
    /// entries; an [`AuditError::InvalidRecord`] with
    /// [`AuditError::is_legacy_hash`] for a trail that still contains records
    /// written by 0.1.6 (use [`AuditTrail::verify_integrity_legacy_v016`] and
    /// [`AuditTrail::migrate_chain_into`]).
    pub fn verify_integrity(&self) -> AuditResult<bool> {
        self.check_storage_faults()?;
        let records = self.storage.get_all()?;
        let report = chain::verify_chain(&records)?;
        self.check_head(report.head.as_deref())?;
        Ok(true)
    }

    /// Read-only verification of a trail that may begin with records written
    /// by 0.1.6. The legacy part is NOT tamper-proof (see [`chain`]); the
    /// report says how many records that concerns.
    ///
    /// # Errors
    ///
    /// As [`chain::verify_chain_legacy_v016`], plus the storage checks of
    /// [`AuditTrail::verify_integrity`].
    pub fn verify_integrity_legacy_v016(&self) -> AuditResult<chain::LegacyChainReport> {
        self.check_storage_faults()?;
        let records = self.storage.get_all()?;
        let report = chain::verify_chain_legacy_v016(&records)?;
        self.check_head(report.head.as_deref())?;
        Ok(report)
    }

    /// Re-seals this trail into `target` (which must be empty) in the current
    /// format, after verifying it with
    /// [`AuditTrail::verify_integrity_legacy_v016`]. This trail is not
    /// changed. See [`chain::migrate_chain`]; for a JSONL file in place, see
    /// [`storage::jsonl::migrate_jsonl_file`].
    ///
    /// # Errors
    ///
    /// The verification errors, [`AuditError::StorageError`] when `target`
    /// is not empty, and the storage errors of `target`.
    pub fn migrate_chain_into(
        &self,
        target: &mut AuditTrail,
    ) -> AuditResult<chain::ChainMigrationReport> {
        self.check_storage_faults()?;
        if target.try_count()? != 0 {
            return Err(AuditError::StorageError(
                "migration target must be an empty trail".to_string(),
            ));
        }
        let records = self.storage.get_all()?;
        let migration = chain::migrate_chain(&records)?;
        for record in migration.records {
            let expected = record.record_hash.clone();
            let stored = target.storage.append_linked(record)?;
            if stored.record_hash != expected {
                return Err(AuditError::StorageError(format!(
                    "migration target re-linked record {} differently",
                    stored.id
                )));
            }
        }
        Ok(migration.report)
    }

    fn check_storage_faults(&self) -> AuditResult<()> {
        let faults = self.storage.storage_faults()?;
        if faults.is_empty() {
            return Ok(());
        }
        let listed: Vec<String> = faults.iter().map(ToString::to_string).collect();
        Err(AuditError::TamperDetected(format!(
            "storage holds {} unreadable entr{}: {}",
            faults.len(),
            if faults.len() == 1 { "y" } else { "ies" },
            listed.join("; ")
        )))
    }

    fn check_head(&self, last: Option<&str>) -> AuditResult<()> {
        match (self.storage.get_last_hash()?, last) {
            (Some(head), Some(last)) if head != last => Err(AuditError::TamperDetected(format!(
                "chain head {head} is not the last record ({last})"
            ))),
            (Some(head), None) => Err(AuditError::TamperDetected(format!(
                "chain head {head} recorded but the trail is empty"
            ))),
            _ => Ok(()),
        }
    }

    /// [`AuditTrail::verify_integrity`] with the record hashes recomputed on
    /// all processors.
    ///
    /// # Errors
    ///
    /// As [`AuditTrail::verify_integrity`], except that a record of 0.1.6 is
    /// reported as [`AuditError::TamperDetected`] too.
    pub fn verify_integrity_parallel(&self) -> AuditResult<bool> {
        self.check_storage_faults()?;
        let records = self.storage.get_all()?;
        let verifier = integrity::parallel::ParallelVerifier::new();
        verifier.verify(&records)?;
        self.check_head(records.last().map(|r| r.record_hash.as_str()))?;
        Ok(true)
    }

    /// Verifies integrity using sampling for quick checks on large datasets.
    ///
    /// `sample_rate` should be between 0.0 and 1.0, where 1.0 means verify all records.
    /// The storage faults and the chain head are checked at every rate.
    ///
    /// # Errors
    ///
    /// As [`AuditTrail::verify_integrity_parallel`], for the records drawn.
    pub fn verify_integrity_sampled(&self, sample_rate: f64) -> AuditResult<bool> {
        self.check_storage_faults()?;
        let records = self.storage.get_all()?;
        let verifier = integrity::parallel::SamplingVerifier::new(sample_rate);
        verifier.verify_sample(&records)?;
        self.check_head(records.last().map(|r| r.record_hash.as_str()))?;
        Ok(true)
    }

    /// Returns the total number of records.
    ///
    /// A storage error is logged (`tracing::error!`) and reported as `0`
    /// here; use [`AuditTrail::try_count`], which returns it.
    #[deprecated(since = "0.1.7", note = "hides storage errors as 0; use `try_count`")]
    pub fn count(&self) -> usize {
        match self.storage.count() {
            Ok(n) => n,
            Err(e) => {
                tracing::error!("audit trail count failed: {e}");
                0
            }
        }
    }

    /// Returns the total number of records, or the storage error.
    ///
    /// # Errors
    ///
    /// The error of the storage back end.
    pub fn try_count(&self) -> AuditResult<usize> {
        self.storage.count()
    }

    /// Generates a compliance report.
    pub fn generate_report(&self) -> AuditResult<ComplianceReport> {
        let records = self.storage.get_all()?;
        Ok(ComplianceReport::of_records(
            &records,
            self.verify_integrity().is_ok(),
            Utc::now(),
        ))
    }

    /// Every record in chain order.
    pub(crate) fn all_records(&self) -> AuditResult<Vec<AuditRecord>> {
        self.storage.get_all()
    }

    /// Exports all records to CSV format.
    pub fn export_csv<W: std::io::Write>(&self, writer: &mut W) -> AuditResult<()> {
        let records = self.storage.get_all()?;
        export::to_csv(&records, writer)
    }

    /// Exports all records to JSON-LD format.
    pub fn export_jsonld(&self) -> AuditResult<serde_json::Value> {
        let records = self.storage.get_all()?;
        export::to_jsonld(&records)
    }

    /// Exports all records to JSON format.
    pub fn export_json(&self) -> AuditResult<serde_json::Value> {
        let records = self.storage.get_all()?;
        export::to_json(&records)
    }

    /// Exports all records to Excel format.
    pub fn export_excel<P: AsRef<std::path::Path>>(&self, path: P) -> AuditResult<()> {
        let records = self.storage.get_all()?;
        export::to_excel(&records, path)
    }

    /// Exports compliance report to PDF format.
    ///
    /// Requires the `pdf` cargo feature of legalis-audit (Pure Rust
    /// rendering through `fop-render`). Without it this returns
    /// [`AuditError::ExportError`] naming the feature and writes nothing;
    /// a [`scheduler::ReportScheduler`] schedule in
    /// [`scheduler::ReportFormat::Pdf`] fails the same way.
    pub fn export_pdf<P: AsRef<std::path::Path>>(&self, path: P, title: &str) -> AuditResult<()> {
        let records = self.storage.get_all()?;
        let report = self.generate_report()?;
        export::to_pdf(&records, &report, path, title)
    }

    /// Exports compliance report to HTML format.
    pub fn export_html(&self, title: &str) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let report = self.generate_report()?;
        export::to_html(&records, &report, title)
    }

    /// Analyzes decision patterns in the audit trail.
    pub fn analyze_patterns(&self) -> AuditResult<analysis::DecisionAnalysis> {
        let records = self.storage.get_all()?;
        Ok(analysis::DecisionAnalyzer::analyze(&records))
    }

    /// Generates AI-powered audit insights: stream anomalies, outcome
    /// predictions, prioritized findings, root-cause analyses, and remediation
    /// recommendations. See [`insights::InsightsEngine`].
    pub fn generate_insights(&self) -> AuditResult<insights::InsightsReport> {
        let records = self.storage.get_all()?;
        insights::InsightsEngine::new().analyze(&records)
    }

    /// Builds a scalable inverted [`scale::AuditIndex`] over the whole trail.
    ///
    /// Build the index once and reuse it with [`scale::QueryAccelerator`] (or a
    /// [`scale::ScaleEngine`]) for fast, repeated filtered queries instead of
    /// re-scanning every record.
    pub fn build_scale_index(&self) -> AuditResult<scale::AuditIndex> {
        let records = self.storage.get_all()?;
        Ok(scale::AuditIndex::from_records(&records))
    }

    /// Produces a quantum-proof [`quantum::HybridProof`] over the whole trail,
    /// binding it with both the classical Merkle root and a post-quantum hash
    /// chain head signed by a hash-based [`quantum::MerkleSignatureScheme`].
    ///
    /// Each call consumes one one-time leaf of the engine's signing key; rotate
    /// the key before exhaustion. See [`quantum::QuantumIntegrityEngine`].
    ///
    /// That signature scheme is this crate's own. For a standardised one, see
    /// [`AuditTrail::quantum_seal_signed`].
    pub fn quantum_seal(
        &self,
        engine: &mut quantum::QuantumIntegrityEngine,
    ) -> AuditResult<quantum::HybridProof> {
        let records = self.storage.get_all()?;
        engine.seal(&records)
    }

    /// Signs the whole trail with `signer`, a post-quantum key of
    /// `legalis_crypto::sign` (SLH-DSA, ML-DSA or a hybrid). See
    /// [`quantum::SignedHybridProof`].
    ///
    /// # Errors
    ///
    /// The errors of [`quantum::SignedHybridProof::sign`] and of the storage.
    pub fn quantum_seal_signed(
        &self,
        algorithm: quantum::PqHashAlgorithm,
        signer: &dyn legalis_crypto::sign::Signer,
    ) -> AuditResult<quantum::SignedHybridProof> {
        let records = self.storage.get_all()?;
        quantum::SignedHybridProof::sign(&records, algorithm, signer)
    }

    /// Runs one autonomous-compliance cycle over the whole trail: self-monitor
    /// against invariants, forecast compliance drift, assess risk, adapt the
    /// audit policy, plan/apply remediation, and emit a (chained) attestation.
    /// See [`autonomous::AutonomousComplianceEngine`].
    pub fn run_autonomous_cycle(
        &self,
        engine: &mut autonomous::AutonomousComplianceEngine,
    ) -> AuditResult<autonomous::AutonomousCycleReport> {
        let records = self.storage.get_all()?;
        engine.run(&records)
    }

    /// Evaluates the trail against a set of compliance invariants, returning a
    /// [`autonomous::MonitorReport`] of any violations. See
    /// [`autonomous::ComplianceMonitor`].
    pub fn monitor_compliance(
        &self,
        monitor: &autonomous::ComplianceMonitor,
    ) -> AuditResult<autonomous::MonitorReport> {
        let records = self.storage.get_all()?;
        Ok(monitor.evaluate(&records))
    }

    /// Forecasts compliance drift (override / void / discretion rates) from the
    /// trail's history. See [`autonomous::ComplianceForecaster`].
    pub fn forecast_compliance_drift(
        &self,
        forecaster: &autonomous::ComplianceForecaster,
    ) -> AuditResult<autonomous::DriftReport> {
        let records = self.storage.get_all()?;
        Ok(forecaster.forecast(&records))
    }

    /// Produces a continuous-compliance attestation over the whole trail. See
    /// [`autonomous::AttestationEngine`].
    pub fn attest_compliance(
        &self,
        engine: &mut autonomous::AttestationEngine,
        window: chrono::Duration,
    ) -> AuditResult<autonomous::ComplianceAttestation> {
        let records = self.storage.get_all()?;
        engine.attest_window(&records, window)
    }

    /// Evaluates the trail's demonstrable audit capabilities against multiple
    /// jurisdictions' required international standards. See
    /// [`federation::MultiJurisdictionEvaluator`].
    pub fn evaluate_multi_jurisdiction(
        &self,
        evaluator: &federation::MultiJurisdictionEvaluator,
    ) -> AuditResult<federation::MultiJurisdictionReport> {
        let records = self.storage.get_all()?;
        Ok(evaluator.evaluate_records(&records))
    }

    /// Generates a distribution report for a specific dimension.
    pub fn distribution_report(
        &self,
        dimension: &str,
    ) -> AuditResult<analysis::DistributionReport> {
        let records = self.storage.get_all()?;
        Ok(analysis::DecisionAnalyzer::distribution_report(
            &records, dimension,
        ))
    }

    /// Detects volume anomalies in the audit trail.
    pub fn detect_volume_anomalies(
        &self,
        threshold: f64,
    ) -> AuditResult<Vec<analysis::VolumeAnomaly>> {
        let records = self.storage.get_all()?;
        Ok(analysis::AnomalyDetector::detect_volume_spikes(
            &records, threshold,
        ))
    }

    /// Detects override anomalies in the audit trail.
    pub fn detect_override_anomalies(&self) -> AuditResult<Vec<analysis::OverrideAnomaly>> {
        let records = self.storage.get_all()?;
        Ok(analysis::AnomalyDetector::detect_override_anomalies(
            &records,
        ))
    }

    /// Reconstructs the audit trail state at a specific point in time.
    pub fn reconstruct_at(
        &self,
        point_in_time: DateTime<Utc>,
    ) -> AuditResult<replay::TimelineState> {
        let records = self.storage.get_all()?;
        Ok(replay::DecisionReplayer::reconstruct_at_time(
            &records,
            point_in_time,
        ))
    }

    /// Gets the complete history for a specific subject.
    pub fn subject_history(&self, subject_id: Uuid) -> AuditResult<replay::SubjectHistory> {
        let records = self.storage.get_all()?;
        replay::DecisionReplayer::subject_history(&records, subject_id)
    }

    /// Gets the complete history for a specific statute.
    pub fn statute_history(&self, statute_id: &str) -> AuditResult<replay::StatuteHistory> {
        let records = self.storage.get_all()?;
        replay::DecisionReplayer::statute_history(&records, statute_id)
    }

    /// Compares the audit trail between two points in time.
    pub fn compare_timepoints(
        &self,
        time1: DateTime<Utc>,
        time2: DateTime<Utc>,
    ) -> AuditResult<replay::TimelineComparison> {
        let records = self.storage.get_all()?;
        Ok(replay::DecisionReplayer::compare_timepoints(
            &records, time1, time2,
        ))
    }

    /// Applies a retention policy to identify records to delete.
    pub fn apply_retention_policy(
        &self,
        policy: &retention::RetentionPolicy,
    ) -> AuditResult<Vec<AuditRecord>> {
        let records = self.storage.get_all()?;
        Ok(policy.records_to_delete(&records))
    }

    /// Exports all data for a subject (GDPR Article 15).
    pub fn export_subject_data(
        &self,
        subject_id: Uuid,
    ) -> AuditResult<retention::SubjectDataExport> {
        let records = self.storage.get_all()?;
        Ok(retention::DataSubjectAccessRequest::export_subject_data(
            &records, subject_id,
        ))
    }

    /// Generates an explanation for a specific decision (GDPR Article 22).
    pub fn explain_decision(&self, record_id: Uuid) -> AuditResult<retention::DecisionExplanation> {
        let record = self.get(record_id)?;
        Ok(retention::DecisionExplanation::generate(&record))
    }

    /// Builds a Merkle tree for efficient verification.
    pub fn build_merkle_tree(&self) -> AuditResult<integrity::MerkleTree> {
        let records = self.storage.get_all()?;
        Ok(integrity::MerkleTree::from_records(&records))
    }

    /// Generates a Merkle proof for a specific record.
    pub fn generate_merkle_proof(
        &self,
        record_id: Uuid,
    ) -> AuditResult<Option<integrity::MerkleProof>> {
        let tree = self.build_merkle_tree()?;
        Ok(tree.generate_proof(record_id))
    }

    /// Verifies a Merkle proof.
    pub fn verify_merkle_proof(&self, proof: &integrity::MerkleProof) -> AuditResult<bool> {
        let tree = self.build_merkle_tree()?;
        Ok(tree.verify_proof(proof))
    }

    /// Archives records that match the policy.
    pub fn archive_records(
        &self,
        policy: &archival::ArchivePolicy,
        archive_dir: &std::path::Path,
    ) -> AuditResult<archival::ArchiveMetadata> {
        let records = self.storage.get_all()?;
        let mut manager = archival::ArchiveManager::new(archive_dir, policy.clone())?;
        manager.archive_records(&records)
    }

    /// [`AuditTrail::export_regulatory`] with the organisation's statements,
    /// which the GDPR and SOX formats need.
    pub fn export_regulatory_with_profile(
        &self,
        config: &regulator::ExportConfig,
        profile: &regulator::OrganisationProfile,
    ) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let report = self.generate_report()?;
        regulator::RegulatoryExporter::export_with_profile(&records, config, &report, profile)
    }

    /// Exports audit trail for regulatory compliance.
    pub fn export_regulatory(&self, config: &regulator::ExportConfig) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let report = self.generate_report()?;
        regulator::RegulatoryExporter::export(&records, config, &report)
    }

    /// Exports all records to SIEM format.
    pub fn export_siem(&self, format: siem::SiemFormat) -> AuditResult<Vec<String>> {
        let records = self.storage.get_all()?;
        let exporter = siem::SiemExporter::with_format(format);
        exporter.export_records(&records)
    }

    /// Exports a single record to SIEM format.
    pub fn export_record_siem(
        &self,
        record_id: Uuid,
        format: siem::SiemFormat,
    ) -> AuditResult<String> {
        let record = self.get(record_id)?;
        let exporter = siem::SiemExporter::with_format(format);
        exporter.export_record(&record)
    }

    /// Exports all records to Elasticsearch bulk API format.
    pub fn export_elasticsearch_bulk(
        &self,
        config: elasticsearch::ElasticsearchConfig,
    ) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let exporter = elasticsearch::ElasticsearchExporter::new(config);
        exporter.export_bulk(&records)
    }

    /// Exports all records to Elasticsearch NDJSON format.
    pub fn export_elasticsearch_ndjson(
        &self,
        config: elasticsearch::ElasticsearchConfig,
    ) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let exporter = elasticsearch::ElasticsearchExporter::new(config);
        exporter.export_ndjson(&records)
    }

    /// Executes an aggregate query on the audit trail.
    pub fn aggregate(
        &self,
        query: &aggregate::AggregateQuery,
    ) -> AuditResult<aggregate::AggregationResult> {
        let records = self.storage.get_all()?;
        query.execute(&records)
    }

    /// Generates a month-over-month comparison report.
    pub fn month_over_month_report(
        &self,
        reference_date: DateTime<Utc>,
    ) -> AuditResult<comparison::ComparisonReport> {
        let records = self.storage.get_all()?;
        comparison::ComparisonGenerator::month_over_month(&records, reference_date)
    }

    /// Generates a year-over-year comparison report.
    pub fn year_over_year_report(
        &self,
        reference_date: DateTime<Utc>,
    ) -> AuditResult<comparison::ComparisonReport> {
        let records = self.storage.get_all()?;
        comparison::ComparisonGenerator::year_over_year(&records, reference_date)
    }

    /// Executes a time-series query on the audit trail.
    pub fn timeseries(
        &self,
        query: &timeseries::TimeSeriesQuery,
    ) -> AuditResult<timeseries::TimeSeries> {
        let records = self.storage.get_all()?;
        query.execute(&records)
    }

    /// Searches audit records using full-text search.
    pub fn search(&self, query: &search::SearchQuery) -> AuditResult<Vec<search::SearchResult>> {
        let records = self.storage.get_all()?;
        query.execute(&records)
    }

    /// Reconstructs a chronological timeline from audit records.
    pub fn reconstruct_timeline(&self, title: String) -> AuditResult<timeline::Timeline> {
        let records = self.storage.get_all()?;
        timeline::TimelineReconstructor::reconstruct_chronological(&records, title)
    }

    /// Reconstructs a timeline for a specific subject.
    pub fn reconstruct_subject_timeline(
        &self,
        subject_id: Uuid,
    ) -> AuditResult<timeline::Timeline> {
        let records = self.storage.get_all()?;
        timeline::TimelineReconstructor::reconstruct_subject(&records, subject_id)
    }

    /// Exports all records to Splunk HEC format.
    pub fn export_splunk(&self, config: splunk::SplunkConfig) -> AuditResult<Vec<String>> {
        let records = self.storage.get_all()?;
        let exporter = splunk::SplunkExporter::new(config);
        exporter.export_records(&records)
    }

    /// Exports a single record to Splunk HEC format.
    pub fn export_record_splunk(
        &self,
        record_id: Uuid,
        config: splunk::SplunkConfig,
    ) -> AuditResult<String> {
        let record = self.get(record_id)?;
        let exporter = splunk::SplunkExporter::new(config);
        exporter.export_record(&record)
    }

    /// Exports all records to Datadog log format.
    pub fn export_datadog_logs(&self, config: datadog::DatadogConfig) -> AuditResult<Vec<String>> {
        let records = self.storage.get_all()?;
        let exporter = datadog::DatadogExporter::new(config);
        exporter.export_logs(&records)
    }

    /// Exports a single record to Datadog log format.
    pub fn export_record_datadog_log(
        &self,
        record_id: Uuid,
        config: datadog::DatadogConfig,
    ) -> AuditResult<String> {
        let record = self.get(record_id)?;
        let exporter = datadog::DatadogExporter::new(config);
        exporter.export_log(&record)
    }

    /// Exports all records to New Relic events format.
    pub fn export_newrelic_events(&self, config: newrelic::NewRelicConfig) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let exporter = newrelic::NewRelicExporter::new(config);
        exporter.export_events(&records)
    }

    /// Exports all records to New Relic logs format.
    pub fn export_newrelic_logs(&self, config: newrelic::NewRelicConfig) -> AuditResult<String> {
        let records = self.storage.get_all()?;
        let exporter = newrelic::NewRelicExporter::new(config);
        exporter.export_logs(&records)
    }

    /// Exports a single record to ServiceNow incident format.
    pub fn export_servicenow_incident(
        &self,
        record_id: Uuid,
        config: servicenow::ServiceNowConfig,
        severity: servicenow::IncidentSeverity,
    ) -> AuditResult<String> {
        let record = self.get(record_id)?;
        let exporter = servicenow::ServiceNowExporter::new(config);
        exporter.export_incident(&record, severity)
    }

    /// Exports all records to ServiceNow table entries format.
    pub fn export_servicenow_table_entries(
        &self,
        config: servicenow::ServiceNowConfig,
    ) -> AuditResult<Vec<String>> {
        let records = self.storage.get_all()?;
        let exporter = servicenow::ServiceNowExporter::new(config);
        exporter.export_table_entries(&records)
    }

    /// Exports a single record to Jira issue format.
    pub fn export_jira_issue(
        &self,
        record_id: Uuid,
        config: jira::JiraConfig,
        priority: jira::IssuePriority,
    ) -> AuditResult<String> {
        let record = self.get(record_id)?;
        let exporter = jira::JiraExporter::new(config);
        exporter.export_issue(&record, priority)
    }

    /// Exports all records to Jira issues format.
    pub fn export_jira_issues(
        &self,
        config: jira::JiraConfig,
        priority: jira::IssuePriority,
    ) -> AuditResult<Vec<String>> {
        let records = self.storage.get_all()?;
        let exporter = jira::JiraExporter::new(config);
        exporter.export_issues(&records, priority)
    }
}

impl Default for AuditTrail {
    fn default() -> Self {
        Self::new()
    }
}

/// Compliance report.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComplianceReport {
    pub total_decisions: usize,
    pub automatic_decisions: usize,
    pub discretionary_decisions: usize,
    pub human_overrides: usize,
    pub integrity_verified: bool,
    pub generated_at: DateTime<Utc>,
}

impl ComplianceReport {
    /// Counts `records`; the caller states the integrity result.
    pub(crate) fn of_records(
        records: &[AuditRecord],
        integrity_verified: bool,
        generated_at: DateTime<Utc>,
    ) -> Self {
        let mut report = Self {
            total_decisions: records.len(),
            automatic_decisions: 0,
            discretionary_decisions: 0,
            human_overrides: 0,
            integrity_verified,
            generated_at,
        };
        for record in records {
            match record.result {
                DecisionResult::Deterministic { .. } => report.automatic_decisions += 1,
                DecisionResult::RequiresDiscretion { .. } => report.discretionary_decisions += 1,
                DecisionResult::Overridden { .. } => report.human_overrides += 1,
                DecisionResult::Void { .. } => {}
            }
        }
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_audit_record_creation() {
        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "test-statute".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );

        assert!(record.verify());
    }

    #[test]
    fn test_audit_trail() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "test-statute".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );

        let id = trail.record(record).unwrap();
        assert!(trail.get(id).is_ok());
        assert_eq!(trail.try_count().expect("count"), 1);
    }

    #[test]
    fn test_audit_integrity() {
        let mut trail = AuditTrail::new();

        for i in 0..5 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                format!("statute-{}", i),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            trail.record(record).unwrap();
        }

        assert!(trail.verify_integrity().unwrap());
    }

    #[test]
    fn test_compliance_report() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "test-statute".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let report = trail.generate_report().unwrap();
        assert_eq!(report.total_decisions, 1);
        assert_eq!(report.automatic_decisions, 1);
    }

    #[test]
    fn test_query_builder_integration() {
        let mut trail = AuditTrail::new();

        let subject_id = Uuid::new_v4();
        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::User {
                user_id: "user-123".to_string(),
                role: "admin".to_string(),
            },
            "statute-test".to_string(),
            subject_id,
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let query = query::QueryBuilder::new()
            .subject_id(subject_id)
            .actor(query::ActorFilter::AnyUser);
        let results = trail.query(&query).unwrap();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_export_csv() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "test-statute".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let mut output = Vec::new();
        trail.export_csv(&mut output).unwrap();
        let csv = String::from_utf8(output).unwrap();
        assert!(csv.contains("id,timestamp"));
    }

    #[test]
    fn test_export_jsonld() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "test-statute".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let jsonld = trail.export_jsonld().unwrap();
        assert!(jsonld.get("@context").is_some());
        assert!(jsonld.get("@graph").is_some());
    }

    #[test]
    fn test_analyze_patterns() {
        let mut trail = AuditTrail::new();

        for _ in 0..5 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                "statute-1".to_string(),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            trail.record(record).unwrap();
        }

        let analysis = trail.analyze_patterns().unwrap();
        assert_eq!(analysis.total_decisions, 5);
        assert!(analysis.by_statute.contains_key("statute-1"));
    }

    #[test]
    fn test_subject_history() {
        let mut trail = AuditTrail::new();
        let subject_id = Uuid::new_v4();

        for _ in 0..3 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                "statute-1".to_string(),
                subject_id,
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "test".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            trail.record(record).unwrap();
        }

        let history = trail.subject_history(subject_id).unwrap();
        assert_eq!(history.total_decisions, 3);
        assert_eq!(history.subject_id, subject_id);
    }

    #[test]
    fn test_retention_policy() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let policy = retention::RetentionPolicy::new(30);
        let to_delete = trail.apply_retention_policy(&policy).unwrap();
        // Fresh records should not be deleted
        assert_eq!(to_delete.len(), 0);
    }

    #[test]
    fn test_gdpr_export() {
        let mut trail = AuditTrail::new();
        let subject_id = Uuid::new_v4();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            subject_id,
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        trail.record(record).unwrap();

        let export = trail.export_subject_data(subject_id).unwrap();
        assert_eq!(export.total_records, 1);
        assert_eq!(export.subject_id, subject_id);
    }

    #[test]
    fn test_explain_decision() {
        let mut trail = AuditTrail::new();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );
        let id = trail.record(record).unwrap();

        let explanation = trail.explain_decision(id).unwrap();
        assert!(!explanation.explanation.is_empty());
        assert!(explanation.explanation.contains("statute-1"));
    }

    #[test]
    fn test_generate_insights() {
        let mut trail = AuditTrail::new();

        for i in 0..8 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "engine".to_string(),
                },
                format!("statute-{}", i % 2),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "approved".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            trail.record(record).unwrap();
        }

        let report = trail.generate_insights().unwrap();
        // The public wrapper must return an internally consistent report.
        assert_eq!(report.summary.total_findings, report.findings.len());
    }
}
