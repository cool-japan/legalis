//! Partitioned storage for efficient querying by date and jurisdiction.
//!
//! This module provides partitioned storage that organizes audit records
//! into separate partitions based on date and/or jurisdiction. This allows
//! for more efficient querying and management of large audit trails.
//!
//! ## Partitioning Strategies
//! - **By Date**: Records are partitioned by day, week, month, or year
//! - **By Jurisdiction**: Records are partitioned by legal jurisdiction
//! - **By Both**: Records are partitioned by both date and jurisdiction
//!
//! The jurisdiction of a record is its context metadata `jurisdiction`
//! (`UNKNOWN` without one). [`PartitionedStorage::partition_records`] reads
//! one partition.
//!
//! ## One chain
//!
//! All partitions together hold one hash chain. Every record is stored with
//! its position in it, so [`AuditStorage::get_all`] and the queries return
//! records in chain order whatever partition they are in, and an append links
//! onto the last record of the whole storage.
//!
//! ## Files
//!
//! All in the base directory:
//!
//! * `partition-<hex>.jsonl`, one per partition. The name is a digest of the
//!   partition key ([`crate::contexts::PARTITION_FILE_DOMAIN`]), because keys
//!   contain text of the records and must not choose paths. The first line is
//!   `{"format": "legalis-audit-partition", "version": 1, "key": ...}`, every
//!   other `{"seq": n, "record": ...}` with the position in the chain.
//! * `partitions.json`, the number of records and the hash of the last one,
//!   replaced atomically after each append.
//! * `partitions.lock`, locked by a writer for the time of an append and by a
//!   reader while it loads.
//!
//! An append writes and syncs the record first. A crash before the second
//! file is replaced leaves one complete record more than it counts, which is
//! taken over, or part of a line, which the next append removes (that append
//! had not reported success). Anything else that does not fit together
//! (missing positions, fewer records than counted, unreadable lines) makes
//! opening fail with [`AuditError::TamperDetected`]. Whoever can rewrite all
//! the files can still shorten the chain consistently; for that keep the head
//! elsewhere or use checkpoints ([`crate::storage::append_only`]).

use crate::contexts::PARTITION_FILE_DOMAIN;
use crate::storage::jsonl::repair::{sync_parent, write_new_file};
use crate::storage::{AuditStorage, ChainScope, Link};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Datelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Partitioning strategy for audit records.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PartitionStrategy {
    /// Partition by date only (daily, weekly, monthly, yearly)
    ByDate(DatePartitionGranularity),
    /// Partition by jurisdiction only
    ByJurisdiction,
    /// Partition by both date and jurisdiction
    ByDateAndJurisdiction(DatePartitionGranularity),
}

/// Granularity for date-based partitioning.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum DatePartitionGranularity {
    /// One partition per day (YYYY-MM-DD)
    Daily,
    /// One partition per ISO 8601 week (YYYY-Www, with the week's own year)
    Weekly,
    /// One partition per month (YYYY-MM)
    Monthly,
    /// One partition per year (YYYY)
    Yearly,
}

impl DatePartitionGranularity {
    /// Gets the partition key for a given timestamp.
    fn partition_key(&self, timestamp: DateTime<Utc>) -> String {
        match self {
            DatePartitionGranularity::Daily => {
                format!(
                    "{:04}-{:02}-{:02}",
                    timestamp.year(),
                    timestamp.month(),
                    timestamp.day()
                )
            }
            DatePartitionGranularity::Weekly => {
                let week = timestamp.iso_week();
                format!("{:04}-W{:02}", week.year(), week.week())
            }
            DatePartitionGranularity::Monthly => {
                format!("{:04}-{:02}", timestamp.year(), timestamp.month())
            }
            DatePartitionGranularity::Yearly => {
                format!("{:04}", timestamp.year())
            }
        }
    }
}

/// Metadata about a partition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionMetadata {
    /// Partition key (e.g., "2025-01" for monthly, "US-CA" for jurisdiction)
    pub key: String,
    /// Number of records in this partition
    pub record_count: usize,
    /// First record timestamp
    pub first_timestamp: Option<DateTime<Utc>>,
    /// Last record timestamp
    pub last_timestamp: Option<DateTime<Utc>>,
    /// Jurisdictions in this partition (if partitioned by date)
    pub jurisdictions: Vec<String>,
}

