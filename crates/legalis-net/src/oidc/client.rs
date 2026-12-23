//! The OpenID Connect relying party: discovery, authorization URL, code
//! exchange, refresh, UserInfo and RP-initiated logout.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use legalis_crypto::jwt::{DEFAULT_LEEWAY, JwsAlgorithm};
use serde_json::Value;

use super::discovery::{ProviderMetadata, discovery_url};
use super::error::OidcError;
use super::flow::{AuthorizationResponse, PendingAuthorization};
use super::form;
use super::id_token::{Expectations, JwksCache, verify_id_token};
use super::pkce::{PkceVerifier, constant_time_eq, random_token};
use super::tokens::{ClientAuth, IdTokenClaims, LogoutUrl, TokenSet, UserInfo};
use crate::error::NetError;
use crate::http::{
    Clock, HttpClient, HttpClientOptions, OsRandom, RandomSource, Request, Response, RetryPolicy,
};

/// Default lifetime of the cached JWKS.
pub const DEFAULT_JWKS_MAX_AGE: Duration = Duration::from_secs(3600);
/// Default minimum interval between early JWKS refetches triggered by an
/// unknown `kid`.
pub const DEFAULT_JWKS_REFETCH_INTERVAL: Duration = Duration::from_secs(60);
/// Default response-size limit for every back-channel call.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 256 * 1024;
/// Default limit per HTTP attempt.
pub const DEFAULT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(10);

/// Builder for [`OidcClient`]; [`Self::discover`] fetches the provider
/// metadata and returns the client.
pub struct OidcClientBuilder {
    issuer: String,
    client_id: String,
    client_auth: ClientAuth,
    redirect_uri: Option<String>,
    scopes: Vec<String>,
    http_options: HttpClientOptions,
    retry: RetryPolicy,
    attempt_timeout: Duration,
    max_response_bytes: u64,
    clock: Option<Arc<dyn Clock>>,
    random: Arc<dyn RandomSource>,
    allowed: Vec<JwsAlgorithm>,
    trusted_audiences: Vec<String>,
    leeway: Duration,
    jwks_max_age: Duration,
    jwks_refetch_interval: Duration,
    allow_http: bool,
    follow_redirects: bool,
}

impl fmt::Debug for OidcClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcClientBuilder")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("client_auth", &self.client_auth)
            .field("allowed", &self.allowed)
            .finish_non_exhaustive()
    }
}

impl OidcClientBuilder {
    /// How the client authenticates at the token endpoint (default: a
    /// public client).
    pub fn client_auth(mut self, auth: ClientAuth) -> Self {
        self.client_auth = auth;
        self
    }

    /// The registered redirect URI (required before
    /// [`OidcClient::authorization_url`]).
    pub fn redirect_uri(mut self, uri: &str) -> Self {
        self.redirect_uri = Some(uri.to_string());
        self
    }

    /// Requested scopes; `openid` is added when missing. Default:
    /// `openid`.
    pub fn scopes(mut self, scopes: &[&str]) -> Self {
        self.scopes = scopes.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// Options of the back-channel HTTP client. Redirects are not
    /// followed whatever these options say, unless
    /// [`Self::follow_redirects`] opts in.
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.http_options = options;
        self
    }

