//! The replication wire format, version 1.
//!
//! One JSON object per transport message:
//! `{"protocol": "legalis-audit-replication", "version": 1, "message": {..}}`
//! where `message` is tagged by `"type"`:
//!
//! | type | fields | meaning |
//! |---|---|---|
//! | `heartbeat` | `record_count`, `head` | the sender's own trail |
//! | `pull` | `after`, `limit` | send me records of YOUR trail after the record whose hash is `after` (`null`: from the start), at most `limit` |
//! | `records` | `after`, `records`, `has_more`, `head` | the answer to a pull |
//! | `error` | `reason` | a pull that cannot be answered (an unknown position) |
//!
//! Decoding refuses another protocol or version, unknown fields, a
//! message larger than the transport's limit, more than
//! [`MAX_PULL_RECORDS`] records, and over-long texts. It never panics
//! (property-tested over mutated valid messages).

use super::super::DistributedError;
use crate::AuditRecord;
use serde::{Deserialize, Serialize};

/// The protocol name in every message.
pub const REPLICATION_PROTOCOL: &str = "legalis-audit-replication";

/// The wire format version.
pub const REPLICATION_VERSION: u32 = 1;

/// Most records one `records` message carries (and one `pull` asks for).
pub const MAX_PULL_RECORDS: usize = 256;

/// Longest hash text accepted (`sha256:` + 64 hex digits, with room for
/// longer digests).
const MAX_HASH_TEXT: usize = 160;

/// Longest error reason accepted.
const MAX_REASON: usize = 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Message {
    Heartbeat {
        record_count: usize,
        head: Option<String>,
    },
    Pull {
        after: Option<String>,
        limit: usize,
    },
    Records {
        after: Option<String>,
        records: Vec<AuditRecord>,
        has_more: bool,
        head: Option<String>,
    },
    Error {
        reason: String,
    },
}

#[derive(Serialize)]
struct FrameOut<'a> {
    protocol: &'static str,
    version: u32,
    message: &'a Message,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameIn {
    protocol: String,
    version: u32,
    message: Message,
}

fn invalid(what: impl std::fmt::Display) -> DistributedError {
    DistributedError::SyncFailed(format!("replication message: {what}"))
}

pub(crate) fn encode(message: &Message) -> Result<Vec<u8>, DistributedError> {
    serde_json::to_vec(&FrameOut {
        protocol: REPLICATION_PROTOCOL,
        version: REPLICATION_VERSION,
        message,
    })
    .map_err(invalid)
}

fn check_hash(hash: Option<&String>) -> Result<(), DistributedError> {
    match hash {
        Some(h) if h.is_empty() || h.len() > MAX_HASH_TEXT => Err(invalid("bad hash text")),
        _ => Ok(()),
    }
}

pub(crate) fn decode(bytes: &[u8], max_len: usize) -> Result<Message, DistributedError> {
    if bytes.len() > max_len {
        return Err(invalid("too large"));
    }
    let frame: FrameIn = serde_json::from_slice(bytes).map_err(invalid)?;
    if frame.protocol != REPLICATION_PROTOCOL {
        return Err(invalid("another protocol"));
    }
    if frame.version != REPLICATION_VERSION {
        return Err(invalid(format!("unsupported version {}", frame.version)));
    }
    match &frame.message {
        Message::Heartbeat { head, .. } => check_hash(head.as_ref())?,
        Message::Pull { after, limit } => {
            check_hash(after.as_ref())?;
            if *limit == 0 || *limit > MAX_PULL_RECORDS {
                return Err(invalid("pull limit out of range"));
            }
        }
        Message::Records {
            after,
            records,
            head,
            ..
        } => {
            check_hash(after.as_ref())?;
            check_hash(head.as_ref())?;
            if records.len() > MAX_PULL_RECORDS {
                return Err(invalid("too many records"));
            }
        }
        Message::Error { reason } => {
            if reason.len() > MAX_REASON {
                return Err(invalid("reason too long"));
            }
        }
    }
    Ok(frame.message)
}
