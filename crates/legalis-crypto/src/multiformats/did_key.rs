//! `did:key` identifiers (W3C CCG did:key method) for the registered key
//! types.

use std::fmt;
use std::str::FromStr;

use p256::elliptic_curve::sec1::ToSec1Point;

use super::multibase::{MAX_MULTIBASE_LEN, Multibase, multibase_decode};
use super::multicodec::Multicodec;
use super::varint::{encode_varint, read_varint};
use crate::error::{CryptoError, Result};
use crate::sign::primitives::ed25519_check_public;

/// The key types a `did:key` can carry here: the four signature key types
/// of the did:key specification with a multicodec entry. Every other
/// multicodec key (X25519, RSA, BLS, ML-DSA, SLH-DSA, ...) is refused with
/// [`CryptoError::Unsupported`]: the did:key specification does not define
/// a verification method for the post-quantum codes, so this crate does not
/// make one up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DidKeyType {
    /// `ed25519-pub` (0xed), 32 bytes. DIDs start `did:key:z6Mk`.
    Ed25519,
    /// `secp256k1-pub` (0xe7), 33-byte compressed point. `did:key:zQ3s`.
    Secp256k1,
    /// `p256-pub` (0x1200), 33-byte compressed point. `did:key:zDn`.
    P256,
    /// `p384-pub` (0x1201), 49-byte compressed point. `did:key:z82`.
    P384,
}

impl DidKeyType {
    /// The multicodec of the key.
    #[must_use]
    pub const fn multicodec(self) -> Multicodec {
        match self {
            DidKeyType::Ed25519 => Multicodec::Ed25519Pub,
            DidKeyType::Secp256k1 => Multicodec::Secp256k1Pub,
            DidKeyType::P256 => Multicodec::P256Pub,
            DidKeyType::P384 => Multicodec::P384Pub,
        }
    }

    /// The encoded public key length.
    #[must_use]
    pub const fn key_len(self) -> usize {
        match self {
            DidKeyType::Ed25519 => 32,
            DidKeyType::Secp256k1 | DidKeyType::P256 => 33,
            DidKeyType::P384 => 49,
        }
    }

    fn from_code(code: u64) -> Result<Self> {
        [
            DidKeyType::Ed25519,
            DidKeyType::Secp256k1,
            DidKeyType::P256,
            DidKeyType::P384,
        ]
        .into_iter()
        .find(|t| t.multicodec().code() == code)
        .ok_or_else(|| {
            let name = Multicodec::from_code(code).map_or("unknown", Multicodec::name);
            CryptoError::unsupported_of(
                crate::error::UnsupportedKind::DidKeyType,
                format!("did:key with key type 0x{code:x} ({name})"),
            )
        })
    }
}

/// Validates a public key and returns its did:key form: Ed25519 as is,
/// EC keys as compressed SEC1 (an uncompressed point is compressed).
fn normalise(key_type: DidKeyType, key: &[u8]) -> Result<Vec<u8>> {
    match key_type {
        DidKeyType::Ed25519 => {
            let arr: [u8; 32] = key
                .try_into()
                .map_err(|_| CryptoError::malformed("did:key", "Ed25519 key must be 32 bytes"))?;
            ed25519_check_public(&arr)?;
            Ok(arr.to_vec())
        }
        DidKeyType::Secp256k1 => {
            let pk = k256::PublicKey::from_sec1_bytes(key)
                .map_err(|_| CryptoError::malformed("did:key", "not a secp256k1 point"))?;
            Ok(pk.to_sec1_point(true).as_bytes().to_vec())
        }
        DidKeyType::P256 => {
            let pk = p256::PublicKey::from_sec1_bytes(key)
                .map_err(|_| CryptoError::malformed("did:key", "not a P-256 point"))?;
            Ok(pk.to_sec1_point(true).as_bytes().to_vec())
        }
        DidKeyType::P384 => {
            let pk = p384::PublicKey::from_sec1_bytes(key)
                .map_err(|_| CryptoError::malformed("did:key", "not a P-384 point"))?;
            Ok(pk.to_sec1_point(true).as_bytes().to_vec())
        }
    }
}

