//! The messages between a coordinator and its workers: JSON objects with a
//! format version. Their size is limited by the transport, their depth by
//! serde_json.

use crate::StatuteDiff;
use legalis_core::Statute;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// The version of both messages.
const VERSION: u32 = 1;

/// The head of either message.
#[derive(Deserialize)]
struct Head {
    version: u32,
    /// Names one attempt to have one task computed; random, so that no answer
    /// to another one is taken for it.
    request: String,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Request<'a> {
    version: u32,
    pub(super) request: Cow<'a, str>,
    pub(super) old: Cow<'a, Statute>,
    pub(super) new: Cow<'a, Statute>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Answer {
    version: u32,
    pub(super) request: String,
    pub(super) outcome: Computed,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Computed {
    Diff {
        diff: Box<StatuteDiff>,
        milliseconds: u64,
    },
    /// The worker cannot take the task now.
    Busy,
    /// The task cannot be computed, by nobody.
    Refused { reason: String },
}

impl<'a> Request<'a> {
    pub(super) fn encode(
        request: &'a str,
        old: &'a Statute,
        new: &'a Statute,
    ) -> Result<Vec<u8>, String> {
        let message = Self {
            version: VERSION,
            request: Cow::Borrowed(request),
            old: Cow::Borrowed(old),
            new: Cow::Borrowed(new),
        };
        serde_json::to_vec(&message).map_err(|err| err.to_string())
    }
}

impl Answer {
    pub(super) fn encode(request: String, outcome: Computed) -> Result<Vec<u8>, String> {
        let message = Self {
            version: VERSION,
            request,
            outcome,
        };
        serde_json::to_vec(&message).map_err(|err| err.to_string())
    }

    pub(super) fn decode(bytes: &[u8]) -> Result<Self, String> {
        request_of(bytes)?;
        serde_json::from_slice(bytes).map_err(|err| err.to_string())
    }
}

/// The request id of a message of this version. It can be read even if the
/// rest cannot.
pub(super) fn request_of(bytes: &[u8]) -> Result<String, String> {
    let head: Head = serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
    if head.version != VERSION {
        return Err(format!("unknown message version {}", head.version));
    }
    Ok(head.request)
}
