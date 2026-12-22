//! An Azure Key Vault mock with real keys and an Entra ID token endpoint
//! (feature `test-util` with `kms-azure`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use legalis_crypto::classical::{
    ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey, ClassicalSignature,
};

use crate::error::NetError;
use crate::http::HttpClient;
use crate::test_util::http_server::{MockHttpServer, MockResponse, RecordedRequest};

struct Version {
    version: String,
    key: ClassicalPrivateKey,
    spec: ClassicalKeySpec,
    key_ops: Vec<String>,
    enabled: bool,
    created: u64,
    tags: BTreeMap<String, String>,
}

struct Identity {
    tenant: String,
    client_id: String,
    secret: String,
}

struct State {
    vault: String,
    keys: BTreeMap<String, Vec<Version>>,
    tokens: BTreeMap<String, SystemTime>,
    token_lifetime: Duration,
    token_requests: usize,
    failing: VecDeque<(u16, String)>,
    tamper_signatures: usize,
    page_size: usize,
    operations: Vec<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running Azure Key Vault mock over TLS; stops when dropped.
///
/// One HTTPS server (certificate from a fresh test CA) serves both the
/// Entra ID v2.0 token endpoint (`POST /{tenant}/oauth2/v2.0/token`,
/// client-credentials grant, checking the tenant, client id and secret)
/// and the Key Vault keys API, which accepts only tokens it issued and
/// that have not expired. Keys are real EC P-256 / P-384 and RSA keys
/// (legalis-crypto); `key_ops` and the enabled flag are enforced.
///
/// Operations: create, get, list keys and versions (paged with
/// `nextLink`), sign, verify, wrapKey, unwrapKey, encrypt, decrypt (RSA-
/// OAEP-256), rotate, update (PATCH), delete. Failures are injected with
/// [`Self::fail_requests`], [`Self::tamper_signatures`] and
/// [`Self::revoke_tokens`].
///
/// ```
/// # fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::test_util::kms::MockKeyVault;
///
/// let mock = MockKeyVault::start("tenant-1", "app", "secret")?;
/// assert!(mock.vault_url().starts_with("https://127.0.0.1:"));
/// assert_eq!(mock.key_count(), 0);
/// # Ok(())
/// # }
/// ```
pub struct MockKeyVault {
    server: MockHttpServer,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for MockKeyVault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockKeyVault")
            .field("vault_url", &self.vault_url())
            .finish_non_exhaustive()
    }
}

impl MockKeyVault {
    /// Start a mock accepting this client's credentials.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails; PKI generation errors.
    pub fn start(tenant: &str, client_id: &str, secret: &str) -> Result<Self, NetError> {
        let server = MockHttpServer::start_tls()?;
        let state = Arc::new(Mutex::new(State {
            vault: server.base_url(),
            keys: BTreeMap::new(),
            tokens: BTreeMap::new(),
            token_lifetime: Duration::from_secs(3600),
            token_requests: 0,
            failing: VecDeque::new(),
            tamper_signatures: 0,
            page_size: 25,
            operations: Vec::new(),
        }));
        let identity = Arc::new(Identity {
            tenant: tenant.to_string(),
            client_id: client_id.to_string(),
            secret: secret.to_string(),
        });
        let handler_state = Arc::clone(&state);
        server
            .on_prefix("*", "/")
            .respond_with(move |request| handle(&identity, &handler_state, request));
        Ok(Self { server, state })
    }

    /// The vault URL for [`crate::kms::azure::KeyVaultClient::builder`].
    pub fn vault_url(&self) -> String {
        self.server.base_url()
    }

    /// The authority host for
    /// [`crate::kms::entra::EntraClientCredentialsBuilder::authority_host`].
    pub fn authority_host(&self) -> String {
        self.server.base_url()
    }

    /// An HTTP client trusting this mock's test CA (proxies disabled).
    ///
    /// # Errors
    ///
    /// HTTP client construction errors.
    pub fn http_client(&self) -> Result<HttpClient, NetError> {
        HttpClient::new(&self.server.client_options())
    }

