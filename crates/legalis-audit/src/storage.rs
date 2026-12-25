//! Storage backends for audit trails.
//!
//! Every back end returns records in chain order (the order they were
//! appended): the in-memory, encrypted, JSONL, append-only and S3 back ends
//! by position, the partitioned and SQL back ends by a sequence number stored
//! with each record, the partition-tolerant back end in its merged order. The
//! SQL schema version is [`AUDIT_SCHEMA_VERSION`].

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use std::sync::Arc;
use uuid::Uuid;

pub mod append_only;
pub mod cached;
pub mod encrypted;
pub mod jsonl;
pub mod memory;
pub mod partition_tolerant;
pub mod partitioned;
#[cfg(feature = "postgres")]
pub mod postgres;
pub mod s3;
pub(crate) mod sql;
pub mod sqlite;
pub mod tiered;

pub use sql::AUDIT_SCHEMA_VERSION;

/// Trait for audit trail storage backends.
pub trait AuditStorage: Send + Sync {
    /// Stores a new audit record.
    fn store(&mut self, record: AuditRecord) -> AuditResult<()>;

    /// Retrieves a record by ID.
    fn get(&self, id: Uuid) -> AuditResult<AuditRecord>;

    /// Retrieves all records.
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>>;

    /// Retrieves records by statute ID.
    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>>;

    /// Retrieves records by subject ID.
    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>>;

    /// Retrieves records within a time range.
    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>>;

    /// Returns the total number of records.
    fn count(&self) -> AuditResult<usize>;

    /// Gets the hash of the last record in the chain.
    fn get_last_hash(&self) -> AuditResult<Option<String>>;

    /// Updates the last hash.
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()>;

    /// Removes a record by ID, returning `true` if a record was removed.
    ///
    /// This is an *optional* capability. The default implementation is a no-op
    /// that returns `Ok(false)` ("removal not supported by this backend"), so
    /// append-only / forensic backends stay immutable and every existing
    /// implementation keeps compiling unchanged.
    ///
    /// Backends that own their storage (e.g. [`memory::MemoryStorage`]) override
    /// it to physically delete the record. It is used by
    /// [`crate::scale::MultiTierStore`] to physically migrate a record out of
    /// its source tier; when a source tier does not support removal the
    /// migration degrades gracefully to a logical (copy-only) migration.
    fn remove(&mut self, _id: Uuid) -> AuditResult<bool> {
        Ok(false)
    }

    /// Links `record` onto the current chain head, stores it and advances
    /// the head, returning the record as stored.
    ///
    /// The provided implementation does `get_last_hash`, `store`,
    /// `set_last_hash` in turn, which is only as atomic as the back end makes
    /// those three calls. The back ends of this crate that persist records
    /// (JSONL, SQLite, PostgreSQL) and the in-memory back end override it so
    /// that the head is read and the record written as one unit (a file lock
    /// or a transaction); custom back ends that can do the same should
    /// override it too.
    ///
    /// # Errors
    ///
    /// The storage errors, and [`crate::AuditError::InvalidRecord`] for a
    /// record that cannot be hashed.
    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        let mut record = record;
        record.try_relink(self.get_last_hash()?)?;
        self.store(record.clone())?;
        self.set_last_hash(Some(record.record_hash.clone()))?;
        Ok(record)
    }

    /// Links `record` onto the last record of the chain that `scope`
    /// selects (one of several chains in this back end, for example a
    /// tenant's) and stores it, returning the record as stored.
    ///
    /// The provided implementation reads all records, then stores: enough
    /// for a back end with one owner. The back ends of this crate that
    /// several writers can share (JSONL, SQLite, PostgreSQL, S3, append-only
    /// and the in-memory one) find the head and write under one lock or
    /// transaction. A wrapper must forward this method to what it wraps.
    ///
    /// # Errors
    ///
    /// [`crate::AuditError::TamperDetected`] when the scope's known head
    /// ([`ChainScope::with_known_head`]) is gone; otherwise as
    /// [`AuditStorage::append_linked`].
    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        let mut record = record;
        record.try_relink(self.scoped_head(scope)?)?;
        self.store(record.clone())?;
        Ok(record)
    }

    /// The hash of the last record of the chain that `scope` selects.
    ///
    /// # Errors
    ///
    /// [`crate::AuditError::TamperDetected`] when the scope's known head is
    /// gone; the storage errors.
    fn scoped_head(&self, scope: &ChainScope) -> AuditResult<Option<String>> {
        scope.head(self.get_all()?.iter().rev())
    }

    /// Entries the back end holds but cannot read (for example a corrupt
    /// line of a JSONL file), and other evidence that records are missing
    /// (an SQL chain head that is not the last row). The provided
    /// implementation reports none.
    ///
    /// [`crate::AuditTrail::verify_integrity`] fails while any exist, since
    /// an unreadable entry is a record whose integrity cannot be shown.
    ///
    /// # Errors
    ///
    /// The storage errors.
    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        Ok(Vec::new())
    }
}

