//! Inclusion and consistency proofs and their verification (RFC 9162
//! §2.1.3.2 and §2.1.4.2).

use serde::{Deserialize, Serialize};

use super::{empty_root, node_hash};
use crate::error::{CryptoError, Result};
use crate::hash::Digest;

/// Longest proof accepted (a tree of 2^64 leaves needs at most 64 hashes;
/// a consistency proof at most one more).
pub const MAX_PROOF_LEN: usize = 65;

/// Proof that a leaf is in a tree of a given size.
///
/// Serialises as `{"leaf_index":…,"tree_size":…,"path":["<hex>",…]}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InclusionProof {
    leaf_index: u64,
    tree_size: u64,
    path: Vec<Digest<32>>,
}

impl InclusionProof {
    /// Assembles a proof received from elsewhere.
    #[must_use]
    pub fn new(leaf_index: u64, tree_size: u64, path: Vec<Digest<32>>) -> Self {
        Self {
            leaf_index,
            tree_size,
            path,
        }
    }

    /// Index of the leaf.
    #[must_use]
    pub fn leaf_index(&self) -> u64 {
        self.leaf_index
    }

    /// Size of the tree the proof is for.
    #[must_use]
    pub fn tree_size(&self) -> u64 {
        self.tree_size
    }

    /// The audit path, leaf side first.
    #[must_use]
    pub fn path(&self) -> &[Digest<32>] {
        &self.path
    }

    /// Verifies that `leaf_hash` is at [`Self::leaf_index`] in the tree
    /// whose root is `root`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] when the proof does not
    /// reproduce `root`; [`CryptoError::Malformed`] for an index outside the
    /// tree or an over-long path.
    pub fn verify(&self, leaf_hash: &Digest<32>, root: &Digest<32>) -> Result<()> {
        verify_inclusion(leaf_hash, self.leaf_index, self.tree_size, &self.path, root)
    }
}

/// Proof that a tree of `old_size` leaves is a prefix of a tree of
/// `new_size` leaves.
///
/// Serialises as `{"old_size":…,"new_size":…,"path":["<hex>",…]}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsistencyProof {
    old_size: u64,
    new_size: u64,
    path: Vec<Digest<32>>,
}

impl ConsistencyProof {
    /// Assembles a proof received from elsewhere.
    #[must_use]
    pub fn new(old_size: u64, new_size: u64, path: Vec<Digest<32>>) -> Self {
        Self {
            old_size,
            new_size,
            path,
        }
    }

    /// Size of the older tree.
    #[must_use]
    pub fn old_size(&self) -> u64 {
        self.old_size
    }

    /// Size of the newer tree.
    #[must_use]
    pub fn new_size(&self) -> u64 {
        self.new_size
    }

    /// The proof nodes.
    #[must_use]
    pub fn path(&self) -> &[Digest<32>] {
        &self.path
    }

    /// Verifies that the tree with root `old_root` is a prefix of the tree
    /// with root `new_root`.
    ///
    /// # Errors
    ///
    /// As for [`verify_consistency`].
    pub fn verify(&self, old_root: &Digest<32>, new_root: &Digest<32>) -> Result<()> {
        verify_consistency(self.old_size, self.new_size, &self.path, old_root, new_root)
    }
}

fn fail(what: &'static str) -> CryptoError {
    CryptoError::verification(what)
}

