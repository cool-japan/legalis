//! Distributed legal reasoning: replicated statute registries, gossip and
//! sharded entailment.
//!
//! * [`VectorClock`] / [`VersionedStatute`]: causality tracking of statute
//!   versions; [`ConflictResolver`] decides between two versions or reports
//!   a conflict for the application ([`Resolution::Conflict`]).
//! * [`LocalNode`]: a node identity. [`LocalNode::connected`] attaches a
//!   [`crate::transport::Transport`] (the in-process hub or TCP), over
//!   which [`DistributedNode::send_statute`] and
//!   [`DistributedNode::receive_statutes`] exchange real messages
//!   ([`wire`] format, version 1). A node created with [`LocalNode::new`]
//!   has no network: sending is an error.
//! * [`DistributedRegistry`]: a statute registry that merges remote
//!   versions, queues conflicts it may not resolve on its own, and runs
//!   push-pull anti-entropy gossip ([`DistributedRegistry::gossip_round`],
//!   Demers et al. 1987) with peers chosen uniformly at random
//!   ([`GossipProtocol::select_peers_with`]).
//! * [`ShardRouter`] / [`DistributedEntailmentEngine`]: statutes placed on
//!   shards; [`DistributedEntailmentEngine::entail`] evaluates every shard
//!   ([`EntailmentShard`]: in process with [`LocalShard`], over a transport
//!   with [`RemoteShard`] and [`ShardServer`]) and merges the results in
//!   insertion order. [`CrossShardCoordinator::scatter_gather`] queries
//!   shards in parallel under one deadline and reports late and failed
//!   shards separately.
//!
//! # Trust
//!
//! Every consumer here acts only on messages whose sender the transport
//! authenticated ([`crate::transport::Envelope::authenticated_sender`]:
//! the in-process hub, TCP in signed or TLS client-certificate mode) and
//! that it is allowed to hear from:
//!
//! * a connected [`LocalNode`] takes replication messages only from the
//!   members it was given ([`LocalNode::connected`]); others are dropped
//!   and reported by [`LocalNode::take_rejections`];
//! * a [`ShardServer`] serves only its coordinators
//!   ([`ShardServerPolicy`]); a [`RemoteShard`] takes answers only from its
//!   server.
//!
//! Each has an opt-in for transports that do not authenticate
//! (`insecure_trust_claimed_sender_names`): then sender names are claims
//! and any host that reaches a node can speak for any member. Only for a
//! closed network whose every host is trusted.
//!
//! Authentication covers the transport sender, not the content: the
//! `modified_by` and the vector clock of a version are what the
//! (authenticated) member that sent it says. Members are trusted to
//! replicate faithfully; to verify who wrote a statute, sign the statutes
//! themselves (legalis-crypto) and verify them before use.
//!
//! ## Example
//!
//! ```
//! use legalis_core::distributed::{LocalNode, NodeId, DistributedRegistry};
//! use legalis_core::{Statute, Effect, EffectType};
//!
//! // Create a local node
//! let node = LocalNode::new(NodeId::new("node-1"));
//!
//! // Create a distributed registry
//! let mut registry = DistributedRegistry::new(node);
//!
//! // Add statutes
//! let statute = Statute::new("law-1", "Tax Law", Effect::new(EffectType::Grant, "Tax credit"));
//! registry.add_local(statute);
//!
//! assert_eq!(registry.len(), 1);
//! ```

use crate::Statute;
use crate::clock::{Clock, SystemClock};
use crate::transport::{PeerId, Transport, TransportError};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

mod conflict;
mod coordinator;
mod gossip;
mod remote_shard;
mod shards;
pub mod wire;

pub use conflict::{ConflictChoice, MergeOutcome, PendingConflict, Resolution};
pub use coordinator::ScatterGather;
pub use gossip::{GossipRoundReport, SyncReport};
pub use remote_shard::{RemoteShard, ShardServer, ShardServerPolicy};
pub use shards::{DistributedEntailment, EntailmentShard, LocalShard, ShardQuery, ShardResult};
pub use wire::DigestEntry;

/// Why a distributed operation failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum DistributedError {
    /// The node is marked unavailable.
    #[error("node {0} is unavailable")]
    Unavailable(String),
    /// The node has no message transport.
    #[error(
        "node {0} has no message transport (LocalNode::new creates a node without a network; attach one with LocalNode::connected)"
    )]
    NotConnected(String),
    /// The transport failed; see [`TransportError`] for whether a message
    /// was delivered.
    #[error("transport: {0}")]
    Transport(#[from] TransportError),
    /// A message could not be encoded or decoded.
    #[error("encoding: {0}")]
    Encoding(String),
    /// The shard router was created with zero shards.
    #[error("the shard router has no shards")]
    NoShards,
    /// No evaluator is registered for the shard a statute routes to.
    #[error("no evaluator is registered for shard {0}")]
    MissingShard(u32),
    /// A shard failed or did not answer.
    #[error("shard {shard}: {reason}")]
    Shard {
        /// The shard.
        shard: u32,
        /// What happened.
        reason: String,
    },
    /// No statute with this id is held.
    #[error("statute {0} not found")]
    NotFound(String),
    /// No conflict is pending for this statute id, or the choice names a
    /// version that does not exist.
    #[error("no such pending conflict choice for statute {0}")]
    NoConflict(String),
}

