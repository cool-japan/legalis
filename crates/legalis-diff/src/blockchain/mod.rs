//! Blockchain and distributed-ledger primitives for statute diffs (v0.5.4).
//!
//! This module records statute diffs onto an append-only, cryptographically
//! linked ledger and layers higher-level distributed-ledger features on top of
//! it. These parts run in this process and call no network:
//!
//! - [`ledger`] — an immutable, Merkle-anchored block-chain of [`crate::StatuteDiff`]
//!   records with proof-of-work sealing, chain validation and inclusion proofs.
//! - [`contract`] — a deterministic, gas-metered smart-contract engine that
//!   triggers automated workflows when diffs are recorded.
//! - [`consensus`] — leader election (proof-of-authority, weighted
//!   proof-of-stake) and a tally of the signed votes of a validator set on a
//!   diff. It counts the votes that are brought to it; it is no network
//!   protocol.
//! - [`review`] — the review of a diff by a fixed set of approvers, who sign.
//! - [`token`] — an integer-exact token ledger with metered, pay-per-call
//!   pricing for paid API access; the owner of an account signs what is spent.
//! - [`nft`] — ERC-721-style non-fungible tokens that uniquely tokenise
//!   important diffs together with their provenance history; the owner of a
//!   token signs its transfer.
//! - [`authorization`] — signatures with which the owner of an address agrees
//!   to an operation.
//!
//! # Evidence outside this process
//!
//! A ledger, and an anchor kept by [`InMemoryAnchor`] or [`FileAnchor`], can be
//! made anew by whoever runs this process. [`anchoring`] records a hash where
//! that is not possible, behind the same [`ChainAnchor`] trait: on an Ethereum
//! chain, at an RFC 3161 time-stamp authority, and in Bitcoin through
//! OpenTimestamps. `content_address` (feature `ipfs`) stores diffs on IPFS.
//!
//! # Example
//!
//! ```
//! use legalis_core::{Statute, Effect, EffectType};
//! use legalis_diff::diff;
//! use legalis_diff::blockchain::{DiffLedger, record_diff};
//!
//! let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
//! let mut new = old.clone();
//! new.effect = Effect::new(EffectType::Revoke, "Revoked");
//! let d = diff(&old, &new).unwrap();
//!
//! let mut ledger = DiffLedger::new(2);
//! record_diff(&mut ledger, &d, "registrar").unwrap();
//! ledger.seal_pending().unwrap();
//! assert!(ledger.validate().is_ok());
//! ```

pub(crate) use crate::hashing::{sha256_hex, sha256_parts};
use crate::runtime::unix_seconds;
use crate::{DiffError, DiffResult};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

pub mod anchoring;
pub mod authorization;
pub mod consensus;
#[cfg(feature = "ipfs")]
pub mod content_address;
pub mod contract;
pub mod ledger;
pub mod nft;
pub mod review;
pub mod token;

pub use consensus::{
    ConsensusEngine, ConsensusOutcome, ConsensusStatus, Equivocation, Proposal, ProposalTally,
    SelectionMethod, SignedVote, Validator, Vote, VoteChoice,
};
pub use contract::{
    Action, Clause, ContractEngine, ContractEvent, ContractReceipt, EventKind, LegalWorkflow,
    SmartContract, Trigger, WorkflowState, WorkflowStep,
};
pub use ledger::{Block, DiffLedger, DiffRecord, MerkleProof, MerkleTree, record_diff};
pub use nft::{
    DiffNft, NftAttribute, NftMetadata, NftOperation, NftProof, NftRegistry, NftRequest,
    ProvenanceEntry, SignedNftOperation, is_mint_worthy,
};
pub use review::{Approval, ApprovalRequest, ReviewWorkflow};
pub use token::{
    ApiOperation, PricingTable, SignedTransaction, TokenLedger, TokenOperation, TokenTransaction,
    UsageReport,
};

