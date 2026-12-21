//! Errors of the OpenID Connect relying party.

use legalis_crypto::CryptoError;

use crate::error::NetError;

/// Why an OpenID Connect step was refused.
///
/// Carried by [`NetError::Oidc`]. Transport failures, timeouts and HTTP
/// errors of discovery, JWKS and UserInfo stay the generic [`NetError`]
/// variants. No variant carries a token, code, secret or verifier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OidcError {
    /// The discovery document is unusable (missing endpoint, insecure URL,
    /// malformed JSON).
    #[error("invalid discovery document: {reason}")]
    #[non_exhaustive]
    Discovery {
        /// What was wrong.
        reason: String,
    },

    /// The discovery document names another issuer than the configured
    /// one (OpenID Connect Discovery §4.3: they must be identical).
    #[error("issuer mismatch: configured {expected:?}, provider says {actual:?}")]
    #[non_exhaustive]
    IssuerMismatch {
        /// The configured issuer.
        expected: String,
        /// The issuer in the discovery document.
        actual: String,
    },

    /// The JWKS could not be used.
    #[error("unusable JWKS: {source}")]
    #[non_exhaustive]
    Jwks {
        /// The key-set error.
        #[source]
        source: CryptoError,
    },

    /// The `state` of the redirect does not belong to the pending
    /// authorization (possible CSRF or a mixed-up session).
    #[error("authorization response state does not match")]
    StateMismatch,

    /// The redirect's `iss` parameter (RFC 9207) names another issuer
    /// (possible mix-up attack).
    #[error("authorization response iss parameter does not match the issuer")]
    IssuerParameterMismatch,

    /// The provider redirected back with an error.
    #[error("authorization failed: {error}")]
    #[non_exhaustive]
    AuthorizationDenied {
        /// The OAuth error code (e.g. `access_denied`).
        error: String,
        /// The provider's description.
        description: Option<String>,
    },

    /// The token endpoint answered with an error.
    #[error("token endpoint error {status}: {error}")]
    #[non_exhaustive]
    TokenEndpoint {
        /// The HTTP status.
        status: u16,
        /// The OAuth error code (`invalid_grant`, `invalid_client`, ...),
        /// or `unparseable_error` when the body was not an OAuth error.
        error: String,
        /// The provider's description.
        description: Option<String>,
    },

    /// A back-channel endpoint answered with a redirect, which is never
    /// followed.
    #[error("unexpected redirect (HTTP {status}) from the {endpoint} endpoint")]
    #[non_exhaustive]
    UnexpectedRedirect {
        /// The HTTP status.
        status: u16,
        /// Which endpoint (`token`, `userinfo`, ...).
        endpoint: String,
    },

    /// A token response is not valid JSON or lacks required members.
    #[error("invalid token response: {reason}")]
    #[non_exhaustive]
    InvalidTokenResponse {
        /// What was wrong.
        reason: String,
    },

    /// The token response of an `openid` request carries no ID token.
    #[error("the token response carries no ID token")]
    MissingIdToken,

    /// The ID token's form, algorithm, key or signature was refused
    /// (including `alg: none`, algorithms not configured, and keys missing
    /// from the JWKS).
    #[error("ID token signature rejected: {source}")]
    #[non_exhaustive]
    IdTokenSignature {
        /// The verification error.
        #[source]
        source: CryptoError,
    },

    /// A registered claim check failed (`iss`, `aud`, `exp`, `iat`, `nbf`,
    /// required claims).
    #[error("ID token claims rejected: {source}")]
    #[non_exhaustive]
    IdTokenClaims {
        /// The claim error.
        #[source]
        source: CryptoError,
    },

    /// An OpenID Connect rule failed (`azp`, untrusted extra audience,
    /// missing `sub`, subject change on refresh).
    #[error("ID token rejected: {reason}")]
    #[non_exhaustive]
    IdTokenRejected {
        /// Which rule failed.
        reason: String,
    },

    /// The ID token's `nonce` is missing or belongs to another
    /// authorization (replay).
    #[error("ID token nonce does not match the authorization request")]
    NonceMismatch,

    /// The ID token's `at_hash` does not match the access token.
    #[error("ID token at_hash does not match the access token")]
    AtHashMismatch,

    /// UserInfo returned another subject than the ID token.
    #[error("UserInfo subject does not match the ID token")]
    SubjectMismatch,

    /// UserInfo answered with something other than a JSON object with a
    /// `sub`.
    #[error("invalid UserInfo response: {reason}")]
    #[non_exhaustive]
    UserInfo {
        /// What was wrong.
        reason: String,
    },
}

impl From<OidcError> for NetError {
    fn from(error: OidcError) -> Self {
        NetError::Oidc(Box::new(error))
    }
}