impl From<wire::WireError> for DistributedError {
    fn from(e: wire::WireError) -> Self {
        Self::Encoding(e.0)
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The transport name of a node.
fn peer_of(node: &NodeId) -> Result<PeerId, DistributedError> {
    PeerId::new(node.as_str()).map_err(DistributedError::from)
}

/// Unique identifier for a node in the distributed system.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(String);

impl NodeId {
    /// Creates a new node ID.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::NodeId;
    ///
    /// let node_id = NodeId::new("node-1");
    /// assert_eq!(node_id.as_str(), "node-1");
    /// ```
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Returns the node ID as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for NodeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Vector clock for tracking causality in distributed systems.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VectorClock {
    clocks: HashMap<NodeId, u64>,
}

impl VectorClock {
    /// Creates a new empty vector clock.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::VectorClock;
    ///
    /// let clock = VectorClock::new();
    /// assert_eq!(clock.len(), 0);
    /// ```
    pub fn new() -> Self {
        Self {
            clocks: HashMap::new(),
        }
    }

    /// Increments the clock for a specific node.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{VectorClock, NodeId};
    ///
    /// let mut clock = VectorClock::new();
    /// let node = NodeId::new("node-1");
    /// clock.increment(&node);
    /// assert_eq!(clock.get(&node), 1);
    /// ```
    pub fn increment(&mut self, node: &NodeId) {
        let counter = self.clocks.entry(node.clone()).or_insert(0);
        *counter += 1;
    }

    /// Gets the clock value for a specific node.
    pub fn get(&self, node: &NodeId) -> u64 {
        self.clocks.get(node).copied().unwrap_or(0)
    }

    /// Returns the number of nodes tracked.
    pub fn len(&self) -> usize {
        self.clocks.len()
    }

    /// Returns `true` if no nodes are tracked.
    pub fn is_empty(&self) -> bool {
        self.clocks.is_empty()
    }

    /// Merges another vector clock, taking the maximum for each node.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{VectorClock, NodeId};
    ///
    /// let mut clock1 = VectorClock::new();
    /// let mut clock2 = VectorClock::new();
    /// let node1 = NodeId::new("node-1");
    /// let node2 = NodeId::new("node-2");
    ///
    /// clock1.increment(&node1);
    /// clock1.increment(&node1);
    /// clock2.increment(&node2);
    ///
    /// clock1.merge(&clock2);
    /// assert_eq!(clock1.get(&node1), 2);
    /// assert_eq!(clock1.get(&node2), 1);
    /// ```
    pub fn merge(&mut self, other: &VectorClock) {
        for (node, &value) in &other.clocks {
            let current = self.clocks.entry(node.clone()).or_insert(0);
            *current = (*current).max(value);
        }
    }

    /// Checks if this clock happens-before another clock.
    pub fn happens_before(&self, other: &VectorClock) -> bool {
        let mut strictly_less = false;
        for (node, &value) in &self.clocks {
            let other_value = other.get(node);
            if value > other_value {
                return false;
            }
            if value < other_value {
                strictly_less = true;
            }
        }
        for node in other.clocks.keys() {
            if !self.clocks.contains_key(node) {
                strictly_less = true;
            }
        }
        strictly_less
    }

    /// Checks if two clocks are concurrent (neither happens-before the other).
    ///
    /// Equal clocks are concurrent by this definition; use `==` to tell
    /// them apart.
    pub fn is_concurrent(&self, other: &VectorClock) -> bool {
        !self.happens_before(other) && !other.happens_before(self)
    }

    /// The `(node, counter)` entries, ordered by node.
    #[must_use]
    pub fn entries(&self) -> Vec<(NodeId, u64)> {
        let mut entries: Vec<(NodeId, u64)> =
            self.clocks.iter().map(|(n, c)| (n.clone(), *c)).collect();
        entries.sort();
        entries
    }
}

impl Default for VectorClock {
    fn default() -> Self {
        Self::new()
    }
}

/// Versioned statute with vector clock for conflict resolution.
///
/// Two versions are equal when their clocks, modifiers and timestamps are
/// equal and their statutes have the same content digest
/// ([`crate::digest::statute_digest`]).
#[derive(Clone, Debug)]
pub struct VersionedStatute {
    /// The statute
    pub statute: Statute,
    /// Vector clock for causality tracking
    pub version: VectorClock,
    /// Node that last modified this statute
    pub modified_by: NodeId,
    /// Timestamp of last modification in seconds since the Unix epoch (for
    /// tie-breaking)
    pub timestamp: u64,
}

/// Whether two statutes have the same content (equal content digests).
pub(crate) fn same_statute(a: &Statute, b: &Statute) -> bool {
    match (
        crate::digest::statute_digest(a),
        crate::digest::statute_digest(b),
    ) {
        (Ok(x), Ok(y)) => x == y,
        // The digest model is total over the public types; should it ever
        // fail, compare the complete debug representations.
        _ => format!("{a:?}") == format!("{b:?}"),
    }
}

impl PartialEq for VersionedStatute {
    fn eq(&self, other: &Self) -> bool {
        self.version == other.version
            && self.modified_by == other.modified_by
            && self.timestamp == other.timestamp
            && same_statute(&self.statute, &other.statute)
    }
}

/// Seconds since the Unix epoch from `clock` (0 before the epoch).
fn unix_seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

impl VersionedStatute {
    /// Creates a new versioned statute stamped with the system clock (see
    /// [`VersionedStatute::with_clock`]).
    pub fn new(statute: Statute, node: NodeId) -> Self {
        Self::with_clock(statute, node, &SystemClock)
    }

    /// Creates a new versioned statute stamped with `clock`.
    pub fn with_clock(statute: Statute, node: NodeId, clock: &dyn Clock) -> Self {
        Self::new_at(statute, node, unix_seconds(clock))
    }

    /// Creates a new versioned statute with an explicit timestamp (seconds
    /// since the Unix epoch).
    pub fn new_at(statute: Statute, node: NodeId, timestamp: u64) -> Self {
        let mut version = VectorClock::new();
        version.increment(&node);
        Self {
            statute,
            version,
            modified_by: node,
            timestamp,
        }
    }

    /// Updates the statute, incrementing the version, stamped with the
    /// system clock (see [`VersionedStatute::update_with_clock`]).
    pub fn update(&mut self, statute: Statute, node: NodeId) {
        self.update_with_clock(statute, node, &SystemClock);
    }

    /// Updates the statute, incrementing the version, stamped with `clock`.
    pub fn update_with_clock(&mut self, statute: Statute, node: NodeId, clock: &dyn Clock) {
        self.update_at(statute, node, unix_seconds(clock));
    }

    /// Updates the statute, incrementing the version, with an explicit
    /// timestamp.
    pub fn update_at(&mut self, statute: Statute, node: NodeId, timestamp: u64) {
        self.statute = statute;
        self.version.increment(&node);
        self.modified_by = node;
        self.timestamp = timestamp;
    }

    /// Resolves a conflict between two versions using Last-Write-Wins (LWW) strategy.
    ///
    /// Returns the winning version.
    pub fn resolve_conflict<'a>(
        a: &'a VersionedStatute,
        b: &'a VersionedStatute,
    ) -> &'a VersionedStatute {
        // If one happens-before the other, choose the later one
        if a.version.happens_before(&b.version) {
            return b;
        }
        if b.version.happens_before(&a.version) {
            return a;
        }

        // Concurrent updates: use timestamp for tie-breaking
        if a.timestamp > b.timestamp {
            a
        } else if b.timestamp > a.timestamp {
            b
        } else {
            // Same timestamp: use node ID for deterministic ordering
            if a.modified_by > b.modified_by { a } else { b }
        }
    }
}

/// A message between distributed nodes.
#[derive(Debug, Clone, PartialEq)]
pub enum NodeMessage {
    /// A statute version (replication).
    Statute(Box<VersionedStatute>),
    /// A gossip digest: the receiver answers with the versions the sender
    /// lacks and, when it lacks versions itself, a [`NodeMessage::DigestReply`].
    Digest(Vec<DigestEntry>),
    /// A gossip digest sent in answer to a digest; never answered with a
    /// digest.
    DigestReply(Vec<DigestEntry>),
}

impl NodeMessage {
    fn to_wire(&self) -> wire::WireMessage {
        match self {
            Self::Statute(v) => wire::WireMessage::Statute(v.clone()),
            Self::Digest(d) => wire::WireMessage::Digest(d.clone()),
            Self::DigestReply(d) => wire::WireMessage::DigestReply(d.clone()),
        }
    }
}

/// A message a node received.
#[derive(Debug, Clone, PartialEq)]
pub struct ReceivedMessage {
    /// The sender: for a connected [`LocalNode`] a member whose name the
    /// transport authenticated (or, with
    /// [`LocalNode::insecure_trust_claimed_sender_names`], a member's
    /// claimed name); `None` when the node implementation does not report
    /// senders.
    pub from: Option<NodeId>,
    /// The message.
    pub message: NodeMessage,
}

/// A received message that was dropped: its sender was not authenticated
/// or not allowed, or it could not be decoded or was not for the receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedMessage {
    /// The sender's name as announced (authenticated or not: a refusal
    /// may be the very reason it was not).
    pub from: String,
    /// Why it was dropped.
    pub reason: String,
}

