//! A mock OpenID Connect identity provider that issues real signed tokens.
//!
//! [`MockIdentityProvider`] serves discovery, JWKS, the token endpoint
//! (authorization code with PKCE S256, refresh token; client
//! authentication `client_secret_basic`, `client_secret_post` or `none`)
//! and UserInfo over TLS from the run-time test PKI. The user's visit to
//! the authorization endpoint is simulated by
//! [`MockIdentityProvider::authorize`], which validates the authorization
//! URL like a real provider and returns the redirect back to the client.
//!
//! ID tokens are signed with EdDSA (Ed25519) or ES256 (P-256) keys
//! generated at start; [`MockIdentityProvider::rotate_keys`] switches to a
//! new key with a new `kid`. [`IdpMisbehaviour`] makes the provider issue
//! the kinds of wrong answers a relying party must refuse.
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
//!     .http_options(idp.client_options())
//!     .discover()
//!     .await?;
//! let (url, pending) = client.authorization_url()?;
//! let redirect = idp.authorize(&url, "alice")?;
//! let tokens = client
//!     .exchange_code(pending, &AuthorizationResponse::from_redirect_url(&redirect)?)
//!     .await?;
//! assert_eq!(tokens.id_token_claims().map(|c| c.subject()), Some("alice"));
//! # Ok(())
//! # }
//! ```

mod keys;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use legalis_crypto::hash::{sha256, sha512};
use legalis_crypto::jwt::{JwsAlgorithm, JwtSigner};
use serde_json::{Value, json};

use self::keys::{IdpKey, signing_input};
use super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use crate::error::NetError;
use crate::http::{Clock, HttpClientOptions, SystemClock};
use crate::oidc::form;

/// Default client id registered with the mock.
pub const DEFAULT_CLIENT_ID: &str = "app";
/// Default client secret registered with the mock.
pub const DEFAULT_CLIENT_SECRET: &str = "mock-client-secret";
/// Default redirect URI registered with the mock.
pub const DEFAULT_REDIRECT_URI: &str = "https://app.example/callback";
/// Lifetime of issued ID and access tokens.
pub const TOKEN_LIFETIME: Duration = Duration::from_secs(600);

/// A wrong answer of the mock provider; it applies until
/// [`MockIdentityProvider::behave`] is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdpMisbehaviour {
    /// Discovery names another issuer.
    DiscoveryIssuer,
    /// The redirect carries an `iss` parameter (RFC 9207) for another
    /// issuer.
    IssuerParameter,
    /// ID token `iss` is another issuer.
    WrongIssuer,
    /// ID token `aud` is another client.
    WrongAudience,
    /// ID token `aud` lists the client and another party, without `azp`.
    ExtraAudienceWithoutAzp,
    /// ID token `azp` names another client.
    WrongAzp,
    /// ID token expired an hour ago.
    Expired,
    /// ID token `iat` is an hour in the future.
    IssuedInFuture,
    /// ID token signature does not verify.
    BadSignature,
    /// ID token signed with a key that is never published.
    UnknownSigningKey,
    /// ID token with `alg: none` and no signature.
    AlgNone,
    /// ID token signed HS256 with a key derived from the client secret (the
    /// secret followed by 32 `#`, to reach the HS256 minimum key length):
    /// the algorithm-confusion attack.
    HmacWithClientSecret,
    /// ID token carries the nonce of the previous authorization.
    ReplayedNonce,
    /// ID token has no nonce.
    MissingNonce,
    /// ID token `at_hash` does not match the access token.
    WrongAtHash,
    /// Token response without an ID token.
    MissingIdToken,
    /// Token response that is not JSON.
    MalformedTokenResponse,
    /// Token endpoint answers `302` to another location.
    TokenEndpointRedirect,
    /// Token endpoint answers this status with an OAuth error body.
    TokenEndpointStatus(u16),
    /// Token endpoint answers correctly after this delay.
    TokenEndpointDelay(Duration),
    /// UserInfo reports another subject.
    UserInfoSubject,
}

#[derive(Debug, Clone)]
struct Registration {
    client_id: String,
    secret: Option<String>,
    method: String,
    redirect_uri: String,
}

