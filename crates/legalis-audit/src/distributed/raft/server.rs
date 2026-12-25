//! A [`RaftNode`] connected to a [`Transport`].

use super::message::{decode_message, encode_message};
use super::node::{CommittedEntry, RaftNode};
use super::persistence::RaftPersistence;
use crate::AuditRecord;
use crate::distributed::{DistributedError, NodeId};
use legalis_core::transport::{Envelope, PeerId, Transport, TransportError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Most refusals kept for inspection ([`RaftServer::refusals`]).
const MAX_REFUSALS: usize = 256;

/// Runs a [`RaftNode`] over a [`Transport`]: incoming messages are
/// accepted only from members whose name the transport authenticated
/// ([`Envelope::authenticated_sender`]); everything else is refused without
/// an answer and recorded ([`RaftServer::refusals`]).
///
/// Sending: Raft tolerates lost, repeated and reordered messages, so a send
/// that fails or whose outcome is unknown is logged and not retried; the
/// next heartbeat or reply repeats what is needed.
pub struct RaftServer<P: RaftPersistence> {
    node: RaftNode<P>,
    transport: Arc<dyn Transport>,
    trust_claimed_names: bool,
    refusals: Vec<String>,
    refused: u64,
}

impl<P: RaftPersistence> std::fmt::Debug for RaftServer<P> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RaftServer")
            .field("node", &self.node)
            .field("local_peer", self.transport.local_peer())
            .field("trust_claimed_names", &self.trust_claimed_names)
            .field("refused", &self.refused)
            .finish_non_exhaustive()
    }
}

fn peer_of(node: &NodeId) -> Result<PeerId, DistributedError> {
    PeerId::new(node.0.clone())
        .map_err(|e| DistributedError::InvalidState(format!("node id {:?}: {e}", node.0)))
}

impl<P: RaftPersistence> RaftServer<P> {
    /// Connects `node` to `transport`, whose local name must be the node's
    /// id.
    ///
    /// # Errors
    ///
    /// [`DistributedError::InvalidState`] when the transport does not
    /// authenticate its peers (use
    /// [`RaftServer::insecure_trust_claimed_sender_names`] to accept that
    /// risk explicitly), its name is not the node id, or a member id is
    /// not a valid peer name.
    pub fn new(node: RaftNode<P>, transport: Arc<dyn Transport>) -> Result<Self, DistributedError> {
        if !transport.authenticates_peers() {
            return Err(DistributedError::InvalidState(
                "the transport does not authenticate peers: anyone could act as a Raft member \
                 (use RaftServer::insecure_trust_claimed_sender_names to accept that)"
                    .into(),
            ));
        }
        Self::build(node, transport, false)
    }

