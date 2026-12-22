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
/// | `ES256` / `ES384` | ECDSA P-256 / SHA-256, P-384 / SHA-384, raw `r‖s` | no | yes |
/// | `RS256` / `RS384` / `RS512` | RSASSA-PKCS1-v1_5 / SHA-2, modulus 2048 to 8192 bits | no | yes |
/// | `PS256` / `PS384` / `PS512` | RSASSA-PSS / SHA-2, MGF1 same hash, salt = digest length | no | yes |
///
/// The `ES*`, `RS*` and `PS*` algorithms are classical only and are
/// verified by [`crate::classical`] (one implementation for the whole
/// crate); see its security model.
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
    /// ECDSA P-384 with SHA-384 (RFC 7518 §3.4). Classical only.
    Es384,
    /// RSASSA-PKCS1-v1_5 with SHA-384. Classical only.
    Rs384,
    /// RSASSA-PKCS1-v1_5 with SHA-512. Classical only.
    Rs512,
    /// RSASSA-PSS with SHA-384, MGF1-SHA-384, 48-byte salt. Classical only.
    Ps384,
    /// RSASSA-PSS with SHA-512, MGF1-SHA-512, 64-byte salt. Classical only.
    Ps512,
}

impl JwsAlgorithm {
    /// Every algorithm, in a stable order. A slice, so that adding an
    /// algorithm to this non-exhaustive enum does not change its type.
    pub const ALL: &'static [JwsAlgorithm] = &[
        JwsAlgorithm::Hs256,
        JwsAlgorithm::EdDsa,
        JwsAlgorithm::Es256,
        JwsAlgorithm::Rs256,
        JwsAlgorithm::Ps256,
        JwsAlgorithm::Es384,
        JwsAlgorithm::Rs384,
        JwsAlgorithm::Rs512,
        JwsAlgorithm::Ps384,
        JwsAlgorithm::Ps512,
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
            JwsAlgorithm::Es384 => "ES384",
            JwsAlgorithm::Rs384 => "RS384",
            JwsAlgorithm::Rs512 => "RS512",
            JwsAlgorithm::Ps384 => "PS384",
            JwsAlgorithm::Ps512 => "PS512",
        }
    }

    /// The [`crate::classical`] scheme behind an `ES*`, `RS*` or `PS*`
    /// algorithm (`None` for HS256 and EdDSA).
    #[must_use]
    pub fn classical(self) -> Option<crate::classical::ClassicalAlgorithm> {
        crate::classical::ClassicalAlgorithm::from_jws_name(self.name()).ok()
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
            .iter()
            .copied()
            .find(|a| a.name() == s)
            .ok_or_else(|| CryptoError::UnsupportedAlgorithm {
                algorithm: format!("JWS alg {s:?}").into(),
            })
    }
}
