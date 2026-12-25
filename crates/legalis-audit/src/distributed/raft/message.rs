//! Raft RPC messages and their wire format.
//!
//! The wire format (version [`RAFT_WIRE_VERSION`]) is JSON
//! `{"v": 1, "message": {"type": "...", ...}}`. The sender is not part of
//! the message: it is the transport's authenticated sender
//! ([`super::RaftServer`]).

use super::LogEntry;
use crate::distributed::DistributedError;
use serde::{Deserialize, Serialize};

/// Version of the Raft wire format.
pub const RAFT_WIRE_VERSION: u32 = 1;

/// The largest term and log index a node takes from a message or reaches by
/// itself. No cluster gets near it; the room above it keeps arithmetic on
/// numbers from other members from overflowing.
pub const MAX_TERM: u64 = u64::MAX / 2;

/// One Raft RPC or its reply (Ongaro and Ousterhout 2014, Figure 2).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[non_exhaustive]
pub enum RaftMessage {
    /// A candidate asks for a vote.
    RequestVote {
        /// The candidate's term.
        term: u64,
        /// Index of the candidate's last log entry.
        last_log_index: u64,
        /// Term of the candidate's last log entry.
        last_log_term: u64,
    },
    /// The answer to [`RaftMessage::RequestVote`].
    RequestVoteReply {
        /// The voter's current term.
        term: u64,
        /// Whether the vote was granted.
        granted: bool,
    },
    /// The leader replicates entries (none for a heartbeat).
    AppendEntries {
        /// The leader's term.
        term: u64,
        /// Index of the entry before the new ones.
        prev_log_index: u64,
        /// Term of that entry.
        prev_log_term: u64,
        /// The entries to store.
        entries: Vec<LogEntry>,
        /// The leader's commit index.
        leader_commit: u64,
    },
    /// The answer to [`RaftMessage::AppendEntries`].
    AppendEntriesReply {
        /// The follower's current term.
        term: u64,
        /// Whether the entries were stored.
        success: bool,
        /// On success: the index of the last entry known to match the
        /// leader's log. On failure: the follower's last log index (a hint
        /// for the leader's next attempt).
        match_index: u64,
    },
}

impl RaftMessage {
    /// The term the message carries.
    #[must_use]
    pub fn term(&self) -> u64 {
        match self {
            RaftMessage::RequestVote { term, .. }
            | RaftMessage::RequestVoteReply { term, .. }
            | RaftMessage::AppendEntries { term, .. }
            | RaftMessage::AppendEntriesReply { term, .. } => *term,
        }
    }

    /// Checks what every honest message satisfies: terms and indexes up to
    /// [`MAX_TERM`], and entries of terms that do not decrease and are not
    /// after the message's.
    pub(super) fn check(&self) -> Result<(), String> {
        let small = |what: &str, value: u64| {
            if value > MAX_TERM {
                return Err(format!("{what} {value} exceeds {MAX_TERM}"));
            }
            Ok(())
        };
        small("term", self.term())?;
        match self {
            RaftMessage::RequestVote {
                last_log_index,
                last_log_term,
                ..
            } => {
                small("log index", *last_log_index)?;
                small("log term", *last_log_term)
            }
            RaftMessage::RequestVoteReply { .. } => Ok(()),
            RaftMessage::AppendEntries {
                term,
                prev_log_index,
                prev_log_term,
                entries,
                leader_commit,
            } => {
                small("log index", *prev_log_index)?;
                small("commit index", *leader_commit)?;
                small("log term", *prev_log_term)?;
                let mut before = 0;
                for entry_term in entries.iter().map(|e| e.term).chain([*term]) {
                    if entry_term < before {
                        return Err(format!("term {before} is followed by term {entry_term}"));
                    }
                    before = entry_term;
                }
                Ok(())
            }
            RaftMessage::AppendEntriesReply { match_index, .. } => small("log index", *match_index),
        }
    }
}

#[derive(Serialize)]
struct WireOut<'a> {
    v: u32,
    message: &'a RaftMessage,
}

#[derive(Deserialize)]
struct WireIn {
    v: u32,
    message: RaftMessage,
}

/// Encodes `message`.
///
/// # Errors
///
/// [`DistributedError::SyncFailed`] when the message cannot be encoded.
pub fn encode_message(message: &RaftMessage) -> Result<Vec<u8>, DistributedError> {
    serde_json::to_vec(&WireOut {
        v: RAFT_WIRE_VERSION,
        message,
    })
    .map_err(|e| DistributedError::SyncFailed(format!("cannot encode a Raft message: {e}")))
}

/// Decodes a message of at most `max_bytes`.
///
/// # Errors
///
/// [`DistributedError::SyncFailed`] for a message that is too long, not
/// JSON of the expected shape, of another wire version, or with a term or
/// index beyond [`MAX_TERM`] or entries out of order.
pub fn decode_message(bytes: &[u8], max_bytes: usize) -> Result<RaftMessage, DistributedError> {
    if bytes.len() > max_bytes {
        return Err(DistributedError::SyncFailed(format!(
            "Raft message of {} bytes exceeds the limit of {max_bytes}",
            bytes.len()
        )));
    }
    let wire: WireIn = serde_json::from_slice(bytes)
        .map_err(|e| DistributedError::SyncFailed(format!("malformed Raft message: {e}")))?;
    if wire.v != RAFT_WIRE_VERSION {
        return Err(DistributedError::SyncFailed(format!(
            "Raft wire version {} is not supported (expected {RAFT_WIRE_VERSION})",
            wire.v
        )));
    }
    wire.message
        .check()
        .map_err(|e| DistributedError::SyncFailed(format!("invalid Raft message: {e}")))?;
    Ok(wire.message)
}
