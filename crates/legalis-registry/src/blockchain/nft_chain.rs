//! On-chain verification of statute NFT transfers for
//! [`NftOwnershipManager`].
//!
//! A transfer is accepted from the chain, not from the caller: the receipt
//! of the transaction must report success with the configured
//! confirmations, and contain exactly one transfer event of the NFT's
//! contract for the NFT's token:
//!
//! - ERC-721 (EIP-721): `Transfer(address indexed from, address indexed to,
//!   uint256 indexed tokenId)`, topic 0 =
//!   `keccak256("Transfer(address,address,uint256)")` =
//!   `0xddf252ad1be2c89b69c2b068fc378daa952ba7f163c4a11628f55a4df523b3ef`,
//!   four topics (ERC-20's `Transfer` has three and is not accepted).
//! - ERC-1155 (EIP-1155): `TransferSingle(address indexed operator, address
//!   indexed from, address indexed to, uint256 id, uint256 value)`, topic 0
//!   = `keccak256("TransferSingle(address,address,address,uint256,uint256)")`
//!   = `0xc3d58168c5ae7397731d063d5bbf3d657854427343f4c083240f7aacaa2d0f62`,
//!   `id` and `value` in the data; the value must be 1 (one statute NFT).
//!   `TransferBatch` is reported as unsupported.
//!
//! Logs marked `removed` (reorganised away) are ignored. The `from` of the
//! event must be the owner the manager has recorded; the new owner is the
//! event's `to`.

use legalis_crypto::secp256k1::EthereumAddress;
use legalis_net::ethereum::{EthereumError, ReceiptLog, TxHash};

use super::connection::EthereumConnection;
use super::{
    EthTxHash, NftOwnershipManager, NftStandard, NftToken, NftTransfer, StatuteNft, WalletAddress,
};
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_scoped;

/// Topic 0 of the ERC-721 `Transfer` event.
pub const ERC721_TRANSFER_TOPIC: [u8; 32] = [
    0xdd, 0xf2, 0x52, 0xad, 0x1b, 0xe2, 0xc8, 0x9b, 0x69, 0xc2, 0xb0, 0x68, 0xfc, 0x37, 0x8d, 0xaa,
    0x95, 0x2b, 0xa7, 0xf1, 0x63, 0xc4, 0xa1, 0x16, 0x28, 0xf5, 0x5a, 0x4d, 0xf5, 0x23, 0xb3, 0xef,
];
/// Topic 0 of the ERC-1155 `TransferSingle` event.
pub const ERC1155_TRANSFER_SINGLE_TOPIC: [u8; 32] = [
    0xc3, 0xd5, 0x81, 0x68, 0xc5, 0xae, 0x73, 0x97, 0x73, 0x1d, 0x06, 0x3d, 0x5b, 0xbf, 0x3d, 0x65,
    0x78, 0x54, 0x42, 0x73, 0x43, 0xf4, 0xc0, 0x83, 0x24, 0x0f, 0x7a, 0xac, 0xaa, 0x2d, 0x0f, 0x62,
];
/// Topic 0 of the ERC-1155 `TransferBatch` event (recognised to report it
/// as unsupported).
pub const ERC1155_TRANSFER_BATCH_TOPIC: [u8; 32] = [
    0x4a, 0x39, 0xdc, 0x06, 0xd4, 0xc0, 0xdb, 0xc6, 0x4b, 0x70, 0xaf, 0x90, 0xfd, 0x69, 0x8a, 0x23,
    0x3a, 0x51, 0x8a, 0xa5, 0xd0, 0x7e, 0x59, 0x5d, 0x98, 0x3b, 0x8c, 0x05, 0x26, 0xc8, 0xf7, 0xfb,
];

/// A transfer the chain confirmed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedNftTransfer {
    transaction_hash: TxHash,
    block_number: u64,
    confirmations: u64,
    from: EthereumAddress,
    to: EthereumAddress,
}

impl VerifiedNftTransfer {
    /// The transfer transaction.
    pub fn transaction_hash(&self) -> TxHash {
        self.transaction_hash
    }

    /// The including block.
    pub fn block_number(&self) -> u64 {
        self.block_number
    }

    /// Confirmations at verification time (the including block counts).
    pub fn confirmations(&self) -> u64 {
        self.confirmations
    }

