//! The RSA public-key acceptance policy, applied to every RSA key this
//! crate parses, imports or generates (moved here from the JWT module, which
//! now uses it through [`super::ClassicalPublicKey`]).

use crate::error::{CryptoError, Result};

/// Smallest accepted modulus (NIST SP 800-131A).
pub const MIN_RSA_BITS: usize = 2048;
/// Largest accepted modulus; bounds the cost an attacker-supplied key (a
/// JWKS, a certificate) can impose.
pub const MAX_RSA_BITS: usize = 8192;
/// Smallest modulus any policy accepts: only
/// [`crate::external::ExternalKeyPolicy::legacy`] goes below
/// [`MIN_RSA_BITS`], for verifying signatures made before 2048-bit keys
/// were required (NIST PKITS, old archives).
pub const LEGACY_MIN_RSA_BITS: usize = 1024;

pub(crate) fn bit_len(bytes: &[u8]) -> usize {
    match bytes.iter().enumerate().find(|&(_, &b)| b != 0) {
        None => 0,
        Some((i, &top)) => (bytes.len() - i - 1) * 8 + (8 - top.leading_zeros() as usize),
    }
}

/// Checks minimal big-endian `n` and `e` against the policy and returns the
/// modulus size in bits:
///
/// * `n` and `e` non-empty without leading zero bytes;
/// * `n` odd, of [`MIN_RSA_BITS`] to [`MAX_RSA_BITS`] bits;
/// * `e` odd, at least 3 and at most 32 bits (65537 is what every generator
///   uses; 3 is still met in old keys; anything wider is refused).
///
/// # Errors
///
/// [`CryptoError::Malformed`] for a key outside the policy (including a
/// modulus under 2048 bits); [`CryptoError::LimitExceeded`] for a modulus
/// over 8192 bits.
#[cfg(test)]
pub(crate) fn check_rsa_public(n: &[u8], e: &[u8]) -> Result<usize> {
    check_rsa_public_with(n, e, MIN_RSA_BITS)
}

/// As `check_rsa_public` with a floor of `min_bits` instead of
/// [`MIN_RSA_BITS`]; a floor below [`LEGACY_MIN_RSA_BITS`] is raised to it.
pub(crate) fn check_rsa_public_with(n: &[u8], e: &[u8], min_bits: usize) -> Result<usize> {
    let min_bits = min_bits.max(LEGACY_MIN_RSA_BITS);
    if n.first().is_none_or(|&b| b == 0) || e.first().is_none_or(|&b| b == 0) {
        return Err(CryptoError::malformed(
            "RSA public key",
            "n and e must be non-empty without leading zero bytes",
        ));
    }
    let bits = bit_len(n);
    if bits < min_bits {
        return Err(CryptoError::malformed(
            "RSA public key",
            format!("modulus of {bits} bits is below the {min_bits}-bit minimum"),
        ));
    }
    if bits > MAX_RSA_BITS {
        return Err(CryptoError::limit(format!(
            "RSA modulus of {bits} bits exceeds {MAX_RSA_BITS}"
        )));
    }
    if n.last().is_some_and(|&b| b & 1 == 0) {
        return Err(CryptoError::malformed("RSA public key", "even modulus"));
    }
    if e.len() > 4 || bit_len(e) < 2 || e.last().is_some_and(|&b| b & 1 == 0) {
        return Err(CryptoError::malformed(
            "RSA public key",
            "exponent must be odd, at least 3 and at most 32 bits",
        ));
    }
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_limits() {
        let mut n = vec![0xc5u8; 256];
        n[255] = 0x01;
        assert_eq!(check_rsa_public(&n, &[1, 0, 1]).unwrap(), 2048);
        let short = vec![0xc5u8; 128];
        assert!(
            check_rsa_public(&short, &[1, 0, 1])
                .unwrap_err()
                .is_malformed()
        );
        let mut lead = vec![0u8];
        lead.extend_from_slice(&n);
        assert!(check_rsa_public(&lead, &[1, 0, 1]).is_err());
        assert!(check_rsa_public(&n, &[2]).is_err());
        assert!(check_rsa_public(&n, &[1]).is_err());
        assert!(check_rsa_public(&n, &[1, 0, 0, 0, 1]).is_err());
        let mut even = n.clone();
        even[255] = 2;
        assert!(check_rsa_public(&even, &[3]).is_err());
        let huge = vec![0xffu8; 1100];
        assert!(
            check_rsa_public(&huge, &[3])
                .unwrap_err()
                .is_limit_exceeded()
        );
    }
}
