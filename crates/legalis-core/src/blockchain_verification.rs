//! Statute proofs: content digests, Merkle batch proofs, and anchoring on a
//! block chain.
//!
//! # What a proof is
//!
//! A [`StatuteProof`] holds the canonical content digest of a statute
//! ([`crate::digest::statute_digest_prefixed`]: RFC 8785 canonical JSON of
//! every field, SHA-256 under the domain [`crate::digest::STATUTE_DOMAIN`],
//! written `sha256:<hex>`). Changing any field of the statute (the effect
//! type, a parameter, an exception, the temporal validity, ...) changes the
//! digest, and [`OnChainVerifier::verify_proof`] compares digests in
//! constant time.
//!
//! A [`BatchProof`] commits to many statutes with an RFC 6962 Merkle tree
//! (leaf `SHA-256(0x00 || digest)`, node `SHA-256(0x01 || left || right)`,
//! through `legalis_crypto::merkle`); [`BatchVerifier::verify_batch`]
//! recomputes the root, and [`StatuteInclusionProof`] shows that one statute
//! is in a batch without the others.
//!
//! # What a proof is not
//!
//! A digest proves *integrity* (this is the statute that was hashed), not
//! *authorship* or *time*. [`OnChainVerifier::store_proof`] keeps proofs in
//! this process's memory only; nothing is written to a chain.
//! [`StatuteProof::with_tx_details`] records a transaction hash and block
//! number that someone *claims*, and [`StatuteProof::has_tx_details`] only
//! says whether such a claim is present. To put a digest on Ethereum and to
//! check such a claim against the chain, use the `ethereum` module (cargo
//! feature `ethereum`), which talks JSON-RPC to a node through legalis-net.
//!
//! # Format versions
//!
//! Proofs made by this release write `content_hash` and `merkle_root` as
//! `sha256:<hex>`. Proofs made by 0.1.6 hold a bare 64-digit hex string over
//! fewer fields (no effect type, parameters, exceptions or temporal
//! validity, and the display text of the conditions); they never pass
//! [`OnChainVerifier::verify_proof`] and can be checked, for migration only,
//! with [`OnChainVerifier::verify_proof_legacy_v016`].

use crate::Statute;
use crate::clock::{Clock, SystemClock};
use legalis_crypto::{Digest, HashAlgorithm, PrefixedDigest};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

#[cfg(feature = "ethereum")]
pub mod ethereum;

#[cfg(test)]
mod tests;

/// Blockchain network for verification
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum BlockchainNetwork {
    /// Ethereum mainnet
    EthereumMainnet,
    /// Ethereum testnet (Goerli)
    EthereumGoerli,
    /// Polygon
    Polygon,
    /// Arbitrum
    Arbitrum,
    /// Optimism
    Optimism,
    /// Binance Smart Chain
    BinanceSmartChain,
    /// Avalanche
    Avalanche,
}

impl BlockchainNetwork {
    /// The EIP-155 chain id of the network: Ethereum mainnet 1, Goerli 5,
    /// Polygon PoS 137, Arbitrum One 42161, OP Mainnet 10, BNB Smart Chain
    /// 56, Avalanche C-Chain 43114 (as registered in the ethereum-lists
    /// chain registry, chainid.network).
    ///
    /// ```
    /// use legalis_core::blockchain_verification::BlockchainNetwork;
    ///
    /// assert_eq!(BlockchainNetwork::EthereumMainnet.chain_id(), 1);
    /// assert_eq!(BlockchainNetwork::Polygon.chain_id(), 137);
    /// ```
    #[must_use]
    pub const fn chain_id(self) -> u64 {
        match self {
            BlockchainNetwork::EthereumMainnet => 1,
            BlockchainNetwork::EthereumGoerli => 5,
            BlockchainNetwork::Polygon => 137,
            BlockchainNetwork::Arbitrum => 42161,
            BlockchainNetwork::Optimism => 10,
            BlockchainNetwork::BinanceSmartChain => 56,
            BlockchainNetwork::Avalanche => 43114,
        }
    }
}

