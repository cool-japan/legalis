//! The sync protocol of [`super::PartitionTolerantStorage`].
//!
//! Every message is JSON: `{"protocol": "legalis-audit-partition-sync",
//! "version": 1, "message": {..}}` with one of
//!
//! * `{"type": "pull", "after_seq": n, "limit": m}`: "send me your entries
//!   after your entry `n`" (and, to the receiver, "I hold your first `n`
//!   entries": the acknowledgement that drives
//!   [`super::PartitionTolerantStorage::pending_write_count`]);
//! * `{"type": "entries", "entries": [..], "more": bool}`: the sender's own
//!   entries, in order.
//!
//! A node sends only its own entries and takes entries of an origin only
//! from that origin, authenticated by the transport.

use super::log::Entry;
use serde::{Deserialize, Serialize};

/// The `protocol` field of every sync message.
pub const PARTITION_SYNC_PROTOCOL: &str = "legalis-audit-partition-sync";

/// The `version` field of every sync message.
pub const PARTITION_SYNC_VERSION: u32 = 1;

/// Most entries in one message.
pub const MAX_ENTRIES_PER_MESSAGE: usize = 256;

/// Room kept in a message for everything but the entries.
pub(super) const MESSAGE_OVERHEAD: usize = 512;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Wire {
    pub(super) protocol: String,
    pub(super) version: u32,
    pub(super) message: Message,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(super) enum Message {
    Pull { after_seq: u64, limit: u32 },
    Entries { entries: Vec<Entry>, more: bool },
}

pub(super) fn encode(message: Message) -> Result<Vec<u8>, String> {
    serde_json::to_vec(&Wire {
        protocol: PARTITION_SYNC_PROTOCOL.to_string(),
        version: PARTITION_SYNC_VERSION,
        message,
    })
    .map_err(|e| e.to_string())
}

pub(super) fn decode(payload: &[u8]) -> Result<Message, String> {
    let wire: Wire = serde_json::from_slice(payload).map_err(|e| format!("undecodable: {e}"))?;
    if wire.protocol != PARTITION_SYNC_PROTOCOL {
        return Err(format!("unknown protocol {:?}", wire.protocol));
    }
    if wire.version != PARTITION_SYNC_VERSION {
        return Err(format!("unsupported version {}", wire.version));
    }
    if let Message::Entries { entries, .. } = &wire.message
        && entries.len() > MAX_ENTRIES_PER_MESSAGE
    {
        return Err(format!("{} entries in one message", entries.len()));
    }
    Ok(wire.message)
}

/// The longest prefix of `entries` that fits `budget` bytes and the entry
/// limit, as an entries message.
pub(super) fn entries_reply(
    entries: &[Entry],
    limit: usize,
    budget: usize,
) -> Result<Vec<u8>, String> {
    let limit = limit.clamp(1, MAX_ENTRIES_PER_MESSAGE);
    let mut size = 0usize;
    let mut take = 0usize;
    for entry in entries.iter().take(limit) {
        let len = serde_json::to_vec(entry).map_err(|e| e.to_string())?.len() + 1;
        if size + len > budget {
            break;
        }
        size += len;
        take += 1;
    }
    if take == 0 && !entries.is_empty() {
        return Err("an entry does not fit in one transport message".to_string());
    }
    encode(Message::Entries {
        entries: entries[..take].to_vec(),
        more: take < entries.len(),
    })
}

/// The size of `entry` in a message.
pub(super) fn entry_size(entry: &Entry) -> Result<usize, String> {
    Ok(serde_json::to_vec(entry).map_err(|e| e.to_string())?.len() + 1)
}
