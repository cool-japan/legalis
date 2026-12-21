//! JWS algorithm identifiers.

use std::fmt;
use std::str::FromStr;

use crate::error::{CryptoError, Result};

/// The JWS algorithms this module understands (RFC 7518 §3.1, RFC 8037).
///
/// | `alg` | Meaning | Sign | Verify |
/// |---|---|---|---|
/// | `HS256` | HMAC-SHA256, secret ≥ 32 bytes | yes | yes |
/// | `EdDSA` | Ed25519 (RFC 8037) | yes | yes |
/// | `ES256` | ECDSA P-256 / SHA-256, raw `r‖s` | no | yes |
/// | `RS256` | RSASSA-PKCS1-v1_5 / SHA-256, modulus ≥ 2048 bits | no | yes |
/// | `PS256` | RSASSA-PSS / SHA-256, modulus ≥ 2048 bits | no | yes |
///
/// `none` and every other value are rejected when parsing a token header.
///
/// # Example
///
/// ```
/// use legalis_crypto::jwt::JwsAlgorithm;
///
/// assert_eq!("EdDSA".parse::<JwsAlgorithm>()?, JwsAlgorithm::EdDsa);
/// assert!("none".parse::<JwsAlgorithm>().is_err());
/// assert!("hs256".parse::<JwsAlgorithm>().is_err()); // names are case-sensitive
/// # Ok::<(), legalis_crypto::CryptoError>(())
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum JwsAlgorithm {
    /// HMAC with SHA-256.
    Hs256,
    /// Ed25519.
    EdDsa,
    /// ECDSA over P-256 with SHA-256.
    Es256,
    /// RSASSA-PKCS1-v1_5 with SHA-256.
    Rs256,
    /// RSASSA-PSS with SHA-256 and MGF1-SHA-256.
    Ps256,
}

impl JwsAlgorithm {
    /// Every algorithm, in a stable order.
    pub const ALL: [JwsAlgorithm; 5] = [
        JwsAlgorithm::Hs256,
        JwsAlgorithm::EdDsa,
        JwsAlgorithm::Es256,
        JwsAlgorithm::Rs256,
        JwsAlgorithm::Ps256,
    ];

    /// The registered `alg` header value.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            JwsAlgorithm::Hs256 => "HS256",
            JwsAlgorithm::EdDsa => "EdDSA",
            JwsAlgorithm::Es256 => "ES256",
            JwsAlgorithm::Rs256 => "RS256",
            JwsAlgorithm::Ps256 => "PS256",
        }
    }
}

impl fmt::Display for JwsAlgorithm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for JwsAlgorithm {
    type Err = CryptoError;

    fn from_str(s: &str) -> Result<Self> {
        JwsAlgorithm::ALL
            .into_iter()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("JWS alg {s:?}").into(),
            })
    }
}
