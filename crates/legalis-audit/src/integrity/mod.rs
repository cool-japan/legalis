//! Integrity verification using Merkle trees.
//!
//! A [`MerkleTree`] commits to an ordered list of records with one root, and
//! a [`MerkleProof`] shows that one record is among them with O(log n)
//! hashes. The construction is that of RFC 6962 section 2.1: leaves are
//! hashed with the prefix `0x00`, inner nodes with `0x01` (so an inner node
//! can never be presented as a leaf), and an odd node is carried up instead
//! of being paired with itself. A leaf is
//!
//! `SHA-256(0x00 || domain || 0x00 || record id || content hash)`
//!
//! with the domain [`crate::contexts::MERKLE_RECORD_LEAF_DOMAIN`] and the
//! hash recomputed from every field of the record
//! ([`crate::chain::compute_record_hash`]), so that a record edited after the
//! fact gives another leaf even when its stored `record_hash` was kept.
//! Hashes are written `sha256:<hex>`.
//!
//! A proof means something only against a root obtained from a source the
//! verifier trusts: [`MerkleProof::verify_record_against`]. The `root_hash`
//! inside a proof comes from whoever made the proof.
//!
//! Trees and proofs made by 0.1.6 used a 64-bit checksum; they never verify.

pub mod blockchain;
pub mod forest;
pub mod multiparty;
pub mod parallel;
pub(crate) mod record_set;
pub mod sealed;
pub mod timestamp;
pub mod witness;

use crate::contexts::MERKLE_RECORD_LEAF_DOMAIN;
use crate::{AuditRecord, AuditResult};
use legalis_crypto::hash::Digest;
use legalis_crypto::merkle::{MAX_PROOF_LEN, node_hash};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

const HASH_PREFIX: &str = "sha256:";

fn hash_text(hash: &Digest<32>) -> String {
    record_set::root_text(hash.as_bytes())
}

/// Parses `sha256:<64 lower-case hex digits>`.
fn parse_hash(text: &str) -> Option<Digest<32>> {
    let hex = text.strip_prefix(HASH_PREFIX)?;
    if hex.bytes().any(|b| b.is_ascii_uppercase()) {
        return None;
    }
    legalis_crypto::encoding::hex_decode_array::<32>(hex)
        .ok()
        .map(Digest::from_bytes)
}

/// The leaf of `record`: over the hash recomputed from its content, or over
/// the stored hash for a record that cannot be hashed (no proof for such a
/// record ever verifies, see [`MerkleProof::verify_record`]).
fn record_leaf(record: &AuditRecord) -> Digest<32> {
    let content = crate::chain::compute_record_hash(record).unwrap_or_else(|e| {
        tracing::error!(record = %record.id, error = %e, "record cannot be hashed for the Merkle tree");
        record.record_hash.clone()
    });
    Digest::from_bytes(record_set::record_leaf(
        MERKLE_RECORD_LEAF_DOMAIN,
        record.id,
        &content,
    ))
}

/// Follows `path` from `leaf` to the root it leads to.
fn fold(leaf: Digest<32>, path: &[ProofElement]) -> Option<Digest<32>> {
    if path.len() > MAX_PROOF_LEN {
        return None;
    }
    path.iter().try_fold(leaf, |current, element| {
        let sibling = parse_hash(&element.hash)?;
        Some(if element.is_left {
            node_hash(&sibling, &current)
        } else {
            node_hash(&current, &sibling)
        })
    })
}

/// A Merkle tree node.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleNode {
    /// Hash of this node (`sha256:<hex>`)
    pub hash: String,
    /// Left child (if not a leaf)
    pub left: Option<Box<MerkleNode>>,
    /// Right child (if not a leaf)
    pub right: Option<Box<MerkleNode>>,
    /// Record ID (if this is a leaf)
    pub record_id: Option<Uuid>,
}

impl MerkleNode {
    fn leaf(record: &AuditRecord) -> (Self, Digest<32>) {
        let hash = record_leaf(record);
        let node = Self {
            hash: hash_text(&hash),
            left: None,
            right: None,
            record_id: Some(record.id),
        };
        (node, hash)
    }

    fn internal(left: (Self, Digest<32>), right: (Self, Digest<32>)) -> (Self, Digest<32>) {
        let hash = node_hash(&left.1, &right.1);
        let node = Self {
            hash: hash_text(&hash),
            left: Some(Box::new(left.0)),
            right: Some(Box::new(right.0)),
            record_id: None,
        };
        (node, hash)
    }

    /// Checks if this node is a leaf.
    pub fn is_leaf(&self) -> bool {
        self.record_id.is_some()
    }
}

