//! Blockchain anchoring of audit records.
//!
//! An anchor commits a batch of records to a public chain:
//!
//! 1. [`AnchorBatch`] builds an RFC 6962 Merkle tree (SHA-256) over the
//!    records' leaves ([`anchor_leaf_hash`]: record id and record hash under
//!    the domain [`crate::contexts::BLOCKCHAIN_ANCHOR_LEAF_DOMAIN`]) and gives
//!    every record an inclusion proof.
//! 2. The root is anchored once: in Bitcoin through OpenTimestamps
//!    calendars ([`OtsAnchorer`], feature `opentimestamps`) or in the
//!    calldata of an Ethereum transaction ([`EthereumAnchorer`], feature
//!    `net`).
//! 3. [`AnchorVerifier`] checks an anchor for a record: the record binding
//!    locally ([`BlockchainAnchor::check_binding`]), then the root on the
//!    chain. See its documentation for what the chain sources are trusted
//!    for.
//!
//! The per-record data (format version, method, inclusion proof, `.ots`
//! proof, Ethereum sender) is stored in [`BlockchainAnchor::metadata`]
//! under the keys of [`batch`] (`legalis.anchor.*`), so serialised anchors
//! keep their 0.1.6 shape. Anchors made by 0.1.6 carry a fabricated
//! transaction hash and no proof; every check refuses them.
//!
//! [`SimpleBlockchainAnchorer`] does not contact any chain: its anchors are
//! not anchored (empty transaction hash, 0 confirmations).

pub mod batch;
#[cfg(feature = "net")]
mod ethereum;
#[cfg(feature = "opentimestamps")]
mod ots;
#[cfg(test)]
mod tests;
mod verify;

pub use batch::{AnchorBatch, anchor_leaf_hash};
#[cfg(feature = "net")]
pub use ethereum::{ETHEREUM_MAINNET_CHAIN_ID, EthereumAnchorer, SEPOLIA_CHAIN_ID};
#[cfg(feature = "opentimestamps")]
pub use ots::{OtsAnchorer, OtsUpgrade};
pub use verify::{AnchorConfirmation, AnchorStatus, AnchorVerifier};

use crate::{AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Supported blockchain networks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BlockchainNetwork {
    /// Bitcoin mainnet
    Bitcoin,
    /// Bitcoin testnet
    BitcoinTestnet,
    /// Ethereum mainnet
    Ethereum,
    /// Ethereum testnet (Sepolia)
    EthereumTestnet,
    /// Custom/private blockchain
    Custom,
}

impl BlockchainNetwork {
    /// Gets the network name as a string.
    pub fn as_str(&self) -> &'static str {
        match self {
            BlockchainNetwork::Bitcoin => "bitcoin",
            BlockchainNetwork::BitcoinTestnet => "bitcoin-testnet",
            BlockchainNetwork::Ethereum => "ethereum",
            BlockchainNetwork::EthereumTestnet => "ethereum-testnet",
            BlockchainNetwork::Custom => "custom",
        }
    }
}

/// A blockchain anchor for an audit record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockchainAnchor {
    /// Unique identifier for this anchor
    pub id: Uuid,
    /// Record ID being anchored
    pub record_id: Uuid,
    /// Blockchain network
    pub network: BlockchainNetwork,
    /// Transaction hash on the blockchain
    pub transaction_hash: String,
    /// Block number where the transaction was included
    pub block_number: Option<u64>,
    /// Block hash where the transaction was included
    pub block_hash: Option<String>,
    /// Timestamp when the anchor was created
    pub timestamp: DateTime<Utc>,
    /// Hash of the record that was anchored
    pub record_hash: String,
    /// Merkle root if multiple records were batched
    pub merkle_root: Option<String>,
    /// Number of confirmations
    pub confirmations: u32,
    /// Transaction fee paid (in smallest unit)
    pub fee: Option<u64>,
    /// Additional metadata
    pub metadata: HashMap<String, String>,
}