/// Configuration for partitioned storage.
#[derive(Debug, Clone)]
pub struct PartitionedConfig {
    /// Base directory for partitions
    pub base_dir: PathBuf,
    /// Partitioning strategy
    pub strategy: PartitionStrategy,
}

impl PartitionedConfig {
    /// Creates a new partitioned storage configuration.
    pub fn new(base_dir: PathBuf, strategy: PartitionStrategy) -> Self {
        Self { base_dir, strategy }
    }
}

const PARTITION_FORMAT: &str = "legalis-audit-partition";
const PARTITION_VERSION: u32 = 1;
const MANIFEST_FILE: &str = "partitions.json";
const LOCK_FILE: &str = "partitions.lock";
const UNKNOWN_JURISDICTION: &str = "UNKNOWN";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileHeader {
    format: String,
    version: u32,
    key: String,
}

#[derive(Serialize)]
struct LineOut<'a> {
    seq: usize,
    record: &'a AuditRecord,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LineIn {
    seq: usize,
    record: AuditRecord,
}

/// How many records there are and the hash of the last one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: String,
    version: u32,
    count: usize,
    head: Option<String>,
}

impl Manifest {
    fn new(count: usize, head: Option<String>) -> Self {
        Self {
            format: PARTITION_FORMAT.to_string(),
            version: PARTITION_VERSION,
            count,
            head,
        }
    }
}

fn check_format(format: &str, version: u32, path: &Path) -> AuditResult<()> {
    if format == PARTITION_FORMAT && version == PARTITION_VERSION {
        return Ok(());
    }
    Err(AuditError::StorageError(format!(
        "{}: format {format:?} version {version} is not supported",
        path.display()
    )))
}

/// The positions of the records of one partition, and its file.
#[derive(Default)]
struct Partition {
    positions: Vec<usize>,
    /// Length of the file up to its last complete line.
    file_len: u64,
}

/// Everything read from the files.
#[derive(Default)]
struct State {
    /// All records in chain order.
    records: Vec<AuditRecord>,
    by_id: HashMap<Uuid, usize>,
    by_statute: HashMap<String, Vec<usize>>,
    by_subject: HashMap<Uuid, Vec<usize>>,
    partitions: BTreeMap<String, Partition>,
}

impl State {
    fn head(&self) -> Option<String> {
        self.records.last().map(|r| r.record_hash.clone())
    }

    fn manifest(&self) -> Manifest {
        Manifest::new(self.records.len(), self.head())
    }

    /// Adds the next record of the chain to the indexes.
    fn push(&mut self, record: AuditRecord) {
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

    fn at<'a>(
        &'a self,
        positions: Option<&'a Vec<usize>>,
    ) -> impl Iterator<Item = &'a AuditRecord> {
        positions
            .into_iter()
            .flatten()
            .filter_map(|&n| self.records.get(n))
    }

    fn metadata(&self, key: &str, partition: &Partition) -> PartitionMetadata {
        let records: Vec<_> = self.at(Some(&partition.positions)).collect();
        let jurisdictions: BTreeSet<_> = records
            .iter()
            .filter_map(|r| r.context.metadata.get("jurisdiction"))
            .collect();
        PartitionMetadata {
            key: key.to_string(),
            record_count: records.len(),
            first_timestamp: records.first().map(|r| r.timestamp),
            last_timestamp: records.last().map(|r| r.timestamp),
            jurisdictions: jurisdictions.into_iter().cloned().collect(),
        }
    }
}

/// Partitioned storage backend (see the module documentation).
pub struct PartitionedStorage {
    config: PartitionedConfig,
    state: State,
}

fn damaged(path: &Path, why: impl std::fmt::Display) -> AuditError {
    AuditError::TamperDetected(format!("{}: {why}", path.display()))
}

/// Opens the lock file; the lock is released when it is dropped.
fn lock_file(dir: &Path) -> AuditResult<File> {
    Ok(OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?)
}

