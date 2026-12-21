//! Versioned hash chains for append-only logs.
//!
//! Each link's digest covers the chain's domain, the link's index, the full
//! text of the previous link's digest and the RFC 8785 canonical encoding of
//! the record. Changing, removing, inserting or reordering any record breaks
//! every later link, and [`ChainVerifier::verify`] reports the index of the
//! *first* broken link.
//!
//! # Link digest (format version 1)
//!
//! A [`crate::hash::Transcript`] with domain `legalis-crypto/chain/link/v1`
//! over the chosen [`HashAlgorithm`], with the fields, in order:
//!
//! | Label | Value |
//! |---|---|
//! | `chain` | the chain's domain tag, e.g. `legalis/audit/log/v1` |
//! | `version` | `1` as 8 big-endian bytes |
//! | `index` | zero-based link index as 8 big-endian bytes |
//! | `previous` | the previous link's stored digest text (`""` for index 0) |
//! | `record` | RFC 8785 bytes of the record |
//!
//! The result is stored as a [`PrefixedDigest`] text such as
//! `sha256:<hex>`. Because `previous` is the full stored text, including
//! the algorithm prefix, a chain can change algorithm (or continue after
//! links written by a legacy scheme) without ambiguity.
//!
//! # Legacy links
//!
//! Logs written before this crate existed used other schemes. A consumer
//! registers a [`LegacyLinkVerifier`] that recognises and checks those
//! stored digests; verification then accepts old links read-only, while
//! [`ChainWriter`] only ever writes current-format links. A digest that no
//! format recognises breaks the chain.
//!
//! Rules for legacy links:
//!
//! * A stored digest that parses as a [`PrefixedDigest`] is always checked
//!   as a current-format link; legacy verifiers are consulted only for text
//!   that does not parse (the existing Legalis logs store bare hex, which
//!   never does). A legacy format must therefore not look like
//!   `<algorithm>:<lowercase hex>` with one of this crate's algorithm names.
//! * Legacy links may only *precede* current-format links: once a
//!   current-format link has been seen (or the segment's `previous` digest
//!   is current-format), a later legacy link breaks the chain, so a legacy
//!   scheme cannot be used to rewrite the newer part of a log.
//!
//! A chain proves the order and integrity of the links that are present;
//! it cannot detect truncation of the newest links unless the head digest
//! is also anchored elsewhere (a signature, a Merkle tree, a published
//! checkpoint).
//!
//! # Example
//!
//! ```
//! use legalis_crypto::chain::{ChainVerifier, ChainWriter};
//! use legalis_crypto::HashAlgorithm;
//! use serde_json::json;
//!
//! let records = vec![json!({"event": "create"}), json!({"event": "amend"})];
//! let mut writer = ChainWriter::new("legalis/example/log/v1", HashAlgorithm::Sha256)?;
//! let stored: Vec<String> = records
//!     .iter()
//!     .map(|r| writer.append(r).map(|link| link.digest().to_string()))
//!     .collect::<Result<_, _>>()?;
//!
//! let verifier = ChainVerifier::new("legalis/example/log/v1")?;
//! verifier.verify(records.iter().zip(&stored))?;
//!
//! let mut tampered = records.clone();
//! tampered[0] = json!({"event": "delete"});
//! let err = verifier.verify(tampered.iter().zip(&stored)).unwrap_err();
//! assert!(matches!(err, legalis_crypto::CryptoError::ChainBroken { index: 0, .. }));
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::canonicalize_value;
use crate::error::{CryptoError, Result};
use crate::hash::{HashAlgorithm, PrefixedDigest, Transcript, validate_domain};

/// Transcript domain of every link digest.
pub const LINK_DOMAIN: &str = "legalis-crypto/chain/link/v1";
/// Link format version absorbed into every link digest.
pub const CHAIN_FORMAT_VERSION: u64 = 1;
/// The `previous` value of the first link (index 0).
pub const GENESIS_PREVIOUS: &str = "";

/// Computes the version-1 link digest (see the module documentation).
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a bad chain domain or a record that cannot
/// be canonicalised.
pub fn link_digest<R: Serialize + ?Sized>(
    algorithm: HashAlgorithm,
    chain_domain: &str,
    index: u64,
    previous: Option<&str>,
    record: &R,
) -> Result<PrefixedDigest> {
    let canonical = crate::canonical::to_canonical_bytes(record)?;
    link_digest_canonical(algorithm, chain_domain, index, previous, &canonical)
}

