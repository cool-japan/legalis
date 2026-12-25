//! Anchoring in an Ethereum chain: the Merkle root in the calldata of a
//! signed transaction (feature `net`).

use super::batch::{ANCHOR_METHOD_ETHEREUM, AnchorBatch, ETHEREUM_SENDER_KEY};
use super::{AnchorConfig, BlockchainAnchor, BlockchainNetwork};
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::secp256k1::{EthereumAddress, Secp256k1SigningKey};
use legalis_net::ethereum::EthereumClient;
use std::fmt;
use std::sync::Arc;

/// Chain id of Ethereum mainnet.
pub const ETHEREUM_MAINNET_CHAIN_ID: u64 = 1;

/// Chain id of the Sepolia test network.
pub const SEPOLIA_CHAIN_ID: u64 = 11_155_111;

/// The chain id `network` requires, `None` for [`BlockchainNetwork::Custom`]
/// (any chain the caller names explicitly).
///
/// # Errors
///
/// [`AuditError::unsupported`] for the Bitcoin networks.
pub(super) fn expected_chain_id(network: BlockchainNetwork) -> AuditResult<Option<u64>> {
    match network {
        BlockchainNetwork::Ethereum => Ok(Some(ETHEREUM_MAINNET_CHAIN_ID)),
        BlockchainNetwork::EthereumTestnet => Ok(Some(SEPOLIA_CHAIN_ID)),
        BlockchainNetwork::Custom => Ok(None),
        other => Err(AuditError::unsupported(format!(
            "Ethereum anchoring on {}",
            other.as_str()
        ))),
    }
}

/// Checks the node's `eth_chainId` against `network` (and against
/// `custom_chain_id` for [`BlockchainNetwork::Custom`]).
pub(super) async fn check_chain(
    client: &EthereumClient,
    network: BlockchainNetwork,
    custom_chain_id: Option<u64>,
) -> AuditResult<u64> {
    let expected = match expected_chain_id(network)? {
        Some(id) => id,
        None => custom_chain_id
            .ok_or_else(|| AuditError::not_configured("chain id of the custom Ethereum network"))?,
    };
    let actual = client.chain_id().await?;
    if actual != expected {
        return Err(AuditError::ExportError(format!(
            "the Ethereum node serves chain {actual}, expected {expected} ({})",
            network.as_str()
        )));
    }
    Ok(actual)
}

/// Anchors the Merkle root of a batch of records in a value-0 Ethereum
/// transaction (`legalis_net::ethereum`: calldata `"LGAN" || 1 || 32 ||
/// root`, EIP-1559, signed with secp256k1, sent with
/// `eth_sendRawTransaction`).
///
/// The node's chain id is checked against the network before anything is
/// signed: 1 for [`BlockchainNetwork::Ethereum`], 11155111 (Sepolia) for
/// [`BlockchainNetwork::EthereumTestnet`], and the id given to
/// [`Self::with_custom_chain_id`] for [`BlockchainNetwork::Custom`]. New
/// anchors carry the transaction hash and 0 confirmations; the block and
/// confirmations come from [`super::AnchorVerifier`].
pub struct EthereumAnchorer {
    client: EthereumClient,
    key: Arc<Secp256k1SigningKey>,
    recipient: Option<EthereumAddress>,
    config: AnchorConfig,
    custom_chain_id: Option<u64>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for EthereumAnchorer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EthereumAnchorer")
            .field("client", &self.client)
            .field("sender", &self.key.ethereum_address().to_checksum_string())
            .field("key", &"REDACTED")
            .field("recipient", &self.recipient)
            .field("config", &self.config)
            .field("custom_chain_id", &self.custom_chain_id)
            .finish()
    }
}

impl EthereumAnchorer {
    /// An anchorer sending from `key`'s account to itself on `network`.
    ///
    /// # Errors
    ///
    /// [`AuditError::unsupported`] for a Bitcoin network.
    pub fn new(
        client: EthereumClient,
        key: Arc<Secp256k1SigningKey>,
        network: BlockchainNetwork,
    ) -> AuditResult<Self> {
        expected_chain_id(network)?;
        Ok(Self {
            client,
            key,
            recipient: None,
            config: AnchorConfig::new(network),
            custom_chain_id: None,
            clock: Arc::new(SystemClock),
        })
    }