/// The file of the partition `key`: a digest, so that text of a record
/// never becomes part of a path.
fn partition_path(dir: &Path, key: &str) -> AuditResult<PathBuf> {
    let digest = legalis_crypto::canonical::canonical_digest(PARTITION_FILE_DOMAIN, &key)?;
    let hex: String = digest
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(dir.join(format!("partition-{hex}.jsonl")))
}

/// Reads one partition file: its key, the records with their positions and
/// the length of its complete lines (0 for a file without a whole header).
type PartitionContent = (Option<String>, Vec<(usize, AuditRecord)>, u64);

fn read_partition(path: &Path) -> AuditResult<PartitionContent> {
    let bytes = std::fs::read(path)?;
    // A last line without a line break is an append that did not finish.
    let complete = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |n| n + 1);
    let mut lines = bytes
        .get(..complete)
        .unwrap_or_default()
        .split_inclusive(|b| *b == b'\n');
    let Some(first) = lines.next() else {
        return Ok((None, Vec::new(), 0));
    };
    let header: FileHeader =
        serde_json::from_slice(first).map_err(|e| damaged(path, format!("line 1: {e}")))?;
    check_format(&header.format, header.version, path)?;
    let mut records = Vec::new();
    for (n, line) in lines.enumerate() {
        let line: LineIn = serde_json::from_slice(line)
            .map_err(|e| damaged(path, format!("line {}: {e}", n + 2)))?;
        records.push((line.seq, line.record));
    }
    Ok((Some(header.key), records, complete as u64))
}

fn read_manifest(dir: &Path) -> AuditResult<Option<Manifest>> {
    let path = dir.join(MANIFEST_FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| damaged(&path, e))?;
    check_format(&manifest.format, manifest.version, &path)?;
    Ok(Some(manifest))
}

fn write_manifest(dir: &Path, manifest: &Manifest) -> AuditResult<()> {
    let path = dir.join(MANIFEST_FILE);
    let temporary = dir.join(format!("{MANIFEST_FILE}.{}.tmp", Uuid::new_v4()));
    let written = write_new_file(&temporary, &serde_json::to_vec(manifest)?)
        .and_then(|()| Ok(std::fs::rename(&temporary, &path)?));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(e);
    }
    sync_parent(&path)
}

/// Reads all files. The caller holds the lock.
fn load(dir: &Path) -> AuditResult<State> {
    let mut state = State::default();
    let mut all: BTreeMap<usize, (String, AuditRecord)> = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let ours = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with("partition-") && n.ends_with(".jsonl"));
        if !ours {
            continue;
        }
        let (key, records, file_len) = read_partition(&path)?;
        let Some(key) = key else {
            // Only the beginning of a header: the first append to this
            // partition did not finish.
            continue;
        };
        if partition_path(dir, &key)? != path {
            return Err(damaged(&path, format!("holds the partition {key:?}")));
        }
        for (seq, record) in records {
            if all.insert(seq, (key.clone(), record)).is_some() {
                return Err(damaged(&path, format!("position {seq} is used twice")));
            }
        }
        state.partitions.insert(
            key,
            Partition {
                positions: Vec::new(),
                file_len,
            },
        );
    }
    let manifest = read_manifest(dir)?;
    let manifest_path = dir.join(MANIFEST_FILE);
    let counted = manifest.as_ref().map_or(0, |m| m.count);
    if all.len() < counted || all.len() > counted.saturating_add(1) {
        return Err(damaged(
            &manifest_path,
            format!(
                "counts {counted} records, the partitions hold {}",
                all.len()
            ),
        ));
    }
    for (expected, (seq, (key, record))) in all.into_iter().enumerate() {
        if seq != expected {
            return Err(damaged(
                dir,
                format!("the record at position {expected} is missing"),
            ));
        }
        if state.by_id.contains_key(&record.id) {
            return Err(damaged(
                dir,
                format!("record {} is stored twice", record.id),
            ));
        }
        if let Some(partition) = state.partitions.get_mut(&key) {
            partition.positions.push(seq);
        }
        state.push(record);
        if seq + 1 == counted && manifest.as_ref().map(|m| &m.head) != Some(&state.head()) {
            return Err(damaged(
                &manifest_path,
                format!("the record at position {seq} is not the recorded head"),
            ));
        }
    }
    Ok(state)
}

