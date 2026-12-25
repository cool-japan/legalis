//! Pull replication of audit trails between the nodes of a
//! [`DistributedAuditManager`].
//!
//! # Model
//!
//! Every node is the only writer of its own trail (the `storage` given to
//! [`DistributedAuditManager::new`]) and serves it to the members. A node
//! that mirrors member `X` holds a replica store for `X`
//! ([`DistributedAuditManager::with_replica`]) and pulls from `X`: "records
//! after the record whose hash is my replica's head". Before anything is
//! stored, every received record's hash is recomputed and its link to the
//! replica's head checked, so a replica is always a verified prefix of the
//! origin's chain. A reply that does not continue the replica (a tampered
//! record, a rewritten or forked chain) stops the replication of that origin
//! with an error ([`ReplicaStatus::last_error`]); nothing is merged. For
//! several writers on one trail use [`super::raft`].
//!
//! Heartbeats ([`DistributedAuditManager::send_heartbeats`]) carry each
//! node's record count and head; a node that receives one from an origin it
//! mirrors and is behind pulls automatically.
//! [`DistributedAuditManager::mark_unresponsive`] marks members not heard
//! from for a given time as unavailable.
//!
//! # Who may talk
//!
//! A message is acted on only when its sender is a member and the
//! transport authenticated the sender's name
//! ([`legalis_core::transport::Envelope::authenticated_sender`]). Everything
//! else is refused without an answer and recorded
//! ([`DistributedAuditManager::refusals`]).
//! [`DistributedAuditManager::connected`] refuses a transport that does not
//! authenticate its peers; [`DistributedAuditManager::insecure_trust_claimed_sender_names`]
//! accepts one and trusts claimed names (closed networks only). Use the
//! TCP transport in signed mode (hybrid Ed25519 + ML-DSA-65) or with TLS
//! client certificates. Records are verified by their hash chain, which
//! shows integrity and order, not who wrote them: anchor or sign chain
//! heads for that.
//!
//! # Delivery
//!
//! A send whose outcome is unknown is reported as such
//! ([`DistributedError::is_outcome_unknown`]) and never retried
//! automatically; pulls and heartbeats are idempotent, so the caller may
//! repeat them.

mod wire;

pub use wire::{MAX_PULL_RECORDS, REPLICATION_PROTOCOL, REPLICATION_VERSION};

use super::sync::{append_checked, check_next};
use super::{DistributedAuditManager, DistributedError, NodeId, NodeInfo, NodeStatus};
use crate::AuditRecord;
pub use crate::async_batch::SharedAuditStorage;
use legalis_core::clock::Clock;
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};
use wire::Message;

/// Most refusals kept for inspection.
const MAX_REFUSALS: usize = 256;

pub(super) struct Link {
    transport: Arc<dyn Transport>,
    members: HashSet<NodeId>,
    trust_claimed_names: bool,
}

pub(super) struct Replica {
    store: SharedAuditStorage,
    caught_up: bool,
    last_error: Option<String>,
}

#[derive(Default)]
pub(super) struct Refusals {
    recent: VecDeque<String>,
    count: u64,
}

/// The state of the replica of one origin.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplicaStatus {
    /// The origin node.
    pub origin: NodeId,
    /// Records in the replica.
    pub records: usize,
    /// The replica's chain head.
    pub head: Option<String>,
    /// Whether the last answer of the origin said there was nothing more.
    pub caught_up: bool,
    /// Why replication of this origin stopped, if it did.
    pub last_error: Option<String>,
}

/// The outcome of one heartbeat send.
#[derive(Debug)]
#[non_exhaustive]
pub struct HeartbeatOutcome {
    /// The member.
    pub member: NodeId,
    /// Delivered (`Ok`), not delivered, or outcome unknown
    /// ([`DistributedError::is_outcome_unknown`]).
    pub result: Result<(), DistributedError>,
}

fn lock_error() -> DistributedError {
    DistributedError::InvalidState("a lock of the distributed audit manager is poisoned".into())
}

fn storage_error(e: crate::AuditError) -> DistributedError {
    DistributedError::StorageError(e.to_string())
}

fn peer_of(node: &NodeId) -> Result<PeerId, DistributedError> {
    PeerId::new(node.0.clone())
        .map_err(|e| DistributedError::InvalidState(format!("node id {:?}: {e}", node.0)))
}

fn send_error(to: &NodeId, e: TransportError) -> DistributedError {
    match e {
        TransportError::OutcomeUnknown { .. } => {
            DistributedError::outcome_unknown(format!("message to {}: {e}", to.0))
        }
        other => {
            DistributedError::NetworkError(format!("message to {} not delivered: {other}", to.0))
        }
    }
}

