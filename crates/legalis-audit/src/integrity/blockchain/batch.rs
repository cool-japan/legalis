//! The records of one anchor: an RFC 6962 Merkle tree, one inclusion proof
//! per record, and the binding check of an anchor to its record.

use super::{BlockchainAnchor, BlockchainNetwork};
use crate::contexts::BLOCKCHAIN_ANCHOR_LEAF_DOMAIN;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use legalis_crypto::hash::Digest;
use legalis_crypto::merkle::{InclusionProof, MerkleTree, leaf_hash};
use std::collections::HashSet;
use uuid::Uuid;

/// Metadata key: version of the anchor metadata written by this crate
/// (value [`ANCHOR_FORMAT_VERSION`]). Anchors without it were made by
/// 0.1.6 and carry no proof.
pub const ANCHOR_FORMAT_KEY: &str = "legalis.anchor.format";

/// The current value of [`ANCHOR_FORMAT_KEY`].
pub const ANCHOR_FORMAT_VERSION: &str = "1";

/// Metadata key: how the Merkle root was anchored
/// ([`ANCHOR_METHOD_NONE`], [`ANCHOR_METHOD_OPENTIMESTAMPS`] or
/// [`ANCHOR_METHOD_ETHEREUM`]).
pub const ANCHOR_METHOD_KEY: &str = "legalis.anchor.method";

/// [`ANCHOR_METHOD_KEY`] of an anchor that was never submitted to a chain.
pub const ANCHOR_METHOD_NONE: &str = "none";

/// [`ANCHOR_METHOD_KEY`] of an OpenTimestamps (Bitcoin) anchor.
pub const ANCHOR_METHOD_OPENTIMESTAMPS: &str = "opentimestamps";

/// [`ANCHOR_METHOD_KEY`] of an Ethereum calldata anchor.
pub const ANCHOR_METHOD_ETHEREUM: &str = "ethereum";

/// Metadata key: the record's RFC 6962 inclusion proof as JSON
/// (`{"leaf_index":..,"tree_size":..,"path":["<hex>",..]}`).
pub const INCLUSION_PROOF_KEY: &str = "legalis.anchor.inclusion_proof";

/// Metadata key: the OpenTimestamps proof of the Merkle root (`.ots`
/// bytes, standard base64).
pub const OTS_PROOF_KEY: &str = "legalis.anchor.ots_proof";

/// Metadata key: the Ethereum account that sent the anchoring transaction.
pub const ETHEREUM_SENDER_KEY: &str = "legalis.anchor.ethereum_sender";

/// Longest inclusion-proof text accepted (65 hashes of 64 hex digits and
/// the JSON around them fit in well under 8 KiB).
const MAX_PROOF_TEXT: usize = 8 * 1024;

/// Most records in one anchor.
pub const MAX_ANCHOR_BATCH: usize = 1 << 20;

/// The leaf of `record` in an anchor's Merkle tree: RFC 6962
/// `SHA-256(0x00 || data)` with `data = BLOCKCHAIN_ANCHOR_LEAF_DOMAIN ||
/// 0x00 || record id (16 bytes, big endian) || record_hash (UTF-8)`.
#[must_use]
pub fn anchor_leaf_hash(record_id: Uuid, record_hash: &str) -> [u8; 32] {
    let mut data = Vec::with_capacity(BLOCKCHAIN_ANCHOR_LEAF_DOMAIN.len() + 17 + record_hash.len());
    data.extend_from_slice(BLOCKCHAIN_ANCHOR_LEAF_DOMAIN.as_bytes());
    data.push(0);
    data.extend_from_slice(record_id.as_bytes());
    data.extend_from_slice(record_hash.as_bytes());
    *leaf_hash(&data).as_bytes()
}

/// `sha256:<hex>`, the text form of a root in [`BlockchainAnchor::merkle_root`].
#[must_use]
pub fn root_text(root: &[u8; 32]) -> String {
    format!("sha256:{}", legalis_crypto::encoding::hex_encode(root))
}