/// Trait for distributed node operations.
pub trait DistributedNode: Send + Sync {
    /// Gets the node's unique identifier.
    fn node_id(&self) -> &NodeId;

    /// Checks if the node is available.
    fn is_available(&self) -> bool;

    /// Sends a statute to another node. `Ok` means the recipient accepted
    /// it; an implementation without a network returns an error.
    fn send_statute(&self, target: &NodeId, statute: &VersionedStatute) -> Result<(), String>;

    /// The statutes other nodes sent to this node since the last call.
    fn receive_statutes(&self) -> Vec<VersionedStatute>;

    /// Sends any replication or gossip message. The provided
    /// implementation sends statutes with [`DistributedNode::send_statute`]
    /// and refuses digests.
    fn send_message(&self, target: &NodeId, message: &NodeMessage) -> Result<(), String> {
        match message {
            NodeMessage::Statute(statute) => self.send_statute(target, statute),
            NodeMessage::Digest(_) | NodeMessage::DigestReply(_) => Err(format!(
                "node {} cannot send gossip digests",
                self.node_id()
            )),
        }
    }

    /// Every message received since the last call. The provided
    /// implementation returns [`DistributedNode::receive_statutes`] without
    /// senders.
    fn receive_messages(&self) -> Vec<ReceivedMessage> {
        self.receive_statutes()
            .into_iter()
            .map(|statute| ReceivedMessage {
                from: None,
                message: NodeMessage::Statute(Box::new(statute)),
            })
            .collect()
    }
}

