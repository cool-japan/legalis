//! SHA-256 and HMAC-SHA256 for the signing modules of this crate, through
//! `legalis_crypto::hash` / `legalis_crypto::mac` (the single home of
//! cryptographic primitives in the workspace).

use crate::error::NetError;

fn crypto_error(what: &str, err: legalis_crypto::CryptoError) -> NetError {
    NetError::Crypto {
        reason: format!("{what}: {err}"),
    }
}

/// SHA-256 of `data`.
///
/// Infallible today; the `Result` is kept so that the signing modules do
/// not change when a hash back end can fail.
pub(crate) fn sha256(data: &[u8]) -> Result<[u8; 32], NetError> {
    Ok(legalis_crypto::hash::sha256(data).into_bytes())
}

/// Lower-case hex SHA-256 of `data`.
pub(crate) fn sha256_hex(data: &[u8]) -> Result<String, NetError> {
    Ok(hex::encode(sha256(data)?))
}

/// HMAC-SHA256 of `message` under `key`.
///
/// # Errors
///
/// [`NetError::Crypto`] for an empty key (every caller refuses one when it
/// is configured).
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<[u8; 32], NetError> {
    legalis_crypto::mac::hmac_sha256(key, message)
        .map(legalis_crypto::hash::Digest::into_bytes)
        .map_err(|e| crypto_error("HMAC-SHA256", e))
}

/// Constant-time check that `tag` is the HMAC-SHA256 of `message` under
/// `key`.
pub(crate) fn hmac_sha256_verify(key: &[u8], message: &[u8], tag: &[u8]) -> bool {
    legalis_crypto::mac::verify_hmac_sha256(key, message, tag).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_answer() -> Result<(), NetError> {
        assert_eq!(
            sha256_hex(b"")?,
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        Ok(())
    }

    /// RFC 4231 test case 2.
    #[test]
    fn hmac_rfc4231_case_2() -> Result<(), NetError> {
        let tag = hmac_sha256(b"Jefe", b"what do ya want for nothing?")?;
        assert_eq!(
            hex::encode(tag),
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(hmac_sha256_verify(
            b"Jefe",
            b"what do ya want for nothing?",
            &tag
        ));
        assert!(!hmac_sha256_verify(
            b"Jefe",
            b"what do ya want for nothing!",
            &tag
        ));
        Ok(())
    }
}
