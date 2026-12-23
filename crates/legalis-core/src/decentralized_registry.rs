//! Decentralized legal registry: content-addressed statute storage, IPFS
//! replication and Kademlia provider discovery.
//!
//! * [`ContentId`]: the CIDv1 of a statute's canonical JSON-LD block (see
//!   [`cid`]); every block received from elsewhere is verified against its
//!   CID before it is stored.
//! * [`DecentralizedRegistry`]: the local content-addressed store of one
//!   node. [`DecentralizedRegistry::sync_with_peer`] merges two registries
//!   of the same process; replication between processes goes through an
//!   IPFS node ([`ipfs`], cargo feature `ipfs`), whose answers are verified
//!   block by block.
//! * [`DistributedHashTable`]: the provider records held by one node (a
//!   local table). The network lookup is [`kademlia::KademliaNode`], a
//!   Kademlia DHT over the crate's [`crate::transport::Transport`].

use crate::Statute;
use std::collections::{HashMap, HashSet};

pub mod cid;
#[cfg(feature = "ipfs")]
pub mod ipfs;
pub mod kademlia;

pub use cid::{ContentId, MAX_STATUTE_BLOCK, STATUTE_BLOCK_CODEC, STATUTE_BLOCK_HASH};

/// Decentralized statute registry using content-addressable storage
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::decentralized_registry::DecentralizedRegistry;
///
/// let statute = Statute::new("statute-001", "Test Statute", Effect::new(EffectType::Grant, "Test effect"));
///
/// let mut registry = DecentralizedRegistry::new("node-1");
/// let cid = registry.add_statute(statute.clone()).unwrap();
///
/// let retrieved = registry.get_statute(&cid).unwrap();
/// assert_eq!(retrieved.id, "statute-001");
/// ```
pub struct DecentralizedRegistry {
    /// Node identifier
    node_id: String,
    /// Content-addressable storage (CID -> Statute)
    storage: HashMap<ContentId, Statute>,
    /// Index: Statute ID -> CID
    id_index: HashMap<String, ContentId>,
    /// Peers in the network
    peers: HashSet<String>,
    /// Pinned CIDs (always kept in storage)
    pinned: HashSet<ContentId>,
}

impl DecentralizedRegistry {
    /// Create a new decentralized registry
    pub fn new(node_id: impl Into<String>) -> Self {
        Self {
            node_id: node_id.into(),
            storage: HashMap::new(),
            id_index: HashMap::new(),
            peers: HashSet::new(),
            pinned: HashSet::new(),
        }
    }

    /// Add a statute to the registry under its [`ContentId`].
    ///
    /// # Errors
    ///
    /// [`RegistryError::DuplicateContent`] when the same content is already
    /// stored, [`RegistryError::encoding`] for a statute without a canonical
    /// block (see [`ContentId::canonical_block`]).
    pub fn add_statute(&mut self, statute: Statute) -> Result<ContentId, RegistryError> {
        let cid = ContentId::try_from_statute(&statute)?;

        if self.storage.contains_key(&cid) {
            return Err(RegistryError::DuplicateContent(cid.to_string()));
        }

        self.id_index.insert(statute.id.clone(), cid.clone());
        self.storage.insert(cid.clone(), statute);

        Ok(cid)
    }

    /// Get a statute by CID
    pub fn get_statute(&self, cid: &ContentId) -> Option<&Statute> {
        self.storage.get(cid)
    }

    /// The canonical block of the statute stored under `cid` (the bytes the
    /// CID hashes), for serving it to other nodes.
    ///
    /// # Errors
    ///
    /// [`RegistryError::ContentNotFound`] when nothing is stored under
    /// `cid`; [`RegistryError::encoding`] as for
    /// [`ContentId::canonical_block`].
    pub fn block(&self, cid: &ContentId) -> Result<Vec<u8>, RegistryError> {
        let statute = self
            .storage
            .get(cid)
            .ok_or_else(|| RegistryError::ContentNotFound(cid.to_string()))?;
        ContentId::canonical_block(statute)
    }

