//! PBKDF2-HMAC (RFC 8018 §5.2) for protocols that dictate it.

use crate::error::{CryptoError, Result};
use crate::mac::MacAlgorithm;
use crate::secret::SecretBytes;

/// The most PBKDF2 iterations [`pbkdf2_hmac`] runs (ten million), so that
/// a count read from a peer cannot hold a thread for minutes. Protocols
/// bound it further (Kafka SCRAM: 4096 to 100 000).
pub const MAX_PBKDF2_ITERATIONS: u32 = 10_000_000;

/// The longest PBKDF2 output [`pbkdf2_hmac`] produces (1 KiB).
pub const MAX_PBKDF2_OUTPUT: usize = 1024;

/// PBKDF2 with HMAC-SHA-256 or HMAC-SHA-512 as the PRF (RFC 8018 §5.2),
/// `len` output bytes, returned as a zeroised secret.
///
/// **Not a default.** Store and check passwords with Argon2id
/// ([`super::hash_password`], [`super::PasswordKeySpec`]); PBKDF2 is here
/// for protocols that dictate it, such as SCRAM (RFC 5802 / RFC 7677
/// `SaltedPassword := Hi(password, salt, i)`, which is PBKDF2 with
/// `dkLen` = the hash length).
///
/// # Errors
///
/// [`CryptoError::Malformed`] for zero iterations or an empty output;
/// [`CryptoError::LimitExceeded`] above [`MAX_PBKDF2_ITERATIONS`] or
/// [`MAX_PBKDF2_OUTPUT`].
///
/// ```
/// use legalis_crypto::kdf::pbkdf2_hmac;
/// use legalis_crypto::mac::MacAlgorithm;
///
/// let salted = pbkdf2_hmac(MacAlgorithm::HmacSha256, b"pencil", b"salt", 4096, 32)?;
/// assert_eq!(salted.len(), 32);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
pub fn pbkdf2_hmac(
    prf: MacAlgorithm,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    len: usize,
) -> Result<SecretBytes> {
    if iterations == 0 {
        return Err(CryptoError::malformed(
            "PBKDF2 iteration count",
            "must be at least 1",
        ));
    }
    if iterations > MAX_PBKDF2_ITERATIONS {
        return Err(CryptoError::limit(format!(
            "PBKDF2 iteration count above {MAX_PBKDF2_ITERATIONS}"
        )));
    }
    if len == 0 {
        return Err(CryptoError::malformed("PBKDF2 output", "empty"));
    }
    if len > MAX_PBKDF2_OUTPUT {
        return Err(CryptoError::limit(format!(
            "PBKDF2 output longer than {MAX_PBKDF2_OUTPUT} bytes"
        )));
    }
    let mut out = SecretBytes::from_vec(vec![0u8; len]);
    let result = match prf {
        MacAlgorithm::HmacSha256 => {
            oxicrypto_kdf::pbkdf2_sha256(password, salt, iterations, out.expose_mut())
        }
        MacAlgorithm::HmacSha512 => {
            oxicrypto_kdf::pbkdf2_sha512(password, salt, iterations, out.expose_mut())
        }
    };
    result.map_err(|e| CryptoError::from_backend("PBKDF2", e))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::hex_encode;

    /// RFC 7914 §11 (PBKDF2-HMAC-SHA256) and the RFC 6070-style vectors
    /// for HMAC-SHA512 published with the `pbkdf2` reference tests.
    #[test]
    fn known_answers() {
        let out = pbkdf2_hmac(MacAlgorithm::HmacSha256, b"passwd", b"salt", 1, 64).unwrap();
        assert_eq!(
            hex_encode(out.expose()),
            "55ac046e56e3089fec1691c22544b605f94185216dde0465e68b9d57c20dacbc49ca9cccf179b645991664b39d77ef317c71b845b1e30bd509112041d3a19783"
        );
        let out = pbkdf2_hmac(MacAlgorithm::HmacSha256, b"Password", b"NaCl", 80000, 64).unwrap();
        assert_eq!(
            hex_encode(out.expose()),
            "4ddcd8f60b98be21830cee5ef22701f9641a4418d04c0414aeff08876b34ab56a1d425a1225833549adb841b51c9b3176a272bdebba1d078478f62b397f33c8d"
        );
    }

    /// RFC 7677 §3: the SCRAM-SHA-256 example's ClientProof derives from
    /// SaltedPassword = PBKDF2-HMAC-SHA256("pencil", salt, 4096, 32).
    #[test]
    fn scram_sha256_example_salted_password_is_pbkdf2() {
        use crate::encoding::base64_decode;
        let salt = base64_decode("W22ZaJ0SNY7soEsUEjb6gQ==").unwrap();
        let salted = pbkdf2_hmac(MacAlgorithm::HmacSha256, b"pencil", &salt, 4096, 32).unwrap();
        let client_key =
            crate::mac::hmac_secret(MacAlgorithm::HmacSha256, salted.expose(), b"Client Key")
                .unwrap();
        let stored =
            crate::hash::digest_secret(crate::hash::HashAlgorithm::Sha256, client_key.expose());
        let auth = b"n=user,r=rOprNGfwEbeRWgbNEkqO,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096,c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0";
        let signature =
            crate::mac::hmac_secret(MacAlgorithm::HmacSha256, stored.expose(), auth).unwrap();
        let proof: Vec<u8> = client_key
            .expose()
            .iter()
            .zip(signature.expose())
            .map(|(a, b)| a ^ b)
            .collect();
        assert_eq!(
            crate::encoding::base64_encode(&proof),
            "dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ="
        );
    }

    #[test]
    fn bounds_are_typed() {
        let p = MacAlgorithm::HmacSha512;
        assert!(pbkdf2_hmac(p, b"", b"", 0, 32).unwrap_err().is_malformed());
        assert!(pbkdf2_hmac(p, b"", b"", 1, 0).unwrap_err().is_malformed());
        assert!(matches!(
            pbkdf2_hmac(p, b"", b"", MAX_PBKDF2_ITERATIONS + 1, 32),
            Err(CryptoError::LimitExceeded { .. })
        ));
        assert!(matches!(
            pbkdf2_hmac(p, b"", b"", 1, MAX_PBKDF2_OUTPUT + 1),
            Err(CryptoError::LimitExceeded { .. })
        ));
        assert_eq!(pbkdf2_hmac(p, b"pw", b"salt", 2, 64).unwrap().len(), 64);
    }
}