impl PartitionedStorage {
    /// Opens the partitions in the base directory, creating it if needed.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the files do not fit together (see
    /// the module documentation); [`AuditError::StorageError`] for a format
    /// of a newer release; the errors of the file system. The hashes of the
    /// records are checked by [`crate::AuditTrail::verify_integrity`].
    pub fn new(config: PartitionedConfig) -> AuditResult<Self> {
        std::fs::create_dir_all(&config.base_dir)?;
        let lock = lock_file(&config.base_dir)?;
        lock.lock_shared()?;
        let state = load(&config.base_dir)?;
        Ok(Self { config, state })
    }

    /// Gets the partition key for a record.
    fn get_partition_key(&self, record: &AuditRecord) -> String {
        let jurisdiction = || {
            record
                .context
                .metadata
                .get("jurisdiction")
                .map_or(UNKNOWN_JURISDICTION, String::as_str)
        };
        match &self.config.strategy {
            PartitionStrategy::ByDate(granularity) => granularity.partition_key(record.timestamp),
            PartitionStrategy::ByJurisdiction => jurisdiction().to_string(),
            PartitionStrategy::ByDateAndJurisdiction(granularity) => {
                format!(
                    "{}_{}",
                    granularity.partition_key(record.timestamp),
                    jurisdiction()
                )
            }
        }
    }

    /// Lists all partition keys, sorted.
    pub fn list_partitions(&self) -> Vec<String> {
        self.state.partitions.keys().cloned().collect()
    }

    /// Gets metadata for all partitions, sorted by key.
    pub fn partition_metadata(&self) -> Vec<PartitionMetadata> {
        self.state
            .partitions
            .iter()
            .map(|(key, p)| self.state.metadata(key, p))
            .collect()
    }

    /// Gets metadata for a specific partition.
    pub fn get_partition_metadata(&self, key: &str) -> Option<PartitionMetadata> {
        self.state
            .partitions
            .get(key)
            .map(|p| self.state.metadata(key, p))
    }

    /// The records of one partition in chain order; empty for an unknown
    /// key.
    pub fn partition_records(&self, key: &str) -> Vec<AuditRecord> {
        self.state
            .at(self.state.partitions.get(key).map(|p| &p.positions))
            .cloned()
            .collect()
    }

    /// Reads the files again, to see what other processes have appended.
    ///
    /// # Errors
    ///
    /// As [`PartitionedStorage::new`]; [`AuditError::TamperDetected`] when
    /// the files no longer hold the records read before. What was read
    /// before stays then.
    pub fn refresh(&mut self) -> AuditResult<()> {
        let lock = lock_file(&self.config.base_dir)?;
        lock.lock_shared()?;
        self.reload()
    }

    /// The caller holds the lock.
    fn reload(&mut self) -> AuditResult<()> {
        let state = load(&self.config.base_dir)?;
        if let Some(last) = self.state.records.len().checked_sub(1)
            && state.records.get(last).map(|r| &r.record_hash)
                != self.state.records.get(last).map(|r| &r.record_hash)
        {
            return Err(damaged(
                &self.config.base_dir,
                format!("no longer holds the {} records read before", last + 1),
            ));
        }
        self.state = state;
        Ok(())
    }

