//! Regression tests for the concurrency and peer-input defects found by the
//! review of 0.1.7. Every test was run against the code before the fix and
//! failed there. (Those of the partition-tolerant store are in its tests.)

use crate::archival::{ArchiveManager, ArchivePolicy};
use crate::async_batch::{AsyncBatchWriter, BatchConfig, SharedAuditStorage};
use crate::chain::tests::sample;
use crate::distributed::NodeId;
use crate::distributed::raft::{
    LogEntry, MemoryPersistence, RaftConfig, RaftMessage, RaftNode, RaftServer, Role,
    decode_message, encode_message,
};
use crate::storage::memory::MemoryStorage;
use crate::storage::{AuditStorage, StorageFault};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::sim_rng::SimRng;
use legalis_core::transport::hub::{HubLimits, InProcessHub};
use legalis_core::transport::{PeerId, Transport};
use legalis_crypto::sign::SigningKey;
use std::path::Path;
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;
use uuid::Uuid;

fn node(members: usize) -> (RaftNode<MemoryPersistence>, Vec<NodeId>) {
    let ids: Vec<NodeId> = (0..members).map(|i| NodeId::new(format!("n{i}"))).collect();
    let node = RaftNode::new(
        ids[0].clone(),
        ids.clone(),
        RaftConfig::default(),
        MemoryPersistence::new(),
        SimRng::seed_from_u64(1),
    )
    .expect("node");
    (node, ids)
}

fn append(term: u64, prev: u64, terms: &[u64]) -> RaftMessage {
    RaftMessage::AppendEntries {
        term,
        prev_log_index: prev,
        prev_log_term: 0,
        entries: terms
            .iter()
            .map(|term| LogEntry {
                term: *term,
                record: None,
            })
            .collect(),
        leader_commit: 0,
    }
}

#[test]
fn an_extreme_raft_term_neither_panics_nor_sticks() {
    let (mut node, ids) = node(3);
    let vote = RaftMessage::RequestVote {
        term: u64::MAX,
        last_log_index: 0,
        last_log_term: 0,
    };
    assert!(node.step(&ids[1], vote.clone()).is_err());
    assert!(node.step(&ids[1], append(u64::MAX, 0, &[])).is_err());
    assert_eq!(node.term(), 0);
    for _ in 0..25 {
        node.tick().expect("tick");
    }
    assert_eq!(node.role(), Role::Candidate);
    let bytes = encode_message(&vote).expect("encode");
    assert!(decode_message(&bytes, 1024).is_err());
    // An entry of a term after the message's.
    assert!(node.step(&ids[1], append(5, 0, &[6])).is_err());
    // An index that leaves no room for the entries.
    assert!(node.step(&ids[1], append(5, u64::MAX, &[5])).is_err());
}

#[test]
fn an_extreme_match_index_does_not_overflow() {
    let (mut node, ids) = node(3);
    while node.role() != Role::Candidate {
        node.tick().expect("tick");
    }
    let term = node.term();
    node.step(
        &ids[1],
        RaftMessage::RequestVoteReply {
            term,
            granted: true,
        },
    )
    .expect("vote");
    assert_eq!(node.role(), Role::Leader);
    for success in [false, true] {
        // Refused or clamped: both are fine.
        let _ = node.step(
            &ids[1],
            RaftMessage::AppendEntriesReply {
                term,
                success,
                match_index: u64::MAX,
            },
        );
    }
    assert_eq!(node.role(), Role::Leader);
}

#[test]
fn a_member_sending_nonsense_does_not_stop_the_raft_server() {
    let hub = InProcessHub::new(HubLimits::default());
    let (mut node, ids) = node(3);
    // A committed entry of term 1, then a leader that contradicts it.
    let good = RaftMessage::AppendEntries {
        term: 1,
        prev_log_index: 0,
        prev_log_term: 0,
        entries: vec![LogEntry {
            term: 1,
            record: None,
        }],
        leader_commit: 1,
    };
    node.step(&ids[1], good).expect("append");
    let _ = node.take_outbox();
    let local = hub.join(PeerId::new("n0").expect("peer")).expect("join");
    let peer = hub.join(PeerId::new("n1").expect("peer")).expect("join");
    let mut server = RaftServer::new(node, Arc::new(local)).expect("server");
    let to = PeerId::new("n0").expect("peer");
    for message in [append(2, 0, &[2]), append(u64::MAX, 0, &[])] {
        peer.send(&to, &encode_message(&message).expect("encode"))
            .expect("send");
        server.process_incoming().expect("poll");
    }
    assert_eq!(server.refused_count(), 2, "{:?}", server.refusals());
    assert_eq!(server.node().commit_index(), 1);
}

/// A storage whose appends wait for a permit each.
struct Slow {
    inner: MemoryStorage,
    started: mpsc::Sender<()>,
    permits: Mutex<mpsc::Receiver<()>>,
}