/// A `did:key` identifier: `did:key:z<base58btc(varint(codec) || key)>`.
///
/// Parsing is strict: the `did:key:` prefix, multibase base58btc (`z`), a
/// minimal varint naming one of [`DidKeyType`], a key of exactly the right
/// length that is a valid point (Ed25519 also not of small order; EC keys
/// compressed, as the specification requires). No fragment, query or path.
/// The DID document a resolver builds from it is the caller's concern.
///
/// # Example
///
/// ```
/// use legalis_crypto::multiformats::{DidKey, DidKeyType};
///
/// let did: DidKey = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK".parse()?;
/// assert_eq!(did.key_type(), DidKeyType::Ed25519);
/// assert_eq!(did.public_key().len(), 32);
/// assert_eq!(did.multikey(), "z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK");
/// assert_eq!(DidKey::new(DidKeyType::Ed25519, did.public_key())?, did);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DidKey {
    key_type: DidKeyType,
    public_key: Vec<u8>,
}

impl DidKey {
    /// The did:key of a public key. EC keys may be given compressed or
    /// uncompressed; they are stored compressed.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for a key of the wrong length or not on
    /// the curve.
    pub fn new(key_type: DidKeyType, public_key: &[u8]) -> Result<Self> {
        Ok(Self {
            key_type,
            public_key: normalise(key_type, public_key)?,
        })
    }

    /// Parses a `did:key:…` string.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] for anything but a strict did:key;
    /// [`CryptoError::Unsupported`] for another key type or multibase.
    pub fn parse(did: &str) -> Result<Self> {
        let multikey = did
            .strip_prefix("did:key:")
            .ok_or_else(|| CryptoError::malformed("did:key", "missing did:key: prefix"))?;
        Self::from_multikey(multikey)
    }

    /// Parses the method-specific part alone (a `publicKeyMultibase` value
    /// of a Multikey verification method).
    ///
    /// # Errors
    ///
    /// As for [`DidKey::parse`].
    pub fn from_multikey(multikey: &str) -> Result<Self> {
        if multikey.len() > MAX_MULTIBASE_LEN {
            return Err(CryptoError::limit("did:key too long"));
        }
        let (base, bytes) = multibase_decode(multikey)?;
        if base != Multibase::Base58Btc {
            return Err(CryptoError::malformed(
                "did:key",
                "the key must be multibase base58btc ('z')",
            ));
        }
        let mut pos = 0;
        let code = read_varint(&bytes, &mut pos)?;
        let key_type = DidKeyType::from_code(code)?;
        let key = &bytes[pos..];
        if key.len() != key_type.key_len() {
            return Err(CryptoError::malformed(
                "did:key",
                format!(
                    "{} key must be {} bytes, found {}",
                    key_type.multicodec().name(),
                    key_type.key_len(),
                    key.len()
                ),
            ));
        }
        let public_key = normalise(key_type, key)?;
        if public_key != key {
            return Err(CryptoError::malformed("did:key", "point is not compressed"));
        }
        Ok(Self {
            key_type,
            public_key,
        })
    }

    /// The key type.
    #[must_use]
    pub fn key_type(&self) -> DidKeyType {
        self.key_type
    }

    /// The public key: 32 Ed25519 bytes or a compressed SEC1 point.
    #[must_use]
    pub fn public_key(&self) -> &[u8] {
        &self.public_key
    }

    /// The `publicKeyMultibase` form (`z…`, without `did:key:`).
    #[must_use]
    pub fn multikey(&self) -> String {
        let mut bytes = Vec::with_capacity(self.public_key.len() + 3);
        // Table constants, far below 2^63.
        let _ = encode_varint(self.key_type.multicodec().code(), &mut bytes);
        bytes.extend_from_slice(&self.public_key);
        Multibase::Base58Btc.encode(&bytes)
    }
}

impl fmt::Display for DidKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "did:key:{}", self.multikey())
    }
}