impl BlockchainAnchor {
    /// Creates a new blockchain anchor.
    pub fn new(
        record_id: Uuid,
        network: BlockchainNetwork,
        transaction_hash: String,
        record_hash: String,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            record_id,
            network,
            transaction_hash,
            block_number: None,
            block_hash: None,
            timestamp: Utc::now(),
            record_hash,
            merkle_root: None,
            confirmations: 0,
            fee: None,
            metadata: HashMap::new(),
        }
    }

    /// Sets the block information.
    pub fn with_block(mut self, block_number: u64, block_hash: String) -> Self {
        self.block_number = Some(block_number);
        self.block_hash = Some(block_hash);
        self
    }

    /// Sets the Merkle root for batch anchoring.
    pub fn with_merkle_root(mut self, merkle_root: String) -> Self {
        self.merkle_root = Some(merkle_root);
        self
    }

    /// Sets the number of confirmations.
    pub fn with_confirmations(mut self, confirmations: u32) -> Self {
        self.confirmations = confirmations;
        self
    }

    /// Sets the transaction fee.
    pub fn with_fee(mut self, fee: u64) -> Self {
        self.fee = Some(fee);
        self
    }

    /// Adds metadata to the anchor.
    pub fn with_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }

    /// Whether the anchor *states* a block and at least `min_confirmations`
    /// confirmations. Anyone can write that into an anchor: it says nothing
    /// about the chain.
    #[deprecated(
        since = "0.1.7",
        note = "believes what the anchor says; use AnchorVerifier::verify, or AnchorRegistry::verify_anchors with is_record_anchored"
    )]
    pub fn is_confirmed(&self, min_confirmations: u32) -> bool {
        self.block_number.is_some()
            && self.confirmations > 0
            && self.confirmations >= min_confirmations
    }

    /// Checks the local binding of this anchor to `record` only
    /// ([`Self::check_binding`]: record id and hash, the record's own hash,
    /// the inclusion proof to the anchored root). It does not contact the
    /// chain, so `true` does not mean the record is on a chain; 0.1.6
    /// accepted any anchor with the record's hash and a non-empty
    /// transaction hash, including fabricated ones, which are now refused.
    #[deprecated(
        since = "0.1.7",
        note = "checks only the record binding; use check_binding, and AnchorVerifier::verify for the chain"
    )]
    pub fn verify(&self, record: &AuditRecord) -> bool {
        self.check_binding(record).is_ok()
    }

    /// Gets the blockchain explorer URL for this transaction.
    pub fn explorer_url(&self) -> String {
        match self.network {
            BlockchainNetwork::Bitcoin => {
                format!("https://blockchain.info/tx/{}", self.transaction_hash)
            }
            BlockchainNetwork::BitcoinTestnet => {
                format!(
                    "https://blockstream.info/testnet/tx/{}",
                    self.transaction_hash
                )
            }
            BlockchainNetwork::Ethereum => {
                format!("https://etherscan.io/tx/{}", self.transaction_hash)
            }
            BlockchainNetwork::EthereumTestnet => {
                format!("https://sepolia.etherscan.io/tx/{}", self.transaction_hash)
            }
            BlockchainNetwork::Custom => {
                format!("tx:{}", self.transaction_hash)
            }
        }
    }
}

/// Registry of blockchain anchors for audit records.
///
/// The confirmations written in an anchor are not believed: an anchor counts
/// as confirmed only after [`AnchorRegistry::verify_anchors`] has found it on
/// its chain. The registry does not serialise that knowledge, so a registry
/// read from a file has no confirmed anchors until they are verified again.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnchorRegistry {
    /// Anchors indexed by record ID
    anchors: HashMap<Uuid, Vec<BlockchainAnchor>>,
    /// Confirmations found by a verifier, by the digest of the whole anchor.
    #[serde(skip)]
    verified: HashMap<[u8; 32], u64>,
}

/// The digest of every field of an anchor.
fn anchor_digest(anchor: &BlockchainAnchor) -> AuditResult<[u8; 32]> {
    legalis_crypto::canonical::canonical_digest(crate::contexts::ANCHOR_STATE_DOMAIN, anchor)
        .map(|d| d.into_bytes())
        .map_err(|e| crate::AuditError::InvalidRecord(format!("the anchor cannot be hashed: {e}")))
}

impl AnchorRegistry {
    /// Creates a new anchor registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a blockchain anchor to the registry.
    pub fn add_anchor(&mut self, anchor: BlockchainAnchor) {
        self.anchors
            .entry(anchor.record_id)
            .or_default()
            .push(anchor);
    }

