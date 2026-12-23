//! Classical signatures and their encodings.

use std::fmt;

use super::algorithm::{ClassicalAlgorithm, ClassicalKeyType};
use super::rsa_policy::MAX_RSA_BITS;
use crate::error::{CryptoError, Result};

/// A classical signature: the scheme it claims and its bytes.
///
/// The bytes are the scheme's native encoding: for ECDSA the fixed-width
/// `r ‖ s` (IEEE P1363, JWS; 64 bytes for P-256, 96 for P-384, 132 for
/// P-521), for RSA the
/// signature integer as long as the modulus. ECDSA signatures also convert
/// to and from ASN.1 DER (`ECDSA-Sig-Value`, X.509 / CMS / TLS).
///
/// Every constructor parses strictly: DER must be the one canonical
/// encoding (re-encoding must reproduce the input byte for byte), `r` and
/// `s` must lie in `[1, n − 1]`, and lengths are exact. There is no
/// low-`s` rule: NIST P-256 / P-384 ECDSA has none, and Wycheproof's valid
/// vectors include high-`s` signatures.
///
/// # Example
///
/// ```
/// use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalSignature};
///
/// let key = ClassicalPrivateKey::generate(ClassicalKeySpec::EcP256)?;
/// let sig = key.sign(ClassicalAlgorithm::EcdsaP256Sha256, b"m")?;
/// let der = sig.to_der()?;
/// let back = ClassicalSignature::from_ecdsa_der(ClassicalAlgorithm::EcdsaP256Sha256, &der)?;
/// assert_eq!(back, sig);
/// key.public_key().verify(ClassicalAlgorithm::EcdsaP256Sha256, b"m", &back)?;
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct ClassicalSignature {
    algorithm: ClassicalAlgorithm,
    bytes: Vec<u8>,
}

pub(crate) fn ec_parse_fixed(curve: ClassicalKeyType, bytes: &[u8]) -> Result<()> {
    let ok = match curve {
        ClassicalKeyType::EcP256 => p256::ecdsa::Signature::from_slice(bytes).is_ok(),
        ClassicalKeyType::EcP384 => p384::ecdsa::Signature::from_slice(bytes).is_ok(),
        ClassicalKeyType::EcP521 => p521::ecdsa::Signature::from_slice(bytes).is_ok(),
        ClassicalKeyType::Rsa => false,
    };
    if ok {
        Ok(())
    } else {
        Err(CryptoError::malformed(
            "ECDSA signature",
            "r and s must be in [1, n-1] and exactly the field width",
        ))
    }
}

pub(crate) fn ec_der_to_fixed(curve: ClassicalKeyType, der: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    match curve {
        ClassicalKeyType::EcP256 => {
            let sig = p256::ecdsa::Signature::from_der(der).ok()?;
            Some((sig.to_vec(), sig.to_der().as_bytes().to_vec()))
        }
        ClassicalKeyType::EcP384 => {
            let sig = p384::ecdsa::Signature::from_der(der).ok()?;
            Some((sig.to_vec(), sig.to_der().as_bytes().to_vec()))
        }
        ClassicalKeyType::EcP521 => {
            let sig = p521::ecdsa::Signature::from_der(der).ok()?;
            Some((sig.to_vec(), sig.to_der().as_bytes().to_vec()))
        }
        ClassicalKeyType::Rsa => None,
    }
}

/// The canonical DER `ECDSA-Sig-Value` of a fixed `r ‖ s` signature.
pub(crate) fn ecdsa_fixed_to_der(curve: ClassicalKeyType, fixed: &[u8]) -> Option<Vec<u8>> {
    match curve {
        ClassicalKeyType::EcP256 => Some(
            p256::ecdsa::Signature::from_slice(fixed)
                .ok()?
                .to_der()
                .as_bytes()
                .to_vec(),
        ),
        ClassicalKeyType::EcP384 => Some(
            p384::ecdsa::Signature::from_slice(fixed)
                .ok()?
                .to_der()
                .as_bytes()
                .to_vec(),
        ),
        ClassicalKeyType::EcP521 => Some(
            p521::ecdsa::Signature::from_slice(fixed)
                .ok()?
                .to_der()
                .as_bytes()
                .to_vec(),
        ),
        ClassicalKeyType::Rsa => None,
    }
}

