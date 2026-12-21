//! RFC 6962 Merkle trees over SHA-256.
//!
//! * Leaf hash: `SHA-256(0x00 || data)`; node hash:
//!   `SHA-256(0x01 || left || right)`; empty tree: `SHA-256("")`
//!   (RFC 6962 §2.1). The distinct prefixes stop a leaf from being passed
//!   off as an internal node.
//! * [`MerkleTree`]: an append-only builder with historical roots, inclusion
//!   proofs and consistency proofs.
//! * [`verify_inclusion`] / [`verify_consistency`]: the RFC 9162 §2.1.3.2 /
//!   §2.1.4.2 verification algorithms, usable without the tree.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::merkle::{leaf_hash, verify_inclusion, MerkleTree};
//!
//! let tree = {
//!     let mut t = MerkleTree::new();
//!     for i in 0..10u8 {
//!         t.push(&[i]);
//!     }
//!     t
//! };
//! let proof = tree.inclusion_proof(7, 10)?;
//! verify_inclusion(&leaf_hash(&[7]), 7, 10, proof.path(), &tree.root())?;
//! assert!(verify_inclusion(&leaf_hash(&[8]), 7, 10, proof.path(), &tree.root()).is_err());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod proof;
mod tree;

pub use proof::{
    ConsistencyProof, InclusionProof, MAX_PROOF_LEN, verify_consistency, verify_inclusion,
};
pub use tree::MerkleTree;

use crate::hash::{Digest, sha256};

/// RFC 6962 leaf hash: `SHA-256(0x00 || data)`.
#[must_use]
pub fn leaf_hash(data: &[u8]) -> Digest<32> {
    prefixed_sha256(0x00, &[data])
}

/// RFC 6962 interior node hash: `SHA-256(0x01 || left || right)`.
#[must_use]
pub fn node_hash(left: &Digest<32>, right: &Digest<32>) -> Digest<32> {
    prefixed_sha256(0x01, &[left.as_bytes(), right.as_bytes()])
}

/// Root of the empty tree: `SHA-256("")`.
#[must_use]
pub fn empty_root() -> Digest<32> {
    sha256(b"")
}

fn prefixed_sha256(prefix: u8, parts: &[&[u8]]) -> Digest<32> {
    let mut buf = Vec::with_capacity(1 + parts.iter().map(|p| p.len()).sum::<usize>());
    buf.push(prefix);
    for p in parts {
        buf.extend_from_slice(p);
    }
    sha256(&buf)
}

#[cfg(test)]
mod tests;
