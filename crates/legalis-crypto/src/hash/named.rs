//! Digests for records and contracts that name the function: the other
//! lengths of SHA-3 (FIPS 202), BLAKE3 with a caller-chosen output length,
//! Whirlpool (ISO/IEC 10118-3) and Groestl (a finalist of the SHA-3
//! competition). None of them is a
//! [`HashAlgorithm`](super::HashAlgorithm): no format of this crate is keyed
//! by them.

use super::Digest;
use crate::error::{CryptoError, Result};

/// The longest output [`blake3_xof`] produces (64 KiB).
pub const MAX_BLAKE3_OUTPUT: usize = 64 * 1024;

/// SHA3-224 of `data` (FIPS 202).
///
/// ```
/// assert_eq!(legalis_crypto::hash::sha3_224(b"").to_hex(),
///     "6b4e03423667dbb73b6e15454f0eb1abd4597f9a1b078e3f5b5a6bc7");
/// ```
#[must_use]
pub fn sha3_224(data: &[u8]) -> Digest<28> {
    use sha3::Digest as _;
    Digest::from_bytes(sha3::Sha3_224::digest(data).into())
}

/// SHA3-384 of `data` (FIPS 202).
#[must_use]
pub fn sha3_384(data: &[u8]) -> Digest<48> {
    use sha3::Digest as _;
    Digest::from_bytes(sha3::Sha3_384::digest(data).into())
}

/// SHA3-512 of `data` (FIPS 202).
#[must_use]
pub fn sha3_512(data: &[u8]) -> Digest<64> {
    use sha3::Digest as _;
    Digest::from_bytes(sha3::Sha3_512::digest(data).into())
}

/// BLAKE3 of `data` with `out_len` output bytes. The first 32 are the digest
/// [`super::blake3()`]; a longer output extends a shorter one.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for an empty output;
/// [`CryptoError::LimitExceeded`] above [`MAX_BLAKE3_OUTPUT`].
///
/// ```
/// use legalis_crypto::hash;
/// let out = hash::blake3_xof(b"abc", 64)?;
/// assert_eq!(out[..32], hash::blake3(b"abc").as_bytes()[..]);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn blake3_xof(data: &[u8], out_len: usize) -> Result<Vec<u8>> {
    if out_len == 0 {
        return Err(CryptoError::malformed("BLAKE3 output", "empty"));
    }
    if out_len > MAX_BLAKE3_OUTPUT {
        return Err(CryptoError::limit(format!(
            "BLAKE3 output longer than {MAX_BLAKE3_OUTPUT} bytes"
        )));
    }
    let mut out = vec![0u8; out_len];
    blake3::Hasher::new()
        .update(data)
        .finalize_xof()
        .fill(&mut out);
    Ok(out)
}

/// Whirlpool of `data` (ISO/IEC 10118-3, the final version of 2003). For
/// records that name it; new formats take a [`super::HashAlgorithm`].
#[must_use]
pub fn whirlpool(data: &[u8]) -> Digest<64> {
    use whirlpool::Digest as _;
    Digest::from_bytes(whirlpool::Whirlpool::digest(data).into())
}

/// Groestl-224 of `data`, in the version of the final round of the SHA-3
/// competition. Not a standard: for records that name it.
#[must_use]
pub fn groestl224(data: &[u8]) -> Digest<28> {
    use groestl::Digest as _;
    Digest::from_bytes(groestl::Groestl224::digest(data).into())
}

/// Groestl-256 of `data`; see [`groestl224`].
#[must_use]
pub fn groestl256(data: &[u8]) -> Digest<32> {
    use groestl::Digest as _;
    Digest::from_bytes(groestl::Groestl256::digest(data).into())
}

/// Groestl-384 of `data`; see [`groestl224`].
#[must_use]
pub fn groestl384(data: &[u8]) -> Digest<48> {
    use groestl::Digest as _;
    Digest::from_bytes(groestl::Groestl384::digest(data).into())
}