/// A Merkle tree for audit trail verification (see the module
/// documentation for the construction).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleTree {
    /// Root node of the tree
    pub root: Option<MerkleNode>,
    /// Number of records in the tree
    pub record_count: usize,
}

impl MerkleTree {
    /// Creates a new Merkle tree from a list of audit records.
    ///
    /// # Example
    /// ```
    /// use legalis_audit::{AuditRecord, EventType, Actor, DecisionContext, DecisionResult};
    /// use legalis_audit::integrity::MerkleTree;
    /// use std::collections::HashMap;
    /// use uuid::Uuid;
    ///
    /// let record = AuditRecord::new(
    ///     EventType::AutomaticDecision,
    ///     Actor::System { component: "test".to_string() },
    ///     "statute-1".to_string(),
    ///     Uuid::new_v4(),
    ///     DecisionContext::default(),
    ///     DecisionResult::Deterministic {
    ///         effect_applied: "test".to_string(),
    ///         parameters: HashMap::new(),
    ///     },
    ///     None,
    /// );
    ///
    /// let tree = MerkleTree::from_records(&[record]);
    /// assert!(tree.verify());
    /// ```
    pub fn from_records(records: &[AuditRecord]) -> Self {
        Self {
            root: Self::build(records.iter().map(MerkleNode::leaf).collect()),
            record_count: records.len(),
        }
    }

    fn build(mut level: Vec<(MerkleNode, Digest<32>)>) -> Option<MerkleNode> {
        // Pairing neighbours and carrying an odd last node up gives the
        // RFC 6962 tree (split at the largest power of two below n).
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            let mut nodes = level.into_iter();
            while let Some(left) = nodes.next() {
                next.push(match nodes.next() {
                    Some(right) => MerkleNode::internal(left, right),
                    None => left,
                });
            }
            level = next;
        }
        level.pop().map(|(node, _)| node)
    }

    /// Gets the root hash of the tree (`sha256:<hex>`).
    pub fn root_hash(&self) -> Option<String> {
        self.root.as_ref().map(|r| r.hash.clone())
    }

    /// Verifies that the tree is consistent: every inner node is the hash of
    /// its children and the number of leaves is `record_count`.
    ///
    /// This says nothing about records; compare [`MerkleTree::root_hash`]
    /// with a root you trust, or build the tree from the records again.
    pub fn verify(&self) -> bool {
        match &self.root {
            Some(root) => verify_node(root).is_some_and(|(_, leaves)| leaves == self.record_count),
            None => self.record_count == 0,
        }
    }

    /// Generates a Merkle proof for a specific record.
    pub fn generate_proof(&self, record_id: Uuid) -> Option<MerkleProof> {
        let root = self.root.as_ref()?;
        let mut path = Vec::new();
        find_and_generate_proof(root, record_id, &mut path)?;
        Some(MerkleProof {
            record_id,
            path,
            root_hash: root.hash.clone(),
        })
    }

    /// Verifies a Merkle proof against this tree: the proof's record must be
    /// a leaf of the tree and the proof's path must lead from that leaf to
    /// the tree's root.
    pub fn verify_proof(&self, proof: &MerkleProof) -> bool {
        let Some(root) = &self.root else {
            return false;
        };
        let Some(root_hash) = parse_hash(&root.hash) else {
            return false;
        };
        let leaf = find_and_generate_proof(root, proof.record_id, &mut Vec::new());
        proof.root_hash == root.hash
            && leaf
                .and_then(parse_hash)
                .and_then(|leaf| fold(leaf, &proof.path))
                == Some(root_hash)
    }
}

/// The hash and number of leaves of a consistent subtree.
fn verify_node(node: &MerkleNode) -> Option<(Digest<32>, usize)> {
    let stored = parse_hash(&node.hash)?;
    match (&node.left, &node.right, node.record_id) {
        (None, None, Some(_)) => Some((stored, 1)),
        (Some(left), Some(right), None) => {
            let (left, left_leaves) = verify_node(left)?;
            let (right, right_leaves) = verify_node(right)?;
            (node_hash(&left, &right) == stored).then_some((stored, left_leaves + right_leaves))
        }
        _ => None,
    }
}