    /// Follow HTTP redirects (off by default: a followed redirect would
    /// hand the credentials of every request to whatever origin the server
    /// names). With the opt-in, the redirect limit of the HTTP options
    /// applies.
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// Retry policy for discovery, JWKS and UserInfo (GET requests). Token
    /// requests are never retried: a code is single-use.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Limit per HTTP attempt (default [`DEFAULT_ATTEMPT_TIMEOUT`]).
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = timeout;
        self
    }

    /// Response-size limit (default [`DEFAULT_MAX_RESPONSE_BYTES`]).
    pub fn max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// The clock for claim checks, JWKS caching and HTTP pauses.
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// The random source for `state`, `nonce` and the PKCE verifier
    /// (default: the operating system's CSPRNG).
    pub fn random_source(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// ID-token signature algorithms this client accepts (default:
    /// EdDSA, ES256, PS256 and RS256). The token's `alg` header alone never
    /// decides; HS256 is accepted only if listed here explicitly.
    pub fn allowed_algorithms(mut self, algorithms: &[JwsAlgorithm]) -> Self {
        self.allowed = algorithms.to_vec();
        self
    }

    /// Other audiences an ID token may name besides this client.
    pub fn trusted_audiences(mut self, audiences: &[&str]) -> Self {
        self.trusted_audiences = audiences.iter().map(|s| (*s).to_string()).collect();
        self
    }

    /// Clock-skew allowance for `exp`, `nbf` and `iat` (default
    /// [`DEFAULT_LEEWAY`]).
    pub fn leeway(mut self, leeway: Duration) -> Self {
        self.leeway = leeway;
        self
    }

    /// How long the JWKS is cached (default [`DEFAULT_JWKS_MAX_AGE`]).
    pub fn jwks_max_age(mut self, max_age: Duration) -> Self {
        self.jwks_max_age = max_age;
        self
    }

    /// Minimum interval between refetches triggered by an unknown `kid`
    /// (default [`DEFAULT_JWKS_REFETCH_INTERVAL`]).
    pub fn jwks_refetch_interval(mut self, interval: Duration) -> Self {
        self.jwks_refetch_interval = interval;
        self
    }

    /// Accept `http` endpoints in the discovery document (development
    /// only; the default requires `https`).
    pub fn allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// Fetch `<issuer>/.well-known/openid-configuration`, check that it
    /// names exactly the configured issuer, and build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for an empty issuer, client id or
    /// algorithm list (before any network call); [`NetError::Oidc`] for an
    /// issuer mismatch or unusable metadata; the HTTP errors of the
    /// discovery request.
    pub async fn discover(self) -> Result<OidcClient, NetError> {
        if self.issuer.is_empty() {
            return Err(NetError::not_configured("OIDC issuer"));
        }
        if self.client_id.is_empty() {
            return Err(NetError::not_configured("OIDC client id"));
        }
        if self.allowed.is_empty() {
            return Err(NetError::not_configured("OIDC allowed ID-token algorithms"));
        }
        let options = if self.follow_redirects {
            self.http_options
        } else {
            self.http_options.max_redirects(0)
        };
        let mut builder = HttpClient::builder(options)
            .retry_policy(self.retry)
            .random_source(self.random.clone())
            .attempt_timeout(self.attempt_timeout)
            .max_response_bytes(self.max_response_bytes);
        if let Some(clock) = self.clock {
            builder = builder.clock(clock);
        }
        let http = builder.build()?;
        let response = http
            .send(Request::get(&discovery_url(&self.issuer))?.header("accept", "application/json")?)
            .await?;
        let metadata = ProviderMetadata::from_json(response.body(), &self.issuer, self.allow_http)?;
        let jwks = JwksCache::new(
            metadata.jwks_uri().to_string(),
            self.jwks_max_age,
            self.jwks_refetch_interval,
        );
        let mut scopes = self.scopes;
        if !scopes.iter().any(|s| s == "openid") {
            scopes.insert(0, "openid".to_string());
        }
        Ok(OidcClient {
            http,
            metadata,
            client_id: self.client_id,
            client_auth: self.client_auth,
            redirect_uri: self.redirect_uri,
            scopes,
            random: self.random,
            allowed: self.allowed,
            trusted_audiences: self.trusted_audiences,
            leeway: self.leeway,
            jwks,
        })
    }
}

