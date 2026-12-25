//! Hash-based digital signatures (Lamport one-time + Merkle many-time).
//!
//! Hash-based signatures rely only on the second-pre-image / collision resistance
//! of a hash function, properties that (unlike RSA and elliptic curves) are
//! **not** broken by Shor's algorithm. They are the most conservative family of
//! post-quantum signatures and the implemented PQ option for the registry.
//!
//! This module implements, from scratch and self-contained:
//!
//! 1. **Lamport one-time signature (OTS)** over a 256-bit message digest. The
//!    secret key is derived deterministically from a 32-byte seed via a
//!    domain-separated PRF (so the crate needs no `rand` dependency), and the
//!    public key is compressed to a single 32-byte *fingerprint* by hashing all
//!    public elements. Each signature carries the revealed secret element and the
//!    sibling public element for every message-digest bit, which lets a verifier
//!    reconstruct the fingerprint and compare it to the trusted one.
//! 2. **Merkle many-time signature**, an XMSS-style construction: `2^height`
//!    independent OTS leaves are hashed into a Merkle tree whose root is the
//!    long-lived public key. Each signature includes the OTS signature plus the
//!    authentication path to the root, and the signer reserves each leaf
//!    before it signs with it, so that no leaf signs twice.
//!
//! # State
//!
//! Signing twice with one leaf reveals enough of its secret to forge. All
//! clones of a [`MerkleSigner`] share one set of consumed leaves. Across
//! restarts the set must be on disk: [`MerkleSigner::create`] starts a
//! durable record and [`MerkleSigner::open`] resumes from it (see
//! [`super::leaf_state`]). [`MerkleSigner::from_seed`] keeps the set in memory
//! only and suits a key that lives as long as the process.
//!
//! This is this crate's own construction, **not** a standardized or audited
//! scheme (it is not XMSS and not interoperable with it). Where carrying
//! state is a burden, use the standardized stateless schemes of
//! [`super::pq_schemes`] (ML-DSA-65, SLH-DSA-SHA2-128s).

use super::leaf_state::{self, LeafStateStore};
use super::{constant_time_eq, from_hex_array, sha256, tagged_hash, to_hex};
use crate::error::{ServiceError, ServiceResult};
use crate::{RegistryError, RegistryResult};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::{Arc, Mutex};

/// Number of bits in the message digest signed by the OTS (SHA-256 → 256).
pub const OTS_BITS: usize = 256;

/// Maximum supported Merkle tree height (`2^height` one-time keys). Keygen cost
/// grows as `2^height`, so callers should keep this modest.
pub const MAX_MERKLE_HEIGHT: u8 = 16;

const CTX_SECRET: &[u8] = b"lamport-sk";
const CTX_PUBLIC_ELEM: &[u8] = b"lamport-pk-elem";
const CTX_FINGERPRINT: &[u8] = b"lamport-pk";
const CTX_LEAF_SEED: &[u8] = b"merkle-leaf-seed";
const CTX_LEAF: &[u8] = b"merkle-leaf";
const CTX_NODE: &[u8] = b"merkle-node";
const CTX_SEED: &[u8] = b"seed-from-bytes";

/// Derives a 32-byte seed from arbitrary secret material, so callers can key the
/// signer from a passphrase or other entropy without handling raw seed bytes.
#[must_use]
pub fn seed_from_bytes(material: &[u8]) -> [u8; 32] {
    tagged_hash(CTX_SEED, &[material])
}

fn lamport_secret_element(seed: &[u8; 32], position: usize, bit: u8) -> [u8; 32] {
    tagged_hash(
        CTX_SECRET,
        &[seed, &(position as u32).to_be_bytes(), &[bit]],
    )
}

fn lamport_public_element(secret: &[u8; 32]) -> [u8; 32] {
    tagged_hash(CTX_PUBLIC_ELEM, &[secret])
}

/// Returns all `2 * OTS_BITS` public elements in canonical order
/// (`index = position * 2 + bit`).
fn lamport_public_elements(seed: &[u8; 32]) -> Vec<[u8; 32]> {
    let mut elements = Vec::with_capacity(OTS_BITS * 2);
    for position in 0..OTS_BITS {
        for bit in 0..2u8 {
            let secret = lamport_secret_element(seed, position, bit);
            elements.push(lamport_public_element(&secret));
        }
    }
    elements
}

fn fingerprint_of_elements(elements: &[[u8; 32]]) -> [u8; 32] {
    let refs: Vec<&[u8]> = elements.iter().map(|element| element.as_slice()).collect();
    tagged_hash(CTX_FINGERPRINT, &refs)
}

