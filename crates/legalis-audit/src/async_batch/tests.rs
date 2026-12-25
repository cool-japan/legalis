#![allow(deprecated)]

use super::*;
use crate::chain::tests::sample;
use crate::storage::memory::MemoryStorage;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// A memory store that refuses appends once it holds `limit` records.
struct LimitedStorage {
    inner: MemoryStorage,
    limit: Arc<AtomicUsize>,
}

impl AuditStorage for LimitedStorage {
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.inner.store(record)
    }
    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.inner.get(id)
    }
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_all()
    }
    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_by_statute(statute_id)
    }
    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_by_subject(subject_id)
    }
    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_by_time_range(start, end)
    }
    fn count(&self) -> AuditResult<usize> {
        self.inner.count()
    }
    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        self.inner.get_last_hash()
    }
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        self.inner.set_last_hash(hash)
    }
    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        if self.inner.count()? >= self.limit.load(Ordering::SeqCst) {
            return Err(AuditError::StorageError("disk full".into()));
        }
        self.inner.append_linked(record)
    }
}

fn limited(limit: usize) -> (SharedAuditStorage, Arc<AtomicUsize>) {
    let limit = Arc::new(AtomicUsize::new(limit));
    let storage: Box<dyn AuditStorage> = Box::new(LimitedStorage {
        inner: MemoryStorage::new(),
        limit: limit.clone(),
    });
    (Arc::new(std::sync::Mutex::new(storage)), limit)
}

fn count(storage: &SharedAuditStorage) -> usize {
    storage.lock().unwrap().count().unwrap()
}

fn stored(storage: &SharedAuditStorage) -> Vec<AuditRecord> {
    storage.lock().unwrap().get_all().unwrap()
}

/// Records with an empty hash, as a caller would hand them over.
fn unlinked(n: usize) -> AuditRecord {
    let mut r = sample(n);
    r.record_hash = String::new();
    r
}

