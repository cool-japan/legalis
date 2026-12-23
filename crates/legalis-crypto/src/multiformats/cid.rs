//! Content identifiers (CIDv0 and CIDv1).

use std::fmt;
use std::str::FromStr;

use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize, Serializer};

use super::multibase::{MAX_MULTIBASE_LEN, Multibase, multibase_decode};
use super::multicodec::Multicodec;
use super::multihash::Multihash;
use super::varint::{encode_varint, read_varint};
use crate::encoding::{base58btc_decode, base58btc_encode};
use crate::error::{CryptoError, Result};
use crate::hash::HashAlgorithm;

/// The CID version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum CidVersion {
    /// CIDv0: a bare base58btc SHA-256 multihash of a dag-pb block
    /// (`Qm…`).
    V0,
    /// CIDv1: `varint(1) || varint(codec) || multihash`.
    V1,
}

/// A content identifier.
///
/// * Binary: CIDv0 is the 34-byte multihash `0x12 0x20 <sha-256>`; CIDv1 is
///   `varint(1) || varint(codec) || multihash`.
/// * Text: CIDv0 is base58btc without a multibase prefix; CIDv1 is written
///   as multibase base32 lower case (`b…`, the IPFS default) by `Display`,
///   or in another base with [`Cid::to_string_of_base`], and parsed from any
///   base of [`Multibase`].
///
/// Parsing is strict: minimal varints, a known multihash of full length, no
/// trailing bytes, CIDv0 only with SHA-256. The codec of a CIDv1 may be any
/// code (the codec only names the block format; [`Cid::multicodec`] looks
/// it up). Identity multihashes ("inline" CIDs) are refused unless parsed
/// with [`Cid::parse_allowing_identity`] or [`Cid::from_bytes_allowing_identity`].
///
/// What a CID proves: [`Cid::verify`] checks that a block's bytes hash to
/// the CID's multihash. It does not check that the block is well-formed for
/// the codec, and for dag-pb it is the hash of the encoded node, not of a
/// file's content (`ipfs add` chunks files into UnixFS nodes; only a file
/// stored as one `raw` block has the CID of its bytes).
///
/// # Example
///
/// ```
/// use legalis_crypto::multiformats::{Cid, Multicodec};
/// use legalis_crypto::HashAlgorithm;
///
/// let cid = Cid::compute_v1(Multicodec::Raw, HashAlgorithm::Sha256, b"hello world\n")?;
/// assert_eq!(cid.to_string(), "bafkreifjjcie6lypi6ny7amxnfftagclbuxndqonfipmb64f2km2devei4");
/// let parsed: Cid = cid.to_string().parse()?;
/// parsed.verify(b"hello world\n")?;
/// assert!(parsed.verify(b"hello world").is_err());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Cid {
    version: CidVersion,
    codec: u64,
    hash: Multihash,
}

impl Cid {
    /// A CIDv0 over a SHA-256 multihash (the codec is dag-pb).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the multihash is not SHA-256.
    pub fn v0(hash: Multihash) -> Result<Self> {
        if hash.algorithm() != Some(HashAlgorithm::Sha256) {
            return Err(CryptoError::malformed(
                "CIDv0",
                "a CIDv0 multihash must be sha2-256",
            ));
        }
        Ok(Self {
            version: CidVersion::V0,
            codec: Multicodec::DagPb.code(),
            hash,
        })
    }

    /// A CIDv1 with a codec from the table.
    #[must_use]
    pub fn v1(codec: Multicodec, hash: Multihash) -> Self {
        Self {
            version: CidVersion::V1,
            codec: codec.code(),
            hash,
        }
    }

    /// A CIDv1 with any codec code (for codecs this crate does not name).
    ///
    /// # Errors
    ///
    /// [`CryptoError::LimitExceeded`] for a code above 2^63 - 1.
    pub fn v1_with_code(codec: u64, hash: Multihash) -> Result<Self> {
        super::varint::varint(codec)?;
        Ok(Self {
            version: CidVersion::V1,
            codec,
            hash,
        })
    }

    /// The CIDv1 of `block` under `codec`, hashed with `algorithm`.
    ///
    /// # Errors
    ///
    /// As for [`Multihash::compute`].
    pub fn compute_v1(codec: Multicodec, algorithm: HashAlgorithm, block: &[u8]) -> Result<Self> {
        Ok(Self::v1(codec, Multihash::compute(algorithm, block)?))
    }