/// An OpenID Connect relying party for one provider and one client.
///
/// See the [module documentation](super) for the full flow.
pub struct OidcClient {
    http: HttpClient,
    metadata: ProviderMetadata,
    client_id: String,
    client_auth: ClientAuth,
    redirect_uri: Option<String>,
    scopes: Vec<String>,
    random: Arc<dyn RandomSource>,
    allowed: Vec<JwsAlgorithm>,
    trusted_audiences: Vec<String>,
    leeway: Duration,
    jwks: JwksCache,
}

impl fmt::Debug for OidcClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcClient")
            .field("issuer", &self.metadata.issuer())
            .field("client_id", &self.client_id)
            .field("client_auth", &self.client_auth)
            .field("allowed", &self.allowed)
            .finish_non_exhaustive()
    }
}

fn invalid_token_response(reason: impl Into<String>) -> NetError {
    OidcError::InvalidTokenResponse {
        reason: reason.into(),
    }
    .into()
}

impl OidcClient {
    /// A builder for `issuer` (compared byte-for-byte with the discovery
    /// document) and `client_id`.
    pub fn builder(issuer: &str, client_id: &str) -> OidcClientBuilder {
        OidcClientBuilder {
            issuer: issuer.to_string(),
            client_id: client_id.to_string(),
            client_auth: ClientAuth::None,
            redirect_uri: None,
            scopes: vec!["openid".to_string()],
            http_options: HttpClientOptions::new(),
            retry: RetryPolicy::new(),
            attempt_timeout: DEFAULT_ATTEMPT_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            clock: None,
            random: Arc::new(OsRandom),
            allowed: vec![
                JwsAlgorithm::EdDsa,
                JwsAlgorithm::Es256,
                JwsAlgorithm::Ps256,
                JwsAlgorithm::Rs256,
            ],
            trusted_audiences: Vec::new(),
            leeway: DEFAULT_LEEWAY,
            jwks_max_age: DEFAULT_JWKS_MAX_AGE,
            jwks_refetch_interval: DEFAULT_JWKS_REFETCH_INTERVAL,
            allow_http: false,
            follow_redirects: false,
        }
    }

    /// The discovered provider metadata.
    pub fn metadata(&self) -> &ProviderMetadata {
        &self.metadata
    }

    /// The client id.
    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    /// Build the authorization URL (code flow, PKCE S256, fresh `state`
    /// and `nonce`) and the [`PendingAuthorization`] to keep until the
    /// callback.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a redirect URI;
    /// [`NetError::Crypto`] if the random source fails.
    pub fn authorization_url(&self) -> Result<(String, PendingAuthorization), NetError> {
        let redirect_uri = self
            .redirect_uri
            .clone()
            .ok_or_else(|| NetError::not_configured("OIDC redirect URI"))?;
        let state = random_token(self.random.as_ref())?;
        let nonce = random_token(self.random.as_ref())?;
        let verifier = PkceVerifier::generate(self.random.as_ref())?;
        let scope = self.scopes.join(" ");
        let challenge = verifier.challenge_s256();
        let query = form::encode(&[
            ("response_type", "code"),
            ("client_id", &self.client_id),
            ("redirect_uri", &redirect_uri),
            ("scope", &scope),
            ("state", &state),
            ("nonce", &nonce),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
        ]);
        let endpoint = self.metadata.authorization_endpoint();
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        let url = format!("{endpoint}{separator}{query}");
        Ok((
            url,
            PendingAuthorization {
                state,
                nonce,
                verifier,
                redirect_uri,
            },
        ))
    }

