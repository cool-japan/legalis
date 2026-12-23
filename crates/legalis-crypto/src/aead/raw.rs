//! **Raw** AES-GCM for formats that dictate their own framing (W3C XML
//! Encryption 1.1 `aes128-gcm` / `aes256-gcm`: `IV ‖ ciphertext ‖ tag`).
//!
//! Nothing here carries this crate's envelope (`LGAE`), key id or
//! associated-data framing, so nothing here is a default: use [`super::seal`]
//! and [`super::open`] for the workspace's own data. Sealing always draws a
//! fresh 96-bit nonce from the crate's CSPRNG; callers choose nonces only
//! when opening (the nonce is in the received data).

use std::fmt;

use oxicrypto_aead::{Aes128Gcm, Aes256Gcm};
use oxicrypto_core::Aead;

use super::TAG_LEN;
use crate::error::{CryptoError, Result};
use crate::rand::{SecureRandom, SystemRandom};
use crate::secret::SecretBytes;

/// The AES-GCM nonce length used by [`raw_seal_nonce_prefixed`] (96 bits, NIST SP 800-38D
/// §8.2 and XML Encryption 1.1 §5.2.4).
pub const RAW_GCM_NONCE_LEN: usize = 12;

/// The largest plaintext or ciphertext these functions take (64 MiB; far
/// below the AES-GCM limit of 2^39 − 256 bits).
pub const MAX_RAW_AEAD_LEN: usize = 64 * 1024 * 1024;

/// The raw AEAD algorithms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RawAeadAlgorithm {
    /// AES-128-GCM (16-byte key).
    Aes128Gcm,
    /// AES-256-GCM (32-byte key).
    Aes256Gcm,
}

impl RawAeadAlgorithm {
    /// Key length in bytes.
    #[must_use]
    pub const fn key_len(self) -> usize {
        match self {
            RawAeadAlgorithm::Aes128Gcm => 16,
            RawAeadAlgorithm::Aes256Gcm => 32,
        }
    }

    /// The stable name (`aes-128-gcm`, `aes-256-gcm`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            RawAeadAlgorithm::Aes128Gcm => "aes-128-gcm",
            RawAeadAlgorithm::Aes256Gcm => "aes-256-gcm",
        }
    }

    fn backend(self) -> &'static dyn Aead {
        match self {
            RawAeadAlgorithm::Aes128Gcm => &Aes128Gcm,
            RawAeadAlgorithm::Aes256Gcm => &Aes256Gcm,
        }
    }

    fn check_key(self, key: &[u8]) -> Result<()> {
        if key.len() == self.key_len() {
            Ok(())
        } else {
            Err(CryptoError::malformed(
                "AES-GCM key",
                format!("{self} keys are {} bytes", self.key_len()),
            ))
        }
    }
}

