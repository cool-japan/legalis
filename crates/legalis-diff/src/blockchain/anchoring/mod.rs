//! Anchoring outside this process: evidence of a payload hash that does not
//! depend on the word of whoever runs this software.
//!
//! - [`ethereum::EthereumAnchor`]: a transaction on an Ethereum chain that
//!   carries the digest.
//! - [`rfc3161::TimeStampAnchor`]: a signed token of an RFC 3161 time-stamp
//!   authority.
//! - `opentimestamps::OpenTimestampsAnchor` (feature `opentimestamps`): a
//!   proof that leads to a Bitcoin block.
//!
//! All of them implement [`super::ChainAnchor`], anchor the 32 bytes of
//! [`payload_digest`], and give a receipt only for evidence they verified.
//! Before that, `anchor` fails with an error whose
//! [`is_pending`](crate::DiffError::is_pending) or
//! [`is_outcome_unknown`](crate::DiffError::is_outcome_unknown) is true; call
//! it again with the same payload to continue, which never starts a second
//! anchoring. Nothing is reached without an endpoint: a missing one is
//! [`NotConfigured`](crate::service_error::ServiceError::NotConfigured).

use crate::DiffResult;
use crate::crypto_contexts::ANCHOR_PAYLOAD;
use legalis_crypto::hash::Transcript;

pub mod ethereum;
#[cfg(feature = "opentimestamps")]
pub mod opentimestamps;
pub mod rfc3161;

/// The 32 bytes that are anchored for a payload hash: a SHA-256 transcript
/// under [`ANCHOR_PAYLOAD`] over its text, so that a hash of any form can be
/// anchored and an anchor of this crate is not mistaken for another one.
///
/// # Errors
///
/// [`crate::DiffError::InvalidTransaction`] for an empty text.
pub fn payload_digest(payload_hash: &str) -> DiffResult<Vec<u8>> {
    if payload_hash.is_empty() {
        return Err(crate::DiffError::InvalidTransaction(
            "cannot anchor an empty payload hash".to_string(),
        ));
    }
    let mut transcript = Transcript::new(ANCHOR_PAYLOAD)?;
    transcript.append("payload-hash", payload_hash.as_bytes());
    Ok(transcript.finalize()?.as_bytes().to_vec())
}