fn lamport_fingerprint(seed: &[u8; 32]) -> [u8; 32] {
    fingerprint_of_elements(&lamport_public_elements(seed))
}

/// Extracts bit `index` (LSB-first within each byte) from a 32-byte digest.
fn digest_bit(digest: &[u8; 32], index: usize) -> u8 {
    (digest[index / 8] >> (index % 8)) & 1
}

/// A Lamport one-time key pair, identified by a 32-byte seed.
///
/// It does not remember whether it has signed: the caller must sign at most
/// one message with it. [`MerkleSigner`] keeps that record for its leaves.
#[derive(Clone)]
pub struct LamportKeyPair {
    seed: [u8; 32],
    fingerprint: [u8; 32],
}

impl fmt::Debug for LamportKeyPair {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LamportKeyPair")
            .field("seed", &"<redacted>")
            .field("fingerprint", &to_hex(&self.fingerprint))
            .finish()
    }
}

impl LamportKeyPair {
    /// Builds a key pair deterministically from a 32-byte seed.
    #[must_use]
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let fingerprint = lamport_fingerprint(&seed);
        Self { seed, fingerprint }
    }

    /// The compressed (32-byte) public-key fingerprint.
    #[must_use]
    pub fn public_fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// The public-key fingerprint as lowercase hex.
    #[must_use]
    pub fn public_fingerprint_hex(&self) -> String {
        to_hex(&self.fingerprint)
    }

    /// Signs `message`. The key must be used for **at most one** message.
    #[must_use]
    pub fn sign(&self, message: &[u8]) -> LamportSignature {
        let digest = sha256(message);
        let mut revealed = Vec::with_capacity(OTS_BITS);
        let mut siblings = Vec::with_capacity(OTS_BITS);
        for position in 0..OTS_BITS {
            let bit = digest_bit(&digest, position);
            let secret = lamport_secret_element(&self.seed, position, bit);
            let sibling =
                lamport_public_element(&lamport_secret_element(&self.seed, position, 1 - bit));
            revealed.push(to_hex(&secret));
            siblings.push(to_hex(&sibling));
        }
        LamportSignature { revealed, siblings }
    }
}

/// A Lamport one-time signature: for each digest bit, the revealed secret element
/// and the sibling public element.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LamportSignature {
    /// Revealed secret elements (hex), one per message-digest bit.
    pub revealed: Vec<String>,
    /// Sibling public elements (hex) for the non-revealed bits.
    pub siblings: Vec<String>,
}

/// Reconstructs the public-key fingerprint implied by `signature` over `message`.
///
/// A correct fingerprint can only be produced with knowledge of the secret
/// pre-images, so comparing it to a trusted fingerprint verifies the signature.
///
/// # Errors
///
/// Returns [`RegistryError::InvalidOperation`] if the signature is malformed.
pub fn lamport_reconstruct_fingerprint(
    message: &[u8],
    signature: &LamportSignature,
) -> RegistryResult<[u8; 32]> {
    if signature.revealed.len() != OTS_BITS || signature.siblings.len() != OTS_BITS {
        return Err(RegistryError::InvalidOperation(format!(
            "Lamport signature must have {OTS_BITS} elements per side"
        )));
    }
    let digest = sha256(message);
    let mut elements = vec![[0u8; 32]; OTS_BITS * 2];
    for position in 0..OTS_BITS {
        let bit = digest_bit(&digest, position) as usize;
        let revealed = from_hex_array::<32>(&signature.revealed[position])?;
        let sibling = from_hex_array::<32>(&signature.siblings[position])?;
        elements[position * 2 + bit] = lamport_public_element(&revealed);
        elements[position * 2 + (1 - bit)] = sibling;
    }
    Ok(fingerprint_of_elements(&elements))
}

/// Verifies a Lamport signature against a trusted 32-byte fingerprint.
#[must_use]
pub fn lamport_verify(
    message: &[u8],
    signature: &LamportSignature,
    fingerprint: &[u8; 32],
) -> bool {
    match lamport_reconstruct_fingerprint(message, signature) {
        Ok(reconstructed) => constant_time_eq(&reconstructed, fingerprint),
        Err(_) => false,
    }
}

fn derive_leaf_seed(master_seed: &[u8; 32], index: u32) -> [u8; 32] {
    tagged_hash(CTX_LEAF_SEED, &[master_seed, &index.to_be_bytes()])
}