/// Finds the leaf of a record, collects the path from it to `node`, and
/// returns the leaf's hash.
fn find_and_generate_proof<'a>(
    node: &'a MerkleNode,
    record_id: Uuid,
    path: &mut Vec<ProofElement>,
) -> Option<&'a str> {
    if node.is_leaf() {
        return (node.record_id == Some(record_id)).then_some(node.hash.as_str());
    }
    let (left, right) = (node.left.as_ref()?, node.right.as_ref()?);
    let (leaf, hash, is_left) = match find_and_generate_proof(left, record_id, path) {
        Some(leaf) => (leaf, &right.hash, false),
        None => (
            find_and_generate_proof(right, record_id, path)?,
            &left.hash,
            true,
        ),
    };
    path.push(ProofElement {
        hash: hash.clone(),
        is_left,
    });
    Some(leaf)
}

/// A Merkle proof for a specific record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MerkleProof {
    /// The record ID being proven
    pub record_id: Uuid,
    /// Path from leaf to root
    pub path: Vec<ProofElement>,
    /// The root hash the prover claims
    pub root_hash: String,
}

impl MerkleProof {
    /// 0.1.6 entry point. A root alone cannot verify a proof (the record is
    /// missing), so this always answers `false`; 0.1.6 only compared
    /// `root_hash` with the claim inside the proof and accepted any path.
    #[deprecated(
        since = "0.1.7",
        note = "a proof cannot be checked without its record; use verify_record_against(record, root) or MerkleTree::verify_proof"
    )]
    pub fn verify(&self, root_hash: &str) -> bool {
        let _ = root_hash;
        false
    }

    /// Verifies that `record` is one of the records under `trusted_root`
    /// (`sha256:<hex>`, from a source you trust: a signature, an anchor,
    /// your own tree). The record's own hash is recomputed first.
    pub fn verify_record_against(&self, record: &AuditRecord, trusted_root: &str) -> bool {
        self.root_hash == trusted_root && self.verify_record(record)
    }

    /// Verifies that the path leads from `record` to the proof's own
    /// `root_hash`. Whoever made the proof chose that root, so this shows
    /// membership only if you compare `root_hash` with a trusted root
    /// yourself; [`MerkleProof::verify_record_against`] does both.
    ///
    /// A record whose stored hash does not match its content (0.1.6 records
    /// included) is refused.
    pub fn verify_record(&self, record: &AuditRecord) -> bool {
        record.id == self.record_id
            && record.try_verify().is_ok()
            && parse_hash(&self.root_hash)
                .is_some_and(|root| fold(record_leaf(record), &self.path) == Some(root))
    }
}

/// An element in a Merkle proof path.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProofElement {
    /// Hash of the sibling node (`sha256:<hex>`)
    pub hash: String,
    /// Whether the sibling is on the left
    pub is_left: bool,
}

/// Batch verification of multiple records.
pub struct BatchVerifier {
    proofs: HashMap<Uuid, MerkleProof>,
    trusted_root: Option<String>,
}

impl BatchVerifier {
    /// Creates a new batch verifier without a trusted root: it checks each
    /// record against its proof's own claim ([`MerkleProof::verify_record`]).
    /// Use [`BatchVerifier::with_trusted_root`] to establish membership.
    pub fn new() -> Self {
        Self {
            proofs: HashMap::new(),
            trusted_root: None,
        }
    }

    /// Creates a batch verifier that accepts only proofs for `root`
    /// (`sha256:<hex>`, from a source you trust).
    pub fn with_trusted_root(root: impl Into<String>) -> Self {
        Self {
            proofs: HashMap::new(),
            trusted_root: Some(root.into()),
        }
    }

    /// Adds a proof to the batch.
    pub fn add_proof(&mut self, proof: MerkleProof) {
        self.proofs.insert(proof.record_id, proof);
    }