/// Most rejected messages a [`LocalNode`] remembers (the oldest are
/// dropped first).
pub const MAX_REMEMBERED_REJECTIONS: usize = 1024;

/// A node: an identity, an availability flag and, when connected, a
/// message transport.
///
/// [`LocalNode::new`] creates a node without a network (for a single
/// process: sending fails with [`DistributedError::NotConnected`], nothing
/// is ever received). [`LocalNode::connected`] attaches a
/// [`Transport`] whose local name is the node id and the membership it
/// replicates with; messages then travel in the [`wire`] format.
pub struct LocalNode {
    id: NodeId,
    available: bool,
    /// `AssertUnwindSafe`: `LocalNode` was `UnwindSafe` in 0.1.6. Every
    /// shared state behind a transport is a `Mutex` (poisoned, never left
    /// torn, by a panic) or an atomic.
    transport: Option<std::panic::AssertUnwindSafe<Arc<dyn Transport>>>,
    /// Messages drained from the transport and not yet handed out.
    pending: Mutex<VecDeque<ReceivedMessage>>,
    rejected: Mutex<VecDeque<RejectedMessage>>,
    /// The nodes replication messages are accepted from.
    members: std::collections::BTreeSet<NodeId>,
    /// Accept claimed (unauthenticated) sender names.
    trust_claims: bool,
}

impl LocalNode {
    /// Creates a node without a network.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{LocalNode, NodeId, DistributedNode};
    ///
    /// let node = LocalNode::new(NodeId::new("node-1"));
    /// assert!(node.is_available());
    /// assert!(!node.is_connected());
    /// ```
    pub fn new(id: NodeId) -> Self {
        Self {
            id,
            available: true,
            transport: None,
            pending: Mutex::new(VecDeque::new()),
            rejected: Mutex::new(VecDeque::new()),
            members: std::collections::BTreeSet::new(),
            trust_claims: false,
        }
    }

    /// Creates a node that sends and receives through `transport`; the node
    /// id is the transport's local peer name. Replication messages are
    /// accepted only from `members`, identified by the sender name the
    /// transport authenticated; everything else is dropped and reported by
    /// [`LocalNode::take_rejections`]. With no members nothing is accepted.
    /// Over a transport that does not authenticate peers nothing is
    /// accepted either, unless the node was told to trust claimed names
    /// ([`LocalNode::insecure_trust_claimed_sender_names`]).
    ///
    /// # Example
    ///
    /// ```
    /// use std::sync::Arc;
    /// use legalis_core::distributed::{DistributedNode, LocalNode, NodeId, VersionedStatute};
    /// use legalis_core::transport::{hub::{HubLimits, InProcessHub}, PeerId};
    /// use legalis_core::{Effect, EffectType, Statute};
    ///
    /// let hub = InProcessHub::new(HubLimits::default());
    /// let a = LocalNode::connected(Arc::new(hub.join(PeerId::new("a")?)?), [NodeId::new("b")]);
    /// let b = LocalNode::connected(Arc::new(hub.join(PeerId::new("b")?)?), [NodeId::new("a")]);
    /// let statute = Statute::new("law-1", "Tax Law", Effect::new(EffectType::Grant, "credit"));
    /// let version = VersionedStatute::new_at(statute, NodeId::new("a"), 1_700_000_000);
    /// a.send_statute(&NodeId::new("b"), &version).expect("delivered");
    /// assert_eq!(b.receive_statutes(), vec![version]);
    /// # Ok::<(), legalis_core::transport::TransportError>(())
    /// ```
    pub fn connected(
        transport: Arc<dyn Transport>,
        members: impl IntoIterator<Item = NodeId>,
    ) -> Self {
        let mut node = Self::new(NodeId::new(transport.local_peer().as_str()));
        node.transport = Some(std::panic::AssertUnwindSafe(transport));
        node.members = members.into_iter().collect();
        node
    }