fn leaf_node(index: u32, fingerprint: &[u8; 32]) -> [u8; 32] {
    tagged_hash(CTX_LEAF, &[&index.to_be_bytes(), fingerprint])
}

fn node_hash(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    tagged_hash(CTX_NODE, &[left, right])
}

fn build_levels(leaves: Vec<[u8; 32]>) -> Vec<Vec<[u8; 32]>> {
    let mut levels: Vec<Vec<[u8; 32]>> = Vec::new();
    let mut current = leaves;
    while current.len() > 1 {
        let mut next = Vec::with_capacity(current.len() / 2);
        let mut index = 0;
        while index + 1 < current.len() {
            next.push(node_hash(&current[index], &current[index + 1]));
            index += 2;
        }
        levels.push(current);
        current = next;
    }
    levels.push(current);
    levels
}

/// The long-lived public key of a Merkle signature scheme: the tree root and its
/// height.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerklePublicKey {
    /// Merkle root (lowercase hex of 32 bytes).
    pub root: String,
    /// Tree height (`2^height` one-time leaves).
    pub height: u8,
}

impl MerklePublicKey {
    /// Decodes the root into raw bytes.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if the root is not valid hex.
    pub fn root_bytes(&self) -> RegistryResult<[u8; 32]> {
        from_hex_array::<32>(&self.root)
    }
}

/// A Merkle (many-time) signature.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MerkleSignature {
    /// Index of the one-time leaf used.
    pub index: u32,
    /// Tree height the signature was produced under.
    pub height: u8,
    /// The underlying one-time signature.
    pub one_time: LamportSignature,
    /// Authentication path (sibling hashes, hex) from the leaf to the root.
    pub auth_path: Vec<String>,
}

/// The consumed leaves of a signer, shared by all its clones.
#[derive(Debug, Default)]
struct LeafState {
    used: BTreeSet<u32>,
    /// Where they are recorded durably, if anywhere.
    store: Option<Box<dyn LeafStateStore>>,
}

/// A stateful Merkle signer holding the secret master seed and the precomputed
/// tree, tracking which one-time leaves have been consumed.
///
/// A clone shares the consumed-leaf set with the original (0.1.6 copied it,
/// so a clone could sign again with a consumed leaf).
#[derive(Clone)]
pub struct MerkleSigner {
    master_seed: [u8; 32],
    height: u8,
    levels: Arc<Vec<Vec<[u8; 32]>>>,
    state: Arc<Mutex<LeafState>>,
}

impl fmt::Debug for MerkleSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MerkleSigner")
            .field("master_seed", &"<redacted>")
            .field("root", &to_hex(&self.root()))
            .field("height", &self.height)
            .field("remaining", &self.remaining())
            .field("durable", &self.is_durable())
            .finish()
    }
}

impl MerkleSigner {
    /// Builds a signer from a master seed and tree height, with the
    /// consumed leaves recorded **in memory only**.
    ///
    /// Building a second signer from the same seed (for example after a
    /// restart) starts with no leaf consumed, and signing with it can reuse
    /// a leaf and break the key. Use this for a seed that is used once, in
    /// one process; for a long-lived key use [`MerkleSigner::create`] and
    /// [`MerkleSigner::open`].
    ///
    /// `height` must be in `1..=MAX_MERKLE_HEIGHT`. Keygen hashes every leaf's
    /// one-time public key, so cost grows as `2^height`.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if `height` is out of range.
    pub fn from_seed(master_seed: [u8; 32], height: u8) -> RegistryResult<Self> {
        if height == 0 || height > MAX_MERKLE_HEIGHT {
            return Err(RegistryError::InvalidOperation(format!(
                "Merkle height must be in 1..={MAX_MERKLE_HEIGHT}, got {height}"
            )));
        }
        let leaf_count = 1u32 << height;
        let mut leaves = Vec::with_capacity(leaf_count as usize);
        for index in 0..leaf_count {
            let leaf_seed = derive_leaf_seed(&master_seed, index);
            let fingerprint = lamport_fingerprint(&leaf_seed);
            leaves.push(leaf_node(index, &fingerprint));
        }
        Ok(Self {
            master_seed,
            height,
            levels: Arc::new(build_levels(leaves)),
            state: Arc::new(Mutex::new(LeafState::default())),
        })
    }

