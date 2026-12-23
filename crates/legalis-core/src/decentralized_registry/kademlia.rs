//! A Kademlia distributed hash table for finding the providers of statute
//! content, over the crate's [`crate::transport::Transport`].
//!
//! Implemented from Maymounkov and Mazières, "Kademlia: A Peer-to-peer
//! Information System Based on the XOR Metric" (IPTPS 2002):
//!
//! * 256-bit identifiers ([`KadKey`]): a node's is SHA-256 over a domain
//!   tag and its transport name, a content key SHA-256 over another domain
//!   tag and the binary CID. The distance of two identifiers is their XOR,
//!   compared as a big-endian integer (section 2.1).
//! * Routing table of 256 *k-buckets* (section 2.2): bucket `i` holds up to
//!   `k` contacts at a distance in `[2^i, 2^(i+1))`, least recently seen
//!   first. A contact that is seen again moves to the tail; a new contact
//!   for a full bucket waits in the bucket's replacement cache and takes
//!   the place of a contact that fails to answer (section 4.1).
//! * Remote procedures PING, FIND_NODE, GET_PROVIDERS (FIND_VALUE for
//!   provider records) and ADD_PROVIDER (STORE of a provider record),
//!   section 2.3.
//! * Iterative node lookup with parallelism `alpha` (section 2.3): the
//!   `alpha` closest contacts not yet queried are asked in parallel, their
//!   answers merged, until the `k` closest contacts known have all
//!   answered. Contacts that do not answer within the RPC timeout are
//!   dropped from the shortlist and from the routing table.
//! * Provider records are stored on the `k` nodes closest to the content
//!   key and expire after [`KademliaConfig::provider_ttl`] (measured with an
//!   injected [`crate::clock::Clock`]); providers re-announce to keep them
//!   alive (the paper's republishing is the caller's schedule here).
//!
//! # Trust and limits
//!
//! The sender name of a message is the transport's claim
//! ([`crate::transport::Envelope::from`]), not an authenticated identity.
//! A node accepts a provider record only for the sender itself (no node
//! can announce another node as provider), but nothing stops a peer from
//! choosing many names: Sybil and eclipse attacks are not addressed, and a
//! provider record is only a hint where to fetch content, which must then
//! be verified against its CID ([`super::ContentId::decode_block`]).
//! Addresses learned from peers ([`PeerDirectory`]) are claims as well.
//! Bucket refresh of idle ranges (section 2.3) is not run on a timer;
//! [`KademliaNode::bootstrap`] and every lookup refresh the buckets they
//! touch.

mod key;
mod node;
mod routing;
mod wire;

pub use key::{KEY_BITS, KadKey};
pub use node::{
    AnnounceReport, KademliaConfig, KademliaError, KademliaNode, PeerDirectory, ProviderLookup,
};
pub use routing::{Contact, RoutingTable};
pub use wire::{MAX_CONTACTS_PER_MESSAGE, WIRE_VERSION as KADEMLIA_WIRE_VERSION};

#[cfg(test)]
#[path = "kademlia/tests.rs"]
mod tests;
