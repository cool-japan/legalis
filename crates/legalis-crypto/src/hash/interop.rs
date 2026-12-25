//! Digests that external protocols dictate and the crate's own formats do
//! not use: SHA-384 (X.509, JOSE `ES384` / `RS384` / `PS384`, cloud KMS),
//! SHA-512/256 (records that name it), SHAKE256 with a caller-chosen output
//! length (FIPS 202; RFC 9882 ML-DSA message digests), and digests returned
//! as zeroised secrets (SCRAM `StoredKey`).

use sha2::{Sha384, Sha512_256};

use super::{Digest, HashAlgorithm};
use crate::error::{CryptoError, Result};
use crate::secret::SecretBytes;

/// The longest SHAKE256 output [`shake256`] produces (64 KiB).
pub const MAX_SHAKE_OUTPUT: usize = 64 * 1024;

/// SHA-384 of `data` (FIPS 180-4). Not one of [`HashAlgorithm`]: no format
/// of this crate is keyed by it; it exists for protocols that name it.
///
/// ```
/// assert_eq!(legalis_crypto::hash::sha384(b"abc").to_hex(),
///     "cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed8086072ba1e7cc2358baeca134c825a7");
/// ```
#[must_use]
pub fn sha384(data: &[u8]) -> Digest<48> {
    use sha2::Digest as _;
    Digest::from_bytes(Sha384::digest(data).into())
}

/// SHA-512/256 of `data` (FIPS 180-4 section 5.3.6.2): SHA-512 with its own
/// initial value, truncated to 256 bits. It is *not* the first half of
/// [`super::sha512`]. Not one of [`HashAlgorithm`]: no format of this crate
/// is keyed by it; it exists for records that name it.
///
/// ```
/// assert_eq!(legalis_crypto::hash::sha512_256(b"abc").to_hex(),
///     "53048e2681941ef99b2e29b76b4c7dabe4c2d0c634fc6d46e0e2f13107e7af23");
/// ```
#[must_use]
pub fn sha512_256(data: &[u8]) -> Digest<32> {
    use sha2::Digest as _;
    Digest::from_bytes(Sha512_256::digest(data).into())
}

/// SHAKE256 of `data` with `out_len` output bytes (FIPS 202).
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an empty output;
/// [`CryptoError::LimitExceeded`] above [`MAX_SHAKE_OUTPUT`].
///
/// ```
/// let out = legalis_crypto::hash::shake256(b"", 32)?;
/// assert_eq!(legalis_crypto::encoding::hex_encode(&out),
///     "46b9dd2b0ba88d13233b3feb743eeb243fcd52ea62b81b82b50c27646ed5762f");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn shake256(data: &[u8], out_len: usize) -> Result<Vec<u8>> {
    if out_len == 0 {
        return Err(CryptoError::malformed("SHAKE256 output", "empty"));
    }
    if out_len > MAX_SHAKE_OUTPUT {
        return Err(CryptoError::limit(format!(
            "SHAKE256 output longer than {MAX_SHAKE_OUTPUT} bytes"
        )));
    }
    let mut out = vec![0u8; out_len];
    oxicrypto_hash::shake256(data, &mut out);
    Ok(out)
}

/// The digest of `data` under `algorithm` as a zeroised secret, for
/// protocols in which a digest is key material (SCRAM's `StoredKey =
/// H(ClientKey)`). [`HashAlgorithm::output_len`] bytes.
#[must_use]
pub fn digest_secret(algorithm: HashAlgorithm, data: &[u8]) -> SecretBytes {
    match algorithm {
        HashAlgorithm::Sha256 => SecretBytes::from_slice(super::sha256(data).as_bytes()),
        HashAlgorithm::Sha512 => SecretBytes::from_slice(super::sha512(data).as_bytes()),
        HashAlgorithm::Sha3_256 => SecretBytes::from_slice(super::sha3_256(data).as_bytes()),
        HashAlgorithm::Keccak256 => SecretBytes::from_slice(super::keccak256(data).as_bytes()),
        HashAlgorithm::Blake3 => SecretBytes::from_slice(super::blake3(data).as_bytes()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::hex_encode;

    #[test]
    fn sha384_and_shake256_known_answers() {
        // FIPS 180-4 example "abc" and the 448-bit message.
        assert_eq!(
            sha384(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq").to_hex(),
            "3391fdddfc8dc7393707a65b1b4709397cf8b1d162af05abfe8f450de5f36bc6b0455a8520bc4e6f5fe95b1fe3c8452b"
        );
        // FIPS 202 SHAKE256("abc"), first 32 bytes.
        assert_eq!(
            hex_encode(&shake256(b"abc", 32).unwrap()),
            "483366601360a8771c6863080cc4114d8db44530f8f1e1ee4f94ea37e78b5739"
        );
        // A longer output extends a shorter one.
        let long = shake256(b"abc", 200).unwrap();
        assert_eq!(long.get(..32), shake256(b"abc", 32).ok().as_deref());
        assert!(shake256(b"", 0).unwrap_err().is_malformed());
        assert!(shake256(b"", MAX_SHAKE_OUTPUT + 1).is_err());
    }

    /// NIST's published examples for SHA-512/256: the one-block message
    /// "abc" and the two-block 896-bit message; plus the empty message.
    #[test]
    fn sha512_256_known_answers() {
        for (message, expected) in [
            (
                &b"abc"[..],
                "53048e2681941ef99b2e29b76b4c7dabe4c2d0c634fc6d46e0e2f13107e7af23",
            ),
            (
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmn\
                  hijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
                "3928e184fb8690f840da3988121d31be65cb9d3ef83ee6146feac861e19b563a",
            ),
            (
                b"",
                "c672b8d1ef56ed28ab87c3622c5114069bdd3ad7b8f9737498d0c01ecef0967a",
            ),
        ] {
            assert_eq!(sha512_256(message).to_hex(), expected);
        }
        // Its own initial value: not a prefix of SHA-512.
        assert_ne!(
            sha512_256(b"abc").as_bytes()[..],
            super::super::sha512(b"abc").as_bytes()[..32]
        );
    }

    #[test]
    fn secret_digests_equal_the_public_ones() {
        for alg in HashAlgorithm::ALL {
            let secret = digest_secret(alg, b"client key");
            assert_eq!(secret.len(), alg.output_len());
            assert_eq!(
                secret.expose(),
                super::super::digest(alg, b"client key").unwrap().as_bytes()
            );
        }
    }
}
