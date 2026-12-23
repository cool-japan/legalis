//! Content identifiers of statutes: CIDv1 over the canonical JSON-LD block.
//!
//! A statute's *block* is the RFC 8785 (JSON Canonicalization Scheme)
//! encoding of its JSON-LD format-version-2 document
//! ([`crate::formats::JsonLdConverter`]), which carries every field of the
//! statute and reads back to the statute that was written. Its content
//! identifier is the CIDv1 of that block ([multiformats CID
//! specification](https://github.com/multiformats/cid)):
//!
//! * multicodec `raw` (`0x55`): the block is stored and exchanged as opaque
//!   bytes, which every IPFS node and trustless gateway serves unchanged;
//! * multihash `sha2-256` (`0x12`, 32-byte digest, FIPS 180-4);
//! * text form: multibase `b` (RFC 4648 base32, lower case, no padding).
//!
//! The binary CID is `0x01 0x55 0x12 0x20 || SHA-256(block)`, so the text
//! form of every statute CID starts with `bafkrei`. The block can be put
//! into IPFS as a raw block and fetched back from any node, and a reader
//! verifies what it fetched with [`ContentId::verify_block`] and
//! [`ContentId::decode_block`] (which also checks that the bytes are the
//! canonical encoding of the statute they decode to).
//!
//! # Identifiers written by 0.1.6
//!
//! 0.1.6 wrote `"bafk"` followed by 40 hexadecimal digits (a truncated
//! SHA-256 over some of the fields), which is not a CID. Such strings are
//! read only by [`ContentId::parse_legacy_v016`] (and by deserialization),
//! are marked [`ContentId::is_legacy_v016`], never equal a computed
//! identifier, and can be checked against a statute with
//! [`ContentId::matches_legacy_v016`].

use std::fmt;

use legalis_crypto::HashAlgorithm;
use legalis_crypto::multiformats::{Cid, CidVersion, Multicodec};

use super::RegistryError;
use crate::Statute;

/// The multicodec of statute blocks.
pub const STATUTE_BLOCK_CODEC: Multicodec = Multicodec::Raw;

/// The hash function of statute CIDs.
pub const STATUTE_BLOCK_HASH: HashAlgorithm = HashAlgorithm::Sha256;

/// Largest statute block accepted for decoding (bytes). Statute documents
/// are text; 4 MiB is far above any real statute and bounds what a peer can
/// make this process parse.
pub const MAX_STATUTE_BLOCK: usize = 4 * 1024 * 1024;

const LEGACY_PREFIX: &str = "bafk";
const LEGACY_HEX_LEN: usize = 40;

/// Content identifier (CID) of a statute: see the module documentation.
///
/// The value holds the canonical text form (base32 lower case). Values read
/// from 0.1.6 data hold the old string and report
/// [`ContentId::is_legacy_v016`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContentId(String);

impl ContentId {
    /// The canonical block of `statute`: RFC 8785 JSON of its JSON-LD
    /// version-2 document.
    ///
    /// # Errors
    ///
    /// [`RegistryError::encoding`] when the statute has no JSON-LD form (a
    /// NaN or infinite number in a condition, or conditions nested deeper
    /// than the JSON-LD writer allows).
    pub fn canonical_block(statute: &Statute) -> Result<Vec<u8>, RegistryError> {
        let value = crate::formats::json_ld::statute_to_value(statute)
            .map_err(|e| RegistryError::encoding(e.to_string()))?;
        let text = legalis_crypto::canonical::canonicalize_value(&value)
            .map_err(|e| RegistryError::encoding(e.to_string()))?;
        Ok(text.into_bytes())
    }

    /// The content identifier of `statute` (the CID of its canonical
    /// block).
    ///
    /// # Errors
    ///
    /// As for [`ContentId::canonical_block`].
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_core::decentralized_registry::ContentId;
    ///
    /// let statute = Statute::new("s-1", "Title", Effect::new(EffectType::Grant, "benefit"));
    /// let cid = ContentId::try_from_statute(&statute)?;
    /// assert!(cid.as_str().starts_with("bafkrei"));
    /// assert_eq!(ContentId::parse(cid.as_str())?, cid);
    /// cid.verify_statute(&statute)?;
    /// # Ok::<(), legalis_core::decentralized_registry::RegistryError>(())
    /// ```
    pub fn try_from_statute(statute: &Statute) -> Result<Self, RegistryError> {
        Self::from_block(&Self::canonical_block(statute)?)
    }

