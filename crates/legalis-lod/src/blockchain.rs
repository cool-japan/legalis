//! Blockchain-anchored provenance for legal knowledge graphs.
//!
//! This module has the anchors, time stamps, Merkle proofs and provenance
//! chains, and checks them against what a blockchain records
//! ([`RecordedRoot`]). The module `ethereum_anchor` (feature `ethereum`)
//! records digests on an Ethereum chain and reads them back; for another
//! blockchain the caller supplies the [`RecordedRoot`].

use crate::ipld::Cid;
use crate::{LodError, LodResult, RdfValue, Triple, crypto_contexts};
use legalis_crypto::chain::ChainWriter;
use legalis_crypto::hash::{Digest, HashAlgorithm, keccak256};
use legalis_crypto::merkle::{MerkleTree, leaf_hash, node_hash};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Blockchain anchor for RDF data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockchainAnchor {
    /// Content identifier being anchored
    pub cid: Cid,
    /// Blockchain network (e.g., "ethereum", "bitcoin", "polygon")
    pub network: String,
    /// Transaction hash
    pub tx_hash: String,
    /// Block number
    pub block_number: u64,
    /// Timestamp
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Smart contract address (if applicable)
    pub contract_address: Option<String>,
}

impl BlockchainAnchor {
    /// Creates an anchor dated now, which is not the time of its block.
    #[deprecated(
        since = "0.1.7",
        note = "the time of the block is not known here; use `from_recorded` or `claimed`"
    )]
    pub fn new(
        cid: Cid,
        network: impl Into<String>,
        tx_hash: impl Into<String>,
        block_number: u64,
    ) -> Self {
        Self {
            cid,
            network: network.into(),
            tx_hash: tx_hash.into(),
            block_number,
            timestamp: chrono::Utc::now(),
            contract_address: None,
        }
    }

    /// The anchor of a content identifier whose digest a blockchain records.
    ///
    /// # Errors
    ///
    /// Those of [`Self::verify_against`]: another digest is recorded.
    pub fn from_recorded(cid: Cid, recorded: &RecordedRoot) -> LodResult<Self> {
        let anchor = Self::of(cid, recorded);
        anchor.verify_against(recorded)?;
        Ok(anchor)
    }

    /// An anchor from data that someone states. They hold when
    /// [`Self::verify_against`] or [`ProvenanceChain::verify_against`] says
    /// so.
    pub fn claimed(
        cid: Cid,
        network: impl Into<String>,
        tx_hash: impl Into<String>,
        block_number: u64,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        Self {
            cid,
            network: network.into(),
            tx_hash: tx_hash.into(),
            block_number,
            timestamp,
            contract_address: None,
        }
    }

    /// The anchor that names the transaction of a recorded digest, whatever
    /// that digest is.
    fn of(cid: Cid, recorded: &RecordedRoot) -> Self {
        Self::claimed(
            cid,
            recorded.network.clone(),
            recorded.tx_id.clone(),
            recorded.block_number,
            recorded.block_timestamp,
        )
    }

    /// Checks the anchor against what the blockchain records: its
    /// transaction records the SHA-256 digest of the content identifier, in
    /// the block and at the time the anchor names.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when something does not agree, and
    /// [`LodError::InvalidUri`] when the identifier is no CID.
    pub fn verify_against(&self, recorded: &RecordedRoot) -> LodResult<()> {
        self.agrees(recorded, &cid_digest(&self.cid)?)
    }

    fn agrees(&self, recorded: &RecordedRoot, root: &Digest<32>) -> LodResult<()> {
        let agrees = recorded.network == self.network
            && recorded.tx_id == self.tx_hash
            && recorded.block_number == self.block_number
            && recorded.block_timestamp == self.timestamp
            && recorded.root == *root;
        if agrees {
            Ok(())
        } else {
            Err(LodError::SerializationError(format!(
                "the anchor {} does not agree with the blockchain",
                self.tx_hash
            )))
        }
    }

    /// Sets the contract address.
    pub fn with_contract(mut self, address: impl Into<String>) -> Self {
        self.contract_address = Some(address.into());
        self
    }

    /// Returns the block explorer URL.
    pub fn explorer_url(&self) -> String {
        match self.network.as_str() {
            "ethereum" => format!("https://etherscan.io/tx/{}", self.tx_hash),
            "polygon" => format!("https://polygonscan.com/tx/{}", self.tx_hash),
            "bitcoin" => format!(
                "https://blockchair.com/bitcoin/transaction/{}",
                self.tx_hash
            ),
            _ => format!("blockchain://{}:{}", self.network, self.tx_hash),
        }
    }

    /// Converts to RDF triples.
    pub fn to_triples(&self, subject: &str) -> Vec<Triple> {
        let mut triples = Vec::new();
        let anchor_uri = format!("{}#anchor", subject);

        // Type
        triples.push(Triple {
            subject: subject.to_string(),
            predicate: "legalis:hasBlockchainAnchor".to_string(),
            object: RdfValue::Uri(anchor_uri.clone()),
        });

        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:BlockchainAnchor".to_string()),
        });

        // Network
        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "legalis:blockchainNetwork".to_string(),
            object: RdfValue::string(&self.network),
        });

        // Transaction hash
        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "legalis:transactionHash".to_string(),
            object: RdfValue::string(&self.tx_hash),
        });

        // Block number
        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "legalis:blockNumber".to_string(),
            object: RdfValue::integer(self.block_number as i64),
        });

        // Timestamp
        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "dcterms:created".to_string(),
            object: RdfValue::datetime(self.timestamp),
        });

        // CID
        triples.push(Triple {
            subject: anchor_uri.clone(),
            predicate: "legalis:anchoredContent".to_string(),
            object: RdfValue::string(self.cid.to_string()),
        });

        // Contract address
        if let Some(ref contract) = self.contract_address {
            triples.push(Triple {
                subject: anchor_uri,
                predicate: "legalis:contractAddress".to_string(),
                object: RdfValue::string(contract),
            });
        }

        triples
    }
}

