//! Ethereum anchoring for [`EthereumAnchorManager`]: put a statute digest on
//! chain and verify a recorded anchor against the chain.
//!
//! The calldata format, sending, receipt waiting and the on-chain check are
//! `legalis_net::ethereum` ([`EthereumClient::anchor`],
//! [`EthereumClient::verify_anchor`]). This module adds what the registry
//! records: the anchor must exist in the manager, its digest must be the one
//! asked about, the node must be on the anchor's network, and the block the
//! chain reports must be the block the record names.
//!
//! [`EthereumClient::anchor`]: legalis_net::ethereum::EthereumClient::anchor
//! [`EthereumClient::verify_anchor`]: legalis_net::ethereum::EthereumClient::verify_anchor

use std::sync::Arc;

use legalis_core::clock::Clock;
use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
use legalis_net::NetError;
use legalis_net::ethereum::{AnchorExpectation, EthereumError, TxHash, VerifiedAnchor};

use super::connection::{EthereumConnection, parse_digest_text};
use super::{EthTxHash, EthereumAnchor, EthereumAnchorManager, EthereumNetwork};
use crate::StatuteEntry;
use crate::error::{ServiceError, ServiceResult};
use crate::runtime::block_on_scoped;

/// An anchor mismatch reported by the node check is an integrity failure.
fn map_anchor_error(err: NetError) -> ServiceError {
    match err.as_ethereum() {
        Some(EthereumError::AnchorMismatch { .. }) => {
            ServiceError::Integrity(format!("Ethereum anchor: {err}"))
        }
        _ => ServiceError::from(err),
    }
}

async fn check_network(
    connection: &EthereumConnection,
    network: EthereumNetwork,
) -> ServiceResult<()> {
    let chain_id = connection.client().chain_id().await?;
    if chain_id != network.chain_id() {
        return Err(ServiceError::Refused(format!(
            "the Ethereum node is on chain {chain_id}, the anchor is for {} (chain {})",
            network.name(),
            network.chain_id()
        )));
    }
    Ok(())
}

impl EthereumAnchorManager {
    /// The manager with the node it anchors on and verifies against.
    pub fn with_connection(self, connection: EthereumConnection) -> Self {
        self.chain.set_connection(connection);
        self
    }

    /// Sets the node it anchors on and verifies against.
    pub fn set_connection(&mut self, connection: EthereumConnection) {
        self.chain.set_connection(connection);
    }

