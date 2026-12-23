//! Classical signature algorithm and key-type identifiers.

use std::fmt;
use std::str::FromStr;

use crate::error::{CryptoError, Result};

/// A classical (pre-quantum) signature scheme. **None of these resists a
/// quantum adversary**; they exist for interoperability with systems that
/// require them (JOSE, X.509, PKCS#11, cloud KMS, legacy archives) and are
/// never a default anywhere in this crate.
///
/// | Scheme | Key | Digest | Signature encoding |
/// |---|---|---|---|
/// | `ecdsa-p256-sha256` | P-256 | SHA-256 | `r ‖ s` (64 bytes) or DER |
/// | `ecdsa-p384-sha384` | P-384 | SHA-384 | `r ‖ s` (96 bytes) or DER |
/// | `ecdsa-p521-sha512` | P-521 | SHA-512 | `r ‖ s` (132 bytes) or DER |
/// | `rsa-pkcs1v15-sha256` / `-sha384` / `-sha512` | RSA | SHA-2 | RSASSA-PKCS1-v1_5, modulus length |
/// | `rsa-pss-sha256` / `-sha384` / `-sha512` | RSA | SHA-2 | RSASSA-PSS, MGF1 with the same hash, salt length = digest length, trailer `0xbc` |
///
/// ECDSA signing is deterministic (RFC 6979); PSS salts come from the
/// injected generator. A PSS signature with any other salt length is
/// refused (no salt auto-detection).
///
/// # Example
///
/// ```
/// use legalis_crypto::classical::ClassicalAlgorithm;
///
/// let alg: ClassicalAlgorithm = "rsa-pss-sha384".parse()?;
/// assert_eq!(alg.jws_name(), "PS384");
/// assert_eq!(alg.digest_len(), 48);
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum ClassicalAlgorithm {
    /// ECDSA over P-256 with SHA-256 (JWS `ES256`). Classical only.
    EcdsaP256Sha256,
    /// ECDSA over P-384 with SHA-384 (JWS `ES384`). Classical only.
    EcdsaP384Sha384,
    /// ECDSA over P-521 with SHA-512 (JWS `ES512`; [`crate::jwt`] does not
    /// accept it). Classical only.
    EcdsaP521Sha512,
    /// RSASSA-PKCS1-v1_5 with SHA-256 (JWS `RS256`). Classical only.
    RsaPkcs1v15Sha256,
    /// RSASSA-PKCS1-v1_5 with SHA-384 (JWS `RS384`). Classical only.
    RsaPkcs1v15Sha384,
    /// RSASSA-PKCS1-v1_5 with SHA-512 (JWS `RS512`). Classical only.
    RsaPkcs1v15Sha512,
    /// RSASSA-PSS with SHA-256, MGF1-SHA-256, 32-byte salt (JWS `PS256`).
    /// Classical only.
    RsaPssSha256,
    /// RSASSA-PSS with SHA-384, MGF1-SHA-384, 48-byte salt (JWS `PS384`).
    /// Classical only.
    RsaPssSha384,
    /// RSASSA-PSS with SHA-512, MGF1-SHA-512, 64-byte salt (JWS `PS512`).
    /// Classical only.
    RsaPssSha512,
}

/// The digest a classical scheme hashes with. `Sha1` exists only for the
/// legacy verification paths of [`crate::external`] (never for signing).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum ClassicalDigest {
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl ClassicalDigest {
    pub(crate) fn len(self) -> usize {
        match self {
            ClassicalDigest::Sha1 => 20,
            ClassicalDigest::Sha256 => 32,
            ClassicalDigest::Sha384 => 48,
            ClassicalDigest::Sha512 => 64,
        }
    }

    pub(crate) fn digest(self, message: &[u8]) -> Vec<u8> {
        use rsa::sha2::Digest as _;
        match self {
            ClassicalDigest::Sha1 => sha1::Sha1::digest(message).to_vec(),
            ClassicalDigest::Sha256 => rsa::sha2::Sha256::digest(message).to_vec(),
            ClassicalDigest::Sha384 => rsa::sha2::Sha384::digest(message).to_vec(),
            ClassicalDigest::Sha512 => rsa::sha2::Sha512::digest(message).to_vec(),
        }
    }
}