fn parse_root(text: &str) -> AuditResult<[u8; 32]> {
    let hex = text
        .strip_prefix("sha256:")
        .ok_or_else(|| AuditError::InvalidRecord("anchor root is not sha256:<hex>".into()))?;
    legalis_crypto::encoding::hex_decode_array::<32>(hex)
        .map_err(|e| AuditError::InvalidRecord(format!("anchor root: {e}")))
}

#[derive(Debug, Clone)]
struct Entry {
    record_id: Uuid,
    record_hash: String,
    proof: InclusionProof,
}

/// The records of one anchor, in the order given: an RFC 6962 Merkle tree
/// (`legalis_crypto::merkle`) over [`anchor_leaf_hash`] of every record, and
/// an inclusion proof per record. The root is what gets anchored.
#[derive(Debug, Clone)]
pub struct AnchorBatch {
    root: [u8; 32],
    entries: Vec<Entry>,
}

impl AnchorBatch {
    /// Builds the tree. Every record must verify
    /// ([`AuditRecord::try_verify`]): anchoring a record whose hash is
    /// already wrong would only anchor the damage.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for no records, more than
    /// [`MAX_ANCHOR_BATCH`], or a record id given twice; the error of
    /// [`AuditRecord::try_verify`] for a record that does not verify.
    pub fn build(records: &[AuditRecord]) -> AuditResult<Self> {
        if records.is_empty() {
            return Err(AuditError::InvalidRecord("nothing to anchor".into()));
        }
        if records.len() > MAX_ANCHOR_BATCH {
            return Err(AuditError::InvalidRecord(format!(
                "at most {MAX_ANCHOR_BATCH} records per anchor"
            )));
        }
        let mut seen = HashSet::with_capacity(records.len());
        let mut tree = MerkleTree::new();
        for record in records {
            if !seen.insert(record.id) {
                return Err(AuditError::InvalidRecord(format!(
                    "record {} appears twice in one anchor",
                    record.id
                )));
            }
            record.try_verify()?;
            tree.push_leaf_hash(Digest::from(anchor_leaf_hash(
                record.id,
                &record.record_hash,
            )));
        }
        let size = tree.len();
        let mut entries = Vec::with_capacity(records.len());
        for (index, record) in (0u64..).zip(records) {
            let proof = tree
                .inclusion_proof(index, size)
                .map_err(AuditError::from)?;
            entries.push(Entry {
                record_id: record.id,
                record_hash: record.record_hash.clone(),
                proof,
            });
        }
        Ok(Self {
            root: *tree.root().as_bytes(),
            entries,
        })
    }

    /// The Merkle root: the digest that is anchored.
    #[must_use]
    pub fn root(&self) -> [u8; 32] {
        self.root
    }

    /// Number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the batch is empty (never, for a built batch).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The inclusion proof of the record at `index`.
    #[must_use]
    pub fn inclusion_proof(&self, index: usize) -> Option<&InclusionProof> {
        self.entries.get(index).map(|e| &e.proof)
    }

    /// One anchor per record, not yet on any chain: empty transaction hash,
    /// 0 confirmations, method [`ANCHOR_METHOD_NONE`], created at `now`.
    ///
    /// # Errors
    ///
    /// [`AuditError::SerializationError`] if a proof cannot be encoded.
    pub fn unsubmitted_anchors(
        &self,
        network: BlockchainNetwork,
        now: DateTime<Utc>,
    ) -> AuditResult<Vec<BlockchainAnchor>> {
        self.anchors(network, now, ANCHOR_METHOD_NONE, "", &[])
    }