impl fmt::Display for BlockchainNetwork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BlockchainNetwork::EthereumMainnet => write!(f, "Ethereum Mainnet"),
            BlockchainNetwork::EthereumGoerli => write!(f, "Ethereum Goerli"),
            BlockchainNetwork::Polygon => write!(f, "Polygon"),
            BlockchainNetwork::Arbitrum => write!(f, "Arbitrum"),
            BlockchainNetwork::Optimism => write!(f, "Optimism"),
            BlockchainNetwork::BinanceSmartChain => write!(f, "Binance Smart Chain"),
            BlockchainNetwork::Avalanche => write!(f, "Avalanche"),
        }
    }
}

/// Integrity proof of one statute: its canonical content digest.
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StatuteProof {
    /// The statute ID
    pub statute_id: String,
    /// Canonical content digest, `sha256:<hex>` (0.1.6: bare hex over
    /// fewer fields, see the module documentation).
    pub content_hash: String,
    /// RFC 6962 Merkle root of the one-leaf tree over the digest,
    /// `sha256:<hex>`.
    pub merkle_root: String,
    /// Timestamp of proof generation (seconds since the Unix epoch, from
    /// the clock of the verifier that made the proof; not evidence of time).
    pub timestamp: u64,
    /// Blockchain network
    pub network: BlockchainNetwork,
    /// Transaction hash *claimed* to anchor the proof (not verified here).
    pub tx_hash: Option<String>,
    /// Block number *claimed* to include the transaction (not verified
    /// here).
    pub block_number: Option<u64>,
}

impl StatuteProof {
    /// Create a new statute proof, timestamped with the system clock.
    pub fn new(
        statute_id: String,
        content_hash: String,
        merkle_root: String,
        network: BlockchainNetwork,
    ) -> Self {
        Self::new_at(
            statute_id,
            content_hash,
            merkle_root,
            network,
            unix_seconds(&SystemClock),
        )
    }

    /// Create a new statute proof with the given timestamp (seconds since
    /// the Unix epoch).
    pub fn new_at(
        statute_id: String,
        content_hash: String,
        merkle_root: String,
        network: BlockchainNetwork,
        timestamp: u64,
    ) -> Self {
        Self {
            statute_id,
            content_hash,
            merkle_root,
            timestamp,
            network,
            tx_hash: None,
            block_number: None,
        }
    }

    /// Record a transaction hash and block number that are *claimed* to
    /// anchor this proof. Nothing is checked: use the `ethereum` module
    /// (feature `ethereum`) to anchor a proof or to verify such a claim
    /// against the chain.
    pub fn with_tx_details(mut self, tx_hash: String, block_number: u64) -> Self {
        self.tx_hash = Some(tx_hash);
        self.block_number = Some(block_number);
        self
    }

    /// Whether the proof carries transaction details (a claim; nothing is
    /// checked against a chain).
    pub fn has_tx_details(&self) -> bool {
        self.tx_hash.is_some() && self.block_number.is_some()
    }

    /// Whether the proof carries transaction details.
    ///
    /// Despite the name this checks no chain: it is
    /// [`StatuteProof::has_tx_details`].
    #[deprecated(
        since = "0.1.7",
        note = "checks no chain; use StatuteProof::has_tx_details for the claim, and blockchain_verification::ethereum::EthereumAnchor::verify_proof_on_chain (feature `ethereum`) to verify it"
    )]
    pub fn is_on_chain(&self) -> bool {
        self.has_tx_details()
    }

    /// The content digest, when `content_hash` is in the format of this
    /// release (`sha256:<hex>`).
    pub fn digest(&self) -> Option<Digest<32>> {
        parse_sha256(&self.content_hash)
    }
}