impl fmt::Display for RawAeadAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Opens `ciphertext ‖ tag` under `key` and the caller's `nonce`, which
/// must be exactly [`RAW_GCM_NONCE_LEN`] (12) bytes: only the 96-bit nonce
/// of NIST SP 800-38D is provided (the GHASH-derived counter for other
/// lengths is not; XML Encryption 1.1 and TLS use 96 bits). The plaintext
/// is a zeroised secret.
///
/// # Errors
///
/// [`CryptoError::VerificationFailed`] for any authentication failure
/// (wrong key, nonce, associated data or altered bytes);
/// [`CryptoError::Malformed`] for a wrong key length, a nonce that is not
/// 12 bytes, or input shorter than the tag;
/// [`CryptoError::LimitExceeded`] above [`MAX_RAW_AEAD_LEN`].
pub fn raw_open(
    algorithm: RawAeadAlgorithm,
    key: &[u8],
    nonce: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<SecretBytes> {
    algorithm.check_key(key)?;
    if nonce.len() != RAW_GCM_NONCE_LEN {
        return Err(CryptoError::malformed(
            "AES-GCM nonce",
            format!(
                "must be {RAW_GCM_NONCE_LEN} bytes (96 bits), not {}",
                nonce.len()
            ),
        ));
    }
    if ciphertext.len() > MAX_RAW_AEAD_LEN {
        return Err(CryptoError::limit("AES-GCM ciphertext too long"));
    }
    let Some(plain_len) = ciphertext.len().checked_sub(TAG_LEN) else {
        return Err(CryptoError::malformed(
            "AES-GCM ciphertext",
            "shorter than the tag",
        ));
    };
    let mut out = SecretBytes::from_vec(vec![0u8; plain_len]);
    let written = algorithm
        .backend()
        .open(key, nonce, aad, ciphertext, out.expose_mut())
        .map_err(|e| match e {
            oxicrypto_core::CryptoError::InvalidTag => {
                CryptoError::verification("AES-GCM authentication tag")
            }
            other => CryptoError::from_backend("AES-GCM open", other),
        })?;
    if written != plain_len {
        return Err(CryptoError::Internal {
            context: "AES-GCM plaintext length",
        });
    }
    Ok(out)
}

/// Opens `nonce ‖ ciphertext ‖ tag` with a 12-byte leading nonce (the XML
/// Encryption 1.1 `CipherValue` of `aes128-gcm` / `aes256-gcm`).
///
/// # Errors
///
/// As for [`raw_open`]; [`CryptoError::Malformed`] for input shorter than
/// nonce and tag.
pub fn raw_open_nonce_prefixed(
    algorithm: RawAeadAlgorithm,
    key: &[u8],
    aad: &[u8],
    data: &[u8],
) -> Result<SecretBytes> {
    if data.len() < RAW_GCM_NONCE_LEN + TAG_LEN {
        return Err(CryptoError::malformed(
            "AES-GCM ciphertext",
            "shorter than nonce and tag",
        ));
    }
    let (nonce, ciphertext) = data
        .split_at_checked(RAW_GCM_NONCE_LEN)
        .ok_or_else(|| CryptoError::malformed("AES-GCM ciphertext", "shorter than the nonce"))?;
    raw_open(algorithm, key, nonce, aad, ciphertext)
}

/// Seals `plaintext` under `key` with a fresh random 12-byte nonce, and
/// returns `nonce ‖ ciphertext ‖ tag`.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a wrong key length;
/// [`CryptoError::LimitExceeded`] above [`MAX_RAW_AEAD_LEN`];
/// [`CryptoError::RandomnessUnavailable`].
pub fn raw_seal_nonce_prefixed(
    algorithm: RawAeadAlgorithm,
    key: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    raw_seal_nonce_prefixed_with(&mut SystemRandom, algorithm, key, aad, plaintext)
}

/// As [`raw_seal_nonce_prefixed`] with the nonce drawn from `rng`.
///
/// # Errors
///
/// As for [`raw_seal_nonce_prefixed`].
pub fn raw_seal_nonce_prefixed_with(
    rng: &mut dyn SecureRandom,
    algorithm: RawAeadAlgorithm,
    key: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>> {
    algorithm.check_key(key)?;
    if plaintext.len() > MAX_RAW_AEAD_LEN {
        return Err(CryptoError::limit("AES-GCM plaintext too long"));
    }
    let mut nonce = [0u8; RAW_GCM_NONCE_LEN];
    rng.fill_bytes(&mut nonce)?;
    let sealed = algorithm
        .backend()
        .seal_to_vec(key, &nonce, aad, plaintext)
        .map_err(|e| CryptoError::from_backend("AES-GCM seal", e))?;
    let mut out = Vec::with_capacity(RAW_GCM_NONCE_LEN + sealed.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&sealed);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::hex_decode;

    /// NIST GCM test vectors (McGrew and Viega, "The Galois/Counter Mode of
    /// Operation", test cases 3 and 15: 96-bit IV, no AAD).
    #[test]
    fn gcm_spec_known_answers() {
        let plain = hex_decode("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b391aafd255").unwrap();
        let iv = hex_decode("cafebabefacedbaddecaf888").unwrap();
        for (alg, key, ct_tag) in [
            (
                RawAeadAlgorithm::Aes128Gcm,
                "feffe9928665731c6d6a8f9467308308",
                "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091473f59854d5c2af327cd64a62cf35abd2ba6fab4",
            ),
            (
                RawAeadAlgorithm::Aes256Gcm,
                "feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308",
                "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662898015adb094dac5d93471bdec1a502270e3cc6c",
            ),
        ] {
            let key = hex_decode(key).unwrap();
            let ct = hex_decode(ct_tag).unwrap();
            let opened = raw_open(alg, &key, &iv, b"", &ct).unwrap();
            assert_eq!(opened.expose(), plain.as_slice());
            let mut prefixed = iv.clone();
            prefixed.extend_from_slice(&ct);
            assert_eq!(
                raw_open_nonce_prefixed(alg, &key, b"", &prefixed)
                    .unwrap()
                    .expose(),
                plain.as_slice()
            );
            // Any flipped bit fails authentication, not decoding.
            let mut bad = ct.clone();
            if let Some(b) = bad.last_mut() {
                *b ^= 1;
            }
            assert!(
                raw_open(alg, &key, &iv, b"", &bad)
                    .unwrap_err()
                    .is_verification_failure()
            );
            assert!(
                raw_open(alg, &key, &iv, b"aad", &ct)
                    .unwrap_err()
                    .is_verification_failure()
            );
        }
    }

    #[test]
    fn seal_round_trips_with_fresh_nonces_and_bounds_inputs() {
        for alg in [RawAeadAlgorithm::Aes128Gcm, RawAeadAlgorithm::Aes256Gcm] {
            let key = vec![7u8; alg.key_len()];
            let a = raw_seal_nonce_prefixed(alg, &key, b"ad", b"assertion").unwrap();
            let b = raw_seal_nonce_prefixed(alg, &key, b"ad", b"assertion").unwrap();
            assert_ne!(a.get(..12), b.get(..12));
            assert_eq!(a.len(), RAW_GCM_NONCE_LEN + 9 + TAG_LEN);
            assert_eq!(
                raw_open_nonce_prefixed(alg, &key, b"ad", &a)
                    .unwrap()
                    .expose(),
                b"assertion"
            );
            assert!(
                raw_seal_nonce_prefixed(alg, &key[1..], b"", b"")
                    .unwrap_err()
                    .is_malformed()
            );
            for short in 0..RAW_GCM_NONCE_LEN + TAG_LEN {
                assert!(
                    raw_open_nonce_prefixed(alg, &key, b"", &a[..short])
                        .unwrap_err()
                        .is_malformed()
                );
            }
            assert!(
                raw_open(alg, &key, b"", b"", &a)
                    .unwrap_err()
                    .is_malformed()
            );
        }
    }

    /// Regression: the documentation promised nonces of 1 to 64 bytes, but
    /// only the 96-bit nonce is implemented (the GHASH-derived counter of
    /// other lengths is not). Every other length is a typed `Malformed`
    /// error that names the 12-byte rule, decided before the backend runs.
    #[test]
    fn regression_nonces_other_than_twelve_bytes_are_malformed() {
        for alg in [RawAeadAlgorithm::Aes128Gcm, RawAeadAlgorithm::Aes256Gcm] {
            let key = vec![7u8; alg.key_len()];
            let sealed = raw_seal_nonce_prefixed(alg, &key, b"", b"x").unwrap();
            let (nonce, ct) = sealed.split_at(RAW_GCM_NONCE_LEN);
            assert_eq!(raw_open(alg, &key, nonce, b"", ct).unwrap().expose(), b"x");
            for len in [0usize, 1, 8, 11, 13, 16, 64, 65] {
                let err = raw_open(alg, &key, &vec![0u8; len], b"", ct).unwrap_err();
                assert!(err.is_malformed(), "{len}: {err}");
                assert!(err.to_string().contains("12 bytes"), "{len}: {err}");
            }
        }
    }
}
