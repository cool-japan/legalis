//! 256-bit Kademlia identifiers and the XOR metric.

use std::fmt;

use crate::decentralized_registry::ContentId;
use crate::transport::PeerId;

/// Bits of an identifier.
pub const KEY_BITS: usize = 256;

const NODE_DOMAIN: &[u8] = b"legalis/core/kademlia/node/v1\0";
const CONTENT_DOMAIN: &[u8] = b"legalis/core/kademlia/content/v1\0";

/// A point of the 256-bit Kademlia identifier space.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct KadKey([u8; 32]);

impl KadKey {
    /// The identifier of the node named `peer`:
    /// `SHA-256("legalis/core/kademlia/node/v1" || 0x00 || name)`.
    #[must_use]
    pub fn for_peer(peer: &PeerId) -> Self {
        Self::hash(NODE_DOMAIN, peer.as_str().as_bytes())
    }

    /// The key of a content identifier:
    /// `SHA-256("legalis/core/kademlia/content/v1" || 0x00 || binary CID)`
    /// (the text of a 0.1.6 identifier for those).
    #[must_use]
    pub fn for_content(cid: &ContentId) -> Self {
        match cid.to_cid() {
            Some(parsed) => Self::hash(CONTENT_DOMAIN, &parsed.to_bytes()),
            None => Self::hash(CONTENT_DOMAIN, cid.as_str().as_bytes()),
        }
    }

    fn hash(domain: &[u8], data: &[u8]) -> Self {
        let mut input = Vec::with_capacity(domain.len() + data.len());
        input.extend_from_slice(domain);
        input.extend_from_slice(data);
        let digest = legalis_crypto::hash::sha256(&input);
        let mut bytes = [0u8; 32];
        bytes.copy_from_slice(digest.as_bytes());
        Self(bytes)
    }

    /// An identifier from its bytes.
    #[must_use]
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// The bytes (big-endian).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// The XOR distance to `other` (compare distances with `Ord`, which is
    /// the big-endian integer order).
    #[must_use]
    pub fn distance(&self, other: &KadKey) -> KadKey {
        let mut out = [0u8; 32];
        for (o, (a, b)) in out.iter_mut().zip(self.0.iter().zip(other.0.iter())) {
            *o = a ^ b;
        }
        KadKey(out)
    }

    /// The k-bucket of `other` seen from `self`: the index `i` with
    /// `2^i <= distance < 2^(i+1)`, i.e. 255 minus the number of leading
    /// zero bits of the distance; `None` for `other == self`.
    #[must_use]
    pub fn bucket_index(&self, other: &KadKey) -> Option<usize> {
        let d = self.distance(other);
        let mut leading = 0usize;
        for byte in d.0 {
            if byte == 0 {
                leading += 8;
            } else {
                leading += byte.leading_zeros() as usize;
                return Some(KEY_BITS - 1 - leading);
            }
        }
        None
    }
}

impl fmt::Debug for KadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "KadKey({})",
            legalis_crypto::encoding::hex_encode(&self.0)
        )
    }
}

impl fmt::Display for KadKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&legalis_crypto::encoding::hex_encode(&self.0))
    }
}