/// RFC 9162 §2.1.3.2: verifies an inclusion proof.
///
/// **Bind the size to the root.** The proof shows that `leaf_hash` leads to
/// `root`; it does not by itself prove that `root` belongs to a tree of
/// `tree_size` leaves (a path can verify under a neighbouring size whose
/// hashing directions coincide). Take `tree_size` and `root` together from
/// the same authenticated tree head (signed, anchored or locally computed),
/// never from the party supplying the proof.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `index >= tree_size` or the path is
/// longer than [`MAX_PROOF_LEN`]; [`CryptoError::VerificationFailed`] when
/// the path does not lead to `root`.
pub fn verify_inclusion(
    leaf_hash: &Digest<32>,
    index: u64,
    tree_size: u64,
    path: &[Digest<32>],
    root: &Digest<32>,
) -> Result<()> {
    let what = "Merkle inclusion proof";
    if index >= tree_size {
        return Err(CryptoError::malformed(
            what,
            "leaf index must be smaller than the tree size",
        ));
    }
    if path.len() > MAX_PROOF_LEN {
        return Err(CryptoError::malformed(what, "path too long"));
    }
    let mut fn_ = index;
    let mut sn = tree_size - 1;
    let mut r = *leaf_hash;
    for p in path {
        if sn == 0 {
            return Err(fail(what));
        }
        if fn_ & 1 == 1 || fn_ == sn {
            r = node_hash(p, &r);
            while fn_ & 1 == 0 && fn_ != 0 {
                fn_ >>= 1;
                sn >>= 1;
            }
        } else {
            r = node_hash(&r, p);
        }
        fn_ >>= 1;
        sn >>= 1;
    }
    if sn == 0 && r == *root {
        Ok(())
    } else {
        Err(fail(what))
    }
}

/// RFC 9162 §2.1.4.2: verifies a consistency proof.
///
/// As for [`verify_inclusion`], each size must come from the same
/// authenticated tree head as its root.
///
/// Edge cases, which the RFC leaves to the caller: `old_size == new_size`
/// requires an empty proof and equal roots; `old_size == 0` requires an
/// empty proof and `old_root` equal to the empty-tree hash (every tree
/// extends the empty tree).
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `old_size > new_size` or the path is
/// longer than [`MAX_PROOF_LEN`]; [`CryptoError::VerificationFailed`]
/// otherwise when the proof does not hold.
pub fn verify_consistency(
    old_size: u64,
    new_size: u64,
    path: &[Digest<32>],
    old_root: &Digest<32>,
    new_root: &Digest<32>,
) -> Result<()> {
    let what = "Merkle consistency proof";
    if old_size > new_size {
        return Err(CryptoError::malformed(
            what,
            "old size must not exceed new size",
        ));
    }
    if path.len() > MAX_PROOF_LEN {
        return Err(CryptoError::malformed(what, "path too long"));
    }
    if old_size == new_size {
        return if path.is_empty() && old_root == new_root {
            Ok(())
        } else {
            Err(fail(what))
        };
    }
    if old_size == 0 {
        return if path.is_empty() && *old_root == empty_root() {
            Ok(())
        } else {
            Err(fail(what))
        };
    }
    // 1. An empty proof cannot prove 0 < old_size < new_size.
    if path.is_empty() {
        return Err(fail(what));
    }
    // 2. Prepend old_root when old_size is a power of two.
    let mut nodes: Vec<&Digest<32>> = Vec::with_capacity(path.len() + 1);
    if old_size.is_power_of_two() {
        nodes.push(old_root);
    }
    nodes.extend(path.iter());
    // 3.–4.
    let mut fn_ = old_size - 1;
    let mut sn = new_size - 1;
    while fn_ & 1 == 1 {
        fn_ >>= 1;
        sn >>= 1;
    }
    // 5.
    let (first, rest) = nodes.split_first().ok_or_else(|| fail(what))?;
    let mut fr = **first;
    let mut sr = **first;
    // 6.
    for c in rest {
        if sn == 0 {
            return Err(fail(what));
        }
        if fn_ & 1 == 1 || fn_ == sn {
            fr = node_hash(c, &fr);
            sr = node_hash(c, &sr);
            while fn_ & 1 == 0 && fn_ != 0 {
                fn_ >>= 1;
                sn >>= 1;
            }
        } else {
            sr = node_hash(&sr, c);
        }
        fn_ >>= 1;
        sn >>= 1;
    }
    // 7.
    if fr == *old_root && sr == *new_root && sn == 0 {
        Ok(())
    } else {
        Err(fail(what))
    }
}