    /// The content identifier of a block of bytes.
    ///
    /// # Errors
    ///
    /// [`RegistryError::encoding`] if the hash cannot be computed (not
    /// expected for SHA-256).
    pub fn from_block(block: &[u8]) -> Result<Self, RegistryError> {
        let cid = Cid::compute_v1(STATUTE_BLOCK_CODEC, STATUTE_BLOCK_HASH, block)
            .map_err(|e| RegistryError::encoding(e.to_string()))?;
        Ok(Self(cid.to_string()))
    }

    /// The content identifier of `statute`, or an empty identifier.
    ///
    /// Returns [`ContentId::try_from_statute`]'s identifier. For a statute
    /// that has no canonical block (see [`ContentId::canonical_block`]) it
    /// returns an identifier with the empty string, which
    /// [`ContentId::parse`] rejects and which never names stored content.
    #[deprecated(
        since = "0.1.7",
        note = "use ContentId::try_from_statute, which reports statutes without a canonical block"
    )]
    pub fn from_statute(statute: &Statute) -> Self {
        Self::try_from_statute(statute).unwrap_or_else(|_| Self(String::new()))
    }

    /// The identifier 0.1.6 computed for `statute`: `"bafk"` and the hex of
    /// the first 20 bytes of SHA-256 over the id, title, effect description
    /// and the `Debug` text of each precondition. Only for matching
    /// identifiers stored by 0.1.6.
    #[must_use]
    pub fn legacy_v016_string(statute: &Statute) -> String {
        let mut buf: Vec<u8> = Vec::new();
        buf.extend_from_slice(statute.id.as_bytes());
        buf.extend_from_slice(statute.title.as_bytes());
        buf.extend_from_slice(statute.effect.description.as_bytes());
        for condition in &statute.preconditions {
            buf.extend_from_slice(format!("{condition:?}").as_bytes());
        }
        let hash = legalis_crypto::hash::sha256(&buf);
        format!(
            "{LEGACY_PREFIX}{}",
            legalis_crypto::encoding::hex_encode(&hash.as_bytes()[..20])
        )
    }

    /// Get the CID as a string (the canonical text form).
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Parses a statute CID.
    ///
    /// Accepts a CIDv1 in any multibase the multiformats parser reads, with
    /// codec `raw` and a `sha2-256` multihash, and returns it in the
    /// canonical text form (base32 lower case), so two spellings of one CID
    /// give equal values.
    ///
    /// # Errors
    ///
    /// [`RegistryError::InvalidCid`] for anything else: malformed text,
    /// non-minimal varints, a wrong digest length, CIDv0, another codec or
    /// hash function, and the 0.1.6 strings (read those with
    /// [`ContentId::parse_legacy_v016`]).
    pub fn parse(s: &str) -> Result<Self, RegistryError> {
        let invalid = |reason: String| RegistryError::InvalidCid(format!("{s:?}: {reason}"));
        let cid = Cid::parse(s).map_err(|e| invalid(e.to_string()))?;
        Self::from_cid(&cid).map_err(|e| invalid(e.to_string()))
    }

    /// A statute content identifier from a parsed CID.
    ///
    /// # Errors
    ///
    /// [`RegistryError::InvalidCid`] unless the CID is version 1 with codec
    /// `raw` and a SHA-256 multihash.
    pub fn from_cid(cid: &Cid) -> Result<Self, RegistryError> {
        if cid.version() != CidVersion::V1 {
            return Err(RegistryError::InvalidCid(format!(
                "{cid}: statute CIDs are version 1"
            )));
        }
        if cid.codec() != STATUTE_BLOCK_CODEC.code() {
            return Err(RegistryError::InvalidCid(format!(
                "{cid}: codec 0x{:x} is not raw (0x55)",
                cid.codec()
            )));
        }
        if cid.hash().algorithm() != Some(STATUTE_BLOCK_HASH) || cid.hash().digest().len() != 32 {
            return Err(RegistryError::InvalidCid(format!(
                "{cid}: the multihash is not a 32-byte sha2-256 digest"
            )));
        }
        Ok(Self(cid.to_string()))
    }

    /// Reads an identifier written by 0.1.6: exactly `"bafk"` followed by 40
    /// lower-case hexadecimal digits.
    ///
    /// # Errors
    ///
    /// [`RegistryError::InvalidCid`] for any other string.
    pub fn parse_legacy_v016(s: &str) -> Result<Self, RegistryError> {
        if is_legacy_shape(s) {
            Ok(Self(s.to_string()))
        } else {
            Err(RegistryError::InvalidCid(format!(
                "{s:?} is not a 0.1.6 identifier (\"bafk\" and 40 lower-case hex digits)"
            )))
        }
    }

    /// Whether this identifier was read from 0.1.6 data.
    #[must_use]
    pub fn is_legacy_v016(&self) -> bool {
        is_legacy_shape(&self.0)
    }

    /// Whether this 0.1.6 identifier is the one 0.1.6 computed for
    /// `statute` (always `false` for a CID).
    ///
    /// The 0.1.6 identifier covered only some fields, so a match says only
    /// that the id, title, effect description and preconditions agree.
    #[must_use]
    pub fn matches_legacy_v016(&self, statute: &Statute) -> bool {
        self.is_legacy_v016() && self.0 == Self::legacy_v016_string(statute)
    }

    /// The parsed CID (`None` for a 0.1.6 identifier or an empty one).
    #[must_use]
    pub fn to_cid(&self) -> Option<Cid> {
        Cid::parse(&self.0).ok()
    }

    /// Checks that `block` hashes to this identifier.
    ///
    /// # Errors
    ///
    /// [`RegistryError::InvalidCid`] for an identifier that is not a CID
    /// (0.1.6 or empty), [`RegistryError::cid_mismatch`] when the block hashes
    /// to something else.
    pub fn verify_block(&self, block: &[u8]) -> Result<(), RegistryError> {
        let cid = self.to_cid().ok_or_else(|| {
            RegistryError::InvalidCid(format!("{:?} is not a CID and verifies nothing", self.0))
        })?;
        cid.verify(block).map_err(|_| {
            RegistryError::cid_mismatch(
                self.0.clone(),
                "the block does not hash to the identifier".to_string(),
            )
        })
    }

    /// Checks that `statute`'s canonical block hashes to this identifier.
    ///
    /// # Errors
    ///
    /// As for [`ContentId::canonical_block`] and [`ContentId::verify_block`].
    pub fn verify_statute(&self, statute: &Statute) -> Result<(), RegistryError> {
        self.verify_block(&Self::canonical_block(statute)?)
    }

    /// Verifies a block fetched for this identifier and decodes it.
    ///
    /// The block must hash to the identifier, be at most
    /// [`MAX_STATUTE_BLOCK`] bytes, read as a JSON-LD statute, and be
    /// exactly the canonical block of the statute it reads as (so that one
    /// statute has one identifier).
    ///
    /// # Errors
    ///
    /// [`RegistryError::cid_mismatch`] for a block of other content,
    /// [`RegistryError::encoding`] for one that is not a canonical statute
    /// block, [`RegistryError::InvalidCid`] for a non-CID identifier.
    pub fn decode_block(&self, block: &[u8]) -> Result<Statute, RegistryError> {
        if block.len() > MAX_STATUTE_BLOCK {
            return Err(RegistryError::encoding(format!(
                "a block of {} bytes exceeds the limit of {MAX_STATUTE_BLOCK}",
                block.len()
            )));
        }
        self.verify_block(block)?;
        let statute = decode_statute_block(block)?;
        if Self::canonical_block(&statute)? != block {
            return Err(RegistryError::encoding(
                "the block is not the canonical encoding of the statute it holds".to_string(),
            ));
        }
        Ok(statute)
    }
}

