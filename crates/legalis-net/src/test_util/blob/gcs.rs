//! A mock Google Cloud Storage endpoint (JSON API v1) with its own OAuth
//! 2.0 token endpoint.
//!
//! The token endpoint accepts only RFC 7523 JWT-bearer grants whose RS256
//! assertion verifies under the mock service account's public key and
//! whose claims are right (issuer, audience, scope, a lifetime of at most
//! one hour that includes the present). Storage requests need a bearer
//! token the mock issued and has not revoked.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use legalis_crypto::external::{
    ExternalDigest, ExternalKeyPolicy, ExternalPublicKey, ExternalScheme,
};
use rcgen::PublicKeyData as _;
use serde_json::json;

use super::super::http_server::{MockHttpServer, MockResponse, RecordedRequest};
use super::{percent_decode, query_map, sha256_hex};
use crate::error::NetError;
use crate::http::HttpClientOptions;

/// The service account's e-mail address.
pub const CLIENT_EMAIL: &str = "mock-writer@mock-project.iam.gserviceaccount.com";
const SCOPE: &str = "https://www.googleapis.com/auth/devstorage.read_write";
const GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:jwt-bearer";
/// Accepted clock difference for assertion times, in seconds.
const SKEW: u64 = 300;

/// A failure the mock produces until cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GcsFault {
    /// Answer every storage request (not the token endpoint) with this
    /// status and an error document.
    Status(u16),
    /// Answer object metadata without `size`.
    MissingSize,
    /// The token endpoint refuses every grant (`400 invalid_grant`).
    RefuseGrants,
}

#[derive(Debug, Default)]
struct GcsState {
    objects: BTreeMap<String, (Vec<u8>, u64)>,
    sessions: BTreeMap<u64, (String, Vec<u8>)>,
    tokens: BTreeSet<String>,
    issued: usize,
    next_id: u64,
    generation: u64,
    page_size: usize,
    fault: Option<GcsFault>,
    rejected_assertions: Vec<String>,
}

struct Identity {
    bucket: String,
    token_uri: String,
    verifier: ExternalPublicKey,
    base_url: String,
}

fn lock(state: &Mutex<GcsState>) -> MutexGuard<'_, GcsState> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn gcs_error(status: u16, reason: &str, message: &str) -> MockResponse {
    MockResponse::json(
        status,
        &json!({
            "error": {
                "code": status,
                "message": message,
                "errors": [{ "reason": reason, "message": message }],
            }
        }),
    )
}

/// A mock Google Cloud Storage bucket on `http://127.0.0.1:<port>`, with a
/// service account (a run-time RSA-2048 key) and a token endpoint at
/// `/token`.
///
/// Implements media uploads (with `ifGenerationMatch=0`), resumable
/// uploads, object reads (with `Range`), object metadata, deletion and
/// listing with page tokens.
///
/// ```no_run
/// # fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::test_util::blob::MockGcs;
///
/// let gcs = MockGcs::start("evidence")?;
/// assert!(gcs.service_account_json().contains("client_email"));
/// assert_eq!(gcs.object("missing"), None);
/// # Ok(())
/// # }
/// ```
pub struct MockGcs {
    server: MockHttpServer,
    state: Arc<Mutex<GcsState>>,
    service_account_json: String,
}

impl fmt::Debug for MockGcs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockGcs")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

impl MockGcs {
    /// Start a store with one bucket. Generating the RSA key takes a few
    /// seconds in unoptimized builds.
    ///
    /// # Errors
    ///
    /// [`NetError::Crypto`] if the key cannot be generated;
    /// [`NetError::Io`] if the server cannot bind.
    pub fn start(bucket: &str) -> Result<Self, NetError> {
        let key_error = |e: &dyn fmt::Display| NetError::Crypto {
            reason: format!("mock GCS service account key: {e}"),
        };
        let key = oxitls_rcgen::OxiRsa2048Key::generate().map_err(|e| key_error(&e))?;
        let verifier =
            ExternalPublicKey::rsa_from_pkcs1_der(key.der_bytes()).map_err(|e| key_error(&e))?;
        let pem = pem_wrap("PRIVATE KEY", key.pkcs8_der());
        let server = MockHttpServer::start()?;
        let base_url = server.base_url();
        let token_uri = format!("{base_url}/token");
        let service_account_json = json!({
            "type": "service_account",
            "project_id": "mock-project",
            "private_key_id": "mock-key-1",
            "private_key": pem,
            "client_email": CLIENT_EMAIL,
            "token_uri": token_uri,
        })
        .to_string();
        let state = Arc::new(Mutex::new(GcsState {
            page_size: 1000,
            ..GcsState::default()
        }));
        let identity = Arc::new(Identity {
            bucket: bucket.to_string(),
            token_uri,
            verifier,
            base_url,
        });
        for method in ["GET", "PUT", "POST", "DELETE"] {
            let shared = Arc::clone(&state);
            let identity = Arc::clone(&identity);
            server
                .on_prefix(method, "/")
                .respond_with(move |request| handle(&shared, &identity, request));
        }
        Ok(Self {
            server,
            state,
            service_account_json,
        })
    }