impl ClassicalAlgorithm {
    /// Every scheme, in a stable order.
    pub const ALL: &'static [ClassicalAlgorithm] = &[
        ClassicalAlgorithm::EcdsaP256Sha256,
        ClassicalAlgorithm::EcdsaP384Sha384,
        ClassicalAlgorithm::EcdsaP521Sha512,
        ClassicalAlgorithm::RsaPkcs1v15Sha256,
        ClassicalAlgorithm::RsaPkcs1v15Sha384,
        ClassicalAlgorithm::RsaPkcs1v15Sha512,
        ClassicalAlgorithm::RsaPssSha256,
        ClassicalAlgorithm::RsaPssSha384,
        ClassicalAlgorithm::RsaPssSha512,
    ];

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ClassicalAlgorithm::EcdsaP256Sha256 => "ecdsa-p256-sha256",
            ClassicalAlgorithm::EcdsaP384Sha384 => "ecdsa-p384-sha384",
            ClassicalAlgorithm::EcdsaP521Sha512 => "ecdsa-p521-sha512",
            ClassicalAlgorithm::RsaPkcs1v15Sha256 => "rsa-pkcs1v15-sha256",
            ClassicalAlgorithm::RsaPkcs1v15Sha384 => "rsa-pkcs1v15-sha384",
            ClassicalAlgorithm::RsaPkcs1v15Sha512 => "rsa-pkcs1v15-sha512",
            ClassicalAlgorithm::RsaPssSha256 => "rsa-pss-sha256",
            ClassicalAlgorithm::RsaPssSha384 => "rsa-pss-sha384",
            ClassicalAlgorithm::RsaPssSha512 => "rsa-pss-sha512",
        }
    }

    /// The JWS (RFC 7518) `alg` name.
    #[must_use]
    pub const fn jws_name(self) -> &'static str {
        match self {
            ClassicalAlgorithm::EcdsaP256Sha256 => "ES256",
            ClassicalAlgorithm::EcdsaP384Sha384 => "ES384",
            ClassicalAlgorithm::EcdsaP521Sha512 => "ES512",
            ClassicalAlgorithm::RsaPkcs1v15Sha256 => "RS256",
            ClassicalAlgorithm::RsaPkcs1v15Sha384 => "RS384",
            ClassicalAlgorithm::RsaPkcs1v15Sha512 => "RS512",
            ClassicalAlgorithm::RsaPssSha256 => "PS256",
            ClassicalAlgorithm::RsaPssSha384 => "PS384",
            ClassicalAlgorithm::RsaPssSha512 => "PS512",
        }
    }

    /// Always `false`: the classical schemes are broken by a large quantum
    /// computer (Shor's algorithm).
    #[must_use]
    pub const fn is_post_quantum(self) -> bool {
        false
    }

    /// The length of the digest the scheme signs, in bytes.
    #[must_use]
    pub fn digest_len(self) -> usize {
        self.digest().len()
    }

    /// The digest of `message` that the scheme signs (SHA-256, SHA-384 or
    /// SHA-512), for signing services that take a digest
    /// ([`super::ClassicalPrivateKey::sign_digest`], cloud key services).
    ///
    /// ```
    /// use legalis_crypto::classical::ClassicalAlgorithm;
    ///
    /// let d = ClassicalAlgorithm::EcdsaP384Sha384.digest_message(b"abc");
    /// assert_eq!(d.len(), 48);
    /// assert_eq!(d, legalis_crypto::hash::sha384(b"abc").as_bytes());
    /// ```
    #[must_use]
    pub fn digest_message(self, message: &[u8]) -> Vec<u8> {
        self.digest().digest(message)
    }

    /// The key type the scheme needs (`None` for RSA: any accepted size).
    #[must_use]
    pub const fn ec_curve(self) -> Option<ClassicalKeyType> {
        match self {
            ClassicalAlgorithm::EcdsaP256Sha256 => Some(ClassicalKeyType::EcP256),
            ClassicalAlgorithm::EcdsaP384Sha384 => Some(ClassicalKeyType::EcP384),
            ClassicalAlgorithm::EcdsaP521Sha512 => Some(ClassicalKeyType::EcP521),
            _ => None,
        }
    }

    /// `true` for the RSA schemes.
    #[must_use]
    pub const fn is_rsa(self) -> bool {
        self.ec_curve().is_none()
    }

    pub(crate) const fn digest(self) -> ClassicalDigest {
        match self {
            ClassicalAlgorithm::EcdsaP256Sha256
            | ClassicalAlgorithm::RsaPkcs1v15Sha256
            | ClassicalAlgorithm::RsaPssSha256 => ClassicalDigest::Sha256,
            ClassicalAlgorithm::EcdsaP384Sha384
            | ClassicalAlgorithm::RsaPkcs1v15Sha384
            | ClassicalAlgorithm::RsaPssSha384 => ClassicalDigest::Sha384,
            ClassicalAlgorithm::EcdsaP521Sha512
            | ClassicalAlgorithm::RsaPkcs1v15Sha512
            | ClassicalAlgorithm::RsaPssSha512 => ClassicalDigest::Sha512,
        }
    }

    pub(crate) const fn is_pss(self) -> bool {
        matches!(
            self,
            ClassicalAlgorithm::RsaPssSha256
                | ClassicalAlgorithm::RsaPssSha384
                | ClassicalAlgorithm::RsaPssSha512
        )
    }

    /// Looks a scheme up by its JWS name.
    ///
    /// # Errors
    ///
    /// [`CryptoError::UnsupportedAlgorithm`] for any other name.
    pub fn from_jws_name(name: &str) -> Result<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|a| a.jws_name() == name)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("JWS alg {name:?}").into(),
            })
    }
}