    /// Stores a block received for `cid` after verifying it
    /// ([`ContentId::decode_block`]). Returns `false` if the content was
    /// already stored.
    ///
    /// # Errors
    ///
    /// As for [`ContentId::decode_block`]; nothing is stored on error.
    pub fn insert_verified_block(
        &mut self,
        cid: &ContentId,
        block: &[u8],
    ) -> Result<bool, RegistryError> {
        if self.storage.contains_key(cid) {
            return Ok(false);
        }
        let statute = cid.decode_block(block)?;
        self.id_index.insert(statute.id.clone(), cid.clone());
        self.storage.insert(cid.clone(), statute);
        Ok(true)
    }

    /// Get a statute by its ID
    pub fn get_statute_by_id(&self, id: &str) -> Option<&Statute> {
        self.id_index.get(id).and_then(|cid| self.storage.get(cid))
    }

    /// Pin a statute (prevent garbage collection)
    pub fn pin(&mut self, cid: &ContentId) -> Result<(), RegistryError> {
        if !self.storage.contains_key(cid) {
            return Err(RegistryError::ContentNotFound(cid.to_string()));
        }

        self.pinned.insert(cid.clone());
        Ok(())
    }

    /// Unpin a statute
    pub fn unpin(&mut self, cid: &ContentId) {
        self.pinned.remove(cid);
    }

    /// Check if a CID is pinned
    pub fn is_pinned(&self, cid: &ContentId) -> bool {
        self.pinned.contains(cid)
    }

    /// Add a peer to the network
    pub fn add_peer(&mut self, peer_id: impl Into<String>) {
        self.peers.insert(peer_id.into());
    }

    /// Remove a peer from the network
    pub fn remove_peer(&mut self, peer_id: &str) {
        self.peers.remove(peer_id);
    }

    /// Get all peers
    pub fn peers(&self) -> Vec<&str> {
        self.peers.iter().map(|s| s.as_str()).collect()
    }

    /// Merges this registry with another registry **of the same process**
    /// in both directions.
    ///
    /// No network is involved: replication between processes goes through
    /// an IPFS node ([`ipfs`], cargo feature `ipfs`). Every statute is
    /// copied as its canonical block and stored only after the block
    /// verified against its CID ([`ContentId::decode_block`]), exactly as a
    /// block fetched from a remote node.
    ///
    /// In the result, `added` counts the statutes copied in either
    /// direction, `skipped` the statutes both registries already held, and
    /// `errors` the statutes that failed verification (not copied).
    pub fn sync_with_peer(&mut self, peer: &mut DecentralizedRegistry) -> SyncResult {
        let mut result = SyncResult {
            added: 0,
            skipped: 0,
            errors: 0,
        };
        let pulled = Self::copy_verified(peer, self, &mut result);
        let pushed = Self::copy_verified(self, peer, &mut result);
        result.skipped = self
            .storage
            .keys()
            .filter(|cid| peer.storage.contains_key(*cid))
            .count()
            .saturating_sub(pulled + pushed);
        result
    }

    /// Copies what `from` holds and `to` lacks, verified; returns how many
    /// were copied.
    fn copy_verified(
        from: &DecentralizedRegistry,
        to: &mut DecentralizedRegistry,
        result: &mut SyncResult,
    ) -> usize {
        let mut copied = 0;
        for (cid, statute) in &from.storage {
            if to.storage.contains_key(cid) {
                continue;
            }
            let stored = ContentId::canonical_block(statute)
                .and_then(|block| to.insert_verified_block(cid, &block));
            match stored {
                Ok(true) => copied += 1,
                Ok(false) => {}
                Err(_) => result.errors += 1,
            }
        }
        result.added += copied;
        copied
    }

    /// Get all CIDs in the registry
    pub fn list_cids(&self) -> Vec<ContentId> {
        self.storage.keys().cloned().collect()
    }

    /// Get number of statutes in registry
    pub fn len(&self) -> usize {
        self.storage.len()
    }

