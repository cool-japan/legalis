//! Async write batching for audit records.
//!
//! An [`AsyncBatchWriter`] built with [`AsyncBatchWriter::with_storage`]
//! buffers records and appends them to the storage in batches: when the
//! buffer reaches `max_batch_size`, every `max_delay_ms`, on
//! [`AsyncBatchWriter::flush`] and on shutdown. Each record is linked onto
//! the storage's chain head ([`AuditStorage::append_linked`]), in the order
//! the records were added, so the batches form one hash chain.
//!
//! Durability: [`AsyncBatchWriter::add`] returns once the record is
//! buffered, NOT once it is stored. A record is stored when a flush that
//! covers it returns `Ok`. A failed write keeps the unwritten records in
//! the buffer, in order (nothing is dropped), and the next flush retries
//! them; [`AsyncBatchWriter::flush`] and [`AsyncBatchWriter::shutdown`]
//! return the storage error when it persists. While the buffer holds
//! [`AsyncBatchWriter::max_buffered`] records, `add` refuses new ones.
//!
//! Writes run on Tokio's blocking pool (the storage back ends are
//! synchronous), so the writer needs a Tokio runtime.

use crate::storage::AuditStorage;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use std::sync::Arc;
use tokio::sync::{RwLock, mpsc, oneshot};
use tokio::time;

/// A storage shared between the writer and its owner (who may read it).
pub type SharedAuditStorage = Arc<std::sync::Mutex<Box<dyn AuditStorage>>>;

/// A [`SharedAuditStorage`] seen as an [`AuditStorage`]: every call locks
/// the shared store. Lets one store be written by an [`AsyncBatchWriter`]
/// (or anyone holding the handle) and read, live, by components that take
/// an `Arc<dyn AuditStorage>` (for example
/// [`crate::distributed::DistributedAuditManager`], which serves it to
/// replicas).
#[derive(Clone)]
pub struct LockedStorage(pub SharedAuditStorage);

impl std::fmt::Debug for LockedStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LockedStorage(..)")
    }
}

impl LockedStorage {
    fn with<T>(
        &self,
        f: impl FnOnce(&mut Box<dyn AuditStorage>) -> AuditResult<T>,
    ) -> AuditResult<T> {
        let mut guard = self.0.lock().map_err(|_| lock_error())?;
        f(&mut guard)
    }
}

impl AuditStorage for LockedStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.with(|s| s.store(record))
    }
    fn get(&self, id: uuid::Uuid) -> AuditResult<AuditRecord> {
        self.with(|s| s.get(id))
    }
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.with(|s| s.get_all())
    }
    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        self.with(|s| s.get_by_statute(statute_id))
    }
    fn get_by_subject(&self, subject_id: uuid::Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.with(|s| s.get_by_subject(subject_id))
    }
    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.with(|s| s.get_by_time_range(start, end))
    }
    fn count(&self) -> AuditResult<usize> {
        self.with(|s| s.count())
    }
    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        self.with(|s| s.get_last_hash())
    }
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        self.with(|s| s.set_last_hash(hash))
    }
    fn remove(&mut self, id: uuid::Uuid) -> AuditResult<bool> {
        self.with(|s| s.remove(id))
    }
    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        self.with(|s| s.append_linked(record))
    }
    fn append_linked_scoped(
        &mut self,
        record: AuditRecord,
        scope: &crate::storage::ChainScope,
    ) -> AuditResult<AuditRecord> {
        self.with(|s| s.append_linked_scoped(record, scope))
    }
    fn scoped_head(&self, scope: &crate::storage::ChainScope) -> AuditResult<Option<String>> {
        self.with(|s| s.scoped_head(scope))
    }
    fn storage_faults(&self) -> AuditResult<Vec<crate::storage::StorageFault>> {
        self.with(|s| s.storage_faults())
    }
}

/// Batch writer configuration.
#[derive(Debug, Clone)]
pub struct BatchConfig {
    /// Maximum batch size
    pub max_batch_size: usize,
    /// Maximum delay before flushing (milliseconds)
    pub max_delay_ms: u64,
    /// Write buffered records when the writer is dropped (when `false`,
    /// records still buffered at drop are not written; their number is
    /// logged as an error)
    pub auto_flush: bool,
}

impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            max_batch_size: 100,
            max_delay_ms: 1000, // 1 second
            auto_flush: true,
        }
    }
}

/// Batch write operation.
#[derive(Debug, Clone)]
pub struct BatchWrite {
    /// Records to write
    pub records: Vec<AuditRecord>,
    /// Batch timestamp
    pub timestamp: DateTime<Utc>,
}

type Ack = oneshot::Sender<AuditResult<()>>;

/// Batch command.
enum BatchCommand {
    Add(Box<AuditRecord>),
    Flush(Ack),
    Shutdown(Ack),
}