    /// The lifetime of tokens issued from now on (default one hour).
    pub fn set_token_lifetime(&self, lifetime: Duration) {
        lock(&self.state).token_lifetime = lifetime;
    }

    /// Invalidate every issued token (the next request is answered 401).
    pub fn revoke_tokens(&self) {
        lock(&self.state).tokens.clear();
    }

    /// How many token requests succeeded or failed so far.
    pub fn token_requests(&self) -> usize {
        lock(&self.state).token_requests
    }

    /// Answer the next `times` Key Vault requests with this status and
    /// error code (for example `429 Throttled`).
    pub fn fail_requests(&self, status: u16, code: &str, times: usize) {
        let mut state = lock(&self.state);
        for _ in 0..times {
            state.failing.push_back((status, code.to_string()));
        }
    }

    /// Return a corrupted signature from the next `times` sign calls.
    pub fn tamper_signatures(&self, times: usize) {
        lock(&self.state).tamper_signatures += times;
    }

    /// The page size of listings (default 25).
    pub fn set_page_size(&self, size: usize) {
        lock(&self.state).page_size = size.max(1);
    }

    /// How many key versions exist.
    pub fn key_count(&self) -> usize {
        lock(&self.state).keys.values().map(Vec::len).sum()
    }

    /// The Key Vault operations received (`METHOD path`), in order.
    pub fn operations(&self) -> Vec<String> {
        lock(&self.state).operations.clone()
    }

    /// The tags and operations of a key version.
    pub fn version_details(
        &self,
        name: &str,
        version: &str,
    ) -> Option<(BTreeMap<String, String>, Vec<String>)> {
        let state = lock(&self.state);
        state
            .keys
            .get(name)?
            .iter()
            .find(|v| v.version == version)
            .map(|v| (v.tags.clone(), v.key_ops.clone()))
    }
}

type Answer = Result<serde_json::Value, MockResponse>;

fn kv_error(status: u16, code: &str, message: &str) -> MockResponse {
    MockResponse::json(
        status,
        &serde_json::json!({ "error": { "code": code, "message": message } }),
    )
}