    /// Accepts replication messages whose sender name is only claimed (a
    /// transport without peer authentication), still only from members.
    /// Insecure: anyone who can reach this node's transport can then offer
    /// statute versions in a member's name. Only for a closed network whose
    /// every host is trusted.
    #[must_use]
    pub fn insecure_trust_claimed_sender_names(mut self) -> Self {
        self.trust_claims = true;
        self
    }

    /// The members replication messages are accepted from.
    #[must_use]
    pub fn members(&self) -> Vec<NodeId> {
        self.members.iter().cloned().collect()
    }

    /// Sets the node's availability status.
    pub fn set_available(&mut self, available: bool) {
        self.available = available;
    }

    /// Whether a transport is attached.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.transport.is_some()
    }

    /// Sends a message to `target`, with a typed error.
    ///
    /// # Errors
    ///
    /// [`DistributedError::Unavailable`], [`DistributedError::NotConnected`],
    /// [`DistributedError::Encoding`] for a statute without a JSON-LD form,
    /// and [`DistributedError::Transport`] (whose
    /// [`TransportError::OutcomeUnknown`] means the message may or may not
    /// have arrived).
    pub fn send_checked(
        &self,
        target: &NodeId,
        message: &NodeMessage,
    ) -> Result<(), DistributedError> {
        if !self.available {
            return Err(DistributedError::Unavailable(self.id.to_string()));
        }
        let transport = self
            .transport
            .as_ref()
            .ok_or_else(|| DistributedError::NotConnected(self.id.to_string()))?;
        let payload = message.to_wire().encode()?;
        transport.send(&peer_of(target)?, &payload)?;
        Ok(())
    }

    /// The messages dropped since the last call (unauthenticated senders,
    /// senders that are not members, undecodable or not replication
    /// messages), at most [`MAX_REMEMBERED_REJECTIONS`].
    pub fn take_rejections(&self) -> Vec<RejectedMessage> {
        lock(&self.rejected).drain(..).collect()
    }

    /// Moves everything waiting in the transport into `pending`.
    fn drain_transport(&self) {
        let Some(transport) = self.transport.as_ref() else {
            return;
        };
        if !self.available {
            return;
        }
        while let Ok(Some(envelope)) = transport.try_recv() {
            let from = envelope.claimed_sender().as_str().to_string();
            let sender = match remote_shard::trusted_sender(&envelope, self.trust_claims) {
                Ok(sender) => NodeId::new(sender.as_str()),
                Err(reason) => {
                    self.reject(from, reason);
                    continue;
                }
            };
            if !self.members.contains(&sender) {
                self.reject(
                    from,
                    "not a member of this node's replication membership".to_string(),
                );
                continue;
            }
            let message = match wire::WireMessage::decode(envelope.payload()) {
                Ok(wire::WireMessage::Statute(v)) => NodeMessage::Statute(v),
                Ok(wire::WireMessage::Digest(d)) => NodeMessage::Digest(d),
                Ok(wire::WireMessage::DigestReply(d)) => NodeMessage::DigestReply(d),
                Ok(_) => {
                    self.reject(
                        from,
                        "a shard message sent to a replication node".to_string(),
                    );
                    continue;
                }
                Err(e) => {
                    self.reject(from, e.to_string());
                    continue;
                }
            };
            lock(&self.pending).push_back(ReceivedMessage {
                from: Some(sender),
                message,
            });
        }
    }

    fn reject(&self, from: String, reason: String) {
        let mut rejected = lock(&self.rejected);
        if rejected.len() >= MAX_REMEMBERED_REJECTIONS {
            rejected.pop_front();
        }
        rejected.push_back(RejectedMessage { from, reason });
    }
}

/// Error text of a failed send, saying explicitly when delivery is unknown.
fn send_error_text(e: &DistributedError) -> String {
    match e {
        DistributedError::Transport(TransportError::OutcomeUnknown { .. }) => {
            format!("outcome unknown (the message may have been delivered): {e}")
        }
        other => other.to_string(),
    }
}

impl DistributedNode for LocalNode {
    fn node_id(&self) -> &NodeId {
        &self.id
    }

    fn is_available(&self) -> bool {
        self.available
    }

    /// Sends the statute through the attached transport; `Ok` once the
    /// recipient's transport accepted it. Without a transport this is an
    /// error ([`DistributedError::NotConnected`] as text).
    fn send_statute(&self, target: &NodeId, statute: &VersionedStatute) -> Result<(), String> {
        self.send_checked(target, &NodeMessage::Statute(Box::new(statute.clone())))
            .map_err(|e| send_error_text(&e))
    }

    /// The statutes received through the transport (other received
    /// messages stay queued for [`DistributedNode::receive_messages`];
    /// undecodable ones are reported by [`LocalNode::take_rejections`]).
    fn receive_statutes(&self) -> Vec<VersionedStatute> {
        self.drain_transport();
        let mut pending = lock(&self.pending);
        let mut statutes = Vec::new();
        pending.retain(|m| match &m.message {
            NodeMessage::Statute(v) => {
                statutes.push((**v).clone());
                false
            }
            _ => true,
        });
        statutes
    }