impl AuditStorage for Slow {
    fn append_linked(&mut self, record: AuditRecord) -> AuditResult<AuditRecord> {
        let _ = self.started.send(());
        self.permits
            .lock()
            .map_err(|e| AuditError::StorageError(e.to_string()))?
            .recv_timeout(Duration::from_secs(20))
            .map_err(|e| AuditError::StorageError(e.to_string()))?;
        self.inner.append_linked(record)
    }
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        self.inner.store(record)
    }
    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.inner.get(id)
    }
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_all()
    }
    fn get_by_statute(&self, id: &str) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_by_statute(id)
    }
    fn get_by_subject(&self, id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        self.inner.get_by_subject(id)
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
    fn storage_faults(&self) -> AuditResult<Vec<StorageFault>> {
        self.inner.storage_faults()
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn records_accepted_during_a_shutdown_are_stored() {
    let memory = MemoryStorage::new();
    let (started, has_started) = mpsc::channel();
    let (permit, permits) = mpsc::channel();
    let storage: SharedAuditStorage = Arc::new(Mutex::new(Box::new(Slow {
        inner: memory.clone(),
        started,
        permits: Mutex::new(permits),
    })));
    let writer = Arc::new(
        AsyncBatchWriter::with_storage(
            BatchConfig {
                max_batch_size: 100,
                max_delay_ms: 60_000,
                auto_flush: true,
            },
            storage,
        )
        .expect("writer"),
    );
    writer.add(sample(0)).await.expect("add");
    let stopping = {
        let writer = writer.clone();
        tokio::spawn(async move { writer.shutdown().await })
    };
    tokio::task::spawn_blocking(move || {
        has_started
            .recv_timeout(Duration::from_secs(20))
            .expect("the shutdown writes")
    })
    .await
    .expect("join");
    // The shutdown is writing; whatever is accepted now must be written too.
    let mut accepted = 1;
    for n in 1..4 {
        if writer.add(sample(n)).await.is_ok() {
            accepted += 1;
        }
    }
    let second = {
        let writer = writer.clone();
        tokio::spawn(async move { writer.flush().await })
    };
    for _ in 0..8 {
        permit.send(()).expect("permit");
    }
    stopping.await.expect("join").expect("shutdown");
    // Written, or refused because the writer has stopped.
    let _ = second.await.expect("join");
    assert_eq!(memory.count().expect("count"), accepted);
    assert!(writer.add(sample(9)).await.is_err());
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_ed25519_seed(&[seed; 32]).expect("key")
}

fn policy() -> ArchivePolicy {
    ArchivePolicy::new(0)
}

fn signed(dir: &Path) -> ArchiveManager {
    ArchiveManager::with_signing_key(dir, policy(), key(1)).expect("open")
}

fn files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .expect("dir")
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".jsonl.gz"))
        .count()
}

fn old(n: usize) -> AuditRecord {
    let mut record = sample(n);
    record.timestamp = DateTime::<Utc>::UNIX_EPOCH;
    record.relink(None);
    record
}

#[test]
fn two_archive_managers_keep_each_others_archives() {
    let dir = tempfile::tempdir().expect("tempdir");
    for sign in [false, true] {
        let dir = dir.path().join(sign.to_string());
        let open = || {
            if sign {
                signed(&dir)
            } else {
                ArchiveManager::new(&dir, policy()).expect("open")
            }
        };
        let (mut one, mut two) = (open(), open());
        one.archive_records(&[old(0)]).expect("one");
        two.archive_records(&[old(1)]).expect("two");
        one.archive_records(&[old(2)]).expect("one");
        let fresh = open();
        assert_eq!(fresh.list_archives().len(), 3);
        assert_eq!(fresh.generation(), 3);
        assert!(fresh.verify_all_archives().expect("verify"));
        assert_eq!(one.list_archives().len(), 3);
    }
}

#[test]
fn a_stale_archive_manager_does_not_remove_a_signature_or_a_newer_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dir = dir.path();
    let mut unsigned = ArchiveManager::new(dir, policy()).expect("open");
    let mut signer = signed(dir);
    signer.archive_records(&[old(0)]).expect("signed");
    // The unsigned manager was opened before there was a signed index.
    assert!(unsigned.archive_records(&[old(1)]).is_err());
    assert_eq!(files(dir), 1, "the refused archive is not left behind");
    assert_eq!(signed(dir).list_archives().len(), 1);

    // An older index put back is noticed by whoever saw the newer one.
    let index = dir.join("archive_index.json");
    let older = std::fs::read(&index).expect("read");
    signer.archive_records(&[old(2)]).expect("signed");
    std::fs::write(&index, older).expect("write");
    assert!(matches!(
        signer.archive_records(&[old(3)]),
        Err(AuditError::TamperDetected(_))
    ));
    std::fs::remove_file(&index).expect("remove");
    assert!(matches!(
        signer.archive_records(&[old(3)]),
        Err(AuditError::TamperDetected(_))
    ));
    assert_eq!(files(dir), 2);
    // An index of another key.
    ArchiveManager::with_signing_key(dir, policy(), key(2))
        .expect("open")
        .archive_records(&[old(4)])
        .expect("other");
    assert!(signer.archive_records(&[old(5)]).is_err());
}