/// Current UNIX timestamp in seconds, saturating to `0` before the epoch.
///
/// Kept panic-free so ledger construction never aborts on a misconfigured
/// system clock.
pub(crate) fn current_timestamp() -> u64 {
    unix_seconds(&SystemClock)
}

/// A ledger address: a short, deterministic identifier derived from an owner
/// key or label.
///
/// Addresses are the canonical way to identify wallets ([`token`]) and NFT
/// owners ([`nft`]). They are derived by hashing the source material, so two
/// callers that start from the same public key obtain the same address. What an
/// address holds can be spent only if it is the one of a public key
/// ([`authorization::address_of`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Address(String);

impl Address {
    /// Derives an address from arbitrary key material (e.g. a public key).
    ///
    /// The address is `0x` followed by the first 20 bytes (40 hex chars) of the
    /// SHA-256 of the material, mirroring the 20-byte address convention used
    /// by account-based chains.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_diff::blockchain::Address;
    ///
    /// let a = Address::from_key(b"alice-public-key");
    /// let b = Address::from_key(b"alice-public-key");
    /// assert_eq!(a, b);
    /// assert!(a.as_str().starts_with("0x"));
    /// ```
    pub fn from_key(material: &[u8]) -> Self {
        let digest = sha256_hex(material);
        Self(format!("0x{}", &digest[..40]))
    }

    /// Wraps an already-formatted address string verbatim.
    ///
    /// Useful for well-known labels such as the mint/treasury account.
    pub fn from_label(label: impl Into<String>) -> Self {
        Self(label.into())
    }

    /// Returns the address as a string slice.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for Address {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// A receipt returned after anchoring a payload hash to an external ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorReceipt {
    /// The hash that was anchored.
    pub payload_hash: String,
    /// Identifier of the anchoring operation: the transaction, token or block
    /// of an external anchor, a hash made here for a local one.
    pub anchor_id: String,
    /// Block height or, where there are no blocks, the order of anchoring.
    pub height: u64,
    /// UNIX timestamp (seconds); each anchor says of what.
    pub timestamp: u64,
    /// Human-readable network label.
    pub network: String,
}

/// Abstraction over a ledger that statute-diff hashes can be anchored to.
///
/// [`InMemoryAnchor`] and [`FileAnchor`] keep the receipts in this process;
/// the anchors of [`anchoring`] obtain them from outside.
pub trait ChainAnchor {
    /// Anchors a payload hash, returning a receipt. Anchoring the same hash
    /// twice returns the original receipt (idempotent).
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt>;

    /// Returns `true` if the payload hash has been anchored.
    fn is_anchored(&self, payload_hash: &str) -> bool;

    /// Returns the receipt for an anchored payload hash, if present.
    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt>;

    /// Human-readable network label for this anchor.
    fn network(&self) -> &str;
}

/// An in-memory [`ChainAnchor`] backend.
///
/// Anchored hashes and their receipts are held in memory; nothing is persisted,
/// and the receipts prove nothing to anyone else.
#[derive(Debug, Clone)]
pub struct InMemoryAnchor {
    book: ReceiptBook,
}

/// The receipts of a local anchor.
#[derive(Debug, Clone)]
struct ReceiptBook {
    network: String,
    next_height: u64,
    receipts: HashMap<String, AnchorReceipt>,
    clock: Arc<dyn Clock>,
}