fn link_digest_canonical(
    algorithm: HashAlgorithm,
    chain_domain: &str,
    index: u64,
    previous: Option<&str>,
    canonical_record: &[u8],
) -> Result<PrefixedDigest> {
    validate_domain(chain_domain)?;
    let mut t = Transcript::with_algorithm(algorithm, LINK_DOMAIN)?;
    t.append("chain", chain_domain.as_bytes())
        .append_u64("version", CHAIN_FORMAT_VERSION)
        .append_u64("index", index)
        .append("previous", previous.unwrap_or(GENESIS_PREVIOUS).as_bytes())
        .append("record", canonical_record);
    t.finalize()
}

/// One link written by a [`ChainWriter`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainLink {
    index: u64,
    previous: Option<String>,
    digest: PrefixedDigest,
}

impl ChainLink {
    /// Zero-based position in the chain.
    #[must_use]
    pub fn index(&self) -> u64 {
        self.index
    }

    /// The previous link's stored digest text (`None` for index 0).
    #[must_use]
    pub fn previous(&self) -> Option<&str> {
        self.previous.as_deref()
    }

    /// This link's digest; store `digest().to_string()` with the record.
    #[must_use]
    pub fn digest(&self) -> &PrefixedDigest {
        &self.digest
    }
}

/// Appends links to a chain.
///
/// Writes only current-format links with one of this crate's
/// [`HashAlgorithm`]s; legacy formats are never written.
#[derive(Clone, Debug)]
pub struct ChainWriter {
    domain: String,
    algorithm: HashAlgorithm,
    next_index: u64,
    head: Option<String>,
}

impl ChainWriter {
    /// A writer for a new, empty chain.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad domain tag.
    pub fn new(domain: &str, algorithm: HashAlgorithm) -> Result<Self> {
        validate_domain(domain)?;
        Ok(Self {
            domain: domain.to_owned(),
            algorithm,
            next_index: 0,
            head: None,
        })
    }

    /// A writer continuing an existing chain whose last link has index
    /// `next_index - 1` and stored digest text `head` (which may be a
    /// legacy digest: the chain continues in the current format).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad domain, or when `head` is absent
    /// for a non-empty chain, present for an empty one, or empty.
    pub fn resume(
        domain: &str,
        algorithm: HashAlgorithm,
        next_index: u64,
        head: Option<&str>,
    ) -> Result<Self> {
        validate_domain(domain)?;
        match (next_index, head) {
            (0, None) => {}
            (n, Some(h)) if n > 0 && !h.is_empty() => {}
            _ => {
                return Err(CryptoError::malformed(
                    "hash chain",
                    "a non-empty chain needs a non-empty head digest, an empty chain none",
                ));
            }
        }
        Ok(Self {
            domain: domain.to_owned(),
            algorithm,
            next_index,
            head: head.map(str::to_owned),
        })
    }

    /// Appends a record and returns its link.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the record cannot be canonicalised;
    /// [`CryptoError::LimitExceeded`] when the index would overflow.
    pub fn append<R: Serialize + ?Sized>(&mut self, record: &R) -> Result<ChainLink> {
        let index = self.next_index;
        let following = index
            .checked_add(1)
            .ok_or_else(|| CryptoError::limit("hash chain length"))?;
        let digest = link_digest(
            self.algorithm,
            &self.domain,
            index,
            self.head.as_deref(),
            record,
        )?;
        let link = ChainLink {
            index,
            previous: self.head.take(),
            digest,
        };
        self.head = Some(link.digest.to_string());
        self.next_index = following;
        Ok(link)
    }

    /// Stored digest text of the last link, if any.
    #[must_use]
    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    /// Index the next appended link will get.
    #[must_use]
    pub fn next_index(&self) -> u64 {
        self.next_index
    }
}

/// A link written in a legacy format, handed to a [`LegacyLinkVerifier`].
#[derive(Debug)]
#[non_exhaustive]
pub struct LegacyLink<'a> {
    /// Zero-based position in the chain.
    pub index: u64,
    /// The previous link's stored digest text (`None` for index 0).
    pub previous: Option<&'a str>,
    /// The record as JSON.
    pub record: &'a Value,
    /// The RFC 8785 bytes of the record.
    pub canonical_record: &'a [u8],
    /// The digest text stored with this record.
    pub stored_digest: &'a str,
}

/// Checks links written by a legacy scheme, read-only.
///
/// Implement this in the crate that owns the legacy format (for example the
/// 64-bit polynomial hashes of earlier audit logs) and register it with
/// [`ChainVerifier::with_legacy`].
pub trait LegacyLinkVerifier: Send + Sync {
    /// A short name for error messages.
    fn name(&self) -> &str;

    /// `true` when `stored_digest` is in this verifier's format.
    fn recognizes(&self, stored_digest: &str) -> bool;

