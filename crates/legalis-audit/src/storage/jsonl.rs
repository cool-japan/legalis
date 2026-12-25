//! JSONL (JSON Lines) file-based storage backend.
//!
//! One record per line, in chain order (the line order is the record
//! sequence).
//!
//! # Concurrency and durability
//!
//! Every append takes an exclusive lock on the file
//! ([`std::fs::File::lock`], an advisory lock that every process using this
//! module honours), reads whatever other processes appended since this
//! instance last looked, links the record onto the real last record, writes
//! the complete line with one `write_all` in append mode and `fsync`s it
//! before the lock is released. Two processes appending to one log therefore
//! form one chain; they can no longer join two records on one line or link
//! two records onto the same predecessor. Readers take a shared lock, so they
//! never see half a line. Programs that write the file without the lock
//! (releases up to 0.1.6 did) are not covered.
//!
//! # Damaged files
//!
//! Opening a file never fails because of one bad line: every line that is
//! not a record is reported with its line number by
//! [`AuditStorage::storage_faults`] (and so by
//! [`crate::AuditTrail::verify_integrity`], which fails while any exist),
//! and the other records stay readable. An append is refused while the last
//! line is unreadable or incomplete (the head the new record would link to
//! is unknown). [`repair_jsonl`] splits lines that hold several complete
//! records, moves everything else that is unreadable to a quarantine file,
//! keeps a backup of the original and reports what it did.
//! [`migrate_jsonl_file`] re-seals a log written by 0.1.6 in the current
//! hash format.

use crate::storage::{AuditStorage, ChainScope, HeadScan, Link, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use uuid::Uuid;

#[path = "jsonl_repair.rs"]
pub(crate) mod repair;

pub use repair::{JsonlRepairReport, SplitLine, migrate_jsonl_file, repair_jsonl};

/// The longest line this module reads as a record (64 MiB). A longer line is
/// reported as a fault, never parsed.
pub const MAX_LINE_BYTES: usize = 64 * 1024 * 1024;

/// How many times an append re-opens a file that was replaced (by
/// [`repair_jsonl`] or [`migrate_jsonl_file`] in another process) between
/// opening and locking it.
const REOPEN_ATTEMPTS: usize = 8;

/// What this instance has read of the file.
#[derive(Debug, Default)]
struct ReadState {
    /// Bytes of the file consumed (always just after a newline).
    offset: u64,
    /// Complete lines consumed.
    lines: usize,
    /// Unreadable complete lines.
    faults: Vec<StorageFault>,
    /// For each unreadable line, how many records precede it.
    unreadable_after: Vec<usize>,
    /// An incomplete last line (no newline), as a fault.
    partial_tail: Option<StorageFault>,
    /// Whether the last non-blank complete line was unreadable.
    last_line_unreadable: bool,
    /// Identity of the file that was read.
    identity: Option<FileIdentity>,
}

/// Identity of an open file, to notice that the path now names another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FileIdentity {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(not(unix))]
    len: u64,
    #[cfg(not(unix))]
    modified: Option<std::time::SystemTime>,
}

impl FileIdentity {
    fn of(meta: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            Self {
                dev: meta.dev(),
                ino: meta.ino(),
            }
        }
        #[cfg(not(unix))]
        {
            // Without a stable file index, length and modification time are
            // the best available evidence that the path still names the file.
            Self {
                len: meta.len(),
                modified: meta.modified().ok(),
            }
        }
    }
}

/// Whether the open `file` is still the file at `path`.
pub(super) fn still_at_path(file: &File, path: &Path) -> AuditResult<bool> {
    let open = FileIdentity::of(&file.metadata()?);
    match std::fs::metadata(path) {
        Ok(meta) => Ok(FileIdentity::of(&meta) == open),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// One classified line of a JSONL file.
pub(super) enum Line<'a> {
    Blank,
    Record(Box<AuditRecord>),
    Unreadable { reason: String, bytes: &'a [u8] },
}

/// Classifies one complete line (without its newline).
pub(super) fn classify(bytes: &[u8]) -> Line<'_> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Line::Blank;
    }
    if bytes.len() > MAX_LINE_BYTES {
        return Line::Unreadable {
            reason: format!("line longer than {MAX_LINE_BYTES} bytes"),
            bytes,
        };
    }
    match serde_json::from_slice::<AuditRecord>(bytes) {
        Ok(record) => Line::Record(Box::new(record)),
        Err(e) => {
            let values = serde_json::Deserializer::from_slice(bytes)
                .into_iter::<serde_json::Value>()
                .take_while(Result::is_ok)
                .count();
            let reason = if values > 1 {
                format!(
                    "{values} JSON values on one line (records joined by a concurrent \
                     append; repair_jsonl splits them): {e}"
                )
            } else {
                format!("not an audit record: {e}")
            };
            Line::Unreadable { reason, bytes }
        }
    }
}