fn forbidden(message: &str, inner: &str) -> MockResponse {
    MockResponse::json(
        403,
        &serde_json::json!({ "error": { "code": "Forbidden", "message": message, "innererror": { "code": inner } } }),
    )
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn random_hex(bytes: usize) -> Result<String, MockResponse> {
    let mut buf = vec![0_u8; bytes];
    legalis_crypto::rand::fill_random(&mut buf)
        .map_err(|_| kv_error(500, "InternalError", "rng"))?;
    Ok(hex::encode(buf))
}

fn handle(identity: &Identity, state: &Mutex<State>, request: &RecordedRequest) -> MockResponse {
    let path = request.path().to_string();
    if request.method() == "POST" && path == format!("/{}/oauth2/v2.0/token", identity.tenant) {
        return token(identity, state, request);
    }
    if path.ends_with("/oauth2/v2.0/token") {
        lock(state).token_requests += 1;
        return MockResponse::json(
            400,
            &serde_json::json!({ "error": "invalid_request", "error_description": "AADSTS90002: Tenant not found." }),
        );
    }
    let mut state = lock(state);
    state
        .operations
        .push(format!("{} {path}", request.method()));
    let authorized = request
        .header("authorization")
        .and_then(|h| h.strip_prefix("Bearer "))
        .and_then(|t| state.tokens.get(t))
        .is_some_and(|expiry| SystemTime::now() < *expiry);
    if !authorized {
        return kv_error(401, "Unauthorized", "AKV10000: Request is missing a Bearer or PoP token.")
            .header("www-authenticate", "Bearer authorization=\"https://login.microsoftonline.com/tenant\", resource=\"https://vault.azure.net\"");
    }
    if !request.query().unwrap_or_default().contains("api-version=") {
        return kv_error(400, "BadParameter", "api-version is missing");
    }
    if let Some((status, code)) = state.failing.pop_front() {
        let mut response = kv_error(status, &code, "injected failure");
        if status == 429 {
            response = response.header("retry-after", "0");
        }
        return response;
    }
    let body: serde_json::Value = if request.body().is_empty() {
        serde_json::Value::Null
    } else {
        match serde_json::from_slice(request.body()) {
            Ok(v) => v,
            Err(_) => return kv_error(400, "BadParameter", "the body is not JSON"),
        }
    };
    let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let answer = match (request.method(), segments.as_slice()) {
        ("GET", ["keys"]) => list(&state, None, request.query()),
        ("GET", ["keys", name, "versions"]) => list(&state, Some(name), request.query()),
        ("POST", ["keys", name, "create"]) => create(&mut state, name, &body),
        ("POST", ["keys", name, "rotate"]) => rotate(&mut state, name),
        ("GET", ["keys", name]) => with_version(&state, name, None, |s, v| Ok(bundle(s, name, v))),
        ("GET", ["keys", name, version]) => {
            with_version(&state, name, Some(version), |s, v| Ok(bundle(s, name, v)))
        }
        ("PATCH", ["keys", name, version]) => update(&mut state, name, version, &body),
        ("DELETE", ["keys", name]) => delete(&mut state, name),
        ("POST", ["keys", name, version, op]) => operation(&mut state, name, version, op, &body),
        _ => Err(kv_error(400, "BadParameter", "unknown operation")),
    };
    match answer {
        Ok(value) => MockResponse::json(200, &value),
        Err(response) => response,
    }
}

fn token(identity: &Identity, state: &Mutex<State>, request: &RecordedRequest) -> MockResponse {
    let mut state = lock(state);
    state.token_requests += 1;
    if request.header("content-type") != Some("application/x-www-form-urlencoded") {
        return MockResponse::json(400, &serde_json::json!({ "error": "invalid_request" }));
    }
    let form: BTreeMap<String, String> = crate::oidc::form::decode(&request.body_text())
        .into_iter()
        .collect();
    let field = |name: &str| form.get(name).map(String::as_str).unwrap_or_default();
    if field("grant_type") != "client_credentials" {
        return MockResponse::json(
            400,
            &serde_json::json!({ "error": "unsupported_grant_type", "error_description": "AADSTS70003" }),
        );
    }
    if field("client_id") != identity.client_id || field("client_secret") != identity.secret {
        return MockResponse::json(
            401,
            &serde_json::json!({
                "error": "invalid_client",
                "error_description": "AADSTS7000215: Invalid client secret provided.",
            }),
        );
    }
    if !field("scope").ends_with("/.default") {
        return MockResponse::json(
            400,
            &serde_json::json!({ "error": "invalid_scope", "error_description": "AADSTS1002012" }),
        );
    }
    let Ok(token) = random_hex(32) else {
        return MockResponse::json(500, &serde_json::json!({ "error": "server_error" }));
    };
    let lifetime = state.token_lifetime;
    state
        .tokens
        .insert(token.clone(), SystemTime::now() + lifetime);
    MockResponse::json(
        200,
        &serde_json::json!({
            "token_type": "Bearer",
            "expires_in": lifetime.as_secs().max(1),
            "ext_expires_in": lifetime.as_secs().max(1),
            "access_token": token,
        }),
    )
}

fn kid(state: &State, name: &str, version: &str) -> String {
    format!("{}/keys/{name}/{version}", state.vault)
}

fn bundle(state: &State, name: &str, v: &Version) -> serde_json::Value {
    let mut jwk: serde_json::Value = v
        .key
        .public_key()
        .to_jwk()
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(map) = jwk.as_object_mut() {
        map.insert("kid".into(), kid(state, name, &v.version).into());
        map.insert("key_ops".into(), serde_json::json!(v.key_ops));
    }
    let mut value = serde_json::json!({
        "key": jwk,
        "attributes": {
            "enabled": v.enabled,
            "created": v.created,
            "updated": v.created,
            "recoveryLevel": "Recoverable+Purgeable",
            "exportable": false,
        },
    });
    if !v.tags.is_empty()
        && let Some(map) = value.as_object_mut()
    {
        map.insert("tags".into(), serde_json::json!(v.tags));
    }
    value
}

fn not_found(name: &str) -> MockResponse {
    kv_error(
        404,
        "KeyNotFound",
        &format!("A key with (name/id) {name} was not found in this key vault."),
    )
}

fn with_version(
    state: &State,
    name: &str,
    version: Option<&str>,
    f: impl FnOnce(&State, &Version) -> Answer,
) -> Answer {
    let versions = state.keys.get(name).ok_or_else(|| not_found(name))?;
    let v = match version {
        Some(version) if !version.is_empty() => versions.iter().find(|v| v.version == version),
        _ => versions.last(),
    }
    .ok_or_else(|| not_found(name))?;
    f(state, v)
}

fn tags_of(body: &serde_json::Value) -> Result<BTreeMap<String, String>, MockResponse> {
    let mut tags = BTreeMap::new();
    if let Some(object) = body.get("tags").and_then(serde_json::Value::as_object) {
        for (k, v) in object {
            let v = v
                .as_str()
                .ok_or_else(|| kv_error(400, "BadParameter", "tag values are strings"))?;
            tags.insert(k.clone(), v.to_string());
        }
    }
    Ok(tags)
}

fn ops_of(body: &serde_json::Value) -> Option<Vec<String>> {
    body.get("key_ops")
        .and_then(serde_json::Value::as_array)
        .map(|ops| {
            ops.iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::to_string)
                .collect()
        })
}