    /// The storage endpoint URL.
    pub fn endpoint(&self) -> String {
        self.server.base_url()
    }

    /// The service-account key file (JSON) whose `token_uri` is this
    /// mock's token endpoint.
    pub fn service_account_json(&self) -> String {
        self.service_account_json.clone()
    }

    /// Client options for this server (proxies off).
    pub fn client_options(&self) -> HttpClientOptions {
        self.server.client_options()
    }

    /// Objects per listing page (default 1000).
    pub fn set_page_size(&self, size: usize) {
        lock(&self.state).page_size = size.max(1);
    }

    /// Fail as described until [`Self::clear_fault`].
    pub fn set_fault(&self, fault: GcsFault) {
        lock(&self.state).fault = Some(fault);
    }

    /// Answer normally again.
    pub fn clear_fault(&self) {
        lock(&self.state).fault = None;
    }

    /// Invalidate every token issued so far (the next storage request with
    /// one is answered `401`).
    pub fn revoke_tokens(&self) {
        lock(&self.state).tokens.clear();
    }

    /// How many tokens the token endpoint issued.
    pub fn issued_tokens(&self) -> usize {
        lock(&self.state).issued
    }

    /// Why the token endpoint refused assertions, in order.
    pub fn rejected_assertions(&self) -> Vec<String> {
        lock(&self.state).rejected_assertions.clone()
    }

    /// The stored bytes of object `name`.
    pub fn object(&self, name: &str) -> Option<Vec<u8>> {
        lock(&self.state).objects.get(name).map(|(b, _)| b.clone())
    }

    /// Every request received.
    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.server.requests()
    }
}

fn pem_wrap(label: &str, der: &[u8]) -> String {
    let encoded = STANDARD.encode(der);
    let mut pem = format!("-----BEGIN {label}-----\n");
    for line in encoded.as_bytes().chunks(64) {
        pem.push_str(&String::from_utf8_lossy(line));
        pem.push('\n');
    }
    pem.push_str(&format!("-----END {label}-----\n"));
    pem
}

fn handle(state: &Mutex<GcsState>, identity: &Identity, request: &RecordedRequest) -> MockResponse {
    if request.path() == "/token" && request.method() == "POST" {
        return token(state, identity, request);
    }
    let mut state = lock(state);
    let authorized = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .is_some_and(|token| state.tokens.contains(token));
    if !authorized {
        return gcs_error(401, "authError", "Invalid Credentials");
    }
    if let Some(GcsFault::Status(status)) = state.fault {
        return gcs_error(status, "backendError", "injected failure");
    }
    let query = query_map(request.query());
    let objects_path = format!("/storage/v1/b/{}/o", identity.bucket);
    let upload_path = format!("/upload/storage/v1/b/{}/o", identity.bucket);
    let path = request.path();
    if path == upload_path {
        return upload(&mut state, identity, request, &query);
    }
    if path == objects_path && request.method() == "GET" {
        return list(&state, &query);
    }
    match path.strip_prefix(&format!("{objects_path}/")) {
        Some(encoded) if !encoded.is_empty() => {
            object(&mut state, request, &percent_decode(encoded), &query)
        }
        _ => gcs_error(404, "notFound", "Not Found"),
    }
}