    /// Check if registry is empty
    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }

    /// Get node ID
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Garbage collection: removes every unpinned statute from this
    /// registry's local storage and returns how many were removed.
    pub fn garbage_collect(&mut self) -> usize {
        let to_remove: Vec<_> = self
            .storage
            .keys()
            .filter(|cid| !self.pinned.contains(cid))
            .cloned()
            .collect();

        let count = to_remove.len();

        for cid in to_remove {
            if let Some(statute) = self.storage.remove(&cid) {
                self.id_index.remove(&statute.id);
            }
        }

        count
    }
}

/// Result of a synchronization operation
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct SyncResult {
    /// Number of items added
    pub added: usize,
    /// Number of items skipped (already present)
    pub skipped: usize,
    /// Number of errors
    pub errors: usize,
}

impl SyncResult {
    /// Check if sync was successful
    pub fn is_success(&self) -> bool {
        self.errors == 0
    }

    /// Total items processed
    pub fn total(&self) -> usize {
        self.added + self.skipped + self.errors
    }
}

/// The provider records held by one node: which peers announced that they
/// provide a [`ContentId`].
///
/// This is a local table, not a network service. It is the record store of
/// one Kademlia node ([`kademlia::KademliaNode`] keeps its records in one),
/// and it can serve as a directory inside a single process. Finding
/// providers across nodes is [`kademlia::KademliaNode::find_providers`].
///
/// # Example
///
/// ```
/// use legalis_core::{Statute, Effect, EffectType};
/// use legalis_core::decentralized_registry::{DistributedHashTable, ContentId};
///
/// let statute = Statute::new("dht-test", "DHT Test", Effect::new(EffectType::Grant, "Test"));
///
/// let mut dht = DistributedHashTable::new();
/// let cid = ContentId::try_from_statute(&statute).unwrap();
/// dht.announce(&cid, "node-1");
///
/// let providers = dht.find_providers(&cid);
/// assert_eq!(providers.len(), 1);
/// assert!(providers.contains(&"node-1".to_string()));
/// ```
pub struct DistributedHashTable {
    /// Map of CID -> list of provider node IDs
    providers: HashMap<ContentId, HashSet<String>>,
}

impl DistributedHashTable {
    /// An empty table.
    pub fn new() -> Self {
        Self {
            providers: HashMap::new(),
        }
    }

    /// Announce that a node provides a CID
    pub fn announce(&mut self, cid: &ContentId, node_id: impl Into<String>) {
        self.providers
            .entry(cid.clone())
            .or_default()
            .insert(node_id.into());
    }

    /// Find providers for a CID
    pub fn find_providers(&self, cid: &ContentId) -> Vec<String> {
        self.providers
            .get(cid)
            .map(|set| set.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Remove a provider announcement
    pub fn remove_provider(&mut self, cid: &ContentId, node_id: &str) {
        if let Some(providers) = self.providers.get_mut(cid) {
            providers.remove(node_id);

            if providers.is_empty() {
                self.providers.remove(cid);
            }
        }
    }

    /// Get total number of announcements
    pub fn announcement_count(&self) -> usize {
        self.providers.values().map(|set| set.len()).sum()
    }
}

impl Default for DistributedHashTable {
    fn default() -> Self {
        Self::new()
    }
}

/// Registry errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum RegistryError {
    /// The text is not a statute CID; also a CID mismatch
    /// ([`RegistryError::is_cid_mismatch`]) and a statute or block without
    /// a canonical encoding ([`RegistryError::is_encoding`]).
    #[error("Invalid CID: {0}")]
    InvalidCid(String),

    #[error("Content not found: {0}")]
    ContentNotFound(String),

    #[error("Duplicate content: {0}")]
    DuplicateContent(String),

    #[error("Synchronization failed: {0}")]
    SyncFailed(String),

    #[error("Network error: {0}")]
    NetworkError(String),
}

/// Message prefixes that type [`RegistryError::InvalidCid`] (the enum keeps
/// its 0.1.6 variants, so exhaustive matches still compile).
const CID_MISMATCH: &str = "CID mismatch for ";
const ENCODING: &str = "encoding: ";

impl RegistryError {
    /// Bytes received for `cid` do not hash to it.
    #[must_use]
    pub fn cid_mismatch(cid: impl std::fmt::Display, reason: impl std::fmt::Display) -> Self {
        Self::InvalidCid(format!("{CID_MISMATCH}{cid}: {reason}"))
    }

