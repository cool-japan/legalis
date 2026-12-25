//! Append-only log storage.
//!
//! Records are appended to a file as JSON lines, each `fsync`ed, and never
//! rewritten. The log is a hash chain: opening it verifies every record's
//! hash and every link across all segments, so an edited, inserted, removed
//! or reordered record is an error ([`AuditError::TamperDetected`]).
//!
//! What the chain alone cannot show is a log cut off at its end, or one
//! rewritten completely by somebody who recomputed all hashes. For that,
//! sign a [`LogCheckpoint`] ([`AppendOnlyStorage::checkpoint`]) from time to
//! time, keep it elsewhere, and check it with
//! [`AppendOnlyStorage::verify_checkpoint`].
//!
//! # One log, one chain
//!
//! A log holds exactly one chain from its first record on, and refuses
//! ([`AuditError::InvalidRecord`]) a record that does not continue it. That
//! has consequences for wrappers that spread or mix chains:
//!
//! - Several tenants ([`crate::tenant::TenantScopedStorage`]) cannot share a
//!   log, because each keeps a chain of its own. Use one log per tenant.
//! - As a tier of [`crate::scale::MultiTierStore`] it takes records only
//!   while they arrive in chain order without gaps.
//!
//! # Files
//!
//! - `audit.aol`: the active segment.
//! - `audit.aol.1`, `audit.aol.2`, ...: full segments, oldest first, made by
//!   [`AppendOnlyStorage::with_rotation`]. All of them must be present. The
//!   names replace the extension of the log's name, so two rotated logs in
//!   one directory need different file stems.
//! - `audit.aol.lock`: an empty file that writers lock. Several processes
//!   may append to one log: each re-reads the log when another one has
//!   changed it.
//!
//! # Logs written by 0.1.6
//!
//! They carry 64-bit hashes and are refused with an error for which
//! [`AuditError::is_legacy_hash`] is true. [`read_legacy_v016`] reads one, and
//! [`crate::chain::migrate_chain`] re-seals the records for a new log. 0.1.6
//! could also overwrite full segments after a restart; such a log has a gap
//! that nothing can fill. [`read_unverified`] shows what is left.

use super::jsonl::repair::{free_name, sync_parent, write_new_file};
use super::{ChainScope, Link};
use crate::contexts::{LOG_CHECKPOINT_DOMAIN, LOG_CHECKPOINT_SIGNATURE_CONTEXT};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::Clock;
use legalis_crypto::canonical::canonical_digest;
use legalis_crypto::sign::{PublicKey, Signature, Signer};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use uuid::Uuid;

/// Append-only log storage backend.
///
/// Records are written to an append-only log file and never modified. All
/// records are also held in memory with an index for lookups by ID, statute
/// and subject.
///
/// # Example
///
/// ```
/// use legalis_audit::storage::append_only::AppendOnlyStorage;
/// use tempfile::tempdir;
///
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// let dir = tempdir()?;
/// let log_path = dir.path().join("audit.aol");
/// let storage = AppendOnlyStorage::new(&log_path)?;
/// # Ok(())
/// # }
/// ```
pub struct AppendOnlyStorage {
    log_path: PathBuf,
    log_file: File,
    /// Length of the active segment as far as it is indexed.
    active_len: u64,
    index: LogIndex,
    last_hash: Option<String>,
    max_file_size: Option<u64>,
    /// Number of full segments.
    rotation_count: usize,
}

#[derive(Default)]
struct LogIndex {
    by_id: HashMap<Uuid, usize>,
    by_statute: HashMap<String, Vec<usize>>,
    by_subject: HashMap<Uuid, Vec<usize>>,
    records: Vec<AuditRecord>,
}

fn segment_path(log_path: &Path, number: usize) -> PathBuf {
    log_path.with_extension(format!("aol.{number}"))
}

/// Takes the writers' lock of the log; it is released when the file is
/// dropped.
fn lock(log_path: &Path) -> AuditResult<File> {
    let mut name = log_path.as_os_str().to_os_string();
    name.push(".lock");
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(PathBuf::from(name))?;
    file.lock()?;
    Ok(file)
}

