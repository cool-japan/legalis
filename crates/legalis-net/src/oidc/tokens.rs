//! Client authentication, token sets, verified ID-token claims, UserInfo
//! and logout URLs. Every `Debug` output here hides secrets and tokens.

use std::fmt;
use std::time::Duration;

use legalis_crypto::jwt::JwsAlgorithm;
use serde_json::Value;

use crate::redact::{REDACTED, redact_url};

/// How the client authenticates at the token endpoint (RFC 6749 §2.3,
/// OpenID Connect Core §9).
///
/// ```
/// use legalis_net::oidc::ClientAuth;
///
/// let auth = ClientAuth::secret_basic("s3cret");
/// assert!(!format!("{auth:?}").contains("s3cret"));
/// assert_eq!(auth.method_name(), "client_secret_basic");
/// ```
#[derive(Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum ClientAuth {
    /// A public client (`none`): only `client_id` is sent; PKCE protects
    /// the code.
    #[default]
    None,
    /// `client_secret_basic`: HTTP Basic with the form-encoded id and
    /// secret.
    SecretBasic(String),
    /// `client_secret_post`: `client_id` and `client_secret` in the body.
    SecretPost(String),
}

impl fmt::Debug for ClientAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::None => f.write_str("ClientAuth::None"),
            Self::SecretBasic(_) => write!(f, "ClientAuth::SecretBasic({REDACTED})"),
            Self::SecretPost(_) => write!(f, "ClientAuth::SecretPost({REDACTED})"),
        }
    }
}

impl ClientAuth {
    /// `client_secret_basic` with `secret`.
    pub fn secret_basic(secret: impl Into<String>) -> Self {
        Self::SecretBasic(secret.into())
    }

    /// `client_secret_post` with `secret`.
    pub fn secret_post(secret: impl Into<String>) -> Self {
        Self::SecretPost(secret.into())
    }

    /// The registered method name.
    pub fn method_name(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::SecretBasic(_) => "client_secret_basic",
            Self::SecretPost(_) => "client_secret_post",
        }
    }
}

/// The verified claims of an ID token.
#[derive(Debug, Clone, PartialEq)]
pub struct IdTokenClaims {
    pub(crate) claims: Value,
    pub(crate) subject: String,
    pub(crate) issuer: String,
    pub(crate) algorithm: JwsAlgorithm,
    pub(crate) key_id: Option<String>,
}

impl IdTokenClaims {
    /// `sub`.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// `iss`.
    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    /// The signature algorithm the token was verified with.
    pub fn algorithm(&self) -> JwsAlgorithm {
        self.algorithm
    }

    /// The `kid` of the verifying key, when it has one.
    pub fn key_id(&self) -> Option<&str> {
        self.key_id.as_deref()
    }

    /// `exp` (seconds since the epoch).
    pub fn expires_at(&self) -> Option<u64> {
        self.claims.get("exp").and_then(Value::as_u64)
    }

    /// `iat` (seconds since the epoch).
    pub fn issued_at(&self) -> Option<u64> {
        self.claims.get("iat").and_then(Value::as_u64)
    }

    /// `auth_time` (seconds since the epoch).
    pub fn auth_time(&self) -> Option<u64> {
        self.claims.get("auth_time").and_then(Value::as_u64)
    }

    /// Every claim, as a JSON object.
    pub fn claims(&self) -> &Value {
        &self.claims
    }
}

/// Tokens from the token endpoint, with the verified ID token.
#[derive(Clone)]
pub struct TokenSet {
    pub(crate) access_token: String,
    pub(crate) token_type: String,
    pub(crate) expires_in: Option<Duration>,
    pub(crate) refresh_token: Option<String>,
    pub(crate) id_token: Option<String>,
    pub(crate) id_token_claims: Option<IdTokenClaims>,
    pub(crate) scope: Option<String>,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &REDACTED)
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| REDACTED),
            )
            .field("id_token", &self.id_token.as_ref().map(|_| REDACTED))
            .field(
                "subject",
                &self.id_token_claims.as_ref().map(IdTokenClaims::subject),
            )
            .field("scope", &self.scope)
            .finish()
    }
}

impl TokenSet {
    /// The access token.
    pub fn access_token(&self) -> &str {
        &self.access_token
    }

    /// The token type (`Bearer`).
    pub fn token_type(&self) -> &str {
        &self.token_type
    }

    /// The access token's lifetime, when given.
    pub fn expires_in(&self) -> Option<Duration> {
        self.expires_in
    }

    /// The refresh token, when issued.
    pub fn refresh_token(&self) -> Option<&str> {
        self.refresh_token.as_deref()
    }

    /// The raw ID token.
    pub fn id_token(&self) -> Option<&str> {
        self.id_token.as_deref()
    }

    /// The verified ID-token claims.
    pub fn id_token_claims(&self) -> Option<&IdTokenClaims> {
        self.id_token_claims.as_ref()
    }

    /// The granted scope, when the provider reports it.
    pub fn scope(&self) -> Option<&str> {
        self.scope.as_deref()
    }
}

/// UserInfo claims whose `sub` matched the ID token.
#[derive(Debug, Clone, PartialEq)]
pub struct UserInfo {
    pub(crate) claims: Value,
    pub(crate) subject: String,
}

impl UserInfo {
    /// `sub`.
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// Every claim, as a JSON object.
    pub fn claims(&self) -> &Value {
        &self.claims
    }
}

/// An RP-initiated logout URL. It carries the ID token as
/// `id_token_hint`, so its `Debug` output is redacted; use
/// [`Self::as_str`] to redirect the user.
#[derive(Clone, PartialEq, Eq)]
pub struct LogoutUrl(pub(crate) String);

impl fmt::Debug for LogoutUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LogoutUrl({})", redact_url(&self.0))
    }
}

impl LogoutUrl {
    /// The URL to redirect the user to.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The URL, by value.
    pub fn into_string(self) -> String {
        self.0
    }
}
