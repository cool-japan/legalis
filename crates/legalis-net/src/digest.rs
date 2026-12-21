//! SHA-256 and HMAC-SHA256 on `oxicrypto-hash` / `oxicrypto-mac`, for the
//! signing modules of this crate.

use oxicrypto_core::{Hash, Mac};

use crate::error::NetError;

fn crypto_error(what: &str, err: oxicrypto_core::CryptoError) -> NetError {
    NetError::Crypto {
        reason: format!("{what}: {err}"),
    }
}

/// SHA-256 of `data`.
pub(crate) fn sha256(data: &[u8]) -> Result<[u8; 32], NetError> {
    let mut out = [0_u8; 32];
    oxicrypto_hash::Sha256
        .hash(data, &mut out)
        .map_err(|e| crypto_error("SHA-256", e))?;
    Ok(out)
}

/// Lower-case hex SHA-256 of `data`.
pub(crate) fn sha256_hex(data: &[u8]) -> Result<String, NetError> {
    Ok(hex::encode(sha256(data)?))
}

/// HMAC-SHA256 of `message` under `key`.
pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> Result<[u8; 32], NetError> {
    let mut out = [0_u8; 32];
    oxicrypto_mac::HmacSha256
        .mac(key, message, &mut out)
        .map_err(|e| crypto_error("HMAC-SHA256", e))?;
    Ok(out)
}

/// Constant-time check that `tag` is the HMAC-SHA256 of `message` under
/// `key`.
pub(crate) fn hmac_sha256_verify(key: &[u8], message: &[u8], tag: &[u8]) -> bool {
    oxicrypto_mac::HmacSha256.verify(key, message, tag).is_ok()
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
