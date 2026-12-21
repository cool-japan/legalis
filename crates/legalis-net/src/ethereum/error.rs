//! Errors of the Ethereum client.

use crate::error::NetError;

/// Failures specific to Ethereum: encoding, transaction validation,
/// signing, and answers of a node that contradict what was sent.
///
/// Carried by [`NetError::Ethereum`]. JSON-RPC error objects of the node
/// stay [`NetError::Rpc`]; transport failures and timeouts stay the
/// generic [`NetError`] variants.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum EthereumError {
    /// RLP input is truncated, non-canonical or of the wrong shape.
    #[error("invalid RLP: {reason}")]
    #[non_exhaustive]
    Rlp {
        /// What was wrong.
        reason: String,
    },

    /// A transaction is not acceptable (fee ordering, unsupported type,
    /// wrong field count, ...).
    #[error("invalid transaction: {reason}")]
    #[non_exhaustive]
    InvalidTransaction {
        /// What was wrong.
        reason: String,
    },

    /// A value in a node reply is not a valid quantity, hash, address or
    /// byte string.
    #[error("invalid {what} in node reply: {reason}")]
    #[non_exhaustive]
    InvalidValue {
        /// Which field.
        what: String,
        /// What was wrong.
        reason: String,
    },

    /// Signing or signature recovery failed.
    #[error("signature operation failed: {source}")]
    #[non_exhaustive]
    Signature {
        /// The cryptographic error.
        #[source]
        source: legalis_crypto::CryptoError,
    },

    /// The node serves a different chain than the transaction was built
    /// for.
    #[error("chain id mismatch: transaction for {expected}, node serves {actual}")]
    #[non_exhaustive]
    ChainIdMismatch {
        /// The chain id of the transaction.
        expected: u64,
        /// The chain id the node reported.
        actual: u64,
    },

    /// The node returned a transaction hash different from the hash of the
    /// bytes that were sent.
    #[error("node returned transaction hash {remote}, expected {local}")]
    #[non_exhaustive]
    HashMismatch {
        /// Hash of the signed bytes.
        local: String,
        /// Hash returned by the node.
        remote: String,
    },

    /// The transaction was mined but reverted (receipt status 0).
    #[error("transaction {hash} reverted in block {block}")]
    #[non_exhaustive]
    TransactionReverted {
        /// The transaction hash.
        hash: String,
        /// The block it was included in.
        block: u64,
    },

    /// An on-chain anchor does not match what was expected.
    #[error("anchor verification failed: {reason}")]
    #[non_exhaustive]
    AnchorMismatch {
        /// Which check failed.
        reason: String,
    },
}

impl From<EthereumError> for NetError {
    fn from(error: EthereumError) -> Self {
        NetError::Ethereum(Box::new(error))
    }
}

pub(crate) fn invalid_value(what: &str, reason: impl Into<String>) -> NetError {
    EthereumError::InvalidValue {
        what: what.to_string(),
        reason: reason.into(),
    }
    .into()
}

pub(crate) fn invalid_transaction(reason: impl Into<String>) -> NetError {
    EthereumError::InvalidTransaction {
        reason: reason.into(),
    }
    .into()
}

pub(crate) fn signature_error(source: legalis_crypto::CryptoError) -> NetError {
    EthereumError::Signature { source }.into()
}