fn token(state: &Mutex<GcsState>, identity: &Identity, request: &RecordedRequest) -> MockResponse {
    let form = query_map(Some(&request.body_text()));
    let mut state = lock(state);
    let refuse = |state: &mut GcsState, why: &str| {
        state.rejected_assertions.push(why.to_string());
        MockResponse::json(
            400,
            &json!({ "error": "invalid_grant", "error_description": why }),
        )
    };
    if state.fault == Some(GcsFault::RefuseGrants) {
        return refuse(&mut state, "grants refused by the test");
    }
    if form.get("grant_type").map(String::as_str) != Some(GRANT_TYPE) {
        return refuse(&mut state, "wrong grant_type");
    }
    let Some(assertion) = form.get("assertion") else {
        return refuse(&mut state, "no assertion");
    };
    let parts: Vec<&str> = assertion.split('.').collect();
    let [header, claims, signature] = parts.as_slice() else {
        return refuse(&mut state, "not a compact JWS");
    };
    let decode = |part: &str| URL_SAFE_NO_PAD.decode(part).ok();
    let header: Option<serde_json::Value> =
        decode(header).and_then(|b| serde_json::from_slice(&b).ok());
    if header
        .as_ref()
        .and_then(|h| h.get("alg"))
        .and_then(|a| a.as_str())
        != Some("RS256")
    {
        return refuse(&mut state, "alg is not RS256");
    }
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let verified = decode(signature).is_some_and(|sig| {
        identity
            .verifier
            .verify(
                &ExternalKeyPolicy::default(),
                &ExternalScheme::rsa_pkcs1v15(ExternalDigest::Sha256),
                signing_input.as_bytes(),
                &sig,
            )
            .is_ok()
    });
    if !verified {
        return refuse(&mut state, "bad signature");
    }
    let Some(claims) =
        decode(claims).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    else {
        return refuse(&mut state, "claims are not JSON");
    };
    let text = |name: &str| {
        claims
            .get(name)
            .and_then(|v| v.as_str())
            .map(str::to_string)
    };
    let number = |name: &str| claims.get(name).and_then(serde_json::Value::as_u64);
    if text("iss").as_deref() != Some(CLIENT_EMAIL) {
        return refuse(&mut state, "wrong iss");
    }
    if text("aud").as_deref() != Some(identity.token_uri.as_str()) {
        return refuse(&mut state, "wrong aud");
    }
    if text("scope").as_deref() != Some(SCOPE) {
        return refuse(&mut state, "wrong scope");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    match (number("iat"), number("exp")) {
        (Some(iat), Some(exp))
            if iat <= now + SKEW && exp + SKEW >= now && exp > iat && exp - iat <= 3600 => {}
        _ => return refuse(&mut state, "bad iat / exp"),
    }
    state.issued += 1;
    let token = format!(
        "ya29.mock-{}-{}",
        state.issued,
        &sha256_hex(assertion.as_bytes())[..8]
    );
    state.tokens.insert(token.clone());
    MockResponse::json(
        200,
        &json!({ "access_token": token, "expires_in": 3599, "token_type": "Bearer" }),
    )
}

fn resource(name: &str, body: &[u8], generation: u64, with_size: bool) -> serde_json::Value {
    let mut value = json!({
        "kind": "storage#object",
        "name": name,
        "contentType": "application/octet-stream",
        "etag": format!("C{}", &sha256_hex(body)[..12]),
        "generation": generation.to_string(),
        "updated": "2026-01-01T00:00:00.000Z",
    });
    if with_size && let Some(map) = value.as_object_mut() {
        map.insert("size".to_string(), json!(body.len().to_string()));
    }
    value
}

fn upload(
    state: &mut GcsState,
    identity: &Identity,
    request: &RecordedRequest,
    query: &BTreeMap<String, String>,
) -> MockResponse {
    match (
        request.method(),
        query.get("uploadType").map(String::as_str),
    ) {
        ("POST", Some("media")) => {
            let Some(name) = query.get("name") else {
                return gcs_error(400, "required", "name is required");
            };
            if query.get("ifGenerationMatch").map(String::as_str) == Some("0")
                && state.objects.contains_key(name)
            {
                return gcs_error(412, "conditionNotMet", "Precondition Failed");
            }
            state.generation += 1;
            let generation = state.generation;
            state
                .objects
                .insert(name.clone(), (request.body().to_vec(), generation));
            MockResponse::json(200, &resource(name, request.body(), generation, true))
        }
        ("POST", Some("resumable")) => {
            let Some(name) = query.get("name") else {
                return gcs_error(400, "required", "name is required");
            };
            state.next_id += 1;
            let id = state.next_id;
            state.sessions.insert(id, (name.clone(), Vec::new()));
            MockResponse::new(200).header(
                "location",
                &format!(
                    "{}/upload/storage/v1/b/{}/o?uploadType=resumable&upload_id=s{id}",
                    identity.base_url, identity.bucket
                ),
            )
        }
        (method @ ("PUT" | "DELETE"), Some("resumable")) => {
            let Some(id) = query
                .get("upload_id")
                .and_then(|id| id.strip_prefix('s'))
                .and_then(|id| id.parse::<u64>().ok())
            else {
                return gcs_error(404, "notFound", "unknown upload session");
            };
            if method == "DELETE" {
                state.sessions.remove(&id);
                return MockResponse::new(499);
            }
            chunk(state, request, id)
        }
        _ => gcs_error(400, "invalid", "unsupported upload"),
    }
}

/// One `PUT` of a resumable upload session.
fn chunk(state: &mut GcsState, request: &RecordedRequest, id: u64) -> MockResponse {
    let Some((name, received)) = state.sessions.get_mut(&id) else {
        return gcs_error(404, "notFound", "unknown upload session");
    };
    let range = request.header("content-range").unwrap_or_default();
    let Some(spec) = range.strip_prefix("bytes ") else {
        return gcs_error(400, "invalid", "Content-Range missing");
    };
    let Some((span, total)) = spec.split_once('/') else {
        return gcs_error(400, "invalid", "bad Content-Range");
    };
    let body = request.body();
    if span != "*" {
        let Some((first, last)) = span
            .split_once('-')
            .and_then(|(a, b)| Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?)))
        else {
            return gcs_error(400, "invalid", "bad Content-Range");
        };
        if first != received.len() || last < first || last + 1 - first != body.len() {
            return gcs_error(400, "invalid", "the chunk does not continue the upload");
        }
        received.extend_from_slice(body);
    }
    if total == "*" {
        if received.is_empty() || received.len() % (256 * 1024) != 0 {
            return gcs_error(400, "invalid", "chunks must be multiples of 256 KiB");
        }
        return MockResponse::new(308).header("range", &format!("bytes=0-{}", received.len() - 1));
    }
    if total.parse::<usize>().ok() != Some(received.len()) {
        return gcs_error(
            400,
            "invalid",
            "the total does not match the bytes received",
        );
    }
    let name = name.clone();
    let assembled = std::mem::take(received);
    state.sessions.remove(&id);
    state.generation += 1;
    let generation = state.generation;
    let value = resource(&name, &assembled, generation, true);
    state.objects.insert(name, (assembled, generation));
    MockResponse::json(200, &value)
}

