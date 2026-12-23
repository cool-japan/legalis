//! Multicodec codes used by Legalis, taken from the published table.

use crate::error::{CryptoError, Result};

/// Registration status in the multicodec table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MulticodecStatus {
    /// `permanent`: the code will never change.
    Permanent,
    /// `draft`: registered and in use (did:key's `ed25519-pub` is draft),
    /// but its definition may still change.
    Draft,
}

macro_rules! multicodecs {
    ($( $(#[$doc:meta])* $variant:ident = ($code:expr, $name:literal, $tag:literal, $status:ident), )*) => {
        /// The multicodec entries this crate knows, each with the code, name
        /// and tag of the multicodec table (`table.csv` of
        /// multiformats/multicodec; the copy checked by the tests is
        /// `tests/data/multicodec_table.csv`).
        ///
        /// No code here is invented: a test compares every entry with that
        /// table. Draft entries count as registered (the table lists them
        /// with a code), and [`Multicodec::status`] says which they are.
        /// The crate's own hybrid keys (Ed25519 + ML-DSA, X25519 + ML-KEM
        /// with this crate's combiner) have no entry, so they cannot be
        /// expressed as a multicodec key; X-Wing (`mlkem-768-x25519-pub`)
        /// is a different construction and is not listed.
        ///
        /// # Example
        ///
        /// ```
        /// use legalis_crypto::multiformats::Multicodec;
        ///
        /// assert_eq!(Multicodec::DagCbor.code(), 0x71);
        /// assert_eq!(Multicodec::from_code(0xed)?, Multicodec::Ed25519Pub);
        /// assert_eq!(Multicodec::MlDsa65Pub.name(), "mldsa-65-pub");
        /// # Ok::<(), legalis_crypto::CryptoError>(())
        /// ```
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Multicodec {
            $( $(#[$doc])* $variant, )*
        }

        impl Multicodec {
            /// Every entry, in table order.
            pub const ALL: &'static [Multicodec] = &[ $( Multicodec::$variant, )* ];

            /// The code.
            #[must_use]
            pub const fn code(self) -> u64 {
                match self { $( Multicodec::$variant => $code, )* }
            }

            /// The name in the table.
            #[must_use]
            pub const fn name(self) -> &'static str {
                match self { $( Multicodec::$variant => $name, )* }
            }

            /// The tag in the table (`multihash`, `ipld`, `key`, ...).
            #[must_use]
            pub const fn tag(self) -> &'static str {
                match self { $( Multicodec::$variant => $tag, )* }
            }

            /// The registration status.
            #[must_use]
            pub const fn status(self) -> MulticodecStatus {
                match self { $( Multicodec::$variant => MulticodecStatus::$status, )* }
            }
        }
    };
}

multicodecs! {
    /// `identity` multihash: the data itself, unhashed.
    Identity = (0x00, "identity", "multihash", Permanent),
    /// `cidv1`.
    Cidv1 = (0x01, "cidv1", "cid", Permanent),
    /// `sha1` multihash (legacy; not produced by [`super::Multihash`]).
    Sha1 = (0x11, "sha1", "multihash", Permanent),
    /// `sha2-256` multihash.
    Sha2_256 = (0x12, "sha2-256", "multihash", Permanent),
    /// `sha2-512` multihash.
    Sha2_512 = (0x13, "sha2-512", "multihash", Permanent),
    /// `sha3-256` multihash.
    Sha3_256 = (0x16, "sha3-256", "multihash", Permanent),
    /// `keccak-256` multihash.
    Keccak256 = (0x1b, "keccak-256", "multihash", Draft),
    /// `blake3` multihash (32-byte default output).
    Blake3 = (0x1e, "blake3", "multihash", Draft),
    /// `cbor`.
    Cbor = (0x51, "cbor", "ipld", Permanent),
    /// `raw`: bytes with no structure.
    Raw = (0x55, "raw", "ipld", Permanent),
    /// `dag-pb`: MerkleDAG protobuf (UnixFS; CIDv0).
    DagPb = (0x70, "dag-pb", "ipld", Permanent),
    /// `dag-cbor`.
    DagCbor = (0x71, "dag-cbor", "ipld", Permanent),
    /// `libp2p-key`.
    Libp2pKey = (0x72, "libp2p-key", "ipld", Permanent),
    /// `git-raw`: a raw git object.
    GitRaw = (0x78, "git-raw", "ipld", Permanent),
    /// `md5` multihash (legacy; not produced by [`super::Multihash`]).
    Md5 = (0xd5, "md5", "multihash", Draft),
    /// `secp256k1-pub`: compressed SEC1 point.
    Secp256k1Pub = (0xe7, "secp256k1-pub", "key", Draft),
    /// `x25519-pub`.
    X25519Pub = (0xec, "x25519-pub", "key", Draft),
    /// `ed25519-pub`.
    Ed25519Pub = (0xed, "ed25519-pub", "key", Draft),
    /// `dag-json`.
    DagJson = (0x0129, "dag-json", "ipld", Permanent),
    /// `json`.
    Json = (0x0200, "json", "ipld", Permanent),
    /// `car`: Content Addressable aRchive.
    Car = (0x0202, "car", "serialization", Draft),
    /// `ripemd-160` multihash (legacy; not produced by [`super::Multihash`]).
    Ripemd160 = (0x1053, "ripemd-160", "multihash", Draft),
    /// `p256-pub`: compressed SEC1 point.
    P256Pub = (0x1200, "p256-pub", "key", Draft),
    /// `p384-pub`: compressed SEC1 point.
    P384Pub = (0x1201, "p384-pub", "key", Draft),
    /// `rsa-pub`: PKCS #1 `RSAPublicKey` DER.
    RsaPub = (0x1205, "rsa-pub", "key", Draft),
    /// `mlkem-768-pub` (FIPS 203).
    MlKem768Pub = (0x120c, "mlkem-768-pub", "key", Draft),
    /// `mlkem-1024-pub` (FIPS 203).
    MlKem1024Pub = (0x120d, "mlkem-1024-pub", "key", Draft),
    /// `mldsa-65-pub` (FIPS 204).
    MlDsa65Pub = (0x1211, "mldsa-65-pub", "key", Draft),
    /// `mldsa-87-pub` (FIPS 204).
    MlDsa87Pub = (0x1212, "mldsa-87-pub", "key", Draft),
    /// `slhdsa-sha2-128s-pub` (FIPS 205).
    SlhDsaSha2_128sPub = (0x1220, "slhdsa-sha2-128s-pub", "key", Draft),
    /// `slhdsa-shake-128s-pub` (FIPS 205).
    SlhDsaShake128sPub = (0x1221, "slhdsa-shake-128s-pub", "key", Draft),
    /// `slhdsa-sha2-128f-pub` (FIPS 205).
    SlhDsaSha2_128fPub = (0x1222, "slhdsa-sha2-128f-pub", "key", Draft),
    /// `slhdsa-shake-128f-pub` (FIPS 205).
    SlhDsaShake128fPub = (0x1223, "slhdsa-shake-128f-pub", "key", Draft),
    /// `slhdsa-sha2-192s-pub` (FIPS 205).
    SlhDsaSha2_192sPub = (0x1224, "slhdsa-sha2-192s-pub", "key", Draft),
    /// `slhdsa-shake-192s-pub` (FIPS 205).
    SlhDsaShake192sPub = (0x1225, "slhdsa-shake-192s-pub", "key", Draft),
    /// `slhdsa-sha2-192f-pub` (FIPS 205).
    SlhDsaSha2_192fPub = (0x1226, "slhdsa-sha2-192f-pub", "key", Draft),
    /// `slhdsa-shake-192f-pub` (FIPS 205).
    SlhDsaShake192fPub = (0x1227, "slhdsa-shake-192f-pub", "key", Draft),
    /// `slhdsa-sha2-256s-pub` (FIPS 205).
    SlhDsaSha2_256sPub = (0x1228, "slhdsa-sha2-256s-pub", "key", Draft),
    /// `slhdsa-shake-256s-pub` (FIPS 205).
    SlhDsaShake256sPub = (0x1229, "slhdsa-shake-256s-pub", "key", Draft),
    /// `slhdsa-sha2-256f-pub` (FIPS 205).
    SlhDsaSha2_256fPub = (0x122a, "slhdsa-sha2-256f-pub", "key", Draft),
    /// `slhdsa-shake-256f-pub` (FIPS 205).
    SlhDsaShake256fPub = (0x122b, "slhdsa-shake-256f-pub", "key", Draft),
    /// `json-jcs`: RFC 8785 canonical JSON.
    JsonJcs = (0xb601, "json-jcs", "ipld", Draft),
}

impl Multicodec {
    /// Looks an entry up by code.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for a code this crate does not know
    /// (which may well be registered: this is not the whole table).
    pub fn from_code(code: u64) -> Result<Self> {
        Multicodec::ALL
            .iter()
            .copied()
            .find(|c| c.code() == code)
            .ok_or_else(|| {
                CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::Multicodec,
                    format!("multicodec 0x{code:x}"),
                )
            })
    }

    /// Looks an entry up by its table name.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an unknown name.
    pub fn from_name(name: &str) -> Result<Self> {
        Multicodec::ALL
            .iter()
            .copied()
            .find(|c| c.name() == name)
            .ok_or_else(|| {
                CryptoError::unsupported_of(
                    crate::error::UnsupportedKind::Multicodec,
                    format!("multicodec {name:?}"),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entry matches the published table exactly (name, tag, code,
    /// status), so no code is invented.
    #[test]
    fn every_entry_is_in_the_published_table() {
        let table = include_str!("../../tests/data/multicodec_table.csv");
        let rows: Vec<Vec<&str>> = table
            .lines()
            .skip(1)
            .map(|l| l.splitn(5, ',').map(str::trim).collect())
            .collect();
        for &c in Multicodec::ALL {
            let row = rows
                .iter()
                .find(|r| r[0] == c.name())
                .unwrap_or_else(|| panic!("{} not in the table", c.name()));
            assert_eq!(row[1], c.tag(), "{}", c.name());
            let code = u64::from_str_radix(row[2].trim_start_matches("0x"), 16).unwrap();
            assert_eq!(code, c.code(), "{}", c.name());
            let status = match c.status() {
                MulticodecStatus::Permanent => "permanent",
                MulticodecStatus::Draft => "draft",
            };
            assert_eq!(row[3], status, "{}", c.name());
            assert_eq!(Multicodec::from_code(c.code()).unwrap(), c);
            assert_eq!(Multicodec::from_name(c.name()).unwrap(), c);
        }
        assert!(
            Multicodec::from_code(0x3_0000)
                .unwrap_err()
                .is_unsupported()
        );
    }
}
