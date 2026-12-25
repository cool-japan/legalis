//! Raft consensus on audit records: a log of records replicated among a
//! fixed set of nodes with leader election.
//!
//! Implemented from Ongaro and Ousterhout, "In Search of an Understandable
//! Consensus Algorithm", USENIX ATC 2014 (Figure 2 and section 5):
//!
//! * [`RaftNode`]: the state machine of one node, driven by
//!   [`RaftNode::tick`] (time) and [`RaftNode::step`] (messages). The
//!   leader accepts records ([`RaftNode::propose`]); a record is committed
//!   once a majority of members store it, and every node hands committed
//!   records out in log order ([`RaftNode::take_committed`]) for the caller
//!   to append to its audit trail.
//! * [`RaftPersistence`]: term, vote and log written durably before any
//!   message that depends on them is sent ([`FilePersistence`];
//!   [`MemoryPersistence`] is not durable).
//! * [`RaftServer`]: a node on a `legalis_core::transport::Transport`. Only
//!   members whose name the transport authenticated are heard (the
//!   in-process hub, or TCP in signed or TLS client-certificate mode); a
//!   transport without peer authentication is refused unless the operator
//!   opts in by name.
//!
//! Raft tolerates members that crash or lose messages, not members that
//! lie: an authenticated member is trusted to follow the protocol (Byzantine
//! fault tolerance would be PBFT, which is not implemented).
//!
//! Not provided: membership changes, snapshots / log compaction, and
//! linearizable reads. Election timeouts are drawn from a
//! [`legalis_core::sim_rng::SimRng`] (seed it in tests).

mod message;
mod node;
mod persistence;
mod server;

pub use message::{MAX_TERM, RAFT_WIRE_VERSION, RaftMessage, decode_message, encode_message};
pub use node::{CommittedEntry, RaftConfig, RaftNode, Role};
pub use persistence::{FilePersistence, HardState, MemoryPersistence, RaftPersistence};
pub use server::RaftServer;

use crate::AuditRecord;
use serde::{Deserialize, Serialize};

/// One entry of the replicated log.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    /// The term in which a leader appended the entry.
    pub term: u64,
    /// The record; `None` for the no-op entry a new leader appends.
    pub record: Option<AuditRecord>,
}

#[cfg(test)]
mod tests;
