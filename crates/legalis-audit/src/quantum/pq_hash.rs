//! Post-quantum hash primitives and post-quantum hash chains.
//!
//! Hash-based cryptography is the only signature/integrity family that is
//! *both* believed to be quantum-resistant *and* implementable in pure Rust
//! without elliptic-curve or lattice machinery — its security reduces solely to
//! the preimage / second-preimage resistance of an underlying cryptographic
//! hash. This module builds a [`PqHashChain`] on the **SHA-256** and
//! **SHA-512** (FIPS 180-4) of `legalis-crypto`.
//!
//! Against a quantum adversary, Grover's algorithm only quadratically speeds up
//! preimage search, so an `m`-bit digest retains roughly `m/2` bits of
//! post-quantum preimage security. SHA-256 therefore offers ~128-bit and
//! SHA-512 ~256-bit post-quantum security, which is why the chain is
//! parameterised over a [`PqHashAlgorithm`] (crypto-agility — a core
//! post-quantum design principle) rather than hard-wiring one digest.
//!
//! The hash chain of the records themselves ([`crate::chain`]) is SHA-256
//! since 0.1.7 (0.1.6 used a 64-bit polynomial), so it is as strong as a
//! [`PqHashChain`] with SHA-256. What a [`PqHashChain`] adds is a head that is
//! kept apart from the records and can use SHA-512: it is what
//! [`crate::quantum::hybrid`] signs. It covers a record through the record's
//! own hash, which [`PqHashChain::verify`] recomputes.

use crate::AuditRecord;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Domain-separation tag mixed into every post-quantum chain link.
const PQ_CHAIN_TAG: u8 = 0x10;

/// A cryptographic hash algorithm with a post-quantum-adequate output size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PqHashAlgorithm {
    /// SHA-256 (FIPS 180-4). 256-bit output → ~128-bit post-quantum security.
    Sha256,
    /// SHA-512 (FIPS 180-4). 512-bit output → ~256-bit post-quantum security.
    Sha512,
}

impl PqHashAlgorithm {
    /// Length in bytes of a digest produced by this algorithm.
    pub fn digest_len(self) -> usize {
        match self {
            PqHashAlgorithm::Sha256 => 32,
            PqHashAlgorithm::Sha512 => 64,
        }
    }

    /// Approximate post-quantum preimage security in bits (Grover-adjusted).
    pub fn quantum_security_bits(self) -> usize {
        match self {
            PqHashAlgorithm::Sha256 => 128,
            PqHashAlgorithm::Sha512 => 256,
        }
    }

    /// Human-readable algorithm name.
    pub fn name(self) -> &'static str {
        match self {
            PqHashAlgorithm::Sha256 => "SHA-256",
            PqHashAlgorithm::Sha512 => "SHA-512",
        }
    }
}

/// Dispatches a hash over `data` for the chosen algorithm.
pub fn pq_hash(algorithm: PqHashAlgorithm, data: &[u8]) -> Vec<u8> {
    match algorithm {
        PqHashAlgorithm::Sha256 => sha256(data).to_vec(),
        PqHashAlgorithm::Sha512 => sha512(data).to_vec(),
    }
}

/// Hashes `data` prefixed with a single domain-separation `tag` byte.
pub(crate) fn hash_tagged(algorithm: PqHashAlgorithm, tag: u8, data: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + data.len());
    buf.push(tag);
    buf.extend_from_slice(data);
    pq_hash(algorithm, &buf)
}

/// Hashes the concatenation of `left` and `right` under a domain-separation
/// `tag` (used for internal Merkle nodes).
pub(crate) fn hash_pair(algorithm: PqHashAlgorithm, tag: u8, left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(1 + left.len() + right.len());
    buf.push(tag);
    buf.extend_from_slice(left);
    buf.extend_from_slice(right);
    pq_hash(algorithm, &buf)
}

