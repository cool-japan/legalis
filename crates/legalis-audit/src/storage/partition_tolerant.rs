//! Partition-tolerant storage backend for distributed audit trails.
//!
//! Each node of a group keeps a log of its own writes and copies of the
//! logs of the other members, and shows the records resolved from all of
//! them. A node accepts writes whether or not it can reach the others
//! (the store stays available during a network partition) and the logs are
//! exchanged when the members can reach each other again, after which all
//! members show the same records in the same order.
//!
//! * **Entries.** Every write is an entry of its origin's log: the
//!   record, its sequence number, a vector clock of the writes the origin
//!   had seen, and a hash ([`crate::contexts::PARTITION_ENTRY_DOMAIN`])
//!   that also covers the previous entry of the same origin.
//! * **Replication.** Nodes pull from each other over a
//!   [`legalis_core::transport::Transport`]
//!   ([`PartitionTolerantStorage::sync_round`]; protocol in
//!   [`PARTITION_SYNC_PROTOCOL`]). A node sends only its own entries and
//!   takes the entries of an origin only from that origin, authenticated
//!   by the transport, in order, linked, with a well-formed clock and a
//!   matching hash; anything else is refused and counted
//!   ([`PartitionTolerantStorage::refusals`]). An entry waits until this
//!   node holds everything that its origin had seen
//!   ([`PartitionTolerantStorage::waiting_entry_count`]): an origin that
//!   claims to have seen writes nobody made only holds up its own log, and
//!   while one member cannot be reached the others' later writes may wait
//!   for its entries. A transport that does not
//!   authenticate peers is refused unless the operator accepts claimed
//!   names ([`PartitionTolerantStorage::insecure_trust_claimed_sender_names`]).
//! * **Failure detection.** Every message from a member is a heartbeat. A
//!   member that has not been heard from within the heartbeat timeout
//!   (by the injected [`Clock`]) is suspected, and the node reports itself
//!   partitioned ([`PartitionTolerantStorage::is_partitioned_status`]).
//!   [`PartitionTolerantStorage::mark_partitioned`] isolates a node by
//!   hand: it sends nothing and drops what arrives until
//!   [`PartitionTolerantStorage::mark_healed`].
//! * **Order and conflicts.** Records are shown in a deterministic order
//!   that extends causality (by the number of writes an entry had seen,
//!   then origin and sequence). When the same record id was written on
//!   several nodes without one seeing the other, the configured
//!   [`ConflictStrategy`] picks the version shown: the latest
//!   ([`ConflictStrategy::LastWriteWins`]) or earliest
//!   ([`ConflictStrategy::FirstWriteWins`]) by record timestamp, then
//!   origin and sequence; [`ConflictStrategy::KeepAll`] and
//!   [`ConflictStrategy::Custom`] show the latest and keep the record
//!   conflicted ([`PartitionTolerantStorage::get_conflicted_records`])
//!   until [`PartitionTolerantStorage::resolve_conflict`] writes a version
//!   that supersedes them all.
//!
//! Writes made on both sides of a partition fork the hash chain of the
//! trail (two records link to the same head), so
//! [`crate::AuditTrail::verify_integrity`] reports the merged trail as
//! broken; [`PartitionTolerantStorage::verify_replicated_history`] checks
//! the entry chains and records and counts the forks.
//!
//! This store chooses availability over consistency during a partition and
//! has no quorum operations: with `quorum_reads` or `quorum_writes` of
//! [`PartitionTolerantConfig`] set, reads or writes are refused as
//! unsupported. Use [`crate::distributed::consensus`] for writes that must
//! reach a quorum. `enable_read_repair` has no separate effect: every sync
//! round repairs what a node lacks.

mod log;
mod sync;

pub use sync::{MAX_ENTRIES_PER_MESSAGE, PARTITION_SYNC_PROTOCOL, PARTITION_SYNC_VERSION};

use crate::distributed::{NodeId, VectorClock};
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use log::{Entry, Logs, Refusal};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use uuid::Uuid;

/// Default time after which a member that was not heard from is
/// suspected.
pub const DEFAULT_HEARTBEAT_TIMEOUT: Duration = Duration::from_secs(10);

