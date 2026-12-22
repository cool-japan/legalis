//! Base58 with the Bitcoin alphabet ("base58btc") and Base58Check.

use crate::error::{CryptoError, Result};
use crate::hash::sha256;

const ALPHABET: &[u8; 58] = b"123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";

/// Largest text [`base58btc_decode`] accepts, and the largest input
/// [`base58btc_encode`] is meant for: base58 conversion is quadratic, so the
/// decoder refuses longer text with [`CryptoError::LimitExceeded`] (keys,
/// addresses, CIDs and DIDs are all far shorter).
pub const MAX_BASE58_INPUT_LEN: usize = 4096;

/// Encodes `bytes` in base58 with the Bitcoin alphabet. Each leading zero
/// byte becomes a leading `1`.
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{base58btc_decode, base58btc_encode};
///
/// assert_eq!(base58btc_encode(b"Hello World!"), "2NEpo7TZRRrLZSi2U");
/// assert_eq!(base58btc_decode("2NEpo7TZRRrLZSi2U")?, b"Hello World!");
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[must_use]
pub fn base58btc_encode(bytes: &[u8]) -> String {
    let zeros = bytes.iter().take_while(|&&b| b == 0).count();
    // Little-endian base-58 digits of the big-endian number.
    let mut digits: Vec<u8> = Vec::with_capacity(bytes.len() * 138 / 100 + 1);
    for &byte in &bytes[zeros..] {
        let mut carry = u32::from(byte);
        for d in &mut digits {
            carry += u32::from(*d) << 8;
            *d = (carry % 58) as u8;
            carry /= 58;
        }
        while carry > 0 {
            digits.push((carry % 58) as u8);
            carry /= 58;
        }
    }
    let mut out = String::with_capacity(zeros + digits.len());
    out.extend(std::iter::repeat_n('1', zeros));
    out.extend(
        digits
            .iter()
            .rev()
            .map(|&d| char::from(ALPHABET[usize::from(d)])),
    );
    out
}

/// Decodes base58 (Bitcoin alphabet). Each leading `1` becomes a zero byte.
/// The encoding is canonical by construction: every byte string has one
/// base58 text.
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a character outside the alphabet
/// (including `0`, `O`, `I`, `l`, whitespace and `+`);
/// [`CryptoError::LimitExceeded`] above [`MAX_BASE58_INPUT_LEN`] characters.
pub fn base58btc_decode(text: &str) -> Result<Vec<u8>> {
    if text.len() > MAX_BASE58_INPUT_LEN {
        return Err(CryptoError::limit(format!(
            "base58 text longer than {MAX_BASE58_INPUT_LEN} characters"
        )));
    }
    let raw = text.as_bytes();
    let ones = raw.iter().take_while(|&&c| c == b'1').count();
    // Little-endian base-256 bytes of the number.
    let mut bytes: Vec<u8> = Vec::with_capacity(raw.len());
    for (i, &c) in raw.iter().enumerate().skip(ones) {
        let Some(value) = ALPHABET.iter().position(|&a| a == c) else {
            return Err(CryptoError::malformed(
                "base58",
                format!("invalid character at position {i}"),
            ));
        };
        let mut carry = value as u32;
        for b in &mut bytes {
            carry += u32::from(*b) * 58;
            *b = (carry & 0xff) as u8;
            carry >>= 8;
        }
        while carry > 0 {
            bytes.push((carry & 0xff) as u8);
            carry >>= 8;
        }
    }
    let mut out = vec![0u8; ones];
    out.extend(bytes.iter().rev());
    Ok(out)
}

fn checksum(payload: &[u8]) -> [u8; 4] {
    let twice = sha256(sha256(payload).as_bytes());
    let mut out = [0u8; 4];
    out.copy_from_slice(&twice.as_bytes()[..4]);
    out
}

