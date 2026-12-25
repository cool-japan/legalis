//! CLI audit logging.
//!
//! Records each invoked CLI operation to a tamper-evident, hash-chained audit
//! trail backed by `legalis-audit`'s JSONL storage. Every entry captures *who*
//! ran *what* command with which arguments, *when*, and the *outcome*
//! (success / failure / blocked-by-policy / blocked-by-compliance).
//!
//! The trail is the same primitive used for legal decision provenance, so CLI
//! operations land in a verifiable append-only log that can be queried and
//! integrity-checked later (see [`AuditLogger::verify_integrity`]).

use crate::paths;
use anyhow::{Context, Result};
use legalis_audit::chain::{ChainMigrationReport, LegacyChainReport};
use legalis_audit::storage::jsonl::{JsonlRepairReport, migrate_jsonl_file, repair_jsonl};
use legalis_audit::{
    Actor, AuditRecord, AuditTrail, DecisionContext, DecisionResult, EvaluatedCondition, EventType,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Synthetic statute id used to tag CLI-operation audit records.
const CLI_STATUTE_ID: &str = "legalis-cli/operation";

/// The outcome of a CLI operation, recorded in the audit trail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationOutcome {
    /// The command completed successfully.
    Success,
    /// The command ran but returned an error.
    Failure,
    /// The command was blocked by enterprise policy.
    BlockedByPolicy,
    /// The command was blocked by compliance mode.
    BlockedByCompliance,
}

impl OperationOutcome {
    fn label(self) -> &'static str {
        match self {
            OperationOutcome::Success => "success",
            OperationOutcome::Failure => "failure",
            OperationOutcome::BlockedByPolicy => "blocked_by_policy",
            OperationOutcome::BlockedByCompliance => "blocked_by_compliance",
        }
    }

    fn succeeded(self) -> bool {
        matches!(self, OperationOutcome::Success)
    }
}

/// A description of a CLI operation to be recorded.
#[derive(Debug, Clone)]
pub struct OperationEntry {
    /// The subcommand name, e.g. `publish`.
    pub command: String,
    /// The (sanitized) arguments.
    pub args: Vec<String>,
    /// Outcome of the operation.
    pub outcome: OperationOutcome,
    /// Optional free-form detail (e.g. an error message or policy rule).
    pub detail: Option<String>,
}

impl OperationEntry {
    /// Creates a new operation entry.
    pub fn new(command: impl Into<String>, args: Vec<String>, outcome: OperationOutcome) -> Self {
        Self {
            command: command.into(),
            args,
            outcome,
            detail: None,
        }
    }

    /// Attaches a detail string (builder style).
    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

/// Audit logger that appends CLI operations to a hash-chained JSONL trail.
pub struct AuditLogger {
    trail: AuditTrail,
    path: PathBuf,
    actor_id: String,
}

impl AuditLogger {
    /// Opens the default CLI audit trail (JSONL under the data directory).
    pub fn open() -> Result<Self> {
        let path = paths::audit_log_path()?;
        Self::open_at(path)
    }