    /// Starts using a **new** key: writes a record with no leaf consumed to
    /// `store` and returns a signer that records every reservation there.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Refused`] when `store` already holds a record (the
    /// key is in use: [`MerkleSigner::open`] it);
    /// [`ServiceError::Persistence`] when the record cannot be written;
    /// an invalid `height` as in [`MerkleSigner::from_seed`].
    pub fn create(
        master_seed: [u8; 32],
        height: u8,
        store: impl LeafStateStore + 'static,
    ) -> ServiceResult<Self> {
        let signer = Self::from_seed(master_seed, height)?;
        let mut store: Box<dyn LeafStateStore> = Box::new(store);
        if store.load()?.is_some() {
            return Err(ServiceError::Refused(
                "a leaf-state record already exists; open it instead of creating the key again"
                    .into(),
            ));
        }
        store.store(&signer.encode_state(&BTreeSet::new())?)?;
        crate::sync_util::lock(&signer.state).store = Some(store);
        Ok(signer)
    }

    /// Resumes a key started with [`MerkleSigner::create`]: leaves consumed
    /// before the restart stay consumed.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] when `store` holds no record (which
    /// is never taken for "no leaf consumed"); [`ServiceError::Integrity`]
    /// when the record is damaged, forged or belongs to another key;
    /// [`ServiceError::Persistence`] when it cannot be read or another
    /// signer is using it.
    pub fn open(
        master_seed: [u8; 32],
        height: u8,
        store: impl LeafStateStore + 'static,
    ) -> ServiceResult<Self> {
        let signer = Self::from_seed(master_seed, height)?;
        let mut store: Box<dyn LeafStateStore> = Box::new(store);
        let record = store.load()?.ok_or_else(|| {
            ServiceError::not_configured("leaf-state record of the Merkle signing key")
        })?;
        let used = signer.decode_state(&record)?;
        *crate::sync_util::lock(&signer.state) = LeafState {
            used,
            store: Some(store),
        };
        Ok(signer)
    }

    fn encode_state(&self, used: &BTreeSet<u32>) -> ServiceResult<Vec<u8>> {
        leaf_state::encode(&self.master_seed, self.height, &self.root(), used)
    }

    fn decode_state(&self, record: &[u8]) -> ServiceResult<BTreeSet<u32>> {
        leaf_state::decode(&self.master_seed, self.height, &self.root(), record)
    }

    /// Whether consumed leaves are recorded in a [`LeafStateStore`].
    #[must_use]
    pub fn is_durable(&self) -> bool {
        crate::sync_util::lock(&self.state).store.is_some()
    }

    /// The lowest leaf not consumed yet, or `None` when the key is
    /// exhausted. [`MerkleSigner::sign_next`] picks and reserves it in one
    /// step.
    #[must_use]
    pub fn next_unused(&self) -> Option<u32> {
        let state = crate::sync_util::lock(&self.state);
        lowest_unused(&state.used, self.leaf_count())
    }

    /// Consumes `index` (or the lowest unused leaf): checks it, writes the
    /// new record when the signer is durable, and only then marks it.
    fn reserve(&self, index: Option<u32>) -> ServiceResult<u32> {
        let mut guard = crate::sync_util::lock(&self.state);
        let state = &mut *guard;
        if let Some(store) = state.store.as_mut() {
            // Another signer may have consumed leaves through a shared store.
            if let Some(record) = store.load()? {
                state.used.extend(self.decode_state(&record)?);
            }
        }
        let leaves = self.leaf_count();
        let index = match index {
            Some(index) => index,
            None => lowest_unused(&state.used, leaves).ok_or_else(|| {
                RegistryError::InvalidOperation(format!("all {leaves} one-time leaves are used"))
            })?,
        };
        if index >= leaves {
            return Err(RegistryError::InvalidOperation(format!(
                "leaf index {index} out of range (have {leaves} leaves)"
            ))
            .into());
        }
        if state.used.contains(&index) {
            return Err(RegistryError::InvalidOperation(format!(
                "leaf {index} already used; hash-based one-time keys must not be reused"
            ))
            .into());
        }
        // Marked before the write: when the write fails its outcome on disk
        // is not certain, so the leaf is given up rather than risked.
        state.used.insert(index);
        if let Some(store) = state.store.as_mut() {
            let record =
                leaf_state::encode(&self.master_seed, self.height, &self.root(), &state.used)?;
            store.store(&record)?;
        }
        Ok(index)
    }

    /// Tree height.
    #[must_use]
    pub fn height(&self) -> u8 {
        self.height
    }

    /// Number of one-time leaves (`2^height`).
    #[must_use]
    pub fn leaf_count(&self) -> u32 {
        1u32 << self.height
    }