async fn wait_for_count(storage: &SharedAuditStorage, n: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while count(storage) < n && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn config(max_batch_size: usize) -> BatchConfig {
    BatchConfig {
        max_batch_size,
        max_delay_ms: 3_600_000,
        auto_flush: true,
    }
}

#[tokio::test]
async fn every_added_record_is_stored_in_order_on_one_chain() {
    let (storage, _) = limited(usize::MAX);
    let writer = AsyncBatchWriter::with_storage(config(100), storage.clone()).unwrap();
    for i in 0..250 {
        writer.add(unlinked(i + 1)).await.unwrap();
    }
    writer.flush().await.unwrap();
    assert_eq!(writer.buffer_size().await, 0);
    let records = stored(&storage);
    assert_eq!(records.len(), 250);
    let ids: Vec<String> = records.iter().map(|r| r.statute_id.clone()).collect();
    let expected: Vec<String> = (1..=250).map(|i| format!("statute-{i}")).collect();
    assert_eq!(ids, expected);
    let report = crate::chain::verify_chain(&records).unwrap();
    assert_eq!(report.records, 250);
    assert_eq!(
        storage.lock().unwrap().get_last_hash().unwrap(),
        report.head
    );
    let stats = writer.stats();
    assert_eq!(stats.total_records, 250);
    assert!(stats.total_batches >= 3);
    assert!(stats.last_flush.is_some());
}

#[tokio::test]
async fn a_failing_store_keeps_the_records_and_reports_the_error() {
    let (storage, limit) = limited(2);
    let writer = AsyncBatchWriter::with_storage(config(100), storage.clone()).unwrap();
    for i in 0..5 {
        writer.add(unlinked(i + 1)).await.unwrap();
    }
    let err = writer.flush().await.unwrap_err();
    assert!(err.to_string().contains("disk full"), "{err}");
    // Two were written, three wait in order.
    assert_eq!(count(&storage), 2);
    assert_eq!(writer.buffer_size().await, 3);
    assert!(writer.flush().await.is_err());

    limit.store(usize::MAX, Ordering::SeqCst);
    writer.flush().await.unwrap();
    assert_eq!(writer.buffer_size().await, 0);
    let records = stored(&storage);
    assert_eq!(records.len(), 5);
    crate::chain::verify_chain(&records).unwrap();
    assert_eq!(records[4].statute_id, "statute-5");
}

#[tokio::test]
async fn a_full_buffer_refuses_new_records() {
    let (storage, _) = limited(0);
    let writer = AsyncBatchWriter::with_storage(config(1), storage.clone()).unwrap();
    let max = writer.max_buffered();
    assert_eq!(max, 1024);
    for i in 0..max {
        writer.add(unlinked(i + 1)).await.unwrap();
        if i % 64 == 63 {
            // The flush fails (the store refuses), but it waits until the
            // task has moved every added record into the buffer.
            assert!(writer.flush().await.is_err());
        }
    }
    assert!(writer.flush().await.is_err());
    assert_eq!(writer.buffer_size().await, max);
    assert!(writer.add(unlinked(max + 1)).await.is_err());
    assert_eq!(count(&storage), 0);
}

#[tokio::test]
async fn shutdown_writes_everything_and_then_refuses() {
    let (storage, _) = limited(usize::MAX);
    let writer = AsyncBatchWriter::with_storage(config(100), storage.clone()).unwrap();
    writer.add(unlinked(1)).await.unwrap();
    writer.add(unlinked(2)).await.unwrap();
    writer.shutdown().await.unwrap();
    assert_eq!(count(&storage), 2);
    assert!(writer.add(unlinked(3)).await.is_err());
    assert!(writer.flush().await.is_err());
}

#[tokio::test]
async fn shutdown_reports_a_failing_store() {
    let (storage, _) = limited(0);
    let writer = AsyncBatchWriter::with_storage(config(100), storage.clone()).unwrap();
    writer.add(unlinked(1)).await.unwrap();
    assert!(writer.shutdown().await.is_err());
    assert_eq!(count(&storage), 0);
}

#[tokio::test]
async fn full_batches_and_the_timer_flush_without_being_asked() {
    let (storage, _) = limited(usize::MAX);
    let writer = AsyncBatchWriter::with_storage(config(3), storage.clone()).unwrap();
    for i in 0..3 {
        writer.add(unlinked(i + 1)).await.unwrap();
    }
    wait_for_count(&storage, 3).await;
    assert_eq!(count(&storage), 3);

    let (storage, _) = limited(usize::MAX);
    let timed = BatchConfig {
        max_batch_size: 100,
        max_delay_ms: 10,
        auto_flush: true,
    };
    let writer = AsyncBatchWriter::with_storage(timed, storage.clone()).unwrap();
    writer.add(unlinked(1)).await.unwrap();
    wait_for_count(&storage, 1).await;
    assert_eq!(count(&storage), 1);
}

#[tokio::test]
async fn dropping_the_writer_stores_what_it_buffered() {
    let (storage, _) = limited(usize::MAX);
    let writer = AsyncBatchWriter::with_storage(config(100), storage.clone()).unwrap();
    for i in 0..4 {
        writer.add(unlinked(i + 1)).await.unwrap();
    }
    drop(writer);
    wait_for_count(&storage, 4).await;
    assert_eq!(count(&storage), 4);
    crate::chain::verify_chain(&stored(&storage)).unwrap();
}

#[tokio::test]
async fn the_0_1_6_constructor_refuses_records_instead_of_dropping_them() {
    let writer = AsyncBatchWriter::new(BatchConfig::default());
    let err = writer.add(unlinked(1)).await.unwrap_err();
    assert!(err.is_not_configured(), "{err}");
    assert!(writer.flush().await.unwrap_err().is_not_configured());
    assert!(writer.shutdown().await.is_err());
    assert_eq!(writer.buffer_size().await, 0);
}

#[test]
fn a_writer_needs_a_runtime() {
    let (storage, _) = limited(usize::MAX);
    assert!(AsyncBatchWriter::with_storage(config(1), storage).is_err());
}