/// Blockchain anchor registry.
#[derive(Debug, Default)]
pub struct AnchorRegistry {
    /// Anchors indexed by CID
    anchors: HashMap<String, Vec<BlockchainAnchor>>,
}

impl AnchorRegistry {
    /// Creates a new anchor registry.
    pub fn new() -> Self {
        Self {
            anchors: HashMap::new(),
        }
    }

    /// Registers a blockchain anchor.
    pub fn register(&mut self, anchor: BlockchainAnchor) {
        let cid_str = anchor.cid.to_string();
        self.anchors.entry(cid_str).or_default().push(anchor);
    }

    /// Retrieves all anchors for a CID, also those registered under the
    /// hexadecimal digest that releases up to 0.1.6 used.
    pub fn get_anchors(&self, cid: &Cid) -> Vec<&BlockchainAnchor> {
        cid.keys()
            .filter_map(|key| self.anchors.get(&key))
            .flatten()
            .collect()
    }

    /// Checks if a CID is anchored.
    pub fn is_anchored(&self, cid: &Cid) -> bool {
        cid.keys().any(|key| self.anchors.contains_key(&key))
    }

    /// Lists all anchored CIDs.
    pub fn list_cids(&self) -> Vec<String> {
        self.anchors.keys().cloned().collect()
    }

    /// Returns the total number of anchors.
    pub fn count(&self) -> usize {
        self.anchors.values().map(|v| v.len()).sum()
    }

    /// Exports to JSON.
    pub fn export_json(&self) -> LodResult<String> {
        serde_json::to_string_pretty(&self.anchors)
            .map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Imports from JSON.
    pub fn import_json(json: &str) -> LodResult<Self> {
        let anchors: HashMap<String, Vec<BlockchainAnchor>> =
            serde_json::from_str(json).map_err(|e| LodError::SerializationError(e.to_string()))?;
        Ok(Self { anchors })
    }
}

/// Merkle proof for data integrity verification.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleProof {
    /// Root hash
    pub root: String,
    /// Leaf hash (content being verified)
    pub leaf: String,
    /// Proof hashes
    pub proof: Vec<String>,
    /// Positions (left/right)
    pub positions: Vec<bool>,
}

impl MerkleProof {
    /// Creates a new Merkle proof.
    pub fn new(root: impl Into<String>, leaf: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            leaf: leaf.into(),
            proof: Vec::new(),
            positions: Vec::new(),
        }
    }

    /// Adds a proof step.
    pub fn add_proof(&mut self, hash: impl Into<String>, is_left: bool) {
        self.proof.push(hash.into());
        self.positions.push(is_left);
    }

    /// The proof that the entry with this index is in a tree, as
    /// legalis-crypto makes them.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the tree has no such entry.
    pub fn from_tree(tree: &MerkleTree, index: u64) -> LodResult<Self> {
        let failed = |e: legalis_crypto::CryptoError| LodError::SerializationError(e.to_string());
        let inclusion = tree.inclusion_proof(index, tree.len()).map_err(failed)?;
        let leaf = tree.leaf_hash_at(index).map_err(failed)?;
        let mut proof = Self::new(tree.root().to_hex(), leaf.to_hex());
        // RFC 9162, section 2.1.3.2.
        let (mut node, mut last) = (index, tree.len().saturating_sub(1));
        for hash in inclusion.path() {
            let is_left = node & 1 == 1 || node == last;
            proof.add_proof(hash.to_hex(), is_left);
            if is_left {
                while node & 1 == 0 && node != 0 {
                    node >>= 1;
                    last >>= 1;
                }
            }
            node >>= 1;
            last >>= 1;
        }
        Ok(proof)
    }

    /// The root that follows from the leaf and the proof hashes. Hashes are
    /// hexadecimal SHA-256 digests, combined as in RFC 6962:
    /// `SHA-256(0x01 || left || right)`.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when a hash is none, a position is
    /// missing or left over, or there are more than 64 steps.
    pub fn compute_root(&self) -> LodResult<Digest<32>> {
        if self.proof.len() != self.positions.len() || self.proof.len() > 64 {
            return Err(LodError::SerializationError(format!(
                "a Merkle proof with {} hashes and {} positions",
                self.proof.len(),
                self.positions.len()
            )));
        }
        let mut hash = digest(&self.leaf)?;
        for (other, is_left) in self.proof.iter().zip(&self.positions) {
            let other = digest(other)?;
            hash = if *is_left {
                node_hash(&other, &hash)
            } else {
                node_hash(&hash, &other)
            };
        }
        Ok(hash)
    }

    /// Whether the proof hashes lead from the leaf to the root.
    ///
    /// Both are part of the proof, so this says nothing about any content or
    /// about a root published elsewhere: see [`Self::verify_content`].
    pub fn verify(&self) -> bool {
        match (self.compute_root(), digest(&self.root)) {
            (Ok(computed), Ok(root)) => computed == root,
            _ => false,
        }
    }

    /// Checks that `content` is an entry of the tree with this root, which
    /// the caller knows from a source it trusts.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when it is not.
    pub fn verify_content(&self, content: &[u8], root: &Digest<32>) -> LodResult<()> {
        if digest(&self.leaf)? != leaf_hash(content) {
            return Err(LodError::SerializationError(
                "the Merkle proof is for other content".to_string(),
            ));
        }
        if self.compute_root()? != *root {
            return Err(LodError::SerializationError(
                "the Merkle proof does not lead to the root".to_string(),
            ));
        }
        Ok(())
    }
}

