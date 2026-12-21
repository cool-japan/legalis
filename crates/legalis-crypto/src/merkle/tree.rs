//! The append-only RFC 6962 Merkle tree.

use super::proof::{ConsistencyProof, InclusionProof};
use super::{empty_root, leaf_hash, node_hash};
use crate::error::{CryptoError, Result};
use crate::hash::Digest;

/// An append-only Merkle tree (RFC 6962 §2.1) over SHA-256.
///
/// The tree keeps the hash of every complete (power-of-two) subtree, so
/// appending is amortised O(1), the current root is O(log n), and any
/// historical root or proof is O(log² n). Memory is about two digests per
/// leaf.
///
/// # Example
///
/// ```
/// use legalis_crypto::merkle::{leaf_hash, MerkleTree};
///
/// let mut tree = MerkleTree::new();
/// for record in [b"a".as_slice(), b"b", b"c"] {
///     tree.push(record);
/// }
/// let root = tree.root();
/// let proof = tree.inclusion_proof(1, 3)?;
/// proof.verify(&leaf_hash(b"b"), &root)?;
///
/// tree.push(b"d");
/// let grown = tree.consistency_proof(3, 4)?;
/// grown.verify(&root, &tree.root())?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Debug, Default)]
pub struct MerkleTree {
    /// `levels[h][i]` is the hash of the complete subtree of `2^h` leaves
    /// starting at leaf `i * 2^h`. `levels[0]` holds the leaf hashes.
    levels: Vec<Vec<Digest<32>>>,
}

impl MerkleTree {
    /// An empty tree.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a tree from leaf hashes (for example reloaded from storage).
    #[must_use]
    pub fn from_leaf_hashes(hashes: impl IntoIterator<Item = Digest<32>>) -> Self {
        let mut t = Self::new();
        for h in hashes {
            t.push_leaf_hash(h);
        }
        t
    }

    /// Appends a record (hashed as an RFC 6962 leaf). Returns its index.
    pub fn push(&mut self, data: &[u8]) -> u64 {
        self.push_leaf_hash(leaf_hash(data))
    }

    /// Appends an already computed leaf hash. Returns its index.
    pub fn push_leaf_hash(&mut self, hash: Digest<32>) -> u64 {
        if self.levels.is_empty() {
            self.levels.push(Vec::new());
        }
        let mut carry = hash;
        let mut h = 0;
        loop {
            if self.levels.len() == h {
                self.levels.push(Vec::new());
            }
            self.levels[h].push(carry);
            let len = self.levels[h].len();
            if len % 2 == 1 {
                break;
            }
            carry = node_hash(&self.levels[h][len - 2], &self.levels[h][len - 1]);
            h += 1;
        }
        self.len() - 1
    }

    /// Number of leaves.
    #[must_use]
    pub fn len(&self) -> u64 {
        self.levels.first().map_or(0, |l| l.len() as u64)
    }

    /// `true` when the tree has no leaves.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The leaf hash at `index`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `index` is out of range.
    pub fn leaf_hash_at(&self, index: u64) -> Result<Digest<32>> {
        let i = self.check_size(index.saturating_add(1), "leaf index")? - 1;
        Ok(self.levels[0][i])
    }

    /// The current root (Merkle Tree Hash of all leaves).
    #[must_use]
    pub fn root(&self) -> Digest<32> {
        let n = self.levels.first().map_or(0, Vec::len);
        self.mth(0, n)
    }

    /// The root the tree had when it held its first `size` leaves.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `size` exceeds the current size.
    pub fn root_at(&self, size: u64) -> Result<Digest<32>> {
        let n = self.check_size(size, "tree size")?;
        Ok(self.mth(0, n))
    }