/// Most messages [`PartitionTolerantStorage::process_incoming`] handles in
/// one call.
pub const MAX_MESSAGES_PER_CALL: usize = 10_000;

const MAX_REFUSALS_KEPT: usize = 64;

/// Conflict resolution strategy
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ConflictStrategy {
    /// Last write wins (based on timestamp)
    LastWriteWins,
    /// First write wins (based on timestamp)
    FirstWriteWins,
    /// Keep all versions
    KeepAll,
    /// Custom resolution (requires manual intervention)
    Custom,
}

/// Configuration for partition-tolerant storage
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PartitionTolerantConfig {
    /// How concurrent versions of a record are resolved.
    pub conflict_strategy: ConflictStrategy,
    /// Most local writes that some member has not acknowledged yet; more
    /// writes are refused until members catch up.
    pub max_pending_writes: usize,
    /// Kept for compatibility; every sync round repairs what a node lacks.
    pub enable_read_repair: bool,
    /// Not supported: when set, every read is refused.
    pub quorum_reads: bool,
    /// Not supported: when set, every write is refused. The default is
    /// `false` (0.1.6: `true`, without any effect).
    pub quorum_writes: bool,
}

impl Default for PartitionTolerantConfig {
    fn default() -> Self {
        Self {
            conflict_strategy: ConflictStrategy::LastWriteWins,
            max_pending_writes: 10000,
            enable_read_repair: true,
            quorum_reads: false,
            quorum_writes: false,
        }
    }
}

/// A versioned record with conflict information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionedRecord {
    /// The version shown.
    pub record: AuditRecord,
    /// The vector clock of the version shown.
    pub vector_clock: VectorClock,
    /// The node that wrote the version shown.
    pub origin_node: NodeId,
    /// The concurrent versions.
    pub versions: Vec<AuditRecord>,
    /// Whether concurrent versions are kept.
    pub is_conflicted: bool,
}

impl VersionedRecord {
    /// A record without other versions.
    pub fn new(record: AuditRecord, vector_clock: VectorClock, origin_node: NodeId) -> Self {
        Self {
            record,
            vector_clock,
            origin_node,
            versions: Vec::new(),
            is_conflicted: false,
        }
    }

    /// Adds a concurrent version.
    pub fn add_version(&mut self, record: AuditRecord) {
        self.versions.push(record);
        self.is_conflicted = true;
    }

    /// Resolves the versions by `strategy` (by record timestamp).
    pub fn resolve_conflict(&mut self, strategy: ConflictStrategy) {
        if !self.is_conflicted || self.versions.is_empty() {
            return;
        }

        match strategy {
            ConflictStrategy::LastWriteWins => {
                let mut all_records = vec![self.record.clone()];
                all_records.extend(self.versions.clone());

                if let Some(latest) = all_records.into_iter().max_by_key(|r| r.timestamp) {
                    self.record = latest;
                    self.versions.clear();
                    self.is_conflicted = false;
                }
            }
            ConflictStrategy::FirstWriteWins => {
                self.versions.clear();
                self.is_conflicted = false;
            }
            ConflictStrategy::KeepAll | ConflictStrategy::Custom => {}
        }
    }
}

/// What a sync step did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SyncReport {
    /// Pull requests sent.
    pub sent: usize,
    /// Members a pull request could not be sent to.
    pub unreachable: Vec<NodeId>,
    /// Messages received and handled (or dropped while isolated).
    pub processed: usize,
}

/// The result of [`PartitionTolerantStorage::verify_replicated_history`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplicatedHistory {
    /// Entries held, of every origin.
    pub entries: usize,
    /// Records shown.
    pub records: usize,
    /// Head hashes that more than one shown record links to (writes made
    /// concurrently, for example on both sides of a partition).
    pub forks: usize,
    /// Shown records whose previous hash is the hash of no record held.
    pub dangling_links: Vec<Uuid>,
}

#[derive(Debug, Default)]
struct PeerState {
    last_heard: Option<DateTime<Utc>>,
    /// How many of this node's entries the member holds.
    acked: u64,
}

struct Net {
    transport: Arc<dyn Transport>,
    trust_claimed: bool,
}

