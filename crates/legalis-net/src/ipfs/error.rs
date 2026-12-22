//! Errors of the IPFS clients.

use crate::error::NetError;

/// Failures specific to IPFS: data that does not match its CID, blocks and
/// archives that do not decode, answers that cannot be verified, and error
/// replies of a Kubo node.
///
/// Carried by [`NetError::Ipfs`]. Transport failures, timeouts and size
/// limits of the HTTP layer stay the generic [`NetError`] variants.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum IpfsError {
    /// Bytes returned for a CID do not hash to it, or a node returned a
    /// different CID than the one computed here for what was sent.
    #[error("CID mismatch for {cid}: {reason}")]
    #[non_exhaustive]
    CidMismatch {
        /// The CID that was requested or expected.
        cid: String,
        /// What did not match.
        reason: String,
    },

    /// The answer cannot be checked against the CID (a hash function this
    /// crate does not provide, a transcoded `dag get`, a trickle-layout or
    /// content-defined-chunker `add`, ...) and the caller did not opt out
    /// of verification with [`super::Verification::TrustNode`].
    #[error("cannot verify {what}: {reason}")]
    #[non_exhaustive]
    Unverifiable {
        /// What could not be verified.
        what: String,
        /// Why.
        reason: String,
    },

    /// A block, UnixFS node or CAR archive is malformed.
    #[error("malformed {what}: {reason}")]
    #[non_exhaustive]
    Malformed {
        /// What was being decoded.
        what: String,
        /// What was wrong.
        reason: String,
    },

    /// A configured limit (block size, DAG depth, file size, block count,
    /// response size) was exceeded.
    #[error("IPFS limit exceeded: {what} (limit {limit})")]
    #[non_exhaustive]
    LimitExceeded {
        /// Which limit.
        what: String,
        /// The limit.
        limit: u64,
    },

    /// The CID is not a UnixFS file (a directory, a symbolic link, a HAMT
    /// shard, or a codec other than dag-pb / raw).
    #[error("{cid} is not a file: {kind}")]
    #[non_exhaustive]
    NotAFile {
        /// The CID.
        cid: String,
        /// What it is.
        kind: String,
    },

    /// The request uses something this crate does not provide.
    #[error("unsupported: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What.
        what: String,
    },

    /// The Kubo RPC API answered with an error object.
    #[error("IPFS node error (HTTP {status}): {message}")]
    #[non_exhaustive]
    Api {
        /// The HTTP status.
        status: u16,
        /// The node's message.
        message: String,
        /// The node's error code, when given.
        code: Option<i64>,
    },
}

impl From<IpfsError> for NetError {
    fn from(error: IpfsError) -> Self {
        NetError::Ipfs(Box::new(error))
    }
}

pub(crate) fn malformed(what: &str, reason: impl Into<String>) -> NetError {
    IpfsError::Malformed {
        what: what.to_string(),
        reason: reason.into(),
    }
    .into()
}

pub(crate) fn limit(what: impl Into<String>, limit: u64) -> NetError {
    IpfsError::LimitExceeded {
        what: what.into(),
        limit,
    }
    .into()
}

pub(crate) fn unverifiable(what: impl Into<String>, reason: impl Into<String>) -> NetError {
    IpfsError::Unverifiable {
        what: what.into(),
        reason: reason.into(),
    }
    .into()
}

pub(crate) fn unsupported(what: impl Into<String>) -> NetError {
    IpfsError::Unsupported { what: what.into() }.into()
}

pub(crate) fn mismatch(cid: impl Into<String>, reason: impl Into<String>) -> NetError {
    IpfsError::CidMismatch {
        cid: cid.into(),
        reason: reason.into(),
    }
    .into()
}