/// The number of full segments.
///
/// # Errors
///
/// [`AuditError::TamperDetected`] when one is missing before the last.
fn count_segments(log_path: &Path) -> AuditResult<usize> {
    let first = segment_path(log_path, 1);
    let (Some(parent), Some(name)) = (first.parent(), first.file_name()) else {
        return Ok(0);
    };
    let name = name.to_string_lossy();
    let prefix = name.strip_suffix('1').unwrap_or(&name);
    let dir = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    let mut numbers = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let name = entry?.file_name();
        let number = name
            .to_str()
            .and_then(|n| n.strip_prefix(prefix))
            .filter(|n| !n.starts_with('0') && n.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|n| n.parse::<usize>().ok());
        numbers.extend(number);
    }
    numbers.sort_unstable();
    for (expected, found) in (1..).zip(&numbers) {
        if expected != *found {
            return Err(AuditError::TamperDetected(format!(
                "{} is missing",
                segment_path(log_path, expected).display()
            )));
        }
    }
    Ok(numbers.len())
}

/// Reads the records of one file. A file that does not end with a line
/// break holds a write that was cut off.
fn read_segment(path: &Path) -> AuditResult<(Vec<AuditRecord>, u64)> {
    let bytes = std::fs::read(path)?;
    if bytes.last().is_some_and(|b| *b != b'\n') {
        return Err(AuditError::StorageError(format!(
            "{} ends with an incomplete record (an interrupted write); see repair_torn_tail",
            path.display()
        )));
    }
    let mut records = Vec::new();
    for (n, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        records.push(serde_json::from_slice(line).map_err(|e| {
            AuditError::TamperDetected(format!(
                "{} line {} is not an audit record: {e}",
                path.display(),
                n + 1
            ))
        })?);
    }
    Ok((records, bytes.len() as u64))
}

/// All records of the log, its number of full segments and the length of
/// the active one.
fn read_log(log_path: &Path) -> AuditResult<(Vec<AuditRecord>, usize, u64)> {
    let segments = count_segments(log_path)?;
    let mut records = Vec::new();
    for number in 1..=segments {
        records.append(&mut read_segment(&segment_path(log_path, number))?.0);
    }
    let (mut active, len) = read_segment(log_path)?;
    records.append(&mut active);
    Ok((records, segments, len))
}

/// Reads a log written by 0.1.6 and checks it with the hashes of 0.1.6
/// ([`crate::chain::verify_chain_legacy_v016`], which is no protection
/// against deliberate changes). The files are not changed.
///
/// # Errors
///
/// The errors of reading, and [`AuditError::TamperDetected`] when a segment
/// is missing or the chain is broken.
pub fn read_legacy_v016<P: AsRef<Path>>(log_path: P) -> AuditResult<Vec<AuditRecord>> {
    let (records, _, _) = read_log(log_path.as_ref())?;
    crate::chain::verify_chain_legacy_v016(&records)?;
    Ok(records)
}

/// Reads the records of a log without verifying anything, for inspecting a
/// log that does not open. The files are not changed.
///
/// # Errors
///
/// The errors of reading; [`AuditError::TamperDetected`] for a missing
/// segment or a line that is not a record.
pub fn read_unverified<P: AsRef<Path>>(log_path: P) -> AuditResult<Vec<AuditRecord>> {
    read_log(log_path.as_ref()).map(|(records, _, _)| records)
}

/// Removes an incomplete last line that an interrupted write left in the
/// active segment, and returns the new file (`<log>.torn`, `.torn.1`, ...)
/// that keeps the removed bytes; `None` when there was nothing to repair.
///
/// The append that wrote the line never reported success. A log that is
/// damaged elsewhere is not repaired.
///
/// # Errors
///
/// The errors of reading and writing the files.
pub fn repair_torn_tail<P: AsRef<Path>>(log_path: P) -> AuditResult<Option<PathBuf>> {
    let log_path = log_path.as_ref();
    let _lock = lock(log_path)?;
    let bytes = std::fs::read(log_path)?;
    let keep = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    if keep == bytes.len() {
        return Ok(None);
    }
    let saved = free_name(log_path, ".torn")?;
    write_new_file(&saved, &bytes[keep..])?;
    sync_parent(&saved)?;
    let file = OpenOptions::new().write(true).open(log_path)?;
    file.set_len(keep as u64)?;
    file.sync_all()?;
    Ok(Some(saved))
}