    fn send_message(&self, target: &NodeId, message: &NodeMessage) -> Result<(), String> {
        self.send_checked(target, message)
            .map_err(|e| send_error_text(&e))
    }

    fn receive_messages(&self) -> Vec<ReceivedMessage> {
        self.drain_transport();
        lock(&self.pending).drain(..).collect()
    }
}

/// Distributed statute registry with eventual consistency.
///
/// Remote versions are merged with a [`ConflictResolver`] (last write wins
/// by default, as in 0.1.6); under [`ConflictStrategy::Manual`] concurrent
/// versions are queued as [`PendingConflict`]s for the application
/// ([`DistributedRegistry::resolve_pending`]). Replication runs over the
/// node's transport: [`DistributedRegistry::gossip_round`] sends digests,
/// [`DistributedRegistry::sync_report`] processes what arrived.
pub struct DistributedRegistry {
    node: Arc<dyn DistributedNode>,
    statutes: HashMap<String, VersionedStatute>,
    resolver: ConflictResolver,
    conflicts: BTreeMap<String, PendingConflict>,
    clock: Arc<dyn Clock>,
}

impl DistributedRegistry {
    /// Creates a new distributed registry.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{DistributedRegistry, LocalNode, NodeId};
    ///
    /// let node = LocalNode::new(NodeId::new("node-1"));
    /// let registry = DistributedRegistry::new(node);
    /// assert_eq!(registry.len(), 0);
    /// ```
    pub fn new<N: DistributedNode + 'static>(node: N) -> Self {
        Self {
            node: Arc::new(node),
            statutes: HashMap::new(),
            resolver: ConflictResolver::new(ConflictStrategy::LastWriteWins),
            conflicts: BTreeMap::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for the timestamps of local versions (instead of the
    /// system clock).
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Uses `strategy` to merge remote versions (default
    /// [`ConflictStrategy::LastWriteWins`]).
    #[must_use]
    pub fn with_conflict_strategy(mut self, strategy: ConflictStrategy) -> Self {
        self.resolver = ConflictResolver::new(strategy);
        self
    }

    /// The node this registry runs on.
    #[must_use]
    pub fn node(&self) -> &Arc<dyn DistributedNode> {
        &self.node
    }

    /// The versioned statute held for `id`.
    #[must_use]
    pub fn get_versioned(&self, id: &str) -> Option<&VersionedStatute> {
        self.statutes.get(id)
    }

    /// Adds a statute to the local registry.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{DistributedRegistry, LocalNode, NodeId};
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let node = LocalNode::new(NodeId::new("node-1"));
    /// let mut registry = DistributedRegistry::new(node);
    ///
    /// let statute = Statute::new("law-1", "Tax Law", Effect::new(EffectType::Grant, "Tax credit"));
    /// registry.add_local(statute);
    /// assert_eq!(registry.len(), 1);
    /// ```
    pub fn add_local(&mut self, statute: Statute) {
        let id = statute.id.clone();
        let versioned =
            VersionedStatute::with_clock(statute, self.node.node_id().clone(), &*self.clock);
        self.statutes.insert(id, versioned);
    }

    /// Updates a statute, handling version conflicts.
    pub fn update(&mut self, statute: Statute) -> Result<(), String> {
        let id = statute.id.clone();
        if let Some(existing) = self.statutes.get_mut(&id) {
            existing.update_with_clock(statute, self.node.node_id().clone(), &*self.clock);
            Ok(())
        } else {
            Err(format!("Statute {} not found", id))
        }
    }

    /// Merges a versioned statute from another node with the registry's
    /// [`ConflictResolver`] (see [`DistributedRegistry::merge_checked`],
    /// which also reports the outcome). A conflict that needs a manual
    /// choice or a rejected statute leaves no trace here.
    #[deprecated(
        since = "0.1.7",
        note = "drops the merge outcome; use DistributedRegistry::merge_checked"
    )]
    pub fn merge(&mut self, remote: VersionedStatute) {
        let _ = self.merge_checked(remote);
    }

    /// Gets a statute by ID.
    pub fn get(&self, id: &str) -> Option<&Statute> {
        self.statutes.get(id).map(|v| &v.statute)
    }

    /// Returns the number of statutes in the registry.
    pub fn len(&self) -> usize {
        self.statutes.len()
    }

    /// Returns `true` if the registry is empty.
    pub fn is_empty(&self) -> bool {
        self.statutes.is_empty()
    }

    /// Processes everything the node received: merges statutes and answers
    /// gossip digests (see [`DistributedRegistry::sync_report`], which also
    /// reports what happened). A transport failure or a rejected message
    /// leaves no trace here.
    #[deprecated(
        since = "0.1.7",
        note = "drops transport errors and rejections; use DistributedRegistry::sync_report"
    )]
    pub fn sync(&mut self) {
        let _ = self.sync_report(&GossipProtocol::default());
    }

    /// Returns an iterator over all statutes.
    pub fn iter(&self) -> impl Iterator<Item = &Statute> {
        self.statutes.values().map(|v| &v.statute)
    }
}