    /// Opens (or creates) an audit trail at a specific JSONL path.
    pub fn open_at(path: impl Into<PathBuf>) -> Result<Self> {
        let path = path.into();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("Failed to create audit log directory: {}", parent.display())
            })?;
        }
        let trail = AuditTrail::with_jsonl_file(&path)
            .with_context(|| format!("Failed to open audit log: {}", path.display()))?;
        let actor_id = current_user();
        Ok(Self {
            trail,
            path,
            actor_id,
        })
    }

    /// Overrides the actor id (defaults to the current OS user).
    pub fn with_actor(mut self, actor_id: impl Into<String>) -> Self {
        self.actor_id = actor_id.into();
        self
    }

    /// The on-disk path of the audit trail.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records a CLI operation, returning the new record's id.
    pub fn record(&mut self, entry: &OperationEntry) -> Result<Uuid> {
        let context = self.build_context(entry);
        let result = self.build_result(entry);
        // `AuditTrail::record` re-links the record into the storage's hash chain,
        // so we pass `None` as the previous hash and let the trail finalize it.
        let record = AuditRecord::new(
            EventType::SimulationRun,
            Actor::User {
                user_id: self.actor_id.clone(),
                role: "cli-operator".to_string(),
            },
            CLI_STATUTE_ID.to_string(),
            self.subject_for(&entry.command),
            context,
            result,
            None,
        );
        let id = self
            .trail
            .record(record)
            .context("Failed to append audit record")?;
        Ok(id)
    }

    /// Convenience: record a successful operation.
    pub fn record_success(&mut self, command: &str, args: &[String]) -> Result<Uuid> {
        self.record(&OperationEntry::new(
            command,
            args.to_vec(),
            OperationOutcome::Success,
        ))
    }

    /// Convenience: record a failed operation with a message.
    pub fn record_failure(
        &mut self,
        command: &str,
        args: &[String],
        message: &str,
    ) -> Result<Uuid> {
        self.record(
            &OperationEntry::new(command, args.to_vec(), OperationOutcome::Failure)
                .with_detail(message),
        )
    }

    /// Returns the total number of recorded operations, 0 when the log cannot
    /// be read. Use [`AuditLogger::try_count`] to see the error.
    pub fn count(&self) -> usize {
        self.try_count().unwrap_or(0)
    }

    /// Returns the total number of recorded operations.
    ///
    /// # Errors
    ///
    /// When the log cannot be read.
    pub fn try_count(&self) -> Result<usize> {
        self.trail
            .try_count()
            .context("Failed to count audit records")
    }

    /// Returns all CLI-operation records, most useful for inspection/tests.
    pub fn all_operations(&self) -> Result<Vec<AuditRecord>> {
        self.trail
            .query_by_statute(CLI_STATUTE_ID)
            .context("Failed to query audit records")
    }

    /// Verifies the whole log: every line is readable, every record's hash
    /// is right, and every record is linked to the one before it.
    ///
    /// Never returns `Ok(false)`: a log that does not verify is an error
    /// that names the reason.
    ///
    /// # Errors
    ///
    /// When a record was changed, inserted or reordered, when one before the
    /// last was removed (a log whose newest records were cut off is a valid
    /// shorter chain: compare its last `record_hash` with a copy kept
    /// elsewhere), when a line is unreadable, and when the log still holds records written by
    /// release 0.1.6, whose hash is not cryptographic (see
    /// [`AuditLogger::verify_chain`] and [`AuditLogger::migrate`]).
    pub fn verify_integrity(&self) -> Result<bool> {
        self.trail
            .verify_integrity()
            .context("Audit log integrity check failed")
    }

    /// Verifies the whole log like [`AuditLogger::verify_integrity`], but
    /// accepts records of release 0.1.6 before the current ones and reports
    /// how many there are. Their hash finds accidents, not tampering: see
    /// [`LegacyChainReport::is_tamper_evident`].
    ///
    /// # Errors
    ///
    /// As [`AuditLogger::verify_integrity`], except for the 0.1.6 records
    /// themselves: there a change is found only as far as their hash shows it.
    pub fn verify_chain(&self) -> Result<LegacyChainReport> {
        self.trail
            .verify_integrity_legacy_v016()
            .context("Audit log integrity check failed")
    }

    /// Repairs the audit log at `path`: splits lines that hold several
    /// records and moves unreadable lines to `<path>.quarantine`. The
    /// original is kept as `<path>.before-repair`. The chain is not checked.
    ///
    /// # Errors
    ///
    /// When the log cannot be read, locked or replaced.
    pub fn repair(path: &Path) -> Result<JsonlRepairReport> {
        repair_jsonl(path)
            .with_context(|| format!("Failed to repair audit log: {}", path.display()))
    }

    /// Re-seals the audit log at `path` in the current hash format, so that
    /// later changes to records of release 0.1.6 are detected too. The
    /// original is kept as `<path>.v016`.
    ///
    /// # Errors
    ///
    /// When the log does not verify (nothing is written then), or cannot be
    /// read, locked or replaced.
    pub fn migrate(path: &Path) -> Result<ChainMigrationReport> {
        migrate_jsonl_file(path)
            .with_context(|| format!("Failed to migrate audit log: {}", path.display()))
    }

    /// Builds the decision context (attributes + evaluated outcome) for an entry.
    fn build_context(&self, entry: &OperationEntry) -> DecisionContext {
        let mut attributes = HashMap::new();
        attributes.insert("command".to_string(), entry.command.clone());
        attributes.insert("args".to_string(), entry.args.join(" "));
        attributes.insert("outcome".to_string(), entry.outcome.label().to_string());
        if let Some(ref detail) = entry.detail {
            attributes.insert("detail".to_string(), detail.clone());
        }

        let evaluated = vec![EvaluatedCondition {
            description: format!("cli command '{}' executed", entry.command),
            result: entry.outcome.succeeded(),
            input_value: Some(entry.args.join(" ")),
            threshold: None,
        }];

        DecisionContext {
            attributes,
            metadata: HashMap::new(),
            evaluated_conditions: evaluated,
        }
    }

    /// Builds the decision result describing the operation outcome.
    fn build_result(&self, entry: &OperationEntry) -> DecisionResult {
        match entry.outcome {
            OperationOutcome::Success => {
                let mut parameters = HashMap::new();
                parameters.insert("command".to_string(), entry.command.clone());
                DecisionResult::Deterministic {
                    effect_applied: format!("executed '{}'", entry.command),
                    parameters,
                }
            }
            OperationOutcome::Failure => DecisionResult::Void {
                reason: entry
                    .detail
                    .clone()
                    .unwrap_or_else(|| format!("command '{}' failed", entry.command)),
            },
            OperationOutcome::BlockedByPolicy => DecisionResult::Void {
                reason: format!(
                    "command '{}' blocked by enterprise policy: {}",
                    entry.command,
                    entry.detail.as_deref().unwrap_or("policy violation")
                ),
            },
            OperationOutcome::BlockedByCompliance => DecisionResult::Void {
                reason: format!(
                    "command '{}' blocked by compliance mode: {}",
                    entry.command,
                    entry.detail.as_deref().unwrap_or("sensitive operation")
                ),
            },
        }
    }

    /// Derives a stable subject id for a command name (deterministic UUIDv... not
    /// available without extra deps, so we hash the name into a v4-shaped UUID).
    fn subject_for(&self, command: &str) -> Uuid {
        // Stable per-command identifier so records about the same command share a
        // subject id. We fold the bytes into a 16-byte array deterministically.
        let mut bytes = [0u8; 16];
        for (index, byte) in command.bytes().enumerate() {
            bytes[index % 16] ^= byte.wrapping_add(index as u8);
        }
        Uuid::from_bytes(bytes)
    }
}