fn create(state: &mut State, name: &str, body: &serde_json::Value) -> Answer {
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(kv_error(400, "BadParameter", "invalid key name"));
    }
    let kty = body
        .get("kty")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let spec = match kty {
        "EC" | "EC-HSM" => match body.get("crv").and_then(serde_json::Value::as_str) {
            Some("P-256") | None => ClassicalKeySpec::EcP256,
            Some("P-384") => ClassicalKeySpec::EcP384,
            Some(_) => {
                return Err(kv_error(
                    400,
                    "BadParameter",
                    "unsupported curve in this mock",
                ));
            }
        },
        "RSA" | "RSA-HSM" => match body.get("key_size").and_then(serde_json::Value::as_u64) {
            Some(2048) | None => ClassicalKeySpec::Rsa2048,
            Some(3072) => ClassicalKeySpec::Rsa3072,
            Some(4096) => ClassicalKeySpec::Rsa4096,
            Some(_) => return Err(kv_error(400, "BadParameter", "unsupported key size")),
        },
        _ => return Err(kv_error(400, "BadParameter", "unsupported kty")),
    };
    let key_ops = ops_of(body).unwrap_or_else(|| {
        if kty.starts_with("EC") {
            vec!["sign".into(), "verify".into()]
        } else {
            [
                "encrypt",
                "decrypt",
                "sign",
                "verify",
                "wrapKey",
                "unwrapKey",
            ]
            .map(str::to_string)
            .to_vec()
        }
    });
    let version = Version {
        version: random_hex(16)?,
        key: ClassicalPrivateKey::generate(spec)
            .map_err(|_| kv_error(500, "InternalError", "keygen"))?,
        spec,
        key_ops,
        enabled: body
            .get("attributes")
            .and_then(|a| a.get("enabled"))
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(true),
        created: now(),
        tags: tags_of(body)?,
    };
    let value = bundle(state, name, &version);
    state
        .keys
        .entry(name.to_string())
        .or_default()
        .push(version);
    Ok(value)
}