/// The SHA-256 digest in a content identifier: what an anchor of it records.
///
/// # Errors
///
/// [`LodError::InvalidUri`] when the identifier is no CID or has another
/// hash function.
pub fn cid_digest(cid: &Cid) -> LodResult<Digest<32>> {
    let parsed = cid.to_multiformats()?;
    let hash = parsed.hash();
    if hash.algorithm() != Some(HashAlgorithm::Sha256) {
        return Err(LodError::InvalidUri(format!(
            "CID {cid}: only SHA-256 digests are anchored"
        )));
    }
    Digest::from_slice(hash.digest()).map_err(|e| LodError::InvalidUri(format!("CID {cid}: {e}")))
}

fn digest(hex: &str) -> LodResult<Digest<32>> {
    let hex = hex.strip_prefix("0x").unwrap_or(hex);
    legalis_crypto::encoding::hex_decode_array(hex)
        .map(Digest::from_bytes)
        .map_err(|e| LodError::SerializationError(format!("{hex:?} is no SHA-256 digest: {e}")))
}

/// What a blockchain says about a transaction that records a digest.
///
/// It is as good as the node it was read from.
/// `ethereum_anchor::EthereumLedger` (feature `ethereum`) reads it from an
/// Ethereum node; for other blockchains the caller does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRoot {
    /// Blockchain network
    pub network: String,
    /// Transaction ID
    pub tx_id: String,
    /// Block number
    pub block_number: u64,
    /// Block timestamp
    pub block_timestamp: chrono::DateTime<chrono::Utc>,
    /// The digest the transaction records: that of the content, or the root
    /// of a Merkle tree
    pub root: Digest<32>,
}

/// Timestamp proof from a blockchain.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimestampProof {
    /// Content hash
    pub hash: String,
    /// Blockchain network
    pub network: String,
    /// Transaction ID
    pub tx_id: String,
    /// Block timestamp
    pub block_timestamp: chrono::DateTime<chrono::Utc>,
    /// Block number
    pub block_number: u64,
    /// Merkle proof
    pub merkle_proof: Option<MerkleProof>,
}

impl TimestampProof {
    /// Creates a proof dated now, which is not the time of its block.
    #[deprecated(
        since = "0.1.7",
        note = "the time of the block is not known here; use `from_recorded` or `claimed`"
    )]
    pub fn new(
        hash: impl Into<String>,
        network: impl Into<String>,
        tx_id: impl Into<String>,
        block_number: u64,
    ) -> Self {
        Self {
            hash: hash.into(),
            network: network.into(),
            tx_id: tx_id.into(),
            block_timestamp: chrono::Utc::now(),
            block_number,
            merkle_proof: None,
        }
    }

    /// The time stamp of a digest that a blockchain records. For digests
    /// that share a transaction see [`TimestampBatch`].
    pub fn from_recorded(recorded: &RecordedRoot) -> Self {
        Self::claimed(
            recorded.root.to_hex(),
            recorded.network.clone(),
            recorded.tx_id.clone(),
            recorded.block_number,
            recorded.block_timestamp,
        )
    }

    /// A time stamp from data that someone states. They hold when
    /// [`Self::verify_against`] says so.
    pub fn claimed(
        hash: impl Into<String>,
        network: impl Into<String>,
        tx_id: impl Into<String>,
        block_number: u64,
        block_timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Self {
        Self {
            hash: hash.into(),
            network: network.into(),
            tx_id: tx_id.into(),
            block_timestamp,
            block_number,
            merkle_proof: None,
        }
    }

    /// Adds a Merkle proof.
    pub fn with_merkle_proof(mut self, proof: MerkleProof) -> Self {
        self.merkle_proof = Some(proof);
        self
    }

    /// Always `false`: the transaction and the time are only claimed here.
    #[deprecated(
        since = "0.1.7",
        note = "a time stamp holds only against the blockchain; use `verify_against`"
    )]
    pub fn verify(&self) -> bool {
        false
    }

    /// Checks the time stamp against what the blockchain records. The hash
    /// is a hexadecimal SHA-256 digest; it is the recorded digest itself or,
    /// with a Merkle proof, an entry (its 32 bytes) of the tree of which the
    /// root is recorded.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] naming what does not agree.
    pub fn verify_against(&self, recorded: &RecordedRoot) -> LodResult<()> {
        let claimed = (&self.network, &self.tx_id, self.block_number);
        if claimed != (&recorded.network, &recorded.tx_id, recorded.block_number)
            || self.block_timestamp != recorded.block_timestamp
        {
            return Err(LodError::SerializationError(
                "the time stamp names another transaction, block or time".to_string(),
            ));
        }
        let hash = digest(&self.hash)?;
        match &self.merkle_proof {
            Some(proof) => proof.verify_content(hash.as_bytes(), &recorded.root),
            None if hash == recorded.root => Ok(()),
            None => Err(LodError::SerializationError(
                "the transaction records another digest".to_string(),
            )),
        }
    }
}