/// Conflict resolution strategy for handling concurrent updates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictStrategy {
    /// Last Write Wins (LWW) - use timestamps
    LastWriteWins,
    /// Most Recent Version - use vector clocks
    MostRecentVersion,
    /// Manual - requires explicit resolution
    Manual,
}

/// Partition-tolerant conflict resolver.
pub struct ConflictResolver {
    strategy: ConflictStrategy,
}

impl ConflictResolver {
    /// Creates a new conflict resolver with the specified strategy.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{ConflictResolver, ConflictStrategy};
    ///
    /// let resolver = ConflictResolver::new(ConflictStrategy::LastWriteWins);
    /// ```
    pub fn new(strategy: ConflictStrategy) -> Self {
        Self { strategy }
    }

    /// The strategy.
    #[must_use]
    pub fn strategy(&self) -> ConflictStrategy {
        self.strategy
    }

    /// Resolves a conflict between two versioned statutes.
    ///
    /// Under [`ConflictStrategy::Manual`] this cannot report a conflict and
    /// returns `local` for concurrent versions; [`ConflictResolver::try_resolve`]
    /// reports it.
    #[deprecated(
        since = "0.1.7",
        note = "use ConflictResolver::try_resolve, which reports conflicts under ConflictStrategy::Manual"
    )]
    pub fn resolve<'a>(
        &self,
        local: &'a VersionedStatute,
        remote: &'a VersionedStatute,
    ) -> &'a VersionedStatute {
        match self.try_resolve(local, remote) {
            Resolution::Local(v) | Resolution::Remote(v) => v,
            Resolution::Conflict { local, .. } => local,
        }
    }
}

/// Gossip protocol for eventual consistency.
pub struct GossipProtocol {
    sync_interval_ms: u64,
    max_batch_size: usize,
}

impl GossipProtocol {
    /// Creates a new gossip protocol with default settings.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::GossipProtocol;
    ///
    /// let gossip = GossipProtocol::new();
    /// ```
    pub fn new() -> Self {
        Self {
            sync_interval_ms: 1000,
            max_batch_size: 100,
        }
    }

    /// Creates a gossip protocol with custom settings.
    pub fn with_config(sync_interval_ms: u64, max_batch_size: usize) -> Self {
        Self {
            sync_interval_ms,
            max_batch_size,
        }
    }

    /// Gets the sync interval in milliseconds.
    pub fn sync_interval(&self) -> u64 {
        self.sync_interval_ms
    }

    /// Gets the maximum batch size for syncing.
    pub fn max_batch_size(&self) -> usize {
        self.max_batch_size
    }

    /// Selects up to `count` distinct peers other than `current`, uniformly
    /// at random, seeded from the operating system's random source (see
    /// [`GossipProtocol::select_peers_with`] for a reproducible choice).
    ///
    /// If the operating system's random source fails, no peer is selected
    /// (an empty list: no gossip this round) rather than a predictable one.
    pub fn select_peers(
        &self,
        all_nodes: &[NodeId],
        current: &NodeId,
        count: usize,
    ) -> Vec<NodeId> {
        match crate::sim_rng::SimRng::from_system_entropy() {
            Ok(mut rng) => self.select_peers_with(all_nodes, current, count, &mut rng),
            Err(_) => Vec::new(),
        }
    }
}

impl Default for GossipProtocol {
    fn default() -> Self {
        Self::new()
    }
}

/// Shard identifier for distributed storage.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ShardId(u32);

impl ShardId {
    /// Creates a new shard ID.
    pub fn new(id: u32) -> Self {
        Self(id)
    }

    /// Returns the shard ID as a u32.
    pub fn as_u32(&self) -> u32 {
        self.0
    }
}

/// Shard assignment strategy.
pub struct ShardRouter {
    num_shards: u32,
}

impl ShardRouter {
    /// Creates a new shard router with the specified number of shards.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::ShardRouter;
    ///
    /// let router = ShardRouter::new(4);
    /// ```
    pub fn new(num_shards: u32) -> Self {
        Self { num_shards }
    }

    /// A router over `num_shards` shards.
    ///
    /// # Errors
    ///
    /// [`DistributedError::NoShards`] for zero shards.
    pub fn try_new(num_shards: u32) -> Result<Self, DistributedError> {
        if num_shards == 0 {
            Err(DistributedError::NoShards)
        } else {
            Ok(Self { num_shards })
        }
    }

    /// The shard of a statute.
    ///
    /// # Errors
    ///
    /// [`DistributedError::NoShards`] for a router with zero shards.
    pub fn try_assign_shard(&self, statute_id: &str) -> Result<ShardId, DistributedError> {
        self.hash_string(statute_id)
            .checked_rem(self.num_shards)
            .map(ShardId::new)
            .ok_or(DistributedError::NoShards)
    }

    /// Assigns a statute to a shard based on its ID.
    ///
    /// A router created with zero shards (by [`ShardRouter::new`]) assigns
    /// every id to shard 0, which no engine accepts statutes for; use
    /// [`ShardRouter::try_assign_shard`] to get an error instead.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::ShardRouter;
    ///
    /// let router = ShardRouter::new(4);
    /// let shard = router.assign_shard("statute-123");
    /// assert!(shard.as_u32() < 4);
    /// ```
    pub fn assign_shard(&self, statute_id: &str) -> ShardId {
        self.try_assign_shard(statute_id)
            .unwrap_or_else(|_| ShardId::new(0))
    }