/// JSONL file-based audit storage.
pub struct JsonlStorage {
    path: PathBuf,
    cache: Arc<RwLock<Vec<AuditRecord>>>,
    last_hash: Arc<RwLock<Option<String>>>,
    state: Arc<Mutex<ReadState>>,
}

fn lock_error(what: &str, e: impl std::fmt::Display) -> AuditError {
    AuditError::StorageError(format!("Failed to acquire {what} lock: {e}"))
}

impl JsonlStorage {
    /// Creates a new JSONL storage at the given path, reading the records
    /// already in it.
    ///
    /// Unreadable lines do not make this fail; they are reported by
    /// [`AuditStorage::storage_faults`].
    ///
    /// # Errors
    ///
    /// [`AuditError::IoError`] when the directory cannot be created or the
    /// file cannot be read or locked.
    pub fn new<P: AsRef<Path>>(path: P) -> AuditResult<Self> {
        let path = path.as_ref().to_path_buf();

        // Create parent directory if it doesn't exist
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let storage = Self {
            path,
            cache: Arc::new(RwLock::new(Vec::new())),
            last_hash: Arc::new(RwLock::new(None)),
            state: Arc::new(Mutex::new(ReadState::default())),
        };
        storage.refresh()?;
        Ok(storage)
    }

    /// The path of the file.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Reads the records other processes appended since this instance last
    /// looked (under a shared lock). A file that was replaced or shortened is
    /// read again from the start.
    ///
    /// # Errors
    ///
    /// [`AuditError::IoError`] when the file cannot be read or locked.
    pub fn refresh(&self) -> AuditResult<()> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return self.reset_to_empty();
            }
            Err(e) => return Err(e.into()),
        };
        file.lock_shared()?;
        let result = self.sync_from(&mut file);
        file.unlock()?;
        result
    }

    /// Repairs the file in place (see [`repair_jsonl`]) and reads it again.
    ///
    /// # Errors
    ///
    /// As [`repair_jsonl`].
    pub fn repair(&mut self) -> AuditResult<JsonlRepairReport> {
        let report = repair_jsonl(&self.path)?;
        self.refresh()?;
        Ok(report)
    }

    /// Re-seals the file in place in the current hash format (see
    /// [`migrate_jsonl_file`]) and reads it again.
    ///
    /// # Errors
    ///
    /// As [`migrate_jsonl_file`].
    pub fn migrate_in_place(&mut self) -> AuditResult<crate::chain::ChainMigrationReport> {
        let report = migrate_jsonl_file(&self.path)?;
        self.refresh()?;
        Ok(report)
    }

    fn reset_to_empty(&self) -> AuditResult<()> {
        let mut state = self.state.lock().map_err(|e| lock_error("state", e))?;
        let mut cache = self.cache.write().map_err(|e| lock_error("write", e))?;
        let mut head = self.last_hash.write().map_err(|e| lock_error("hash", e))?;
        *state = ReadState::default();
        cache.clear();
        *head = None;
        Ok(())
    }

    /// Brings the cache up to date with `file` (which the caller has
    /// locked).
    fn sync_from(&self, file: &mut File) -> AuditResult<()> {
        let meta = file.metadata()?;
        let identity = FileIdentity::of(&meta);
        let len = meta.len();
        let mut state = self.state.lock().map_err(|e| lock_error("state", e))?;
        let mut cache = self.cache.write().map_err(|e| lock_error("write", e))?;
        let mut head = self.last_hash.write().map_err(|e| lock_error("hash", e))?;

        if state.identity != Some(identity) || len < state.offset {
            *state = ReadState::default();
            cache.clear();
            *head = None;
        }
        state.identity = Some(identity);
        if len == state.offset {
            return Ok(());
        }
        file.seek(SeekFrom::Start(state.offset))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;

        let mut consumed = 0usize;
        state.partial_tail = None;
        while consumed < bytes.len() {
            let rest = &bytes[consumed..];
            let Some(newline) = rest.iter().position(|&b| b == b'\n') else {
                state.partial_tail = Some(StorageFault::new(
                    format!("line {}", state.lines + 1),
                    format!(
                        "incomplete line of {} bytes without a newline (a torn write); \
                         repair_jsonl quarantines it",
                        rest.len()
                    ),
                ));
                break;
            };
            let line = &rest[..newline];
            state.lines += 1;
            match classify(line) {
                Line::Blank => {}
                Line::Record(record) => {
                    *head = Some(record.record_hash.clone());
                    cache.push(*record);
                    state.last_line_unreadable = false;
                }
                Line::Unreadable { reason, .. } => {
                    let fault = StorageFault::new(format!("line {}", state.lines), reason);
                    state.faults.push(fault);
                    state.unreadable_after.push(cache.len());
                    state.last_line_unreadable = true;
                }
            }
            consumed += newline + 1;
        }
        state.offset += consumed as u64;
        Ok(())
    }

    /// Appends one record under an exclusive file lock after linking it as
    /// `link` says.
    fn locked_append(&self, record: AuditRecord, link: &Link) -> AuditResult<AuditRecord> {
        for _ in 0..REOPEN_ATTEMPTS {
            let mut file = OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(&self.path)?;
            file.lock()?;
            if !still_at_path(&file, &self.path)? {
                // Replaced by a repair or migration between open and lock.
                drop(file);
                continue;
            }
            let result = self.append_locked(&mut file, record, link);
            file.unlock()?;
            return result;
        }
        Err(AuditError::StorageError(format!(
            "{}: the file kept being replaced while appending",
            self.path.display()
        )))
    }

    /// The head of one of several chains in the file. An unreadable line
    /// after it may have been a later record of the same chain, so the head
    /// is unknown then.
    fn scoped_head_for_append(&self, scope: &ChainScope) -> AuditResult<Option<String>> {
        let state = self.state.lock().map_err(|e| lock_error("state", e))?;
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        let mut scan = HeadScan::new(scope);
        let mut records_to_head = 0;
        for (position, record) in cache.iter().enumerate().rev() {
            let done = scan.visit(record);
            if scan.has_head() && records_to_head == 0 {
                records_to_head = position + 1;
            }
            if done {
                break;
            }
        }
        if let Some((_, fault)) = state
            .unreadable_after
            .iter()
            .zip(&state.faults)
            .find(|(records, _)| **records >= records_to_head)
        {
            return Err(AuditError::StorageError(format!(
                "{}: refusing to append, an unreadable line may be the last record of the chain \
                 ({fault}); run repair_jsonl",
                self.path.display()
            )));
        }
        scan.finish()
    }

    fn append_locked(
        &self,
        file: &mut File,
        mut record: AuditRecord,
        link: &Link,
    ) -> AuditResult<AuditRecord> {
        self.sync_from(file)?;
        {
            let state = self.state.lock().map_err(|e| lock_error("state", e))?;
            if let Some(tail) = &state.partial_tail {
                return Err(AuditError::StorageError(format!(
                    "{}: refusing to append after an incomplete line ({tail}); run repair_jsonl",
                    self.path.display()
                )));
            }
            if state.last_line_unreadable {
                let last = state
                    .faults
                    .last()
                    .map(ToString::to_string)
                    .unwrap_or_default();
                return Err(AuditError::StorageError(format!(
                    "{}: refusing to append, the last line is unreadable so the chain head is \
                     unknown ({last}); run repair_jsonl",
                    self.path.display()
                )));
            }
        }
        match link {
            Link::AsIs => {}
            Link::Last => {
                let head = {
                    let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
                    cache.last().map(|r| r.record_hash.clone())
                };
                record.try_relink(head)?;
            }
            Link::Scope(scope) => record.try_relink(self.scoped_head_for_append(scope)?)?,
        }
        let mut line = serde_json::to_vec(&record)?;
        line.push(b'\n');
        file.write_all(&line)?;
        file.sync_data()?;

        let mut state = self.state.lock().map_err(|e| lock_error("state", e))?;
        let mut cache = self.cache.write().map_err(|e| lock_error("write", e))?;
        let mut head = self.last_hash.write().map_err(|e| lock_error("hash", e))?;
        state.offset += line.len() as u64;
        state.lines += 1;
        state.identity = Some(FileIdentity::of(&file.metadata()?));
        *head = Some(record.record_hash.clone());
        cache.push(record.clone());
        Ok(record)
    }
}