/// A keyed, hash-based pseudo-random generator used to expand a compact secret
/// `seed` into the many secret values that hash-based signatures require.
///
/// `output = H(seed || label || idx1_le || idx2_le)`.
pub(crate) fn prg(
    algorithm: PqHashAlgorithm,
    seed: &[u8],
    label: u8,
    idx1: u64,
    idx2: u64,
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(seed.len() + 1 + 16);
    buf.extend_from_slice(seed);
    buf.push(label);
    buf.extend_from_slice(&idx1.to_le_bytes());
    buf.extend_from_slice(&idx2.to_le_bytes());
    pq_hash(algorithm, &buf)
}

/// Lower-case hexadecimal encoding (avoids pulling in the `hex` crate).
pub fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit((byte >> 4) as u32, 16).unwrap_or('0'));
        out.push(char::from_digit((byte & 0x0f) as u32, 16).unwrap_or('0'));
    }
    out
}

// ---------------------------------------------------------------------------
// SHA-256 / SHA-512 (FIPS 180-4), from legalis-crypto
// ---------------------------------------------------------------------------

/// Computes the SHA-256 digest of `data` (delegates to
/// [`legalis_crypto::hash::sha256`]).
pub fn sha256(data: &[u8]) -> [u8; 32] {
    let digest = legalis_crypto::hash::sha256(data);
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_ref());
    out
}

/// Computes the SHA-512 digest of `data` (delegates to
/// [`legalis_crypto::hash::sha512`]).
pub fn sha512(data: &[u8]) -> [u8; 64] {
    let digest = legalis_crypto::hash::sha512(data);
    let mut out = [0u8; 64];
    out.copy_from_slice(digest.as_ref());
    out
}

// ---------------------------------------------------------------------------
// Post-quantum hash chain
// ---------------------------------------------------------------------------

/// Genesis (initialisation) value for an empty chain of a given algorithm.
fn genesis(algorithm: PqHashAlgorithm) -> Vec<u8> {
    pq_hash(algorithm, b"legalis-audit::pq-hash-chain::genesis::v1")
}

/// Whether every record matches its own hash (a 0.1.6 hash counts, for proofs
/// made over records of 0.1.6).
pub(crate) fn hashes_match(records: &[AuditRecord]) -> bool {
    records.iter().all(|r| {
        r.try_verify().is_ok() || crate::chain::legacy_v016_hash_matches(r).unwrap_or(false)
    })
}

/// Builds the canonical byte preimage for a chain link.
///
/// Binds the previous link, the record id/timestamp, the record's *existing*
/// (classical) hash and its statute id. Re-using `record_hash` keeps the
/// preimage deterministic (it contains no unordered `HashMap`s) while still
/// transitively committing to the full record content.
fn link_input(previous: &[u8], record: &AuditRecord) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.push(PQ_CHAIN_TAG);
    buf.extend_from_slice(previous);
    buf.extend_from_slice(record.id.as_bytes());
    buf.extend_from_slice(&record.timestamp.timestamp().to_le_bytes());
    buf.extend_from_slice(record.record_hash.as_bytes());
    buf.extend_from_slice(record.statute_id.as_bytes());
    buf
}

/// A single link in a [`PqHashChain`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PqChainLink {
    /// Identifier of the record this link covers.
    pub record_id: Uuid,
    /// Digest of the previous link (or the genesis value for the first link).
    pub previous: Vec<u8>,
    /// `H(previous || canonical(record))`.
    pub digest: Vec<u8>,
}

impl PqChainLink {
    /// Returns the link digest as a hex string.
    pub fn digest_hex(&self) -> String {
        to_hex(&self.digest)
    }
}

/// A tamper-evident hash chain over audit records using a post-quantum-adequate
/// cryptographic hash.
///
/// It runs beside the records' own hash chain and does not replace it (see
/// the module documentation).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PqHashChain {
    /// Algorithm used for every link.
    pub algorithm: PqHashAlgorithm,
    /// Ordered links, one per record.
    pub links: Vec<PqChainLink>,
}

impl PqHashChain {
    /// Builds a post-quantum hash chain over `records` in order.
    pub fn from_records(records: &[AuditRecord], algorithm: PqHashAlgorithm) -> Self {
        let mut links = Vec::with_capacity(records.len());
        let mut previous = genesis(algorithm);
        for record in records {
            let input = link_input(&previous, record);
            let digest = pq_hash(algorithm, &input);
            links.push(PqChainLink {
                record_id: record.id,
                previous: previous.clone(),
                digest: digest.clone(),
            });
            previous = digest;
        }
        Self { algorithm, links }
    }