impl fmt::Display for ClassicalAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for ClassicalAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: s.to_owned().into(),
            })
    }
}

/// The type of a classical key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ClassicalKeyType {
    /// NIST P-256 (secp256r1) elliptic-curve key.
    EcP256,
    /// NIST P-384 (secp384r1) elliptic-curve key.
    EcP384,
    /// RSA key (2048 to 8192 bits; from 1024 bits only under
    /// [`crate::external::ExternalKeyPolicy::legacy`]).
    Rsa,
    /// NIST P-521 (secp521r1) elliptic-curve key.
    EcP521,
}

impl ClassicalKeyType {
    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ClassicalKeyType::EcP256 => "ec-p256",
            ClassicalKeyType::EcP384 => "ec-p384",
            ClassicalKeyType::Rsa => "rsa",
            ClassicalKeyType::EcP521 => "ec-p521",
        }
    }

    /// `true` for the elliptic-curve key types.
    #[must_use]
    pub const fn is_ec(self) -> bool {
        !matches!(self, ClassicalKeyType::Rsa)
    }

    /// The width of a field element (and of `r` and `s`) in bytes for an
    /// elliptic-curve key type, `None` for RSA.
    #[must_use]
    pub const fn field_len(self) -> Option<usize> {
        match self {
            ClassicalKeyType::EcP256 => Some(32),
            ClassicalKeyType::EcP384 => Some(48),
            ClassicalKeyType::EcP521 => Some(66),
            ClassicalKeyType::Rsa => None,
        }
    }
}

impl fmt::Display for ClassicalKeyType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// What to generate: a curve or an RSA modulus size. Classical only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ClassicalKeySpec {
    /// A P-256 key.
    EcP256,
    /// A P-384 key.
    EcP384,
    /// A 2048-bit RSA key, public exponent 65537.
    Rsa2048,
    /// A 3072-bit RSA key, public exponent 65537.
    Rsa3072,
    /// A 4096-bit RSA key, public exponent 65537.
    Rsa4096,
    /// A P-521 key.
    EcP521,
}

impl ClassicalKeySpec {
    /// The key type generated.
    #[must_use]
    pub const fn key_type(self) -> ClassicalKeyType {
        match self {
            ClassicalKeySpec::EcP256 => ClassicalKeyType::EcP256,
            ClassicalKeySpec::EcP384 => ClassicalKeyType::EcP384,
            ClassicalKeySpec::EcP521 => ClassicalKeyType::EcP521,
            _ => ClassicalKeyType::Rsa,
        }
    }

    /// The stable lowercase name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ClassicalKeySpec::EcP256 => "ec-p256",
            ClassicalKeySpec::EcP384 => "ec-p384",
            ClassicalKeySpec::Rsa2048 => "rsa-2048",
            ClassicalKeySpec::Rsa3072 => "rsa-3072",
            ClassicalKeySpec::Rsa4096 => "rsa-4096",
            ClassicalKeySpec::EcP521 => "ec-p521",
        }
    }

    pub(crate) const fn rsa_bits(self) -> Option<usize> {
        match self {
            ClassicalKeySpec::Rsa2048 => Some(2048),
            ClassicalKeySpec::Rsa3072 => Some(3072),
            ClassicalKeySpec::Rsa4096 => Some(4096),
            _ => None,
        }
    }
}

impl fmt::Display for ClassicalKeySpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for ClassicalKeySpec {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        [
            ClassicalKeySpec::EcP256,
            ClassicalKeySpec::EcP384,
            ClassicalKeySpec::Rsa2048,
            ClassicalKeySpec::Rsa3072,
            ClassicalKeySpec::Rsa4096,
            ClassicalKeySpec::EcP521,
        ]
        .into_iter()
        .find(|k| k.name() == s)
        .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
            algorithm: format!("classical key spec {s:?}").into(),
        })
    }
}