impl ReceiptBook {
    fn new(network: String) -> Self {
        Self {
            network,
            next_height: 0,
            receipts: HashMap::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// The receipt a payload has or would get.
    fn draft(&self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        if payload_hash.is_empty() {
            return Err(DiffError::InvalidTransaction(
                "cannot anchor an empty payload hash".to_string(),
            ));
        }
        if let Some(existing) = self.receipts.get(payload_hash) {
            return Ok(existing.clone());
        }
        let height = self.next_height;
        Ok(AnchorReceipt {
            payload_hash: payload_hash.to_string(),
            anchor_id: sha256_parts(&[payload_hash.as_bytes(), &height.to_le_bytes()]),
            height,
            timestamp: unix_seconds(self.clock.as_ref()),
            network: self.network.clone(),
        })
    }

    fn enter(&mut self, receipt: &AnchorReceipt) {
        self.next_height = self.next_height.max(receipt.height.saturating_add(1));
        self.receipts
            .insert(receipt.payload_hash.clone(), receipt.clone());
    }
}

impl InMemoryAnchor {
    /// Creates a new in-memory anchor with the given network label.
    pub fn new(network: impl Into<String>) -> Self {
        Self {
            book: ReceiptBook::new(network.into()),
        }
    }

    /// Takes the time of the receipts from a clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.book.clock = clock;
        self
    }

    /// Number of distinct payloads anchored so far.
    pub fn len(&self) -> usize {
        self.book.receipts.len()
    }

    /// Returns `true` if nothing has been anchored yet.
    pub fn is_empty(&self) -> bool {
        self.book.receipts.is_empty()
    }
}

impl Default for InMemoryAnchor {
    fn default() -> Self {
        Self::new("in-memory")
    }
}

impl ChainAnchor for InMemoryAnchor {
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        let receipt = self.book.draft(payload_hash)?;
        self.book.enter(&receipt);
        Ok(receipt)
    }

    fn is_anchored(&self, payload_hash: &str) -> bool {
        self.book.receipts.contains_key(payload_hash)
    }

    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt> {
        self.book.receipts.get(payload_hash).cloned()
    }

    fn network(&self) -> &str {
        &self.book.network
    }
}

/// A file-backed [`ChainAnchor`] backend.
///
/// Receipts are persisted as a JSON document at the configured path, so anchors
/// survive across process restarts. Each [`FileAnchor::anchor`] call writes
/// the whole document to a new file next to it and renames that into place, so
/// a crash leaves the old or the new document. When writing fails, the payload
/// is not anchored. Only one process may use a file at a time. Whoever can
/// write the file can change the receipts.
#[derive(Debug, Clone)]
pub struct FileAnchor {
    path: PathBuf,
    book: ReceiptBook,
}

impl FileAnchor {
    /// Opens (or creates) a file-backed anchor at `path`, loading any existing
    /// receipts.
    ///
    /// # Errors
    ///
    /// Returns [`DiffError::SerializationError`] if an existing file cannot be
    /// read or parsed.
    pub fn open(network: impl Into<String>, path: impl Into<PathBuf>) -> DiffResult<Self> {
        let path = path.into();
        let mut book = ReceiptBook::new(network.into());
        match std::fs::read(&path) {
            Ok(bytes) => {
                let receipts: HashMap<String, AnchorReceipt> = serde_json::from_slice(&bytes)
                    .map_err(|e| {
                        DiffError::SerializationError(format!("failed to parse anchor file: {}", e))
                    })?;
                for (payload_hash, receipt) in &receipts {
                    if *payload_hash != receipt.payload_hash {
                        return Err(DiffError::SerializationError(format!(
                            "the anchor file has the receipt of {} under {payload_hash}",
                            receipt.payload_hash
                        )));
                    }
                    book.enter(receipt);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(DiffError::SerializationError(format!(
                    "failed to read anchor file: {}",
                    e
                )));
            }
        }
        Ok(Self { path, book })
    }

    /// Takes the time of the receipts from a clock.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.book.clock = clock;
        self
    }

    fn persist(&self, book: &ReceiptBook) -> DiffResult<()> {
        let bytes = serde_json::to_vec_pretty(&book.receipts).map_err(|e| {
            DiffError::SerializationError(format!("failed to serialize anchor file: {}", e))
        })?;
        crate::files::replace(&self.path, &bytes).map_err(|e| {
            DiffError::SerializationError(format!("failed to write anchor file: {}", e))
        })
    }

    /// Number of distinct payloads anchored so far.
    pub fn len(&self) -> usize {
        self.book.receipts.len()
    }

    /// Returns `true` if nothing has been anchored yet.
    pub fn is_empty(&self) -> bool {
        self.book.receipts.is_empty()
    }
}