fn rotate(state: &mut State, name: &str) -> Answer {
    let (spec, key_ops, tags) = {
        let versions = state.keys.get(name).ok_or_else(|| not_found(name))?;
        let last = versions.last().ok_or_else(|| not_found(name))?;
        (last.spec, last.key_ops.clone(), last.tags.clone())
    };
    let version = Version {
        version: random_hex(16)?,
        key: ClassicalPrivateKey::generate(spec)
            .map_err(|_| kv_error(500, "InternalError", "keygen"))?,
        spec,
        key_ops,
        enabled: true,
        created: now(),
        tags,
    };
    let value = bundle(state, name, &version);
    state
        .keys
        .entry(name.to_string())
        .or_default()
        .push(version);
    Ok(value)
}

fn update(state: &mut State, name: &str, version: &str, body: &serde_json::Value) -> Answer {
    let ops = ops_of(body);
    let tags = body.get("tags").map(|_| tags_of(body)).transpose()?;
    let enabled = body
        .get("attributes")
        .and_then(|a| a.get("enabled"))
        .and_then(serde_json::Value::as_bool);
    let versions = state.keys.get_mut(name).ok_or_else(|| not_found(name))?;
    let v = versions
        .iter_mut()
        .find(|v| v.version == version)
        .ok_or_else(|| not_found(name))?;
    if let Some(ops) = ops {
        v.key_ops = ops;
    }
    if let Some(tags) = tags {
        v.tags = tags;
    }
    if let Some(enabled) = enabled {
        v.enabled = enabled;
    }
    with_version(state, name, Some(version), |s, v| Ok(bundle(s, name, v)))
}

fn delete(state: &mut State, name: &str) -> Answer {
    let versions = state.keys.remove(name).ok_or_else(|| not_found(name))?;
    let last = versions.last().ok_or_else(|| not_found(name))?;
    let mut value = bundle(state, name, last);
    if let Some(map) = value.as_object_mut() {
        map.insert(
            "recoveryId".into(),
            format!("{}/deletedkeys/{name}", state.vault).into(),
        );
    }
    Ok(value)
}

fn list(state: &State, name: Option<&str>, query: Option<&str>) -> Answer {
    let query: BTreeMap<String, String> = crate::oidc::form::decode(query.unwrap_or_default())
        .into_iter()
        .collect();
    let skip: usize = query
        .get("$skiptoken")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let page = query
        .get("maxresults")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(25)
        .min(state.page_size);
    let items: Vec<serde_json::Value> = match name {
        None => state
            .keys
            .iter()
            .filter_map(|(n, versions)| {
                let last = versions.last()?;
                Some(serde_json::json!({
                    "kid": format!("{}/keys/{n}", state.vault),
                    "attributes": { "enabled": last.enabled, "created": last.created },
                    "tags": last.tags,
                }))
            })
            .collect(),
        Some(n) => state
            .keys
            .get(n)
            .ok_or_else(|| not_found(n))?
            .iter()
            .map(|v| {
                serde_json::json!({
                    "kid": kid(state, n, &v.version),
                    "attributes": { "enabled": v.enabled, "created": v.created },
                    "tags": v.tags,
                })
            })
            .collect(),
    };
    let slice: Vec<serde_json::Value> = items.iter().skip(skip).take(page).cloned().collect();
    let next = (skip + page < items.len()).then(|| {
        let path = match name {
            Some(n) => format!("/keys/{n}/versions"),
            None => "/keys".to_string(),
        };
        format!(
            "{}{path}?api-version=7.5&maxresults={page}&$skiptoken={}",
            state.vault,
            skip + page
        )
    });
    Ok(serde_json::json!({ "value": slice, "nextLink": next }))
}

fn signature_algorithm(name: &str) -> Option<ClassicalAlgorithm> {
    Some(match name {
        "ES256" => ClassicalAlgorithm::EcdsaP256Sha256,
        "ES384" => ClassicalAlgorithm::EcdsaP384Sha384,
        "RS256" => ClassicalAlgorithm::RsaPkcs1v15Sha256,
        "RS384" => ClassicalAlgorithm::RsaPkcs1v15Sha384,
        "RS512" => ClassicalAlgorithm::RsaPkcs1v15Sha512,
        "PS256" => ClassicalAlgorithm::RsaPssSha256,
        "PS384" => ClassicalAlgorithm::RsaPssSha384,
        "PS512" => ClassicalAlgorithm::RsaPssSha512,
        _ => return None,
    })
}