    /// The inclusion proof (audit path) of leaf `index` in the tree of the
    /// first `tree_size` leaves (RFC 6962 §2.1.1).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `tree_size` exceeds the current size
    /// or `index >= tree_size`.
    pub fn inclusion_proof(&self, index: u64, tree_size: u64) -> Result<InclusionProof> {
        let n = self.check_size(tree_size, "tree size")?;
        if index >= tree_size {
            return Err(CryptoError::malformed(
                "Merkle inclusion proof request",
                "leaf index must be smaller than the tree size",
            ));
        }
        let mut path = Vec::new();
        self.path(index as usize, 0, n, &mut path);
        Ok(InclusionProof::new(index, tree_size, path))
    }

    /// The consistency proof between the tree of the first `old_size`
    /// leaves and the tree of the first `new_size` leaves (RFC 6962 §2.1.2).
    /// For `old_size == 0` or `old_size == new_size` the proof is empty.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `new_size` exceeds the current size
    /// or `old_size > new_size`.
    pub fn consistency_proof(&self, old_size: u64, new_size: u64) -> Result<ConsistencyProof> {
        let n = self.check_size(new_size, "tree size")?;
        if old_size > new_size {
            return Err(CryptoError::malformed(
                "Merkle consistency proof request",
                "old size must not exceed new size",
            ));
        }
        let mut path = Vec::new();
        if old_size > 0 && old_size < new_size {
            self.subproof(old_size as usize, 0, n, true, &mut path);
        }
        Ok(ConsistencyProof::new(old_size, new_size, path))
    }

    fn check_size(&self, size: u64, what: &'static str) -> Result<usize> {
        if size > self.len() {
            return Err(CryptoError::malformed(
                "Merkle tree request",
                format!("{what} {size} exceeds the tree size {}", self.len()),
            ));
        }
        // size <= len, and len came from a usize.
        Ok(size as usize)
    }

    /// MTH(D[lo : lo + n]). In every call made by this module, a range whose
    /// size is a power of two starts at a multiple of that size, so it is
    /// a stored complete subtree.
    fn mth(&self, lo: usize, n: usize) -> Digest<32> {
        match n {
            0 => empty_root(),
            _ if n.is_power_of_two() => {
                let h = n.trailing_zeros() as usize;
                self.levels[h][lo >> h]
            }
            _ => {
                let k = largest_power_of_two_below(n);
                node_hash(&self.mth(lo, k), &self.mth(lo + k, n - k))
            }
        }
    }

    /// PATH(m, D[lo : lo + n]), appended in RFC order (leaf side first).
    fn path(&self, m: usize, lo: usize, n: usize, out: &mut Vec<Digest<32>>) {
        if n <= 1 {
            return;
        }
        let k = largest_power_of_two_below(n);
        if m < k {
            self.path(m, lo, k, out);
            out.push(self.mth(lo + k, n - k));
        } else {
            self.path(m - k, lo + k, n - k, out);
            out.push(self.mth(lo, k));
        }
    }

    /// SUBPROOF(m, D[lo : lo + n], complete).
    fn subproof(&self, m: usize, lo: usize, n: usize, complete: bool, out: &mut Vec<Digest<32>>) {
        if m == n {
            if !complete {
                out.push(self.mth(lo, n));
            }
            return;
        }
        let k = largest_power_of_two_below(n);
        if m <= k {
            self.subproof(m, lo, k, complete, out);
            out.push(self.mth(lo + k, n - k));
        } else {
            self.subproof(m - k, lo + k, n - k, false, out);
            out.push(self.mth(lo, k));
        }
    }
}

/// The largest power of two strictly smaller than `n` (`n >= 2`).
fn largest_power_of_two_below(n: usize) -> usize {
    let p = 1usize << (usize::BITS - 1 - n.leading_zeros());
    if p == n { p >> 1 } else { p }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_of_two_split() {
        assert_eq!(largest_power_of_two_below(2), 1);
        assert_eq!(largest_power_of_two_below(3), 2);
        assert_eq!(largest_power_of_two_below(4), 2);
        assert_eq!(largest_power_of_two_below(5), 4);
        assert_eq!(largest_power_of_two_below(64), 32);
        assert_eq!(largest_power_of_two_below(65), 64);
    }
}