    /// Send the transactions to `recipient` instead of the sender itself.
    #[must_use]
    pub fn with_recipient(mut self, recipient: EthereumAddress) -> Self {
        self.recipient = Some(recipient);
        self
    }

    /// The chain id of a [`BlockchainNetwork::Custom`] network.
    #[must_use]
    pub fn with_custom_chain_id(mut self, chain_id: u64) -> Self {
        self.custom_chain_id = Some(chain_id);
        self
    }

    /// The largest number of records per transaction.
    #[must_use]
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        self.config.batch_size = batch_size;
        self
    }

    /// The most the anchor transaction may cost, in wei: gas limit times
    /// the maximum fee per gas. A dearer transaction is refused before it
    /// is signed ([`AnchorConfig::max_fee`]).
    #[must_use]
    pub fn with_max_fee(mut self, max_fee_wei: u64) -> Self {
        self.config.max_fee = Some(max_fee_wei);
        self
    }

    /// The clock that dates new anchors.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The account that sends the anchors.
    #[must_use]
    pub fn sender(&self) -> EthereumAddress {
        self.key.ethereum_address()
    }

    /// Anchors one record.
    ///
    /// # Errors
    ///
    /// As [`Self::anchor_batch`].
    pub async fn anchor(&self, record: &AuditRecord) -> AuditResult<BlockchainAnchor> {
        let mut anchors = self.anchor_batch(std::slice::from_ref(record)).await?;
        anchors
            .pop()
            .ok_or_else(|| AuditError::ExportError("Ethereum: no anchor made".into()))
    }

    /// Anchors `records` with one transaction carrying their Merkle root.
    ///
    /// The transaction is sent once and never retried (a lost answer may
    /// still have put it in the pool): such a failure is
    /// [`AuditError::is_outcome_unknown`].
    ///
    /// # Errors
    ///
    /// The errors of [`AnchorBatch::build`]; [`AuditError::InvalidRecord`]
    /// above the batch size; a chain-id mismatch; a transaction above the
    /// maximum fee ([`Self::with_max_fee`]); node errors.
    pub async fn anchor_batch(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<Vec<BlockchainAnchor>> {
        if records.len() > self.config.batch_size {
            return Err(AuditError::InvalidRecord(format!(
                "{} records exceed the batch size of {}",
                records.len(),
                self.config.batch_size
            )));
        }
        let batch = AnchorBatch::build(records)?;
        check_chain(&self.client, self.config.network, self.custom_chain_id).await?;
        let root = batch.root();
        let data = legalis_net::ethereum::anchor_calldata(&root)?;
        let from = self.key.ethereum_address();
        let tx = self
            .client
            .prepare_transaction(from, Some(self.recipient.unwrap_or(from)), 0, data)
            .await?;
        if let Some(max_fee) = self.config.max_fee {
            let worst = u128::from(tx.gas_limit_value()).saturating_mul(tx.max_fee_per_gas_value());
            if worst > u128::from(max_fee) {
                return Err(AuditError::ExportError(format!(
                    "Ethereum anchor refused: the transaction may cost up to {worst} wei \
                     (gas limit {} at {} wei), above the maximum fee of {max_fee} wei",
                    tx.gas_limit_value(),
                    tx.max_fee_per_gas_value()
                )));
            }
        }
        let signed = tx.sign(&self.key)?;
        let hash = self
            .client
            .send_raw_transaction(&signed)
            .await
            .map_err(|e| match e {
                legalis_net::NetError::Transport {
                    kind: legalis_net::TransportKind::Connect,
                    ..
                } => AuditError::from(e),
                legalis_net::NetError::Transport { .. } | legalis_net::NetError::Timeout { .. } => {
                    AuditError::outcome_unknown(format!("Ethereum anchor transaction: {e}"))
                }
                other => AuditError::from(other),
            })?;
        let extra = [(
            ETHEREUM_SENDER_KEY,
            self.key.ethereum_address().to_checksum_string(),
        )];
        batch.anchors(
            self.config.network,
            self.clock.now(),
            ANCHOR_METHOD_ETHEREUM,
            &hash.to_string(),
            &extra,
        )
    }
}