    /// Gets all anchors for a specific record.
    pub fn get_anchors(&self, record_id: Uuid) -> Vec<&BlockchainAnchor> {
        self.anchors
            .get(&record_id)
            .map(|anchors| anchors.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all anchors for a specific network.
    pub fn get_network_anchors(&self, network: BlockchainNetwork) -> Vec<&BlockchainAnchor> {
        self.anchors
            .values()
            .flatten()
            .filter(|anchor| anchor.network == network)
            .collect()
    }

    /// Whether every anchor of `record` is bound to it
    /// ([`BlockchainAnchor::check_binding`]; no chain is contacted). `true`
    /// for a record without anchors (nothing contradicts it); use
    /// [`Self::try_verify_record`] to tell the cases apart.
    pub fn verify_record(&self, record: &AuditRecord) -> bool {
        self.try_verify_record(record).is_ok()
    }

    /// Checks the binding of every anchor of `record` and returns how many
    /// were checked (0 when the record has no anchor).
    ///
    /// # Errors
    ///
    /// The first error of [`BlockchainAnchor::check_binding`].
    pub fn try_verify_record(&self, record: &AuditRecord) -> AuditResult<usize> {
        let anchors = self.get_anchors(record.id);
        for anchor in &anchors {
            anchor.check_binding(record)?;
        }
        Ok(anchors.len())
    }

    /// Gets the total number of anchors.
    pub fn anchor_count(&self) -> usize {
        self.anchors.values().map(|v| v.len()).sum()
    }

    /// Verifies every anchor of `record` on its chain
    /// ([`AnchorVerifier::confirm`]), writes the block and the confirmations
    /// into the confirmed ones, and remembers them for
    /// [`Self::is_record_anchored`] and [`Self::confirmed_anchor_count`].
    /// Returns one status per anchor, in the order of [`Self::get_anchors`].
    ///
    /// # Errors
    ///
    /// The first error of [`AnchorVerifier::verify`]. The failed anchor and
    /// those after it do not count as confirmed then.
    pub async fn verify_anchors(
        &mut self,
        verifier: &AnchorVerifier,
        record: &AuditRecord,
    ) -> AuditResult<Vec<AnchorStatus>> {
        let Some(anchors) = self.anchors.get_mut(&record.id) else {
            return Ok(Vec::new());
        };
        for anchor in anchors.iter() {
            self.verified.remove(&anchor_digest(anchor)?);
        }
        let mut statuses = Vec::with_capacity(anchors.len());
        for anchor in anchors {
            let status = verifier.confirm(anchor, record).await?;
            if let AnchorStatus::Confirmed(c) = &status {
                // The including block is one confirmation when the source
                // gives no number.
                self.verified
                    .insert(anchor_digest(anchor)?, c.confirmations.unwrap_or(1).max(1));
            }
            statuses.push(status);
        }
        Ok(statuses)
    }

    /// The confirmations found by [`Self::verify_anchors`]; `None` for an
    /// anchor that was not verified.
    fn verified_confirmations(&self, anchor: &BlockchainAnchor) -> Option<u64> {
        self.verified.get(&anchor_digest(anchor).ok()?).copied()
    }

    fn is_verified(&self, anchor: &BlockchainAnchor, min_confirmations: u32) -> bool {
        self.verified_confirmations(anchor)
            .is_some_and(|n| n >= u64::from(min_confirmations))
    }

    /// The number of anchors that [`Self::verify_anchors`] has found on their
    /// chain with at least `min_confirmations` confirmations.
    pub fn confirmed_anchor_count(&self, min_confirmations: u32) -> usize {
        self.anchors
            .values()
            .flatten()
            .filter(|a| self.is_verified(a, min_confirmations))
            .count()
    }

    /// Whether [`Self::verify_anchors`] has found an anchor of the record on
    /// its chain with at least `min_confirmations` confirmations (as of that
    /// call).
    pub fn is_record_anchored(&self, record_id: Uuid, min_confirmations: u32) -> bool {
        self.anchors.get(&record_id).is_some_and(|anchors| {
            anchors
                .iter()
                .any(|a| self.is_verified(a, min_confirmations))
        })
    }
}

/// Configuration for blockchain anchoring.
#[derive(Debug, Clone)]
pub struct AnchorConfig {
    /// Blockchain network to use
    pub network: BlockchainNetwork,
    /// Batch size for anchoring multiple records
    pub batch_size: usize,
    /// Minimum confirmations required. Kept for 0.1.6 compatibility: no
    /// anchorer reads it, and a verifier's depth is set with
    /// [`AnchorVerifier::with_min_confirmations`].
    pub min_confirmations: u32,
    /// Maximum fee willing to pay, in the smallest unit. Enforced by
    /// [`EthereumAnchorer`] (wei: gas limit times maximum fee per gas,
    /// checked before signing). OpenTimestamps submission is free, so
    /// [`OtsAnchorer`] has no fee to limit.
    pub max_fee: Option<u64>,
}

impl Default for AnchorConfig {
    fn default() -> Self {
        Self {
            network: BlockchainNetwork::Bitcoin,
            batch_size: 100,
            min_confirmations: 6,
            max_fee: None,
        }
    }
}

impl AnchorConfig {
    /// Creates a new anchor configuration.
    pub fn new(network: BlockchainNetwork) -> Self {
        Self {
            network,
            ..Default::default()
        }
    }

    /// Sets the batch size.
    pub fn with_batch_size(mut self, size: usize) -> Self {
        self.batch_size = size;
        self
    }

    /// Sets the minimum confirmations.
    pub fn with_min_confirmations(mut self, confirmations: u32) -> Self {
        self.min_confirmations = confirmations;
        self
    }

    /// Sets the maximum fee.
    pub fn with_max_fee(mut self, fee: u64) -> Self {
        self.max_fee = Some(fee);
        self
    }
}

/// Prepares anchors without contacting any chain.
///
/// 0.1.6 returned a fabricated transaction hash (a 64-bit polynomial hash
/// of the record) with the configured confirmations, so its anchors looked
/// confirmed. The anchors it returns now are not anchored: empty
/// transaction hash, 0 confirmations, method `none`, but with a real
/// Merkle root and inclusion proof. Submit roots with [`OtsAnchorer`] or
/// [`EthereumAnchorer`].
pub struct SimpleBlockchainAnchorer {
    config: AnchorConfig,
}

impl SimpleBlockchainAnchorer {
    /// Creates a new simple anchorer.
    pub fn new(config: AnchorConfig) -> Self {
        Self { config }
    }

    /// An unsubmitted anchor for `record` (see the type documentation). A
    /// record whose hash does not verify gets an anchor without root or
    /// proof, which every check refuses.
    #[deprecated(
        since = "0.1.7",
        note = "does not anchor anything; use try_prepare_batch, then OtsAnchorer or EthereumAnchorer"
    )]
    pub fn anchor(&self, record: &AuditRecord) -> BlockchainAnchor {
        self.try_prepare_batch(std::slice::from_ref(record))
            .ok()
            .and_then(|mut anchors| anchors.pop())
            .unwrap_or_else(|| self.unprovable(record))
    }