/// Batch statistics.
#[derive(Debug, Clone, Default)]
pub struct BatchStats {
    /// Total batches written
    pub total_batches: usize,
    /// Total records written
    pub total_records: usize,
    /// Average batch size
    pub avg_batch_size: f64,
    /// Last flush time
    pub last_flush: Option<DateTime<Utc>>,
}

/// Batch writer for async operations.
pub struct AsyncBatchWriter {
    config: BatchConfig,
    buffer: Arc<RwLock<Vec<AuditRecord>>>,
    tx: mpsc::Sender<BatchCommand>,
    stats: Arc<std::sync::Mutex<BatchStats>>,
    /// Set for a writer without storage (the 0.1.6 constructor).
    unavailable: bool,
}

fn closed() -> AuditError {
    AuditError::StorageError("the batch writer has shut down".into())
}

fn no_storage() -> AuditError {
    AuditError::not_configured("storage for AsyncBatchWriter (use AsyncBatchWriter::with_storage)")
}

fn lock_error() -> AuditError {
    AuditError::StorageError("the batch writer's storage lock is poisoned".into())
}

impl AsyncBatchWriter {
    /// 0.1.6 constructor, without storage: 0.1.6 discarded every record it
    /// was given. Now [`AsyncBatchWriter::add`] refuses records with a
    /// not-configured error ([`AuditError::is_not_configured`]).
    #[deprecated(
        since = "0.1.7",
        note = "it has no storage; use AsyncBatchWriter::with_storage"
    )]
    pub fn new(config: BatchConfig) -> Self {
        let (tx, _rx) = mpsc::channel(1);
        Self {
            config,
            buffer: Arc::new(RwLock::new(Vec::new())),
            tx,
            stats: Arc::new(std::sync::Mutex::new(BatchStats::default())),
            unavailable: true,
        }
    }

    /// A writer appending to `storage`, with the wall clock for
    /// [`BatchStats::last_flush`].
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] outside a Tokio runtime.
    pub fn with_storage(config: BatchConfig, storage: SharedAuditStorage) -> AuditResult<Self> {
        Self::with_storage_and_clock(config, storage, Arc::new(SystemClock))
    }

    /// Like [`AsyncBatchWriter::with_storage`] with an injected clock.
    ///
    /// # Errors
    ///
    /// As [`AsyncBatchWriter::with_storage`].
    pub fn with_storage_and_clock(
        config: BatchConfig,
        storage: SharedAuditStorage,
        clock: Arc<dyn Clock>,
    ) -> AuditResult<Self> {
        let handle = tokio::runtime::Handle::try_current().map_err(|_| {
            AuditError::StorageError("AsyncBatchWriter needs a Tokio runtime".into())
        })?;
        let (tx, rx) = mpsc::channel(1000);
        let buffer = Arc::new(RwLock::new(Vec::new()));
        let stats = Arc::new(std::sync::Mutex::new(BatchStats::default()));
        let task = Task {
            config: config.clone(),
            buffer: buffer.clone(),
            storage,
            stats: stats.clone(),
            clock,
        };
        handle.spawn(task.run(rx));
        Ok(Self {
            config,
            buffer,
            tx,
            stats,
            unavailable: false,
        })
    }

    /// The most records the buffer holds before [`AsyncBatchWriter::add`]
    /// refuses new ones (16 batches, at least 1024).
    #[must_use]
    pub fn max_buffered(&self) -> usize {
        self.config.max_batch_size.saturating_mul(16).max(1024)
    }

    /// Adds a record to the batch. `Ok` means buffered, not stored (see the
    /// module documentation).
    ///
    /// # Errors
    ///
    /// A not-configured error for a writer without storage;
    /// [`AuditError::StorageError`] after shutdown or while the buffer is
    /// full (a storage that keeps failing).
    pub async fn add(&self, record: AuditRecord) -> AuditResult<()> {
        if self.unavailable {
            return Err(no_storage());
        }
        if self.buffer.read().await.len() >= self.max_buffered() {
            return Err(AuditError::StorageError(format!(
                "batch buffer full ({} records not yet stored); flush and check the storage",
                self.max_buffered()
            )));
        }
        self.tx
            .send(BatchCommand::Add(Box::new(record)))
            .await
            .map_err(|_| closed())
    }

    async fn command(&self, make: impl FnOnce(Ack) -> BatchCommand) -> AuditResult<()> {
        if self.unavailable {
            return Err(no_storage());
        }
        let (ack, done) = oneshot::channel();
        self.tx.send(make(ack)).await.map_err(|_| closed())?;
        done.await.map_err(|_| closed())?
    }

    /// Writes every buffered record (those added before this call) and
    /// returns once they are stored.
    ///
    /// # Errors
    ///
    /// The storage error when a record cannot be written (it and the later
    /// records stay buffered); [`AuditError::StorageError`] after shutdown;
    /// a not-configured error for a writer without storage.
    pub async fn flush(&self) -> AuditResult<()> {
        self.command(BatchCommand::Flush).await
    }

    /// Gets the current buffer size (records not yet stored).
    pub async fn buffer_size(&self) -> usize {
        self.buffer.read().await.len()
    }

    /// Statistics of the batches written so far.
    #[must_use]
    pub fn stats(&self) -> BatchStats {
        self.stats.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// Writes every record that was accepted ([`AsyncBatchWriter::add`]
    /// returned `Ok`), also those accepted while this runs, and stops the
    /// writer.
    ///
    /// # Errors
    ///
    /// As [`AsyncBatchWriter::flush`]; records that could not be written
    /// are then reported in the error and remain unstored.
    pub async fn shutdown(&self) -> AuditResult<()> {
        self.command(BatchCommand::Shutdown).await
    }
}