    pub(super) fn anchors(
        &self,
        network: BlockchainNetwork,
        now: DateTime<Utc>,
        method: &str,
        transaction_hash: &str,
        extra: &[(&str, String)],
    ) -> AuditResult<Vec<BlockchainAnchor>> {
        let root = root_text(&self.root);
        self.entries
            .iter()
            .map(|entry| {
                let mut anchor = BlockchainAnchor::new(
                    entry.record_id,
                    network,
                    transaction_hash.to_string(),
                    entry.record_hash.clone(),
                )
                .with_merkle_root(root.clone())
                .with_metadata(ANCHOR_FORMAT_KEY.into(), ANCHOR_FORMAT_VERSION.into())
                .with_metadata(ANCHOR_METHOD_KEY.into(), method.into())
                .with_metadata(
                    INCLUSION_PROOF_KEY.into(),
                    serde_json::to_string(&entry.proof)?,
                );
                anchor.timestamp = now;
                for (key, value) in extra {
                    anchor.metadata.insert((*key).to_string(), value.clone());
                }
                Ok(anchor)
            })
            .collect()
    }
}

impl BlockchainAnchor {
    /// How the anchor was made ([`ANCHOR_METHOD_KEY`]), if it says.
    #[must_use]
    pub fn anchor_method(&self) -> Option<&str> {
        self.metadata.get(ANCHOR_METHOD_KEY).map(String::as_str)
    }

    /// The Merkle root this anchor commits to (the digest on chain).
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] for an anchor without a root in the
    /// `sha256:<hex>` form (every 0.1.6 anchor).
    pub fn anchored_digest(&self) -> AuditResult<[u8; 32]> {
        let text = self.merkle_root.as_deref().ok_or_else(|| {
            AuditError::InvalidRecord("anchor carries no Merkle root (0.1.6 anchor)".into())
        })?;
        parse_root(text)
    }

    /// The record's inclusion proof.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] when the anchor has no proof in a
    /// format this crate writes (0.1.6 anchors have none).
    pub fn inclusion_proof(&self) -> AuditResult<InclusionProof> {
        if self.metadata.get(ANCHOR_FORMAT_KEY).map(String::as_str) != Some(ANCHOR_FORMAT_VERSION) {
            return Err(AuditError::InvalidRecord(
                "anchor has no inclusion proof in format 1 (0.1.6 anchors carry none)".into(),
            ));
        }
        let text = self
            .metadata
            .get(INCLUSION_PROOF_KEY)
            .ok_or_else(|| AuditError::InvalidRecord("anchor has no inclusion proof".into()))?;
        if text.len() > MAX_PROOF_TEXT {
            return Err(AuditError::InvalidRecord(
                "anchor inclusion proof is too long".into(),
            ));
        }
        serde_json::from_str(text)
            .map_err(|e| AuditError::InvalidRecord(format!("anchor inclusion proof: {e}")))
    }

    /// Checks, without contacting any chain, that this anchor is about
    /// `record`: the record id and hash are the anchor's, the record's hash
    /// verifies, and the inclusion proof leads from the record's leaf to the
    /// anchored Merkle root. Returns that root, which an on-chain check
    /// ([`super::AnchorVerifier`]) must then find on the chain.
    ///
    /// # Errors
    ///
    /// [`AuditError::TamperDetected`] when the record or the proof do not
    /// match; [`AuditError::InvalidRecord`] for an anchor without a root or
    /// proof (0.1.6 anchors), and the errors of [`AuditRecord::try_verify`].
    pub fn check_binding(&self, record: &AuditRecord) -> AuditResult<[u8; 32]> {
        if record.id != self.record_id {
            return Err(AuditError::TamperDetected(format!(
                "anchor {} is for record {}, not {}",
                self.id, self.record_id, record.id
            )));
        }
        if record.record_hash != self.record_hash {
            return Err(AuditError::TamperDetected(format!(
                "record {} has another hash than the one anchored",
                record.id
            )));
        }
        record.try_verify()?;
        let root = self.anchored_digest()?;
        let proof = self.inclusion_proof()?;
        let leaf = Digest::from(anchor_leaf_hash(record.id, &record.record_hash));
        proof
            .verify(&leaf, &Digest::from(root))
            .map_err(|e| AuditError::TamperDetected(format!("anchor inclusion proof: {e}")))?;
        Ok(root)
    }
}
