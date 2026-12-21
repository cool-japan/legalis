//! HKDF-SHA256 (RFC 5869).

use std::fmt;

use crate::error::{CryptoError, Result};
use crate::secret::SecretBytes;

/// Maximum HKDF-SHA256 output: 255 blocks of 32 bytes.
pub const HKDF_SHA256_MAX_OUTPUT: usize = 255 * 32;

/// An HKDF pseudorandom key (the output of extract), zeroised on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct Prk(SecretBytes);

impl Prk {
    /// Wraps an existing PRK, for example one derived elsewhere.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Malformed`] when shorter than 32 bytes (RFC 5869
    /// §2.3 requires at least the hash length).
    pub fn from_slice(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < 32 {
            return Err(CryptoError::malformed(
                "HKDF PRK",
                format!("must be at least 32 bytes, found {}", bytes.len()),
            ));
        }
        Ok(Self(SecretBytes::from_slice(bytes)))
    }

    /// Borrows the PRK bytes. Do not log or persist the result.
    #[must_use]
    pub fn expose(&self) -> &[u8] {
        self.0.expose()
    }
}

impl fmt::Debug for Prk {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Prk(redacted)")
    }
}

/// HKDF-Extract with SHA-256. An empty `salt` means the RFC's default salt
/// of 32 zero bytes.
#[must_use]
pub fn hkdf_sha256_extract(salt: &[u8], ikm: &[u8]) -> Prk {
    let mut prk = oxicrypto_kdf::hkdf_sha256_extract(salt, ikm);
    let out = Prk(SecretBytes::from_slice(&prk));
    zeroize::Zeroize::zeroize(&mut prk);
    out
}

/// HKDF-Expand with SHA-256 into `out` (1 to 8160 bytes).
///
/// # Errors
///
/// [`CryptoError::Malformed`] when `out` is empty or longer than
/// [`HKDF_SHA256_MAX_OUTPUT`].
pub fn hkdf_sha256_expand_into(prk: &Prk, info: &[u8], out: &mut [u8]) -> Result<()> {
    check_len(out.len())?;
    oxicrypto_kdf::hkdf_sha256_expand(prk.expose(), info, out)
        .map_err(|e| CryptoError::from_backend("HKDF-SHA256 expand", e))
}

/// HKDF-Expand with SHA-256, returning `len` bytes of secret output.
///
/// # Errors
///
/// As for [`hkdf_sha256_expand_into`].
pub fn hkdf_sha256_expand(prk: &Prk, info: &[u8], len: usize) -> Result<SecretBytes> {
    check_len(len)?;
    let mut out = SecretBytes::zeroed(len);
    hkdf_sha256_expand_into(prk, info, out.expose_mut())?;
    Ok(out)
}

/// Extract-then-expand in one call.
///
/// # Errors
///
/// As for [`hkdf_sha256_expand_into`].
pub fn hkdf_sha256(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<SecretBytes> {
    hkdf_sha256_expand(&hkdf_sha256_extract(salt, ikm), info, len)
}

fn check_len(len: usize) -> Result<()> {
    if len == 0 || len > HKDF_SHA256_MAX_OUTPUT {
        return Err(CryptoError::malformed(
            "HKDF-SHA256 output length",
            format!("must be 1..={HKDF_SHA256_MAX_OUTPUT}, requested {len}"),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::{hex_decode, hex_encode};

    /// RFC 5869 Appendix A.1–A.3 (SHA-256): ikm, salt, info, L, PRK, OKM.
    const RFC5869: &[(&str, &str, &str, usize, &str, &str)] = &[
        (
            "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
            "000102030405060708090a0b0c",
            "f0f1f2f3f4f5f6f7f8f9",
            42,
            "077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5",
            "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865",
        ),
        (
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f404142434445464748494a4b4c4d4e4f",
            "606162636465666768696a6b6c6d6e6f707172737475767778797a7b7c7d7e7f808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9fa0a1a2a3a4a5a6a7a8a9aaabacadaeaf",
            "b0b1b2b3b4b5b6b7b8b9babbbcbdbebfc0c1c2c3c4c5c6c7c8c9cacbcccdcecfd0d1d2d3d4d5d6d7d8d9dadbdcdddedfe0e1e2e3e4e5e6e7e8e9eaebecedeeeff0f1f2f3f4f5f6f7f8f9fafbfcfdfeff",
            82,
            "06a6b88c5853361a06104c9ceb35b45cef760014904671014a193f40c15fc244",
            "b11e398dc80327a1c8e7f78c596a49344f012eda2d4efad8a050cc4c19afa97c59045a99cac7827271cb41c65e590e09da3275600c2f09b8367793a9aca3db71cc30c58179ec3e87c14c01d5c1f3434f1d87",
        ),
        (
            "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b",
            "",
            "",
            42,
            "19ef24a32c717b167f33a91d6f648bdf96596776afdb6377ac434c1c293ccb04",
            "8da4e775a563c18f715f802a063c5a31b8a11f5c5ee1879ec3454e5f3c738d2d9d201395faa4b61a96c8",
        ),
    ];

    #[test]
    fn rfc5869_vectors() {
        for (ikm, salt, info, len, prk, okm) in RFC5869 {
            let (ikm, salt, info) = (
                hex_decode(ikm).unwrap(),
                hex_decode(salt).unwrap(),
                hex_decode(info).unwrap(),
            );
            let p = hkdf_sha256_extract(&salt, &ikm);
            assert_eq!(hex_encode(p.expose()), *prk);
            let o = hkdf_sha256_expand(&p, &info, *len).unwrap();
            assert_eq!(hex_encode(o.expose()), *okm);
            assert_eq!(hkdf_sha256(&salt, &ikm, &info, *len).unwrap(), o);
            let p2 = Prk::from_slice(&hex_decode(prk).unwrap()).unwrap();
            assert_eq!(hkdf_sha256_expand(&p2, &info, *len).unwrap(), o);
        }
    }

    #[test]
    fn length_limits() {
        let p = hkdf_sha256_extract(b"s", b"k");
        assert!(hkdf_sha256_expand(&p, b"", 0).unwrap_err().is_malformed());
        assert!(hkdf_sha256_expand(&p, b"", HKDF_SHA256_MAX_OUTPUT + 1).is_err());
        assert_eq!(
            hkdf_sha256_expand(&p, b"", HKDF_SHA256_MAX_OUTPUT)
                .unwrap()
                .len(),
            8160
        );
        assert!(Prk::from_slice(&[0u8; 31]).is_err());
        assert_eq!(format!("{p:?}"), "Prk(redacted)");
    }
}