    /// A statute has no canonical block, or a block is not the canonical
    /// encoding of a statute.
    #[must_use]
    pub fn encoding(message: impl std::fmt::Display) -> Self {
        Self::InvalidCid(format!("{ENCODING}{message}"))
    }

    /// Whether this is [`RegistryError::cid_mismatch`].
    #[must_use]
    pub fn is_cid_mismatch(&self) -> bool {
        matches!(self, Self::InvalidCid(m) if m.starts_with(CID_MISMATCH))
    }

    /// Whether this is [`RegistryError::encoding`].
    #[must_use]
    pub fn is_encoding(&self) -> bool {
        matches!(self, Self::InvalidCid(m) if m.starts_with(ENCODING))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Effect, EffectType};

    #[test]
    fn test_content_id_generation() {
        let statute = Statute::new("test-001", "Test", Effect::new(EffectType::Grant, "Test"));

        let cid = ContentId::try_from_statute(&statute).unwrap();
        assert!(cid.as_str().starts_with("bafkrei"));
    }

    #[test]
    fn test_add_and_retrieve() {
        let statute = Statute::new("test-002", "Test", Effect::new(EffectType::Grant, "Test"));

        let mut registry = DecentralizedRegistry::new("node-1");
        let cid = registry.add_statute(statute.clone()).unwrap();

        let retrieved = registry.get_statute(&cid).unwrap();
        assert_eq!(retrieved.id, "test-002");

        let by_id = registry.get_statute_by_id("test-002").unwrap();
        assert_eq!(by_id.id, "test-002");
    }

    #[test]
    fn test_pinning() {
        let statute = Statute::new(
            "pin-test",
            "Pin Test",
            Effect::new(EffectType::Grant, "Test"),
        );

        let mut registry = DecentralizedRegistry::new("node-1");
        let cid = registry.add_statute(statute).unwrap();

        assert!(!registry.is_pinned(&cid));

        registry.pin(&cid).unwrap();
        assert!(registry.is_pinned(&cid));

        registry.unpin(&cid);
        assert!(!registry.is_pinned(&cid));
    }

    #[test]
    fn test_peer_management() {
        let mut registry = DecentralizedRegistry::new("node-1");

        assert_eq!(registry.peers().len(), 0);

        registry.add_peer("node-2");
        registry.add_peer("node-3");

        assert_eq!(registry.peers().len(), 2);
        assert!(registry.peers().contains(&"node-2"));

        registry.remove_peer("node-2");
        assert_eq!(registry.peers().len(), 1);
    }

    #[test]
    fn test_synchronization() {
        let statute1 = Statute::new(
            "sync-001",
            "Sync Test 1",
            Effect::new(EffectType::Grant, "Test"),
        );
        let statute2 = Statute::new(
            "sync-002",
            "Sync Test 2",
            Effect::new(EffectType::Obligation, "Test"),
        );

        let mut registry1 = DecentralizedRegistry::new("node-1");
        let mut registry2 = DecentralizedRegistry::new("node-2");

        registry1.add_statute(statute1).unwrap();
        registry2.add_statute(statute2).unwrap();

        let result = registry1.sync_with_peer(&mut registry2);

        assert!(result.is_success());
        assert_eq!(result.added, 2);

        assert_eq!(registry1.len(), 2);
        assert_eq!(registry2.len(), 2);
    }

    #[test]
    fn test_garbage_collection() {
        let statute1 = Statute::new(
            "gc-001",
            "GC Test 1",
            Effect::new(EffectType::Grant, "Test"),
        );
        let statute2 = Statute::new(
            "gc-002",
            "GC Test 2",
            Effect::new(EffectType::Grant, "Test"),
        );

        let mut registry = DecentralizedRegistry::new("node-1");
        let cid1 = registry.add_statute(statute1).unwrap();
        let cid2 = registry.add_statute(statute2).unwrap();

        // Pin only the first statute
        registry.pin(&cid1).unwrap();

        assert_eq!(registry.len(), 2);

        // Garbage collect
        let removed = registry.garbage_collect();

        // Only unpinned statute should be removed
        assert_eq!(removed, 1);
        assert_eq!(registry.len(), 1);
        assert!(registry.get_statute(&cid1).is_some());
        assert!(registry.get_statute(&cid2).is_none());
    }