/// Reads a statute from block bytes (JSON-LD, any member order).
pub(crate) fn decode_statute_block(block: &[u8]) -> Result<Statute, RegistryError> {
    let text = std::str::from_utf8(block)
        .map_err(|_| RegistryError::encoding("the block is not UTF-8".to_string()))?;
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|e| RegistryError::encoding(e.to_string()))?;
    crate::formats::json_ld::statute_from_value(&value)
        .map_err(|e| RegistryError::encoding(e.to_string()))
}

fn is_legacy_shape(s: &str) -> bool {
    s.len() == LEGACY_PREFIX.len() + LEGACY_HEX_LEN
        && s.starts_with(LEGACY_PREFIX)
        && s[LEGACY_PREFIX.len()..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl fmt::Display for ContentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::str::FromStr for ContentId {
    type Err = RegistryError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(feature = "serde")]
impl serde::Serialize for ContentId {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

/// Reads a statute CID, or a 0.1.6 identifier (marked
/// [`ContentId::is_legacy_v016`]); every other string is an error.
#[cfg(feature = "serde")]
impl<'de> serde::Deserialize<'de> for ContentId {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        if is_legacy_shape(&text) {
            return Ok(Self(text));
        }
        Self::parse(&text).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[path = "cid_tests.rs"]
mod tests;
