//! OpenID Connect relying party (authorization-code flow with PKCE).
//!
//! * Discovery (OpenID Connect Discovery 1.0): the document's `issuer`
//!   must equal the configured issuer byte for byte; endpoints must be
//!   `https`.
//! * Authorization URL with fresh `state`, `nonce` and a PKCE S256
//!   challenge (RFC 7636); the callback's `state` is compared in constant
//!   time and its RFC 9207 `iss` parameter, when present, must be the
//!   issuer.
//! * Token exchange and refresh with `client_secret_basic`,
//!   `client_secret_post` or a public client. Token requests are never
//!   retried and no back-channel call follows redirects.
//! * ID-token verification with `legalis_crypto::jwt`: signature with a
//!   JWKS key and an algorithm from the configured list only (never `none`,
//!   never HS256 unless configured), `iss`, `aud`, `azp`, `exp`/`iat`/`nbf`
//!   with leeway, `nonce`, and `at_hash` when present (SHA-256 for RS256,
//!   PS256 and ES256; SHA-512 for EdDSA).
//! * JWKS caching; a token naming an unknown `kid` triggers one refetch,
//!   rate-limited, and a bad signature with a known key never does.
//! * UserInfo with a subject check, and RP-initiated logout URLs.
//!
//! Errors specific to the protocol are [`NetError::Oidc`](crate::NetError::Oidc)
//! with an [`OidcError`]; none of them, and no `Debug` output of this
//! module, contains a secret, code, verifier or token.
//!
//! Against the mock provider of `test_util::oidc` (feature `test-util`):
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::oidc::{AuthorizationResponse, ClientAuth, OidcClient};
//! use legalis_net::test_util::oidc::MockIdentityProvider;
//!
//! let idp = MockIdentityProvider::start()?;
//! let client = OidcClient::builder(&idp.issuer(), "app")
//!     .client_auth(ClientAuth::secret_basic(idp.client_secret().unwrap_or_default()))
//!     .redirect_uri(&idp.redirect_uri())
//!     .scopes(&["openid", "email"])
//!     .http_options(idp.client_options())
//!     .discover()
//!     .await?;
//!
//! // Send the user to `url`; keep `pending` in the session.
//! let (url, pending) = client.authorization_url()?;
//! // The provider redirects back to the redirect URI.
//! let callback = idp.authorize(&url, "alice")?;
//! let response = AuthorizationResponse::from_redirect_url(&callback)?;
//! let tokens = client.exchange_code(pending, &response).await?;
//! assert_eq!(tokens.id_token_claims().map(|c| c.subject()), Some("alice"));
//!
//! let info = client.userinfo(&tokens).await?;
//! assert_eq!(info.subject(), "alice");
//! let logout = client.logout_url(&tokens, None, None)?;
//! assert!(logout.as_str().contains("id_token_hint="));
//! # Ok(())
//! # }
//! ```

mod client;
mod discovery;
mod error;
mod flow;
pub(crate) mod form;
mod id_token;
mod pkce;
mod tokens;

pub use client::{
    DEFAULT_ATTEMPT_TIMEOUT, DEFAULT_JWKS_MAX_AGE, DEFAULT_JWKS_REFETCH_INTERVAL,
    DEFAULT_MAX_RESPONSE_BYTES, OidcClient, OidcClientBuilder,
};
pub use discovery::ProviderMetadata;
pub use error::OidcError;
pub use flow::{AuthorizationResponse, PendingAuthorization};
pub use pkce::PkceVerifier;
pub use tokens::{ClientAuth, IdTokenClaims, LogoutUrl, TokenSet, UserInfo};