#[derive(Debug, Clone)]
struct Grant {
    subject: String,
    nonce: Option<String>,
    challenge: String,
    redirect_uri: String,
    used: bool,
}

struct IdpState {
    issuer: String,
    algorithm: JwsAlgorithm,
    keys: Vec<IdpKey>,
    rogue_key: Option<IdpKey>,
    registration: Registration,
    clock: Arc<dyn Clock>,
    grants: HashMap<String, Grant>,
    refresh_tokens: HashMap<String, String>,
    access_tokens: HashMap<String, String>,
    previous_nonce: Option<String>,
    misbehaviour: Option<IdpMisbehaviour>,
    jwks_fetches: usize,
    token_requests: Vec<RecordedRequest>,
    counter: u64,
    generation: u32,
}

fn lock(state: &Mutex<IdpState>) -> MutexGuard<'_, IdpState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl IdpState {
    fn fresh_token(&mut self, kind: &str) -> String {
        self.counter += 1;
        let mut input = self.issuer.as_bytes().to_vec();
        input.extend_from_slice(kind.as_bytes());
        input.extend_from_slice(&self.counter.to_be_bytes());
        format!(
            "{kind}-{}",
            URL_SAFE_NO_PAD.encode(&sha256(&input).as_bytes()[..18])
        )
    }

    fn now(&self) -> u64 {
        self.clock
            .wall_time()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }

    fn current_key(&self) -> Result<&IdpKey, NetError> {
        self.keys
            .last()
            .ok_or_else(|| NetError::not_configured("mock identity provider signing key"))
    }
}

/// Builder for [`MockIdentityProvider`].
pub struct MockIdentityProviderBuilder {
    algorithm: JwsAlgorithm,
    registration: Registration,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for MockIdentityProviderBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockIdentityProviderBuilder")
            .field("algorithm", &self.algorithm)
            .finish_non_exhaustive()
    }
}

impl MockIdentityProviderBuilder {
    /// Sign ID tokens with `algorithm` ([`JwsAlgorithm::EdDsa`], the
    /// default, or [`JwsAlgorithm::Es256`]).
    pub fn algorithm(mut self, algorithm: JwsAlgorithm) -> Self {
        self.algorithm = algorithm;
        self
    }

    /// Register the client: its id, its secret (`None` for a public
    /// client), its token endpoint authentication method
    /// (`client_secret_basic`, `client_secret_post` or `none`) and its
    /// redirect URI.
    pub fn client(
        mut self,
        client_id: &str,
        secret: Option<&str>,
        method: &str,
        redirect_uri: &str,
    ) -> Self {
        self.registration = Registration {
            client_id: client_id.to_string(),
            secret: secret.map(str::to_string),
            method: method.to_string(),
            redirect_uri: redirect_uri.to_string(),
        };
        self
    }

    /// The clock for `iat`, `exp` and `auth_time` (share it with the
    /// client under test).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Start the provider over TLS.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if the server cannot bind, [`NetError::Crypto`] if
    /// key generation fails.
    pub fn start(self) -> Result<MockIdentityProvider, NetError> {
        let server = MockHttpServer::start_tls()?;
        let issuer = server.base_url();
        let key = IdpKey::generate(self.algorithm, "key-1".to_string())?;
        let rogue = IdpKey::generate(self.algorithm, "rogue".to_string())?;
        let state = Arc::new(Mutex::new(IdpState {
            issuer,
            algorithm: self.algorithm,
            keys: vec![key],
            rogue_key: Some(rogue),
            registration: self.registration,
            clock: self.clock,
            grants: HashMap::new(),
            refresh_tokens: HashMap::new(),
            access_tokens: HashMap::new(),
            previous_nonce: None,
            misbehaviour: None,
            jwks_fetches: 0,
            token_requests: Vec::new(),
            counter: 0,
            generation: 1,
        }));
        let routes: [(&str, &str, Handler); 4] = [
            ("GET", "/.well-known/openid-configuration", discovery),
            ("GET", "/jwks", jwks),
            ("POST", "/token", token),
            ("GET", "/userinfo", userinfo),
        ];
        for (method, path, handler) in routes {
            let shared = Arc::clone(&state);
            server
                .on(method, path)
                .respond_with(move |request| handler(&shared, request));
        }
        Ok(MockIdentityProvider { server, state })
    }
}

