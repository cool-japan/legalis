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

    /// The OpenID Connect `at_hash` / `c_hash` / `s_hash` value of `token`
    /// for an ID Token signed with this algorithm (OpenID Connect Core 1.0
    /// incorporating errata set 2, §3.1.3.6, §3.3.2.11; FAPI 1.0 Part 2
    /// §5.1 for `s_hash`): the base64url (unpadded) encoding of the
    /// left-most half of the hash of the token's ASCII octets, where the
    /// hash is the one the `alg` uses.
    ///
    /// | `alg` | Hash | Bytes kept |
    /// |---|---|---|
    /// | `HS256`, `RS256`, `PS256`, `ES256` | SHA-256 | 16 |
    /// | `RS384`, `PS384`, `ES384` | SHA-384 | 24 |
    /// | `RS512`, `PS512` | SHA-512 | 32 |
    /// | `EdDSA` | SHA-512 | 32 |
    ///
    /// **EdDSA.** Core (errata set 2, 2023-12-15) names "the hash
    /// algorithm used in the `alg` Header Parameter" and gives no rule for
    /// `EdDSA`, which (RFC 8037) names no hash. This function uses
    /// SHA-512, the hash inside Ed25519 (RFC 8032 §5.1; Ed25519 is the only
    /// curve this module accepts for `EdDSA`), as the OpenID Connect
    /// working group's issue 1125 on the Core specification resolved for
    /// Ed25519, and as `legalis-net`'s ID Token validation already did.
    ///
    /// ```
    /// use legalis_crypto::jwt::JwsAlgorithm;
    ///
    /// // OpenID Connect Core 1.0, Appendix A.3.
    /// assert_eq!(
    ///     JwsAlgorithm::Rs256.oidc_token_hash(b"jHkWEdUXMU1BwAsC4vtUsZwnNvTIxEl0z9K3vx5KF0Y"),
    ///     "77QmUPtjPfzWtF2AnpK9RQ",
    /// );
    /// ```
    #[must_use]
    pub fn oidc_token_hash(self, token: &[u8]) -> String {
        let encode = |digest: &[u8]| {
            let half = digest.get(..digest.len() / 2).unwrap_or(digest);
            crate::encoding::base64url_encode(half)
        };
        match self {
            JwsAlgorithm::Hs256
            | JwsAlgorithm::Rs256
            | JwsAlgorithm::Ps256
            | JwsAlgorithm::Es256 => encode(crate::hash::sha256(token).as_bytes()),
            JwsAlgorithm::Rs384 | JwsAlgorithm::Ps384 | JwsAlgorithm::Es384 => {
                encode(crate::hash::sha384(token).as_bytes())
            }
            JwsAlgorithm::Rs512 | JwsAlgorithm::Ps512 | JwsAlgorithm::EdDsa => {
                encode(crate::hash::sha512(token).as_bytes())
            }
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Lengths of every rule, and agreement with an independent
    /// computation for one value per hash.
    #[test]
    fn oidc_token_hash_lengths_and_values() {
        for &alg in JwsAlgorithm::ALL {
            let value = alg.oidc_token_hash(b"token");
            let bytes = crate::encoding::base64url_decode(&value).unwrap();
            let expected = match alg {
                JwsAlgorithm::Hs256
                | JwsAlgorithm::Rs256
                | JwsAlgorithm::Ps256
                | JwsAlgorithm::Es256 => crate::hash::sha256(b"token").as_bytes()[..16].to_vec(),
                JwsAlgorithm::Rs384 | JwsAlgorithm::Ps384 | JwsAlgorithm::Es384 => {
                    crate::hash::sha384(b"token").as_bytes()[..24].to_vec()
                }
                _ => crate::hash::sha512(b"token").as_bytes()[..32].to_vec(),
            };
            assert_eq!(bytes, expected, "{alg}");
        }
        // c_hash of Core 1.0 Appendix A.4 / A.6 (RS256).
        assert_eq!(
            JwsAlgorithm::Rs256
                .oidc_token_hash(b"Qcb0Orv1zh30vL1MPRsbm-diHiMwcLyZvn1arpZv-Jxf_11jnpEX3Tgfvk"),
            "LDktKdoQak3Pk0cnXxCltA"
        );
    }
}
