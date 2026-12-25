//! S3-compatible object storage backend for audit trails.
//!
//! Works with Amazon S3 and with S3-compatible stores (MinIO, Ceph,
//! DigitalOcean Spaces, ...), through `legalis_net::blob` (SigV4-signed
//! requests over legalis-net's TLS-correct HTTP client; cargo feature
//! `blob-s3`, on by default).
//!
//! # Layout
//!
//! Every record is one object, `<prefix>records/<position>.json`, where
//! `<position>` is the record's 0-based place in the chain written as 20
//! decimal digits. The object is
//! `{"format": "legalis-audit-s3-record", "version": 1, "seq": <position>,
//! "record": {..}}`. There is no separate index or head object: opening a
//! store lists `<prefix>records/` and reads every object in order, and the
//! chain head is the hash of the last record. A store therefore survives
//! the process: reopening it recovers every record and the chain.
//!
//! # Appends
//!
//! A record is written with a conditional put (`If-None-Match: *`) at the
//! next position, so two writers can never both write the same position.
//! [`AuditStorage::append_linked`] links the record to the head; when
//! another writer took the position first, the store re-reads the objects
//! and links again (at most [`MAX_APPEND_ATTEMPTS`] times). When the
//! outcome of a put is unknown (a timeout, a broken connection, a 5xx
//! answer), the error says so ([`AuditError::is_outcome_unknown`]) and the
//! next operation re-reads the store first, which shows whether the record
//! arrived; it is never reported as stored before that. An object that
//! another writer stored at our position by mistake is never overwritten.
//!
//! # What is checked
//!
//! Objects that cannot be read, objects at unexpected keys, a missing
//! position and a record id used twice are reported by
//! [`AuditStorage::storage_faults`] (so [`crate::AuditTrail::verify_integrity`]
//! fails), and appends are refused while any exist. Record hashes and links
//! are checked by [`crate::AuditTrail::verify_integrity`], not here.
//! Anyone with write access to the bucket can rewrite it: anchor or sign
//! chain heads ([`crate::integrity`]) for evidence against that.
//!
//! Reads are served from the records loaded at open (or the last
//! [`S3Storage::refresh`]); call `refresh` to see records that other
//! writers appended since.

use crate::storage::{AuditStorage, ChainScope, Link, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;
use uuid::Uuid;

/// The `format` field of every record object.
pub const S3_RECORD_FORMAT: &str = "legalis-audit-s3-record";

/// The `version` field of every record object.
pub const S3_RECORD_VERSION: u32 = 1;

/// How often [`AuditStorage::append_linked`] tries again after another
/// writer took the next position.
pub const MAX_APPEND_ATTEMPTS: usize = 3;

/// Configuration for S3-compatible storage.
#[derive(Clone)]
pub struct S3Config {
    /// S3 endpoint URL (e.g., "<https://s3.amazonaws.com>" or "<http://localhost:9000>" for MinIO)
    pub endpoint: String,
    /// S3 bucket name
    pub bucket: String,
    /// Access key ID
    pub access_key: String,
    /// Secret access key
    pub secret_key: String,
    /// Region (e.g., "us-east-1")
    pub region: String,
    /// Path prefix for all audit records (e.g., "audit-logs/")
    pub prefix: String,
}

impl std::fmt::Debug for S3Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Config")
            .field("endpoint", &self.endpoint)
            .field("bucket", &self.bucket)
            .field("access_key", &self.access_key)
            .field("secret_key", &"REDACTED")
            .field("region", &self.region)
            .field("prefix", &self.prefix)
            .finish()
    }
}

impl S3Config {
    /// Creates a new S3 configuration.
    pub fn new(
        endpoint: String,
        bucket: String,
        access_key: String,
        secret_key: String,
        region: String,
        prefix: String,
    ) -> Self {
        Self {
            endpoint,
            bucket,
            access_key,
            secret_key,
            region,
            prefix,
        }
    }

    /// Creates a configuration for Amazon S3.
    pub fn aws(bucket: String, access_key: String, secret_key: String, region: String) -> Self {
        Self::new(
            format!("https://s3.{}.amazonaws.com", region),
            bucket,
            access_key,
            secret_key,
            region,
            String::new(),
        )
    }

    /// Creates a configuration for MinIO.
    pub fn minio(endpoint: String, bucket: String, access_key: String, secret_key: String) -> Self {
        Self::new(
            endpoint,
            bucket,
            access_key,
            secret_key,
            "us-east-1".to_string(),
            String::new(),
        )
    }