/// Digests that are time-stamped together: one transaction records the root
/// of the Merkle tree over them.
#[derive(Debug, Clone)]
pub struct TimestampBatch {
    tree: MerkleTree,
    hashes: Vec<Digest<32>>,
}

impl TimestampBatch {
    /// The tree over the digests, in this order.
    ///
    /// # Errors
    ///
    /// [`LodError::MissingMetadata`] without a digest.
    pub fn new(hashes: &[Digest<32>]) -> LodResult<Self> {
        if hashes.is_empty() {
            return Err(LodError::MissingMetadata(
                "a digest to time-stamp".to_string(),
            ));
        }
        let mut tree = MerkleTree::new();
        for hash in hashes {
            tree.push(hash.as_bytes());
        }
        Ok(Self {
            tree,
            hashes: hashes.to_vec(),
        })
    }

    /// The digest to record on the blockchain.
    pub fn root(&self) -> Digest<32> {
        self.tree.root()
    }

    /// The proofs of the digests, in their order, once the root is recorded.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when another digest is recorded.
    pub fn proofs(&self, recorded: &RecordedRoot) -> LodResult<Vec<TimestampProof>> {
        if recorded.root != self.root() {
            return Err(LodError::SerializationError(
                "the transaction records another digest".to_string(),
            ));
        }
        (0..self.tree.len())
            .zip(&self.hashes)
            .map(|(index, hash)| {
                let mut proof = TimestampProof::from_recorded(recorded);
                proof.hash = hash.to_hex();
                Ok(proof.with_merkle_proof(MerkleProof::from_tree(&self.tree, index)?))
            })
            .collect()
    }
}

/// The data of a call of a contract method that takes one `bytes32`: the
/// first four bytes of the Keccak-256 digest of the signature, and the
/// argument ([Contract ABI Specification]).
///
/// [Contract ABI Specification]: https://docs.soliditylang.org/en/latest/abi-spec.html
fn bytes32_call(signature: &str, argument: &Digest<32>) -> Vec<u8> {
    let mut data = keccak256(signature.as_bytes()).as_bytes()[..4].to_vec();
    data.extend_from_slice(argument.as_bytes());
    data
}

/// Smart contract for legal data anchoring.
///
/// The interface that the methods here are made for, in Solidity:
///
/// ```solidity
/// interface Anchor {
///     function anchor(bytes32 root) external;
///     function verify(bytes32 root) external view returns (bool);
///     function getAnchor(bytes32 root) external view returns (/* yours */);
/// }
/// ```
#[derive(Debug, Clone)]
pub struct AnchorContract {
    /// Contract address
    pub address: String,
    /// Network
    pub network: String,
    /// ABI (simplified representation)
    pub methods: Vec<String>,
}

impl AnchorContract {
    /// Creates a new anchor contract.
    pub fn new(address: impl Into<String>, network: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            network: network.into(),
            methods: vec![
                "anchor(bytes32)".to_string(),
                "verify(bytes32)".to_string(),
                "getAnchor(bytes32)".to_string(),
            ],
        }
    }

    /// The data of the transaction that records a digest: a call of
    /// `anchor(bytes32)`.
    pub fn anchor_calldata(&self, root: &Digest<32>) -> Vec<u8> {
        bytes32_call(ANCHOR_METHOD, root)
    }

    /// The data of the `eth_call` that asks whether a digest is recorded:
    /// `verify(bytes32)`.
    pub fn verify_calldata(&self, root: &Digest<32>) -> Vec<u8> {
        bytes32_call("verify(bytes32)", root)
    }

    /// The data of the `eth_call` that asks for what is recorded with a
    /// digest: `getAnchor(bytes32)`. The form of the answer is that of the
    /// contract.
    pub fn get_anchor_calldata(&self, root: &Digest<32>) -> Vec<u8> {
        bytes32_call("getAnchor(bytes32)", root)
    }

    /// [`Self::anchor_calldata`] as hexadecimal text, for a hexadecimal
    /// digest. Empty when `hash` is no SHA-256 digest.
    #[deprecated(since = "0.1.7", note = "use `anchor_calldata`")]
    pub fn anchor_call(&self, hash: &str) -> String {
        digest(hash).map_or_else(
            |_| String::new(),
            |root| hex_data(&self.anchor_calldata(&root)),
        )
    }

    /// [`Self::verify_calldata`] as hexadecimal text, for a hexadecimal
    /// digest. Empty when `hash` is no SHA-256 digest.
    #[deprecated(since = "0.1.7", note = "use `verify_calldata`")]
    pub fn verify_call(&self, hash: &str) -> String {
        digest(hash).map_or_else(
            |_| String::new(),
            |root| hex_data(&self.verify_calldata(&root)),
        )
    }
}

const ANCHOR_METHOD: &str = "anchor(bytes32)";

/// The digest in the data of a call of `anchor(bytes32)`, and nothing else.
#[cfg(feature = "ethereum")]
pub(crate) fn anchored_by_call(data: &[u8]) -> Option<Digest<32>> {
    let root = Digest::from_slice(data.get(4..)?).ok()?;
    (bytes32_call(ANCHOR_METHOD, &root) == data).then_some(root)
}

fn hex_data(data: &[u8]) -> String {
    format!("0x{}", legalis_crypto::encoding::hex_encode(data))
}