fn open_active(log_path: &Path) -> AuditResult<File> {
    Ok(OpenOptions::new()
        .create(true)
        .append(true)
        .read(true)
        .open(log_path)?)
}

impl AppendOnlyStorage {
    /// Opens an append-only log, creating it if it does not exist, and
    /// verifies all of it (see the module documentation).
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when a record, a link or a segment
    /// does not verify or is missing; an error with
    /// [`AuditError::is_legacy_hash`] for a log of 0.1.6;
    /// [`AuditError::StorageError`] when the last write was cut off
    /// ([`repair_torn_tail`]); the errors of the file system.
    pub fn new<P: AsRef<Path>>(log_path: P) -> AuditResult<Self> {
        let log_path = log_path.as_ref().to_path_buf();
        let _lock = lock(&log_path)?;
        let log_file = open_active(&log_path)?;
        sync_parent(&log_path)?;
        let mut storage = Self {
            log_path,
            log_file,
            active_len: 0,
            index: LogIndex::default(),
            last_hash: None,
            max_file_size: None,
            rotation_count: 0,
        };
        storage.rebuild_index()?;
        Ok(storage)
    }

    /// Opens an append-only log with rotation: before a record is written to
    /// an active segment of at least `max_size_bytes`, that segment is
    /// renamed and a new one begun.
    ///
    /// # Errors
    ///
    /// As [`AppendOnlyStorage::new`].
    pub fn with_rotation<P: AsRef<Path>>(log_path: P, max_size_bytes: u64) -> AuditResult<Self> {
        let mut storage = Self::new(log_path)?;
        storage.max_file_size = Some(max_size_bytes);
        Ok(storage)
    }

    /// Reads the log again, verifies it and picks up records that other
    /// processes appended.
    ///
    /// # Errors
    ///
    /// As [`AppendOnlyStorage::new`]; [`AuditError::TamperDetected`] when the
    /// log no longer continues the records known before. The records known
    /// before stay in memory then.
    pub fn reload(&mut self) -> AuditResult<()> {
        let _lock = lock(&self.log_path)?;
        self.rebuild_index()
    }

    /// Verifies the log and rebuilds the in-memory index from it. The caller
    /// holds the lock.
    fn rebuild_index(&mut self) -> AuditResult<()> {
        let log_file = open_active(&self.log_path)?;
        let (records, segments, active_len) = read_log(&self.log_path)?;
        let report = crate::chain::verify_chain(&records)?;
        if let Some(position) = self.index.records.len().checked_sub(1)
            && records.get(position).map(|r| &r.record_hash) != self.last_hash.as_ref()
        {
            return Err(AuditError::TamperDetected(format!(
                "{} no longer holds the {} records read before",
                self.log_path.display(),
                position + 1
            )));
        }
        let mut index = LogIndex::default();
        for record in records {
            if index.by_id.contains_key(&record.id) {
                return Err(AuditError::TamperDetected(format!(
                    "record {} is in the log twice",
                    record.id
                )));
            }
            index.add_record(record);
        }
        self.index = index;
        self.log_file = log_file;
        self.active_len = active_len;
        self.rotation_count = segments;
        self.last_hash = report.head;
        Ok(())
    }

    /// Re-reads the log if another process has changed it. The caller holds
    /// the lock.
    fn refresh(&mut self) -> AuditResult<()> {
        let on_disk = std::fs::metadata(&self.log_path)?.len();
        let rotated = segment_path(&self.log_path, self.rotation_count + 1).exists();
        if rotated || on_disk != self.active_len {
            self.rebuild_index()?;
        }
        Ok(())
    }