impl ClassicalSignature {
    /// An ECDSA signature from its fixed-width `r ‖ s` form.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] when `algorithm` is not ECDSA;
    /// [`CryptoError::Malformed`] for a wrong length or `r`, `s` out of
    /// range.
    pub fn from_ecdsa_fixed(algorithm: ClassicalAlgorithm, bytes: &[u8]) -> Result<Self> {
        let curve = algorithm
            .ec_curve()
            .ok_or_else(|| CryptoError::unsupported(format!("{algorithm} is not ECDSA")))?;
        ec_parse_fixed(curve, bytes)?;
        Ok(Self {
            algorithm,
            bytes: bytes.to_vec(),
        })
    }

    /// An ECDSA signature from ASN.1 DER `SEQUENCE { r INTEGER, s INTEGER }`.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] when `algorithm` is not ECDSA;
    /// [`CryptoError::Malformed`] for anything but the canonical DER
    /// encoding of in-range `r`, `s` (BER length forms, padded or negative
    /// integers, trailing bytes).
    pub fn from_ecdsa_der(algorithm: ClassicalAlgorithm, der: &[u8]) -> Result<Self> {
        let curve = algorithm
            .ec_curve()
            .ok_or_else(|| CryptoError::unsupported(format!("{algorithm} is not ECDSA")))?;
        let (fixed, canonical) = ec_der_to_fixed(curve, der)
            .ok_or_else(|| CryptoError::malformed("ECDSA signature", "not valid DER"))?;
        if canonical != der {
            return Err(CryptoError::malformed(
                "ECDSA signature",
                "not the canonical DER encoding",
            ));
        }
        Self::from_ecdsa_fixed(algorithm, &fixed)
    }

    /// An RSA signature (the big-endian signature integer, as long as the
    /// modulus; the length is checked against the key at verification).
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] when `algorithm` is not RSA;
    /// [`CryptoError::Malformed`] for an empty or over-long signature.
    pub fn from_rsa(algorithm: ClassicalAlgorithm, bytes: &[u8]) -> Result<Self> {
        if !algorithm.is_rsa() {
            return Err(CryptoError::unsupported(format!("{algorithm} is not RSA")));
        }
        if bytes.is_empty() || bytes.len() > MAX_RSA_BITS / 8 {
            return Err(CryptoError::malformed(
                "RSA signature",
                "length must be the modulus length",
            ));
        }
        Ok(Self {
            algorithm,
            bytes: bytes.to_vec(),
        })
    }

    /// A signature from its native encoding (ECDSA fixed `r ‖ s`, RSA as
    /// is): the form JWS uses.
    ///
    /// # Errors
    ///
    /// As for [`ClassicalSignature::from_ecdsa_fixed`] /
    /// [`ClassicalSignature::from_rsa`].
    pub fn from_bytes(algorithm: ClassicalAlgorithm, bytes: &[u8]) -> Result<Self> {
        if algorithm.is_rsa() {
            Self::from_rsa(algorithm, bytes)
        } else {
            Self::from_ecdsa_fixed(algorithm, bytes)
        }
    }

    pub(crate) fn new_unchecked(algorithm: ClassicalAlgorithm, bytes: Vec<u8>) -> Self {
        Self { algorithm, bytes }
    }

    /// The scheme.
    #[must_use]
    pub fn algorithm(&self) -> ClassicalAlgorithm {
        self.algorithm
    }

    /// The native encoding (ECDSA `r ‖ s`, RSA signature integer).
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The ASN.1 DER encoding of an ECDSA signature.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Unsupported`] for an RSA signature (it has no DER
    /// form).
    pub fn to_der(&self) -> Result<Vec<u8>> {
        let bad = || CryptoError::Internal {
            context: "ECDSA signature re-encoding",
        };
        match self.algorithm.ec_curve() {
            Some(ClassicalKeyType::EcP256) => Ok(p256::ecdsa::Signature::from_slice(&self.bytes)
                .map_err(|_| bad())?
                .to_der()
                .as_bytes()
                .to_vec()),
            Some(ClassicalKeyType::EcP384) => Ok(p384::ecdsa::Signature::from_slice(&self.bytes)
                .map_err(|_| bad())?
                .to_der()
                .as_bytes()
                .to_vec()),
            Some(curve) => ecdsa_fixed_to_der(curve, &self.bytes).ok_or_else(bad),
            _ => Err(CryptoError::unsupported("DER encoding of an RSA signature")),
        }
    }
}

impl fmt::Debug for ClassicalSignature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "ClassicalSignature({}, {} bytes)",
            self.algorithm,
            self.bytes.len()
        )
    }
}