    #[test]
    fn test_dht() {
        let mut dht = DistributedHashTable::new();

        let statute = Statute::new(
            "dht-test",
            "DHT Test",
            Effect::new(EffectType::Grant, "Test"),
        );

        let cid = ContentId::try_from_statute(&statute).unwrap();

        dht.announce(&cid, "node-1");
        dht.announce(&cid, "node-2");

        let providers = dht.find_providers(&cid);
        assert_eq!(providers.len(), 2);

        dht.remove_provider(&cid, "node-1");

        let providers = dht.find_providers(&cid);
        assert_eq!(providers.len(), 1);

        assert_eq!(dht.announcement_count(), 1);
    }

    #[test]
    fn test_cid_parse() {
        // 0.1.6 accepted any string starting with "bafk".
        assert!(ContentId::parse("bafkabc123").is_err());
        assert!(ContentId::parse("invalid").is_err());

        let statute = Statute::new("p", "P", Effect::new(EffectType::Grant, "Test"));
        let cid = ContentId::try_from_statute(&statute).unwrap();
        assert_eq!(ContentId::parse(cid.as_str()).unwrap(), cid);
    }

    #[test]
    fn sync_rejects_a_statute_that_does_not_match_its_cid() {
        let good = Statute::new("good", "Good", Effect::new(EffectType::Grant, "Test"));
        let original = Statute::new("t", "Original", Effect::new(EffectType::Grant, "Test"));
        let mut peer = DecentralizedRegistry::new("node-2");
        peer.add_statute(good).unwrap();
        let cid = peer.add_statute(original).unwrap();
        // Tamper with the content behind the CID (a lying peer).
        let forged = Statute::new("t", "Forged", Effect::new(EffectType::Grant, "Test"));
        peer.storage.insert(cid.clone(), forged);

        let mut local = DecentralizedRegistry::new("node-1");
        let result = local.sync_with_peer(&mut peer);
        assert_eq!(result.errors, 1);
        assert_eq!(result.added, 1);
        assert!(!result.is_success());
        assert!(local.get_statute(&cid).is_none());
        assert_eq!(local.len(), 1);
    }

    #[test]
    fn sync_counts_shared_statutes_as_skipped() {
        let shared = Statute::new("s", "Shared", Effect::new(EffectType::Grant, "Test"));
        let only_b = Statute::new("b", "B", Effect::new(EffectType::Grant, "Test"));
        let mut a = DecentralizedRegistry::new("a");
        let mut b = DecentralizedRegistry::new("b");
        a.add_statute(shared.clone()).unwrap();
        b.add_statute(shared).unwrap();
        b.add_statute(only_b).unwrap();
        let result = a.sync_with_peer(&mut b);
        assert_eq!((result.added, result.skipped, result.errors), (1, 1, 0));
        assert_eq!(a.len(), 2);
    }

    #[test]
    fn insert_verified_block_rejects_other_content() {
        let a = Statute::new("a", "A", Effect::new(EffectType::Grant, "Test"));
        let b = Statute::new("b", "B", Effect::new(EffectType::Grant, "Test"));
        let cid_a = ContentId::try_from_statute(&a).unwrap();
        let block_b = ContentId::canonical_block(&b).unwrap();
        let mut registry = DecentralizedRegistry::new("n");
        assert!(matches!(
            registry.insert_verified_block(&cid_a, &block_b),
            Err(e) if e.is_cid_mismatch()
        ));
        assert!(registry.is_empty());
        let block_a = ContentId::canonical_block(&a).unwrap();
        assert!(registry.insert_verified_block(&cid_a, &block_a).unwrap());
        assert_eq!(registry.block(&cid_a).unwrap(), block_a);
    }
}
