//! OAuth2 authorization-code flow of `OAuth2Manager` against an in-process
//! mock authorization server on 127.0.0.1 (plain HTTP).
//!
//! Every client is built with proxies disabled, and every network step is
//! bounded by [`DEADLINE`].

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Form, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use legalis_api::oauth2_provider::{OAuth2Config, OAuth2Manager, OAuth2Provider};
use serde_json::json;

const DEADLINE: Duration = Duration::from_secs(10);
const ACCESS_TOKEN: &str = "mock-access-token-123";

/// What the mock server saw.
#[derive(Default)]
struct Seen {
    token_forms: Vec<HashMap<String, String>>,
    token_auth: Vec<Option<String>>,
    userinfo_auth: Vec<Option<String>>,
    redirect_target_hits: usize,
}

type Shared = Arc<Mutex<Seen>>;

fn record<T>(seen: &Shared, f: impl FnOnce(&mut Seen) -> T) -> T {
    let mut guard = seen.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    f(&mut guard)
}

fn authorization(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

async fn token_ok(
    State(seen): State<Shared>,
    headers: HeaderMap,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    record(&seen, |s| {
        s.token_forms.push(form);
        s.token_auth.push(authorization(&headers));
    });
    Json(json!({
        "access_token": ACCESS_TOKEN,
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": "openid profile email"
    }))
    .into_response()
}

async fn token_bad_request(
    State(seen): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    record(&seen, |s| s.token_forms.push(form));
    (
        StatusCode::BAD_REQUEST,
        Json(json!({
            "error": "invalid_grant",
            "error_description": "authorization code expired"
        })),
    )
        .into_response()
}

async fn token_redirect(
    State(seen): State<Shared>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    record(&seen, |s| s.token_forms.push(form));
    (StatusCode::FOUND, [(header::LOCATION, "/elsewhere")]).into_response()
}

async fn elsewhere(State(seen): State<Shared>) -> Response {
    record(&seen, |s| s.redirect_target_hits += 1);
    Json(json!({"access_token": "stolen", "token_type": "Bearer"})).into_response()
}

async fn userinfo(State(seen): State<Shared>, headers: HeaderMap) -> Response {
    let auth = authorization(&headers);
    record(&seen, |s| s.userinfo_auth.push(auth.clone()));
    if auth.as_deref() != Some(&format!("Bearer {ACCESS_TOKEN}")) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    Json(json!({
        "sub": "user-42",
        "email": "alice@example.test",
        "name": "Alice Example",
        "preferred_username": "alice",
        "email_verified": true
    }))
    .into_response()
}

async fn userinfo_redirect() -> Response {
    (
        StatusCode::TEMPORARY_REDIRECT,
        [(header::LOCATION, "/userinfo")],
    )
        .into_response()
}

struct MockServer {
    addr: SocketAddr,
    seen: Shared,
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
}

impl MockServer {
    async fn start() -> Self {
        let seen: Shared = Arc::default();
        let app = Router::new()
            .route("/token", post(token_ok))
            .route("/token-400", post(token_bad_request))
            .route("/token-redirect", post(token_redirect))
            .route("/elsewhere", get(elsewhere).post(elsewhere))
            .route("/userinfo", get(userinfo))
            .route("/userinfo-redirect", get(userinfo_redirect))
            .with_state(Arc::clone(&seen));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap_or_else(|e| panic!("bind 127.0.0.1:0: {e}"));
        let addr = listener
            .local_addr()
            .unwrap_or_else(|e| panic!("local_addr: {e}"));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = rx.await;
                })
                .await;
        });
        Self {
            addr,
            seen,
            shutdown: Some(tx),
        }
    }

    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn config(&self, token_path: &str, userinfo_path: &str) -> OAuth2Config {
        OAuth2Config {
            provider: OAuth2Provider::Generic,
            client_id: "legalis-client".to_string(),
            client_secret: "s3cret".to_string(),
            auth_url: self.url("/authorize"),
            token_url: self.url(token_path),
            redirect_url: "http://127.0.0.1:1/callback".to_string(),
            scopes: vec!["openid".to_string(), "profile".to_string()],
            userinfo_url: Some(self.url(userinfo_path)),
            use_pkce: true,
        }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
    }
}

/// A manager whose HTTP client connects directly (no environment proxies).
fn manager(config: OAuth2Config) -> OAuth2Manager {
    let options = legalis_net::HttpClientOptions::new()
        .no_proxy()
        .timeout(DEADLINE)
        .connect_timeout(DEADLINE);
    OAuth2Manager::with_http_options(config, options)
        .unwrap_or_else(|e| panic!("manager must build: {e}"))
}

/// Run the authorize step to register a CSRF state, then exchange `code`.
async fn exchange(manager: &OAuth2Manager, code: &str) -> Result<(String, String), String> {
    let (url, csrf) = manager
        .authorize_url(Some("/after-login".to_string()))
        .await;
    assert!(
        url.contains("code_challenge="),
        "PKCE challenge expected in {url}"
    );
    let result = tokio::time::timeout(DEADLINE, manager.exchange_code(code.to_string(), csrf))
        .await
        .unwrap_or_else(|_| panic!("exchange_code timed out"));
    result.map(|(token, info)| (token, info.sub.unwrap_or_default()))
}