/// Provenance chain - linked sequence of anchors.
///
/// The transaction of an anchor does not record the digest of its content
/// identifier alone but that of a link, which covers the identifier, the
/// position, and the link before it ([`Self::next_link`]). So no anchor can be
/// changed, moved, inserted, or taken out without contradicting the
/// blockchain. That the newest anchors were cut off cannot be seen: compare
/// the length, or the last link, with one known from elsewhere.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProvenanceChain {
    /// Chain of anchors
    pub anchors: Vec<BlockchainAnchor>,
    /// Parent chain (if forked)
    pub parent_chain: Option<Box<ProvenanceChain>>,
}

impl ProvenanceChain {
    /// Creates a new provenance chain.
    pub fn new() -> Self {
        Self {
            anchors: Vec::new(),
            parent_chain: None,
        }
    }

    /// Adds an anchor to the chain.
    pub fn add_anchor(&mut self, anchor: BlockchainAnchor) {
        self.anchors.push(anchor);
    }

    /// Returns the length of the chain.
    pub fn len(&self) -> usize {
        let parent_len = self.parent_chain.as_ref().map(|p| p.len()).unwrap_or(0);
        self.anchors.len() + parent_len
    }

    /// Returns true if the chain is empty.
    pub fn is_empty(&self) -> bool {
        self.anchors.is_empty() && self.parent_chain.is_none()
    }

    /// Always `false`: that the transactions exist is only claimed here.
    #[deprecated(
        since = "0.1.7",
        note = "anchors hold only against the blockchain; use `verify_against`"
    )]
    pub fn verify(&self) -> bool {
        false
    }

    /// The anchors, those of the parent chains first.
    pub fn all_anchors(&self) -> Vec<&BlockchainAnchor> {
        let mut chains = vec![self];
        while let Some(parent) = chains.last().and_then(|c| c.parent_chain.as_deref()) {
            chains.push(parent);
        }
        chains.iter().rev().flat_map(|c| &c.anchors).collect()
    }

    /// Whether no anchor is dated before the one it follows.
    pub fn is_chronological(&self) -> bool {
        self.all_anchors()
            .windows(2)
            .all(|pair| pair[0].timestamp <= pair[1].timestamp)
    }

    fn links(&self) -> LodResult<ChainWriter> {
        let mut links = chain_writer()?;
        for anchor in self.all_anchors() {
            append_link(&mut links, &anchor.cid)?;
        }
        Ok(links)
    }

    /// The digest that the transaction of the next anchor has to record, if
    /// it is to be that of `cid`.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when an identifier is no CID.
    pub fn next_link(&self, cid: &Cid) -> LodResult<Digest<32>> {
        append_link(&mut self.links()?, cid)
    }

    /// Adds the anchor of `cid` when the blockchain records the right link
    /// for it.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when it records another digest or an
    /// earlier time than that of the last anchor, and those of
    /// [`Self::next_link`].
    pub fn add_recorded(
        &mut self,
        cid: Cid,
        recorded: &RecordedRoot,
        contract_address: Option<String>,
    ) -> LodResult<()> {
        let mut anchor = BlockchainAnchor::of(cid, recorded);
        anchor.agrees(recorded, &self.next_link(&anchor.cid)?)?;
        anchor.contract_address = contract_address;
        if let Some(last) = self.all_anchors().last()
            && last.timestamp > anchor.timestamp
        {
            return Err(out_of_order());
        }
        self.anchors.push(anchor);
        Ok(())
    }

    /// Checks every anchor against what the blockchain records, which
    /// `lookup` finds: that its transaction records the link for its content
    /// identifier at its position ([`Self::next_link`]), in the block and at
    /// the time the anchor names. The anchors must also be in chronological
    /// order. `lookup` is called once for each anchor, the oldest first.
    ///
    /// # Errors
    ///
    /// The first error of `lookup`, or [`LodError::SerializationError`] for
    /// an anchor that does not agree or a chain without anchors.
    pub fn verify_against(
        &self,
        mut lookup: impl FnMut(&BlockchainAnchor) -> LodResult<RecordedRoot>,
    ) -> LodResult<()> {
        let anchors = self.all_anchors();
        if anchors.is_empty() || !self.is_chronological() {
            return Err(out_of_order());
        }
        let mut links = chain_writer()?;
        for anchor in anchors {
            let link = append_link(&mut links, &anchor.cid)?;
            anchor.agrees(&lookup(anchor)?, &link)?;
        }
        Ok(())
    }
}

fn out_of_order() -> LodError {
    LodError::SerializationError("the chain has no anchors or they are out of order".to_string())
}

fn chain_writer() -> LodResult<ChainWriter> {
    ChainWriter::new(crypto_contexts::PROVENANCE_CHAIN, HashAlgorithm::Sha256)
        .map_err(|e| LodError::SerializationError(e.to_string()))
}

/// Links are over the text of the CID, version 1.
fn append_link(links: &mut ChainWriter, cid: &Cid) -> LodResult<Digest<32>> {
    let text = cid.to_multiformats()?.to_string();
    links
        .append(&text)
        .and_then(|link| link.digest().to_digest())
        .map_err(|e| LodError::SerializationError(e.to_string()))
}

impl Default for ProvenanceChain {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{DateTime, Utc};

