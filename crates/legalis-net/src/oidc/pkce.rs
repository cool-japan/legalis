//! PKCE (RFC 7636) with the S256 method, and the random values of an
//! authorization request.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use legalis_crypto::hash::sha256;

use crate::error::NetError;
use crate::http::RandomSource;
use crate::redact::REDACTED;

/// A PKCE code verifier: 32 random bytes, base64url-encoded (43
/// characters, the RFC 7636 §4.1 recommendation). Its `Debug` output is
/// redacted.
///
/// ```
/// use legalis_net::oidc::PkceVerifier;
///
/// // RFC 7636 Appendix B.
/// let verifier = PkceVerifier::from_bytes([
///     116, 24, 223, 180, 151, 153, 224, 37, 79, 250, 96, 125, 216, 173, 187, 186,
///     22, 212, 37, 77, 105, 214, 191, 240, 91, 88, 5, 88, 83, 132, 141, 121,
/// ]);
/// assert_eq!(verifier.challenge_s256(), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
/// ```
#[derive(Clone, PartialEq, Eq)]
pub struct PkceVerifier(String);

impl fmt::Debug for PkceVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PkceVerifier({REDACTED})")
    }
}

impl PkceVerifier {
    /// The verifier for 32 given random bytes.
    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(URL_SAFE_NO_PAD.encode(bytes))
    }

    /// A verifier from `random`.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the random source fails.
    pub fn generate(random: &dyn RandomSource) -> Result<Self, NetError> {
        Ok(Self::from_bytes(random_bytes(random)?))
    }

    /// The verifier text, sent with the token request.
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `BASE64URL(SHA256(verifier))`, sent with the authorization request.
    pub fn challenge_s256(&self) -> String {
        URL_SAFE_NO_PAD.encode(sha256(self.0.as_bytes()).as_bytes())
    }
}

/// 32 bytes from `random`, never a fallback value.
pub(crate) fn random_bytes(random: &dyn RandomSource) -> Result<[u8; 32], NetError> {
    let mut out = [0u8; 32];
    for chunk in out.chunks_mut(8) {
        let value = random.next_u64().ok_or_else(|| NetError::Crypto {
            reason: "random source failed".to_string(),
        })?;
        chunk.copy_from_slice(&value.to_be_bytes());
    }
    Ok(out)
}

/// A base64url token of 32 random bytes (state, nonce).
pub(crate) fn random_token(random: &dyn RandomSource) -> Result<String, NetError> {
    Ok(URL_SAFE_NO_PAD.encode(random_bytes(random)?))
}

/// Equality that does not stop at the first differing byte.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
