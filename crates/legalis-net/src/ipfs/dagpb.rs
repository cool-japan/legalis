//! dag-pb: the block format of UnixFS (the IPLD `dag-pb` specification).

use legalis_crypto::multiformats::Cid;
use legalis_crypto::{CryptoError, UnsupportedKind};

use super::error::{malformed, unverifiable};
use super::pb::{
    PbReader, WIRE_LEN, WIRE_VARINT, put_bytes_field, put_key, put_varint, put_varint_field,
};
use crate::error::NetError;

/// Most links one dag-pb node may have when decoded here.
pub const MAX_LINKS: usize = 65_536;

/// A link of a dag-pb node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PbLink {
    /// The child's CID.
    pub hash: Cid,
    /// The link name (`None` when absent; UnixFS files use `Some("")`).
    pub name: Option<String>,
    /// The cumulative size of the child's subtree, as claimed by the
    /// encoder (advisory; never trusted for verification).
    pub tsize: Option<u64>,
}

/// A decoded dag-pb node.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PbNode {
    /// The links, in encoded order.
    pub links: Vec<PbLink>,
    /// The data field (UnixFS metadata for UnixFS nodes).
    pub data: Option<Vec<u8>>,
}

/// A CID error: an unsupported multihash means the data cannot be
/// verified; everything else (including an unsupported multibase or CID
/// version) means the CID is malformed.
pub(crate) fn cid_error(what: &str, error: CryptoError) -> NetError {
    if error.unsupported_kind() == Some(UnsupportedKind::Multihash) {
        unverifiable(what, error.to_string())
    } else {
        malformed(what, error.to_string())
    }
}

impl PbNode {
    /// Decode strictly as the specification requires: only fields 1 (Data)
    /// and 2 (Links) with their wire types, every link before the data, at
    /// most one data field, and in each link `Hash` (required), `Name`,
    /// `Tsize` in that order, at most once each, with minimal varints.
    ///
    /// # Errors
    ///
    /// [`super::IpfsError::Malformed`]; [`super::IpfsError::Unverifiable`]
    /// for a link CID whose hash function this crate does not provide.
    pub fn decode(bytes: &[u8]) -> Result<Self, NetError> {
        let mut reader = PbReader::new(bytes, "dag-pb node");
        let mut node = PbNode::default();
        while !reader.is_empty() {
            let (field, wire) = reader.key()?;
            match (field, wire) {
                (2, WIRE_LEN) => {
                    if node.data.is_some() {
                        return Err(malformed("dag-pb node", "a link after the data field"));
                    }
                    if node.links.len() >= MAX_LINKS {
                        return Err(super::error::limit("dag-pb links", MAX_LINKS as u64));
                    }
                    node.links.push(decode_link(reader.bytes()?)?);
                }
                (1, WIRE_LEN) => {
                    if node.data.is_some() {
                        return Err(malformed("dag-pb node", "two data fields"));
                    }
                    node.data = Some(reader.bytes()?.to_vec());
                }
                _ => {
                    return Err(malformed(
                        "dag-pb node",
                        format!("unexpected field {field} with wire type {wire}"),
                    ));
                }
            }
        }
        Ok(node)
    }

    /// The canonical encoding (links, then data).
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for link in &self.links {
            let mut encoded = Vec::new();
            put_bytes_field(&mut encoded, 1, &link.hash.to_bytes());
            if let Some(name) = &link.name {
                put_bytes_field(&mut encoded, 2, name.as_bytes());
            }
            if let Some(tsize) = link.tsize {
                put_varint_field(&mut encoded, 3, tsize);
            }
            put_key(&mut out, 2, WIRE_LEN);
            put_varint(&mut out, encoded.len() as u64);
            out.extend_from_slice(&encoded);
        }
        if let Some(data) = &self.data {
            put_bytes_field(&mut out, 1, data);
        }
        out
    }
}

fn decode_link(bytes: &[u8]) -> Result<PbLink, NetError> {
    let mut reader = PbReader::new(bytes, "dag-pb link");
    let mut hash = None;
    let mut name = None;
    let mut tsize = None;
    let mut last_field = 0u64;
    while !reader.is_empty() {
        let (field, wire) = reader.key()?;
        if field <= last_field {
            return Err(malformed("dag-pb link", "fields out of order or repeated"));
        }
        last_field = field;
        match (field, wire) {
            (1, WIRE_LEN) => {
                let cid = Cid::from_bytes_allowing_identity(reader.bytes()?)
                    .map_err(|e| cid_error("dag-pb link CID", e))?;
                hash = Some(cid);
            }
            (2, WIRE_LEN) => {
                let text = std::str::from_utf8(reader.bytes()?)
                    .map_err(|_| malformed("dag-pb link", "name is not UTF-8"))?;
                name = Some(text.to_string());
            }
            (3, WIRE_VARINT) => tsize = Some(reader.varint()?),
            _ => {
                return Err(malformed(
                    "dag-pb link",
                    format!("unexpected field {field} with wire type {wire}"),
                ));
            }
        }
    }
    let hash = hash.ok_or_else(|| malformed("dag-pb link", "no Hash field"))?;
    Ok(PbLink { hash, name, tsize })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strict_field_rules() -> Result<(), NetError> {
        // An empty node is valid.
        assert_eq!(PbNode::decode(&[])?, PbNode::default());
        // Data then a link.
        let mut node = PbNode {
            links: Vec::new(),
            data: Some(vec![1, 2]),
        };
        let mut bytes = node.encode();
        let link_cid = Cid::compute_v0(b"x").map_err(|e| cid_error("t", e))?;
        node = PbNode {
            links: vec![PbLink {
                hash: link_cid,
                name: Some(String::new()),
                tsize: Some(3),
            }],
            data: None,
        };
        bytes.extend_from_slice(&node.encode());
        assert!(PbNode::decode(&bytes).is_err());
        // Round trip.
        let encoded = node.encode();
        assert_eq!(PbNode::decode(&encoded)?, node);
        // Unknown field.
        assert!(PbNode::decode(&[0x18, 0x01]).is_err());
        // Link without hash.
        assert!(PbNode::decode(&[0x12, 0x02, 0x18, 0x01]).is_err());
        Ok(())
    }

    /// CID errors are told apart by the kind legalis-crypto gives them,
    /// not by their text: an unknown multihash function cannot be
    /// verified, every other problem (an unknown multibase prefix, CID
    /// version or codec) is a malformed CID.
    #[test]
    fn cid_errors_are_classified_by_kind() {
        use crate::ipfs::IpfsError;
        let kind = |text: &str| {
            let error = Cid::parse(text).err().map(|e| cid_error("link", e));
            match error {
                Some(NetError::Ipfs(e)) => Some(match *e {
                    IpfsError::Unverifiable { .. } => "unverifiable",
                    IpfsError::Malformed { .. } => "malformed",
                    _ => "other",
                }),
                _ => None,
            }
        };
        // CIDv1, raw codec, multihash function 0xb220 (blake2b-256, which
        // this crate does not implement), 32 bytes.
        let mut unknown_hash = vec![0x01, 0x55, 0xa0, 0xe4, 0x02, 0x20];
        unknown_hash.extend_from_slice(&[7; 32]);
        let text = legalis_crypto::multiformats::Multibase::Base32Lower.encode(&unknown_hash);
        assert_eq!(kind(&text), Some("unverifiable"));
        // An unknown multibase prefix ('!' is not a multibase).
        assert_eq!(kind("!bafy"), Some("malformed"));
        // Not a CID at all.
        assert_eq!(kind("b"), Some("malformed"));
    }
}