impl FromStr for DidKey {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The did:key specification's "Test Vectors" appendix.
    #[test]
    fn specification_test_vectors() {
        let cases = [
            (
                "did:key:z6Mkf5rGMoatrSj1f4CyvuHBeXJELe9RPdzo2PKGNCKVtZxP",
                DidKeyType::Ed25519,
            ),
            (
                "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
                DidKeyType::Ed25519,
            ),
            (
                "did:key:zQ3shokFTS3brHcDQrn82RUDfCZESWL1ZdCEJwekUDPQiYBme",
                DidKeyType::Secp256k1,
            ),
            (
                "did:key:zQ3shtxV1FrJfhqE1dvxYRcCknWNjHc3c5X1y3ZSoPDi2aur2",
                DidKeyType::Secp256k1,
            ),
            (
                "did:key:zQ3shZc2QzApp2oymGvQbzP8eKheVshBHbU4ZYjeXqwSKEn6N",
                DidKeyType::Secp256k1,
            ),
            (
                "did:key:zDnaerx9CtbPJ1q36T5Ln5wYt3MQYeGRG5ehnPAmxcf5mDZpv",
                DidKeyType::P256,
            ),
            (
                "did:key:z82LkvCwHNreneWpsgPEbV3gu1C6NFJEBg4srfJ5gdxEsMGRJUz2sG9FE42shbn2xkZJh54",
                DidKeyType::P384,
            ),
        ];
        for (did, key_type) in cases {
            let parsed = DidKey::parse(did).unwrap();
            assert_eq!(parsed.key_type(), key_type, "{did}");
            assert_eq!(parsed.to_string(), did);
            assert_eq!(DidKey::new(key_type, parsed.public_key()).unwrap(), parsed);
        }
        // The X25519 key-agreement key of the same appendix is refused.
        let x = DidKey::from_multikey("z6LSj72tK8brWgZja8NLRwPigth2T9QRiG1uH9oKZuKjdh9p");
        assert!(x.unwrap_err().is_unsupported());
        // The 'bls12_381-g2-pub' example too.
        let bls = "did:key:zUC7EK3ZakmukHhuncwkbySmomv3FmrkmS36E4Ks5rsb6VQSRpoCrx6Hb8e2Nk6UvJFSdyw9NK1scFXJp21gNNYFjVWNgaqyGnkyhtagagCpQb5B7tagJu3HDbjQ8h5ypoHjwBb";
        assert!(DidKey::parse(bls).unwrap_err().is_unsupported());
    }

    #[test]
    fn strictness() {
        let did = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
        assert!(DidKey::parse(&did.replace("did:key:", "did:web:")).is_err());
        assert!(DidKey::parse(&format!("{did}#frag")).is_err());
        let p = DidKey::parse("did:key:zDnaerx9CtbPJ1q36T5Ln5wYt3MQYeGRG5ehnPAmxcf5mDZpv").unwrap();
        // An uncompressed point is accepted by `new` and stored compressed ...
        let uncompressed = p256::PublicKey::from_sec1_bytes(p.public_key())
            .unwrap()
            .to_sec1_point(false);
        assert_eq!(
            DidKey::new(DidKeyType::P256, uncompressed.as_bytes()).unwrap(),
            p
        );
        // ... but refused inside a did:key.
        let mut bytes = vec![0x80, 0x24];
        bytes.extend_from_slice(uncompressed.as_bytes());
        let text = format!("did:key:{}", Multibase::Base58Btc.encode(&bytes));
        assert!(DidKey::parse(&text).is_err());
        // Small-order Ed25519 keys are refused.
        let mut small = vec![0xed, 0x01];
        small.extend_from_slice(&[0u8; 32]);
        small[2] = 1;
        let text = format!("did:key:{}", Multibase::Base58Btc.encode(&small));
        assert!(DidKey::parse(&text).is_err());
        // Non-canonical Ed25519 encodings (y >= p, RFC 8032 section 5.1.3)
        // are refused. ff..ff (y = p + 18, sign bit set) decodes to the same
        // point as its canonical form 12 00..00 80 (y = 18, sign bit set);
        // accepting both gave one key two DIDs that compared unequal.
        let alias = "did:key:z6MkwgaR63138bEEgad7uk993KMX54vBA6KTB4sFhCPnSB2e";
        let canonical = "did:key:z6MkffXPEAJxRbQKTx1Eqeksxmy7UkSj7z5gCdTutnYvthio";
        assert!(DidKey::parse(alias).unwrap_err().is_malformed());
        assert!(DidKey::new(DidKeyType::Ed25519, &[0xff; 32]).is_err());
        let mut canonical_bytes = [0u8; 32];
        canonical_bytes[0] = 0x12;
        canonical_bytes[31] = 0x80;
        let parsed = DidKey::parse(canonical).unwrap();
        assert_eq!(parsed.public_key(), canonical_bytes);
        assert_eq!(
            DidKey::new(DidKeyType::Ed25519, &canonical_bytes)
                .unwrap()
                .to_string(),
            canonical
        );
    }

    proptest! {
        #[test]
        fn never_panics(raw in proptest::collection::vec(any::<u8>(), 0..60)) {
            let text = format!("did:key:{}", Multibase::Base58Btc.encode(&raw));
            if let Ok(d) = DidKey::parse(&text) {
                prop_assert_eq!(d.to_string(), text);
            }
            let _ = DidKey::parse(&String::from_utf8_lossy(&raw));
        }
    }
}