    /// The CIDv0 of a dag-pb `block` (the encoded node, not a file's
    /// content).
    ///
    /// # Errors
    ///
    /// Never in practice; mirrors [`Cid::v0`].
    pub fn compute_v0(dag_pb_block: &[u8]) -> Result<Self> {
        Self::v0(Multihash::compute(HashAlgorithm::Sha256, dag_pb_block)?)
    }

    /// Checks that `block` hashes to this CID's multihash.
    ///
    /// # Errors
    ///
    /// [`CryptoError::VerificationFailed`] on mismatch.
    pub fn verify(&self, block: &[u8]) -> Result<()> {
        self.hash.verify(block)
    }

    /// The version.
    #[must_use]
    pub fn version(&self) -> CidVersion {
        self.version
    }

    /// The codec code.
    #[must_use]
    pub fn codec(&self) -> u64 {
        self.codec
    }

    /// The codec, when this crate names it.
    #[must_use]
    pub fn multicodec(&self) -> Option<Multicodec> {
        Multicodec::from_code(self.codec).ok()
    }

    /// The multihash.
    #[must_use]
    pub fn hash(&self) -> &Multihash {
        &self.hash
    }

    /// The same content as a CIDv1 (a CIDv0 becomes dag-pb CIDv1).
    #[must_use]
    pub fn to_v1(&self) -> Self {
        Self {
            version: CidVersion::V1,
            codec: self.codec,
            hash: self.hash.clone(),
        }
    }

    /// The binary form.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.hash.digest().len() + 8);
        if self.version == CidVersion::V1 {
            // 1 and the codec were range-checked on construction.
            let _ = encode_varint(1, &mut out);
            let _ = encode_varint(self.codec, &mut out);
        }
        self.hash.write(&mut out);
        out
    }

    /// Parses the binary form; identity multihashes are refused.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for bad varints, truncation or trailing
    /// bytes; [`CryptoError::UnsupportedVersion`] for a version other than
    /// 0 or 1; [`CryptoError::Unsupported`] for an unsupported multihash.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::parse_bytes(bytes, false)
    }

    /// As [`Cid::from_bytes`], also accepting identity multihashes.
    ///
    /// # Errors
    ///
    /// As for [`Cid::from_bytes`].
    pub fn from_bytes_allowing_identity(bytes: &[u8]) -> Result<Self> {
        Self::parse_bytes(bytes, true)
    }

    fn parse_bytes(bytes: &[u8], allow_identity: bool) -> Result<Self> {
        if bytes.len() == 34 && bytes[0] == 0x12 && bytes[1] == 0x20 {
            return Self::v0(Multihash::from_bytes(bytes)?);
        }
        let mut pos = 0;
        let version = read_varint(bytes, &mut pos)?;
        match version {
            1 => {}
            0x12 => {
                return Err(CryptoError::malformed(
                    "CID",
                    "a CIDv0 is exactly a 34-byte sha2-256 multihash",
                ));
            }
            other => {
                return Err(CryptoError::UnsupportedVersion {
                    what: "CID",
                    version: u32::try_from(other).unwrap_or(u32::MAX),
                });
            }
        }
        let codec = read_varint(bytes, &mut pos)?;
        let hash = Multihash::read(bytes, &mut pos, allow_identity)?;
        if pos != bytes.len() {
            return Err(CryptoError::malformed("CID", "trailing bytes"));
        }
        Ok(Self {
            version: CidVersion::V1,
            codec,
            hash,
        })
    }

    /// Parses the text form; identity multihashes are refused.
    ///
    /// # Errors
    ///
    /// As for [`Cid::from_bytes`], plus the multibase errors of
    /// [`super::multibase_decode`].
    pub fn parse(text: &str) -> Result<Self> {
        Self::parse_text(text, false)
    }

    /// As [`Cid::parse`], also accepting identity multihashes.
    ///
    /// # Errors
    ///
    /// As for [`Cid::parse`].
    pub fn parse_allowing_identity(text: &str) -> Result<Self> {
        Self::parse_text(text, true)
    }

    fn parse_text(text: &str, allow_identity: bool) -> Result<Self> {
        if text.len() > MAX_MULTIBASE_LEN {
            return Err(CryptoError::limit("CID text too long"));
        }
        if text.len() == 46 && text.starts_with("Qm") {
            let bytes = base58btc_decode(text)?;
            let cid = Self::parse_bytes(&bytes, allow_identity)?;
            if cid.version != CidVersion::V0 {
                return Err(CryptoError::malformed("CIDv0", "not a sha2-256 multihash"));
            }
            return Ok(cid);
        }
        let (_, bytes) = multibase_decode(text)?;
        let cid = Self::parse_bytes(&bytes, allow_identity)?;
        if cid.version == CidVersion::V0 {
            return Err(CryptoError::malformed(
                "CID",
                "a CIDv0 must be written in base58btc without a multibase prefix",
            ));
        }
        Ok(cid)
    }

    /// The text form in `base`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a CIDv0 in any base other than
    /// [`Multibase::Base58Btc`] (written without prefix).
    pub fn to_string_of_base(&self, base: Multibase) -> Result<String> {
        match self.version {
            CidVersion::V0 if base == Multibase::Base58Btc => {
                Ok(base58btc_encode(&self.to_bytes()))
            }
            CidVersion::V0 => Err(CryptoError::unsupported_of(
                crate::error::UnsupportedKind::CidVersion,
                "a CIDv0 has only the base58btc text form",
            )),
            CidVersion::V1 => Ok(base.encode(&self.to_bytes())),
        }
    }
}