    /// The previous owner, from the event.
    pub fn from(&self) -> EthereumAddress {
        self.from
    }

    /// The new owner, from the event.
    pub fn to(&self) -> EthereumAddress {
        self.to
    }
}

fn malformed(what: &str) -> ServiceError {
    ServiceError::Integrity(format!("malformed receipt from the Ethereum node: {what}"))
}

/// A token id as the 32-byte big-endian `uint256`: decimal digits, or `0x`
/// and 1 to 64 hex digits.
///
/// # Errors
///
/// [`ServiceError::InvalidInput`] for anything else, or a decimal value of
/// 2^256 or more.
pub fn token_id_word(text: &str) -> ServiceResult<[u8; 32]> {
    let invalid = || {
        ServiceError::invalid(format!(
            "token id {:?} is not a uint256 (decimal, or 0x and hex)",
            text.chars().take(80).collect::<String>()
        ))
    };
    if let Some(digits) = text.strip_prefix("0x") {
        if digits.is_empty() || digits.len() > 64 || !digits.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid());
        }
        let padded = format!("{digits:0>64}");
        return legalis_crypto::encoding::hex_decode_array::<32>(&padded).map_err(|_| invalid());
    }
    if text.is_empty() || text.len() > 78 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let mut out = [0u8; 32];
    for digit in text.bytes() {
        // out = out * 10 + digit, with the carry out of the top byte an
        // overflow.
        let mut carry = u16::from(digit - b'0');
        for byte in out.iter_mut().rev() {
            let value = u16::from(*byte) * 10 + carry;
            *byte = (value & 0xff) as u8;
            carry = value >> 8;
        }
        if carry != 0 {
            return Err(invalid());
        }
    }
    Ok(out)
}

/// The address in an indexed `address` topic (12 zero bytes, then 20).
fn topic_address(topic: &[u8; 32]) -> ServiceResult<EthereumAddress> {
    if topic[..12].iter().any(|b| *b != 0) {
        return Err(malformed("an address topic has non-zero padding"));
    }
    let mut bytes = [0u8; 20];
    bytes.copy_from_slice(&topic[12..]);
    Ok(EthereumAddress::from_bytes(bytes))
}

/// The single transfer of `token` by `contract` in `logs`, as (from, to).
pub(super) fn find_transfer(
    logs: &[ReceiptLog],
    standard: NftStandard,
    contract: EthereumAddress,
    token: &[u8; 32],
) -> ServiceResult<(EthereumAddress, EthereumAddress)> {
    let mut found = Vec::new();
    for log in logs
        .iter()
        .filter(|log| !log.is_removed() && log.address() == contract)
    {
        let Some(topic0) = log.topics().first() else {
            continue;
        };
        match standard {
            NftStandard::Erc721 => {
                if *topic0 == ERC721_TRANSFER_TOPIC
                    && log.topics().len() == 4
                    && log.topics()[3] == *token
                {
                    found.push((
                        topic_address(&log.topics()[1])?,
                        topic_address(&log.topics()[2])?,
                    ));
                }
            }
            NftStandard::Erc1155 => {
                if *topic0 == ERC1155_TRANSFER_BATCH_TOPIC {
                    return Err(ServiceError::unsupported(
                        "ERC-1155 TransferBatch events (only TransferSingle is verified)",
                    ));
                }
                if *topic0 == ERC1155_TRANSFER_SINGLE_TOPIC && log.topics().len() == 4 {
                    if log.data().len() != 64 {
                        return Err(malformed(
                            "a TransferSingle event does not carry id and value",
                        ));
                    }
                    if log.data()[..32] != token[..] {
                        continue;
                    }
                    let mut one = [0u8; 32];
                    one[31] = 1;
                    if log.data()[32..] != one[..] {
                        return Err(ServiceError::Integrity(
                            "the TransferSingle event moves a value other than 1".to_string(),
                        ));
                    }
                    found.push((
                        topic_address(&log.topics()[2])?,
                        topic_address(&log.topics()[3])?,
                    ));
                }
            }
        }
    }
    match found.as_slice() {
        [one] => Ok(*one),
        [] => Err(ServiceError::Integrity(format!(
            "the transaction has no {} transfer of this token by contract {contract}",
            standard.name()
        ))),
        _ => Err(ServiceError::Integrity(format!(
            "the transaction transfers this token {} times; refusing to pick one",
            found.len()
        ))),
    }
}