/// Groestl-512 of `data`; see [`groestl224`].
#[must_use]
pub fn groestl512(data: &[u8]) -> Digest<64> {
    use groestl::Digest as _;
    Digest::from_bytes(groestl::Groestl512::digest(data).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::hex_encode;

    /// The examples of NIST for the empty message and for "abc".
    #[test]
    fn sha3_known_answers() {
        assert_eq!(
            sha3_224(b"abc").to_hex(),
            "e642824c3f8cf24ad09234ee7d3c766fc9a3a5168d0c94ad73b46fdf"
        );
        assert_eq!(
            sha3_384(b"").to_hex(),
            "0c63a75b845e4f7d01107d852e4c2485c51a50aaaa94fc61995e71bbee983a2ac3713831264adb47fb6bd1e058d5f004"
        );
        assert_eq!(
            sha3_384(b"abc").to_hex(),
            "ec01498288516fc926459f58e2c6ad8df9b473cb0fc08c2596da7cf0e49be4b298d88cea927ac7f539f1edf228376d25"
        );
        assert_eq!(
            sha3_512(b"").to_hex(),
            "a69f73cca23a9ac5c8b567dc185a756e97c982164fe25859e0d1dcc1475c80a615b2123af1f5f94c11e3e9402c3ac558f500199d95b6d3e301758586281dcd26"
        );
        assert_eq!(
            sha3_512(b"abc").to_hex(),
            "b751850b1a57168a5693cd924b6b096e08f621827444f70d884f5d0240d2712e10e116e9192af3c91a7ec57647e3934057340b4cf408d5a56592f8274eec53f0"
        );
    }

    /// The first case of the official test vectors: no input, 131 bytes.
    #[test]
    fn blake3_xof_known_answer() {
        assert_eq!(
            hex_encode(&blake3_xof(b"", 131).unwrap()),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262e00f03e7b69af26b7faaf09fcd333050338ddfe085b8cc869ca98b206c08243a26f5487789e8f660afe6c99ef9e0c52b92e7393024a80459cf91f476f9ffdbda7001c22e159b402631f277ca96f2defdf1078282314e763699a31c5363165421cce14d"
        );
        assert!(blake3_xof(b"", 0).unwrap_err().is_malformed());
        assert!(blake3_xof(b"", MAX_BLAKE3_OUTPUT + 1).is_err());
    }

    /// Test vectors of ISO/IEC 10118-3 for the final version of Whirlpool.
    #[test]
    fn whirlpool_known_answers() {
        for (message, expected) in [
            (
                &b""[..],
                "19fa61d75522a4669b44e39c1d2e1726c530232130d407f89afee0964997f7a73e83be698b288febcf88e3e03c4f0757ea8964e59b63d93708b138cc42a66eb3",
            ),
            (
                b"abc",
                "4e2448a4c6f486bb16b6562c73b4020bf3043e3a731bce721ae1b303d97e6d4c7181eebdb6c57e277d0e34957114cbd6c797fc9d95d8b582d225292076d4eef5",
            ),
        ] {
            assert_eq!(whirlpool(message).to_hex(), expected);
        }
    }

    /// The empty message in the known-answer files of the submission to NIST.
    #[test]
    fn groestl_known_answers() {
        assert_eq!(
            groestl224(b"").to_hex(),
            "f2e180fb5947be964cd584e22e496242c6a329c577fc4ce8c36d34c3"
        );
        assert_eq!(
            groestl256(b"").to_hex(),
            "1a52d11d550039be16107f9c58db9ebcc417f16f736adb2502567119f0083467"
        );
        assert_eq!(
            groestl384(b"").to_hex(),
            "ac353c1095ace21439251007862d6c62f829ddbe6de4f78e68d310a9205a736d8b11d99bffe448f57a1cfa2934f044a5"
        );
        assert_eq!(
            groestl512(b"").to_hex(),
            "6d3ad29d279110eef3adbd66de2a0345a77baede1557f5d099fce0c03d6dc2ba8e6d4a6633dfbd66053c20faa87d1a11f39a7fbe4a6c2f009801370308fc4ad8"
        );
    }
}