impl AuditStorage for JsonlStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.locked_append(record, &Link::AsIs).map(|_| ())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.locked_append(record, &Link::Last)
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        self.locked_append(record, &Link::Scope(scope.clone()))
    }

    fn scoped_head(&self, scope: &ChainScope) -> AuditResult<Option<String>> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        scope.head(cache.iter().rev())
    }

    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        let state = self.state.lock().map_err(|e| lock_error("state", e))?;
        let mut faults = state.faults.clone();
        faults.extend(state.partial_tail.clone());
        Ok(faults)
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        cache
            .iter()
            .find(|r| r.id == id)
            .cloned()
            .ok_or(AuditError::RecordNotFound(id))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        Ok(cache.clone())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        Ok(cache
            .iter()
            .filter(|r| r.statute_id == statute_id)
            .cloned()
            .collect())
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        Ok(cache
            .iter()
            .filter(|r| r.subject_id == subject_id)
            .cloned()
            .collect())
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        Ok(cache
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        let cache = self.cache.read().map_err(|e| lock_error("read", e))?;
        Ok(cache.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        let hash = self.last_hash.read().map_err(|e| lock_error("hash", e))?;
        Ok(hash.clone())
    }

    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        let mut last_hash = self.last_hash.write().map_err(|e| lock_error("hash", e))?;
        *last_hash = hash;
        Ok(())
    }
}

#[cfg(test)]
#[path = "jsonl_tests.rs"]
mod tests;