impl Drop for AsyncBatchWriter {
    fn drop(&mut self) {
        // The task flushes when the channel closes (auto_flush) or reports
        // what it leaves unwritten.
    }
}

struct Task {
    config: BatchConfig,
    buffer: Arc<RwLock<Vec<AuditRecord>>>,
    storage: SharedAuditStorage,
    stats: Arc<std::sync::Mutex<BatchStats>>,
    clock: Arc<dyn Clock>,
}

impl Task {
    async fn run(self, mut rx: mpsc::Receiver<BatchCommand>) {
        let period = time::Duration::from_millis(self.config.max_delay_ms.max(1));
        let mut flush_interval = time::interval_at(time::Instant::now() + period, period);
        flush_interval.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = flush_interval.tick() => {
                    if let Err(e) = self.flush().await {
                        tracing::warn!("timed batch flush failed (records kept): {e}");
                    }
                }
                cmd = rx.recv() => match cmd {
                    Some(BatchCommand::Add(record)) => {
                        let full = {
                            let mut buf = self.buffer.write().await;
                            buf.push(*record);
                            buf.len() >= self.config.max_batch_size.max(1)
                        };
                        if full && let Err(e) = self.flush().await {
                            tracing::warn!("batch flush failed (records kept): {e}");
                        }
                    }
                    Some(BatchCommand::Flush(ack)) => {
                        let _ = ack.send(self.flush().await);
                    }
                    Some(BatchCommand::Shutdown(ack)) => {
                        self.stop(ack, &mut rx).await;
                        break;
                    }
                    None => {
                        if self.config.auto_flush {
                            if let Err(e) = self.flush().await {
                                tracing::error!("batch writer dropped; final flush failed: {e}");
                            }
                        } else {
                            let left = self.buffer.read().await.len();
                            if left > 0 {
                                tracing::error!(
                                    "batch writer dropped with auto_flush off: {left} buffered records not stored"
                                );
                            }
                        }
                        break;
                    }
                }
            }
        }
    }

    /// Ends the writer: takes no new commands, takes over those accepted so
    /// far, writes everything and tells everyone who waits how that went.
    async fn stop(&self, ack: Ack, rx: &mut mpsc::Receiver<BatchCommand>) {
        rx.close();
        let mut waiting = Vec::new();
        while let Some(command) = rx.recv().await {
            match command {
                BatchCommand::Add(record) => self.buffer.write().await.push(*record),
                BatchCommand::Flush(ack) | BatchCommand::Shutdown(ack) => waiting.push(ack),
            }
        }
        let outcome = self.flush().await;
        for other in waiting {
            let _ = other.send(match &outcome {
                Ok(()) => Ok(()),
                Err(e) => Err(AuditError::StorageError(e.to_string())),
            });
        }
        let _ = ack.send(outcome);
    }

    /// Appends the buffered records in order; removes those written.
    async fn flush(&self) -> AuditResult<()> {
        let batch: Vec<AuditRecord> = self.buffer.read().await.clone();
        if batch.is_empty() {
            return Ok(());
        }
        let storage = self.storage.clone();
        let total = batch.len();
        let (written, outcome) = tokio::task::spawn_blocking(move || {
            let mut guard = match storage.lock() {
                Ok(guard) => guard,
                Err(_) => return (0, Err(lock_error())),
            };
            for (i, record) in batch.into_iter().enumerate() {
                if let Err(e) = guard.append_linked(record) {
                    return (i, Err(e));
                }
            }
            (total, Ok(()))
        })
        .await
        .map_err(|e| AuditError::StorageError(format!("batch write task failed: {e}")))?;
        let mut buf = self.buffer.write().await;
        let written = written.min(buf.len());
        buf.drain(..written);
        drop(buf);
        if written > 0 {
            let now = self.clock.now();
            if let Ok(mut stats) = self.stats.lock() {
                stats.total_batches += 1;
                stats.total_records += written;
                stats.avg_batch_size = stats.total_records as f64 / stats.total_batches as f64;
                stats.last_flush = Some(now);
            }
        }
        outcome
    }
}

#[cfg(test)]
mod tests;
