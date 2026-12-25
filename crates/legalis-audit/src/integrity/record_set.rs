//! The digest of an ordered set of audit records, shared by every module
//! that signs or time-stamps "these records, in this order".
//!
//! The digest is the RFC 6962 Merkle tree hash (RFC 6962 section 2.1,
//! `legalis_crypto::merkle`) over one leaf per record:
//!
//! `leaf = SHA-256(0x00 || domain || 0x00 || record id (16 bytes) || record_hash (UTF-8))`
//!
//! The domain names the purpose (one constant of [`crate::contexts`] per
//! module), so the digest of a record set made for one purpose is never the
//! digest made for another. Order matters: reordering, adding, removing or
//! changing a record changes the root.
//!
//! [`records_root`] first recomputes every record's own hash
//! ([`AuditRecord::try_verify`]), so a record whose fields were edited while
//! its stored `record_hash` was kept never contributes a valid leaf.

use crate::{AuditError, AuditRecord, AuditResult};
use legalis_crypto::merkle::{MerkleTree, leaf_hash};
use uuid::Uuid;

/// Most records in one record set (the bound of
/// [`crate::integrity::blockchain::MAX_ANCHOR_BATCH`] as well).
pub(crate) const MAX_RECORD_SET: usize = 1 << 20;

/// The leaf of one record under `domain` (see the module documentation).
pub(crate) fn record_leaf(domain: &str, record_id: Uuid, record_hash: &str) -> [u8; 32] {
    let mut data = Vec::with_capacity(domain.len() + 17 + record_hash.len());
    data.extend_from_slice(domain.as_bytes());
    data.push(0);
    data.extend_from_slice(record_id.as_bytes());
    data.extend_from_slice(record_hash.as_bytes());
    *leaf_hash(&data).as_bytes()
}

/// The RFC 6962 root over `(record id, record_hash)` pairs, in order.
///
/// # Errors
///
/// [`AuditError::InvalidRecord`] for an empty set (a signature over no
/// records means nothing) or one larger than [`MAX_RECORD_SET`].
pub(crate) fn pairs_root(domain: &str, pairs: &[(Uuid, &str)]) -> AuditResult<[u8; 32]> {
    if pairs.is_empty() {
        return Err(AuditError::InvalidRecord(
            "a record set must contain at least one record".into(),
        ));
    }
    if pairs.len() > MAX_RECORD_SET {
        return Err(AuditError::InvalidRecord(format!(
            "a record set holds at most {MAX_RECORD_SET} records"
        )));
    }
    let tree = MerkleTree::from_leaf_hashes(pairs.iter().map(|(id, hash)| {
        legalis_crypto::hash::Digest::from_bytes(record_leaf(domain, *id, hash))
    }));
    Ok(*tree.root().as_bytes())
}

/// The root of `records` under `domain`, after checking each record's own
/// hash.
///
/// # Errors
///
/// As [`pairs_root`]; the error of [`AuditRecord::try_verify`] for a record
/// whose hash does not match its content (a legacy 0.1.6 hash included).
pub(crate) fn records_root(domain: &str, records: &[AuditRecord]) -> AuditResult<[u8; 32]> {
    for record in records {
        record.try_verify()?;
    }
    let pairs: Vec<(Uuid, &str)> = records
        .iter()
        .map(|r| (r.id, r.record_hash.as_str()))
        .collect();
    pairs_root(domain, &pairs)
}

/// `sha256:<hex>`, the text form of a root.
pub(crate) fn root_text(root: &[u8; 32]) -> String {
    format!("sha256:{}", legalis_crypto::encoding::hex_encode(root))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values computed independently with python3 hashlib:
    ///
    /// ```text
    /// import hashlib, uuid
    /// d = b"legalis/test/record-set/v1"
    /// def leaf(i, h): return hashlib.sha256(b"\x00" + d + b"\x00" + uuid.UUID(int=i).bytes + h.encode()).digest()
    /// def node(a, b): return hashlib.sha256(b"\x01" + a + b).digest()
    /// l = [leaf(1, "sha256:aa"), leaf(2, "sha256:bb"), leaf(3, "sha256:cc")]
    /// node(node(l[0], l[1]), l[2]).hex()   # RFC 6962: split at the largest power of two below n
    /// ```
    #[test]
    fn root_matches_an_independent_computation() {
        let domain = "legalis/test/record-set/v1";
        let pairs = [
            (Uuid::from_u128(1), "sha256:aa"),
            (Uuid::from_u128(2), "sha256:bb"),
            (Uuid::from_u128(3), "sha256:cc"),
        ];
        let root = pairs_root(domain, &pairs).unwrap();
        assert_eq!(
            legalis_crypto::encoding::hex_encode(&root),
            "24d2fc27e15065e86c05dc2a008e573443e8dd40c38f2c2d10e2e1ed2023d310"
        );
        let one = pairs_root(domain, &pairs[..1]).unwrap();
        assert_eq!(one, record_leaf(domain, Uuid::from_u128(1), "sha256:aa"));
    }

    #[test]
    fn order_content_and_domain_change_the_root() {
        let domain = "legalis/test/record-set/v1";
        let a = (Uuid::from_u128(1), "sha256:aa");
        let b = (Uuid::from_u128(2), "sha256:bb");
        let ab = pairs_root(domain, &[a, b]).unwrap();
        assert_ne!(ab, pairs_root(domain, &[b, a]).unwrap());
        assert_ne!(
            ab,
            pairs_root(domain, &[a, (Uuid::from_u128(2), "sha256:bc")]).unwrap()
        );
        assert_ne!(ab, pairs_root("legalis/test/other/v1", &[a, b]).unwrap());
        assert!(pairs_root(domain, &[]).is_err());
    }

    #[test]
    fn edited_records_are_refused() {
        let mut record = crate::chain::tests::sample(1);
        assert!(records_root("legalis/test/record-set/v1", &[record.clone()]).is_ok());
        record.statute_id = "edited".into();
        assert!(records_root("legalis/test/record-set/v1", &[record]).is_err());
    }
}