    /// Check the callback against `pending`, exchange the code at the
    /// token endpoint and verify the ID token. `pending` is consumed.
    ///
    /// # Errors
    ///
    /// [`NetError::Oidc`] with [`OidcError::StateMismatch`] or
    /// [`OidcError::IssuerParameterMismatch`] (nothing is sent), a token
    /// endpoint error, or an ID-token rejection; HTTP errors such as
    /// [`NetError::Timeout`].
    pub async fn exchange_code(
        &self,
        pending: PendingAuthorization,
        response: &AuthorizationResponse,
    ) -> Result<TokenSet, NetError> {
        if !constant_time_eq(pending.state.as_bytes(), response.state.as_bytes()) {
            return Err(OidcError::StateMismatch.into());
        }
        if let Some(iss) = &response.iss
            && iss != self.metadata.issuer()
        {
            return Err(OidcError::IssuerParameterMismatch.into());
        }
        let verifier = pending.verifier.expose().to_string();
        let params = [
            ("grant_type", "authorization_code"),
            ("code", response.code.as_str()),
            ("redirect_uri", pending.redirect_uri.as_str()),
            ("code_verifier", verifier.as_str()),
        ];
        let body = self.token_request(&params).await?;
        self.token_set(body, Some(&pending.nonce), None, true).await
    }