    /// Recomputes the legacy digest of `link` and compares it.
    ///
    /// # Errors
    ///
    /// Any error marks the link as broken.
    fn verify_link(&self, link: &LegacyLink<'_>) -> Result<()>;
}

/// The outcome of a successful verification.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChainVerified {
    /// Index the next link would have (the number of links checked plus
    /// the start index).
    pub next_index: u64,
    /// Stored digest text of the last checked link.
    pub head: Option<String>,
    /// How many of the checked links were in a legacy format.
    pub legacy_links: u64,
}

/// Verifies chains of one domain.
pub struct ChainVerifier {
    domain: String,
    legacy: Vec<Box<dyn LegacyLinkVerifier>>,
}

impl ChainVerifier {
    /// A verifier for chains written under `domain`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a bad domain tag.
    pub fn new(domain: &str) -> Result<Self> {
        validate_domain(domain)?;
        Ok(Self {
            domain: domain.to_owned(),
            legacy: Vec::new(),
        })
    }

    /// Registers a read-only verifier for a legacy link format.
    #[must_use]
    pub fn with_legacy(mut self, verifier: Box<dyn LegacyLinkVerifier>) -> Self {
        self.legacy.push(verifier);
        self
    }

    /// Verifies a whole chain from index 0. Each item is a record and the
    /// digest text stored with it.
    ///
    /// # Errors
    ///
    /// [`CryptoError::ChainBroken`] with the index of the first link that
    /// does not verify.
    pub fn verify<I, R, S>(&self, entries: I) -> Result<ChainVerified>
    where
        I: IntoIterator<Item = (R, S)>,
        R: Serialize,
        S: AsRef<str>,
    {
        self.verify_from(0, None, entries)
    }

    /// Verifies a segment that starts at `start_index`, after a link whose
    /// stored digest text is `previous` (already verified or anchored).
    ///
    /// # Errors
    ///
    /// [`CryptoError::ChainBroken`] with the index of the first link that
    /// does not verify; [`CryptoError::Malformed`] when `previous` does not
    /// match `start_index` (present exactly when `start_index > 0`).
    pub fn verify_from<I, R, S>(
        &self,
        start_index: u64,
        previous: Option<&str>,
        entries: I,
    ) -> Result<ChainVerified>
    where
        I: IntoIterator<Item = (R, S)>,
        R: Serialize,
        S: AsRef<str>,
    {
        if (start_index == 0) != previous.is_none() {
            return Err(CryptoError::malformed(
                "hash chain segment",
                "a previous digest is required exactly when the start index is not 0",
            ));
        }
        let mut prev: Option<String> = previous.map(str::to_owned);
        let mut index = start_index;
        let mut legacy_links = 0;
        let mut seen_current = previous.is_some_and(|p| p.parse::<PrefixedDigest>().is_ok());
        for (record, stored) in entries {
            let stored = stored.as_ref();
            let broken = |reason: String| CryptoError::ChainBroken {
                index,
                reason: reason.into(),
            };
            let value = crate::canonical::serialize_strict(&record)
                .map_err(|e| broken(format!("record cannot be canonicalised: {e}")))?;
            let canonical = canonicalize_value(&value)
                .map_err(|e| broken(format!("record cannot be canonicalised: {e}")))?;
            match stored.parse::<PrefixedDigest>() {
                Ok(expected) => {
                    let actual = link_digest_canonical(
                        expected.algorithm(),
                        &self.domain,
                        index,
                        prev.as_deref(),
                        canonical.as_bytes(),
                    )
                    .map_err(|e| broken(e.to_string()))?;
                    if actual != expected {
                        return Err(broken("digest mismatch".to_owned()));
                    }
                    seen_current = true;
                }
                Err(_) => {
                    if seen_current {
                        return Err(broken("legacy link after a current-format link".to_owned()));
                    }
                    let verifier = self
                        .legacy
                        .iter()
                        .find(|v| v.recognizes(stored))
                        .ok_or_else(|| broken("digest format not recognised".to_owned()))?;
                    let link = LegacyLink {
                        index,
                        previous: prev.as_deref(),
                        record: &value,
                        canonical_record: canonical.as_bytes(),
                        stored_digest: stored,
                    };
                    verifier
                        .verify_link(&link)
                        .map_err(|e| broken(format!("legacy {} link: {e}", verifier.name())))?;
                    legacy_links += 1;
                }
            }
            prev = Some(stored.to_owned());
            index = index
                .checked_add(1)
                .ok_or_else(|| CryptoError::limit("hash chain length"))?;
        }
        Ok(ChainVerified {
            next_index: index,
            head: prev,
            legacy_links,
        })
    }
}

