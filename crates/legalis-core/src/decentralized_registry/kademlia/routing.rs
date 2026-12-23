//! The k-bucket routing table (Maymounkov and Mazières 2002, sections 2.2
//! and 4.1).

use std::collections::VecDeque;
use std::net::SocketAddr;

use super::key::{KEY_BITS, KadKey};
use crate::transport::PeerId;

/// A known node: its transport name, its identifier (derived from the
/// name, never taken from a peer) and the address it announced, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contact {
    /// The transport name.
    pub peer: PeerId,
    /// The Kademlia identifier, [`KadKey::for_peer`] of the name.
    pub key: KadKey,
    /// The socket address the node announced (a claim, see the module
    /// documentation).
    pub address: Option<SocketAddr>,
}

impl Contact {
    /// A contact for `peer`.
    #[must_use]
    pub fn new(peer: PeerId, address: Option<SocketAddr>) -> Self {
        let key = KadKey::for_peer(&peer);
        Self { peer, key, address }
    }
}

#[derive(Debug, Clone, Default)]
struct Bucket {
    /// Least recently seen first.
    entries: VecDeque<Contact>,
    /// Most recently seen last.
    replacements: VecDeque<Contact>,
}

/// The routing table of one node.
#[derive(Debug, Clone)]
pub struct RoutingTable {
    local: KadKey,
    k: usize,
    buckets: Vec<Bucket>,
}

impl RoutingTable {
    /// An empty table for the node `local` with bucket size `k` (at least
    /// 1).
    #[must_use]
    pub fn new(local: KadKey, k: usize) -> Self {
        Self {
            local,
            k: k.max(1),
            buckets: vec![Bucket::default(); KEY_BITS],
        }
    }

    /// Records that `contact` was heard from: moves it to the tail of its
    /// bucket (updating a known address), adds it if the bucket has room,
    /// or else keeps it in the bucket's replacement cache. Returns whether
    /// the contact is in the table afterwards.
    pub fn observe(&mut self, contact: Contact) -> bool {
        let Some(index) = self.local.bucket_index(&contact.key) else {
            return false;
        };
        let k = self.k;
        let Some(bucket) = self.buckets.get_mut(index) else {
            return false;
        };
        if let Some(pos) = bucket.entries.iter().position(|c| c.peer == contact.peer) {
            if let Some(mut known) = bucket.entries.remove(pos) {
                if contact.address.is_some() {
                    known.address = contact.address;
                }
                bucket.entries.push_back(known);
            }
            return true;
        }
        if bucket.entries.len() < k {
            bucket.entries.push_back(contact);
            return true;
        }
        bucket.replacements.retain(|c| c.peer != contact.peer);
        bucket.replacements.push_back(contact);
        while bucket.replacements.len() > k {
            bucket.replacements.pop_front();
        }
        false
    }

    /// Removes a contact that failed to answer and promotes the most
    /// recently seen replacement of its bucket.
    pub fn fail(&mut self, peer: &PeerId) {
        let key = KadKey::for_peer(peer);
        let Some(index) = self.local.bucket_index(&key) else {
            return;
        };
        if let Some(bucket) = self.buckets.get_mut(index) {
            let before = bucket.entries.len();
            bucket.entries.retain(|c| &c.peer != peer);
            bucket.replacements.retain(|c| &c.peer != peer);
            if bucket.entries.len() < before
                && let Some(replacement) = bucket.replacements.pop_back()
            {
                bucket.entries.push_back(replacement);
            }
        }
    }

    /// Whether `peer` is in the table.
    #[must_use]
    pub fn contains(&self, peer: &PeerId) -> bool {
        let key = KadKey::for_peer(peer);
        self.local
            .bucket_index(&key)
            .and_then(|i| self.buckets.get(i))
            .is_some_and(|b| b.entries.iter().any(|c| &c.peer == peer))
    }

    /// The address known for `peer`.
    #[must_use]
    pub fn address_of(&self, peer: &PeerId) -> Option<SocketAddr> {
        let key = KadKey::for_peer(peer);
        self.local
            .bucket_index(&key)
            .and_then(|i| self.buckets.get(i))
            .and_then(|b| b.entries.iter().find(|c| &c.peer == peer))
            .and_then(|c| c.address)
    }

    /// Up to `count` contacts closest to `target`, closest first.
    #[must_use]
    pub fn closest(&self, target: &KadKey, count: usize) -> Vec<Contact> {
        let mut all: Vec<&Contact> = self.buckets.iter().flat_map(|b| b.entries.iter()).collect();
        all.sort_by_key(|c| c.key.distance(target));
        all.into_iter().take(count).cloned().collect()
    }

    /// Every contact in the table.
    #[must_use]
    pub fn contacts(&self) -> Vec<Contact> {
        self.buckets
            .iter()
            .flat_map(|b| b.entries.iter().cloned())
            .collect()
    }

    /// The number of contacts in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.buckets.iter().map(|b| b.entries.len()).sum()
    }

    /// Whether the table is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The bucket size.
    #[must_use]
    pub fn k(&self) -> usize {
        self.k
    }
}