    /// Returns the head (tip) digest of the chain, or the genesis value if the
    /// chain is empty.
    pub fn head(&self) -> Vec<u8> {
        match self.links.last() {
            Some(link) => link.digest.clone(),
            None => genesis(self.algorithm),
        }
    }

    /// Returns the head digest as a hex string.
    pub fn head_hex(&self) -> String {
        to_hex(&self.head())
    }

    /// Recomputes the chain from `records` and verifies that every stored link
    /// matches (digest, ordering and back-link) and that every record matches
    /// its own hash.
    pub fn verify(&self, records: &[AuditRecord]) -> bool {
        if records.len() != self.links.len() || !hashes_match(records) {
            return false;
        }
        let mut previous = genesis(self.algorithm);
        for (record, link) in records.iter().zip(self.links.iter()) {
            if link.record_id != record.id || link.previous != previous {
                return false;
            }
            let input = link_input(&previous, record);
            let digest = pq_hash(self.algorithm, &input);
            if digest != link.digest {
                return false;
            }
            previous = digest;
        }
        true
    }

    /// Number of links in the chain.
    pub fn len(&self) -> usize {
        self.links.len()
    }

    /// Whether the chain has no links.
    pub fn is_empty(&self) -> bool {
        self.links.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn record(statute: &str) -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            statute.to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "ok".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_sha256_nist_vectors() {
        assert_eq!(
            to_hex(&sha256(b"")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            to_hex(&sha256(b"abc")),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            to_hex(&sha256(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn test_sha512_nist_vectors() {
        assert_eq!(
            to_hex(&sha512(b"")),
            "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce\
             47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"
        );
        assert_eq!(
            to_hex(&sha512(b"abc")),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a\
             2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn test_pq_hash_dispatch_and_lengths() {
        assert_eq!(pq_hash(PqHashAlgorithm::Sha256, b"x").len(), 32);
        assert_eq!(pq_hash(PqHashAlgorithm::Sha512, b"x").len(), 64);
        assert_eq!(PqHashAlgorithm::Sha256.quantum_security_bits(), 128);
        assert_eq!(PqHashAlgorithm::Sha512.quantum_security_bits(), 256);
    }

    #[test]
    fn test_to_hex_roundtrip_shape() {
        assert_eq!(to_hex(&[0x00, 0x0f, 0xff]), "000fff");
    }

    #[test]
    fn test_pq_chain_build_and_verify() {
        let records: Vec<_> = (0..6).map(|i| record(&format!("s-{i}"))).collect();
        let chain = PqHashChain::from_records(&records, PqHashAlgorithm::Sha256);
        assert_eq!(chain.len(), 6);
        assert!(!chain.is_empty());
        assert!(chain.verify(&records));
        assert_eq!(chain.head().len(), 32);
    }

    #[test]
    fn test_pq_chain_detects_tamper() {
        let mut records: Vec<_> = (0..4).map(|i| record(&format!("s-{i}"))).collect();
        let chain = PqHashChain::from_records(&records, PqHashAlgorithm::Sha512);
        assert!(chain.verify(&records));
        // Mutate a record's stored hash → chain must reject.
        records[2].record_hash = "tampered".to_string();
        assert!(!chain.verify(&records));
    }

    #[test]
    fn test_pq_chain_detects_reorder() {
        let records: Vec<_> = (0..4).map(|i| record(&format!("s-{i}"))).collect();
        let chain = PqHashChain::from_records(&records, PqHashAlgorithm::Sha256);
        let mut reordered = records.clone();
        reordered.swap(0, 3);
        assert!(!chain.verify(&reordered));
    }

    #[test]
    fn test_empty_chain_head_is_genesis() {
        let chain = PqHashChain::from_records(&[], PqHashAlgorithm::Sha256);
        assert!(chain.is_empty());
        assert_eq!(chain.head(), genesis(PqHashAlgorithm::Sha256));
        assert!(chain.verify(&[]));
    }
}