    /// The key prefix of the record objects.
    #[cfg(feature = "blob-s3")]
    fn records_prefix(&self) -> String {
        format!("{}records/", self.prefix)
    }

    #[cfg(feature = "blob-s3")]
    fn record_key(&self, seq: u64) -> String {
        format!("{}{seq:020}.json", self.records_prefix())
    }

    fn check(&self) -> AuditResult<()> {
        let missing = [
            ("endpoint", &self.endpoint),
            ("bucket", &self.bucket),
            ("region", &self.region),
            ("access key", &self.access_key),
            ("secret key", &self.secret_key),
        ]
        .into_iter()
        .filter(|(_, v)| v.trim().is_empty())
        .map(|(n, _)| n)
        .collect::<Vec<_>>();
        if missing.is_empty() {
            Ok(())
        } else {
            Err(AuditError::storage_backend(
                legalis_core::backend::BackendError::not_configured(format!(
                    "S3 storage {}",
                    missing.join(", ")
                )),
            ))
        }
    }
}

/// Connection options of an [`S3Storage`].
#[derive(Debug, Clone, Default)]
pub struct S3StorageOptions {
    #[cfg(feature = "blob-s3")]
    http_options: Option<legalis_net::HttpClientOptions>,
    #[cfg(feature = "blob-s3")]
    retry_policy: Option<legalis_net::http::RetryPolicy>,
    path_style: Option<bool>,
    attempt_timeout: Option<Duration>,
}

impl S3StorageOptions {
    /// The defaults: legalis-net's HTTP client options, path-style
    /// addressing for every endpoint except `*.amazonaws.com`, legalis-net's
    /// per-attempt limit.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The HTTP client options (trust roots, proxies, timeouts).
    #[cfg(feature = "blob-s3")]
    #[must_use]
    pub fn http_options(mut self, options: legalis_net::HttpClientOptions) -> Self {
        self.http_options = Some(options);
        self
    }

    /// The retry policy of the client (legalis-net's default otherwise;
    /// only requests that are safe to repeat are retried, and a repeated
    /// conditional put that finds its own record counts as stored).
    #[cfg(feature = "blob-s3")]
    #[must_use]
    pub fn retry_policy(mut self, policy: legalis_net::http::RetryPolicy) -> Self {
        self.retry_policy = Some(policy);
        self
    }

    /// Path-style (`<endpoint>/<bucket>/<key>`) or virtual-host addressing.
    #[must_use]
    pub fn path_style(mut self, path_style: bool) -> Self {
        self.path_style = Some(path_style);
        self
    }

    /// The limit of one request attempt.
    #[must_use]
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = Some(timeout);
        self
    }
}

/// The records as read from the store.
#[derive(Debug, Default)]
struct Index {
    records: Vec<AuditRecord>,
    by_id: HashMap<Uuid, usize>,
    by_statute: HashMap<String, Vec<usize>>,
    by_subject: HashMap<Uuid, Vec<usize>>,
    faults: Vec<StorageFault>,
    /// The next position to write (one past the highest position seen).
    #[cfg_attr(not(feature = "blob-s3"), allow(dead_code))]
    next_seq: u64,
    /// A put whose outcome is unknown: re-read before anything else.
    uncertain: bool,
}