type Handler = fn(&Mutex<IdpState>, &RecordedRequest) -> MockResponse;

/// A mock OpenID Connect provider on `https://127.0.0.1:<port>`.
pub struct MockIdentityProvider {
    server: MockHttpServer,
    state: Arc<Mutex<IdpState>>,
}

impl fmt::Debug for MockIdentityProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockIdentityProvider")
            .field("issuer", &self.issuer())
            .finish_non_exhaustive()
    }
}

impl MockIdentityProvider {
    /// A provider with EdDSA keys and the default confidential client
    /// ([`DEFAULT_CLIENT_ID`], [`DEFAULT_CLIENT_SECRET`],
    /// `client_secret_basic`, [`DEFAULT_REDIRECT_URI`]).
    ///
    /// # Errors
    ///
    /// See [`MockIdentityProviderBuilder::start`].
    pub fn start() -> Result<Self, NetError> {
        Self::builder().start()
    }

    /// A builder with the defaults of [`Self::start`].
    pub fn builder() -> MockIdentityProviderBuilder {
        MockIdentityProviderBuilder {
            algorithm: JwsAlgorithm::EdDsa,
            registration: Registration {
                client_id: DEFAULT_CLIENT_ID.to_string(),
                secret: Some(DEFAULT_CLIENT_SECRET.to_string()),
                method: "client_secret_basic".to_string(),
                redirect_uri: DEFAULT_REDIRECT_URI.to_string(),
            },
            clock: Arc::new(SystemClock),
        }
    }

    /// The issuer identifier (`https://127.0.0.1:<port>`).
    pub fn issuer(&self) -> String {
        lock(&self.state).issuer.clone()
    }

    /// The registered client secret.
    pub fn client_secret(&self) -> Option<String> {
        lock(&self.state).registration.secret.clone()
    }

    /// The registered redirect URI.
    pub fn redirect_uri(&self) -> String {
        lock(&self.state).registration.redirect_uri.clone()
    }

    /// HTTP options trusting the provider's test CA (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Simulate the user `subject` logging in at the authorization URL the
    /// client built: the request is validated like a real provider would
    /// (client, redirect URI, `response_type=code`, `openid` scope,
    /// `state`, `nonce`, PKCE S256) and the redirect back to the client is
    /// returned.
    ///
    /// # Errors
    ///
    /// [`NetError::InvalidRequest`] when the authorization request is
    /// invalid.
    pub fn authorize(&self, authorization_url: &str, subject: &str) -> Result<String, NetError> {
        let mut state = lock(&self.state);
        let reject = |reason: &str| NetError::invalid_request(format!("mock IdP: {reason}"));
        let expected_prefix = format!("{}/authorize?", state.issuer);
        let query = authorization_url
            .strip_prefix(&expected_prefix)
            .ok_or_else(|| reject("not this provider's authorization endpoint"))?;
        let params: HashMap<String, String> = form::decode(query).into_iter().collect();
        let get = |name: &str| params.get(name).cloned();
        let registration = state.registration.clone();
        if get("client_id").as_deref() != Some(registration.client_id.as_str()) {
            return Err(reject("unknown client_id"));
        }
        if get("redirect_uri").as_deref() != Some(registration.redirect_uri.as_str()) {
            return Err(reject("redirect_uri is not registered"));
        }
        if get("response_type").as_deref() != Some("code") {
            return Err(reject("response_type must be code"));
        }
        if !get("scope").is_some_and(|s| s.split(' ').any(|v| v == "openid")) {
            return Err(reject("scope must include openid"));
        }
        let client_state = get("state").ok_or_else(|| reject("state is required"))?;
        let nonce = get("nonce");
        if nonce.is_none() {
            return Err(reject("nonce is required"));
        }
        if get("code_challenge_method").as_deref() != Some("S256") {
            return Err(reject("PKCE S256 is required"));
        }
        let challenge = get("code_challenge").ok_or_else(|| reject("code_challenge missing"))?;
        let code = state.fresh_token("code");
        state.grants.insert(
            code.clone(),
            Grant {
                subject: subject.to_string(),
                nonce,
                challenge,
                redirect_uri: registration.redirect_uri.clone(),
                used: false,
            },
        );
        let iss = if state.misbehaviour == Some(IdpMisbehaviour::IssuerParameter) {
            format!("{}/elsewhere", state.issuer)
        } else {
            state.issuer.clone()
        };
        Ok(format!(
            "{}?{}",
            registration.redirect_uri,
            form::encode(&[
                ("code", code.as_str()),
                ("state", client_state.as_str()),
                ("iss", iss.as_str()),
            ])
        ))
    }

