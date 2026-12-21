//! Domain-separated, length-prefixed transcript hashing.

use super::{Digest, HashAlgorithm, Hasher, PrefixedDigest};
use crate::error::{CryptoError, Result};

/// Version tag absorbed first by every transcript.
pub(crate) const TRANSCRIPT_TAG: &[u8] = b"legalis-crypto/transcript/v1";

/// Maximum length of a domain tag in bytes.
pub const MAX_DOMAIN_LEN: usize = 255;

/// Appends `u64be(len(bytes)) || bytes` to `out`.
///
/// This is the one framing primitive of the crate: the transcript, the AEAD
/// associated-data binding and the hash-chain link encoding all use it.
pub(crate) fn frame(out: &mut Vec<u8>, bytes: &[u8]) {
    out.extend_from_slice(&(bytes.len() as u64).to_be_bytes());
    out.extend_from_slice(bytes);
}

/// Checks a domain tag: 1 to 255 bytes of printable ASCII without spaces.
pub(crate) fn validate_domain(domain: &str) -> Result<()> {
    if domain.is_empty() || domain.len() > MAX_DOMAIN_LEN {
        return Err(CryptoError::malformed(
            "domain tag",
            format!("must be 1..={MAX_DOMAIN_LEN} bytes, found {}", domain.len()),
        ));
    }
    if !domain.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(CryptoError::malformed(
            "domain tag",
            "must be printable ASCII without spaces",
        ));
    }
    Ok(())
}

/// A domain-separated hash over labelled fields.
///
/// The hashed byte string is, with `F(x) = u64be(len(x)) || x`:
///
/// ```text
/// F("legalis-crypto/transcript/v1") || F(domain)
///   || F(label_1) || F(value_1) || F(label_2) || F(value_2) || ...
/// ```
///
/// Because every element is length-prefixed, two different sequences of
/// `(label, value)` pairs, or the same pairs under two different domains,
/// never produce the same byte string: no collision by concatenation
/// ambiguity is possible. Domain tags are 1 to 255 bytes of printable ASCII
/// and follow the convention `legalis/<crate-or-area>/<purpose>/v<N>`, for
/// example `legalis/core/statute/v1` or `legalis/audit/record/v1`.
///
/// # Example
///
/// ```
/// use legalis_crypto::hash::Transcript;
///
/// let mut t = Transcript::new("legalis/example/commitment/v1")?;
/// t.append("statute-id", b"JP-CIVIL-709").append_u64("version", 3);
/// let a = t.finalize_sha256()?;
///
/// // Moving a byte from one field to the next changes the digest.
/// let mut t2 = Transcript::new("legalis/example/commitment/v1")?;
/// t2.append("statute-id", b"JP-CIVIL-70").append("version", b"9\0\0\0\0\0\0\0\x03");
/// assert_ne!(a, t2.finalize_sha256()?);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, Debug)]
pub struct Transcript {
    hasher: Hasher,
}

impl Transcript {
    /// A SHA-256 transcript under `domain`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when `domain` is empty, longer than
    /// [`MAX_DOMAIN_LEN`] or not printable ASCII.
    pub fn new(domain: &str) -> Result<Self> {
        Self::with_algorithm(HashAlgorithm::Sha256, domain)
    }

    /// A transcript under `domain` using `algorithm`.
    ///
    /// # Errors
    ///
    /// As for [`Transcript::new`].
    pub fn with_algorithm(algorithm: HashAlgorithm, domain: &str) -> Result<Self> {
        validate_domain(domain)?;
        let mut hasher = Hasher::new(algorithm);
        let mut head = Vec::with_capacity(16 + TRANSCRIPT_TAG.len() + domain.len());
        frame(&mut head, TRANSCRIPT_TAG);
        frame(&mut head, domain.as_bytes());
        hasher.update(&head);
        Ok(Self { hasher })
    }

    /// The algorithm in use.
    #[must_use]
    pub fn algorithm(&self) -> HashAlgorithm {
        self.hasher.algorithm()
    }

    /// Absorbs one labelled field.
    pub fn append(&mut self, label: &str, value: &[u8]) -> &mut Self {
        self.hasher.update(&(label.len() as u64).to_be_bytes());
        self.hasher.update(label.as_bytes());
        self.hasher.update(&(value.len() as u64).to_be_bytes());
        self.hasher.update(value);
        self
    }

    /// Absorbs a `u64` field as 8 big-endian bytes.
    pub fn append_u64(&mut self, label: &str, value: u64) -> &mut Self {
        self.append(label, &value.to_be_bytes())
    }

    /// Finishes, returning the algorithm-tagged digest.
    ///
    /// # Errors
    ///
    /// See [`Hasher::finalize`].
    pub fn finalize(self) -> Result<PrefixedDigest> {
        self.hasher.finalize()
    }

    /// Finishes a SHA-256 (or other 32-byte) transcript as a [`Digest`].
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when the algorithm's output is not 32
    /// bytes (SHA-512).
    pub fn finalize_sha256(self) -> Result<Digest<32>> {
        self.finalize()?.to_digest::<32>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::sha256;

    #[test]
    fn matches_the_documented_encoding() {
        let mut t = Transcript::new("legalis/test/v1").unwrap();
        t.append("a", b"xy").append_u64("n", 258);
        let got = t.finalize_sha256().unwrap();

        let mut manual = Vec::new();
        frame(&mut manual, b"legalis-crypto/transcript/v1");
        frame(&mut manual, b"legalis/test/v1");
        frame(&mut manual, b"a");
        frame(&mut manual, b"xy");
        frame(&mut manual, b"n");
        frame(&mut manual, &[0, 0, 0, 0, 0, 0, 1, 2]);
        assert_eq!(got, sha256(&manual));
    }

    #[test]
    fn domain_and_field_boundaries_separate() {
        let digest = |domain: &str, fields: &[(&str, &[u8])]| {
            let mut t = Transcript::new(domain).unwrap();
            for (l, v) in fields {
                t.append(l, v);
            }
            t.finalize_sha256().unwrap()
        };
        let base = digest("legalis/a/v1", &[("x", b"12")]);
        assert_ne!(base, digest("legalis/b/v1", &[("x", b"12")]));
        assert_ne!(base, digest("legalis/a/v1", &[("x", b"1"), ("", b"2")]));
        assert_ne!(base, digest("legalis/a/v1", &[("x1", b"2")]));
        assert_ne!(base, digest("legalis/a/v1", &[]));
    }

    #[test]
    fn domain_validation() {
        assert!(Transcript::new("").is_err());
        assert!(Transcript::new("has space").is_err());
        assert!(Transcript::new("tab\t").is_err());
        assert!(Transcript::new(&"x".repeat(256)).is_err());
        assert!(Transcript::new(&"x".repeat(255)).is_ok());
        assert!(Transcript::new("ドメイン").is_err());
    }

    #[test]
    fn other_algorithms() {
        let t = Transcript::with_algorithm(HashAlgorithm::Sha512, "legalis/x/v1").unwrap();
        assert!(t.clone().finalize_sha256().is_err());
        assert_eq!(t.finalize().unwrap().as_bytes().len(), 64);
    }
}
