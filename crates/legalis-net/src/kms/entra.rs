//! Microsoft Entra ID access tokens (feature `kms-azure`): the OAuth 2.0
//! client-credentials grant (RFC 6749 §4.4) against the v2.0 token
//! endpoint, with caching and expiry, reusable by any Azure client that
//! takes an [`AccessTokenSource`].
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::kms::entra::{AccessTokenSource, EntraClientCredentials};
//! use legalis_net::test_util::kms::MockKeyVault;
//!
//! let mock = MockKeyVault::start("tenant-1", "app-1", "app-secret")?;
//! let source = EntraClientCredentials::builder("tenant-1", "app-1", "app-secret")
//!     .authority_host(mock.authority_host())
//!     .http_client(mock.http_client()?)
//!     .build()?;
//! let token = source.token().await?;
//! // Cached: the second call does not reach the token endpoint.
//! let again = source.token().await?;
//! assert_eq!(token.expose_secret(), again.expose_secret());
//! assert_eq!(mock.token_requests(), 1);
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! The client secret and the tokens live in zeroising buffers and never
//! appear in `Debug`, `Display`, errors or logs; the token endpoint's
//! error description is kept (it never contains the secret). Tokens are
//! requested over HTTPS only (plain HTTP needs an explicit
//! `allow_plain_http(true)`), redirects are not followed, the answer is
//! limited to 64 KiB and parsed strictly. A token is reused until
//! `refresh_skew` (default five minutes) before it expires, by the
//! injected clock; concurrent callers share one request. The client secret
//! is a classical shared secret; certificate credentials (client
//! assertions) and managed identities are not implemented.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use zeroize::Zeroizing;

use super::error::{KmsError, KmsProvider};
use super::transport::{Attempt, Caller, retry_after, send_once};
use crate::error::NetError;
use crate::http::{HttpClient, OsRandom, RandomSource, Request, Response, RetryPolicy};

/// The default authority host (Azure public cloud).
pub const DEFAULT_AUTHORITY_HOST: &str = "https://login.microsoftonline.com";
/// The default scope: Azure Key Vault.
pub const KEY_VAULT_SCOPE: &str = "https://vault.azure.net/.default";
/// The largest token-endpoint answer accepted.
pub const MAX_TOKEN_RESPONSE_BYTES: u64 = 64 * 1024;
/// The longest access token accepted.
pub const MAX_TOKEN_LEN: usize = 16 * 1024;
/// The longest lifetime believed (longer answers are cut to this).
const MAX_LIFETIME: Duration = Duration::from_secs(24 * 3600);
const PROVIDER: KmsProvider = KmsProvider::EntraId;

/// A bearer access token. Its text is zeroised on drop and redacted in
/// `Debug`.
#[derive(Clone)]
pub struct AccessToken {
    secret: Arc<Zeroizing<String>>,
    expires_at: Option<SystemTime>,
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("secret", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

impl AccessToken {
    /// A token with its text and, if known, its expiry.
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for an empty token, one longer than
    /// [`MAX_TOKEN_LEN`], or one with characters other than visible ASCII.
    pub fn new(
        secret: impl Into<String>,
        expires_at: Option<SystemTime>,
    ) -> Result<Self, NetError> {
        let secret = Zeroizing::new(secret.into());
        check_token(&secret).map_err(KmsError::invalid)?;
        Ok(Self {
            secret: Arc::new(secret),
            expires_at,
        })
    }

    /// The token text, for an `Authorization: Bearer` header.
    pub fn expose_secret(&self) -> &str {
        &self.secret
    }

    /// When the token expires, if known.
    pub fn expires_at(&self) -> Option<SystemTime> {
        self.expires_at
    }
}

fn check_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty() || token.len() > MAX_TOKEN_LEN {
        return Err("an access token must have 1 to 16384 characters");
    }
    if !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("an access token must be visible ASCII");
    }
    Ok(())
}

/// The future [`AccessTokenSource::token`] returns.
pub type TokenFuture<'a> = Pin<Box<dyn Future<Output = Result<AccessToken, NetError>> + Send + 'a>>;

/// A source of bearer tokens for Azure clients.
pub trait AccessTokenSource: Send + Sync + fmt::Debug {
    /// A token valid for at least a short while.
    fn token(&self) -> TokenFuture<'_>;

