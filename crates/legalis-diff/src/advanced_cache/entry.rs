//! What a cache keeps for a key, and how it is written on a server.

use crate::StatuteDiff;
use crate::service_error::{ServiceError, ServiceResult};
use serde::{Deserialize, Serialize};

/// Changes when the fields of [`Entry`] do; other versions are not read.
const FORMAT: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    format: u32,
    /// The key it was stored under, so that no other entry is taken for it.
    pub(super) key: String,
    /// Unix time in seconds.
    pub(super) stored_at: i64,
    pub(super) diff: StatuteDiff,
}

impl Entry {
    pub(super) fn new(key: &str, stored_at: i64, diff: StatuteDiff) -> Self {
        Self {
            format: FORMAT,
            key: key.to_string(),
            stored_at,
            diff,
        }
    }

    pub(super) fn encode(&self) -> ServiceResult<Vec<u8>> {
        serde_json::to_vec(self)
            .map_err(|err| ServiceError::invalid(format!("the diff cannot be written: {err}")))
    }

    pub(super) fn decode(key: &str, bytes: &[u8]) -> ServiceResult<Self> {
        let unreadable =
            |what: String| ServiceError::Integrity(format!("cache entry of {key:?}: {what}"));
        let entry: Self =
            serde_json::from_slice(bytes).map_err(|err| unreadable(err.to_string()))?;
        if entry.format != FORMAT {
            return Err(unreadable(format!("format {} is unknown", entry.format)));
        }
        if entry.key != key {
            return Err(unreadable("it was stored under another key".to_string()));
        }
        Ok(entry)
    }
}