/// Whether two wallet addresses are the same account: compared as Ethereum
/// addresses when both parse (any letter case), as text otherwise.
pub(super) fn same_wallet(a: &WalletAddress, b: &WalletAddress) -> bool {
    match (parse_wallet(a), parse_wallet(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a.as_str() == b.as_str(),
    }
}

fn parse_wallet(wallet: &WalletAddress) -> Option<EthereumAddress> {
    let text = wallet.as_str();
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))?;
    format!("0x{}", digits.to_ascii_lowercase()).parse().ok()
}

fn wallet_address(wallet: &WalletAddress, what: &str) -> ServiceResult<EthereumAddress> {
    parse_wallet(wallet).ok_or_else(|| {
        ServiceError::invalid(format!(
            "{what} {:?} is not an Ethereum address",
            wallet.as_str()
        ))
    })
}

async fn verify_transfer(
    connection: &EthereumConnection,
    nft: &StatuteNft,
    tx_hash: &EthTxHash,
) -> ServiceResult<VerifiedNftTransfer> {
    let contract =
        parse_wallet(&WalletAddress::new(nft.contract_address.as_str())).ok_or_else(|| {
            ServiceError::invalid(format!(
                "contract address {:?} is not an Ethereum address",
                nft.contract_address.as_str()
            ))
        })?;
    let token = token_id_word(&nft.token_id)?;
    let hash: TxHash = tx_hash.as_str().parse()?;
    let chain_id = connection.client().chain_id().await?;
    if chain_id != nft.network.chain_id() {
        return Err(ServiceError::Refused(format!(
            "the Ethereum node is on chain {chain_id}, the NFT is on {} (chain {})",
            nft.network.name(),
            nft.network.chain_id()
        )));
    }
    let receipt = connection
        .client()
        .transaction_receipt(hash)
        .await
        .map_err(|error| match error.as_ethereum() {
            // What the node answered is not the receipt that was asked for.
            Some(EthereumError::InvalidValue { .. }) => malformed(&error.to_string()),
            _ => error.into(),
        })?
        .ok_or_else(|| {
            ServiceError::Integrity(format!("{hash} has no receipt (unknown or pending)"))
        })?;
    if !receipt.is_success() {
        return Err(ServiceError::Integrity(format!("{hash} reverted")));
    }
    let (from, to) = find_transfer(receipt.logs(), nft.standard, contract, &token)?;
    let head = connection.client().block_number().await?;
    let confirmations = head
        .checked_sub(receipt.block_number())
        .map_or(0, |d| d.saturating_add(1));
    if confirmations < connection.min_confirmations_value() {
        return Err(ServiceError::Integrity(format!(
            "{confirmations} confirmations, {} required",
            connection.min_confirmations_value()
        )));
    }
    Ok(VerifiedNftTransfer {
        transaction_hash: hash,
        block_number: receipt.block_number(),
        confirmations,
        from,
        to,
    })
}

impl NftOwnershipManager {
    /// The manager with the node that transfers are verified against.
    pub fn with_connection(self, connection: EthereumConnection) -> Self {
        self.chain.set_connection(connection);
        self
    }

    /// Sets the node that transfers are verified against.
    pub fn set_connection(&mut self, connection: EthereumConnection) {
        self.chain.set_connection(connection);
    }

    /// The clock that dates recorded transfers (default: the system clock).
    pub fn with_clock(self, clock: std::sync::Arc<dyn legalis_core::clock::Clock>) -> Self {
        self.chain.set_clock(clock);
        self
    }

    /// Whether a transfer in transaction `tx_hash` was verified on chain
    /// before it was recorded ([`Self::is_token_transfer_verified`] tells it
    /// for one token of a transaction that moves several) (by this manager, or the one it was
    /// deserialized from: re-check with
    /// [`Self::verify_transfer_on_chain_async`] when the stored state is not
    /// trusted).
    pub fn is_transfer_verified(&self, tx_hash: &EthTxHash) -> bool {
        self.verified_transfers
            .contains(&tx_hash.as_str().to_ascii_lowercase())
    }

    /// Whether the transfer of `token` in transaction `tx_hash` was verified
    /// on chain before it was recorded (see [`Self::is_transfer_verified`]).
    #[must_use]
    pub fn is_token_transfer_verified(&self, token: &NftToken, tx_hash: &EthTxHash) -> bool {
        self.verified_transfers
            .contains(&token.transfer_key(tx_hash.as_str()))
    }