/// On-chain statute verifier
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::blockchain_verification::{OnChainVerifier, BlockchainNetwork};
///
/// let statute = Statute::new("statute-001", "Test Statute", Effect::new(EffectType::Grant, "Test effect"));
///
/// let verifier = OnChainVerifier::new(BlockchainNetwork::EthereumGoerli);
/// let proof = verifier.try_generate_proof(&statute).unwrap();
///
/// assert_eq!(proof.statute_id, "statute-001");
/// assert!(proof.content_hash.starts_with("sha256:"));
/// assert!(verifier.verify_proof(&statute, &proof));
///
/// // Any change to the statute breaks the proof.
/// let revoked = Statute::new("statute-001", "Test Statute", Effect::new(EffectType::Revoke, "Test effect"));
/// assert!(!verifier.verify_proof(&revoked, &proof));
/// ```
pub struct OnChainVerifier {
    network: BlockchainNetwork,
    proofs: HashMap<String, StatuteProof>,
    clock: Arc<dyn Clock>,
}

impl OnChainVerifier {
    /// Create a new verifier that timestamps proofs with the system clock.
    pub fn new(network: BlockchainNetwork) -> Self {
        Self {
            network,
            proofs: HashMap::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Use `clock` for the timestamps of generated proofs.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The network of this verifier.
    pub fn network(&self) -> BlockchainNetwork {
        self.network
    }

    /// Generate the integrity proof of a statute.
    ///
    /// # Errors
    ///
    /// [`VerificationError::InvalidProof`] when the canonical digest of the
    /// statute cannot be computed (not expected for any statute; see
    /// [`crate::digest::DigestError`]).
    pub fn try_generate_proof(&self, statute: &Statute) -> Result<StatuteProof, VerificationError> {
        let digest = statute_digest(statute)?;
        let merkle_root = format_sha256(&merkle_root_of(std::slice::from_ref(&digest)));
        Ok(StatuteProof::new_at(
            statute.id.clone(),
            format_sha256(&digest),
            merkle_root,
            self.network,
            unix_seconds(self.clock.as_ref()),
        ))
    }

    /// Generate the integrity proof of a statute.
    ///
    /// If the digest cannot be computed (not expected), the proof carries an
    /// empty `content_hash`, which never verifies.
    #[deprecated(
        since = "0.1.7",
        note = "use OnChainVerifier::try_generate_proof, which reports errors"
    )]
    pub fn generate_proof(&self, statute: &Statute) -> StatuteProof {
        self.try_generate_proof(statute).unwrap_or_else(|_| {
            StatuteProof::new_at(
                statute.id.clone(),
                String::new(),
                String::new(),
                self.network,
                unix_seconds(self.clock.as_ref()),
            )
        })
    }

    /// Verify a proof against a statute: the identifiers match, the content
    /// digest is the statute's (constant-time comparison) and the Merkle
    /// root is the one-leaf root of that digest. Proofs in the 0.1.6 format
    /// never verify here (see [`OnChainVerifier::verify_proof_legacy_v016`]).
    pub fn verify_proof(&self, statute: &Statute, proof: &StatuteProof) -> bool {
        self.try_verify_proof(statute, proof).is_ok()
    }

    /// As [`OnChainVerifier::verify_proof`], with the reason of a failure.
    ///
    /// # Errors
    ///
    /// [`VerificationError::NetworkMismatch`] when the proof is for
    /// another network than this verifier's; [`VerificationError::InvalidProof`]
    /// naming the check that failed.
    pub fn try_verify_proof(
        &self,
        statute: &Statute,
        proof: &StatuteProof,
    ) -> Result<(), VerificationError> {
        if proof.network != self.network {
            return Err(VerificationError::NetworkMismatch {
                expected: self.network.to_string(),
                actual: proof.network.to_string(),
            });
        }
        if proof.statute_id != statute.id {
            return Err(invalid("the proof is for another statute id"));
        }
        let claimed = proof
            .digest()
            .ok_or_else(|| invalid("content_hash is not a sha256:<hex> digest (a 0.1.6 proof?)"))?;
        let actual = statute_digest(statute)?;
        if claimed != actual {
            return Err(invalid("the statute does not match the content digest"));
        }
        let root = parse_sha256(&proof.merkle_root)
            .ok_or_else(|| invalid("merkle_root is not a sha256:<hex> digest"))?;
        if root != merkle_root_of(std::slice::from_ref(&actual)) {
            return Err(invalid("merkle_root does not match the content digest"));
        }
        Ok(())
    }

