//! Data anchoring: record a digest on chain in the calldata of a
//! transaction, and verify such an anchor later.
//!
//! Calldata layout (version 1): `"LGAN"` (4 bytes) `|| 0x01 || len (1
//! byte, 16..=64) || digest`. The transaction is sent to the anchoring
//! account itself (or a configured recipient) with value 0.
//!
//! A receipt does not carry calldata, so [`EthereumClient::verify_anchor`]
//! fetches both the receipt (success, block) and the transaction (sender,
//! recipient, calldata), and checks the confirmation depth.
//!
//! ```
//! use legalis_net::ethereum::{anchor_calldata, parse_anchor_calldata};
//!
//! let digest = [0xab; 32];
//! let calldata = anchor_calldata(&digest)?;
//! assert_eq!(&calldata[..4], b"LGAN");
//! assert_eq!(parse_anchor_calldata(&calldata)?, digest);
//! # Ok::<(), legalis_net::NetError>(())
//! ```

use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};

use super::client::EthereumClient;
use super::error::{EthereumError, invalid_transaction};
use super::types::TxHash;
use crate::error::NetError;

/// Magic prefix of anchor calldata.
pub const ANCHOR_MAGIC: &[u8; 4] = b"LGAN";
/// Calldata format version.
pub const ANCHOR_VERSION: u8 = 1;
/// Shortest digest accepted.
pub const MIN_ANCHOR_DIGEST_LEN: usize = 16;
/// Longest digest accepted.
pub const MAX_ANCHOR_DIGEST_LEN: usize = 64;

/// The calldata carrying `digest`.
///
/// # Errors
///
/// [`NetError::Ethereum`] for a digest shorter than
/// [`MIN_ANCHOR_DIGEST_LEN`] or longer than [`MAX_ANCHOR_DIGEST_LEN`].
pub fn anchor_calldata(digest: &[u8]) -> Result<Vec<u8>, NetError> {
    if !(MIN_ANCHOR_DIGEST_LEN..=MAX_ANCHOR_DIGEST_LEN).contains(&digest.len()) {
        return Err(invalid_transaction(format!(
            "anchor digest must be {MIN_ANCHOR_DIGEST_LEN} to {MAX_ANCHOR_DIGEST_LEN} bytes"
        )));
    }
    let mut out = Vec::with_capacity(6 + digest.len());
    out.extend_from_slice(ANCHOR_MAGIC);
    out.push(ANCHOR_VERSION);
    // The length is at most 64, checked above.
    out.push(digest.len() as u8);
    out.extend_from_slice(digest);
    Ok(out)
}

/// The digest carried by anchor calldata.
///
/// # Errors
///
/// [`NetError::Ethereum`] (anchor mismatch) when `input` is not version-1
/// anchor calldata.
pub fn parse_anchor_calldata(input: &[u8]) -> Result<Vec<u8>, NetError> {
    let mismatch = |reason: &str| -> NetError {
        EthereumError::AnchorMismatch {
            reason: reason.to_string(),
        }
        .into()
    };
    let rest = input
        .strip_prefix(ANCHOR_MAGIC.as_slice())
        .ok_or_else(|| mismatch("calldata does not start with the anchor magic"))?;
    let (&version, rest) = rest
        .split_first()
        .ok_or_else(|| mismatch("calldata is truncated"))?;
    if version != ANCHOR_VERSION {
        return Err(mismatch("unsupported anchor version"));
    }
    let (&len, digest) = rest
        .split_first()
        .ok_or_else(|| mismatch("calldata is truncated"))?;
    if usize::from(len) != digest.len()
        || !(MIN_ANCHOR_DIGEST_LEN..=MAX_ANCHOR_DIGEST_LEN).contains(&digest.len())
    {
        return Err(mismatch("digest length does not match"));
    }
    Ok(digest.to_vec())
}

/// What an anchor must satisfy in [`EthereumClient::verify_anchor`].
///
/// ```
/// use legalis_net::ethereum::AnchorExpectation;
///
/// let expect = AnchorExpectation::new().min_confirmations(12);
/// assert_eq!(expect.min_confirmations_value(), 12);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AnchorExpectation {
    sender: Option<EthereumAddress>,
    recipient: Option<EthereumAddress>,
    min_confirmations: u64,
}

impl Default for AnchorExpectation {
    fn default() -> Self {
        Self::new()
    }
}

impl AnchorExpectation {
    /// Any sender and recipient, one confirmation.
    pub fn new() -> Self {
        Self {
            sender: None,
            recipient: None,
            min_confirmations: 1,
        }
    }

    /// Require this sender (the anchoring account).
    pub fn sender(mut self, sender: EthereumAddress) -> Self {
        self.sender = Some(sender);
        self
    }

    /// Require this recipient.
    pub fn recipient(mut self, recipient: EthereumAddress) -> Self {
        self.recipient = Some(recipient);
        self
    }