    /// Raw 32-byte Merkle root.
    #[must_use]
    pub fn root(&self) -> [u8; 32] {
        self.levels[self.height as usize][0]
    }

    /// The scheme's public key.
    #[must_use]
    pub fn public_key(&self) -> MerklePublicKey {
        MerklePublicKey {
            root: to_hex(&self.root()),
            height: self.height,
        }
    }

    /// Returns `true` if leaf `index` has already been used to sign (by
    /// this signer or a clone of it).
    #[must_use]
    pub fn is_used(&self, index: u32) -> bool {
        crate::sync_util::lock(&self.state).used.contains(&index)
    }

    /// Number of remaining one-time leaves.
    #[must_use]
    pub fn remaining(&self) -> u32 {
        let used = crate::sync_util::lock(&self.state).used.len();
        self.leaf_count()
            .saturating_sub(u32::try_from(used).unwrap_or(u32::MAX))
    }

    fn auth_path(&self, index: u32) -> Vec<String> {
        let mut path = Vec::with_capacity(self.height as usize);
        let mut position = index as usize;
        for level in 0..self.height as usize {
            let sibling = position ^ 1;
            path.push(to_hex(&self.levels[level][sibling]));
            position /= 2;
        }
        path
    }

    /// Signs `message` with one-time leaf `index`. The leaf is consumed (and
    /// the consumption recorded, for a durable signer) before the signature
    /// is computed.
    ///
    /// # Errors
    ///
    /// Returns [`RegistryError::InvalidOperation`] if `index` is out of range or
    /// has already been used (hash-based one-time keys must not be reused),
    /// or, for a durable signer, if the consumption cannot be recorded; no
    /// signature is released then, and the leaf stays consumed.
    pub fn sign(&mut self, index: u32, message: &[u8]) -> RegistryResult<MerkleSignature> {
        let index = self.reserve(Some(index))?;
        Ok(self.sign_reserved(index, message))
    }

    /// Signs `message` with the lowest unused leaf.
    ///
    /// # Errors
    ///
    /// As [`MerkleSigner::sign`]; [`RegistryError::InvalidOperation`] when no
    /// leaf is left.
    pub fn sign_next(&mut self, message: &[u8]) -> RegistryResult<MerkleSignature> {
        let index = self.reserve(None)?;
        Ok(self.sign_reserved(index, message))
    }

    /// Signs with a leaf that [`MerkleSigner::reserve`] just returned.
    fn sign_reserved(&self, index: u32, message: &[u8]) -> MerkleSignature {
        let keypair = LamportKeyPair::from_seed(derive_leaf_seed(&self.master_seed, index));
        MerkleSignature {
            index,
            height: self.height,
            one_time: keypair.sign(message),
            auth_path: self.auth_path(index),
        }
    }
}

fn lowest_unused(used: &BTreeSet<u32>, leaves: u32) -> Option<u32> {
    (0..leaves).find(|leaf| !used.contains(leaf))
}