    /// Checks a proof made by legalis-core 0.1.6 (bare hex `content_hash`).
    /// Read path for old records only: that hash covers the id, title,
    /// effect description, the `Debug` text of the preconditions, the
    /// jurisdiction and the version, concatenated without separators, so
    /// different statutes can share it (a Grant and a Revoke with the same
    /// description, for one). Re-issue the proof with
    /// [`OnChainVerifier::try_generate_proof`].
    #[must_use]
    pub fn verify_proof_legacy_v016(&self, statute: &Statute, proof: &StatuteProof) -> bool {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(statute.id.as_bytes());
        buf.extend_from_slice(statute.title.as_bytes());
        buf.extend_from_slice(statute.effect.description.as_bytes());
        for condition in &statute.preconditions {
            buf.extend_from_slice(format!("{:?}", condition).as_bytes());
        }
        if let Some(jurisdiction) = &statute.jurisdiction {
            buf.extend_from_slice(jurisdiction.as_bytes());
        }
        buf.extend_from_slice(statute.version.to_string().as_bytes());
        let Ok(expected) = Digest::<32>::from_hex(&proof.content_hash) else {
            return false;
        };
        proof.statute_id == statute.id && legalis_crypto::hash::sha256(&buf) == expected
    }

    /// Keep a proof in this verifier's in-memory registry (one per statute
    /// id). Nothing is written to a chain; see the `ethereum` module
    /// (feature `ethereum`) for anchoring.
    ///
    /// # Errors
    ///
    /// [`VerificationError::DuplicateProof`] when a proof for the statute
    /// id is already stored.
    pub fn store_proof(&mut self, proof: StatuteProof) -> Result<(), VerificationError> {
        if self.proofs.contains_key(&proof.statute_id) {
            return Err(VerificationError::DuplicateProof(proof.statute_id.clone()));
        }

        self.proofs.insert(proof.statute_id.clone(), proof);
        Ok(())
    }

    /// Retrieve a stored proof
    pub fn get_proof(&self, statute_id: &str) -> Option<&StatuteProof> {
        self.proofs.get(statute_id)
    }

    /// Verify a statute against its stored proof (see
    /// [`OnChainVerifier::verify_proof`]).
    ///
    /// # Errors
    ///
    /// [`VerificationError::ProofNotFound`] when no proof is stored for the
    /// statute id.
    pub fn verify_against_stored(&self, statute: &Statute) -> Result<bool, VerificationError> {
        let proof = self
            .proofs
            .get(&statute.id)
            .ok_or_else(|| VerificationError::ProofNotFound(statute.id.clone()))?;

        Ok(self.verify_proof(statute, proof))
    }

    /// Get number of stored proofs
    pub fn proof_count(&self) -> usize {
        self.proofs.len()
    }

    /// Clear all stored proofs
    pub fn clear_proofs(&mut self) {
        self.proofs.clear();
    }
}

/// Batch verifier for multiple statutes
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::blockchain_verification::{BatchVerifier, BlockchainNetwork};
///
/// let statute1 = Statute::new("statute-001", "First Statute", Effect::new(EffectType::Grant, "Test"));
/// let statute2 = Statute::new("statute-002", "Second Statute", Effect::new(EffectType::Obligation, "Test"));
///
/// let mut verifier = BatchVerifier::new(BlockchainNetwork::Polygon);
/// verifier.add_statute(statute1.clone());
/// verifier.add_statute(statute2);
///
/// let batch_proof = verifier.try_generate_batch_proof().unwrap();
/// assert_eq!(batch_proof.statute_count, 2);
/// assert!(verifier.verify_batch(&batch_proof));
///
/// // One statute can be shown to be in the batch without the others.
/// let inclusion = verifier.try_inclusion_proof(0).unwrap();
/// assert!(inclusion.verify(&statute1, &batch_proof.merkle_root).is_ok());
/// ```
pub struct BatchVerifier {
    network: BlockchainNetwork,
    statutes: Vec<Statute>,
    clock: Arc<dyn Clock>,
}