    /// Appends one record after linking it as `link` says.
    fn append(&mut self, mut record: AuditRecord, link: &Link) -> AuditResult<AuditRecord> {
        let dir = self.config.base_dir.clone();
        let lock = lock_file(&dir)?;
        lock.lock()?;
        if read_manifest(&dir)?.unwrap_or_else(|| Manifest::new(0, None)) != self.state.manifest() {
            // Another writer, or a crash between the two writes of one.
            self.reload()?;
        }
        if self.state.by_id.contains_key(&record.id) {
            return Err(AuditError::InvalidRecord(format!(
                "record {} is stored already",
                record.id
            )));
        }
        match link {
            Link::AsIs => {}
            Link::Last => record.try_relink(self.state.head())?,
            Link::Scope(scope) => {
                record.try_relink(scope.head(self.state.records.iter().rev())?)?;
            }
        }

        let key = self.get_partition_key(&record);
        let position = self.state.records.len();
        let path = partition_path(&dir, &key)?;
        let file_len = self.state.partitions.get(&key).map_or(0, |p| p.file_len);
        let mut bytes = Vec::new();
        if file_len == 0 {
            serde_json::to_writer(
                &mut bytes,
                &FileHeader {
                    format: PARTITION_FORMAT.to_string(),
                    version: PARTITION_VERSION,
                    key: key.clone(),
                },
            )?;
            bytes.push(b'\n');
        }
        serde_json::to_writer(
            &mut bytes,
            &LineOut {
                seq: position,
                record: &record,
            },
        )?;
        bytes.push(b'\n');

        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        let on_disk = file.metadata()?.len();
        if on_disk < file_len {
            return Err(damaged(&path, "is shorter than when it was read"));
        }
        if on_disk > file_len {
            // More than an unfinished line would be records this instance
            // has not read.
            if read_partition(&path)?.2 != file_len {
                return Err(damaged(&path, "holds records that are not counted"));
            }
            tracing::warn!(path = %path.display(), "removing an unfinished append");
            file.set_len(file_len)?;
        }
        file.seek(SeekFrom::Start(file_len))?;
        let written = file.write_all(&bytes).and_then(|()| file.sync_data());
        let next = Manifest::new(position + 1, Some(record.record_hash.clone()));
        let finished = written.map_err(AuditError::from).and_then(|()| {
            if file_len == 0 {
                sync_parent(&path)?;
            }
            write_manifest(&dir, &next)
        });
        if let Err(e) = finished {
            // Take the record back, unless the manifest counts it already.
            if read_manifest(&dir).ok().flatten() != Some(next)
                && let Err(undo) = file.set_len(file_len)
            {
                tracing::error!(error = %undo, "a failed append could not be taken back");
            }
            return Err(e);
        }

        let partition = self.state.partitions.entry(key).or_default();
        partition.positions.push(position);
        partition.file_len = file_len + bytes.len() as u64;
        self.state.push(record.clone());
        Ok(record)
    }
}