    /// Like [`RaftServer::new`], on a transport that does not authenticate
    /// its peers: sender names are trusted as claimed, so anyone who can
    /// reach the transport can vote, lead and overwrite uncommitted entries
    /// under a member's name. For closed networks only.
    ///
    /// # Errors
    ///
    /// As [`RaftServer::new`], except for the authentication check.
    pub fn insecure_trust_claimed_sender_names(
        node: RaftNode<P>,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, DistributedError> {
        Self::build(node, transport, true)
    }

    fn build(
        node: RaftNode<P>,
        transport: Arc<dyn Transport>,
        trust_claimed_names: bool,
    ) -> Result<Self, DistributedError> {
        if transport.local_peer().as_str() != node.id().0 {
            return Err(DistributedError::InvalidState(format!(
                "the transport is {} but the node is {}",
                transport.local_peer(),
                node.id().0
            )));
        }
        for member in node.peers() {
            peer_of(member)?;
        }
        Ok(Self {
            node,
            transport,
            trust_claimed_names,
            refusals: Vec::new(),
            refused: 0,
        })
    }

    /// The node.
    #[must_use]
    pub fn node(&self) -> &RaftNode<P> {
        &self.node
    }

    /// Messages refused so far (non-members, unauthenticated senders,
    /// malformed messages, messages no correct member sends).
    #[must_use]
    pub fn refused_count(&self) -> u64 {
        self.refused
    }

    /// The most recent refusals (at most 256), oldest first.
    #[must_use]
    pub fn refusals(&self) -> &[String] {
        &self.refusals
    }

    fn refuse(&mut self, reason: String) {
        tracing::warn!(node = %self.node.id().0, %reason, "refused a Raft message");
        self.refused += 1;
        if self.refusals.len() == MAX_REFUSALS {
            self.refusals.remove(0);
        }
        self.refusals.push(reason);
    }

    fn handle(&mut self, envelope: Envelope) -> Result<(), DistributedError> {
        let sender = match envelope.authenticated_sender() {
            Some(sender) => sender.clone(),
            None if self.trust_claimed_names => envelope.claimed_sender().clone(),
            None => {
                self.refuse(format!(
                    "unauthenticated message claiming to be from {}",
                    envelope.claimed_sender()
                ));
                return Ok(());
            }
        };
        let from = NodeId::new(sender.as_str());
        if !self.node.peers().contains(&from) {
            self.refuse(format!("message from non-member {sender}"));
            return Ok(());
        }
        let limit = self.node.config().max_message_bytes;
        match decode_message(envelope.payload(), limit) {
            Ok(message) => match self.node.step(&from, message) {
                // The member's fault, not this node's.
                Err(DistributedError::InvalidState(why)) => {
                    self.refuse(why);
                    Ok(())
                }
                outcome => outcome,
            },
            Err(e) => {
                self.refuse(format!("from {sender}: {e}"));
                Ok(())
            }
        }
    }

    fn flush(&mut self) {
        for (to, message) in self.node.take_outbox() {
            let result = encode_message(&message)
                .and_then(|bytes| Ok((peer_of(&to)?, bytes)))
                .and_then(|(peer, bytes)| {
                    self.transport
                        .send(&peer, &bytes)
                        .map_err(|e| DistributedError::NetworkError(e.to_string()))
                });
            if let Err(e) = result {
                tracing::debug!(node = %self.node.id().0, to = %to.0, error = %e, "Raft message not delivered");
            }
        }
    }

    /// Handles every message waiting in the transport; returns how many
    /// were received.
    ///
    /// # Errors
    ///
    /// [`DistributedError::NetworkError`] when the transport is closed;
    /// the node's persistence errors.
    pub fn process_incoming(&mut self) -> Result<usize, DistributedError> {
        let mut received = 0;
        loop {
            match self.transport.try_recv() {
                Ok(Some(envelope)) => {
                    received += 1;
                    let outcome = self.handle(envelope);
                    self.flush();
                    outcome?;
                }
                Ok(None) => break,
                Err(e) => return Err(DistributedError::NetworkError(e.to_string())),
            }
        }
        self.flush();
        Ok(received)
    }

    /// Advances the node by one tick and sends what it produced.
    ///
    /// # Errors
    ///
    /// The node's persistence errors.
    pub fn tick(&mut self) -> Result<(), DistributedError> {
        let outcome = self.node.tick();
        self.flush();
        outcome
    }

    /// Proposes `record` (leader only); see [`RaftNode::propose`].
    ///
    /// # Errors
    ///
    /// As [`RaftNode::propose`].
    pub fn propose(&mut self, record: AuditRecord) -> Result<u64, DistributedError> {
        let outcome = self.node.propose(record);
        self.flush();
        outcome
    }

    /// Records committed since the last call.
    pub fn take_committed(&mut self) -> Vec<CommittedEntry> {
        self.node.take_committed()
    }

    /// Runs the node for `duration`: handles messages as they arrive and
    /// ticks every `tick_interval` (measured with the monotonic clock).
    ///
    /// # Errors
    ///
    /// As [`RaftServer::process_incoming`] and [`RaftServer::tick`].
    pub fn run_for(
        &mut self,
        duration: Duration,
        tick_interval: Duration,
    ) -> Result<(), DistributedError> {
        let start = Instant::now();
        let mut next_tick = start + tick_interval;
        loop {
            let now = Instant::now();
            if now.duration_since(start) >= duration {
                return Ok(());
            }
            if now >= next_tick {
                self.tick()?;
                next_tick += tick_interval;
                continue;
            }
            let end = start + duration;
            let wait = next_tick.min(end).saturating_duration_since(now);
            match self.transport.recv_timeout(wait) {
                Ok(envelope) => {
                    let outcome = self.handle(envelope);
                    self.flush();
                    outcome?;
                }
                Err(TransportError::Timeout) => {}
                Err(e) => return Err(DistributedError::NetworkError(e.to_string())),
            }
        }
    }
}