/// Verifies a Merkle signature against a public key.
#[must_use]
pub fn merkle_verify(
    message: &[u8],
    signature: &MerkleSignature,
    public_key: &MerklePublicKey,
) -> bool {
    if signature.height == 0
        || signature.height > MAX_MERKLE_HEIGHT
        || signature.height != public_key.height
        || signature.auth_path.len() != signature.height as usize
        || signature.index >= (1u32 << signature.height)
    {
        return false;
    }
    let leaf_fingerprint = match lamport_reconstruct_fingerprint(message, &signature.one_time) {
        Ok(fingerprint) => fingerprint,
        Err(_) => return false,
    };
    let mut node = leaf_node(signature.index, &leaf_fingerprint);
    let mut position = signature.index as usize;
    for sibling_hex in &signature.auth_path {
        let sibling = match from_hex_array::<32>(sibling_hex) {
            Ok(bytes) => bytes,
            Err(_) => return false,
        };
        node = if position & 1 == 0 {
            node_hash(&node, &sibling)
        } else {
            node_hash(&sibling, &node)
        };
        position /= 2;
    }
    let root = match public_key.root_bytes() {
        Ok(bytes) => bytes,
        Err(_) => return false,
    };
    constant_time_eq(&node, &root)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seed(label: u8) -> [u8; 32] {
        let mut bytes = [0u8; 32];
        bytes[0] = label;
        bytes[31] = label.wrapping_add(7);
        bytes
    }

    #[test]
    fn test_lamport_sign_verify_roundtrip() {
        let keypair = LamportKeyPair::from_seed(seed(1));
        let signature = keypair.sign(b"sign this statute");
        assert_eq!(signature.revealed.len(), OTS_BITS);
        assert_eq!(signature.siblings.len(), OTS_BITS);
        assert!(lamport_verify(
            b"sign this statute",
            &signature,
            &keypair.public_fingerprint()
        ));
        assert_eq!(keypair.public_fingerprint_hex().len(), 64);
    }

    #[test]
    fn test_lamport_rejects_wrong_message_and_tampering() {
        let keypair = LamportKeyPair::from_seed(seed(2));
        let signature = keypair.sign(b"original");
        let fingerprint = keypair.public_fingerprint();
        assert!(!lamport_verify(b"different", &signature, &fingerprint));

        let mut tampered = signature.clone();
        tampered.revealed[0] = to_hex(&[0u8; 32]);
        assert!(!lamport_verify(b"original", &tampered, &fingerprint));

        let other = LamportKeyPair::from_seed(seed(3));
        assert!(!lamport_verify(
            b"original",
            &signature,
            &other.public_fingerprint()
        ));
    }

    #[test]
    fn test_lamport_is_deterministic() {
        let a = LamportKeyPair::from_seed(seed(4));
        let b = LamportKeyPair::from_seed(seed(4));
        assert_eq!(a.public_fingerprint(), b.public_fingerprint());
        assert_eq!(a.sign(b"msg"), b.sign(b"msg"));
        let c = LamportKeyPair::from_seed(seed(5));
        assert_ne!(a.public_fingerprint(), c.public_fingerprint());
        assert_eq!(seed_from_bytes(b"pass"), seed_from_bytes(b"pass"));
        assert_ne!(seed_from_bytes(b"pass"), seed_from_bytes(b"other"));
    }

    #[test]
    fn test_merkle_sign_verify_multiple_leaves() {
        let mut signer = MerkleSigner::from_seed(seed(6), 3).expect("signer");
        assert_eq!(signer.leaf_count(), 8);
        assert_eq!(signer.height(), 3);
        let public_key = signer.public_key();
        for index in [0u32, 3, 7] {
            let message = format!("statute revision {index}");
            let signature = signer.sign(index, message.as_bytes()).expect("sign");
            assert_eq!(signature.auth_path.len(), 3);
            assert!(merkle_verify(message.as_bytes(), &signature, &public_key));
            assert!(!merkle_verify(b"forged", &signature, &public_key));
        }
    }

    #[test]
    fn test_merkle_one_time_enforcement_and_bounds() {
        let mut signer = MerkleSigner::from_seed(seed(7), 2).expect("signer");
        assert_eq!(signer.remaining(), 4);
        let _ = signer.sign(1, b"first").expect("first use");
        assert!(signer.is_used(1));
        assert_eq!(signer.remaining(), 3);
        assert!(signer.sign(1, b"second").is_err());
        assert!(signer.sign(4, b"oob").is_err());
        assert!(MerkleSigner::from_seed(seed(7), 0).is_err());
        assert!(MerkleSigner::from_seed(seed(7), MAX_MERKLE_HEIGHT + 1).is_err());
    }

    #[test]
    fn test_merkle_rejects_tampered_path_and_wrong_root() {
        let mut signer = MerkleSigner::from_seed(seed(8), 3).expect("signer");
        let public_key = signer.public_key();
        let signature = signer.sign(2, b"payload").expect("sign");
        assert!(merkle_verify(b"payload", &signature, &public_key));

        let mut tampered = signature.clone();
        tampered.auth_path[0] = to_hex(&[0xffu8; 32]);
        assert!(!merkle_verify(b"payload", &tampered, &public_key));

        let mut wrong_index = signature.clone();
        wrong_index.index = 5;
        assert!(!merkle_verify(b"payload", &wrong_index, &public_key));

        let other_root = MerklePublicKey {
            root: to_hex(&[0u8; 32]),
            height: 3,
        };
        assert!(!merkle_verify(b"payload", &signature, &other_root));
    }

    #[test]
    fn test_merkle_signature_serde_roundtrip() {
        let mut signer = MerkleSigner::from_seed(seed(9), 2).expect("signer");
        let public_key = signer.public_key();
        let signature = signer.sign(0, b"serialize me").expect("sign");
        let json = serde_json::to_string(&signature).expect("serialize");
        let back: MerkleSignature = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(signature, back);
        assert!(merkle_verify(b"serialize me", &back, &public_key));
    }
}