    /// Simple string hashing function.
    fn hash_string(&self, s: &str) -> u32 {
        let mut hash = 0u32;
        for byte in s.bytes() {
            hash = hash.wrapping_mul(31).wrapping_add(byte as u32);
        }
        hash
    }

    /// Returns the number of shards.
    pub fn num_shards(&self) -> u32 {
        self.num_shards
    }
}

/// Distributed entailment engine for legal reasoning across shards.
///
/// Statutes added with [`DistributedEntailmentEngine::add_statute`] are
/// placed by the [`ShardRouter`] on the [`EntailmentShard`] registered for
/// their shard ([`DistributedEntailmentEngine::add_entailment_shard`]);
/// [`DistributedEntailmentEngine::entail`] evaluates all shards in parallel
/// and merges their results in insertion order, so that a complete result
/// equals what [`crate::EntailmentEngine::entail`] gives for the same
/// statutes on one node. The nodes registered with
/// [`DistributedEntailmentEngine::add_shard`] are membership records; they
/// do not evaluate.
pub struct DistributedEntailmentEngine {
    shards: HashMap<ShardId, Arc<dyn DistributedNode>>,
    router: ShardRouter,
    evaluators: BTreeMap<ShardId, Arc<dyn EntailmentShard>>,
    /// Sequence numbers of the statutes placed on each shard, ascending.
    placements: BTreeMap<ShardId, Vec<u64>>,
    next_sequence: u64,
    coordinator: CrossShardCoordinator,
}

impl DistributedEntailmentEngine {
    /// Creates a new distributed entailment engine.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::{DistributedEntailmentEngine, ShardRouter};
    ///
    /// let router = ShardRouter::new(4);
    /// let engine = DistributedEntailmentEngine::new(router);
    /// ```
    pub fn new(router: ShardRouter) -> Self {
        Self {
            shards: HashMap::new(),
            router,
            evaluators: BTreeMap::new(),
            placements: BTreeMap::new(),
            next_sequence: 0,
            coordinator: CrossShardCoordinator::new(),
        }
    }

    /// Adds a node to handle a specific shard.
    pub fn add_shard<N: DistributedNode + 'static>(&mut self, shard_id: ShardId, node: N) {
        self.shards.insert(shard_id, Arc::new(node));
    }

    /// Gets the shard responsible for a statute.
    pub fn get_shard(&self, statute_id: &str) -> Option<&Arc<dyn DistributedNode>> {
        let shard_id = self.router.assign_shard(statute_id);
        self.shards.get(&shard_id)
    }

    /// Returns the number of shards.
    pub fn shard_count(&self) -> usize {
        self.shards.len()
    }

    /// The node ids of the shards registered with
    /// [`DistributedEntailmentEngine::add_shard`] that report themselves
    /// available. Nothing is evaluated; see
    /// [`DistributedEntailmentEngine::entail`].
    pub fn query_all_shards(&self) -> Vec<NodeId> {
        self.shards
            .values()
            .filter(|node| node.is_available())
            .map(|node| node.node_id().clone())
            .collect()
    }
}

/// Cross-shard query coordinator: runs one query per shard in parallel
/// under a single deadline ([`CrossShardCoordinator::scatter_gather`]).
#[derive(Debug, Clone)]
pub struct CrossShardCoordinator {
    timeout_ms: u64,
}

impl CrossShardCoordinator {
    /// Creates a new cross-shard coordinator.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::distributed::CrossShardCoordinator;
    ///
    /// let coordinator = CrossShardCoordinator::new();
    /// assert_eq!(coordinator.timeout(), 5000);
    /// ```
    pub fn new() -> Self {
        Self { timeout_ms: 5000 }
    }

    /// Creates a coordinator with custom timeout.
    pub fn with_timeout(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }

    /// Gets the timeout in milliseconds (the deadline of one
    /// [`CrossShardCoordinator::scatter_gather`], counted from its start).
    pub fn timeout(&self) -> u64 {
        self.timeout_ms
    }

    /// The distinct shard ids of `shard_ids`, in first-seen order: the
    /// shards a query would contact. Nothing is queried; use
    /// [`CrossShardCoordinator::scatter_gather`].
    #[deprecated(
        since = "0.1.7",
        note = "it queries nothing; use CrossShardCoordinator::scatter_gather"
    )]
    pub fn coordinate_query(&self, shard_ids: &[ShardId]) -> Vec<ShardId> {
        let mut seen = std::collections::HashSet::new();
        shard_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .cloned()
            .collect()
    }

    /// Aggregates results from multiple shards.
    pub fn aggregate_results<T>(&self, results: Vec<Vec<T>>) -> Vec<T> {
        results.into_iter().flatten().collect()
    }
}

impl Default for CrossShardCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod attack_tests;