    /// Require at least this many confirmations (`0` is treated as `1`).
    pub fn min_confirmations(mut self, confirmations: u64) -> Self {
        self.min_confirmations = confirmations.max(1);
        self
    }

    /// The required confirmations.
    pub fn min_confirmations_value(&self) -> u64 {
        self.min_confirmations
    }
}

/// A verified anchor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAnchor {
    transaction_hash: TxHash,
    block_number: u64,
    block_hash: TxHash,
    confirmations: u64,
    sender: EthereumAddress,
}

impl VerifiedAnchor {
    /// The anchoring transaction.
    pub fn transaction_hash(&self) -> TxHash {
        self.transaction_hash
    }

    /// The including block.
    pub fn block_number(&self) -> u64 {
        self.block_number
    }

    /// The hash of the including block.
    pub fn block_hash(&self) -> TxHash {
        self.block_hash
    }

    /// Confirmations at verification time (including block counts as 1).
    pub fn confirmations(&self) -> u64 {
        self.confirmations
    }

    /// The account that sent the anchor.
    pub fn sender(&self) -> EthereumAddress {
        self.sender
    }
}

impl EthereumClient {
    /// Anchor `digest`: build a value-0 transaction from `key`'s address to
    /// `recipient` (or to itself) carrying [`anchor_calldata`], fill nonce,
    /// gas and fees from the node ([`Self::prepare_transaction`]), sign,
    /// send, and return the transaction hash. Use
    /// [`Self::wait_for_receipt`] or [`Self::verify_anchor`] to follow it.
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`] for an invalid digest, and the errors of the
    /// calls made.
    pub async fn anchor(
        &self,
        key: &Secp256k1SigningKey,
        digest: &[u8],
        recipient: Option<EthereumAddress>,
    ) -> Result<TxHash, NetError> {
        let data = anchor_calldata(digest)?;
        let from = key.ethereum_address();
        let tx = self
            .prepare_transaction(from, Some(recipient.unwrap_or(from)), 0, data)
            .await?;
        let signed = tx.sign(key)?;
        self.send_raw_transaction(&signed).await
    }

    /// Verify that transaction `hash` anchors `digest`: it is mined with
    /// status success and enough confirmations, its calldata is the anchor
    /// of exactly `digest`, and sender and recipient match `expect`.
    ///
    /// # Errors
    ///
    /// [`NetError::Ethereum`] (anchor mismatch) for any failed check,
    /// including an unknown or not yet mined transaction, and the errors of
    /// the calls made.
    pub async fn verify_anchor(
        &self,
        hash: TxHash,
        digest: &[u8],
        expect: &AnchorExpectation,
    ) -> Result<VerifiedAnchor, NetError> {
        let mismatch =
            |reason: String| -> NetError { EthereumError::AnchorMismatch { reason }.into() };
        let receipt = self
            .transaction_receipt(hash)
            .await?
            .ok_or_else(|| mismatch(format!("{hash} has no receipt (unknown or pending)")))?;
        if !receipt.is_success() {
            return Err(mismatch(format!("{hash} reverted")));
        }
        let info = self
            .transaction_by_hash(hash)
            .await?
            .ok_or_else(|| mismatch(format!("the node does not know {hash}")))?;
        if info.block_number() != Some(receipt.block_number()) {
            return Err(mismatch(
                "transaction and receipt disagree on the block".to_string(),
            ));
        }
        let carried = parse_anchor_calldata(info.input())?;
        if carried != digest {
            return Err(mismatch("the anchored digest differs".to_string()));
        }
        if info.from() != receipt.from() {
            return Err(mismatch(
                "transaction and receipt disagree on the sender".to_string(),
            ));
        }
        if let Some(sender) = expect.sender
            && info.from() != sender
        {
            return Err(mismatch(format!(
                "sent by {}, expected {sender}",
                info.from()
            )));
        }
        if let Some(recipient) = expect.recipient
            && info.to() != Some(recipient)
        {
            return Err(mismatch(format!("recipient is not {recipient}")));
        }
        let head = self.block_number().await?;
        let confirmations = head
            .checked_sub(receipt.block_number())
            .map_or(0, |d| d.saturating_add(1));
        if confirmations < expect.min_confirmations {
            return Err(mismatch(format!(
                "{confirmations} confirmations, {} required",
                expect.min_confirmations
            )));
        }
        Ok(VerifiedAnchor {
            transaction_hash: hash,
            block_number: receipt.block_number(),
            block_hash: receipt.block_hash(),
            confirmations,
            sender: info.from(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calldata_is_strict() {
        assert!(anchor_calldata(&[1; 15]).is_err());
        assert!(anchor_calldata(&[1; 65]).is_err());
        let mut data = anchor_calldata(&[7; 32]).unwrap_or_default();
        data.push(0);
        assert!(parse_anchor_calldata(&data).is_err());
        assert!(parse_anchor_calldata(b"LGAN").is_err());
        assert!(parse_anchor_calldata(b"XXXX\x01\x10aaaaaaaaaaaaaaaa").is_err());
    }
}