impl BatchVerifier {
    /// Create a new batch verifier that timestamps proofs with the system
    /// clock.
    pub fn new(network: BlockchainNetwork) -> Self {
        Self {
            network,
            statutes: Vec::new(),
            clock: Arc::new(SystemClock),
        }
    }

    /// Use `clock` for the timestamps of generated proofs.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Add a statute to the batch
    pub fn add_statute(&mut self, statute: Statute) {
        self.statutes.push(statute);
    }

    fn digests(&self) -> Result<Vec<Digest<32>>, VerificationError> {
        self.statutes.iter().map(statute_digest).collect()
    }

    /// Generate a batch proof: one proof per statute, in insertion order,
    /// and the RFC 6962 Merkle root over their digests.
    ///
    /// # Errors
    ///
    /// [`VerificationError::InvalidProof`] when a digest cannot be computed
    /// (not expected).
    pub fn try_generate_batch_proof(&self) -> Result<BatchProof, VerificationError> {
        let verifier = OnChainVerifier::new(self.network).with_clock(self.clock.clone());
        let individual_proofs = self
            .statutes
            .iter()
            .map(|s| verifier.try_generate_proof(s))
            .collect::<Result<Vec<_>, _>>()?;
        let merkle_root = format_sha256(&merkle_root_of(&self.digests()?));
        Ok(BatchProof {
            statute_count: self.statutes.len(),
            merkle_root,
            individual_proofs,
            network: self.network,
            timestamp: unix_seconds(self.clock.as_ref()),
        })
    }

    /// Generate a batch proof for all statutes.
    ///
    /// If a digest cannot be computed (not expected), the proof carries an
    /// empty Merkle root, which never verifies.
    #[deprecated(
        since = "0.1.7",
        note = "use BatchVerifier::try_generate_batch_proof, which reports errors"
    )]
    pub fn generate_batch_proof(&self) -> BatchProof {
        self.try_generate_batch_proof()
            .unwrap_or_else(|_| BatchProof {
                statute_count: self.statutes.len(),
                merkle_root: String::new(),
                individual_proofs: Vec::new(),
                network: self.network,
                timestamp: unix_seconds(self.clock.as_ref()),
            })
    }

    /// Verify the batch proof against the statutes of this verifier: the
    /// count, every individual proof in order, and the Merkle root
    /// recomputed from the statutes.
    pub fn verify_batch(&self, batch_proof: &BatchProof) -> bool {
        self.try_verify_batch(batch_proof).is_ok()
    }

    /// As [`BatchVerifier::verify_batch`], with the reason of a failure.
    ///
    /// # Errors
    ///
    /// [`VerificationError::NetworkMismatch`] when the batch or one of its
    /// proofs is for another network than this verifier's;
    /// [`VerificationError::InvalidProof`] naming the check that failed.
    pub fn try_verify_batch(&self, batch_proof: &BatchProof) -> Result<(), VerificationError> {
        if batch_proof.network != self.network {
            return Err(VerificationError::NetworkMismatch {
                expected: self.network.to_string(),
                actual: batch_proof.network.to_string(),
            });
        }
        if batch_proof.statute_count != self.statutes.len()
            || batch_proof.individual_proofs.len() != self.statutes.len()
        {
            return Err(invalid("the batch holds a different number of statutes"));
        }
        let verifier = OnChainVerifier::new(self.network);
        for (statute, proof) in self.statutes.iter().zip(&batch_proof.individual_proofs) {
            verifier.try_verify_proof(statute, proof)?;
        }
        let claimed = parse_sha256(&batch_proof.merkle_root)
            .ok_or_else(|| invalid("merkle_root is not a sha256:<hex> digest"))?;
        if claimed != merkle_root_of(&self.digests()?) {
            return Err(invalid("the Merkle root does not match the statutes"));
        }
        Ok(())
    }

    /// The RFC 6962 inclusion proof of the statute at `index` (insertion
    /// order) in the batch.
    ///
    /// # Errors
    ///
    /// [`VerificationError::ProofNotFound`] for an index outside the batch;
    /// [`VerificationError::InvalidProof`] when a digest cannot be computed.
    pub fn try_inclusion_proof(
        &self,
        index: usize,
    ) -> Result<StatuteInclusionProof, VerificationError> {
        let statute = self
            .statutes
            .get(index)
            .ok_or_else(|| VerificationError::ProofNotFound(format!("batch index {index}")))?;
        let tree = merkle_tree_of(&self.digests()?);
        let size = tree.len();
        let leaf_index = u64::try_from(index).map_err(|_| invalid("index out of range"))?;
        let proof = tree
            .inclusion_proof(leaf_index, size)
            .map_err(|e| invalid(&format!("inclusion proof: {e}")))?;
        Ok(StatuteInclusionProof {
            statute_id: statute.id.clone(),
            leaf_index,
            tree_size: size,
            path: proof.path().iter().map(format_sha256).collect(),
        })
    }

    /// Get number of statutes in batch
    pub fn len(&self) -> usize {
        self.statutes.len()
    }

    /// Check if batch is empty
    pub fn is_empty(&self) -> bool {
        self.statutes.is_empty()
    }
}