impl DistributedAuditManager {
    /// Attaches `transport` and accepts messages from `members` only. The
    /// transport's name must be this node's id, and it must authenticate
    /// its peers.
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] when the transport does not
    /// authenticate peers (see
    /// [`DistributedAuditManager::insecure_trust_claimed_sender_names`]), its
    /// name is not the node id, or a member id is not a valid peer name.
    pub fn connected(
        self,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
    ) -> Result<Self, DistributedError> {
        if !transport.authenticates_peers() {
            return Err(DistributedError::InvalidState(
                "the transport does not authenticate peers: anyone could pose as a member \
                 (use insecure_trust_claimed_sender_names to accept that)"
                    .into(),
            ));
        }
        self.attach(transport, members, false)
    }

    /// Like [`DistributedAuditManager::connected`] on a transport that does
    /// not authenticate its peers: sender names are trusted as claimed, so
    /// anyone who can reach the transport can pose as a member, read this
    /// node's trail and feed its replicas (which still verify every hash and
    /// link). For closed networks only.
    ///
    /// # Errors
    ///
    /// As [`DistributedAuditManager::connected`], except for the
    /// authentication check.
    pub fn insecure_trust_claimed_sender_names(
        self,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
    ) -> Result<Self, DistributedError> {
        self.attach(transport, members, true)
    }

    fn attach(
        mut self,
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
        trust_claimed_names: bool,
    ) -> Result<Self, DistributedError> {
        if transport.local_peer().as_str() != self.node_id.0 {
            return Err(DistributedError::InvalidState(format!(
                "the transport is {} but the node is {}",
                transport.local_peer(),
                self.node_id.0
            )));
        }
        let members: HashSet<NodeId> = members.into_iter().filter(|m| *m != self.node_id).collect();
        {
            let mut nodes = self.nodes.write().map_err(|_| lock_error())?;
            for member in &members {
                peer_of(member)?;
                nodes.entry(member.clone()).or_insert_with(|| {
                    let mut info =
                        NodeInfo::new(member.clone(), String::new(), "unknown".to_string());
                    // Not heard from yet.
                    info.status = NodeStatus::Unavailable;
                    info
                });
            }
        }
        self.link = Some(Link {
            transport,
            members,
            trust_claimed_names,
        });
        Ok(self)
    }

    /// Sets the address recorded for the local node (the one the others
    /// use to reach it).
    #[must_use]
    pub fn with_address(self, address: impl Into<String>) -> Self {
        if let Ok(mut nodes) = self.nodes.write()
            && let Some(info) = nodes.get_mut(&self.node_id)
        {
            info.address = address.into();
        }
        self
    }

    /// Uses `clock` for `last_seen` times.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Mirrors the trail of `origin` into `store` (which must hold a
    /// verified prefix of that trail, normally an empty store).
    #[must_use]
    pub fn with_replica(self, origin: NodeId, store: SharedAuditStorage) -> Self {
        if let Ok(mut replicas) = self.replicas.lock() {
            replicas.insert(
                origin,
                Replica {
                    store,
                    caught_up: false,
                    last_error: None,
                },
            );
        }
        self
    }

    /// Whether a transport is attached.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.link.is_some()
    }

    fn link(&self) -> Result<&Link, DistributedError> {
        self.link.as_ref().ok_or_else(|| {
            DistributedError::not_configured("transport (use DistributedAuditManager::connected)")
        })
    }

    fn send(&self, to: &NodeId, message: &Message) -> Result<(), DistributedError> {
        let link = self.link()?;
        let payload = wire::encode(message)?;
        link.transport
            .send(&peer_of(to)?, &payload)
            .map_err(|e| send_error(to, e))
    }

    fn refuse(&self, reason: String) {
        tracing::warn!(node = %self.node_id.0, %reason, "refused a replication message");
        if let Ok(mut refusals) = self.refusals.lock() {
            refusals.count += 1;
            if refusals.recent.len() == MAX_REFUSALS {
                refusals.recent.pop_front();
            }
            refusals.recent.push_back(reason);
        }
    }

    /// Messages refused so far (non-members, unauthenticated senders,
    /// malformed or unexpected messages).
    #[must_use]
    pub fn refused_count(&self) -> u64 {
        self.refusals.lock().map(|r| r.count).unwrap_or(0)
    }

    /// The most recent refusals (at most 256), oldest first.
    #[must_use]
    pub fn refusals(&self) -> Vec<String> {
        self.refusals
            .lock()
            .map(|r| r.recent.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Sends a heartbeat (this node's record count and head) to every
    /// member, and reports each send.
    ///
    /// # Errors
    ///
    /// A not-configured error without a transport; the storage errors.
    pub fn send_heartbeats(&self) -> Result<Vec<HeartbeatOutcome>, DistributedError> {
        let link = self.link()?;
        let message = Message::Heartbeat {
            record_count: self.storage.count().map_err(storage_error)?,
            head: self.storage.get_last_hash().map_err(storage_error)?,
        };
        let mut members: Vec<&NodeId> = link.members.iter().collect();
        members.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(members
            .into_iter()
            .map(|member| HeartbeatOutcome {
                member: member.clone(),
                result: self.send(member, &message),
            })
            .collect())
    }

    fn with_replica_of<T>(
        &self,
        origin: &NodeId,
        f: impl FnOnce(&mut Replica) -> Result<T, DistributedError>,
    ) -> Result<T, DistributedError> {
        let mut replicas = self.replicas.lock().map_err(|_| lock_error())?;
        let replica = replicas.get_mut(origin).ok_or_else(|| {
            DistributedError::not_configured(format!("replica store for {}", origin.0))
        })?;
        f(replica)
    }

    fn replica_head(replica: &Replica) -> Result<Option<String>, DistributedError> {
        replica
            .store
            .lock()
            .map_err(|_| lock_error())?
            .get_last_hash()
            .map_err(storage_error)
    }

    /// Asks `origin` for the records after this node's replica head.
    ///
    /// # Errors
    ///
    /// A not-configured error without a transport or a replica store for
    /// `origin`; [`DistributedError::NodeNotFound`] for a non-member; the
    /// send errors (outcome unknown included).
    pub fn request_sync(&self, origin: &NodeId) -> Result<(), DistributedError> {
        let link = self.link()?;
        if !link.members.contains(origin) {
            return Err(DistributedError::NodeNotFound(origin.0.clone()));
        }
        let after = self.with_replica_of(origin, |replica| {
            replica.caught_up = false;
            Self::replica_head(replica)
        })?;
        self.send(
            origin,
            &Message::Pull {
                after,
                limit: MAX_PULL_RECORDS,
            },
        )
    }

    /// The state of the replica of `origin`.
    ///
    /// # Errors
    ///
    /// A not-configured error without a replica store for `origin`; the
    /// storage errors.
    pub fn replica_status(&self, origin: &NodeId) -> Result<ReplicaStatus, DistributedError> {
        self.with_replica_of(origin, |replica| {
            let store = replica.store.lock().map_err(|_| lock_error())?;
            Ok(ReplicaStatus {
                origin: origin.clone(),
                records: store.count().map_err(storage_error)?,
                head: store.get_last_hash().map_err(storage_error)?,
                caught_up: replica.caught_up,
                last_error: replica.last_error.clone(),
            })
        })
    }

    /// Handles incoming messages: waits up to `wait` for the first one,
    /// then handles everything already waiting. Returns how many messages
    /// were handled (refused ones included).
    ///
    /// # Errors
    ///
    /// A not-configured error without a transport;
    /// [`DistributedError::NetworkError`] when the transport has shut
    /// down.
    pub fn process_incoming(&self, wait: Duration) -> Result<usize, DistributedError> {
        let link = self.link()?;
        let first = match link.transport.recv_timeout(wait) {
            Ok(envelope) => envelope,
            Err(TransportError::Timeout) => return Ok(0),
            Err(e) => return Err(DistributedError::NetworkError(e.to_string())),
        };
        self.handle(link, first);
        let mut handled = 1;
        loop {
            match link.transport.try_recv() {
                Ok(Some(envelope)) => {
                    self.handle(link, envelope);
                    handled += 1;
                }
                Ok(None) => return Ok(handled),
                Err(e) => return Err(DistributedError::NetworkError(e.to_string())),
            }
        }
    }

    /// Pulls from `origin` until the replica has everything the origin
    /// reported (handling every other message meanwhile) or `timeout`
    /// passes.
    ///
    /// # Errors
    ///
    /// The errors of [`DistributedAuditManager::request_sync`];
    /// [`DistributedError::SyncFailed`] when the origin's answer does not
    /// continue the replica (tampering, a forked chain) or the origin
    /// refuses; [`DistributedError::NetworkError`] at the timeout.
    pub fn sync_from(
        &self,
        origin: &NodeId,
        timeout: Duration,
    ) -> Result<ReplicaStatus, DistributedError> {
        self.with_replica_of(origin, |replica| {
            replica.last_error = None;
            Ok(())
        })?;
        self.request_sync(origin)?;
        let deadline = Instant::now() + timeout;
        loop {
            let status = self.replica_status(origin)?;
            if let Some(error) = &status.last_error {
                return Err(DistributedError::SyncFailed(error.clone()));
            }
            if status.caught_up {
                return Ok(status);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(DistributedError::NetworkError(format!(
                    "no complete answer from {} within {timeout:?}",
                    origin.0
                )));
            }
            self.process_incoming(left.min(Duration::from_millis(50)))?;
        }
    }

    /// Serves requests until `deadline`, sending heartbeats every
    /// `heartbeat_every` (and at the start) when given. Returns the number
    /// of messages handled.
    ///
    /// # Errors
    ///
    /// As [`DistributedAuditManager::process_incoming`]; the storage errors
    /// of a heartbeat.
    pub fn serve_until(
        &self,
        deadline: Instant,
        heartbeat_every: Option<Duration>,
    ) -> Result<usize, DistributedError> {
        let mut handled = 0;
        let mut next_heartbeat = Instant::now();
        while Instant::now() < deadline {
            if let Some(every) = heartbeat_every
                && Instant::now() >= next_heartbeat
            {
                for outcome in self.send_heartbeats()? {
                    if let Err(e) = outcome.result {
                        tracing::debug!(member = %outcome.member.0, "heartbeat: {e}");
                    }
                }
                next_heartbeat = Instant::now() + every;
            }
            let mut wait = deadline.saturating_duration_since(Instant::now());
            if heartbeat_every.is_some() {
                wait = wait.min(next_heartbeat.saturating_duration_since(Instant::now()));
            }
            handled += self.process_incoming(wait.min(Duration::from_millis(100)))?;
        }
        Ok(handled)
    }

    /// Marks every member not heard from within `max_silence` (by the
    /// manager's clock) as [`NodeStatus::Unavailable`] and returns them.
    ///
    /// # Errors
    ///
    /// A not-configured error without a transport.
    pub fn mark_unresponsive(
        &self,
        max_silence: chrono::Duration,
    ) -> Result<Vec<NodeId>, DistributedError> {
        let link = self.link()?;
        let now = self.clock.now();
        let mut nodes = self.nodes.write().map_err(|_| lock_error())?;
        let mut marked: Vec<NodeId> = nodes
            .values_mut()
            .filter(|n| link.members.contains(&n.id) && now - n.last_seen > max_silence)
            .map(|n| {
                n.status = NodeStatus::Unavailable;
                n.id.clone()
            })
            .collect();
        marked.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(marked)
    }

    fn handle(&self, link: &Link, envelope: Envelope) {
        let sender = match envelope.authenticated_sender() {
            Some(sender) => sender.clone(),
            None if link.trust_claimed_names => envelope.claimed_sender().clone(),
            None => {
                self.refuse(format!(
                    "unauthenticated message claiming to be from {}",
                    envelope.claimed_sender()
                ));
                return;
            }
        };
        let from = NodeId::new(sender.as_str());
        if !link.members.contains(&from) {
            self.refuse(format!("message from non-member {}", from.0));
            return;
        }
        let message = match wire::decode(envelope.payload(), link.transport.max_payload()) {
            Ok(message) => message,
            Err(e) => {
                self.refuse(format!("from {}: {e}", from.0));
                return;
            }
        };
        let outcome = match message {
            Message::Heartbeat { record_count, head } => {
                self.on_heartbeat(&from, record_count, head)
            }
            Message::Pull { after, limit } => self.on_pull(&from, after, limit),
            Message::Records {
                after,
                records,
                has_more,
                head,
            } => self.on_records(&from, after, records, has_more, head),
            Message::Error { reason } => {
                self.fail_replica(&from, format!("{} refused the pull: {reason}", from.0));
                Ok(())
            }
        };
        if let Err(e) = outcome {
            tracing::warn!(node = %self.node_id.0, peer = %from.0, "replication: {e}");
        }
    }

    fn touch(&self, from: &NodeId, record_count: Option<usize>, head: Option<Option<String>>) {
        if let Ok(mut nodes) = self.nodes.write()
            && let Some(info) = nodes.get_mut(from)
        {
            info.status = NodeStatus::Active;
            info.last_seen = self.clock.now();
            if let Some(count) = record_count {
                info.record_count = count;
            }
            if let Some(head) = head {
                info.last_hash = head;
            }
        }
    }

    fn on_heartbeat(
        &self,
        from: &NodeId,
        record_count: usize,
        head: Option<String>,
    ) -> Result<(), DistributedError> {
        self.touch(from, Some(record_count), Some(head.clone()));
        let behind = {
            let replicas = self.replicas.lock().map_err(|_| lock_error())?;
            match replicas.get(from) {
                Some(replica) if replica.last_error.is_none() => {
                    Self::replica_head(replica)? != head
                }
                _ => false,
            }
        };
        if behind {
            self.request_sync(from)?;
        }
        Ok(())
    }

    fn on_pull(
        &self,
        from: &NodeId,
        after: Option<String>,
        limit: usize,
    ) -> Result<(), DistributedError> {
        self.touch(from, None, None);
        let link = self.link()?;
        let all = self.storage.get_all().map_err(storage_error)?;
        let head = all.last().map(|r| r.record_hash.clone());
        let start = match &after {
            None => 0,
            Some(hash) => match all.iter().position(|r| &r.record_hash == hash) {
                Some(i) => i + 1,
                None => {
                    return self.send(
                        from,
                        &Message::Error {
                            reason: "the requested position is not in this trail \
                                     (the replica diverged or belongs to another chain)"
                                .into(),
                        },
                    );
                }
            },
        };
        let available = all.len().saturating_sub(start);
        let mut take = available.min(limit).min(MAX_PULL_RECORDS);
        loop {
            let records: Vec<AuditRecord> = all[start..start + take].to_vec();
            let message = Message::Records {
                after: after.clone(),
                records,
                has_more: take < available,
                head: head.clone(),
            };
            let payload = wire::encode(&message)?;
            if payload.len() <= link.transport.max_payload() {
                return self.send(from, &message);
            }
            if take <= 1 {
                return self.send(
                    from,
                    &Message::Error {
                        reason: "a record is larger than the transport's message limit".into(),
                    },
                );
            }
            take /= 2;
        }
    }

    fn fail_replica(&self, origin: &NodeId, reason: String) {
        tracing::warn!(node = %self.node_id.0, origin = %origin.0, %reason, "replication stopped");
        if let Ok(mut replicas) = self.replicas.lock()
            && let Some(replica) = replicas.get_mut(origin)
        {
            replica.last_error = Some(reason);
        }
    }

    fn on_records(
        &self,
        from: &NodeId,
        after: Option<String>,
        records: Vec<AuditRecord>,
        has_more: bool,
        origin_head: Option<String>,
    ) -> Result<(), DistributedError> {
        self.touch(from, None, Some(origin_head.clone()));
        let applied = {
            let mut replicas = self.replicas.lock().map_err(|_| lock_error())?;
            let Some(replica) = replicas.get_mut(from) else {
                drop(replicas);
                self.refuse(format!("records from {} without a replica store", from.0));
                return Ok(());
            };
            if replica.last_error.is_some() {
                return Ok(());
            }
            let mut store = replica.store.lock().map_err(|_| lock_error())?;
            let mut head = store.get_last_hash().map_err(storage_error)?;
            if head != after {
                drop(store);
                drop(replicas);
                self.refuse(format!(
                    "stale or unexpected answer from {} (it continues another position)",
                    from.0
                ));
                return Ok(());
            }
            let mut failure = None;
            let received = records.len();
            for record in records {
                let next = record.record_hash.clone();
                let appended = check_next(&record, head.as_deref(), from)
                    .and_then(|()| append_checked(store.as_mut(), record, from));
                if let Err(reason) = appended {
                    failure = Some(reason);
                    break;
                }
                head = Some(next);
            }
            drop(store);
            match failure {
                Some(reason) => {
                    replica.last_error = Some(reason.clone());
                    tracing::warn!(node = %self.node_id.0, origin = %from.0, %reason, "replication stopped");
                    None
                }
                None if !has_more && received == 0 && head != origin_head => {
                    let reason = format!("{} reports a chain head it does not serve", from.0);
                    replica.last_error = Some(reason);
                    None
                }
                None => {
                    replica.caught_up = !has_more && head == origin_head;
                    Some(head)
                }
            }
        };
        let more = has_more || applied.as_ref().is_some_and(|head| *head != origin_head);
        if more && applied.is_some() {
            self.send(
                from,
                &Message::Pull {
                    after: applied.flatten(),
                    limit: MAX_PULL_RECORDS,
                },
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