    /// Called when the service rejected a token with 401: a caching source
    /// drops its cached token so the next [`Self::token`] fetches a new
    /// one. A source without a cache has nothing to drop.
    fn invalidate(&self);
}

/// A fixed token (for example one obtained elsewhere, or an emulator's).
/// It is never refreshed; once it expires the service answers 401.
#[derive(Debug, Clone)]
pub struct StaticAccessToken {
    token: AccessToken,
}

impl StaticAccessToken {
    /// A source that always returns `token`.
    pub fn new(token: AccessToken) -> Self {
        Self { token }
    }
}

impl AccessTokenSource for StaticAccessToken {
    fn token(&self) -> TokenFuture<'_> {
        let token = self.token.clone();
        Box::pin(async move { Ok(token) })
    }

    /// Nothing is cached, so nothing is dropped; the same token is
    /// returned again.
    fn invalidate(&self) {}
}

/// Builder of [`EntraClientCredentials`].
pub struct EntraClientCredentialsBuilder {
    tenant: String,
    client_id: String,
    client_secret: Zeroizing<String>,
    scope: String,
    authority: String,
    allow_http: bool,
    http: Option<HttpClient>,
    retry: RetryPolicy,
    random: Arc<dyn RandomSource>,
    skew: Duration,
}

impl fmt::Debug for EntraClientCredentialsBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraClientCredentialsBuilder")
            .field("tenant", &self.tenant)
            .field("client_id", &self.client_id)
            .field("client_secret", &"<redacted>")
            .field("scope", &self.scope)
            .field("authority", &self.authority)
            .finish_non_exhaustive()
    }
}

impl EntraClientCredentialsBuilder {
    /// The scope (default [`KEY_VAULT_SCOPE`]); for Managed HSM
    /// `https://managedhsm.azure.net/.default`.
    pub fn scope(mut self, scope: impl Into<String>) -> Self {
        self.scope = scope.into();
        self
    }

    /// The authority host (default [`DEFAULT_AUTHORITY_HOST`]; sovereign
    /// clouds and test servers go here).
    pub fn authority_host(mut self, host: impl Into<String>) -> Self {
        self.authority = host.into().trim_end_matches('/').to_string();
        self
    }

    /// Allow an `http://` authority (a test server on a loopback address).
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// The HTTP client (TLS options, timeouts, clock). Redirects are never
    /// followed.
    pub fn http_client(mut self, http: HttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// How throttled and failed token requests are retried.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The random source for retry jitter.
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// How long before its expiry a token is replaced (default five
    /// minutes).
    pub fn refresh_skew(mut self, skew: Duration) -> Self {
        self.skew = skew;
        self
    }

    /// Build the source.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty tenant, client id or
    /// secret; [`KmsError::InvalidRequest`] for a malformed tenant, scope
    /// or authority, or a plain-http authority without
    /// [`Self::allow_plain_http`].
    pub fn build(self) -> Result<EntraClientCredentials, NetError> {
        if self.tenant.is_empty() {
            return Err(NetError::not_configured("Entra ID tenant"));
        }
        if self.client_id.is_empty() {
            return Err(NetError::not_configured("Entra ID client id"));
        }
        if self.client_secret.is_empty() {
            return Err(NetError::not_configured("Entra ID client secret"));
        }
        let segment_ok = |s: &str| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_')
        };
        if !segment_ok(&self.tenant) {
            return Err(KmsError::invalid("the tenant must be a tenant id or domain name").into());
        }
        if self.scope.is_empty()
            || self.scope.len() > 1024
            || self.scope.chars().any(char::is_control)
        {
            return Err(KmsError::invalid("the scope is malformed").into());
        }
        let url = reqwest::Url::parse(&self.authority)
            .map_err(|e| KmsError::invalid(format!("the authority host: {e}")))?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_http => {}
            _ => {
                return Err(KmsError::invalid(
                    "the authority host must be https (or http with allow_plain_http)",
                )
                .into());
            }
        }
        if url.path() != "/" || url.query().is_some() || url.host_str().is_none() {
            return Err(KmsError::invalid("the authority host must be a bare origin").into());
        }
        let http = match self.http {
            Some(http) => http.without_redirects()?,
            None => HttpClient::new(&crate::HttpClientOptions::new())?.without_redirects()?,
        };
        let token_url = format!("{}/{}/oauth2/v2.0/token", self.authority, self.tenant);
        Ok(EntraClientCredentials {
            inner: Arc::new(Inner {
                caller: Caller {
                    http,
                    retry: self.retry,
                    random: self.random,
                    provider: PROVIDER,
                },
                token_url,
                client_id: self.client_id,
                client_secret: self.client_secret,
                scope: self.scope,
                skew: self.skew,
                cache: Mutex::new(None),
                gate: tokio::sync::Mutex::new(()),
            }),
        })
    }
}