impl AuditStorage for PartitionedStorage {
    /// Stores `record` as it is at the next position. Use
    /// [`AuditStorage::append_linked`] to link it to the head.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when a record with this id is stored
    /// already; the errors of [`PartitionedStorage::refresh`].
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.append(record, &Link::AsIs).map(|_| ())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.append(record, &Link::Last)
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        self.append(record, &Link::Scope(scope.clone()))
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.state
            .by_id
            .get(&id)
            .and_then(|&n| self.state.records.get(n))
            .cloned()
            .ok_or(AuditError::RecordNotFound(id))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.state.records.clone())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let positions = self.state.by_statute.get(statute_id);
        Ok(self.state.at(positions).cloned().collect())
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        let positions = self.state.by_subject.get(&subject_id);
        Ok(self.state.at(positions).cloned().collect())
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .state
            .records
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        Ok(self.state.records.len())
    }

    /// The hash of the last record in chain order.
    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        Ok(self.state.head())
    }

    /// The head is the hash of the last record: setting it to that value
    /// succeeds, any other value is refused.
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] for any other hash.
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        if hash == self.state.head() {
            return Ok(());
        }
        Err(AuditError::StorageError(
            "the head of a partitioned trail is the hash of its last record and cannot be set"
                .to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use chrono::TimeZone;
    use std::collections::HashMap as StdHashMap;

    fn create_test_record_with_date(
        statute_id: &str,
        timestamp: DateTime<Utc>,
        jurisdiction: Option<&str>,
    ) -> AuditRecord {
        let mut context = DecisionContext::default();
        if let Some(j) = jurisdiction {
            context
                .metadata
                .insert("jurisdiction".to_string(), j.to_string());
        }

        let mut record = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute_id.to_string(),
            Uuid::new_v4(),
            context,
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: StdHashMap::new(),
            },
            None,
        );
        record.timestamp = timestamp;
        record
    }

    #[test]
    fn test_date_partition_granularity() {
        let timestamp = Utc::now();

        let daily = DatePartitionGranularity::Daily;
        let monthly = DatePartitionGranularity::Monthly;
        let yearly = DatePartitionGranularity::Yearly;

        assert!(daily.partition_key(timestamp).len() == 10); // YYYY-MM-DD
        assert!(monthly.partition_key(timestamp).len() == 7); // YYYY-MM
        assert!(yearly.partition_key(timestamp).len() == 4); // YYYY
    }

    #[test]
    fn test_partitioned_storage_by_date() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByDate(DatePartitionGranularity::Monthly),
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        // Create records in different months
        let jan = Utc.with_ymd_and_hms(2025, 1, 15, 0, 0, 0).unwrap();
        let feb = Utc.with_ymd_and_hms(2025, 2, 15, 0, 0, 0).unwrap();

        let record1 = create_test_record_with_date("statute-1", jan, None);
        let record2 = create_test_record_with_date("statute-2", feb, None);

        storage.store(record1).unwrap();
        storage.store(record2).unwrap();

        // Should have 2 partitions
        let partitions = storage.list_partitions();
        assert_eq!(partitions.len(), 2);
        assert!(partitions.contains(&"2025-01".to_string()));
        assert!(partitions.contains(&"2025-02".to_string()));
    }

    #[test]
    fn test_partitioned_storage_by_jurisdiction() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByJurisdiction,
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        let record1 = create_test_record_with_date("statute-1", Utc::now(), Some("US-CA"));
        let record2 = create_test_record_with_date("statute-2", Utc::now(), Some("US-NY"));

        storage.store(record1).unwrap();
        storage.store(record2).unwrap();

        let partitions = storage.list_partitions();
        assert_eq!(partitions.len(), 2);
        assert!(partitions.contains(&"US-CA".to_string()));
        assert!(partitions.contains(&"US-NY".to_string()));
    }

    #[test]
    fn test_partitioned_storage_by_both() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByDateAndJurisdiction(DatePartitionGranularity::Monthly),
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        let jan = Utc.with_ymd_and_hms(2025, 1, 15, 0, 0, 0).unwrap();
        let record = create_test_record_with_date("statute-1", jan, Some("US-CA"));

        storage.store(record).unwrap();

        let partitions = storage.list_partitions();
        assert_eq!(partitions.len(), 1);
        assert!(partitions[0].contains("2025-01"));
        assert!(partitions[0].contains("US-CA"));
    }

    #[test]
    fn test_partition_metadata() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByDate(DatePartitionGranularity::Monthly),
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        let jan = Utc.with_ymd_and_hms(2025, 1, 15, 0, 0, 0).unwrap();
        let record1 = create_test_record_with_date("statute-1", jan, Some("US-CA"));
        let record2 = create_test_record_with_date("statute-2", jan, Some("US-NY"));

        storage.store(record1).unwrap();
        storage.store(record2).unwrap();

        let metadata = storage.get_partition_metadata("2025-01").unwrap();
        assert_eq!(metadata.record_count, 2);
        assert!(metadata.jurisdictions.contains(&"US-CA".to_string()));
        assert!(metadata.jurisdictions.contains(&"US-NY".to_string()));
    }

    #[test]
    fn test_partitioned_storage_get_all() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByDate(DatePartitionGranularity::Monthly),
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        let jan = Utc.with_ymd_and_hms(2025, 1, 15, 0, 0, 0).unwrap();
        let feb = Utc.with_ymd_and_hms(2025, 2, 15, 0, 0, 0).unwrap();

        for _ in 0..3 {
            storage
                .store(create_test_record_with_date("statute-1", jan, None))
                .unwrap();
        }
        for _ in 0..2 {
            storage
                .store(create_test_record_with_date("statute-2", feb, None))
                .unwrap();
        }

        let all_records = storage.get_all().unwrap();
        assert_eq!(all_records.len(), 5);
    }

    #[test]
    fn test_partitioned_storage_count() {
        let temp_dir = tempfile::tempdir().expect("tempdir");
        let config = PartitionedConfig::new(
            temp_dir.path().to_path_buf(),
            PartitionStrategy::ByDate(DatePartitionGranularity::Yearly),
        );
        let mut storage = PartitionedStorage::new(config).unwrap();

        let timestamp = Utc::now();
        for i in 0..10 {
            storage
                .store(create_test_record_with_date(
                    &format!("statute-{}", i),
                    timestamp,
                    None,
                ))
                .unwrap();
        }

        assert_eq!(storage.count().unwrap(), 10);
    }

    fn filled(dir: &Path) -> PartitionedConfig {
        let config = PartitionedConfig::new(dir.to_path_buf(), PartitionStrategy::ByJurisdiction);
        let mut storage = PartitionedStorage::new(config.clone()).expect("open");
        for place in ["A", "B", "A"] {
            storage
                .append_linked(create_test_record_with_date("s", Utc::now(), Some(place)))
                .expect("append");
        }
        config
    }

    #[test]
    fn two_writers_form_one_chain() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = filled(dir.path());
        let mut one = PartitionedStorage::new(config.clone()).expect("open");
        let mut two = PartitionedStorage::new(config.clone()).expect("open");
        for storage in [&mut one, &mut two] {
            storage
                .append_linked(create_test_record_with_date("s", Utc::now(), Some("B")))
                .expect("append");
        }
        one.refresh().expect("refresh");
        for storage in [one, two] {
            assert_eq!(storage.count().expect("count"), 5);
            let trail = crate::AuditTrail::with_storage(Box::new(storage));
            assert!(trail.verify_integrity().expect("verify"));
        }
    }

    #[test]
    fn missing_and_damaged_records_are_noticed_on_open() {
        let is_tampered = |config: PartitionedConfig| {
            matches!(
                PartitionedStorage::new(config),
                Err(AuditError::TamperDetected(_))
            )
        };
        // The last record cut off, a partition deleted, a line damaged, a
        // file renamed to another partition.
        let dir = tempfile::tempdir().expect("tempdir");
        let config = filled(dir.path());
        let a = partition_path(dir.path(), "A").expect("path");
        let b = partition_path(dir.path(), "B").expect("path");
        let intact = std::fs::read_to_string(&a).expect("read");
        let cut: String = intact.split_inclusive('\n').take(2).collect();
        std::fs::write(&a, cut).expect("write");
        assert!(is_tampered(config.clone()));
        std::fs::write(&a, intact.replacen("\"seq\"", "\"sex\"", 1)).expect("write");
        assert!(is_tampered(config.clone()));
        std::fs::remove_file(&a).expect("remove");
        assert!(is_tampered(config.clone()));
        std::fs::write(&a, &intact).expect("write");
        assert!(PartitionedStorage::new(config.clone()).is_ok());
        std::fs::rename(&b, dir.path().join("partition-00.jsonl")).expect("rename");
        assert!(is_tampered(config));
    }

    #[test]
    fn an_interrupted_append_is_taken_over_or_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let config = filled(dir.path());
        let manifest_path = dir.path().join(MANIFEST_FILE);
        let a = partition_path(dir.path(), "A").expect("path");
        let before = std::fs::read(&manifest_path).expect("read");
        let text = std::fs::read(&a).expect("read");

        // Half a line: not part of the trail, removed by the next append.
        std::fs::write(&a, [text.as_slice(), b"{\"seq\":3,"].concat()).expect("write");
        let mut storage = PartitionedStorage::new(config.clone()).expect("open");
        assert_eq!(storage.count().expect("count"), 3);
        storage
            .append_linked(create_test_record_with_date("s", Utc::now(), Some("A")))
            .expect("append");
        drop(storage);

        // The record written, the manifest not: the record counts.
        std::fs::write(&manifest_path, before).expect("write");
        let mut storage = PartitionedStorage::new(config.clone()).expect("open");
        assert_eq!(storage.count().expect("count"), 4);
        storage
            .append_linked(create_test_record_with_date("s", Utc::now(), Some("A")))
            .expect("append");
        let trail = crate::AuditTrail::with_storage(Box::new(
            PartitionedStorage::new(config).expect("open"),
        ));
        assert_eq!(trail.try_count().expect("count"), 5);
        assert!(trail.verify_integrity().expect("verify"));
    }

    #[test]
    fn stored_ids_and_foreign_heads_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut storage = PartitionedStorage::new(filled(dir.path())).expect("open");
        let again = storage.get_all().expect("all").remove(0);
        assert!(storage.store(again).is_err());
        assert!(storage.set_last_hash(Some("sha256:00".into())).is_err());
        let head = storage.get_last_hash().expect("head");
        storage.set_last_hash(head).expect("same head");
        assert_eq!(storage.partition_records("A").len(), 2);
        assert!(storage.partition_records("C").is_empty());
    }
}