impl ChainAnchor for FileAnchor {
    fn anchor(&mut self, payload_hash: &str) -> DiffResult<AnchorReceipt> {
        let receipt = self.book.draft(payload_hash)?;
        if !self.is_anchored(payload_hash) {
            let mut book = self.book.clone();
            book.enter(&receipt);
            self.persist(&book)?;
            self.book = book;
        }
        Ok(receipt)
    }

    fn is_anchored(&self, payload_hash: &str) -> bool {
        self.book.receipts.contains_key(payload_hash)
    }

    fn receipt(&self, payload_hash: &str) -> Option<AnchorReceipt> {
        self.book.receipts.get(payload_hash).cloned()
    }

    fn network(&self) -> &str {
        &self.book.network
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sha256_hex_is_deterministic_and_hex() {
        let a = sha256_hex(b"legalis");
        let b = sha256_hex(b"legalis");
        assert_eq!(a, b);
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn test_sha256_parts_domain_separation() {
        let x = sha256_parts(&[b"ab", b"c"]);
        let y = sha256_parts(&[b"a", b"bc"]);
        assert_ne!(x, y);
    }

    #[test]
    fn test_address_from_key_deterministic() {
        let a = Address::from_key(b"alice");
        let b = Address::from_key(b"alice");
        let c = Address::from_key(b"bob");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert!(a.as_str().starts_with("0x"));
        assert_eq!(a.as_str().len(), 42);
    }

    #[test]
    fn test_address_label_and_display() {
        let treasury = Address::from_label("treasury");
        assert_eq!(treasury.as_str(), "treasury");
        assert_eq!(format!("{}", treasury), "treasury");
    }

    #[test]
    fn test_in_memory_anchor_idempotent() {
        let mut anchor = InMemoryAnchor::new("test-net");
        assert!(anchor.is_empty());
        let r1 = anchor.anchor("deadbeef").unwrap();
        let r2 = anchor.anchor("deadbeef").unwrap();
        assert_eq!(r1, r2);
        assert_eq!(anchor.len(), 1);
        assert!(anchor.is_anchored("deadbeef"));
        assert_eq!(anchor.network(), "test-net");
    }

    #[test]
    fn test_in_memory_anchor_distinct_heights() {
        let mut anchor = InMemoryAnchor::default();
        let r1 = anchor.anchor("aaaa").unwrap();
        let r2 = anchor.anchor("bbbb").unwrap();
        assert_ne!(r1.height, r2.height);
        assert_ne!(r1.anchor_id, r2.anchor_id);
        assert_eq!(anchor.receipt("aaaa").unwrap(), r1);
    }

    #[test]
    fn test_in_memory_anchor_rejects_empty() {
        let mut anchor = InMemoryAnchor::default();
        assert!(anchor.anchor("").is_err());
    }

    #[test]
    fn test_file_anchor_persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anchors.json");
        {
            let mut anchor = FileAnchor::open("file-net", &path).unwrap();
            anchor.anchor("hash-one").unwrap();
            anchor.anchor("hash-two").unwrap();
            assert_eq!(anchor.len(), 2);
        }
        // Reopen: receipts should be reloaded and the height counter continue.
        let mut reopened = FileAnchor::open("file-net", &path).unwrap();
        assert!(reopened.is_anchored("hash-one"));
        assert!(reopened.is_anchored("hash-two"));
        let r = reopened.anchor("hash-three").unwrap();
        assert_eq!(r.height, 2);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_receipt_that_was_not_written_does_not_exist() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing").join("anchors.json");
        let mut anchor = FileAnchor::open("file-net", &path).unwrap();
        assert!(anchor.anchor("hash-one").is_err());
        assert!(!anchor.is_anchored("hash-one"));
        assert!(anchor.is_empty());
        std::fs::create_dir(dir.path().join("missing")).unwrap();
        assert_eq!(anchor.anchor("hash-one").unwrap().height, 0);
    }
}