    fn time(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_700_000_000 + seconds, 0).unwrap()
    }

    fn at_genesis(cid: Cid, network: &str, tx: &str, block: u64) -> BlockchainAnchor {
        BlockchainAnchor::claimed(cid, network, tx, block, time(0))
    }

    fn stamped_at_genesis(hash: String, network: &str, tx: &str, block: u64) -> TimestampProof {
        TimestampProof::claimed(hash, network, tx, block, time(0))
    }

    #[test]
    fn test_blockchain_anchor() {
        let cid = Cid::new("QmTest123", "dag-json");
        let anchor = at_genesis(cid, "ethereum", "0xabc123", 12345678);

        assert_eq!(anchor.network, "ethereum");
        assert_eq!(anchor.tx_hash, "0xabc123");
        assert_eq!(anchor.block_number, 12345678);
    }

    #[test]
    fn test_anchor_with_contract() {
        let cid = Cid::new("QmTest123", "dag-json");
        let anchor =
            at_genesis(cid, "ethereum", "0xabc123", 12345678).with_contract("0xcontract123");

        assert_eq!(anchor.contract_address, Some("0xcontract123".to_string()));
    }

    #[test]
    fn test_explorer_url() {
        let cid = Cid::new("QmTest123", "dag-json");
        let anchor = at_genesis(cid, "ethereum", "0xabc123", 12345678);

        let url = anchor.explorer_url();
        assert!(url.contains("etherscan.io"));
        assert!(url.contains("0xabc123"));
    }

    #[test]
    fn test_anchor_to_triples() {
        let cid = Cid::new("QmTest123", "dag-json");
        let anchor = at_genesis(cid, "ethereum", "0xabc123", 12345678);

        let triples = anchor.to_triples("ex:resource");
        assert!(!triples.is_empty());

        assert!(
            triples
                .iter()
                .any(|t| t.predicate == "legalis:hasBlockchainAnchor")
        );
        assert!(
            triples
                .iter()
                .any(|t| t.predicate == "legalis:blockchainNetwork")
        );
    }

    #[test]
    fn test_anchor_registry() {
        let mut registry = AnchorRegistry::new();

        let cid = Cid::new("QmTest123", "dag-json");
        let anchor = at_genesis(cid.clone(), "ethereum", "0xabc123", 12345678);

        registry.register(anchor);

        assert!(registry.is_anchored(&cid));
        assert_eq!(registry.count(), 1);
    }

    #[test]
    fn test_registry_get_anchors() {
        let mut registry = AnchorRegistry::new();

        let cid = Cid::new("QmTest123", "dag-json");
        let anchor1 = at_genesis(cid.clone(), "ethereum", "0xabc123", 12345678);
        let anchor2 = at_genesis(cid.clone(), "polygon", "0xdef456", 87654321);

        registry.register(anchor1);
        registry.register(anchor2);

        let anchors = registry.get_anchors(&cid);
        assert_eq!(anchors.len(), 2);
    }

    #[test]
    fn anchors_of_an_older_release_are_found() {
        let hash = legalis_crypto::hash::sha256(b"content").to_hex();
        let mut old = AnchorRegistry::new();
        old.register(at_genesis(Cid::new(hash, "dag-json"), "ethereum", "0x1", 1));
        let mut registry = AnchorRegistry::import_json(&old.export_json().unwrap()).unwrap();
        let cid = Cid::from_bytes(b"content", "dag-json");
        assert!(registry.is_anchored(&cid));
        registry.register(at_genesis(cid.clone(), "ethereum", "0x2", 2));
        assert_eq!(registry.get_anchors(&cid).len(), 2);
        assert!(!registry.is_anchored(&Cid::from_bytes(b"other", "dag-json")));
    }

    #[test]
    fn test_registry_export_import() {
        let mut registry = AnchorRegistry::new();

        let cid = Cid::new("QmTest123", "dag-json");
        let anchor = at_genesis(cid, "ethereum", "0xabc123", 12345678);

        registry.register(anchor);

        let json = registry.export_json().unwrap();
        let imported = AnchorRegistry::import_json(&json).unwrap();

        assert_eq!(registry.count(), imported.count());
    }

    #[test]
    fn test_merkle_proof() {
        for size in 1..=17u64 {
            let mut tree = MerkleTree::new();
            for i in 0..size {
                tree.push(&i.to_be_bytes());
            }
            for i in 0..size {
                let proof = MerkleProof::from_tree(&tree, i).unwrap();
                assert!(proof.verify(), "{i} of {size}");
                proof
                    .verify_content(&i.to_be_bytes(), &tree.root())
                    .unwrap();
                assert!(proof.verify_content(b"other", &tree.root()).is_err());
                let elsewhere = leaf_hash(b"root");
                assert!(proof.verify_content(&i.to_be_bytes(), &elsewhere).is_err());
                for step in 0..proof.proof.len() {
                    let mut moved = proof.clone();
                    moved.positions[step] ^= true;
                    assert!(!moved.verify());
                    let mut changed = proof.clone();
                    changed.proof[step] = elsewhere.to_hex();
                    assert!(!changed.verify());
                }
            }
        }
        let mut proof = MerkleProof::new("root_hash", "leaf_hash");
        proof.add_proof("hash1", true);
        assert!(!proof.verify(), "these are no hashes");
    }

    fn recorded(proof: &TimestampProof, root: Digest<32>) -> RecordedRoot {
        RecordedRoot {
            network: proof.network.clone(),
            tx_id: proof.tx_id.clone(),
            block_number: proof.block_number,
            block_timestamp: proof.block_timestamp,
            root,
        }
    }

    #[test]
    fn test_timestamp_proof() {
        let content = legalis_crypto::hash::sha256(b"content");
        let proof = stamped_at_genesis(content.to_hex(), "ethereum", "0xabc123", 12345678);

        assert_eq!(proof.network, "ethereum");
        #[allow(deprecated)]
        let without_evidence = proof.verify();
        assert!(!without_evidence);
        proof.verify_against(&recorded(&proof, content)).unwrap();
        assert!(
            proof
                .verify_against(&recorded(&proof, leaf_hash(b"")))
                .is_err()
        );
        let mut earlier = recorded(&proof, content);
        earlier.block_timestamp -= chrono::Duration::seconds(1);
        assert!(proof.verify_against(&earlier).is_err());
    }

    #[test]
    fn test_timestamp_proof_with_merkle() {
        let content = legalis_crypto::hash::sha256(b"content");
        let mut tree = MerkleTree::new();
        tree.push(b"before");
        tree.push(content.as_bytes());
        tree.push(b"after");
        let merkle = MerkleProof::from_tree(&tree, 1).unwrap();
        let proof = stamped_at_genesis(content.to_hex(), "ethereum", "0xabc", 123)
            .with_merkle_proof(merkle);
        proof
            .verify_against(&recorded(&proof, tree.root()))
            .unwrap();
        assert!(proof.verify_against(&recorded(&proof, content)).is_err());

        let other = stamped_at_genesis(leaf_hash(b"x").to_hex(), "ethereum", "0xabc", 123)
            .with_merkle_proof(MerkleProof::from_tree(&tree, 1).unwrap());
        assert!(
            other
                .verify_against(&recorded(&other, tree.root()))
                .is_err(),
            "the proof is for another hash"
        );
    }

    #[test]
    fn a_merkle_root_is_the_one_others_compute() {
        // Entries "a", "b" and "c", computed with another program.
        let mut proof = MerkleProof::new(
            "36642e73c2540ab121e3a6bf9545b0a24982cd830eb13d3cd19de3ce6c021ec1",
            "57eb35615d47f34ec714cacdf5fd74608a5e8e102724e80b24b287c0c27b6a31",
        );
        proof.add_proof(
            "022a6979e6dab7aa5ae4c3e5e45f7e977112a7e63593820dbec1ec738a24f93c",
            true,
        );
        proof.add_proof(
            "597fcb31282d34654c200d3418fca5705c648ebf326ec73d8ddef11841f876d8",
            false,
        );
        assert!(proof.verify());
        let root = digest(&proof.root).unwrap();
        proof.verify_content(b"b", &root).unwrap();
        assert!(proof.verify_content(b"a", &root).is_err());
    }

    #[test]
    fn a_batch_shares_one_transaction() {
        assert!(TimestampBatch::new(&[]).is_err());
        let hashes: Vec<_> = (0..5u8).map(|i| leaf_hash(&[i])).collect();
        let batch = TimestampBatch::new(&hashes).unwrap();
        let mut record = RecordedRoot {
            network: "ethereum".to_string(),
            tx_id: "0x1".to_string(),
            block_number: 7,
            block_timestamp: time(7),
            root: batch.root(),
        };
        let proofs = batch.proofs(&record).unwrap();
        assert_eq!(proofs.len(), 5);
        for (proof, hash) in proofs.iter().zip(&hashes) {
            assert_eq!(proof.hash, hash.to_hex());
            assert_eq!(proof.block_timestamp, time(7));
            proof.verify_against(&record).unwrap();
        }
        let mut swapped = proofs[0].clone();
        swapped.hash = proofs[1].hash.clone();
        assert!(swapped.verify_against(&record).is_err());
        record.root = hashes[0];
        assert!(batch.proofs(&record).is_err());
    }

    #[test]
    fn a_contract_call_follows_the_abi() {
        let selector = |signature| {
            let call = bytes32_call(signature, &leaf_hash(b""));
            legalis_crypto::encoding::hex_encode(&call[..4])
        };
        // The selector known from every ERC-20 token.
        assert_eq!(selector("transfer(address,uint256)"), "a9059cbb");
        let contract = AnchorContract::new("0xcontract123", "ethereum");
        assert_eq!(contract.methods.len(), 3);
        let root = Digest::from_bytes([0x5a; 32]);
        // Computed with another program.
        for (call, start) in [
            (contract.anchor_calldata(&root), [0xee, 0xcd, 0xf9, 0x27]),
            (contract.verify_calldata(&root), [0x75, 0xe3, 0x66, 0x16]),
            (
                contract.get_anchor_calldata(&root),
                [0x7f, 0xeb, 0x51, 0xd9],
            ),
        ] {
            assert_eq!(call, [&start[..], &[0x5a; 32]].concat());
        }
    }

    #[test]
    fn a_single_anchor_is_checked() {
        let cid = Cid::from_bytes(b"a", "dag-json");
        let recorded = RecordedRoot {
            network: "ethereum".to_string(),
            tx_id: "0x1".to_string(),
            block_number: 7,
            block_timestamp: time(7),
            root: legalis_crypto::hash::sha256(b"a"),
        };
        let anchor = BlockchainAnchor::from_recorded(cid, &recorded).unwrap();
        assert_eq!((anchor.block_number, anchor.timestamp), (7, time(7)));
        for change in [
            |r: &mut RecordedRoot| r.network = "polygon".to_string(),
            |r: &mut RecordedRoot| r.tx_id = "0x2".to_string(),
            |r: &mut RecordedRoot| r.block_number = 8,
            |r: &mut RecordedRoot| r.block_timestamp = time(8),
            |r: &mut RecordedRoot| r.root = legalis_crypto::hash::sha256(b"b"),
        ] {
            let mut other = recorded.clone();
            change(&mut other);
            assert!(anchor.verify_against(&other).is_err());
        }
        let other = Cid::from_bytes(b"b", "dag-json");
        assert!(BlockchainAnchor::from_recorded(other, &recorded).is_err());
        let sha512 = legalis_crypto::multiformats::Multihash::compute(HashAlgorithm::Sha512, b"a");
        let hash = legalis_crypto::encoding::base58btc_encode(&sha512.unwrap().to_bytes());
        assert!(cid_digest(&Cid::new(hash, "raw")).is_err());
    }

    /// A chain of the contents, and what the blockchain records for it.
    fn chain_of(contents: &[&[u8]]) -> (ProvenanceChain, HashMap<String, RecordedRoot>) {
        let mut chain = ProvenanceChain::new();
        let mut ledger = HashMap::new();
        for (block, content) in (1..).zip(contents) {
            let cid = Cid::from_bytes(content, "dag-json");
            let recorded = RecordedRoot {
                network: "ethereum".to_string(),
                tx_id: format!("0x{block}"),
                block_number: block,
                block_timestamp: time(block as i64),
                root: chain.next_link(&cid).unwrap(),
            };
            chain.add_recorded(cid, &recorded, None).unwrap();
            ledger.insert(recorded.tx_id.clone(), recorded);
        }
        (chain, ledger)
    }

    fn check(chain: &ProvenanceChain, ledger: &HashMap<String, RecordedRoot>) -> LodResult<()> {
        chain.verify_against(|anchor| {
            ledger
                .get(&anchor.tx_hash)
                .cloned()
                .ok_or_else(|| LodError::InvalidUri(anchor.tx_hash.clone()))
        })
    }

    #[test]
    fn a_chain_holds_as_it_was_recorded() {
        let (mut chain, ledger) = chain_of(&[b"a", b"b", b"a", b"c"]);
        check(&chain, &ledger).unwrap();
        #[allow(deprecated)]
        let without_evidence = chain.verify();
        assert!(!without_evidence);

        // Continuing another chain is the same chain.
        let newer = chain.anchors.split_off(2);
        let forked = ProvenanceChain {
            anchors: newer,
            parent_chain: Some(Box::new(chain)),
        };
        assert_eq!(forked.len(), 4);
        check(&forked, &ledger).unwrap();
        assert!(check(&ProvenanceChain::new(), &ledger).is_err());
        let error = forked
            .verify_against(|_| Err(LodError::not_configured("an Ethereum node")))
            .unwrap_err();
        assert!(error.is_not_configured());
    }

    #[test]
    fn a_changed_chain_does_not_hold() {
        let (chain, ledger) = chain_of(&[b"a", b"b", b"a", b"c"]);
        type Change = fn(&mut Vec<BlockchainAnchor>);
        let changes: [(&str, Change); 7] = [
            ("taken out", |a| drop(a.remove(1))),
            ("first taken out", |a| drop(a.remove(0))),
            ("inserted twice", |a| a.insert(1, a[0].clone())),
            ("moved", |a| a.swap(0, 2)),
            ("moved and dated anew", |a| {
                a.swap(1, 2);
                let times = (a[2].timestamp, a[1].timestamp);
                (a[1].timestamp, a[2].timestamp) = times;
            }),
            ("other content", |a| {
                a[3].cid = Cid::from_bytes(b"forged", "dag-json");
            }),
            ("other time", |a| a[3].timestamp = time(100)),
        ];
        for (what, change) in changes {
            let mut changed = chain.clone();
            change(&mut changed.anchors);
            assert!(check(&changed, &ledger).is_err(), "{what}");
        }

        // The same contents recorded one by one, without links.
        let mut unlinked = ledger;
        for anchor in &chain.anchors {
            let recorded = unlinked.get_mut(&anchor.tx_hash).unwrap();
            recorded.root = cid_digest(&anchor.cid).unwrap();
            anchor.verify_against(recorded).unwrap();
        }
        assert!(check(&chain, &unlinked).is_err());
    }

    #[test]
    fn a_chain_takes_only_the_next_link() {
        let (mut chain, _) = chain_of(&[b"a", b"b"]);
        let cid = Cid::from_bytes(b"c", "dag-json");
        let mut recorded = RecordedRoot {
            network: "ethereum".to_string(),
            tx_id: "0x3".to_string(),
            block_number: 3,
            block_timestamp: time(1),
            root: chain.next_link(&cid).unwrap(),
        };
        assert!(
            chain.add_recorded(cid.clone(), &recorded, None).is_err(),
            "dated before the last one"
        );
        recorded.block_timestamp = time(3);
        let other = Cid::from_bytes(b"d", "dag-json");
        assert!(chain.add_recorded(other, &recorded, None).is_err());
        chain.add_recorded(cid, &recorded, None).unwrap();
        assert_eq!(chain.len(), 3);
    }

    #[test]
    fn test_provenance_chain_empty() {
        let chain = ProvenanceChain::new();
        assert!(chain.is_empty());
        assert_eq!(chain.len(), 0);
    }

    #[test]
    fn test_registry_list_cids() {
        let mut registry = AnchorRegistry::new();

        let cid1 = Cid::new("QmTest1", "dag-json");
        let cid2 = Cid::new("QmTest2", "dag-json");

        registry.register(at_genesis(cid1, "ethereum", "0x1", 1));
        registry.register(at_genesis(cid2, "ethereum", "0x2", 2));

        let cids = registry.list_cids();
        assert_eq!(cids.len(), 2);
    }
}