    /// Misbehave as described until [`Self::behave`].
    pub fn misbehave(&self, misbehaviour: IdpMisbehaviour) {
        lock(&self.state).misbehaviour = Some(misbehaviour);
    }

    /// Behave correctly again.
    pub fn behave(&self) {
        lock(&self.state).misbehaviour = None;
    }

    /// Replace the signing key by a new one with a new `kid`; the JWKS
    /// publishes only the new key from now on.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the new key cannot be generated; the old key
    /// then stays in use.
    pub fn rotate_keys(&self) -> Result<(), NetError> {
        let mut state = lock(&self.state);
        let kid = format!("key-{}", state.generation + 1);
        let key = IdpKey::generate(state.algorithm, kid)?;
        state.generation += 1;
        state.keys = vec![key];
        Ok(())
    }

    /// How many times the JWKS was fetched.
    pub fn jwks_fetches(&self) -> usize {
        lock(&self.state).jwks_fetches
    }

    /// The requests received by the token endpoint.
    pub fn token_requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state).token_requests.clone()
    }
}

fn json_response(status: u16, value: &Value) -> MockResponse {
    MockResponse::json(status, value).header("cache-control", "no-store")
}

fn oauth_error(status: u16, error: &str, description: &str) -> MockResponse {
    json_response(
        status,
        &json!({"error": error, "error_description": description}),
    )
}

