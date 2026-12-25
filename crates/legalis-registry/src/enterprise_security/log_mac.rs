//! Keyed authentication of tamper-proof log entries (HMAC-SHA256, RFC 2104,
//! through `legalis_crypto::mac`).
//!
//! Tag text: [`ENTRY_MAC_PREFIX`] followed by 64 lowercase hex digits of
//! `HMAC-SHA256(key, M)`, where `key` is the UTF-8 bytes of the signing key
//! and
//!
//! ```text
//! M = F(AUDIT_LOG_ENTRY_MAC) || F(entry_id) || F(seconds) || F(nanos)
//!     || F(data) || F(previous_hash) || F(entry_hash)
//! F(x) = u64be(len(x)) || x
//! ```
//!
//! with `entry_id` the 16 bytes of the UUID, `seconds` the timestamp's Unix
//! seconds as `i64` big-endian, `nanos` its sub-second nanoseconds as `u32`
//! big-endian, and the strings as UTF-8. Every field is covered and the
//! framing is unambiguous, so no two different entries share a message. The
//! 0.1.6 value `sig_<key>_<hash>` revealed the key and is never accepted.

use legalis_crypto::encoding::{hex_decode, hex_encode};
use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256};

use super::*;
use crate::crypto_contexts::AUDIT_LOG_ENTRY_MAC;
use crate::error::{ServiceError, ServiceResult};

/// The prefix of an entry tag: algorithm and format version.
pub const ENTRY_MAC_PREFIX: &str = "hmac-sha256:v1:";

/// The `previous_hash` of the first entry of a log.
pub(super) const GENESIS: &str = "genesis";

fn frame(out: &mut Vec<u8>, part: &[u8]) {
    out.extend_from_slice(&(part.len() as u64).to_be_bytes());
    out.extend_from_slice(part);
}

/// The authenticated message `M` of an entry.
pub(super) fn message(entry: &TamperProofLogEntry) -> Vec<u8> {
    let mut out = Vec::with_capacity(
        AUDIT_LOG_ENTRY_MAC.len()
            + entry.data.len()
            + entry.previous_hash.len()
            + entry.entry_hash.len()
            + 100,
    );
    frame(&mut out, AUDIT_LOG_ENTRY_MAC.as_bytes());
    frame(&mut out, entry.entry_id.as_bytes());
    frame(&mut out, &entry.timestamp.timestamp().to_be_bytes());
    frame(
        &mut out,
        &entry.timestamp.timestamp_subsec_nanos().to_be_bytes(),
    );
    frame(&mut out, entry.data.as_bytes());
    frame(&mut out, entry.previous_hash.as_bytes());
    frame(&mut out, entry.entry_hash.as_bytes());
    out
}

impl TamperProofLogEntry {
    /// Authenticate the entry with `key` (see [`ENTRY_MAC_PREFIX`]),
    /// replacing an earlier tag.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an empty key (the entry is left
    /// unchanged); [`ServiceError::Crypto`] if the MAC fails.
    pub fn try_sign(&mut self, key: &str) -> ServiceResult<()> {
        if key.is_empty() {
            return Err(ServiceError::invalid("the log signing key is empty"));
        }
        let tag = hmac_sha256(key.as_bytes(), &message(self))?;
        self.signature = Some(format!("{ENTRY_MAC_PREFIX}{}", hex_encode(tag.as_bytes())));
        Ok(())
    }
}

/// Whether `entry` carries a valid tag under `key`.
pub(super) fn verify(entry: &TamperProofLogEntry, key: &str) -> bool {
    if key.is_empty() {
        return false;
    }
    let Some(tag) = entry
        .signature
        .as_deref()
        .and_then(|signature| signature.strip_prefix(ENTRY_MAC_PREFIX))
    else {
        return false;
    };
    if tag.len() != 64 || !tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return false;
    }
    let Ok(tag) = hex_decode(tag) else {
        return false;
    };
    verify_hmac_sha256(key.as_bytes(), &message(entry), &tag).is_ok()
}

/// The checks of [`TamperProofLog::verify_chain`].
pub(super) fn verify_entries(
    entries: &[TamperProofLogEntry],
    signing_key: Option<&str>,
) -> Result<(), Vec<Uuid>> {
    let mut invalid = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        let expected_previous = match index.checked_sub(1).and_then(|i| entries.get(i)) {
            Some(previous) => previous.entry_hash.as_str(),
            None => GENESIS,
        };
        let linked = entry.previous_hash == expected_previous;
        let authentic = signing_key.is_none_or(|key| verify(entry, key));
        if !entry.verify_hash() || !linked || !authentic {
            invalid.push(entry.entry_id);
        }
    }
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(invalid)
    }
}