struct Cached {
    token: AccessToken,
    refresh_at: Instant,
}

struct Inner {
    caller: Caller,
    token_url: String,
    client_id: String,
    client_secret: Zeroizing<String>,
    scope: String,
    skew: Duration,
    cache: Mutex<Option<Cached>>,
    gate: tokio::sync::Mutex<()>,
}

/// The client-credentials grant with a cache: a token is fetched once and
/// reused until shortly before it expires.
#[derive(Clone)]
pub struct EntraClientCredentials {
    inner: Arc<Inner>,
}

impl fmt::Debug for EntraClientCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntraClientCredentials")
            .field("token_url", &self.inner.token_url)
            .field("client_id", &self.inner.client_id)
            .field("scope", &self.inner.scope)
            .finish_non_exhaustive()
    }
}

/// A parsed token-endpoint answer.
pub(crate) struct TokenAnswer {
    pub(crate) token: Zeroizing<String>,
    pub(crate) lifetime: Duration,
}

/// Redacts the token itself, independently of how the wrapper type
/// formats it.
impl fmt::Debug for TokenAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenAnswer")
            .field("token", &"<redacted>")
            .field("lifetime", &self.lifetime)
            .finish()
    }
}

/// Parses a successful token-endpoint answer strictly: `token_type` must
/// be `Bearer`, `access_token` 1 to 16384 visible ASCII characters,
/// `expires_in` a positive number of seconds (as a number or a string).
pub(crate) fn parse_token_answer(body: &[u8]) -> Result<TokenAnswer, String> {
    if body.len() as u64 > MAX_TOKEN_RESPONSE_BYTES {
        return Err("the answer is too long".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "the answer is not JSON".to_string())?;
    let object = value.as_object().ok_or("the answer is not an object")?;
    let token_type = object
        .get("token_type")
        .and_then(serde_json::Value::as_str)
        .ok_or("token_type is missing")?;
    if !token_type.eq_ignore_ascii_case("bearer") {
        return Err(format!("unsupported token_type {:.32}", token_type));
    }
    let token = object
        .get("access_token")
        .and_then(serde_json::Value::as_str)
        .ok_or("access_token is missing")?;
    check_token(token)?;
    let seconds = match object.get("expires_in") {
        Some(serde_json::Value::Number(n)) => n.as_u64(),
        Some(serde_json::Value::String(s)) if s.len() <= 12 => s.parse::<u64>().ok(),
        _ => None,
    }
    .filter(|s| *s > 0)
    .ok_or("expires_in is missing or not a positive integer")?;
    Ok(TokenAnswer {
        token: Zeroizing::new(token.to_string()),
        lifetime: Duration::from_secs(seconds).min(MAX_LIFETIME),
    })
}

fn classify(response: Response, http: &HttpClient) -> Attempt {
    let status = response.status();
    if (200..300).contains(&status) {
        return Attempt::Done(response);
    }
    let json: Option<serde_json::Value> = serde_json::from_slice(response.body()).ok();
    let field = |name: &str| {
        json.as_ref()
            .and_then(|v| v.get(name))
            .and_then(serde_json::Value::as_str)
            .map(|s| s.chars().take(512).collect::<String>())
    };
    let code = field("error").unwrap_or_else(|| format!("HTTP{status}"));
    let message = field("error_description").unwrap_or_default();
    if status == 429 || code == "temporarily_unavailable" {
        return Attempt::Throttled {
            code,
            retry_after: retry_after(&response, http),
        };
    }
    if status >= 500 {
        return Attempt::Internal(KmsError::Service {
            provider: PROVIDER,
            status,
            code,
            message,
        });
    }
    if matches!(
        code.as_str(),
        "invalid_client" | "unauthorized_client" | "invalid_grant" | "access_denied"
    ) || status == 401
        || status == 403
    {
        return Attempt::Fatal(
            KmsError::AccessDenied {
                provider: PROVIDER,
                code,
                message,
            }
            .into(),
        );
    }
    Attempt::Fatal(
        KmsError::Service {
            provider: PROVIDER,
            status,
            code,
            message,
        }
        .into(),
    )
}

impl EntraClientCredentials {
    /// A builder for this tenant (id or domain), application (client) id
    /// and client secret.
    pub fn builder(
        tenant: impl Into<String>,
        client_id: impl Into<String>,
        client_secret: impl Into<String>,
    ) -> EntraClientCredentialsBuilder {
        EntraClientCredentialsBuilder {
            tenant: tenant.into(),
            client_id: client_id.into(),
            client_secret: Zeroizing::new(client_secret.into()),
            scope: KEY_VAULT_SCOPE.to_string(),
            authority: DEFAULT_AUTHORITY_HOST.to_string(),
            allow_http: false,
            http: None,
            retry: RetryPolicy::new(),
            random: Arc::new(OsRandom),
            skew: Duration::from_secs(300),
        }
    }

    /// The token endpoint.
    pub fn token_url(&self) -> &str {
        &self.inner.token_url
    }

    fn cached(&self) -> Option<AccessToken> {
        let now = self.inner.caller.http.clock().now();
        self.inner
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .filter(|c| now < c.refresh_at)
            .map(|c| c.token.clone())
    }

    async fn fetch(&self) -> Result<AccessToken, NetError> {
        let inner = &self.inner;
        let form = Zeroizing::new(crate::oidc::form::encode(&[
            ("grant_type", "client_credentials"),
            ("client_id", &inner.client_id),
            ("client_secret", &inner.client_secret),
            ("scope", &inner.scope),
        ]));
        let http = &inner.caller.http;
        let response = inner
            .caller
            .run("token", true, |_| {
                let request = Request::post(&inner.token_url)
                    .and_then(|r| r.header("accept", "application/json"))
                    .and_then(|r| {
                        r.body(
                            form.as_bytes().to_vec(),
                            "application/x-www-form-urlencoded",
                        )
                    });
                async move {
                    match request {
                        Ok(request) => {
                            send_once(http, request, MAX_TOKEN_RESPONSE_BYTES, |response| {
                                classify(response, http)
                            })
                            .await
                        }
                        Err(error) => Attempt::Fatal(error),
                    }
                }
            })
            .await?;
        let answer = parse_token_answer(response.body())
            .map_err(|reason| KmsError::malformed(PROVIDER, reason))?;
        let now = http.clock().now();
        let wall = http.clock().wall_time();
        let token = AccessToken {
            secret: Arc::new(answer.token),
            expires_at: wall.checked_add(answer.lifetime),
        };
        // Refresh `skew` early, but never treat a token as fresh for less
        // than half its lifetime.
        let fresh_for = answer
            .lifetime
            .saturating_sub(inner.skew)
            .max(answer.lifetime / 2);
        let refresh_at = now.checked_add(fresh_for).unwrap_or(now);
        *inner.cache.lock().unwrap_or_else(PoisonError::into_inner) = Some(Cached {
            token: token.clone(),
            refresh_at,
        });
        tracing::debug!(url = %inner.token_url, lifetime = ?answer.lifetime, "obtained an Entra ID token");
        Ok(token)
    }
}

impl AccessTokenSource for EntraClientCredentials {
    fn token(&self) -> TokenFuture<'_> {
        Box::pin(async move {
            if let Some(token) = self.cached() {
                return Ok(token);
            }
            // One request at a time; waiters find the fresh token.
            let _gate = self.inner.gate.lock().await;
            if let Some(token) = self.cached() {
                return Ok(token);
            }
            self.fetch().await
        })
    }

    fn invalidate(&self) {
        *self
            .inner
            .cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn token_answers_are_parsed_strictly() {
        let ok = br#"{"token_type":"Bearer","expires_in":3599,"ext_expires_in":3599,"access_token":"eyJ0.abc"}"#;
        let answer = parse_token_answer(ok);
        assert!(
            matches!(answer, Ok(ref a) if a.token.as_str() == "eyJ0.abc" && a.lifetime == Duration::from_secs(3599))
        );
        let string_expiry = br#"{"token_type":"bearer","expires_in":"60","access_token":"t"}"#;
        assert!(parse_token_answer(string_expiry).is_ok());
        for bad in [
            &br#"{"token_type":"MAC","expires_in":60,"access_token":"t"}"#[..],
            br#"{"token_type":"Bearer","expires_in":0,"access_token":"t"}"#,
            br#"{"token_type":"Bearer","expires_in":-5,"access_token":"t"}"#,
            br#"{"token_type":"Bearer","expires_in":60,"access_token":""}"#,
            br#"{"token_type":"Bearer","expires_in":60,"access_token":"a b"}"#,
            br#"{"token_type":"Bearer","access_token":"t"}"#,
            br#"[1]"#,
            b"not json",
        ] {
            assert!(
                parse_token_answer(bad).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
        let long =
            r#"{"token_type":"Bearer","expires_in":999999999,"access_token":"t"}"#.to_string();
        assert!(matches!(parse_token_answer(long.as_bytes()), Ok(a) if a.lifetime == MAX_LIFETIME));
    }

    #[test]
    fn tokens_are_redacted() -> Result<(), NetError> {
        let token = AccessToken::new("super-secret-token", None)?;
        assert!(!format!("{token:?}").contains("super-secret"));
        let builder = EntraClientCredentials::builder("t", "c", "client-secret-value");
        assert!(!format!("{builder:?}").contains("client-secret-value"));
        assert!(AccessToken::new("with space", None).is_err());
        let answer = parse_token_answer(
            br#"{"token_type":"Bearer","expires_in":60,"access_token":"parsed-secret-token"}"#,
        )
        .map_err(NetError::invalid_request)?;
        let shown = format!("{answer:?}");
        assert!(!shown.contains("parsed-secret"), "{shown}");
        assert!(shown.contains("60"), "{shown}");
        Ok(())
    }

    #[test]
    fn missing_configuration_is_typed() {
        for (t, c, s) in [("", "c", "s"), ("t", "", "s"), ("t", "c", "")] {
            let err = EntraClientCredentials::builder(t, c, s).build();
            assert!(
                matches!(err, Err(ref e) if e.is_not_configured()),
                "{err:?}"
            );
        }
        let err = EntraClientCredentials::builder("../evil", "c", "s").build();
        assert!(matches!(err, Err(NetError::Kms(_))));
        let err = EntraClientCredentials::builder("t", "c", "s")
            .authority_host("http://127.0.0.1:1")
            .build();
        assert!(matches!(err, Err(NetError::Kms(_))));
    }

    proptest! {
        #[test]
        fn token_parser_never_panics(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse_token_answer(&bytes);
        }

        #[test]
        fn token_parser_accepts_valid_answers(
            token in "[A-Za-z0-9._~+/=-]{1,200}",
            seconds in 1_u64..100_000,
        ) {
            let body = serde_json::json!({
                "token_type": "Bearer",
                "expires_in": seconds,
                "access_token": token,
            })
            .to_string();
            let answer = parse_token_answer(body.as_bytes());
            prop_assert!(answer.is_ok());
            if let Ok(answer) = answer {
                prop_assert_eq!(answer.token.as_str(), token.as_str());
                prop_assert_eq!(answer.lifetime, Duration::from_secs(seconds).min(MAX_LIFETIME));
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn mutated_token_answers_never_panic(bytes in crate::fuzz_support::one_mutated_text(vec![
            br#"{"token_type":"Bearer","expires_in":3599,"ext_expires_in":3599,"access_token":"eyJ0.abc"}"#.to_vec(),
            br#"{"token_type":"bearer","expires_in":"60","access_token":"t"}"#.to_vec(),
            br#"{"error":"invalid_client","error_description":"AADSTS7000215","error_codes":[7000215]}"#.to_vec(),
        ])) {
            if let Ok(answer) = parse_token_answer(&bytes) {
                prop_assert!(answer.lifetime <= MAX_LIFETIME);
                prop_assert!(!answer.token.is_empty());
            }
        }
    }
}