fn list(state: &GcsState, query: &BTreeMap<String, String>) -> MockResponse {
    let prefix = query.get("prefix").cloned().unwrap_or_default();
    let start: usize = match query.get("pageToken") {
        Some(token) => match token.strip_prefix("p").and_then(|n| n.parse().ok()) {
            Some(start) => start,
            None => return gcs_error(400, "invalid", "bad page token"),
        },
        None => 0,
    };
    let matching: Vec<&String> = state
        .objects
        .keys()
        .filter(|name| name.starts_with(&prefix))
        .collect();
    let items: Vec<serde_json::Value> = matching
        .iter()
        .skip(start)
        .take(state.page_size)
        .map(|name| json!({ "name": name }))
        .collect();
    let next = start + items.len();
    let mut page = json!({ "kind": "storage#objects" });
    if let Some(map) = page.as_object_mut() {
        if !items.is_empty() {
            map.insert("items".to_string(), json!(items));
        }
        if next < matching.len() {
            map.insert("nextPageToken".to_string(), json!(format!("p{next}")));
        }
    }
    MockResponse::json(200, &page)
}

fn object(
    state: &mut GcsState,
    request: &RecordedRequest,
    name: &str,
    query: &BTreeMap<String, String>,
) -> MockResponse {
    let not_found = || gcs_error(404, "notFound", "No such object");
    match request.method() {
        "GET" => {
            let Some((body, generation)) = state.objects.get(name) else {
                return not_found();
            };
            if query.get("alt").map(String::as_str) != Some("media") {
                let with_size = state.fault != Some(GcsFault::MissingSize);
                return MockResponse::json(200, &resource(name, body, *generation, with_size));
            }
            match request.header("range") {
                None => MockResponse::new(200)
                    .header("content-type", "application/octet-stream")
                    .body(body.clone()),
                Some(range) => {
                    let parsed = range
                        .strip_prefix("bytes=")
                        .and_then(|r| r.split_once('-'))
                        .and_then(|(a, b)| {
                            Some((a.parse::<usize>().ok()?, b.parse::<usize>().ok()?))
                        });
                    match parsed {
                        Some((start, end)) if start < body.len() && start <= end => {
                            let last = end.min(body.len() - 1);
                            MockResponse::new(206)
                                .header(
                                    "content-range",
                                    &format!("bytes {start}-{last}/{}", body.len()),
                                )
                                .body(body[start..=last].to_vec())
                        }
                        _ => gcs_error(416, "requestedRangeNotSatisfiable", "invalid range"),
                    }
                }
            }
        }
        "DELETE" => match state.objects.remove(name) {
            Some(_) => MockResponse::new(204),
            None => not_found(),
        },
        _ => gcs_error(405, "methodNotAllowed", "operation not supported"),
    }
}