/// Batch proof for multiple statutes
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct BatchProof {
    /// Number of statutes in the batch
    pub statute_count: usize,
    /// RFC 6962 Merkle root over the content digests, `sha256:<hex>`
    pub merkle_root: String,
    /// Individual proofs for each statute
    pub individual_proofs: Vec<StatuteProof>,
    /// Network
    pub network: BlockchainNetwork,
    /// Timestamp
    pub timestamp: u64,
}

impl BatchProof {
    /// Get proof for a specific statute ID
    pub fn get_proof(&self, statute_id: &str) -> Option<&StatuteProof> {
        self.individual_proofs
            .iter()
            .find(|p| p.statute_id == statute_id)
    }

    /// The Merkle root, when it is in the format of this release.
    pub fn root_digest(&self) -> Option<Digest<32>> {
        parse_sha256(&self.merkle_root)
    }
}

/// RFC 6962 / RFC 9162 inclusion proof of one statute in a [`BatchProof`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct StatuteInclusionProof {
    /// The statute the proof is for.
    pub statute_id: String,
    /// Index of the statute's leaf.
    pub leaf_index: u64,
    /// Number of leaves in the tree. Not authenticated by
    /// [`StatuteInclusionProof::verify`] (RFC 9162 paths of the first leaves
    /// also verify under some larger sizes); [`StatuteInclusionProof::verify_in`]
    /// binds it to the batch.
    pub tree_size: u64,
    /// The audit path, leaf to root, as `sha256:<hex>`.
    pub path: Vec<String>,
}