struct Inner {
    logs: Logs,
    manual_partition: bool,
    net: Option<Net>,
    clock: Arc<dyn Clock>,
    started: DateTime<Utc>,
    heartbeat_timeout: Duration,
    peers: BTreeMap<String, PeerState>,
    refusals: VecDeque<String>,
    refused: u64,
    /// Entries that wait for others, by origin: at most those of the last
    /// message of each member.
    waiting: BTreeMap<String, VecDeque<Entry>>,
}

/// Partition-tolerant storage backend (see the module documentation).
pub struct PartitionTolerantStorage {
    config: PartitionTolerantConfig,
    node_id: NodeId,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for PartitionTolerantStorage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PartitionTolerantStorage")
            .field("node_id", &self.node_id)
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

fn unsupported_quorum(what: &str) -> AuditError {
    AuditError::storage_backend(legalis_core::backend::BackendError::unsupported(format!(
        "{what} of the partition-tolerant storage (use distributed::consensus)"
    )))
}

fn lock_error() -> AuditError {
    AuditError::StorageError("the partition-tolerant storage lock is poisoned".into())
}

impl PartitionTolerantStorage {
    /// A node without peers (writes stay local until it is connected; see
    /// [`PartitionTolerantStorage::connected`]).
    pub fn new(node_id: NodeId, config: PartitionTolerantConfig) -> Self {
        let clock: Arc<dyn Clock> = Arc::new(SystemClock);
        Self {
            config,
            node_id,
            inner: Mutex::new(Inner {
                logs: Logs::default(),
                manual_partition: false,
                net: None,
                started: clock.now(),
                clock,
                heartbeat_timeout: DEFAULT_HEARTBEAT_TIMEOUT,
                peers: BTreeMap::new(),
                refusals: VecDeque::new(),
                refused: 0,
                waiting: BTreeMap::new(),
            }),
        }
    }

    /// A node of a group: replicates with `members` over `transport`,
    /// whose local peer must be named as `node_id`.
    ///
    /// # Errors
    ///
    /// [`AuditError::StorageError`] when the transport does not
    /// authenticate peers, its local peer is not `node_id`, or a member
    /// name is not a valid peer name.
    pub fn connected(
        node_id: NodeId,
        config: PartitionTolerantConfig,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
    ) -> AuditResult<Self> {
        if !transport.authenticates_peers() {
            return Err(AuditError::StorageError(
                "the transport does not authenticate peers; replicated entries would be \
                 accepted from anyone who claims a member's name (use \
                 insecure_trust_claimed_sender_names to accept that)"
                    .into(),
            ));
        }
        Self::attach(node_id, config, transport, members, false)
    }

    /// [`PartitionTolerantStorage::connected`] over a transport that does
    /// not authenticate peers: entries are taken from whoever claims a
    /// member's name. Only for networks where that cannot be abused.
    ///
    /// # Errors
    ///
    /// As [`PartitionTolerantStorage::connected`], except authentication.
    pub fn insecure_trust_claimed_sender_names(
        node_id: NodeId,
        config: PartitionTolerantConfig,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
    ) -> AuditResult<Self> {
        Self::attach(node_id, config, transport, members, true)
    }

    fn attach(
        node_id: NodeId,
        config: PartitionTolerantConfig,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
        trust_claimed: bool,
    ) -> AuditResult<Self> {
        if transport.local_peer().as_str() != node_id.0 {
            return Err(AuditError::StorageError(format!(
                "the transport is peer {}, not node {}",
                transport.local_peer(),
                node_id.0
            )));
        }
        let mut peers = BTreeMap::new();
        for member in members {
            PeerId::new(member.0.clone())
                .map_err(|e| AuditError::StorageError(format!("member {:?}: {e}", member.0)))?;
            if member != node_id {
                peers.insert(member.0, PeerState::default());
            }
        }
        let storage = Self::new(node_id, config);
        {
            let mut inner = storage.lock()?;
            inner.peers = peers;
            inner.net = Some(Net {
                transport,
                trust_claimed,
            });
        }
        Ok(storage)
    }

