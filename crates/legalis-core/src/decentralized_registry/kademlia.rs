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
//! A node acts only on messages whose sender the transport authenticated
//! ([`crate::transport::Envelope::authenticated_sender`]: the in-process
//! hub, TCP in signed or TLS client-certificate mode); others are dropped
//! and recorded ([`KademliaNode::take_refusals`]), unless
//! [`KademliaConfig::insecure_trust_claimed_sender_names`] is set for a
//! closed network. Over TCP in signed mode, where every node's key is
//! registered with the transport beforehand, this is a *permissioned*
//! DHT: only registered nodes can take part. Per message kind, an
//! authenticated node (whether or not it is in the routing table) may:
//!
//! * PING, FIND_NODE, GET_PROVIDERS: be answered, and is observed into
//!   the routing table like every authenticated sender (section 2.2);
//! * ADD_PROVIDER: store a provider record naming itself only (the message
//!   has no provider field, so no node can announce another), within
//!   [`KademliaConfig::max_provider_records`];
//! * an answer (PONG, NODES, PROVIDERS, ADD_PROVIDER_ACK): counts only
//!   when it comes from the node that was asked, under the request id.
//!
//! Addresses: a node's own announced address is bound to its name in the
//! [`PeerDirectory`] only when that name is the authenticated sender; the
//! contacts listed in an answer are the answering node's claims about
//! third parties and are used as lookup candidates only (their addresses
//! never reach the directory, and a signed transport cannot reach a
//! contact whose key it does not know). Authentication does not stop a
//! registered node from lying in its answers (wrong contacts, hidden
//! providers): a provider record is only a hint where to fetch content,
//! which must then be verified against its CID
//! ([`super::ContentId::decode_block`]), and with claims trusted nothing
//! stops a peer from choosing many names (Sybil and eclipse attacks are
//! not addressed then).
//! Bucket refresh of idle ranges (section 2.3) is not run on a timer;
//! [`KademliaNode::bootstrap`] and every lookup refresh the buckets they
//! touch.

mod key;
mod node;
mod routing;
mod wire;

pub use key::{KEY_BITS, KadKey};
pub use node::{
    AnnounceReport, KademliaConfig, KademliaError, KademliaNode, MAX_REMEMBERED_REFUSALS,
    PeerDirectory, ProviderLookup, RefusedMessage,
};
pub use routing::{Contact, RoutingTable};
pub use wire::{MAX_CONTACTS_PER_MESSAGE, WIRE_VERSION as KADEMLIA_WIRE_VERSION};

#[cfg(test)]
#[path = "kademlia/tests.rs"]
mod tests;