impl StatuteInclusionProof {
    /// Verify that `statute` is the leaf `leaf_index` of the tree with root
    /// `merkle_root` (`sha256:<hex>`, as in [`BatchProof::merkle_root`]),
    /// with the RFC 9162 section 2.1.3.2 algorithm.
    ///
    /// # Errors
    ///
    /// [`VerificationError::InvalidProof`] when the statute id differs, the
    /// root or a path entry is malformed, or the path does not lead to the
    /// root.
    pub fn verify(&self, statute: &Statute, merkle_root: &str) -> Result<(), VerificationError> {
        if statute.id != self.statute_id {
            return Err(invalid("the inclusion proof is for another statute id"));
        }
        let root = parse_sha256(merkle_root)
            .ok_or_else(|| invalid("merkle_root is not a sha256:<hex> digest"))?;
        let path = self
            .path
            .iter()
            .map(|p| parse_sha256(p).ok_or_else(|| invalid("malformed audit path entry")))
            .collect::<Result<Vec<_>, _>>()?;
        let leaf = legalis_crypto::merkle::leaf_hash(statute_digest(statute)?.as_bytes());
        legalis_crypto::merkle::verify_inclusion(
            &leaf,
            self.leaf_index,
            self.tree_size,
            &path,
            &root,
        )
        .map_err(|_| invalid("the audit path does not lead to the Merkle root"))
    }

    /// As [`StatuteInclusionProof::verify`] against the batch's Merkle
    /// root, and the proof's `tree_size` must be the batch's size:
    /// `batch.statute_count`, which must equal the number of individual
    /// proofs. `tree_size` is authenticated only this way.
    ///
    /// # Errors
    ///
    /// [`VerificationError::InvalidProof`] when the sizes disagree, and the
    /// errors of [`StatuteInclusionProof::verify`].
    pub fn verify_in(
        &self,
        statute: &Statute,
        batch: &BatchProof,
    ) -> Result<(), VerificationError> {
        let count = u64::try_from(batch.statute_count)
            .map_err(|_| invalid("the batch size is out of range"))?;
        if batch.individual_proofs.len() != batch.statute_count {
            return Err(invalid(
                "the batch's statute count differs from its number of proofs",
            ));
        }
        if self.tree_size != count {
            return Err(invalid(
                "the inclusion proof's tree size differs from the batch size",
            ));
        }
        self.verify(statute, &batch.merkle_root)
    }
}

/// Verification errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum VerificationError {
    #[error("Proof not found for statute: {0}")]
    ProofNotFound(String),

    #[error("Duplicate proof for statute: {0}")]
    DuplicateProof(String),

    #[error("Invalid proof: {0}")]
    InvalidProof(String),

    #[error("Network mismatch: expected {expected}, got {actual}")]
    NetworkMismatch { expected: String, actual: String },

    #[error("Blockchain error: {0}")]
    BlockchainError(String),
}

fn invalid(reason: &str) -> VerificationError {
    VerificationError::InvalidProof(reason.to_string())
}

fn statute_digest(statute: &Statute) -> Result<Digest<32>, VerificationError> {
    crate::digest::statute_digest(statute)
        .map_err(|e| VerificationError::InvalidProof(format!("statute digest: {e}")))
}

fn unix_seconds(clock: &dyn Clock) -> u64 {
    u64::try_from(clock.unix_seconds()).unwrap_or(0)
}

/// `sha256:<hex>` text of a SHA-256 digest.
pub(crate) fn format_sha256(digest: &Digest<32>) -> String {
    format!("sha256:{}", digest.to_hex())
}

/// Parses `sha256:<lowercase hex>` (the strict form of
/// [`PrefixedDigest`]); anything else is `None`.
pub(crate) fn parse_sha256(text: &str) -> Option<Digest<32>> {
    let prefixed: PrefixedDigest = text.parse().ok()?;
    if prefixed.algorithm() != HashAlgorithm::Sha256 {
        return None;
    }
    prefixed.to_digest::<32>().ok()
}

fn merkle_tree_of(digests: &[Digest<32>]) -> legalis_crypto::merkle::MerkleTree {
    legalis_crypto::merkle::MerkleTree::from_leaf_hashes(
        digests
            .iter()
            .map(|d| legalis_crypto::merkle::leaf_hash(d.as_bytes())),
    )
}

/// RFC 6962 Merkle tree hash over the leaves `digests` (each leaf's data is
/// the 32 digest bytes).
pub(crate) fn merkle_root_of(digests: &[Digest<32>]) -> Digest<32> {
    merkle_tree_of(digests).root()
}