impl fmt::Display for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.version {
            CidVersion::V0 => f.write_str(&base58btc_encode(&self.to_bytes())),
            CidVersion::V1 => f.write_str(&Multibase::Base32Lower.encode(&self.to_bytes())),
        }
    }
}

impl FromStr for Cid {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

impl Serialize for Cid {
    fn serialize<S: Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Cid {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        struct CidVisitor;

        impl Visitor<'_> for CidVisitor {
            type Value = Cid;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a CID string")
            }

            fn visit_str<E: de::Error>(self, v: &str) -> std::result::Result<Cid, E> {
                v.parse().map_err(E::custom)
            }
        }

        deserializer.deserialize_str(CidVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn versions_and_strictness() {
        let cid = Cid::compute_v1(Multicodec::DagCbor, HashAlgorithm::Sha256, b"x").unwrap();
        let bytes = cid.to_bytes();
        assert_eq!(&bytes[..4], [0x01, 0x71, 0x12, 0x20]);
        assert_eq!(Cid::from_bytes(&bytes).unwrap(), cid);
        let mut trailing = bytes.clone();
        trailing.push(0);
        assert!(Cid::from_bytes(&trailing).unwrap_err().is_malformed());
        let mut v2 = bytes.clone();
        v2[0] = 2;
        assert!(Cid::from_bytes(&v2).unwrap_err().is_unsupported());
        // Every supported base parses to the same CID.
        for &base in Multibase::ALL {
            let text = cid.to_string_of_base(base).unwrap();
            assert_eq!(Cid::parse(&text).unwrap(), cid, "{base:?}");
        }
        let v0 = Cid::compute_v0(b"node").unwrap();
        let text = v0.to_string();
        assert!(text.starts_with("Qm") && text.len() == 46);
        assert_eq!(Cid::parse(&text).unwrap(), v0);
        assert!(v0.to_string_of_base(Multibase::Base32Lower).is_err());
        // A CIDv0 hidden behind a multibase prefix is refused.
        let hidden = Multibase::Base32Lower.encode(&v0.to_bytes());
        assert!(Cid::parse(&hidden).is_err());
        assert_eq!(v0.to_v1().codec(), Multicodec::DagPb.code());
        // Identity is opt-in.
        let inline = Cid::v1(Multicodec::Raw, Multihash::identity(b"tiny").unwrap());
        assert!(
            Cid::parse(&inline.to_string())
                .unwrap_err()
                .is_unsupported()
        );
        assert_eq!(
            Cid::parse_allowing_identity(&inline.to_string()).unwrap(),
            inline
        );
        let json = serde_json::to_string(&cid).unwrap();
        assert_eq!(serde_json::from_str::<Cid>(&json).unwrap(), cid);
    }

    proptest! {
        #[test]
        fn never_panics(raw in proptest::collection::vec(any::<u8>(), 0..80)) {
            if let Ok(cid) = Cid::from_bytes_allowing_identity(&raw) {
                prop_assert_eq!(cid.to_bytes(), raw.clone());
            }
            let text = String::from_utf8_lossy(&raw);
            if let Ok(cid) = Cid::parse_allowing_identity(&text) {
                prop_assert_eq!(Cid::parse_allowing_identity(&cid.to_string()).unwrap(), cid);
            }
        }
    }
}