    /// Unsubmitted anchors for `records`, sharing one Merkle root (see the
    /// type documentation). When the batch cannot be built (no records, a
    /// record that does not verify, a repeated id, more than the batch
    /// size), every anchor lacks root and proof.
    #[deprecated(
        since = "0.1.7",
        note = "does not anchor anything; use try_prepare_batch, then OtsAnchorer or EthereumAnchorer"
    )]
    pub fn anchor_batch(&self, records: &[AuditRecord]) -> Vec<BlockchainAnchor> {
        self.try_prepare_batch(records)
            .unwrap_or_else(|_| records.iter().map(|r| self.unprovable(r)).collect())
    }

    /// Unsubmitted anchors for `records` with their Merkle root and
    /// inclusion proofs ([`AnchorBatch`]), dated now.
    ///
    /// # Errors
    ///
    /// The errors of [`AnchorBatch::build`], and
    /// [`crate::AuditError::InvalidRecord`] above the configured batch size.
    pub fn try_prepare_batch(&self, records: &[AuditRecord]) -> AuditResult<Vec<BlockchainAnchor>> {
        self.try_prepare_batch_at(records, Utc::now())
    }

    /// [`Self::try_prepare_batch`] dated `now`.
    ///
    /// # Errors
    ///
    /// As [`Self::try_prepare_batch`].
    pub fn try_prepare_batch_at(
        &self,
        records: &[AuditRecord],
        now: DateTime<Utc>,
    ) -> AuditResult<Vec<BlockchainAnchor>> {
        if records.len() > self.config.batch_size {
            return Err(crate::AuditError::InvalidRecord(format!(
                "{} records exceed the batch size of {}",
                records.len(),
                self.config.batch_size
            )));
        }
        AnchorBatch::build(records)?.unsubmitted_anchors(self.config.network, now)
    }

    fn unprovable(&self, record: &AuditRecord) -> BlockchainAnchor {
        BlockchainAnchor::new(
            record.id,
            self.config.network,
            String::new(),
            record.record_hash.clone(),
        )
        .with_metadata(
            batch::ANCHOR_METHOD_KEY.into(),
            batch::ANCHOR_METHOD_NONE.into(),
        )
    }
}
