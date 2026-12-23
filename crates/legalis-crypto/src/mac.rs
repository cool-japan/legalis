//! HMAC-SHA256 and HMAC-SHA512 (RFC 2104, FIPS 198-1).
//!
//! Tags are returned as [`Digest`]s; verification recomputes the tag and
//! compares it in constant time, returning `Result<(), CryptoError>` so a
//! failed check cannot be mistaken for success by ignoring a `bool`.
//! Only full-length tags are accepted by the verifiers (no truncation).
//! Keys must be non-empty; use at least 32 random bytes (64 for
//! HMAC-SHA512), for example from [`crate::rand::random_array`].
//!
//! Backed by `oxicrypto-mac`.
//!
//! # Example
//!
//! ```
//! use legalis_crypto::mac::{hmac_sha256, verify_hmac_sha256, Hmac, MacAlgorithm};
//!
//! let key = [7u8; 32];
//! let tag = hmac_sha256(&key, b"payload")?;
//! verify_hmac_sha256(&key, b"payload", tag.as_bytes())?;
//! assert!(verify_hmac_sha256(&key, b"payload!", tag.as_bytes()).is_err());
//!
//! // Streaming gives the same tag.
//! let mut m = Hmac::new(MacAlgorithm::HmacSha256, &key)?;
//! m.update(b"pay");
//! m.update(b"load");
//! m.verify(tag.as_bytes())?;
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

use std::fmt;

use oxicrypto_core::StreamingMac;
use oxicrypto_mac::{HmacSha256Keyed, HmacSha512Keyed};
use serde::{Deserialize, Serialize};

use crate::error::{CryptoError, Result};
use crate::hash::Digest;

/// The MAC algorithms offered by this crate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[non_exhaustive]
pub enum MacAlgorithm {
    /// HMAC with SHA-256 (32-byte tag).
    #[serde(rename = "hmac-sha256")]
    HmacSha256,
    /// HMAC with SHA-512 (64-byte tag).
    #[serde(rename = "hmac-sha512")]
    HmacSha512,
}

impl MacAlgorithm {
    /// Tag length in bytes.
    #[must_use]
    pub const fn tag_len(self) -> usize {
        match self {
            MacAlgorithm::HmacSha256 => 32,
            MacAlgorithm::HmacSha512 => 64,
        }
    }

    /// The stable lowercase name (`hmac-sha256`, `hmac-sha512`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            MacAlgorithm::HmacSha256 => "hmac-sha256",
            MacAlgorithm::HmacSha512 => "hmac-sha512",
        }
    }

    const fn what(self) -> &'static str {
        match self {
            MacAlgorithm::HmacSha256 => "HMAC-SHA256 tag",
            MacAlgorithm::HmacSha512 => "HMAC-SHA512 tag",
        }
    }
}

enum Inner {
    Sha256(HmacSha256Keyed),
    Sha512(HmacSha512Keyed),
}

/// A streaming HMAC computation.
pub struct Hmac {
    algorithm: MacAlgorithm,
    inner: Inner,
}

impl Hmac {
    /// Starts an HMAC under `key`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `key` is empty.
    pub fn new(algorithm: MacAlgorithm, key: &[u8]) -> Result<Self> {
        if key.is_empty() {
            return Err(CryptoError::malformed("HMAC key", "key must not be empty"));
        }
        let backend = |e| CryptoError::from_backend("HMAC key", e);
        let inner = match algorithm {
            MacAlgorithm::HmacSha256 => Inner::Sha256(HmacSha256Keyed::new(key).map_err(backend)?),
            MacAlgorithm::HmacSha512 => Inner::Sha512(HmacSha512Keyed::new(key).map_err(backend)?),
        };
        Ok(Self { algorithm, inner })
    }

    /// The algorithm.
    #[must_use]
    pub fn algorithm(&self) -> MacAlgorithm {
        self.algorithm
    }

    /// Absorbs message bytes.
    pub fn update(&mut self, data: &[u8]) {
        match &mut self.inner {
            Inner::Sha256(m) => m.update(data),
            Inner::Sha512(m) => m.update(data),
        }
    }