impl Index {
    #[cfg(feature = "blob-s3")]
    fn push(&mut self, record: AuditRecord) {
        let position = self.records.len();
        if self.by_id.insert(record.id, position).is_some() {
            self.faults.push(StorageFault::new(
                format!("position {position}"),
                format!("record id {} is used more than once", record.id),
            ));
        }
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

    fn select(&self, positions: Option<&Vec<usize>>) -> Vec<AuditRecord> {
        positions
            .map(|p| {
                p.iter()
                    .filter_map(|&i| self.records.get(i).cloned())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn head(&self) -> Option<String> {
        self.records.last().map(|r| r.record_hash.clone())
    }
}

#[cfg(feature = "blob-s3")]
mod backend;

/// S3-compatible object storage backend (see the module documentation).
pub struct S3Storage {
    config: S3Config,
    inner: Mutex<Inner>,
}

struct Inner {
    #[cfg(feature = "blob-s3")]
    worker: crate::bridge::Worker<legalis_net::blob::BlobClient>,
    index: Index,
}

impl std::fmt::Debug for S3Storage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("S3Storage")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl S3Storage {
    /// Opens the store with the default options: lists and reads every
    /// record object (see the module documentation).
    ///
    /// # Errors
    ///
    /// A not-configured error ([`AuditError::is_not_configured`]) when the
    /// endpoint, bucket, region or a credential is empty; an unsupported
    /// error without the `blob-s3` feature; [`AuditError::StorageError`]
    /// when the store cannot be listed or read.
    pub fn new(config: S3Config) -> AuditResult<Self> {
        Self::open_with(config, S3StorageOptions::new())
    }

    /// [`S3Storage::new`] with connection options.
    ///
    /// # Errors
    ///
    /// As [`S3Storage::new`].
    pub fn open_with(config: S3Config, options: S3StorageOptions) -> AuditResult<Self> {
        config.check()?;
        #[cfg(feature = "blob-s3")]
        {
            let worker = backend::start(&config, options)?;
            let mut inner = Inner {
                worker,
                index: Index::default(),
            };
            backend::reload(&config, &mut inner)?;
            Ok(Self {
                config,
                inner: Mutex::new(inner),
            })
        }
        #[cfg(not(feature = "blob-s3"))]
        {
            let _ = options;
            Err(AuditError::storage_backend(
                legalis_core::backend::BackendError::unsupported(
                    "S3 storage (cargo feature blob-s3 of legalis-audit)",
                ),
            ))
        }
    }

    fn lock(&self) -> AuditResult<MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| AuditError::StorageError("the S3 storage lock is poisoned".into()))
    }

    /// The state, re-read first when an earlier put had an unknown outcome.
    fn current(&self) -> AuditResult<MutexGuard<'_, Inner>> {
        let mut inner = self.lock()?;
        if inner.index.uncertain {
            self.reload(&mut inner)?;
        }
        Ok(inner)
    }

    fn reload(&self, inner: &mut Inner) -> AuditResult<()> {
        #[cfg(feature = "blob-s3")]
        {
            backend::reload(&self.config, inner)
        }
        #[cfg(not(feature = "blob-s3"))]
        {
            let _ = inner;
            Err(AuditError::unsupported("S3 storage"))
        }
    }

    /// Re-reads every record object from the store (to see records other
    /// writers appended, or after an error).
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the store cannot be listed or
    /// read; the records read before stay unchanged then.
    pub fn refresh(&self) -> AuditResult<()> {
        let mut inner = self.lock()?;
        self.reload(&mut inner)
    }

    /// The configuration.
    pub fn config(&self) -> &S3Config {
        &self.config
    }

    fn write(&self, record: AuditRecord, link: &Link) -> AuditResult<AuditRecord> {
        #[cfg(feature = "blob-s3")]
        {
            let mut inner = self.current()?;
            backend::append(&self.config, &mut inner, record, link)
        }
        #[cfg(not(feature = "blob-s3"))]
        {
            let _ = (record, link);
            Err(AuditError::unsupported("S3 storage"))
        }
    }
}

impl AuditStorage for S3Storage {
    /// Writes `record` as it is at the next position. Use
    /// [`AuditStorage::append_linked`] to link it to the head.
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.write(record, &Link::AsIs).map(|_| ())
    }

    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.write(record, &Link::Last)
    }

    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &ChainScope,
    ) -> AuditResult<AuditRecord> {
        self.write(record, &Link::Scope(scope.clone()))
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        let inner = self.current()?;
        inner
            .index
            .by_id
            .get(&id)
            .and_then(|&i| inner.index.records.get(i).cloned())
            .ok_or(AuditError::RecordNotFound(id))
    }

    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.current()?.index.records.clone())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        let inner = self.current()?;
        Ok(inner.index.select(inner.index.by_statute.get(statute_id)))
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        let inner = self.current()?;
        Ok(inner.index.select(inner.index.by_subject.get(&subject_id)))
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .current()?
            .index
            .records
            .iter()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        Ok(self.current()?.index.records.len())
    }

    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        Ok(self.current()?.index.head())
    }

    /// The head of an S3 trail is the hash of its last record and is not
    /// stored separately: setting it to that value succeeds, any other
    /// value is refused.
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        let head = self.current()?.index.head();
        if head == hash {
            Ok(())
        } else {
            Err(AuditError::StorageError(
                "the head of an S3 trail is the hash of its last record and cannot be set".into(),
            ))
        }
    }

    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        Ok(self.current()?.index.faults.clone())
    }
}

#[cfg(test)]
#[path = "s3_tests.rs"]
mod tests;