    /// Renames the active segment and begins a new one. The caller holds
    /// the lock.
    fn rotate_log(&mut self) -> AuditResult<()> {
        let next = self.rotation_count + 1;
        let rotated_path = segment_path(&self.log_path, next);
        if rotated_path.exists() {
            return Err(AuditError::StorageError(format!(
                "{} exists already",
                rotated_path.display()
            )));
        }
        self.log_file.sync_all()?;
        std::fs::rename(&self.log_path, &rotated_path)?;
        self.rotation_count = next;
        self.active_len = 0;
        self.log_file = open_active(&self.log_path)?;
        sync_parent(&self.log_path)?;
        tracing::info!("Log rotated: {} -> {:?}", next, rotated_path);
        Ok(())
    }

    /// Appends one record after linking it as `link` says.
    fn append(&mut self, mut record: AuditRecord, link: &Link) -> AuditResult<AuditRecord> {
        let _lock = lock(&self.log_path)?;
        self.refresh()?;
        match link {
            Link::AsIs => {}
            Link::Last => record.try_relink(self.last_hash.clone())?,
            Link::Scope(scope) => {
                record.try_relink(scope.head(self.index.records.iter().rev())?)?;
            }
        }
        record.try_verify()?;
        if record.previous_hash != self.last_hash {
            return Err(AuditError::InvalidRecord(format!(
                "record {} does not continue the log (use append_linked)",
                record.id
            )));
        }
        if self.index.by_id.contains_key(&record.id) {
            return Err(AuditError::InvalidRecord(format!(
                "record {} is stored already",
                record.id
            )));
        }
        if self
            .max_file_size
            .is_some_and(|max| self.active_len > 0 && self.active_len >= max)
        {
            self.rotate_log()?;
        }
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        let written = self
            .log_file
            .write_all(&line)
            .and_then(|()| self.log_file.sync_data());
        if let Err(e) = written {
            // Take back what was written; if that fails too, the next
            // operation finds an incomplete last line.
            if let Err(undo) = self.log_file.set_len(self.active_len) {
                tracing::error!(error = %undo, "a failed append could not be taken back");
            }
            return Err(e.into());
        }
        self.active_len += line.len() as u64;
        self.last_hash = Some(record.record_hash.clone());
        self.index.add_record(record.clone());
        Ok(record)
    }

    /// Signs the present length and head of the log.
    ///
    /// # Errors
    ///
    /// The signer's errors.
    pub fn checkpoint(&self, signer: &dyn Signer, clock: &dyn Clock) -> AuditResult<LogCheckpoint> {
        let mut checkpoint = LogCheckpoint {
            format: LOG_CHECKPOINT_FORMAT,
            created_at: clock.now(),
            record_count: self.index.records.len(),
            head: self.last_hash.clone(),
            signature: String::new(),
        };
        let signature = signer.sign(LOG_CHECKPOINT_SIGNATURE_CONTEXT, &checkpoint.digest()?)?;
        checkpoint.signature = signature.to_string();
        Ok(checkpoint)
    }

    /// Verifies that the log still holds everything it held when
    /// `checkpoint` was signed with `key`.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the log is shorter than the
    /// checkpoint says or has another record at its position; the errors of
    /// the signature check.
    pub fn verify_checkpoint(
        &self,
        checkpoint: &LogCheckpoint,
        key: &PublicKey,
    ) -> AuditResult<()> {
        if checkpoint.format != LOG_CHECKPOINT_FORMAT {
            return Err(AuditError::InvalidRecord(format!(
                "unknown checkpoint format {}",
                checkpoint.format
            )));
        }
        let signature = Signature::from_str(&checkpoint.signature)?;
        key.verify(
            LOG_CHECKPOINT_SIGNATURE_CONTEXT,
            &checkpoint.digest()?,
            &signature,
        )?;
        let at = checkpoint
            .record_count
            .checked_sub(1)
            .and_then(|n| self.index.records.get(n))
            .map(|r| r.record_hash.clone());
        if self.index.records.len() < checkpoint.record_count || at != checkpoint.head {
            return Err(AuditError::TamperDetected(format!(
                "the log does not hold the {} records of the checkpoint of {}",
                checkpoint.record_count, checkpoint.created_at
            )));
        }
        Ok(())
    }