    /// Uses `clock` for the failure detector (and restarts it).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        if let Ok(inner) = self.inner.get_mut() {
            inner.started = clock.now();
            inner.clock = clock;
        }
        self
    }

    /// Suspects a member not heard from for `timeout` (default
    /// [`DEFAULT_HEARTBEAT_TIMEOUT`]).
    #[must_use]
    pub fn with_heartbeat_timeout(mut self, timeout: Duration) -> Self {
        if let Ok(inner) = self.inner.get_mut() {
            inner.heartbeat_timeout = timeout;
        }
        self
    }

    fn lock(&self) -> AuditResult<MutexGuard<'_, Inner>> {
        self.inner.lock().map_err(|_| lock_error())
    }

    /// This node.
    pub fn node_id(&self) -> &NodeId {
        &self.node_id
    }

    /// The other members of the group.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn members(&self) -> AuditResult<Vec<NodeId>> {
        Ok(self.lock()?.peers.keys().cloned().map(NodeId).collect())
    }

    /// Isolates this node: it sends nothing and drops every message until
    /// [`PartitionTolerantStorage::mark_healed`]. Writes are still taken.
    pub fn mark_partitioned(&self) -> Result<(), AuditError> {
        self.lock()?.manual_partition = true;
        Ok(())
    }

    /// Ends [`PartitionTolerantStorage::mark_partitioned`] and asks every
    /// member for what this node lacks (the answers are taken by the next
    /// [`PartitionTolerantStorage::process_incoming`] or
    /// [`PartitionTolerantStorage::sync_round`]).
    pub fn mark_healed(&mut self) -> Result<(), AuditError> {
        self.lock()?.manual_partition = false;
        self.send_pulls()?;
        Ok(())
    }

    /// Whether this node is isolated by hand or suspects a member.
    pub fn is_partitioned_status(&self) -> Result<bool, AuditError> {
        let inner = self.lock()?;
        Ok(inner.manual_partition || !suspected(&inner).is_empty())
    }

    /// Members not heard from within the heartbeat timeout.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn suspected_peers(&self) -> AuditResult<Vec<NodeId>> {
        let inner = self.lock()?;
        Ok(suspected(&inner))
    }

    /// Local writes that some member has not acknowledged yet (0 without
    /// members).
    pub fn pending_write_count(&self) -> Result<usize, AuditError> {
        let inner = self.lock()?;
        Ok(pending(&inner, &self.node_id))
    }

    /// Entries held, of every origin.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn entry_count(&self) -> AuditResult<usize> {
        Ok(self.lock()?.logs.entry_count())
    }

    /// Replicated entries that wait for entries of other members which their
    /// origin had seen and this node does not hold yet.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn waiting_entry_count(&self) -> AuditResult<usize> {
        Ok(self.lock()?.waiting.values().map(VecDeque::len).sum())
    }

    /// Records whose concurrent versions are kept (strategies
    /// [`ConflictStrategy::KeepAll`] and [`ConflictStrategy::Custom`]).
    pub fn get_conflicted_records(&self) -> Result<Vec<VersionedRecord>, AuditError> {
        self.lock()?.logs.conflicted()
    }

    /// Writes `chosen_version` of record `record_id` as a new local entry
    /// that supersedes every version this node holds.
    ///
    /// # Errors
    ///
    /// [`AuditError::RecordNotFound`] for an unknown record;
    /// [`AuditError::StorageError`] when `chosen_version` has another id.
    pub fn resolve_conflict(
        &mut self,
        record_id: &Uuid,
        chosen_version: AuditRecord,
    ) -> Result<(), AuditError> {
        if chosen_version.id != *record_id {
            return Err(AuditError::StorageError(format!(
                "the chosen version is record {}, not {record_id}",
                chosen_version.id
            )));
        }
        let mut inner = self.lock()?;
        if inner.logs.get(record_id).is_none() {
            return Err(AuditError::RecordNotFound(*record_id));
        }
        self.write(&mut inner, chosen_version).map(|_| ())
    }

    /// Refused sync messages since the start.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn refused_count(&self) -> AuditResult<u64> {
        Ok(self.lock()?.refused)
    }

    /// Why the last (at most 64) sync messages were refused.
    ///
    /// # Errors
    ///
    /// A poisoned lock.
    pub fn refusals(&self) -> AuditResult<Vec<String>> {
        Ok(self.lock()?.refusals.iter().cloned().collect())
    }

    /// Checks the hash chain of every origin's entries and the hash of
    /// every shown record, and counts forks.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] for an entry or record that does not
    /// verify.
    pub fn verify_replicated_history(&self) -> AuditResult<ReplicatedHistory> {
        let inner = self.lock()?;
        let entries = inner.logs.verify_chains()?;
        let hashes = inner.logs.record_hashes();
        let mut links: HashMap<&str, usize> = HashMap::new();
        let mut dangling = Vec::new();
        let mut records = 0;
        for record in inner.logs.records() {
            record.try_verify()?;
            records += 1;
            if let Some(previous) = record.previous_hash.as_deref() {
                *links.entry(previous).or_insert(0) += 1;
                if !hashes.contains(previous) {
                    dangling.push(record.id);
                }
            }
        }
        Ok(ReplicatedHistory {
            entries,
            records,
            forks: links.values().filter(|n| **n > 1).count(),
            dangling_links: dangling,
        })
    }

    /// Sends a pull request to every member (nothing while isolated).
    ///
    /// # Errors
    ///
    /// A poisoned lock or an unencodable message; an unreachable member is
    /// listed in the report instead.
    pub fn send_pulls(&self) -> AuditResult<SyncReport> {
        let (transport, pulls) = {
            let inner = self.lock()?;
            let Some(net) = &inner.net else {
                return Ok(SyncReport::default());
            };
            if inner.manual_partition {
                return Ok(SyncReport::default());
            }
            let mut pulls = Vec::new();
            for member in inner.peers.keys() {
                pulls.push((member.clone(), pull(&inner.logs, member)?));
            }
            (Arc::clone(&net.transport), pulls)
        };
        let mut report = SyncReport::default();
        for (member, payload) in pulls {
            let Ok(peer) = PeerId::new(member.clone()) else {
                continue;
            };
            match transport.send(&peer, &payload) {
                Ok(()) => report.sent += 1,
                Err(_) => report.unreachable.push(NodeId(member)),
            }
        }
        Ok(report)
    }

    /// Handles the messages that arrive until none arrives for `wait`
    /// (at most [`MAX_MESSAGES_PER_CALL`]): answers pull requests and takes
    /// replicated entries. Returns the number of messages.
    ///
    /// # Errors
    ///
    /// A closed or failing transport, a poisoned lock.
    pub fn process_incoming(&self, wait: Duration) -> AuditResult<usize> {
        let mut processed = 0;
        for _ in 0..MAX_MESSAGES_PER_CALL {
            let transport = {
                let inner = self.lock()?;
                match &inner.net {
                    Some(net) => Arc::clone(&net.transport),
                    None => return Ok(processed),
                }
            };
            let envelope = match transport.try_recv() {
                Ok(Some(envelope)) => envelope,
                Ok(None) => match transport.recv_timeout(wait) {
                    Ok(envelope) => envelope,
                    Err(TransportError::Timeout) => break,
                    Err(e) => return Err(AuditError::StorageError(format!("sync: {e}"))),
                },
                Err(e) => return Err(AuditError::StorageError(format!("sync: {e}"))),
            };
            processed += 1;
            let replies = {
                let mut inner = self.lock()?;
                if inner.manual_partition {
                    continue;
                }
                self.handle(&mut inner, &envelope, transport.max_payload())
            };
            for (to, payload) in replies {
                if let Ok(peer) = PeerId::new(to) {
                    // An unanswered pull is asked again by the next round.
                    let _ = transport.send(&peer, &payload);
                }
            }
        }
        Ok(processed)
    }

    /// [`PartitionTolerantStorage::send_pulls`], then
    /// [`PartitionTolerantStorage::process_incoming`].
    ///
    /// # Errors
    ///
    /// As those two.
    pub fn sync_round(&self, wait: Duration) -> AuditResult<SyncReport> {
        let mut report = self.send_pulls()?;
        report.processed = self.process_incoming(wait)?;
        Ok(report)
    }

    fn refuse(inner: &mut Inner, why: String) {
        inner.refused += 1;
        if inner.refusals.len() >= MAX_REFUSALS_KEPT {
            inner.refusals.pop_front();
        }
        inner.refusals.push_back(why);
    }

    /// Handles one message; returns the replies.
    fn handle(
        &self,
        inner: &mut Inner,
        envelope: &Envelope,
        max_payload: usize,
    ) -> Vec<(String, Vec<u8>)> {
        let trust_claimed = inner.net.as_ref().is_some_and(|n| n.trust_claimed);
        let sender = if trust_claimed {
            Some(envelope.claimed_sender())
        } else {
            envelope.authenticated_sender()
        };
        let Some(sender) = sender.map(|p| p.as_str().to_string()) else {
            Self::refuse(
                inner,
                format!(
                    "unauthenticated message claiming {}",
                    envelope.claimed_sender()
                ),
            );
            return Vec::new();
        };
        if !inner.peers.contains_key(&sender) {
            Self::refuse(inner, format!("message from {sender}, not a member"));
            return Vec::new();
        }
        let message = match sync::decode(envelope.payload()) {
            Ok(message) => message,
            Err(why) => {
                Self::refuse(inner, format!("message from {sender}: {why}"));
                return Vec::new();
            }
        };
        let now = inner.clock.now();
        let me = self.node_id.0.as_str();
        let own_len = inner.logs.len(me);
        if let Some(peer) = inner.peers.get_mut(&sender) {
            peer.last_heard = Some(now);
        }
        match message {
            sync::Message::Pull { after_seq, limit } => {
                if let Some(peer) = inner.peers.get_mut(&sender) {
                    peer.acked = peer.acked.max(after_seq.min(own_len));
                }
                let entries = inner.logs.after(me, after_seq);
                let budget = max_payload.saturating_sub(sync::MESSAGE_OVERHEAD);
                match sync::entries_reply(entries, limit as usize, budget) {
                    Ok(payload) => vec![(sender, payload)],
                    Err(why) => {
                        Self::refuse(inner, format!("reply to {sender}: {why}"));
                        Vec::new()
                    }
                }
            }
            sync::Message::Entries { entries, more } => {
                let mut entries = VecDeque::from(entries);
                if let Some(at) = entries.iter().position(|e| e.origin != sender) {
                    Self::refuse(
                        inner,
                        format!("{sender} sent an entry of {}", entries[at].origin),
                    );
                    entries.truncate(at);
                }
                let before = inner.logs.len(&sender);
                inner.waiting.insert(sender.clone(), entries);
                self.take_waiting(inner);
                // Asking again after a page that brought nothing would give the
                // same page again.
                let progress =
                    inner.logs.len(&sender) > before && !inner.waiting.contains_key(&sender);
                if more && progress {
                    match pull(&inner.logs, &sender) {
                        Ok(payload) => vec![(sender, payload)],
                        Err(_) => Vec::new(),
                    }
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// Takes every waiting entry whose turn has come, until none is left or
    /// all wait.
    fn take_waiting(&self, inner: &mut Inner) {
        let me = self.node_id.0.as_str();
        let members: BTreeSet<String> = inner.peers.keys().cloned().collect();
        let mut progress = true;
        while progress {
            progress = false;
            for (origin, mut entries) in std::mem::take(&mut inner.waiting) {
                while let Some(entry) = entries.pop_front() {
                    let strategy = self.config.conflict_strategy;
                    match inner.logs.push_remote(entry, me, &members, strategy) {
                        Ok(()) => progress = true,
                        Err(Refusal::Duplicate) => {}
                        Err(Refusal::Early(entry)) => {
                            entries.push_front(*entry);
                            break;
                        }
                        Err(Refusal::Invalid(why)) => {
                            Self::refuse(inner, why);
                            entries.clear();
                        }
                    }
                }
                if !entries.is_empty() {
                    inner.waiting.insert(origin, entries);
                }
            }
        }
    }

    /// [`Self::lock`] for a read of records.
    fn read(&self) -> AuditResult<MutexGuard<'_, Inner>> {
        if self.config.quorum_reads {
            return Err(unsupported_quorum("quorum_reads"));
        }
        self.lock()
    }

    /// Takes a local write.
    fn write(&self, inner: &mut Inner, record: AuditRecord) -> AuditResult<AuditRecord> {
        if self.config.quorum_writes {
            return Err(unsupported_quorum("quorum_writes"));
        }
        if !inner.peers.is_empty()
            && pending(inner, &self.node_id) >= self.config.max_pending_writes
        {
            return Err(AuditError::StorageError(format!(
                "{} local writes are not yet acknowledged by every member \
                 (max_pending_writes); sync before writing more",
                self.config.max_pending_writes
            )));
        }
        let entry = inner.logs.local_entry(&self.node_id.0, record)?;
        if let Some(net) = &inner.net {
            let size = sync::entry_size(&entry).map_err(AuditError::StorageError)?;
            let budget = net
                .transport
                .max_payload()
                .saturating_sub(sync::MESSAGE_OVERHEAD);
            if size > budget {
                return Err(AuditError::StorageError(format!(
                    "the record is {size} bytes as an entry, more than the transport carries \
                     ({budget})"
                )));
            }
        }
        let record = entry.record.clone();
        inner.logs.push_local(entry, self.config.conflict_strategy);
        Ok(record)
    }
}

fn pull(logs: &Logs, member: &str) -> AuditResult<Vec<u8>> {
    sync::encode(sync::Message::Pull {
        after_seq: logs.len(member),
        limit: MAX_ENTRIES_PER_MESSAGE as u32,
    })
    .map_err(AuditError::StorageError)
}

fn suspected(inner: &Inner) -> Vec<NodeId> {
    let now = inner.clock.now();
    let timeout =
        chrono::Duration::from_std(inner.heartbeat_timeout).unwrap_or(chrono::Duration::MAX);
    inner
        .peers
        .iter()
        .filter(|(_, p)| now.signed_duration_since(p.last_heard.unwrap_or(inner.started)) > timeout)
        .map(|(m, _)| NodeId(m.clone()))
        .collect()
}

fn pending(inner: &Inner, me: &NodeId) -> usize {
    let Some(acked) = inner.peers.values().map(|p| p.acked).min() else {
        return 0;
    };
    usize::try_from(inner.logs.len(&me.0).saturating_sub(acked)).unwrap_or(usize::MAX)
}

impl super::AuditStorage for PartitionTolerantStorage {
    /// Takes `record` as it is as a local write. Use
    /// [`super::AuditStorage::append_linked`] to link it to the head.
    fn store(&mut self, record: AuditRecord) -> AuditResult<()> {
        let mut inner = self.lock()?;
        self.write(&mut inner, record).map(|_| ())
    }

    fn append_linked(&mut self, mut record: AuditRecord) -> AuditResult<AuditRecord> {
        let mut inner = self.lock()?;
        record.try_relink(inner.logs.head())?;
        self.write(&mut inner, record)
    }

    fn get(&self, id: Uuid) -> AuditResult<AuditRecord> {
        self.read()?
            .logs
            .get(&id)
            .cloned()
            .ok_or(AuditError::RecordNotFound(id))
    }

    /// The records in merged order (see the module documentation).
    fn get_all(&self) -> AuditResult<Vec<AuditRecord>> {
        Ok(self.read()?.logs.records().cloned().collect())
    }

    fn get_by_statute(&self, statute_id: &str) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .read()?
            .logs
            .records()
            .filter(|r| r.statute_id == statute_id)
            .cloned()
            .collect())
    }

    fn get_by_subject(&self, subject_id: Uuid) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .read()?
            .logs
            .records()
            .filter(|r| r.subject_id == subject_id)
            .cloned()
            .collect())
    }

    fn get_by_time_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> AuditResult<Vec<AuditRecord>> {
        Ok(self
            .read()?
            .logs
            .records()
            .filter(|r| r.timestamp >= start && r.timestamp <= end)
            .cloned()
            .collect())
    }

    fn count(&self) -> AuditResult<usize> {
        Ok(self.read()?.logs.record_count())
    }

    /// The hash of the last record in merged order.
    fn get_last_hash(&self) -> AuditResult<Option<String>> {
        Ok(self.read()?.logs.head())
    }

    /// The head is the hash of the last record in merged order: setting it
    /// to that value succeeds, any other value is refused.
    fn set_last_hash(&mut self, hash: Option<String>) -> AuditResult<()> {
        if self.lock()?.logs.head() == hash {
            Ok(())
        } else {
            Err(AuditError::StorageError(
                "the head of a partition-tolerant trail is the hash of its last record and \
                 cannot be set"
                    .into(),
            ))
        }
    }
}

#[cfg(test)]
#[path = "partition_tolerant_tests.rs"]
mod tests;