    /// Checks on chain that transaction `tx_hash` transferred the NFT
    /// `token_id` (see the module documentation for the checks). Nothing is
    /// recorded. The methods that take a token id alone refuse one that
    /// tokens of several contracts have
    /// ([`Self::verify_token_transfer_on_chain_async`] takes the full name).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a connection;
    /// [`ServiceError::InvalidInput`] for an unknown token, an ambiguous
    /// token id or unparsable
    /// addresses, token ids or hashes; [`ServiceError::Refused`] for a node
    /// on another chain; [`ServiceError::Integrity`] when the receipt does not
    /// show exactly one such transfer with enough confirmations;
    /// [`ServiceError::Unsupported`] for ERC-1155 batch transfers; network
    /// errors.
    pub async fn verify_transfer_on_chain_async(
        &self,
        token_id: &str,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<VerifiedNftTransfer> {
        let connection = self.chain.require("NFT transfer verification")?;
        let nft = self.require_nft(&self.only_token_with_id(token_id)?)?;
        verify_transfer(&connection, nft, tx_hash).await
    }

    /// Checks on chain that transaction `tx_hash` transferred `token`.
    /// Nothing is recorded.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_transfer_on_chain_async`].
    pub async fn verify_token_transfer_on_chain_async(
        &self,
        token: &NftToken,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<VerifiedNftTransfer> {
        let connection = self.chain.require("NFT transfer verification")?;
        verify_transfer(&connection, self.require_nft(token)?, tx_hash).await
    }

    /// Verifies the transfer on chain, requires that it moves the NFT from
    /// the owner on record, and records it (new owner from the event, time
    /// from the manager's clock).
    ///
    /// # Errors
    ///
    /// As [`Self::verify_transfer_on_chain_async`], and
    /// [`ServiceError::Integrity`] when the event's sender is not the owner
    /// on record or the transaction is already recorded.
    pub async fn record_verified_transfer_async(
        &mut self,
        token_id: &str,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<NftTransfer> {
        self.chain.require("NFT transfer verification")?;
        let token = self.only_token_with_id(token_id)?;
        self.record_verified_token_transfer_async(&token, tx_hash)
            .await
    }

    /// Verifies the transfer of `token` on chain and records it, as
    /// [`Self::record_verified_transfer_async`]. One transaction may move
    /// several tokens; each is recorded once.
    ///
    /// # Errors
    ///
    /// As [`Self::record_verified_transfer_async`].
    pub async fn record_verified_token_transfer_async(
        &mut self,
        token: &NftToken,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<NftTransfer> {
        let verified = self
            .verify_token_transfer_on_chain_async(token, tx_hash)
            .await?;
        let now = self.chain.now();
        let already = self.is_token_transfer_verified(token, tx_hash);
        let nft = self
            .get_nft_mut(token)
            .ok_or_else(|| ServiceError::invalid(format!("unknown NFT: {token}")))?;
        if already
            || nft
                .transfers
                .iter()
                .any(|t| t.tx_hash.as_str().eq_ignore_ascii_case(tx_hash.as_str()))
        {
            return Err(ServiceError::Integrity(format!(
                "transfer {} is already recorded",
                tx_hash.as_str()
            )));
        }
        let owner = wallet_address(&nft.owner, "owner on record")?;
        if owner != verified.from {
            return Err(ServiceError::Integrity(format!(
                "the chain transfers from {}, the owner on record is {}",
                verified.from,
                nft.owner.as_str()
            )));
        }
        nft.add_transfer(
            WalletAddress::new(verified.from.to_checksum_string()),
            WalletAddress::new(verified.to.to_checksum_string()),
            tx_hash.clone(),
        );
        let transfer = match nft.transfers.last_mut() {
            Some(last) => {
                last.transferred_at = now;
                last.clone()
            }
            None => {
                return Err(ServiceError::Internal(
                    "transfer was not recorded".to_string(),
                ));
            }
        };
        self.verified_transfers
            .insert(token.transfer_key(tx_hash.as_str()));
        self.verified_transfers
            .insert(tx_hash.as_str().to_ascii_lowercase());
        Ok(transfer)
    }

    /// [`Self::record_verified_transfer_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::record_verified_transfer_async`].
    pub fn record_verified_transfer(
        &mut self,
        token_id: &str,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<NftTransfer> {
        block_on_scoped(self.record_verified_transfer_async(token_id, tx_hash))?
    }

    /// [`Self::record_verified_token_transfer_async`] for synchronous
    /// callers.
    ///
    /// # Errors
    ///
    /// As [`Self::record_verified_token_transfer_async`].
    pub fn record_verified_token_transfer(
        &mut self,
        token: &NftToken,
        tx_hash: &EthTxHash,
    ) -> ServiceResult<NftTransfer> {
        block_on_scoped(self.record_verified_token_transfer_async(token, tx_hash))?
    }

    /// Records a transfer with typed errors, only after verifying it on
    /// chain. `from` must be the owner on record, the transfer must be the
    /// transfer event of the receipt, and `from` / `to` must be the event's
    /// addresses.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown token or an ambiguous
    /// token id; [`ServiceError::Refused`] when `from` is not the owner on
    /// record; [`ServiceError::NotConfigured`] without an [`EthereumConnection`]; the
    /// errors of [`Self::record_verified_transfer`], and
    /// [`ServiceError::Integrity`] when `from` / `to` differ from the chain.
    pub fn try_transfer_nft(
        &mut self,
        token_id: &str,
        from: WalletAddress,
        to: WalletAddress,
        tx_hash: EthTxHash,
    ) -> ServiceResult<()> {
        let token = self.only_token_with_id(token_id)?;
        self.try_transfer_token(&token, from, to, tx_hash)
    }

    /// [`Self::try_transfer_nft`] for `token`.
    ///
    /// # Errors
    ///
    /// As [`Self::try_transfer_nft`].
    pub fn try_transfer_token(
        &mut self,
        token: &NftToken,
        from: WalletAddress,
        to: WalletAddress,
        tx_hash: EthTxHash,
    ) -> ServiceResult<()> {
        let nft = self.require_nft(token)?;
        if !same_wallet(&nft.owner, &from) {
            return Err(ServiceError::Refused(format!(
                "{} is not the owner on record of {token}",
                from.as_str()
            )));
        }
        self.chain.require("NFT transfer verification")?;
        let verified =
            block_on_scoped(self.verify_token_transfer_on_chain_async(token, &tx_hash))??;
        let claimed_to = wallet_address(&to, "recipient")?;
        if wallet_address(&from, "sender")? != verified.from || claimed_to != verified.to {
            return Err(ServiceError::Integrity(
                "the claimed sender or recipient differs from the transfer on chain".to_string(),
            ));
        }
        self.record_verified_token_transfer(token, &tx_hash)?;
        Ok(())
    }

    /// Records a transfer on the caller's word, without any chain check:
    /// local bookkeeping for a registry that tracks NFTs it cannot verify.
    /// `from` must still be the owner on record; the transfer is never
    /// reported by [`Self::is_token_transfer_verified`].
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown token or an ambiguous
    /// token id;
    /// [`ServiceError::Refused`] when `from` is not the owner on record.
    pub fn record_unverified_transfer(
        &mut self,
        token_id: &str,
        from: WalletAddress,
        to: WalletAddress,
        tx_hash: EthTxHash,
    ) -> ServiceResult<()> {
        let token = self.only_token_with_id(token_id)?;
        self.record_unverified_token_transfer(&token, from, to, tx_hash)
    }

    /// [`Self::record_unverified_transfer`] for `token`.
    ///
    /// # Errors
    ///
    /// As [`Self::record_unverified_transfer`].
    pub fn record_unverified_token_transfer(
        &mut self,
        token: &NftToken,
        from: WalletAddress,
        to: WalletAddress,
        tx_hash: EthTxHash,
    ) -> ServiceResult<()> {
        let now = self.chain.now();
        let nft = self
            .get_nft_mut(token)
            .ok_or_else(|| ServiceError::invalid(format!("unknown NFT: {token}")))?;
        if !same_wallet(&nft.owner, &from) {
            return Err(ServiceError::Refused(format!(
                "{} is not the owner on record of {token}",
                from.as_str()
            )));
        }
        nft.add_transfer(from, to, tx_hash);
        if let Some(last) = nft.transfers.last_mut() {
            last.transferred_at = now;
        }
        Ok(())
    }
}