#[tokio::test]
async fn authorization_code_exchange_parses_token_and_fetches_user_info() {
    let server = MockServer::start().await;
    let manager = manager(server.config("/token", "/userinfo"));

    let (url, csrf) = manager.authorize_url(None).await;
    let result = tokio::time::timeout(
        DEADLINE,
        manager.exchange_code("good-code".to_string(), csrf.clone()),
    )
    .await
    .unwrap_or_else(|_| panic!("exchange_code timed out"));
    let (token, info) = result.unwrap_or_else(|e| panic!("exchange must succeed: {e}"));

    assert_eq!(token, ACCESS_TOKEN);
    assert_eq!(info.sub.as_deref(), Some("user-42"));
    assert_eq!(info.email.as_deref(), Some("alice@example.test"));
    assert_eq!(info.name.as_deref(), Some("Alice Example"));
    assert_eq!(info.preferred_username.as_deref(), Some("alice"));
    assert_eq!(info.email_verified, Some(true));
    assert!(
        url.contains(&format!("state={csrf}")),
        "state missing in {url}"
    );

    let (forms, token_auth, userinfo_auth) = record(&server.seen, |s| {
        (
            s.token_forms.clone(),
            s.token_auth.clone(),
            s.userinfo_auth.clone(),
        )
    });
    assert_eq!(forms.len(), 1);
    let form = &forms[0];
    assert_eq!(
        form.get("grant_type").map(String::as_str),
        Some("authorization_code")
    );
    assert_eq!(form.get("code").map(String::as_str), Some("good-code"));
    assert_eq!(
        form.get("redirect_uri").map(String::as_str),
        Some("http://127.0.0.1:1/callback")
    );
    let verifier = form.get("code_verifier").map(String::len).unwrap_or(0);
    assert!(verifier >= 43, "PKCE code_verifier must be sent");
    // Client credentials go in an HTTP Basic header (oauth2's default).
    assert!(
        token_auth
            .first()
            .and_then(|a| a.as_deref())
            .is_some_and(|a| a.starts_with("Basic ")),
        "expected Basic client authentication, got {token_auth:?}"
    );
    assert_eq!(
        userinfo_auth,
        vec![Some(format!("Bearer {ACCESS_TOKEN}"))],
        "user-info must be fetched once with the bearer token"
    );
}

#[tokio::test]
async fn token_endpoint_400_is_reported_as_error() {
    let server = MockServer::start().await;
    let manager = manager(server.config("/token-400", "/userinfo"));
    let err = exchange(&manager, "expired-code")
        .await
        .err()
        .unwrap_or_else(|| panic!("a 400 token response must be an error"));
    assert!(err.contains("Token exchange failed"), "{err}");
    assert!(err.contains("invalid_grant"), "{err}");
    assert!(record(&server.seen, |s| s.userinfo_auth.is_empty()));
}

#[tokio::test]
async fn token_endpoint_redirect_is_reported_as_error_and_not_followed() {
    let server = MockServer::start().await;
    let manager = manager(server.config("/token-redirect", "/userinfo"));
    let err = exchange(&manager, "some-code")
        .await
        .err()
        .unwrap_or_else(|| panic!("a redirect from the token endpoint must be an error"));
    assert!(err.contains("Token exchange failed"), "{err}");
    assert!(err.contains("redirect"), "{err}");
    let (hits, token_calls) = record(&server.seen, |s| {
        (s.redirect_target_hits, s.token_forms.len())
    });
    assert_eq!(hits, 0, "the redirect must not be followed");
    assert_eq!(token_calls, 1);
}

#[tokio::test]
async fn user_info_redirect_is_reported_as_error_and_not_followed() {
    let server = MockServer::start().await;
    let manager = manager(server.config("/token", "/userinfo-redirect"));
    let err = exchange(&manager, "good-code")
        .await
        .err()
        .unwrap_or_else(|| panic!("a redirect from the user-info endpoint must be an error"));
    assert!(err.contains("UserInfo request failed"), "{err}");
    assert!(record(&server.seen, |s| s.userinfo_auth.is_empty()));
}

#[tokio::test]
async fn user_info_rejection_is_reported_as_error() {
    let server = MockServer::start().await;
    // The token exchange succeeds; the user-info URL points at a route the
    // mock server does not have, so it answers 404.
    let mut config = server.config("/token", "/userinfo");
    config.userinfo_url = Some(server.url("/elsewhere-missing"));
    let manager = manager(config);
    let err = exchange(&manager, "good-code")
        .await
        .err()
        .unwrap_or_else(|| panic!("a 404 user-info response must be an error"));
    assert!(err.contains("UserInfo request failed"), "{err}");
    assert!(err.contains("404"), "{err}");
}

#[tokio::test]
async fn unknown_csrf_state_is_rejected_without_network_access() {
    let server = MockServer::start().await;
    let manager = manager(server.config("/token", "/userinfo"));
    let result = manager
        .exchange_code("code".to_string(), "never-issued".to_string())
        .await;
    assert!(result.is_err());
    assert!(record(&server.seen, |s| s.token_forms.is_empty()));
}

#[tokio::test]
async fn default_constructor_builds_without_a_process_crypto_provider() {
    // `new` must build its client from legalis-net (which carries its own
    // Pure Rust provider) instead of panicking in reqwest.
    let server = MockServer::start().await;
    let manager = OAuth2Manager::new(server.config("/token", "/userinfo"));
    assert!(manager.is_ok(), "new must build its HTTP client");
}