    /// Use the refresh token of `tokens`. A new ID token, when returned,
    /// must have the same subject (Core §12.2).
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when `tokens` has no refresh token;
    /// otherwise as [`Self::exchange_code`].
    pub async fn refresh(&self, tokens: &TokenSet) -> Result<TokenSet, NetError> {
        let refresh_token = tokens
            .refresh_token
            .as_deref()
            .ok_or_else(|| NetError::invalid_request("the token set has no refresh token"))?;
        let body = self
            .token_request(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ])
            .await?;
        let subject = tokens.id_token_claims.as_ref().map(IdTokenClaims::subject);
        let mut refreshed = self.token_set(body, None, subject, false).await?;
        if refreshed.id_token.is_none() {
            refreshed.id_token = tokens.id_token.clone();
            refreshed.id_token_claims = tokens.id_token_claims.clone();
        }
        if refreshed.refresh_token.is_none() {
            refreshed.refresh_token = tokens.refresh_token.clone();
        }
        Ok(refreshed)
    }

    /// Fetch UserInfo with the access token; its `sub` must equal the ID
    /// token's.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when the provider has no UserInfo
    /// endpoint; [`NetError::Oidc`] with [`OidcError::SubjectMismatch`] or
    /// [`OidcError::UserInfo`]; HTTP errors (`401` as
    /// [`NetError::Status`]).
    pub async fn userinfo(&self, tokens: &TokenSet) -> Result<UserInfo, NetError> {
        let endpoint = self
            .metadata
            .userinfo_endpoint()
            .ok_or_else(|| NetError::not_configured("OIDC UserInfo endpoint"))?;
        let request = Request::get(endpoint)?
            .header("accept", "application/json")?
            .bearer_auth(&tokens.access_token)?;
        let response = self.http.send_any_status(request).await?;
        if let Some(redirect) = redirect_error(&response, "userinfo") {
            return Err(redirect);
        }
        let response = response.error_for_status()?;
        let claims: Value = serde_json::from_slice(response.body()).map_err(|e| {
            NetError::from(OidcError::UserInfo {
                reason: format!("not JSON: {e}"),
            })
        })?;
        let subject = claims
            .get("sub")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| {
                NetError::from(OidcError::UserInfo {
                    reason: "sub missing".to_string(),
                })
            })?;
        if let Some(expected) = tokens.id_token_claims.as_ref().map(IdTokenClaims::subject)
            && !constant_time_eq(expected.as_bytes(), subject.as_bytes())
        {
            return Err(OidcError::SubjectMismatch.into());
        }
        Ok(UserInfo { claims, subject })
    }

    /// The RP-initiated logout URL (OpenID Connect RP-Initiated Logout
    /// 1.0) with `id_token_hint`, `client_id` and the optional
    /// `post_logout_redirect_uri` and `state`.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] when the provider has no
    /// `end_session_endpoint`.
    pub fn logout_url(
        &self,
        tokens: &TokenSet,
        post_logout_redirect_uri: Option<&str>,
        state: Option<&str>,
    ) -> Result<LogoutUrl, NetError> {
        let endpoint = self
            .metadata
            .end_session_endpoint()
            .ok_or_else(|| NetError::not_configured("OIDC end_session_endpoint"))?;
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        if let Some(id_token) = tokens.id_token.as_deref() {
            pairs.push(("id_token_hint", id_token));
        }
        pairs.push(("client_id", &self.client_id));
        if let Some(uri) = post_logout_redirect_uri {
            pairs.push(("post_logout_redirect_uri", uri));
        }
        if let Some(state) = state {
            pairs.push(("state", state));
        }
        let separator = if endpoint.contains('?') { '&' } else { '?' };
        Ok(LogoutUrl(format!(
            "{endpoint}{separator}{}",
            form::encode(&pairs)
        )))
    }

    /// POST a form to the token endpoint with client authentication;
    /// never retried. Returns the JSON body of a 200 answer.
    async fn token_request(&self, params: &[(&str, &str)]) -> Result<Value, NetError> {
        let mut pairs: Vec<(&str, &str)> = params.to_vec();
        let mut request = Request::post(self.metadata.token_endpoint())?
            .header("accept", "application/json")?
            .idempotent(false)
            .retry_policy(RetryPolicy::no_retries());
        match &self.client_auth {
            ClientAuth::None => pairs.push(("client_id", &self.client_id)),
            ClientAuth::SecretPost(secret) => {
                pairs.push(("client_id", &self.client_id));
                pairs.push(("client_secret", secret));
            }
            ClientAuth::SecretBasic(secret) => {
                let credentials = format!(
                    "{}:{}",
                    form::encode_component(&self.client_id),
                    form::encode_component(secret)
                );
                request = request.header(
                    "authorization",
                    &format!("Basic {}", STANDARD.encode(credentials)),
                )?;
            }
        }
        let request = request.body(
            form::encode(&pairs).into_bytes(),
            "application/x-www-form-urlencoded",
        )?;
        let response = self.http.send_any_status(request).await?;
        if let Some(redirect) = redirect_error(&response, "token") {
            return Err(redirect);
        }
        if response.status() != 200 {
            return Err(token_endpoint_error(&response));
        }
        let body: Value = serde_json::from_slice(response.body())
            .map_err(|e| invalid_token_response(format!("not JSON: {e}")))?;
        if !body.is_object() {
            return Err(invalid_token_response("not a JSON object"));
        }
        Ok(body)
    }

    async fn token_set(
        &self,
        body: Value,
        nonce: Option<&str>,
        subject: Option<&str>,
        id_token_required: bool,
    ) -> Result<TokenSet, NetError> {
        let fields = TokenFields::parse(&body)?;
        let id_token_claims = match &fields.id_token {
            Some(token) => {
                let expect = Expectations {
                    issuer: self.metadata.issuer(),
                    client_id: &self.client_id,
                    trusted_audiences: &self.trusted_audiences,
                    allowed: &self.allowed,
                    leeway: self.leeway,
                    nonce,
                    access_token: Some(&fields.access_token),
                    subject,
                };
                Some(verify_id_token(&self.jwks, &self.http, token, &expect).await?)
            }
            None if id_token_required => return Err(OidcError::MissingIdToken.into()),
            None => None,
        };
        Ok(TokenSet {
            access_token: fields.access_token,
            token_type: fields.token_type,
            expires_in: fields.expires_in,
            refresh_token: fields.refresh_token,
            id_token: fields.id_token,
            id_token_claims,
            scope: fields.scope,
        })
    }
}

/// The members of a token response, checked for type before the ID
/// token (if any) is verified.
struct TokenFields {
    access_token: String,
    token_type: String,
    expires_in: Option<Duration>,
    refresh_token: Option<String>,
    id_token: Option<String>,
    scope: Option<String>,
}