fn b64(body: &serde_json::Value, name: &str) -> Result<Vec<u8>, MockResponse> {
    body.get(name)
        .and_then(serde_json::Value::as_str)
        .and_then(|v| B64URL.decode(v.trim_end_matches('=')).ok())
        .ok_or_else(|| {
            kv_error(
                400,
                "BadParameter",
                &format!("{name} is missing or not base64url"),
            )
        })
}

fn operation(
    state: &mut State,
    name: &str,
    version: &str,
    op: &str,
    body: &serde_json::Value,
) -> Answer {
    let op_name = match op {
        "sign" => "sign",
        "verify" => "verify",
        "wrapkey" => "wrapKey",
        "unwrapkey" => "unwrapKey",
        "encrypt" => "encrypt",
        "decrypt" => "decrypt",
        _ => return Err(kv_error(400, "BadParameter", "unknown operation")),
    };
    let tamper = op_name == "sign" && state.tamper_signatures > 0;
    let answer = with_version(state, name, Some(version), |s, v| {
        if !v.enabled {
            return Err(forbidden(
                &format!("Operation {op_name} is not allowed on a disabled key."),
                "KeyDisabled",
            ));
        }
        if !v.key_ops.iter().any(|o| o == op_name) {
            return Err(forbidden(
                &format!("Operation {op_name} is not permitted on this key."),
                "KeyOperationForbidden",
            ));
        }
        let alg = body
            .get("alg")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        let kid = kid(s, name, &v.version);
        match op_name {
            "sign" | "verify" => {
                let algorithm = signature_algorithm(alg)
                    .filter(|a| v.key.public_key().supports(*a))
                    .ok_or_else(|| kv_error(400, "BadParameter", "wrong algorithm for the key"))?;
                if op_name == "sign" {
                    let digest = b64(body, "value")?;
                    let mut signature = v
                        .key
                        .sign_digest(algorithm, &digest)
                        .map_err(|_| {
                            kv_error(400, "BadParameter", "the digest has the wrong length")
                        })?
                        .as_bytes()
                        .to_vec();
                    if tamper && let Some(last) = signature.last_mut() {
                        *last ^= 1;
                    }
                    Ok(serde_json::json!({ "kid": kid, "value": B64URL.encode(signature) }))
                } else {
                    let digest = b64(body, "digest")?;
                    let signature = b64(body, "value")?;
                    let parsed = if algorithm.ec_curve().is_some() {
                        ClassicalSignature::from_ecdsa_fixed(algorithm, &signature)
                    } else {
                        ClassicalSignature::from_rsa(algorithm, &signature)
                    };
                    let valid = parsed.is_ok_and(|sig| {
                        v.key
                            .public_key()
                            .verify_digest(algorithm, &digest, &sig)
                            .is_ok()
                    });
                    Ok(serde_json::json!({ "value": valid }))
                }
            }
            _ => {
                if alg != "RSA-OAEP-256" {
                    return Err(kv_error(
                        400,
                        "BadParameter",
                        "only RSA-OAEP-256 in this mock",
                    ));
                }
                let input = b64(body, "value")?;
                let output = if op_name == "wrapKey" || op_name == "encrypt" {
                    v.key
                        .public_key()
                        .rsa_oaep_encrypt(&input)
                        .map_err(|_| kv_error(400, "BadParameter", "the input is too long"))?
                } else {
                    v.key
                        .rsa_oaep_decrypt(&input)
                        .map_err(|_| {
                            kv_error(
                                400,
                                "BadParameter",
                                "Unable to decrypt the specified value.",
                            )
                        })?
                        .expose()
                        .to_vec()
                };
                Ok(serde_json::json!({ "kid": kid, "value": B64URL.encode(output) }))
            }
        }
    });
    if tamper && answer.is_ok() {
        state.tamper_signatures -= 1;
    }
    answer
}