/// Selects one of several hash chains that share a back end
/// ([`AuditStorage::append_linked_scoped`]).
#[derive(Clone)]
pub struct ChainScope {
    selects: Arc<dyn Fn(&AuditRecord) -> bool + Send + Sync>,
    known_head: Option<String>,
}

impl std::fmt::Debug for ChainScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChainScope")
            .field("known_head", &self.known_head)
            .finish_non_exhaustive()
    }
}

impl ChainScope {
    /// The chain of the records for which `selects` is true.
    pub fn new(selects: impl Fn(&AuditRecord) -> bool + Send + Sync + 'static) -> Self {
        Self {
            selects: Arc::new(selects),
            known_head: None,
        }
    }

    /// Requires a record with this hash in the chain (other writers may
    /// have appended after it): its absence means that records were removed.
    #[must_use]
    pub fn with_known_head(mut self, head: Option<String>) -> Self {
        self.known_head = head;
        self
    }

    /// The hash given to [`ChainScope::with_known_head`].
    #[must_use]
    pub fn known_head(&self) -> Option<&str> {
        self.known_head.as_deref()
    }

    /// Whether `record` belongs to the chain.
    #[must_use]
    pub fn selects(&self, record: &AuditRecord) -> bool {
        (self.selects)(record)
    }

    /// The head of the chain among `newest_first`.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the known head is not among them.
    pub fn head<'a>(
        &self,
        newest_first: impl IntoIterator<Item = &'a AuditRecord>,
    ) -> AuditResult<Option<String>> {
        let mut scan = HeadScan::new(self);
        for record in newest_first {
            if scan.visit(record) {
                break;
            }
        }
        scan.finish()
    }
}

/// An incremental [`ChainScope::head`].
pub(crate) struct HeadScan<'a> {
    scope: &'a ChainScope,
    head: Option<String>,
    missing: Option<&'a str>,
}

impl<'a> HeadScan<'a> {
    pub(crate) fn new(scope: &'a ChainScope) -> Self {
        Self {
            scope,
            head: None,
            missing: scope.known_head.as_deref(),
        }
    }

    /// Whether the head has been seen.
    pub(crate) fn has_head(&self) -> bool {
        self.head.is_some()
    }

    /// Takes the next older record; `true` when no older one is needed.
    pub(crate) fn visit(&mut self, record: &AuditRecord) -> bool {
        if self.scope.selects(record) {
            if self.head.is_none() {
                self.head = Some(record.record_hash.clone());
            }
            if self.missing == Some(record.record_hash.as_str()) {
                self.missing = None;
            }
        }
        self.head.is_some() && self.missing.is_none()
    }

    pub(crate) fn finish(self) -> AuditResult<Option<String>> {
        match self.missing {
            Some(hash) => Err(AuditError::TamperDetected(format!(
                "the storage no longer holds the record {hash} that ended the chain before"
            ))),
            None => Ok(self.head),
        }
    }
}

/// How an append links the record it writes.
#[derive(Debug, Clone)]
pub(crate) enum Link {
    /// Not at all: the record is written as it is.
    AsIs,
    /// Onto the last record of the back end.
    Last,
    /// Onto the last record of one chain in it.
    Scope(ChainScope),
}

/// An entry that a storage back end holds but cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct StorageFault {
    /// Where the entry is (for example `line 17` of a JSONL file).
    pub location: String,
    /// Why it cannot be read.
    pub reason: String,
}

impl StorageFault {
    /// A fault at `location` for `reason`.
    pub fn new(location: impl Into<String>, reason: impl Into<String>) -> Self {
        Self {
            location: location.into(),
            reason: reason.into(),
        }
    }
}

impl std::fmt::Display for StorageFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.location, self.reason)
    }
}
