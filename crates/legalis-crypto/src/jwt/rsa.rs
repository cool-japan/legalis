//! RSA public keys for JWS verification: validation of `n` / `e` and the
//! PKCS#1 `RSAPublicKey` DER encoding the backend takes.

use crate::error::{CryptoError, Result};

/// Smallest accepted modulus (NIST SP 800-131A).
pub(crate) const MIN_RSA_BITS: usize = 2048;
/// Largest accepted modulus; bounds the cost an attacker-supplied JWKS can
/// impose on verification.
pub(crate) const MAX_RSA_BITS: usize = 8192;

/// A validated RSA public key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RsaPublic {
    pub(crate) pkcs1_der: Vec<u8>,
    pub(crate) bits: usize,
}

fn bit_len(bytes: &[u8]) -> usize {
    match bytes.iter().position(|&b| b != 0) {
        None => 0,
        Some(i) => (bytes.len() - i - 1) * 8 + (8 - bytes[i].leading_zeros() as usize),
    }
}

pub(super) fn der_len(out: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().take_while(|&&b| b == 0).count();
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
}

pub(super) fn der_uint(out: &mut Vec<u8>, magnitude: &[u8]) {
    let pad = magnitude.first().is_some_and(|&b| b & 0x80 != 0);
    out.push(0x02);
    der_len(out, magnitude.len() + usize::from(pad));
    if pad {
        out.push(0);
    }
    out.extend_from_slice(magnitude);
}

impl RsaPublic {
    /// Validates big-endian `n` and `e` (minimal encodings, as JWK requires)
    /// and builds `RSAPublicKey ::= SEQUENCE { n INTEGER, e INTEGER }`.
    pub(crate) fn new(n: &[u8], e: &[u8]) -> Result<Self> {
        if n.first().is_none_or(|&b| b == 0) || e.first().is_none_or(|&b| b == 0) {
            return Err(CryptoError::malformed(
                "RSA public key",
                "n and e must be non-empty without leading zero bytes",
            ));
        }
        let bits = bit_len(n);
        if bits < MIN_RSA_BITS {
            return Err(CryptoError::malformed(
                "RSA public key",
                format!("modulus of {bits} bits is below the {MIN_RSA_BITS}-bit minimum"),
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
        let mut body = Vec::with_capacity(n.len() + e.len() + 16);
        der_uint(&mut body, n);
        der_uint(&mut body, e);
        let mut der = Vec::with_capacity(body.len() + 8);
        der.push(0x30);
        der_len(&mut der, body.len());
        der.extend_from_slice(&body);
        Ok(Self {
            pkcs1_der: der,
            bits,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn der_encoding_and_limits() {
        let mut n = vec![0xc5u8; 256];
        n[255] = 0x01;
        let k = RsaPublic::new(&n, &[1, 0, 1]).unwrap();
        assert_eq!(k.bits, 2048);
        // 30 82 01 0a | 02 82 01 01 00 <256 bytes> | 02 03 01 00 01
        assert_eq!(
            &k.pkcs1_der[..9],
            &[0x30, 0x82, 0x01, 0x0a, 0x02, 0x82, 0x01, 0x01, 0x00]
        );
        assert_eq!(
            &k.pkcs1_der[k.pkcs1_der.len() - 5..],
            &[0x02, 0x03, 0x01, 0x00, 0x01]
        );
        assert_eq!(k.pkcs1_der.len(), 4 + 0x10a);

        let short = vec![0xc5u8; 128];
        assert!(
            RsaPublic::new(&short, &[1, 0, 1])
                .unwrap_err()
                .is_malformed()
        );
        let mut lead = vec![0u8];
        lead.extend_from_slice(&n);
        assert!(RsaPublic::new(&lead, &[1, 0, 1]).is_err());
        assert!(RsaPublic::new(&n, &[2]).is_err());
        assert!(RsaPublic::new(&n, &[1]).is_err());
        assert!(RsaPublic::new(&n, &[1, 0, 0, 0, 1]).is_err());
        let huge = vec![0xffu8; 1100];
        assert!(matches!(
            RsaPublic::new(&huge, &[3]),
            Err(CryptoError::LimitExceeded { .. })
        ));
    }
}