/// Base58Check: base58 of `payload || SHA-256(SHA-256(payload))[..4]`.
/// `payload` normally starts with a version byte (0x00 for a Bitcoin P2PKH
/// address, 0x80 for a WIF private key).
///
/// # Example
///
/// ```
/// use legalis_crypto::encoding::{base58check_decode, base58check_encode};
/// use legalis_crypto::hash::legacy::legacy_hash160;
///
/// // The P2PKH address of the public key of private key 1.
/// let g = legalis_crypto::encoding::hex_decode(
///     "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798")?;
/// let mut payload = vec![0x00];
/// payload.extend_from_slice(legacy_hash160(&g).as_bytes());
/// assert_eq!(base58check_encode(&payload), "1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH");
/// assert_eq!(base58check_decode("1BgGZ9tcN4rm9KBzDn7KprQz87SZ26SAMH")?, payload);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[must_use]
pub fn base58check_encode(payload: &[u8]) -> String {
    let mut data = Vec::with_capacity(payload.len() + 4);
    data.extend_from_slice(payload);
    data.extend_from_slice(&checksum(payload));
    base58btc_encode(&data)
}

/// Decodes Base58Check and returns the payload (version byte included).
///
/// # Errors
///
/// As for [`base58btc_decode`]; [`CryptoError::Malformed`] when the
/// decoded data is shorter than the 4-byte checksum;
/// [`CryptoError::VerificationFailed`] when the checksum does not match.
pub fn base58check_decode(text: &str) -> Result<Vec<u8>> {
    let data = base58btc_decode(text)?;
    if data.len() < 4 {
        return Err(CryptoError::malformed(
            "Base58Check",
            "shorter than the checksum",
        ));
    }
    let (payload, sum) = data.split_at(data.len() - 4);
    if checksum(payload) != sum {
        return Err(CryptoError::verification("Base58Check checksum"));
    }
    Ok(payload.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// draft-msporny-base58-03 §5 examples, plus leading-zero cases.
    #[test]
    fn draft_msporny_base58_examples() {
        assert_eq!(base58btc_encode(b"Hello World!"), "2NEpo7TZRRrLZSi2U");
        assert_eq!(
            base58btc_encode(b"The quick brown fox jumps over the lazy dog."),
            "USm3fpXnKG5EUBx2ndxBDMPVciP5hGey2Jh4NDv6gmeo1LkMeiKrLJUUBk6Z"
        );
        assert_eq!(
            base58btc_encode(&[0x00, 0x00, 0x28, 0x7f, 0xb4, 0xcd]),
            "11233QC4"
        );
        assert_eq!(
            base58btc_decode("11233QC4").unwrap(),
            [0, 0, 0x28, 0x7f, 0xb4, 0xcd]
        );
        assert_eq!(base58btc_encode(&[]), "");
        assert_eq!(base58btc_encode(&[0]), "1");
        assert_eq!(base58btc_decode("").unwrap(), Vec::<u8>::new());
        assert!(base58btc_decode("0").is_err());
        assert!(base58btc_decode("O").is_err());
        assert!(base58btc_decode("I").is_err());
        assert!(base58btc_decode("l").is_err());
        assert!(base58btc_decode(" 1").is_err());
        let long = "2".repeat(MAX_BASE58_INPUT_LEN + 1);
        assert!(matches!(
            base58btc_decode(&long),
            Err(CryptoError::LimitExceeded { .. })
        ));
    }

    #[test]
    fn base58check_vectors() {
        // Bitcoin genesis coinbase address (P2PKH, version 0x00).
        let payload = base58check_decode("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNa").unwrap();
        assert_eq!(
            crate::encoding::hex_encode(&payload),
            "0062e907b15cbf27d5425399ebf6f0fb50ebb88f18"
        );
        assert!(
            base58check_decode("1A1zP1eP5QGefi2DMPTfTL5SLmv7DivfNb")
                .unwrap_err()
                .is_verification_failure()
        );
        assert!(base58check_decode("1").unwrap_err().is_malformed());
    }

    proptest! {
        #[test]
        fn round_trip(data in proptest::collection::vec(any::<u8>(), 0..80)) {
            let text = base58btc_encode(&data);
            prop_assert_eq!(base58btc_decode(&text).unwrap(), data.clone());
            prop_assert_eq!(base58check_decode(&base58check_encode(&data)).unwrap(), data);
        }

        #[test]
        fn decoding_never_panics(raw in proptest::collection::vec(any::<u8>(), 0..64)) {
            let text = String::from_utf8_lossy(&raw);
            if let Ok(bytes) = base58btc_decode(&text) {
                prop_assert_eq!(base58btc_encode(&bytes), text.to_string());
            }
            let _ = base58check_decode(&text);
        }
    }
}
