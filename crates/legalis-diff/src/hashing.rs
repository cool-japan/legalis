//! The one place of this crate that hashes and encodes.
//!
//! Everything here is computed by legalis-crypto. [`sha256_hex`] and
//! [`sha256_parts`] produce the bytes that 0.1.6 stored in ledgers, NFTs,
//! audit logs and sync operations, so their output is frozen (the tests pin
//! it). A NEW persisted format takes a canonical digest under a context of its
//! own (see [`crate::crypto_contexts`]), or, where hashing must not fail,
//! [`sha256_parts`] with that context as the first part.

use legalis_crypto::encoding::hex_encode;
use legalis_crypto::hash::sha256;

/// Lowercase hex SHA-256 of a byte string.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    hex_encode(sha256(data).as_ref())
}

/// Lowercase hex SHA-256 over several byte strings, each preceded by its
/// length as eight little-endian bytes, so that `["ab", "c"]` and
/// `["a", "bc"]` differ.
pub(crate) fn sha256_parts(parts: &[&[u8]]) -> String {
    sha256_hex(&framed(parts))
}

/// The digest of [`sha256_parts`] as four big-endian words.
pub(crate) fn sha256_words(parts: &[&[u8]]) -> [u64; 4] {
    let digest = sha256(&framed(parts));
    let mut words = [0; 4];
    for (word, bytes) in words.iter_mut().zip(digest.as_ref().chunks(8)) {
        *word = bytes
            .iter()
            .fold(0, |value, byte| (value << 8) | u64::from(*byte));
    }
    words
}

fn framed(parts: &[&[u8]]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(parts.iter().map(|part| part.len() + 8).sum());
    for part in parts {
        framed.extend_from_slice(&(part.len() as u64).to_le_bytes());
        framed.extend_from_slice(part);
    }
    framed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_frozen() {
        // Computed with an independent implementation (Python hashlib).
        assert_eq!(
            sha256_hex(b"legalis"),
            "fed2a5254c6c1e1b329e5b93413acc932796c02346398e1057bf67d890fee0d2"
        );
        assert_eq!(
            sha256_parts(&[b"ab", b"c"]),
            "43ee655579de01ca739b3f95c1c2d3f46d353b2c0df818064ea594506cdb2617"
        );
        assert_ne!(sha256_parts(&[b"ab", b"c"]), sha256_parts(&[b"a", b"bc"]));
        assert_eq!(
            sha256_words(&[b"ab", b"c"]),
            [
                0x43ee_6555_79de_01ca,
                0x739b_3f95_c1c2_d3f4,
                0x6d35_3b2c_0df8_1806,
                0x4ea5_9450_6cdb_2617
            ]
        );
    }
}