impl fmt::Debug for ChainVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChainVerifier")
            .field("domain", &self.domain)
            .field(
                "legacy",
                &self.legacy.iter().map(|v| v.name()).collect::<Vec<_>>(),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::hex_encode;
    use crate::hash::sha256;
    use serde_json::json;

    const DOMAIN: &str = "legalis/test/log/v1";

    fn build(n: usize, alg: HashAlgorithm) -> (Vec<Value>, Vec<String>) {
        let records: Vec<Value> = (0..n)
            .map(|i| json!({"seq": i, "body": format!("r{i}")}))
            .collect();
        let mut w = ChainWriter::new(DOMAIN, alg).unwrap();
        let digests = records
            .iter()
            .map(|r| w.append(r).unwrap().digest().to_string())
            .collect();
        (records, digests)
    }

    #[test]
    fn link_digest_matches_documented_construction() {
        let record = json!({"b": 2, "a": 1});
        let d = link_digest(HashAlgorithm::Sha256, DOMAIN, 3, Some("sha256:00"), &record).unwrap();
        let mut t = Transcript::new(LINK_DOMAIN).unwrap();
        t.append("chain", DOMAIN.as_bytes())
            .append_u64("version", 1)
            .append_u64("index", 3)
            .append("previous", b"sha256:00")
            .append("record", br#"{"a":1,"b":2}"#);
        assert_eq!(d, t.finalize().unwrap());

        // Independent of the transcript type: the raw framed bytes.
        let mut raw = Vec::new();
        for part in [
            b"legalis-crypto/transcript/v1".as_slice(),
            LINK_DOMAIN.as_bytes(),
            b"chain",
            DOMAIN.as_bytes(),
            b"version",
            &1u64.to_be_bytes(),
            b"index",
            &3u64.to_be_bytes(),
            b"previous",
            b"sha256:00",
            b"record",
            br#"{"a":1,"b":2}"#,
        ] {
            raw.extend_from_slice(&(part.len() as u64).to_be_bytes());
            raw.extend_from_slice(part);
        }
        assert_eq!(
            d.to_string(),
            format!("sha256:{}", hex_encode(sha256(&raw).as_bytes()))
        );
    }

    #[test]
    fn valid_chains_verify_for_every_algorithm() {
        for alg in HashAlgorithm::ALL {
            let (records, digests) = build(6, alg);
            assert!(digests[0].starts_with(&format!("{}:", alg.name())));
            let v = ChainVerifier::new(DOMAIN).unwrap();
            let out = v.verify(records.iter().zip(&digests)).unwrap();
            assert_eq!(out.next_index, 6);
            assert_eq!(out.head.as_deref(), Some(digests[5].as_str()));
            assert_eq!(out.legacy_links, 0);
        }
        let v = ChainVerifier::new(DOMAIN).unwrap();
        let empty: Vec<(Value, String)> = Vec::new();
        assert_eq!(v.verify(empty).unwrap().next_index, 0);
    }

    fn broken_at(result: Result<ChainVerified>) -> u64 {
        match result {
            Err(CryptoError::ChainBroken { index, .. }) => index,
            other => panic!("expected a broken chain, got {other:?}"),
        }
    }

    #[test]
    fn first_broken_index_is_reported() {
        let (records, digests) = build(8, HashAlgorithm::Sha256);
        let v = ChainVerifier::new(DOMAIN).unwrap();
        for i in 0..8 {
            let mut r = records.clone();
            r[i] = json!({"seq": i, "body": "forged"});
            assert_eq!(broken_at(v.verify(r.iter().zip(&digests))), i as u64);

            let mut d = digests.clone();
            d[i] = digests[(i + 1) % 8].clone();
            assert_eq!(broken_at(v.verify(records.iter().zip(&d))), i as u64);
        }
        // Reordering two records.
        let mut r = records.clone();
        r.swap(2, 5);
        let mut d = digests.clone();
        d.swap(2, 5);
        assert_eq!(broken_at(v.verify(r.iter().zip(&d))), 2);
        // Removing a record from the middle.
        let (mut r, mut d) = (records.clone(), digests.clone());
        r.remove(3);
        d.remove(3);
        assert_eq!(broken_at(v.verify(r.iter().zip(&d))), 3);
        // Other domain.
        let other = ChainVerifier::new("legalis/test/other/v1").unwrap();
        assert_eq!(broken_at(other.verify(records.iter().zip(&digests))), 0);
        // Unknown digest format.
        let mut d = digests.clone();
        d[4] = "md5:00".to_owned();
        assert_eq!(broken_at(v.verify(records.iter().zip(&d))), 4);
        // Non-canonicalisable record.
        let bad: Vec<Value> = vec![json!(u64::MAX)];
        assert_eq!(broken_at(v.verify(bad.iter().zip(&digests))), 0);
    }

    #[test]
    fn segments_and_resume() {
        let (records, digests) = build(6, HashAlgorithm::Blake3);
        let v = ChainVerifier::new(DOMAIN).unwrap();
        let out = v
            .verify_from(3, Some(&digests[2]), records[3..].iter().zip(&digests[3..]))
            .unwrap();
        assert_eq!(out.next_index, 6);
        assert!(
            v.verify_from(3, None, records[3..].iter().zip(&digests[3..]))
                .is_err()
        );
        assert_eq!(
            broken_at(v.verify_from(3, Some(&digests[1]), records[3..].iter().zip(&digests[3..]))),
            3
        );

        let mut w =
            ChainWriter::resume(DOMAIN, HashAlgorithm::Blake3, 6, Some(&digests[5])).unwrap();
        let next = w.append(&json!({"seq": 6})).unwrap();
        assert_eq!(next.index(), 6);
        assert_eq!(next.previous(), Some(digests[5].as_str()));
        assert!(ChainWriter::resume(DOMAIN, HashAlgorithm::Sha256, 1, None).is_err());
        assert!(ChainWriter::resume(DOMAIN, HashAlgorithm::Sha256, 0, Some("x")).is_err());
        assert!(ChainWriter::resume(DOMAIN, HashAlgorithm::Sha256, 1, Some("")).is_err());
        assert!(ChainWriter::new("bad domain", HashAlgorithm::Sha256).is_err());
    }

    /// A stand-in for an old scheme: "legacy:" + hex(SHA-256(previous || record)).
    struct DemoLegacy;

    fn demo_legacy_digest(previous: Option<&str>, canonical: &[u8]) -> String {
        let mut buf = previous.unwrap_or("").as_bytes().to_vec();
        buf.extend_from_slice(canonical);
        format!("legacy:{}", sha256(&buf))
    }

    impl LegacyLinkVerifier for DemoLegacy {
        fn name(&self) -> &str {
            "demo"
        }
        fn recognizes(&self, stored: &str) -> bool {
            stored.starts_with("legacy:")
        }
        fn verify_link(&self, link: &LegacyLink<'_>) -> Result<()> {
            if demo_legacy_digest(link.previous, link.canonical_record) == link.stored_digest {
                Ok(())
            } else {
                Err(CryptoError::verification("legacy link"))
            }
        }
    }

    #[test]
    fn legacy_links_verify_read_only_and_chain_continues() {
        let records: Vec<Value> = (0..5).map(|i| json!({"seq": i})).collect();
        // Links 0..3 were written by the legacy scheme.
        let mut digests: Vec<String> = Vec::new();
        for r in &records[..3] {
            let canonical = crate::canonical::to_canonical_bytes(r).unwrap();
            let prev = digests.last().map(String::as_str);
            digests.push(demo_legacy_digest(prev, &canonical));
        }
        // Then the log migrated: new links continue from the legacy head.
        let mut w = ChainWriter::resume(
            DOMAIN,
            HashAlgorithm::Sha256,
            3,
            digests.last().map(String::as_str),
        )
        .unwrap();
        for r in &records[3..] {
            digests.push(w.append(r).unwrap().digest().to_string());
        }

        let plain = ChainVerifier::new(DOMAIN).unwrap();
        assert_eq!(broken_at(plain.verify(records.iter().zip(&digests))), 0);

        let v = ChainVerifier::new(DOMAIN)
            .unwrap()
            .with_legacy(Box::new(DemoLegacy));
        let out = v.verify(records.iter().zip(&digests)).unwrap();
        assert_eq!(out.legacy_links, 3);
        assert!(format!("{v:?}").contains("demo"));

        let mut forged = records.clone();
        forged[1] = json!({"seq": 99});
        assert_eq!(broken_at(v.verify(forged.iter().zip(&digests))), 1);

        // A legacy link after current-format links is rejected even if its
        // legacy digest is internally consistent.
        let mut later = digests.clone();
        let canonical = crate::canonical::to_canonical_bytes(&records[4]).unwrap();
        later[4] = demo_legacy_digest(Some(&later[3]), &canonical);
        assert_eq!(broken_at(v.verify(records.iter().zip(&later))), 4);
        // Same when the segment starts after a current-format link.
        assert_eq!(
            broken_at(v.verify_from(4, Some(&later[3]), records[4..].iter().zip(&later[4..]))),
            4
        );
    }
}
