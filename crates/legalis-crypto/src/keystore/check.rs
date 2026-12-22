//! The passphrase check record of [`super::SoftwareKeyStore`].
//!
//! A store records its passphrase when it is initialised, before any key is
//! written, so that a second process cannot initialise the same directory
//! under another passphrase. The record holds no secret: it is an AEAD tag
//! over its own header under the key-wrapping key derived from the
//! passphrase, which only the right passphrase reproduces.
//!
//! # Layout (version 1)
//!
//! | Offset | Length | Field |
//! |---|---|---|
//! | 0 | 4 | magic `"LGKC"` |
//! | 4 | 1 | format version `0x01` |
//! | 5 | 2 | length `L` of the Argon2id parameters, big-endian |
//! | 7 | L | Argon2id parameters and salt, PHC text without hash |
//! | 7+L | 24 | XChaCha20-Poly1305 nonce |
//! | 31+L | 16 | tag over an empty plaintext |
//!
//! Associated data = `F("legalis-crypto/keystore/passphrase-check/v1") ||
//! F(header)`, the header being every byte before the tag.

use crate::aead::{AeadAlgorithm, SymmetricKey, TAG_LEN, cipher_open_raw, cipher_seal_raw};
use crate::codec::Reader;
use crate::error::{CryptoError, Result};
use crate::hash::frame;
use crate::kdf::PasswordKeySpec;

/// Magic bytes of the passphrase check record: `"LGKC"`.
pub(crate) const CHECK_MAGIC: [u8; 4] = *b"LGKC";
/// Format version of the record.
const CHECK_VERSION: u8 = 1;
/// Domain tag of the associated data.
const CHECK_TAG: &[u8] = b"legalis-crypto/keystore/passphrase-check/v1";
/// The AEAD of the record (the same as the key files').
const CHECK_AEAD: AeadAlgorithm = AeadAlgorithm::XChaCha20Poly1305;
/// Upper bound of the PHC parameter text.
const MAX_SPEC_LEN: usize = 256;

/// A parsed check record.
pub(crate) struct CheckRecord {
    spec: PasswordKeySpec,
    header: Vec<u8>,
    nonce: Vec<u8>,
    tag: Vec<u8>,
}

fn bound_aad(header: &[u8]) -> Vec<u8> {
    let mut aad = Vec::with_capacity(header.len() + 64);
    frame(&mut aad, CHECK_TAG);
    frame(&mut aad, header);
    aad
}

/// Encodes a record for `spec` under `kek` (derived from the passphrase
/// and `spec`).
pub(crate) fn create(spec: &PasswordKeySpec, kek: &SymmetricKey) -> Result<Vec<u8>> {
    let text = spec.to_string();
    let len = u16::try_from(text.len())
        .ok()
        .filter(|&n| usize::from(n) <= MAX_SPEC_LEN)
        .ok_or_else(|| CryptoError::limit("Argon2id parameter text too long"))?;
    let mut out = Vec::with_capacity(64 + text.len());
    out.extend_from_slice(&CHECK_MAGIC);
    out.push(CHECK_VERSION);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(text.as_bytes());
    let nonce = crate::rand::random_bytes(CHECK_AEAD.nonce_len())?;
    out.extend_from_slice(&nonce);
    let tag = cipher_seal_raw(
        CHECK_AEAD,
        kek.expose_secret(),
        &nonce,
        &bound_aad(&out),
        &[],
    )?;
    out.extend_from_slice(&tag);
    Ok(out)
}

impl CheckRecord {
    /// Parses a record without checking the passphrase.
    pub(crate) fn parse(bytes: &[u8]) -> Result<Self> {
        let mut r = Reader::new("key store passphrase check", bytes);
        r.header(&CHECK_MAGIC, CHECK_VERSION)?;
        let len = usize::from(r.u16()?);
        if len > MAX_SPEC_LEN {
            return Err(CryptoError::malformed(
                "key store passphrase check",
                "Argon2id parameter text too long",
            ));
        }
        let text = std::str::from_utf8(r.take(len)?).map_err(|_| {
            CryptoError::malformed("key store passphrase check", "parameters not UTF-8")
        })?;
        let spec: PasswordKeySpec = text.parse()?;
        let nonce = r.take(CHECK_AEAD.nonce_len())?.to_vec();
        let header = bytes[..r.position()].to_vec();
        let tag = r.take(TAG_LEN)?.to_vec();
        r.finish()?;
        Ok(Self {
            spec,
            header,
            nonce,
            tag,
        })
    }

    /// The Argon2id parameters and salt of the store's key-wrapping key.
    pub(crate) fn spec(&self) -> &PasswordKeySpec {
        &self.spec
    }

    /// Checks the tag with the key derived from the candidate passphrase.
    ///
    /// Errors: [`CryptoError::VerificationFailed`] for a wrong passphrase or
    /// a modified record.
    pub(crate) fn verify(&self, kek: &SymmetricKey) -> Result<()> {
        cipher_open_raw(
            CHECK_AEAD,
            kek.expose_secret(),
            &self.nonce,
            &bound_aad(&self.header),
            &self.tag,
        )
        .map(|_| ())
        .map_err(|e| {
            if e.is_verification_failure() {
                CryptoError::verification(
                    "key store passphrase (wrong passphrase or modified check record)",
                )
            } else {
                e
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    proptest! {
        #[test]
        fn parsing_arbitrary_bytes_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..400)) {
            let _ = CheckRecord::parse(&bytes);
            let mut framed = CHECK_MAGIC.to_vec();
            framed.push(CHECK_VERSION);
            framed.extend_from_slice(&bytes);
            let _ = CheckRecord::parse(&framed);
        }
    }
}