    /// Verifies every record with its proof. `Ok(false)` when a record has
    /// no proof in the batch, when a proof does not verify, or when two
    /// proofs claim different roots.
    pub fn verify_all(&self, records: &[AuditRecord]) -> AuditResult<bool> {
        let mut root = self.trusted_root.as_deref();
        for record in records {
            let Some(proof) = self.proofs.get(&record.id) else {
                return Ok(false);
            };
            let expected = *root.get_or_insert(proof.root_hash.as_str());
            if !proof.verify_record_against(record, expected) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Returns the number of proofs in the batch.
    pub fn len(&self) -> usize {
        self.proofs.len()
    }

    /// Checks if the batch is empty.
    pub fn is_empty(&self) -> bool {
        self.proofs.is_empty()
    }
}

impl Default for BatchVerifier {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn create_test_record(statute_id: &str) -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute_id.to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "test".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_merkle_tree_creation() {
        let records = vec![
            create_test_record("statute-1"),
            create_test_record("statute-2"),
            create_test_record("statute-3"),
        ];

        let tree = MerkleTree::from_records(&records);
        assert!(tree.root.is_some());
        assert_eq!(tree.record_count, 3);
        assert!(tree.verify());
    }

    #[test]
    fn test_empty_tree() {
        let tree = MerkleTree::from_records(&[]);
        assert!(tree.root.is_none());
        assert_eq!(tree.record_count, 0);
        assert!(tree.verify());
    }

    #[test]
    fn test_single_record_tree() {
        let records = vec![create_test_record("statute-1")];
        let tree = MerkleTree::from_records(&records);
        assert!(tree.root.is_some());
        assert!(tree.verify());
    }

    #[test]
    fn test_merkle_proof() {
        let records = vec![
            create_test_record("statute-1"),
            create_test_record("statute-2"),
            create_test_record("statute-3"),
            create_test_record("statute-4"),
        ];

        let tree = MerkleTree::from_records(&records);
        let record_id = records[1].id;

        let proof = tree.generate_proof(record_id).unwrap();
        assert_eq!(proof.record_id, record_id);
        assert!(proof.verify_record(&records[1]));
    }

    #[test]
    fn test_batch_verifier() {
        let records = vec![
            create_test_record("statute-1"),
            create_test_record("statute-2"),
            create_test_record("statute-3"),
        ];

        let tree = MerkleTree::from_records(&records);
        let mut verifier = BatchVerifier::new();

        for record in &records {
            if let Some(proof) = tree.generate_proof(record.id) {
                verifier.add_proof(proof);
            }
        }

        assert_eq!(verifier.len(), 3);
        assert!(verifier.verify_all(&records).unwrap());
    }

    #[test]
    fn test_proof_verification_fails_for_wrong_record() {
        let records = vec![
            create_test_record("statute-1"),
            create_test_record("statute-2"),
        ];

        let tree = MerkleTree::from_records(&records);
        let proof = tree.generate_proof(records[0].id).unwrap();

        // Try to verify with wrong record
        assert!(!proof.verify_record(&records[1]));
    }

    #[test]
    fn test_large_tree() {
        let records: Vec<_> = (0..100)
            .map(|i| create_test_record(&format!("statute-{}", i)))
            .collect();

        let tree = MerkleTree::from_records(&records);
        assert!(tree.verify());
        assert_eq!(tree.record_count, 100);

        // Test proof for a random record
        let proof = tree.generate_proof(records[42].id).unwrap();
        assert!(proof.verify_record(&records[42]));
    }

    fn fixed(n: u8) -> AuditRecord {
        let mut record = create_test_record("s");
        record.id = Uuid::from_u128(u128::from(n));
        record.try_relink(None).unwrap();
        record
    }

    /// The hashes come from an independent python3 implementation of
    /// RFC 6962 section 2.1 (recursive split at the largest power of two)
    /// over `leaf(i) = sha256(00 || domain || 00 || uuid(i) || "sha256:aa")`.
    #[test]
    fn root_matches_an_independent_rfc_6962_implementation() {
        for (n, expected) in [
            (
                1u128,
                "e5b33cdde69630a57e53953a08275c158135728d7419e986b497066a00d7e0dc",
            ),
            (
                2u128,
                "0788ba48d5aa7e3ac8f480eeadd932c1f8861309f1e08ccf5e73121418ebd213",
            ),
            (
                3u128,
                "2a15d8209097a5bc03ac695943471523abad0b033da1592f001805b0a81b6a27",
            ),
            (
                5u128,
                "9e055d95457222798a2cd437a0dbf43f51c9e0d5f4da492aa7103c4c5bc608ab",
            ),
            (
                7u128,
                "a7fb1afeabd6110ee9946b3513b0f9f66e5e2396f57f129563bc36125e0ddfe4",
            ),
            (
                8u128,
                "69e6aa483d5c81bd598e016bbf576530dffb2a72c1e0e2154392bad3c4d983cc",
            ),
        ] {
            let level: Vec<(MerkleNode, Digest<32>)> = (1..=n)
                .map(|i| {
                    let hash = Digest::from_bytes(record_set::record_leaf(
                        MERKLE_RECORD_LEAF_DOMAIN,
                        Uuid::from_u128(i),
                        "sha256:aa",
                    ));
                    let node = MerkleNode {
                        hash: hash_text(&hash),
                        left: None,
                        right: None,
                        record_id: Some(Uuid::from_u128(i)),
                    };
                    (node, hash)
                })
                .collect();
            let count = level.len();
            let root = MerkleTree::build(level).expect("root");
            assert_eq!(root.hash, format!("sha256:{expected}"), "n = {n}");
            let tree = MerkleTree {
                root: Some(root),
                record_count: count,
            };
            assert!(tree.verify());
        }
    }

    #[test]
    fn proofs_verify_for_every_size_and_position() {
        for n in 1..=17u8 {
            let records: Vec<_> = (1..=n).map(fixed).collect();
            let tree = MerkleTree::from_records(&records);
            let root = tree.root_hash().expect("root");
            for (i, record) in records.iter().enumerate() {
                let proof = tree.generate_proof(record.id).expect("proof");
                assert!(tree.verify_proof(&proof));
                assert!(proof.verify_record_against(record, &root));
                let other = &records[(i + 1) % records.len()];
                if other.id != record.id {
                    assert!(!proof.verify_record(other));
                    let mut relabelled = proof.clone();
                    relabelled.record_id = other.id;
                    assert!(!relabelled.verify_record(other));
                    assert!(!tree.verify_proof(&relabelled));
                }
            }
        }
    }

    #[test]
    fn forged_proofs_are_rejected() {
        let records: Vec<_> = (1..=5).map(fixed).collect();
        let tree = MerkleTree::from_records(&records);
        let root = tree.root_hash().expect("root");
        let good = tree.generate_proof(records[1].id).expect("proof");
        let broken = |change: &dyn Fn(&mut MerkleProof)| {
            let mut proof = good.clone();
            change(&mut proof);
            assert!(!tree.verify_proof(&proof));
            assert!(!proof.verify_record_against(&records[1], &root));
        };
        broken(&|p| p.path.clear());
        broken(&|p| p.path[0].is_left = !p.path[0].is_left);
        broken(&|p| p.path[1].hash = p.path[0].hash.clone());
        broken(&|p| p.path[0].hash = "zz".into());
        broken(&|p| p.path[0].hash = p.path[0].hash.to_uppercase());
        broken(&|p| p.path.extend(vec![p.path[0].clone(); 100]));
        broken(&|p| p.root_hash = format!("sha256:{}", "0".repeat(64)));
        #[allow(deprecated)]
        {
            assert!(!good.verify(&root));
        }

        // A proof for the attacker's own tree is consistent in itself but
        // not a proof under the trusted root.
        let forged = fixed(99);
        let own = MerkleTree::from_records(std::slice::from_ref(&forged));
        let proof = own.generate_proof(forged.id).expect("proof");
        assert!(proof.verify_record(&forged));
        assert!(!proof.verify_record_against(&forged, &root));
        assert!(!tree.verify_proof(&proof));
        let mut batch = BatchVerifier::with_trusted_root(root);
        batch.add_proof(proof);
        assert!(!batch.verify_all(&[forged]).expect("batch"));
    }

    #[test]
    fn an_edited_record_changes_the_root_and_fails_its_proof() {
        let records: Vec<_> = (1..=4).map(fixed).collect();
        let tree = MerkleTree::from_records(&records);
        let mut edited = records.clone();
        edited[2].statute_id = "forged".into();
        assert_ne!(
            MerkleTree::from_records(&edited).root_hash(),
            tree.root_hash()
        );
        let proof = tree.generate_proof(edited[2].id).expect("proof");
        assert!(proof.verify_record(&records[2]));
        assert!(!proof.verify_record(&edited[2]));
    }

    #[test]
    fn an_inner_node_is_not_a_leaf() {
        let records: Vec<_> = (1..=4).map(fixed).collect();
        let tree = MerkleTree::from_records(&records);
        // The tree cut off above its leaves, inner nodes relabelled as leaves.
        let mut cut = tree.clone();
        let root = cut.root.as_mut().expect("root");
        for (i, child) in [root.left.as_mut(), root.right.as_mut()]
            .into_iter()
            .flatten()
            .enumerate()
        {
            child.left = None;
            child.right = None;
            child.record_id = Some(records[i].id);
        }
        let proof = cut.generate_proof(records[0].id).expect("proof");
        assert!(!proof.verify_record(&records[0]));
        assert!(!tree.verify_proof(&proof));
        // The same root for a different number of records is noticed.
        assert!(!cut.verify());
    }

    #[test]
    fn a_batch_without_a_proof_for_a_record_fails() {
        let records: Vec<_> = (1..=2).map(fixed).collect();
        let tree = MerkleTree::from_records(&records);
        let mut batch = BatchVerifier::new();
        batch.add_proof(tree.generate_proof(records[0].id).expect("proof"));
        assert!(batch.verify_all(&records[..1]).expect("batch"));
        assert!(!batch.verify_all(&records).expect("batch"));
    }
}