    /// The clock that dates new anchors (default: the system clock).
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        self.chain.set_clock(clock);
        self
    }

    /// Anchors `content_hash` (`sha256:<hex>`, `0x<hex>` or bare hex; 16 to
    /// 64 bytes) for a statute version on the default network: sends a
    /// value-0 transaction from `key`'s account carrying the digest (to
    /// `recipient`, or to itself), waits for its receipt, records the anchor
    /// (transaction hash, block, gas used, recipient as contract address) and
    /// returns it.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a connection;
    /// [`ServiceError::InvalidInput`] for a digest that is not hex or has a
    /// length the anchor format cannot carry; [`ServiceError::Refused`] when
    /// the node is on another chain than the default network;
    /// [`ServiceError::Integrity`] when the transaction reverted; network
    /// errors (a receipt timeout means the outcome is unknown: the
    /// transaction may still be mined, and nothing is recorded).
    pub async fn anchor_async(
        &mut self,
        key: &Secp256k1SigningKey,
        statute_id: &str,
        version: u32,
        content_hash: &str,
        recipient: Option<EthereumAddress>,
    ) -> ServiceResult<EthereumAnchor> {
        let connection = self.chain.require("anchoring")?;
        let digest = parse_digest_text(content_hash)?;
        let network = self.default_network;
        check_network(&connection, network).await?;
        let eth = connection.client();
        let hash = eth.anchor(key, &digest, recipient).await.map_err(|err| {
            // A timeout may have hit the submission itself: the transaction
            // can still be mined, so the outcome is unknown, not a failure.
            if matches!(err, NetError::Timeout { .. }) {
                ServiceError::OutcomeUnknown(format!("anchor submission timed out: {err}"))
            } else {
                map_anchor_error(err)
            }
        })?;
        let receipt = match eth.wait_for_receipt(hash, connection.wait()).await {
            Ok(receipt) => receipt,
            Err(err) => {
                if let Some(EthereumError::TransactionReverted { .. }) = err.as_ethereum() {
                    return Err(ServiceError::Integrity(format!(
                        "anchor transaction {hash} reverted"
                    )));
                }
                return Err(ServiceError::OutcomeUnknown(format!(
                    "anchor transaction {hash} was sent but no receipt arrived: {err}"
                )));
            }
        };
        if !receipt.is_success() {
            return Err(ServiceError::Integrity(format!(
                "anchor transaction {hash} reverted"
            )));
        }
        let mut anchor = EthereumAnchor::new(
            statute_id,
            version,
            content_hash,
            network,
            EthTxHash::new(hash.to_string()),
            receipt.block_number(),
        )
        .with_gas_used(receipt.gas_used());
        if let Some(to) = recipient {
            anchor = anchor.with_contract_address(to.to_checksum_string());
        }
        anchor.anchored_at = self.chain.now();
        self.add_anchor(anchor.clone());
        Ok(anchor)
    }

    /// [`Self::anchor_async`] for synchronous callers.
    ///
    /// # Errors
    ///
    /// As [`Self::anchor_async`].
    pub fn anchor(
        &mut self,
        key: &Secp256k1SigningKey,
        statute_id: &str,
        version: u32,
        content_hash: &str,
        recipient: Option<EthereumAddress>,
    ) -> ServiceResult<EthereumAnchor> {
        block_on_scoped(self.anchor_async(key, statute_id, version, content_hash, recipient))?
    }

    /// Anchors the canonical content digest of `entry`'s statute
    /// ([`crate::crypto_contexts::statute_content_digest`]) for its id and
    /// version.
    ///
    /// # Errors
    ///
    /// As [`Self::anchor`], and [`ServiceError::InvalidInput`] when the
    /// statute has no canonical digest.
    pub fn anchor_entry(
        &mut self,
        key: &Secp256k1SigningKey,
        entry: &StatuteEntry,
    ) -> ServiceResult<EthereumAnchor> {
        let digest = crate::crypto_contexts::statute_content_digest(entry)?;
        self.anchor(
            key,
            &entry.statute.id,
            entry.version,
            &digest.to_string(),
            None,
        )
    }

    /// Verifies against the chain that the recorded anchor of a statute
    /// version carries `content_hash`: the record exists and holds this
    /// digest; the node is on the anchor's network; the recorded transaction
    /// is mined with success, carries exactly this digest in anchor calldata
    /// and has the configured confirmations; the recipient is the recorded
    /// contract address (when one is recorded); the block is the recorded
    /// one. `expect` adds requirements (the sender, more confirmations).
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] without a connection;
    /// [`ServiceError::InvalidInput`] for unparsable digests or hashes;
    /// [`ServiceError::Integrity`] when no anchor is recorded or any check
    /// fails; [`ServiceError::Refused`] for a node on another chain; network
    /// errors.
    pub async fn verify_anchor_on_chain_async(
        &self,
        statute_id: &str,
        version: u32,
        content_hash: &str,
        expect: Option<AnchorExpectation>,
    ) -> ServiceResult<VerifiedAnchor> {
        let anchor = self.get_anchor(statute_id, version).ok_or_else(|| {
            ServiceError::Integrity(format!(
                "no anchor is recorded for {statute_id} version {version}"
            ))
        })?;
        let asked = parse_digest_text(content_hash)?;
        let recorded = parse_digest_text(&anchor.content_hash)?;
        if asked != recorded {
            return Err(ServiceError::Integrity(format!(
                "the recorded anchor of {statute_id} version {version} is for another digest"
            )));
        }
        let connection = self.chain.require("anchor verification")?;
        check_network(&connection, anchor.network).await?;
        let hash: TxHash = anchor.tx_hash.as_str().parse()?;
        let mut expectation = expect.unwrap_or_default();
        if expectation.min_confirmations_value() < connection.min_confirmations_value() {
            expectation = expectation.min_confirmations(connection.min_confirmations_value());
        }
        if let Some(address) = &anchor.contract_address {
            let recipient: EthereumAddress = address.parse().map_err(|err| {
                ServiceError::invalid(format!("recorded contract address {address:?}: {err}"))
            })?;
            expectation = expectation.recipient(recipient);
        }
        let verified = connection
            .client()
            .verify_anchor(hash, &asked, &expectation)
            .await
            .map_err(map_anchor_error)?;
        if verified.block_number() != anchor.block_number {
            return Err(ServiceError::Integrity(format!(
                "the anchor was mined in block {}, the record says {}",
                verified.block_number(),
                anchor.block_number
            )));
        }
        Ok(verified)
    }

    /// [`Self::verify_anchor_on_chain_async`] for synchronous callers, with
    /// the default expectation.
    ///
    /// # Errors
    ///
    /// As [`Self::verify_anchor_on_chain_async`].
    pub fn try_verify_anchor(
        &self,
        statute_id: &str,
        version: u32,
        content_hash: &str,
    ) -> ServiceResult<VerifiedAnchor> {
        block_on_scoped(self.verify_anchor_on_chain_async(statute_id, version, content_hash, None))?
    }

    /// Whether the local record of a statute version names `content_hash`
    /// (the 0.1.6 meaning of [`Self::verify_anchor`]; nothing is checked on
    /// chain).
    pub fn matches_local_record(&self, statute_id: &str, version: u32, content_hash: &str) -> bool {
        self.get_anchor(statute_id, version)
            .map(|anchor| anchor.content_hash == content_hash)
            .unwrap_or(false)
    }
}