fn discovery(state: &Mutex<IdpState>, _request: &RecordedRequest) -> MockResponse {
    let state = lock(state);
    let issuer = &state.issuer;
    let advertised = if state.misbehaviour == Some(IdpMisbehaviour::DiscoveryIssuer) {
        format!("{issuer}/other")
    } else {
        issuer.clone()
    };
    json_response(
        200,
        &json!({
            "issuer": advertised,
            "authorization_endpoint": format!("{issuer}/authorize"),
            "token_endpoint": format!("{issuer}/token"),
            "jwks_uri": format!("{issuer}/jwks"),
            "userinfo_endpoint": format!("{issuer}/userinfo"),
            "end_session_endpoint": format!("{issuer}/logout"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": [state.algorithm.name()],
            "code_challenge_methods_supported": ["S256"],
            "token_endpoint_auth_methods_supported":
                ["client_secret_basic", "client_secret_post", "none"],
        }),
    )
}

fn jwks(state: &Mutex<IdpState>, _request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    state.jwks_fetches += 1;
    let keys: Vec<Value> = state.keys.iter().map(IdpKey::jwk).collect();
    json_response(200, &json!({ "keys": keys }))
}

fn authenticate_client(
    registration: &Registration,
    request: &RecordedRequest,
    params: &HashMap<String, String>,
) -> Result<(), MockResponse> {
    let denied = || oauth_error(401, "invalid_client", "client authentication failed");
    let header = request.header("authorization");
    match registration.method.as_str() {
        "client_secret_basic" => {
            let encoded = header
                .and_then(|h| h.strip_prefix("Basic "))
                .ok_or_else(denied)?;
            let decoded = STANDARD.decode(encoded).map_err(|_| denied())?;
            let text = String::from_utf8(decoded).map_err(|_| denied())?;
            let (id, secret) = text.split_once(':').ok_or_else(denied)?;
            let id = form::decode_component(id);
            let secret = form::decode_component(secret);
            if params.contains_key("client_secret")
                || id != registration.client_id
                || Some(secret) != registration.secret
            {
                return Err(denied());
            }
        }
        "client_secret_post" => {
            if header.is_some()
                || params.get("client_id") != Some(&registration.client_id)
                || params.get("client_secret") != registration.secret.as_ref()
            {
                return Err(denied());
            }
        }
        _ => {
            if header.is_some()
                || params.contains_key("client_secret")
                || params.get("client_id") != Some(&registration.client_id)
            {
                return Err(denied());
            }
        }
    }
    Ok(())
}

fn token(state: &Mutex<IdpState>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    state.token_requests.push(request.clone());
    let delay = match state.misbehaviour {
        Some(IdpMisbehaviour::TokenEndpointStatus(status)) => {
            return oauth_error(status, "temporarily_unavailable", "try again later");
        }
        Some(IdpMisbehaviour::TokenEndpointRedirect) => {
            return MockResponse::new(302).header("location", &format!("{}/token2", state.issuer));
        }
        Some(IdpMisbehaviour::MalformedTokenResponse) => {
            return MockResponse::new(200)
                .header("content-type", "application/json")
                .body("{\"access_token\": ");
        }
        Some(IdpMisbehaviour::TokenEndpointDelay(delay)) => delay,
        _ => Duration::ZERO,
    };
    let params: HashMap<String, String> = form::decode(&request.body_text()).into_iter().collect();
    let registration = state.registration.clone();
    if let Err(response) = authenticate_client(&registration, request, &params) {
        return response;
    }
    let response = match params.get("grant_type").map(String::as_str) {
        Some("authorization_code") => code_grant(&mut state, &params),
        Some("refresh_token") => refresh_grant(&mut state, &params),
        _ => Err(oauth_error(
            400,
            "unsupported_grant_type",
            "grant type not supported",
        )),
    };
    match response {
        Ok(value) => json_response(200, &value).delay(delay),
        Err(error) => error,
    }
}

fn code_grant(
    state: &mut IdpState,
    params: &HashMap<String, String>,
) -> Result<Value, MockResponse> {
    let invalid = |d: &str| oauth_error(400, "invalid_grant", d);
    let code = params.get("code").ok_or_else(|| invalid("code missing"))?;
    let grant = state
        .grants
        .get_mut(code)
        .ok_or_else(|| invalid("unknown code"))?;
    if grant.used {
        return Err(invalid("code already used"));
    }
    grant.used = true;
    let grant = grant.clone();
    if params.get("redirect_uri") != Some(&grant.redirect_uri) {
        return Err(invalid("redirect_uri mismatch"));
    }
    let verifier = params
        .get("code_verifier")
        .ok_or_else(|| invalid("code_verifier missing"))?;
    let challenge = URL_SAFE_NO_PAD.encode(sha256(verifier.as_bytes()).as_bytes());
    if challenge != grant.challenge {
        return Err(invalid("PKCE verification failed"));
    }
    let replayed = state.previous_nonce.clone();
    state.previous_nonce = grant.nonce.clone();
    let nonce = match state.misbehaviour {
        Some(IdpMisbehaviour::ReplayedNonce) => replayed,
        Some(IdpMisbehaviour::MissingNonce) => None,
        _ => grant.nonce.clone(),
    };
    issue_tokens(state, &grant.subject, nonce)
}

fn refresh_grant(
    state: &mut IdpState,
    params: &HashMap<String, String>,
) -> Result<Value, MockResponse> {
    let presented = params
        .get("refresh_token")
        .ok_or_else(|| oauth_error(400, "invalid_request", "refresh_token missing"))?;
    let subject = state
        .refresh_tokens
        .remove(presented)
        .ok_or_else(|| oauth_error(400, "invalid_grant", "unknown refresh token"))?;
    issue_tokens(state, &subject, None)
}

fn issue_tokens(
    state: &mut IdpState,
    subject: &str,
    nonce: Option<String>,
) -> Result<Value, MockResponse> {
    let server_error = |e: NetError| oauth_error(500, "server_error", &e.to_string());
    let access = state.fresh_token("at");
    let refresh = state.fresh_token("rt");
    state
        .access_tokens
        .insert(access.clone(), subject.to_string());
    state
        .refresh_tokens
        .insert(refresh.clone(), subject.to_string());
    let misbehaviour = state.misbehaviour;
    let mut response = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": TOKEN_LIFETIME.as_secs(),
        "refresh_token": refresh,
        "scope": "openid email",
    });
    if misbehaviour != Some(IdpMisbehaviour::MissingIdToken) {
        let id_token = id_token(state, subject, nonce, &access).map_err(server_error)?;
        response["id_token"] = Value::String(id_token);
    }
    Ok(response)
}