/// Returns the current OS username, or `"unknown"`.
fn current_user() -> String {
    whoami::username().unwrap_or_else(|_| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path() -> PathBuf {
        std::env::temp_dir().join(format!("legalis-audit-{}.jsonl", Uuid::new_v4()))
    }

    #[test]
    fn test_record_and_count() {
        let path = temp_path();
        {
            let mut logger = AuditLogger::open_at(&path)
                .expect("open")
                .with_actor("tester");
            logger
                .record_success("verify", &["--input".into(), "a.ldsl".into()])
                .expect("record success");
            logger
                .record_failure("publish", &["--input".into(), "b.ldsl".into()], "boom")
                .expect("record failure");
            assert_eq!(logger.try_count().expect("count"), 2);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_persistence_across_open() {
        let path = temp_path();
        {
            let mut logger = AuditLogger::open_at(&path).expect("open");
            logger.record_success("init", &[]).expect("record");
        }
        {
            let logger = AuditLogger::open_at(&path).expect("reopen");
            let ops = logger.all_operations().expect("ops");
            assert_eq!(ops.len(), 1);
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_integrity_holds() {
        let path = temp_path();
        {
            let mut logger = AuditLogger::open_at(&path).expect("open");
            for i in 0..5 {
                logger
                    .record_success("lint", &[format!("file{i}.ldsl")])
                    .expect("record");
            }
            assert!(logger.verify_integrity().expect("verify"));
        }
        let _ = std::fs::remove_file(&path);
    }

    /// The record hash of release 0.1.6 (a polynomial over 64 bits).
    fn hash_v016(record: &AuditRecord) -> String {
        let data = format!(
            "{}{}{}{}{}{}",
            record.id,
            record.timestamp.timestamp(),
            record.statute_id,
            record.subject_id,
            record.previous_hash.as_deref().unwrap_or(""),
            serde_json::to_string(&record.result).expect("json")
        );
        let hash = data.bytes().fold(0u64, |hash, byte| {
            hash.wrapping_mul(31).wrapping_add(u64::from(byte))
        });
        format!("{hash:x}")
    }

    fn write_lines(path: &Path, lines: &[String]) {
        std::fs::write(path, format!("{}\n", lines.join("\n"))).expect("write");
    }

    fn read_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .expect("read")
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn log_of(path: &Path, n: usize) {
        let mut logger = AuditLogger::open_at(path).expect("open");
        for i in 0..n {
            logger
                .record_success("lint", &[format!("file{i}.ldsl")])
                .expect("record");
        }
    }

    /// Rewrites the log at `path` as release 0.1.6 would have written it.
    fn make_v016(path: &Path) {
        let mut previous = None;
        let lines: Vec<String> = read_lines(path)
            .iter()
            .map(|line| {
                let mut record: AuditRecord = serde_json::from_str(line).expect("record");
                record.previous_hash = previous.take();
                record.record_hash = hash_v016(&record);
                previous = Some(record.record_hash.clone());
                serde_json::to_string(&record).expect("json")
            })
            .collect();
        write_lines(path, &lines);
    }

    fn verifies(path: &Path) -> bool {
        AuditLogger::open_at(path)
            .and_then(|logger| logger.verify_integrity())
            .unwrap_or(false)
    }

    fn chain_verifies(path: &Path) -> bool {
        AuditLogger::open_at(path)
            .and_then(|logger| logger.verify_chain())
            .is_ok()
    }

    #[test]
    fn a_changed_or_missing_record_is_found() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("audit.jsonl");
        log_of(&path, 4);
        assert!(verifies(&path));
        let good = read_lines(&path);

        let mut changed = good.clone();
        changed[1] = changed[1].replace("file1.ldsl", "file9.ldsl");
        assert_ne!(changed, good);
        write_lines(&path, &changed);
        assert!(!verifies(&path) && !chain_verifies(&path));

        // Every remaining record is intact on its own; only the links show it.
        let mut removed = good.clone();
        removed.remove(1);
        write_lines(&path, &removed);
        assert!(!verifies(&path) && !chain_verifies(&path));

        let mut swapped = good.clone();
        swapped.swap(1, 2);
        write_lines(&path, &swapped);
        assert!(!verifies(&path) && !chain_verifies(&path));

        // The documented limit of a hash chain without an outside anchor.
        write_lines(&path, &good[..3]);
        assert!(verifies(&path));

        write_lines(&path, &good);
        assert!(verifies(&path));
    }

    #[test]
    fn a_log_of_0_1_6_is_reported_and_migrated() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("audit.jsonl");
        log_of(&path, 3);
        make_v016(&path);
        log_of(&path, 2);

        let logger = AuditLogger::open_at(&path).expect("open");
        assert!(logger.verify_integrity().is_err());
        let report = logger.verify_chain().expect("chain");
        assert_eq!((report.legacy_records, report.current_records), (3, 2));
        assert!(!report.is_tamper_evident());
        drop(logger);

        let before = std::fs::read(&path).expect("read");
        let migrated = AuditLogger::migrate(&path).expect("migrate");
        assert_eq!((migrated.records, migrated.legacy_records), (5, 3));
        assert!(verifies(&path));
        assert_eq!(
            std::fs::read(dir.path().join("audit.jsonl.v016")).expect("backup"),
            before
        );
    }

    #[test]
    fn a_broken_log_of_0_1_6_is_not_migrated() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("audit.jsonl");
        log_of(&path, 3);
        make_v016(&path);
        let mut lines = read_lines(&path);
        lines.remove(1);
        write_lines(&path, &lines);
        let before = std::fs::read(&path).expect("read");
        assert!(AuditLogger::migrate(&path).is_err());
        assert_eq!(std::fs::read(&path).expect("read"), before);
    }

    #[test]
    fn a_torn_last_line_is_found_and_repaired() {
        let dir = tempfile::TempDir::new().expect("tempdir");
        let path = dir.path().join("audit.jsonl");
        log_of(&path, 3);
        let mut torn = std::fs::read(&path).expect("read");
        torn.extend_from_slice(b"{\"id\":\"0000");
        std::fs::write(&path, &torn).expect("write");
        assert!(!verifies(&path));

        let report = AuditLogger::repair(&path).expect("repair");
        assert!(report.changed);
        assert_eq!(report.records_kept, 3);
        assert_eq!(report.quarantined_lines, vec![4]);
        assert!(verifies(&path));
    }

    #[test]
    fn test_blocked_outcomes_recorded() {
        let path = temp_path();
        {
            let mut logger = AuditLogger::open_at(&path).expect("open");
            logger
                .record(
                    &OperationEntry::new(
                        "uninstall",
                        vec!["--statute-id".into(), "x".into()],
                        OperationOutcome::BlockedByCompliance,
                    )
                    .with_detail("destructive op disabled"),
                )
                .expect("record blocked");
            let ops = logger.all_operations().expect("ops");
            assert_eq!(ops.len(), 1);
            // The result should be a Void with the blocking reason.
            match &ops[0].result {
                DecisionResult::Void { reason } => {
                    assert!(reason.contains("compliance"));
                }
                other => panic!("expected Void, got {other:?}"),
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_subject_is_stable_per_command() {
        let path = temp_path();
        let logger = AuditLogger::open_at(&path).expect("open");
        assert_eq!(logger.subject_for("verify"), logger.subject_for("verify"));
        assert_ne!(logger.subject_for("verify"), logger.subject_for("publish"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn test_outcome_labels() {
        assert_eq!(OperationOutcome::Success.label(), "success");
        assert_eq!(OperationOutcome::Failure.label(), "failure");
        assert_eq!(
            OperationOutcome::BlockedByPolicy.label(),
            "blocked_by_policy"
        );
        assert_eq!(
            OperationOutcome::BlockedByCompliance.label(),
            "blocked_by_compliance"
        );
        assert!(OperationOutcome::Success.succeeded());
        assert!(!OperationOutcome::Failure.succeeded());
    }
}