    /// Gets the current size of the active segment.
    pub fn log_size(&self) -> u64 {
        self.log_file.metadata().map(|m| m.len()).unwrap_or(0)
    }

    /// Gets the number of full segments, including those of earlier runs.
    pub fn rotation_count(&self) -> usize {
        self.rotation_count
    }

    fn at(&self, positions: Option<&Vec<usize>>) -> Vec<AuditRecord> {
        positions
            .into_iter()
            .flatten()
            .filter_map(|&n| self.index.records.get(n))
            .cloned()
            .collect()
    }
}

const LOG_CHECKPOINT_FORMAT: u32 = 1;

/// A signed statement about how long the log was and what its last record
/// was ([`AppendOnlyStorage::checkpoint`]). Keep it where whoever can write
/// to the log cannot replace it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct LogCheckpoint {
    /// Version of this format.
    pub format: u32,
    /// When it was signed, by the signer's clock.
    pub created_at: DateTime<Utc>,
    /// Records in the log.
    pub record_count: usize,
    /// Hash of the last one.
    pub head: Option<String>,
    /// The signature.
    pub signature: String,
}

impl LogCheckpoint {
    fn digest(&self) -> AuditResult<[u8; 32]> {
        #[derive(Serialize)]
        struct View<'a> {
            format: u32,
            created_at: &'a DateTime<Utc>,
            record_count: usize,
            head: &'a Option<String>,
        }
        let digest = canonical_digest(
            LOG_CHECKPOINT_DOMAIN,
            &View {
                format: self.format,
                created_at: &self.created_at,
                record_count: self.record_count,
                head: &self.head,
            },
        )?;
        Ok(*digest.as_bytes())
    }
}

impl LogIndex {
    fn add_record(&mut self, record: AuditRecord) {
        let position = self.records.len();
        self.by_id.insert(record.id, position);
        self.by_statute
            .entry(record.statute_id.clone())
            .or_default()
            .push(position);
        self.by_subject
            .entry(record.subject_id)
            .or_default()
            .push(position);
        self.records.push(record);
    }
}