fn at_hash(alg: JwsAlgorithm, access_token: &str) -> String {
    match alg {
        JwsAlgorithm::EdDsa => {
            URL_SAFE_NO_PAD.encode(&sha512(access_token.as_bytes()).as_bytes()[..32])
        }
        _ => URL_SAFE_NO_PAD.encode(&sha256(access_token.as_bytes()).as_bytes()[..16]),
    }
}

fn id_token(
    state: &IdpState,
    subject: &str,
    nonce: Option<String>,
    access_token: &str,
) -> Result<String, NetError> {
    use IdpMisbehaviour as M;
    let now = state.now();
    let lifetime = TOKEN_LIFETIME.as_secs();
    let client = &state.registration.client_id;
    let mut claims = json!({
        "iss": state.issuer,
        "sub": subject,
        "aud": client,
        "iat": now,
        "exp": now + lifetime,
        "auth_time": now,
        "at_hash": at_hash(state.algorithm, access_token),
    });
    if let Some(nonce) = nonce {
        claims["nonce"] = Value::String(nonce);
    }
    let misbehaviour = state.misbehaviour;
    match misbehaviour {
        Some(M::WrongIssuer) => claims["iss"] = json!(format!("{}/evil", state.issuer)),
        Some(M::WrongAudience) => claims["aud"] = json!("someone-else"),
        Some(M::ExtraAudienceWithoutAzp) => claims["aud"] = json!([client, "someone-else"]),
        Some(M::WrongAzp) => claims["azp"] = json!("someone-else"),
        Some(M::Expired) => {
            claims["iat"] = json!(now.saturating_sub(7200));
            claims["exp"] = json!(now.saturating_sub(3600));
        }
        Some(M::IssuedInFuture) => {
            claims["iat"] = json!(now + 3600);
            claims["exp"] = json!(now + 3600 + lifetime);
        }
        Some(M::WrongAtHash) => claims["at_hash"] = json!(at_hash(state.algorithm, "other")),
        _ => {}
    }
    match misbehaviour {
        Some(M::AlgNone) => {
            let input = signing_input(&json!({"alg": "none", "typ": "JWT"}), &claims)?;
            Ok(format!("{input}."))
        }
        Some(M::HmacWithClientSecret) => {
            let secret = state.registration.secret.clone().unwrap_or_default();
            let padded = format!("{secret}{}", "#".repeat(32));
            JwtSigner::hs256(padded.as_bytes())
                .and_then(|s| s.sign(&claims))
                .map_err(|e| NetError::Crypto {
                    reason: format!("mock HS256: {e}"),
                })
        }
        Some(M::UnknownSigningKey) => state
            .rogue_key
            .as_ref()
            .ok_or_else(|| NetError::not_configured("rogue key"))?
            .sign(&claims),
        Some(M::BadSignature) => {
            let token = state.current_key()?.sign(&claims)?;
            // Flip one bit of the first signature byte: still valid
            // base64url and the right length, but a wrong signature.
            let dot = token.rfind('.').map_or(0, |i| i + 1);
            let mut bytes = token.into_bytes();
            if let Some(byte) = bytes.get_mut(dot) {
                *byte = if *byte == b'A' { b'B' } else { b'A' };
            }
            String::from_utf8(bytes).map_err(|_| NetError::not_configured("token text"))
        }
        _ => state.current_key()?.sign(&claims),
    }
}

fn userinfo(state: &Mutex<IdpState>, request: &RecordedRequest) -> MockResponse {
    let state = lock(state);
    let subject = request
        .header("authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .and_then(|token| state.access_tokens.get(token));
    let Some(subject) = subject else {
        return MockResponse::new(401).header("www-authenticate", "Bearer error=\"invalid_token\"");
    };
    let shown = if state.misbehaviour == Some(IdpMisbehaviour::UserInfoSubject) {
        "mallory".to_string()
    } else {
        subject.clone()
    };
    json_response(
        200,
        &json!({"sub": shown, "email": format!("{subject}@idp.example"), "email_verified": true}),
    )
}