    /// Finishes, returning the full tag.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Internal`] only on a backend fault.
    pub fn finalize(self) -> Result<Vec<u8>> {
        let mut out = vec![0u8; self.algorithm.tag_len()];
        let backend = |e| CryptoError::from_backend("HMAC finalize", e);
        match self.inner {
            Inner::Sha256(m) => m.finalize(&mut out).map_err(backend)?,
            Inner::Sha512(m) => m.finalize(&mut out).map_err(backend)?,
        }
        Ok(out)
    }

    /// Finishes and compares with `tag` in constant time.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `tag` is not the full tag length;
    /// [`CryptoError::VerificationFailed`] when it does not match.
    pub fn verify(self, tag: &[u8]) -> Result<()> {
        let algorithm = self.algorithm;
        if tag.len() != algorithm.tag_len() {
            return Err(CryptoError::malformed(
                algorithm.what(),
                format!(
                    "expected {} bytes, found {}",
                    algorithm.tag_len(),
                    tag.len()
                ),
            ));
        }
        let result = match self.inner {
            Inner::Sha256(m) => m.verify(tag),
            Inner::Sha512(m) => m.verify(tag),
        };
        result.map_err(|_| CryptoError::verification(algorithm.what()))
    }
}

impl fmt::Debug for Hmac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hmac")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

/// HMAC-SHA256 of `message` under `key`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `key` is empty.
pub fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<Digest<32>> {
    let mut m = Hmac::new(MacAlgorithm::HmacSha256, key)?;
    m.update(message);
    Digest::from_slice(&m.finalize()?)
}

/// HMAC-SHA512 of `message` under `key`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `key` is empty.
pub fn hmac_sha512(key: &[u8], message: &[u8]) -> Result<Digest<64>> {
    let mut m = Hmac::new(MacAlgorithm::HmacSha512, key)?;
    m.update(message);
    Digest::from_slice(&m.finalize()?)
}

/// HMAC of `message` under `key` as a zeroised secret, for protocols in
/// which the tag is key material (SCRAM `ClientKey` / `ServerKey`, TLS-style
/// key schedules). The ordinary [`hmac_sha256`] / [`hmac_sha512`] return a
/// copyable, printable [`Digest`] and are for tags that are public.
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `key` is empty.
///
/// ```
/// use legalis_crypto::mac::{hmac_secret, hmac_sha256, MacAlgorithm};
///
/// let secret = hmac_secret(MacAlgorithm::HmacSha256, b"salted password", b"Client Key")?;
/// assert_eq!(secret.expose(), hmac_sha256(b"salted password", b"Client Key")?.as_bytes());
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn hmac_secret(
    algorithm: MacAlgorithm,
    key: &[u8],
    message: &[u8],
) -> Result<crate::secret::SecretBytes> {
    let mut m = Hmac::new(algorithm, key)?;
    m.update(message);
    Ok(crate::secret::SecretBytes::from_vec(m.finalize()?))
}

/// Verifies an HMAC-SHA256 tag in constant time.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an empty key or a tag that is not 32
/// bytes; [`CryptoError::VerificationFailed`] on mismatch.
pub fn verify_hmac_sha256(key: &[u8], message: &[u8], tag: &[u8]) -> Result<()> {
    let mut m = Hmac::new(MacAlgorithm::HmacSha256, key)?;
    m.update(message);
    m.verify(tag)
}