impl super::AuditStorage for AppendOnlyStorage {
    /// Appends a record that already continues the log.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for a record that does not link to the
    /// last one or is stored already; the errors of
    /// [`AuditRecord::try_verify`] and of [`AppendOnlyStorage::reload`]; the
    /// errors of the file system.
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.append(record, &Link::AsIs).map(|_| ())
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.index
            .by_id
            .get(&id)
            .and_then(|&n| self.index.records.get(n))
            .cloned()
            .ok_or(AuditError::RecordNotFound(id))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.index.records.clone())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.at(self.index.by_statute.get(statute_id)))
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.at(self.index.by_subject.get(&subject_id)))
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .index
            .records
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        Ok(self.index.records.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        Ok(self.last_hash.clone())
    }

    /// The head of the log is the hash of its last record and cannot be set
    /// to anything else.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for any other hash.
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        if hash == self.last_hash {
            return Ok(());
        }
        Err(AuditError::InvalidRecord(
            "the head of an append-only log is its last record".into(),
        ))
    }

    /// Links `record` to the last record of the log, also one that another
    /// process has just written, and appends it.
    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.append(record, &Link::Last)
    }

    /// The log is one chain: this succeeds only when the scope selects its
    /// last record (or the log is empty).
    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        self.append(record, &Link::Scope(scope.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::AuditStorage;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;
    use tempfile::tempdir;

    #[test]
    fn test_append_only_basic() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.aol");

        let mut storage = AppendOnlyStorage::new(&log_path).unwrap();

        let record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-1".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            },
            None,
        );

        let id = record.id;
        storage.append_linked(record).unwrap();

        assert_eq!(storage.count().unwrap(), 1);
        assert!(storage.get(id).is_ok());
    }

    #[test]
    fn test_append_only_persistence() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.aol");

        // Write records
        {
            let mut storage = AppendOnlyStorage::new(&log_path).unwrap();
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
                        effect_applied: "approved".to_string(),
                        parameters: HashMap::new(),
                    },
                    None,
                );
                storage.append_linked(record).unwrap();
            }
        }

        // Reload and verify
        {
            let storage = AppendOnlyStorage::new(&log_path).unwrap();
            assert_eq!(storage.count().unwrap(), 5);
            assert!(!storage.get_by_statute("statute-2").unwrap().is_empty());
        }
    }

    #[test]
    fn test_log_rotation() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.aol");

        // Create storage with small max size to force rotation
        let mut storage = AppendOnlyStorage::with_rotation(&log_path, 500).unwrap();

        // Write enough records to trigger rotation
        for i in 0..10 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                format!("statute-{}", i),
                Uuid::new_v4(),
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: "approved".to_string(),
                    parameters: HashMap::new(),
                },
                None,
            );
            storage.append_linked(record).unwrap();
        }

        // At least one rotation should have occurred
        assert!(storage.rotation_count() > 0);
    }

    #[test]
    fn test_query_operations() {
        let dir = tempdir().unwrap();
        let log_path = dir.path().join("audit.aol");

        let mut storage = AppendOnlyStorage::new(&log_path).unwrap();
        let subject_id = Uuid::new_v4();

        for i in 0..3 {
            let record = AuditRecord::new(
                EventType::AutomaticDecision,
                Actor::System {
                    component: "test".to_string(),
                },
                "statute-test".to_string(),
                subject_id,
                DecisionContext::default(),
                DecisionResult::Deterministic {
                    effect_applied: format!("result-{}", i),
                    parameters: HashMap::new(),
                },
                None,
            );
            storage.append_linked(record).unwrap();
        }

        let by_statute = storage.get_by_statute("statute-test").unwrap();
        assert_eq!(by_statute.len(), 3);

        let by_subject = storage.get_by_subject(subject_id).unwrap();
        assert_eq!(by_subject.len(), 3);
    }

    use crate::chain::tests::{legacy_chain, sample};
    use legalis_core::clock::FixedClock;
    use legalis_crypto::sign::{SignatureAlgorithm, SigningKey};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    type Change<'a> = &'a dyn Fn(&Path, String) -> std::io::Result<()>;

    fn filled(
        dir: &tempfile::TempDir,
        n: usize,
        max: u64,
    ) -> Result<(PathBuf, AppendOnlyStorage), Box<dyn std::error::Error>> {
        let path = dir.path().join("audit.aol");
        let mut storage = AppendOnlyStorage::with_rotation(&path, max)?;
        for i in 0..n {
            storage.append_linked(sample(i))?;
        }
        Ok((path, storage))
    }

    #[test]
    fn every_kind_of_change_to_the_files_is_noticed() -> TestResult {
        let reopen = |change: Change| {
            let dir = tempdir()?;
            let (path, storage) = filled(&dir, 6, 700)?;
            assert!(storage.rotation_count() >= 2);
            drop(storage);
            let first = segment_path(&path, 1);
            let text = std::fs::read_to_string(&first)?;
            change(&first, text)?;
            Ok::<_, Box<dyn std::error::Error>>(AppendOnlyStorage::new(&path).err())
        };
        assert!(reopen(&|p, t| std::fs::write(p, t))?.is_none());
        let changes: [Change; 4] = [
            &|p, _| std::fs::remove_file(p),
            &|p, t| std::fs::write(p, t.replacen("\"statute-", "\"Statute-", 1)),
            &|p, t| {
                std::fs::write(
                    p,
                    t.lines()
                        .skip(1)
                        .map(|l| format!("{l}\n"))
                        .collect::<String>(),
                )
            },
            &|p, t| std::fs::write(p, format!("{t}not a record\n")),
        ];
        for (n, change) in changes.iter().enumerate() {
            let err = reopen(change)?.ok_or("opened")?;
            assert!(matches!(err, AuditError::TamperDetected(_)), "{n}: {err}");
        }
        Ok(())
    }

    #[test]
    fn records_that_do_not_continue_the_log_are_refused() -> TestResult {
        let dir = tempdir()?;
        let (_, mut storage) = filled(&dir, 2, u64::MAX)?;
        let size = storage.log_size();
        assert!(storage.store(sample(5)).is_err(), "no link");
        assert!(storage.append_linked(sample(1)).is_err(), "same id");
        let mut edited = sample(6);
        edited.try_relink(storage.get_last_hash()?)?;
        edited.statute_id = "edited".into();
        assert!(storage.store(edited).is_err(), "wrong hash");
        assert!(storage.set_last_hash(None).is_err());
        storage.set_last_hash(storage.get_last_hash()?)?;
        assert_eq!((storage.count()?, storage.log_size()), (2, size));
        Ok(())
    }

    #[test]
    fn a_second_tenant_is_refused_and_not_mixed_in() -> TestResult {
        use crate::tenant::{TenantContext, TenantId, TenantScopedStorage};
        let dir = tempdir()?;
        let path = dir.path().join("audit.aol");
        let scoped = |name: &str| -> Result<_, Box<dyn std::error::Error>> {
            let context = TenantContext::new(TenantId::new(name)?);
            Ok(TenantScopedStorage::new(
                AppendOnlyStorage::new(&path)?,
                context,
            )?)
        };
        let mut a = scoped("tenant-a")?;
        a.append_linked(sample(0))?;
        a.append_linked(sample(1))?;
        let mut b = scoped("tenant-b")?;
        let refused = b.append_linked(sample(2)).err().ok_or("mixed")?;
        assert!(matches!(refused, AuditError::InvalidRecord(_)), "{refused}");
        a.append_linked(sample(3))?;
        assert_eq!(AppendOnlyStorage::new(&path)?.count()?, 3);
        Ok(())
    }

    #[test]
    fn as_a_cold_tier_it_refuses_gaps_and_loses_nothing() -> TestResult {
        use crate::scale::MultiTierStore;
        use crate::storage::memory::MemoryStorage;
        use crate::storage::tiered::TierMigrationPolicy;
        // Only the second record is old enough to migrate: a gap.
        let days = |old: [i64; 2]| -> Result<_, Box<dyn std::error::Error>> {
            let dir = tempdir()?;
            let mut store = MultiTierStore::new(
                Box::new(MemoryStorage::new()),
                Box::new(MemoryStorage::new()),
                Box::new(AppendOnlyStorage::new(dir.path().join("cold.aol"))?),
                TierMigrationPolicy::default(),
            );
            for (i, days) in old.into_iter().enumerate() {
                let mut record = sample(i);
                record.timestamp = Utc::now() - chrono::Duration::days(days);
                store.append_linked(record)?;
            }
            let migrated = store.run_migration().is_ok();
            crate::chain::verify_chain(&store.get_all()?)?;
            Ok((migrated, store.get_all()?.len()))
        };
        assert_eq!(days([400, 1])?, (true, 2));
        assert_eq!(days([1, 400])?, (false, 2));
        Ok(())
    }

    #[test]
    fn two_writers_share_one_chain() -> TestResult {
        let dir = tempdir()?;
        let (path, mut a) = filled(&dir, 1, 700)?;
        let mut b = AppendOnlyStorage::with_rotation(&path, 700)?;
        for i in 1..8 {
            let writer = if i % 3 == 0 { &mut a } else { &mut b };
            writer.append_linked(sample(i))?;
        }
        a.reload()?;
        assert_eq!(a.count()?, 8);
        assert!(a.rotation_count() > 1);
        assert_eq!(AppendOnlyStorage::new(&path)?.count()?, 8);
        Ok(())
    }

    #[test]
    fn an_interrupted_write_is_repaired_on_request_only() -> TestResult {
        let dir = tempdir()?;
        let (path, storage) = filled(&dir, 2, u64::MAX)?;
        drop(storage);
        let whole = std::fs::read(&path)?;
        std::fs::write(&path, [&whole[..], b"{\"id\":\"00"].concat())?;
        let err = AppendOnlyStorage::new(&path).err().ok_or("opened")?;
        assert!(matches!(err, AuditError::StorageError(_)), "{err}");
        let saved = repair_torn_tail(&path)?.ok_or("nothing repaired")?;
        assert_eq!(std::fs::read(saved)?, b"{\"id\":\"00");
        assert_eq!(std::fs::read(&path)?, whole);
        assert_eq!(AppendOnlyStorage::new(&path)?.count()?, 2);
        assert!(repair_torn_tail(&path)?.is_none());
        Ok(())
    }

    #[test]
    fn a_checkpoint_shows_a_truncated_log() -> TestResult {
        let key = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
        let public = Signer::public_key(&key)?;
        let dir = tempdir()?;
        let (path, mut storage) = filled(&dir, 3, u64::MAX)?;
        let checkpoint = storage.checkpoint(&key, &FixedClock::new(sample(0).timestamp))?;
        let checkpoint: LogCheckpoint = serde_json::from_str(&serde_json::to_string(&checkpoint)?)?;
        storage.append_linked(sample(3))?;
        storage.verify_checkpoint(&checkpoint, &public)?;
        drop(storage);

        let text = std::fs::read_to_string(&path)?;
        let cut: String = text.lines().take(2).map(|l| format!("{l}\n")).collect();
        std::fs::write(&path, cut)?;
        let short = AppendOnlyStorage::new(&path)?;
        assert!(matches!(
            short.verify_checkpoint(&checkpoint, &public),
            Err(AuditError::TamperDetected(_))
        ));
        let mut forged = checkpoint.clone();
        forged.record_count = 2;
        forged.head = short.get_last_hash()?;
        assert!(short.verify_checkpoint(&forged, &public).is_err());
        let other = SigningKey::generate(SignatureAlgorithm::Ed25519)?;
        assert!(
            short
                .verify_checkpoint(
                    &short.checkpoint(&other, &FixedClock::new(sample(0).timestamp))?,
                    &public
                )
                .is_err()
        );
        Ok(())
    }

    #[test]
    fn a_log_of_0_1_6_is_read_and_migrated() -> TestResult {
        let dir = tempdir()?;
        let path = dir.path().join("old.aol");
        let old: String = legacy_chain(3)
            .iter()
            .map(|r| serde_json::to_string(r).map(|l| l + "\n"))
            .collect::<Result<_, _>>()?;
        std::fs::write(&path, &old)?;
        assert!(AppendOnlyStorage::new(&path).is_err_and(|e| e.is_legacy_hash()));
        let records = read_legacy_v016(&path)?;
        let mut new = AppendOnlyStorage::new(dir.path().join("new.aol"))?;
        for record in crate::chain::migrate_chain(&records)?.records {
            new.store(record)?;
        }
        assert_eq!(new.count()?, 3);
        assert_eq!(std::fs::read_to_string(&path)?, old);

        std::fs::write(&path, old.replacen("\"statute-", "\"Statute-", 1))?;
        assert!(read_legacy_v016(&path).is_err());
        assert_eq!(read_unverified(&path)?.len(), 3);
        Ok(())
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

        /// A log with one byte changed is refused, unless the change means
        /// the same record (the letter case of an id).
        #[test]
        fn a_changed_byte_never_changes_a_record(at in 0usize..10_000, with in 0u8..=255) {
            let dir = tempdir().unwrap();
            let (path, storage) = filled(&dir, 3, u64::MAX).unwrap();
            let before = serde_json::to_value(storage.get_all().unwrap()).unwrap();
            drop(storage);
            let mut bytes = std::fs::read(&path).unwrap();
            let at = at % bytes.len();
            bytes[at] = with;
            std::fs::write(&path, bytes).unwrap();
            if let Ok(opened) = AppendOnlyStorage::new(&path) {
                let after = serde_json::to_value(opened.get_all().unwrap()).unwrap();
                proptest::prop_assert_eq!(after, before);
            }
        }
    }
}