impl TokenFields {
    fn parse(body: &Value) -> Result<Self, NetError> {
        let text = |name: &str| -> Result<Option<String>, NetError> {
            match body.get(name) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) => Ok(Some(s.clone())),
                Some(_) => Err(invalid_token_response(format!("{name} is not a string"))),
            }
        };
        let access_token =
            text("access_token")?.ok_or_else(|| invalid_token_response("access_token missing"))?;
        let token_type =
            text("token_type")?.ok_or_else(|| invalid_token_response("token_type missing"))?;
        if !token_type.eq_ignore_ascii_case("bearer") {
            return Err(invalid_token_response(format!(
                "unsupported token_type {token_type:?}"
            )));
        }
        let expires_in = match body.get("expires_in") {
            None | Some(Value::Null) => None,
            Some(value) => Some(Duration::from_secs(value.as_u64().ok_or_else(|| {
                invalid_token_response("expires_in is not a non-negative integer")
            })?)),
        };
        let id_token = text("id_token")?;
        Ok(Self {
            access_token,
            token_type,
            expires_in,
            refresh_token: text("refresh_token")?,
            id_token,
            scope: text("scope")?,
        })
    }
}

fn redirect_error(response: &Response, endpoint: &str) -> Option<NetError> {
    (300..400).contains(&response.status()).then(|| {
        OidcError::UnexpectedRedirect {
            status: response.status(),
            endpoint: endpoint.to_string(),
        }
        .into()
    })
}

/// The OAuth error of a non-200 token response (RFC 6749 §5.2).
fn token_endpoint_error(response: &Response) -> NetError {
    let parsed: Option<Value> = serde_json::from_slice(response.body()).ok();
    let field = |name: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(name))
            .and_then(Value::as_str)
            .map(|s| s.chars().take(200).collect::<String>())
    };
    OidcError::TokenEndpoint {
        status: response.status(),
        error: field("error").unwrap_or_else(|| "unparseable_error".to_string()),
        description: field("error_description"),
    }
    .into()
}

#[cfg(test)]
mod mutation_tests {
    use super::*;
    use proptest::prelude::*;

    fn samples() -> Vec<Vec<u8>> {
        [
            &br#"{"access_token":"SlAV32hkKG","token_type":"Bearer","refresh_token":"8xLOxBtZp8","expires_in":3600,"id_token":"eyJhbGciOiJFUzI1NiJ9.eyJzdWIiOiJhIn0.c2ln","scope":"openid email"}"#[..],
            br#"{"access_token":"a","token_type":"bearer","expires_in":18446744073709551615,"id_token":null}"#,
        ]
        .iter()
        .map(|s| s.to_vec())
        .collect()
    }

    fn parse(data: &[u8]) {
        if let Ok(value) = serde_json::from_slice::<Value>(data)
            && let Ok(fields) = TokenFields::parse(&value)
        {
            assert!(fields.token_type.eq_ignore_ascii_case("bearer"));
        }
    }

    #[test]
    fn valid_token_responses_parse() -> Result<(), NetError> {
        for sample in samples() {
            let value: Value =
                serde_json::from_slice(&sample).map_err(|e| NetError::protocol(e.to_string()))?;
            TokenFields::parse(&value)?;
        }
        Ok(())
    }

    /// Every truncation, bit flip and number edit (`expires_in` at and
    /// beyond `u64`) of valid token responses returns.
    #[test]
    fn every_mutation_of_valid_token_responses_returns() {
        for sample in samples() {
            for cut in crate::fuzz_support::every_truncation(&sample) {
                parse(cut);
            }
            for flipped in crate::fuzz_support::every_bit_flip(&sample) {
                parse(&flipped);
            }
            for edited in crate::fuzz_support::every_field_edit(&sample, true) {
                parse(&edited);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(1024))]

        #[test]
        fn structurally_mutated_token_responses_never_panic(
            data in crate::fuzz_support::one_mutated_text(samples()),
        ) {
            parse(&data);
        }

        #[test]
        fn arbitrary_bytes_never_panic(data in proptest::collection::vec(any::<u8>(), 0..300)) {
            parse(&data);
        }
    }
}