/// Verifies an HMAC-SHA512 tag in constant time.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an empty key or a tag that is not 64
/// bytes; [`CryptoError::VerificationFailed`] on mismatch.
pub fn verify_hmac_sha512(key: &[u8], message: &[u8], tag: &[u8]) -> Result<()> {
    let mut m = Hmac::new(MacAlgorithm::HmacSha512, key)?;
    m.update(message);
    m.verify(tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};

    /// RFC 4231 §4.2–§4.8: (key, data, HMAC-SHA-256, HMAC-SHA-512).
    /// Test case 5 is listed in the RFC truncated to 128 bits; the full tags
    /// here were computed independently (Python `hmac`) and their first 128
    /// bits match the RFC.
    const RFC4231: &[(&str, &str, &str, &str)] = &[
        (
            "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
            "4869205468657265",
            "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7",
            "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854",
        ),
        (
            "4a656665",
            "7768617420646f2079612077616e7420666f72206e6f7468696e673f",
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843",
            "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737",
        ),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd",
            "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe",
            "fa73b0089d56a284efb0f0756c890be9b1b5dbdd8ee81a3655f83e33b2279d39bf3e848279a722c806b485a47e67c807b946a337bee8942674278859e13292fb",
        ),
        (
            "0102030405060708090a0b0c0d0e0f10111213141516171819",
            "cdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcdcd",
            "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b",
            "b0ba465637458c6990e5a8c5f61d4af7e576d97ff94b872de76f8050361ee3dba91ca5c11aa25eb4d679275cc5788063a5f19741120c4f2de2adebeb10a298dd",
        ),
        (
            "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c",
            "546573742057697468205472756e636174696f6e",
            "a3b6167473100ee06e0c796c2955552bfa6f7c0a6a8aef8b93f860aab0cd20c5",
            "415fad6271580a531d4179bc891d87a650188707922a4fbb36663a1eb16da008711c5b50ddd0fc235084eb9d3364a1454fb2ef67cd1d29fe6773068ea266e96b",
        ),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "54657374205573696e67204c6172676572205468616e20426c6f636b2d53697a65204b6579202d2048617368204b6579204669727374",
            "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54",
            "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598",
        ),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "5468697320697320612074657374207573696e672061206c6172676572207468616e20626c6f636b2d73697a65206b657920616e642061206c6172676572207468616e20626c6f636b2d73697a6520646174612e20546865206b6579206e6565647320746f20626520686173686564206265666f7265206265696e6720757365642062792074686520484d414320616c676f726974686d2e",
            "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2",
            "e37b6a775dc87dbaa4dfa9f96e5e3ffddebd71f8867289865df5a32d20cdc944b6022cac3c4982b10d5eeb55c3e4de15134676fb6de0446065c97440fa8c6a58",
        ),
    ];

    #[test]
    fn rfc4231_vectors() {
        for (i, (key, data, t256, t512)) in RFC4231.iter().enumerate() {
            let key = hex_decode(key).unwrap();
            let data = hex_decode(data).unwrap();
            assert_eq!(
                hmac_sha256(&key, &data).unwrap().to_hex(),
                *t256,
                "case {}",
                i + 1
            );
            assert_eq!(
                hmac_sha512(&key, &data).unwrap().to_hex(),
                *t512,
                "case {}",
                i + 1
            );
            verify_hmac_sha256(&key, &data, &hex_decode(t256).unwrap()).unwrap();
            verify_hmac_sha512(&key, &data, &hex_decode(t512).unwrap()).unwrap();
        }
        // RFC 4231 §4.6 lists the truncated 128-bit tags.
        let key = hex_decode(RFC4231[4].0).unwrap();
        let data = hex_decode(RFC4231[4].1).unwrap();
        assert_eq!(
            &hmac_sha256(&key, &data).unwrap().to_hex()[..32],
            "a3b6167473100ee06e0c796c2955552b"
        );
    }

    #[test]
    fn tampering_is_rejected() {
        let key = [1u8; 32];
        let tag = hmac_sha256(&key, b"m").unwrap();
        for i in 0..32 {
            for bit in 0..8 {
                let mut t = *tag.as_bytes();
                t[i] ^= 1 << bit;
                assert!(
                    verify_hmac_sha256(&key, b"m", &t)
                        .unwrap_err()
                        .is_verification_failure()
                );
            }
        }
        assert!(
            verify_hmac_sha256(&key, b"m", &tag.as_bytes()[..16])
                .unwrap_err()
                .is_malformed()
        );
        assert!(verify_hmac_sha256(&[2u8; 32], b"m", tag.as_bytes()).is_err());
        let t512 = hmac_sha512(&key, b"m").unwrap();
        assert!(verify_hmac_sha512(&key, b"n", t512.as_bytes()).is_err());
    }

    #[test]
    fn empty_key_is_rejected() {
        assert!(hmac_sha256(&[], b"m").unwrap_err().is_malformed());
        assert!(Hmac::new(MacAlgorithm::HmacSha512, &[]).is_err());
    }

    #[test]
    fn streaming_equals_one_shot() {
        let mut m = Hmac::new(MacAlgorithm::HmacSha512, b"k").unwrap();
        for chunk in [b"a".as_slice(), b"", b"bc"] {
            m.update(chunk);
        }
        assert_eq!(
            hex_encode(&m.finalize().unwrap()),
            hmac_sha512(b"k", b"abc").unwrap().to_hex()
        );
        assert_eq!(MacAlgorithm::HmacSha512.name(), "hmac-sha512");
    }
}
