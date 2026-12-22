//! The Azure Key Vault keys client (data plane, REST, bearer tokens).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64URL;
use legalis_crypto::classical::{ClassicalKeyType, ClassicalPublicKey, ClassicalSignature};
use legalis_crypto::secret::SecretBytes;

use super::types::{
    KeyVaultCreateKey, KeyVaultEncryptionAlgorithm, KeyVaultKey, KeyVaultKeyItem,
    KeyVaultKeyOperation, KeyVaultSignature, KeyVaultSignatureAlgorithm, parse_key_bundle,
    parse_key_item, parse_kid, valid_name, valid_version,
};
use crate::error::NetError;
use crate::http::{HttpClient, Method, OsRandom, RandomSource, Request, Response, RetryPolicy};
use crate::kms::entra::AccessTokenSource;
use crate::kms::error::{KmsError, KmsProvider};
use crate::kms::transport::{Attempt, Caller, retry_after, send_once};

/// The default data-plane API version.
pub const DEFAULT_API_VERSION: &str = "7.5";
/// The largest answer accepted from the service.
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
/// The largest key or plaintext `wrapKey` / `encrypt` accept here.
pub const MAX_WRAP_INPUT_BYTES: usize = 1024;
/// The most entries a listing returns.
pub const MAX_LISTED: usize = 100_000;
const MAX_PAGES: usize = 10_000;
const MAX_CACHED_PUBLIC_KEYS: usize = 1024;
const PROVIDER: KmsProvider = KmsProvider::AzureKeyVault;

/// Builder of a [`KeyVaultClient`].
pub struct KeyVaultClientBuilder {
    vault: String,
    tokens: Option<Arc<dyn AccessTokenSource>>,
    api_version: String,
    allow_http: bool,
    http: Option<HttpClient>,
    retry: RetryPolicy,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for KeyVaultClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyVaultClientBuilder")
            .field("vault", &self.vault)
            .field("api_version", &self.api_version)
            .finish_non_exhaustive()
    }
}

impl KeyVaultClientBuilder {
    /// Where bearer tokens come from (for example
    /// [`crate::kms::entra::EntraClientCredentials`]). Required.
    pub fn token_source(mut self, tokens: Arc<dyn AccessTokenSource>) -> Self {
        self.tokens = Some(tokens);
        self
    }

    /// The data-plane API version (default [`DEFAULT_API_VERSION`]).
    pub fn api_version(mut self, version: impl Into<String>) -> Self {
        self.api_version = version.into();
        self
    }

    /// Allow an `http://` vault URL (an emulator on a loopback address).
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// The HTTP client (TLS options, client certificates, timeouts, clock).
    /// Redirects are never followed.
    pub fn http_client(mut self, http: HttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// How throttled requests (and, for idempotent operations, internal
    /// errors and lost connections) are retried.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// The random source for retry jitter.
    pub fn random(mut self, random: Arc<dyn RandomSource>) -> Self {
        self.random = random;
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a token source or vault URL;
    /// [`KmsError::InvalidRequest`] for a vault URL that is not a bare
    /// `https` origin (or `http` with [`Self::allow_plain_http`]), or a
    /// malformed API version.
    pub fn build(self) -> Result<KeyVaultClient, NetError> {
        let tokens = self
            .tokens
            .ok_or_else(|| NetError::not_configured("Azure Key Vault token source"))?;
        if self.vault.is_empty() {
            return Err(NetError::not_configured("Azure Key Vault URL"));
        }
        let url = reqwest::Url::parse(&self.vault)
            .map_err(|e| KmsError::invalid(format!("the vault URL: {e}")))?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_http => {}
            _ => {
                return Err(KmsError::invalid(
                    "the vault URL must be https (or http with allow_plain_http)",
                )
                .into());
            }
        }
        if url.path() != "/" || url.query().is_some() || url.host_str().is_none() {
            return Err(KmsError::invalid("the vault URL must be a bare origin").into());
        }
        if self.api_version.is_empty()
            || self.api_version.len() > 32
            || !self
                .api_version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        {
            return Err(KmsError::invalid("malformed API version").into());
        }
        let http = match self.http {
            Some(http) => http.without_redirects()?,
            None => HttpClient::new(&crate::HttpClientOptions::new())?.without_redirects()?,
        };
        Ok(KeyVaultClient {
            inner: Arc::new(Inner {
                caller: Caller {
                    http,
                    retry: self.retry,
                    random: self.random,
                    provider: PROVIDER,
                },
                vault: self.vault,
                api_version: self.api_version,
                tokens,
                public_keys: Mutex::new(HashMap::new()),
            }),
        })
    }
}

struct Inner {
    caller: Caller,
    vault: String,
    api_version: String,
    tokens: Arc<dyn AccessTokenSource>,
    public_keys: Mutex<HashMap<String, ClassicalPublicKey>>,
}

/// An Azure Key Vault (or Managed HSM) keys client. Keys are addressed by
/// name and, optionally, version; operations without a version act on the
/// latest version, which is resolved first so that the version that acted
/// is always known.
///
/// Every signature the service returns is verified locally against the
/// public key of the version that signed before it is returned; a
/// signature that does not verify is [`KmsError::SignatureMismatch`].
#[derive(Clone)]
pub struct KeyVaultClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for KeyVaultClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyVaultClient")
            .field("vault", &self.inner.vault)
            .field("api_version", &self.inner.api_version)
            .finish_non_exhaustive()
    }
}

/// Changes to a key version (`PATCH /keys/{name}/{version}`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct KeyVaultKeyUpdate {
    pub(crate) key_ops: Option<Vec<KeyVaultKeyOperation>>,
    pub(crate) tags: Option<BTreeMap<String, String>>,
    pub(crate) enabled: Option<bool>,
}

impl KeyVaultKeyUpdate {
    /// No changes.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the permitted operations.
    pub fn key_ops(mut self, ops: impl IntoIterator<Item = KeyVaultKeyOperation>) -> Self {
        self.key_ops = Some(ops.into_iter().collect());
        self
    }

    /// Replace the tags.
    pub fn tags(mut self, tags: BTreeMap<String, String>) -> Self {
        self.tags = Some(tags);
        self
    }

    /// Enable or disable the version.
    pub fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = Some(enabled);
        self
    }
}

fn malformed(reason: impl Into<String>) -> NetError {
    KmsError::malformed(PROVIDER, reason).into()
}

fn mentions_unusable(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not permitted",
        "not allowed",
        "disabled",
        "keyoperationforbidden",
        "operation assigned",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

/// Classifies an answer; a 401 drops the cached token.
fn classify(
    response: Response,
    http: &HttpClient,
    key: &str,
    tokens: &dyn AccessTokenSource,
) -> Attempt {
    let status = response.status();
    if (200..300).contains(&status) {
        return Attempt::Done(response);
    }
    let json: Option<serde_json::Value> = serde_json::from_slice(response.body()).ok();
    let error = json.as_ref().and_then(|v| v.get("error"));
    let text = |v: Option<&serde_json::Value>, name: &str| {
        v.and_then(|e| e.get(name))
            .and_then(serde_json::Value::as_str)
            .map(|s| s.chars().take(512).collect::<String>())
    };
    let code = text(error, "code").unwrap_or_else(|| format!("HTTP{status}"));
    let message = text(error, "message").unwrap_or_default();
    let inner = text(error.and_then(|e| e.get("innererror")), "code").unwrap_or_default();
    match status {
        401 => {
            tokens.invalidate();
            Attempt::Unauthorized(KmsError::AccessDenied {
                provider: PROVIDER,
                code,
                message,
            })
        }
        429 => Attempt::Throttled {
            code,
            retry_after: retry_after(&response, http),
        },
        404 => Attempt::Fatal(
            KmsError::NotFound {
                provider: PROVIDER,
                key: key.to_string(),
            }
            .into(),
        ),
        s if s >= 500 => Attempt::Internal(KmsError::Service {
            provider: PROVIDER,
            status,
            code,
            message,
        }),
        400 | 403 if mentions_unusable(&message) || mentions_unusable(&inner) => Attempt::Fatal(
            KmsError::KeyUnusable {
                provider: PROVIDER,
                key: key.to_string(),
                reason: format!("{code}: {message}"),
            }
            .into(),
        ),
        403 => Attempt::Fatal(
            KmsError::AccessDenied {
                provider: PROVIDER,
                code,
                message,
            }
            .into(),
        ),
        _ => Attempt::Fatal(
            KmsError::Service {
                provider: PROVIDER,
                status,
                code,
                message,
            }
            .into(),
        ),
    }
}

fn check_name(name: &str) -> Result<(), NetError> {
    if valid_name(name) {
        Ok(())
    } else {
        Err(KmsError::invalid("a key name must be 1 to 127 letters, digits or '-'").into())
    }
}

fn check_version(version: &str) -> Result<(), NetError> {
    if valid_version(version) {
        Ok(())
    } else {
        Err(KmsError::invalid("a key version must be 1 to 64 letters or digits").into())
    }
}

fn b64url_field(body: &serde_json::Value, name: &str, max: usize) -> Result<Vec<u8>, NetError> {
    let text = body
        .get(name)
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| malformed(format!("{name} is missing")))?;
    if text.len() > max * 4 / 3 + 4 {
        return Err(malformed(format!("{name} is too long")));
    }
    B64URL
        .decode(text.trim_end_matches('='))
        .map_err(|_| malformed(format!("{name} is not base64url")))
}

/// Verifies a signature of `digest` with the public key.
pub(crate) fn verify_digest(
    public: &ClassicalPublicKey,
    algorithm: KeyVaultSignatureAlgorithm,
    digest: &[u8],
    signature: &[u8],
) -> bool {
    let classical = algorithm.classical();
    let parsed = if public.key_type() == ClassicalKeyType::Rsa {
        ClassicalSignature::from_rsa(classical, signature)
    } else {
        ClassicalSignature::from_ecdsa_fixed(classical, signature)
    };
    parsed.is_ok_and(|sig| public.verify_digest(classical, digest, &sig).is_ok())
}

impl KeyVaultClient {
    /// A builder for the vault URL (`https://<name>.vault.azure.net`, a
    /// sovereign-cloud vault or a Managed HSM URL).
    pub fn builder(vault_url: impl Into<String>) -> KeyVaultClientBuilder {
        KeyVaultClientBuilder {
            vault: vault_url.into().trim_end_matches('/').to_string(),
            tokens: None,
            api_version: DEFAULT_API_VERSION.to_string(),
            allow_http: false,
            http: None,
            retry: RetryPolicy::new(),
            random: Arc::new(OsRandom),
        }
    }

    /// The vault URL.
    pub fn vault_url(&self) -> &str {
        &self.inner.vault
    }

    fn url(&self, path: &str, query: &str) -> String {
        format!(
            "{}{path}?api-version={}{query}",
            self.inner.vault, self.inner.api_version
        )
    }

    /// One request; `key` names the key for errors.
    async fn call(
        &self,
        method: Method,
        url: &str,
        key: &str,
        idempotent: bool,
        body: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, NetError> {
        let bytes = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| KmsError::invalid(format!("the request body: {e}")))?;
        let inner = &self.inner;
        let http = &inner.caller.http;
        let operation = format!("{method:?} {}", url.split('?').next().unwrap_or_default());
        let response = inner
            .caller
            .run(&operation, idempotent, |_| {
                let bytes = bytes.clone();
                async move {
                    let token = match inner.tokens.token().await {
                        Ok(token) => token,
                        Err(error) => return Attempt::Fatal(error),
                    };
                    let mut request = Request::new(method, url)
                        .and_then(|r| r.bearer_auth(token.expose_secret()))
                        .and_then(|r| r.header("accept", "application/json"));
                    if let Some(bytes) = bytes {
                        request = request.and_then(|r| r.body(bytes, "application/json"));
                    }
                    match request {
                        Ok(request) => {
                            send_once(http, request, MAX_RESPONSE_BYTES, |response| {
                                classify(response, http, key, inner.tokens.as_ref())
                            })
                            .await
                        }
                        Err(error) => Attempt::Fatal(error),
                    }
                }
            })
            .await?;
        if response.body().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_slice(response.body()).map_err(|_| malformed("the answer is not JSON"))
    }

    fn remember(&self, key: &KeyVaultKey) {
        if let Some(public) = &key.public {
            let mut cache = self
                .inner
                .public_keys
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if cache.len() >= MAX_CACHED_PUBLIC_KEYS {
                cache.clear();
            }
            cache.insert(key.kid.clone(), public.clone());
        }
    }

    fn bundle(&self, body: &serde_json::Value) -> Result<KeyVaultKey, NetError> {
        let key = parse_key_bundle(&self.inner.vault, body).map_err(malformed)?;
        self.remember(&key);
        Ok(key)
    }

    /// Create a key, or a new version of an existing name
    /// (`POST /keys/{name}/create`). Not retried when its outcome is
    /// unknown ([`KmsError::OutcomeUnknown`]).
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a bad name; service errors.
    pub async fn create_key(
        &self,
        name: &str,
        request: &KeyVaultCreateKey,
    ) -> Result<KeyVaultKey, NetError> {
        check_name(name)?;
        let mut body = serde_json::json!({
            "kty": request.kty.as_str(),
            "key_ops": request.key_ops.iter().map(KeyVaultKeyOperation::as_str).collect::<Vec<_>>(),
            "attributes": { "enabled": true },
        });
        if let Some(map) = body.as_object_mut() {
            if let Some(size) = request.key_size {
                map.insert("key_size".into(), size.into());
            }
            if let Some(curve) = &request.curve {
                map.insert("crv".into(), curve.as_str().into());
            }
            if !request.tags.is_empty() {
                map.insert("tags".into(), serde_json::json!(request.tags));
            }
        }
        let url = self.url(&format!("/keys/{name}/create"), "");
        let answer = self
            .call(Method::Post, &url, name, false, Some(&body))
            .await?;
        self.bundle(&answer)
    }

    /// Get a key version, or the latest version without one
    /// (`GET /keys/{name}/{version}`).
    ///
    /// # Errors
    ///
    /// [`KmsError::NotFound`], service errors, malformed answers.
    pub async fn get_key(
        &self,
        name: &str,
        version: Option<&str>,
    ) -> Result<KeyVaultKey, NetError> {
        check_name(name)?;
        let path = match version {
            Some(v) => {
                check_version(v)?;
                format!("/keys/{name}/{v}")
            }
            None => format!("/keys/{name}"),
        };
        let url = self.url(&path, "");
        let answer = self.call(Method::Get, &url, name, true, None).await?;
        let key = self.bundle(&answer)?;
        if key.name != name || version.is_some_and(|v| v != key.version) {
            return Err(malformed("the answer names another key"));
        }
        Ok(key)
    }

    async fn public_key(&self, name: &str, version: &str) -> Result<ClassicalPublicKey, NetError> {
        let kid = format!("{}/keys/{name}/{version}", self.inner.vault);
        let cached = self
            .inner
            .public_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&kid)
            .cloned();
        if let Some(public) = cached {
            return Ok(public);
        }
        self.get_key(name, Some(version))
            .await?
            .public
            .ok_or_else(|| {
                KmsError::unsupported("a key whose public half this crate cannot use").into()
            })
    }

    async fn resolve(&self, name: &str, version: Option<&str>) -> Result<String, NetError> {
        match version {
            Some(v) => {
                check_name(name)?;
                check_version(v)?;
                Ok(v.to_string())
            }
            None => Ok(self.get_key(name, None).await?.version),
        }
    }

    async fn list(&self, first: String, max: usize) -> Result<Vec<KeyVaultKeyItem>, NetError> {
        let max = max.clamp(1, MAX_LISTED);
        let mut items = Vec::new();
        let mut url = first;
        let prefix = format!("{}/keys", self.inner.vault);
        for _ in 0..MAX_PAGES {
            let answer = self.call(Method::Get, &url, "keys", true, None).await?;
            let page = answer
                .get("value")
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| malformed("value is missing"))?;
            for item in page {
                if items.len() >= max {
                    return Ok(items);
                }
                items.push(parse_key_item(&self.inner.vault, item).map_err(malformed)?);
            }
            match answer.get("nextLink").and_then(serde_json::Value::as_str) {
                Some(next) if !next.is_empty() => {
                    // Follow only links into this vault's key collection.
                    if !next.starts_with(&prefix) || next.len() > 4096 {
                        return Err(malformed("nextLink leaves the vault"));
                    }
                    url = next.to_string();
                }
                _ => return Ok(items),
            }
        }
        Err(malformed("too many pages"))
    }

    /// List keys (latest versions), at most `max`.
    ///
    /// # Errors
    ///
    /// Service errors; [`KmsError::MalformedResponse`] if a `nextLink`
    /// leaves the vault.
    pub async fn list_keys(&self, max: usize) -> Result<Vec<KeyVaultKeyItem>, NetError> {
        self.list(self.url("/keys", "&maxresults=25"), max).await
    }

    /// List the versions of a key, at most `max`.
    ///
    /// # Errors
    ///
    /// As for [`Self::list_keys`].
    pub async fn list_versions(
        &self,
        name: &str,
        max: usize,
    ) -> Result<Vec<KeyVaultKeyItem>, NetError> {
        check_name(name)?;
        self.list(
            self.url(&format!("/keys/{name}/versions"), "&maxresults=25"),
            max,
        )
        .await
    }

    /// Sign a digest (`POST /keys/{name}/{version}/sign`), then verify the
    /// signature locally against that version's public key.
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a digest of the wrong length;
    /// [`KmsError::SignatureMismatch`] if the signature does not verify;
    /// service errors.
    pub async fn sign(
        &self,
        name: &str,
        version: Option<&str>,
        algorithm: KeyVaultSignatureAlgorithm,
        digest: &[u8],
    ) -> Result<KeyVaultSignature, NetError> {
        if digest.len() != algorithm.digest_len() {
            return Err(KmsError::invalid(format!(
                "{} signs a {}-byte digest",
                algorithm.as_str(),
                algorithm.digest_len()
            ))
            .into());
        }
        let version = self.resolve(name, version).await?;
        let body = serde_json::json!({ "alg": algorithm.as_str(), "value": B64URL.encode(digest) });
        let url = self.url(&format!("/keys/{name}/{version}/sign"), "");
        let answer = self
            .call(Method::Post, &url, name, true, Some(&body))
            .await?;
        let kid = self.check_answer_kid(&answer, name, &version)?;
        let signature = b64url_field(&answer, "value", 1024)?;
        let public = self.public_key(name, &version).await?;
        if !verify_digest(&public, algorithm, digest, &signature) {
            return Err(KmsError::SignatureMismatch {
                provider: PROVIDER,
                key: kid,
            }
            .into());
        }
        Ok(KeyVaultSignature {
            kid,
            algorithm,
            bytes: signature,
        })
    }

    fn check_answer_kid(
        &self,
        answer: &serde_json::Value,
        name: &str,
        version: &str,
    ) -> Result<String, NetError> {
        let kid = answer
            .get("kid")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| malformed("kid is missing"))?;
        let parsed = parse_kid(&self.inner.vault, kid).map_err(malformed)?;
        if parsed.name != name || parsed.version.as_deref() != Some(version) {
            return Err(malformed("the answer names another key version"));
        }
        Ok(kid.to_string())
    }

    /// Ask the service to verify a signature of a digest
    /// (`POST /keys/{name}/{version}/verify`).
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn verify(
        &self,
        name: &str,
        version: Option<&str>,
        algorithm: KeyVaultSignatureAlgorithm,
        digest: &[u8],
        signature: &[u8],
    ) -> Result<bool, NetError> {
        let version = self.resolve(name, version).await?;
        let body = serde_json::json!({
            "alg": algorithm.as_str(),
            "digest": B64URL.encode(digest),
            "value": B64URL.encode(signature),
        });
        let url = self.url(&format!("/keys/{name}/{version}/verify"), "");
        let answer = self
            .call(Method::Post, &url, name, true, Some(&body))
            .await?;
        answer
            .get("value")
            .and_then(serde_json::Value::as_bool)
            .ok_or_else(|| malformed("value is not a boolean"))
    }

    async fn crypt(
        &self,
        operation: &str,
        name: &str,
        version: Option<&str>,
        algorithm: KeyVaultEncryptionAlgorithm,
        input: &[u8],
    ) -> Result<(String, Vec<u8>), NetError> {
        if input.is_empty() || input.len() > MAX_WRAP_INPUT_BYTES {
            return Err(KmsError::invalid(format!(
                "{operation} takes 1 to {MAX_WRAP_INPUT_BYTES} bytes"
            ))
            .into());
        }
        let version = self.resolve(name, version).await?;
        let body = serde_json::json!({ "alg": algorithm.as_str(), "value": B64URL.encode(input) });
        let url = self.url(&format!("/keys/{name}/{version}/{operation}"), "");
        let answer = self
            .call(Method::Post, &url, name, true, Some(&body))
            .await?;
        let kid = self.check_answer_kid(&answer, name, &version)?;
        let output = b64url_field(&answer, "value", 2048)?;
        Ok((kid, output))
    }

    /// Wrap a key (`wrapKey`); returns the version that wrapped and the
    /// wrapped key.
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for an empty or oversized key; service
    /// errors.
    pub async fn wrap_key(
        &self,
        name: &str,
        version: Option<&str>,
        algorithm: KeyVaultEncryptionAlgorithm,
        key: &[u8],
    ) -> Result<(String, Vec<u8>), NetError> {
        self.crypt("wrapkey", name, version, algorithm, key).await
    }

    /// Unwrap a key (`unwrapKey`).
    ///
    /// # Errors
    ///
    /// Service errors (a wrong or altered wrapped key is a
    /// [`KmsError::Service`] with status 400).
    pub async fn unwrap_key(
        &self,
        name: &str,
        version: &str,
        algorithm: KeyVaultEncryptionAlgorithm,
        wrapped: &[u8],
    ) -> Result<SecretBytes, NetError> {
        let (_, plain) = self
            .crypt("unwrapkey", name, Some(version), algorithm, wrapped)
            .await?;
        Ok(SecretBytes::from_vec(plain))
    }

    /// Encrypt a short plaintext (`encrypt`).
    ///
    /// # Errors
    ///
    /// As for [`Self::wrap_key`].
    pub async fn encrypt(
        &self,
        name: &str,
        version: Option<&str>,
        algorithm: KeyVaultEncryptionAlgorithm,
        plaintext: &[u8],
    ) -> Result<(String, Vec<u8>), NetError> {
        self.crypt("encrypt", name, version, algorithm, plaintext)
            .await
    }

    /// Decrypt (`decrypt`).
    ///
    /// # Errors
    ///
    /// As for [`Self::unwrap_key`].
    pub async fn decrypt(
        &self,
        name: &str,
        version: &str,
        algorithm: KeyVaultEncryptionAlgorithm,
        ciphertext: &[u8],
    ) -> Result<SecretBytes, NetError> {
        let (_, plain) = self
            .crypt("decrypt", name, Some(version), algorithm, ciphertext)
            .await?;
        Ok(SecretBytes::from_vec(plain))
    }

    /// Create a new version of a key with fresh material
    /// (`POST /keys/{name}/rotate`). Not retried when its outcome is
    /// unknown.
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn rotate_key(&self, name: &str) -> Result<KeyVaultKey, NetError> {
        check_name(name)?;
        let url = self.url(&format!("/keys/{name}/rotate"), "");
        let answer = self.call(Method::Post, &url, name, false, None).await?;
        self.bundle(&answer)
    }

    /// Change a key version's operations, tags or enabled flag.
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn update_key(
        &self,
        name: &str,
        version: &str,
        update: &KeyVaultKeyUpdate,
    ) -> Result<KeyVaultKey, NetError> {
        check_name(name)?;
        check_version(version)?;
        let mut body = serde_json::Map::new();
        if let Some(ops) = &update.key_ops {
            body.insert(
                "key_ops".into(),
                serde_json::json!(
                    ops.iter()
                        .map(KeyVaultKeyOperation::as_str)
                        .collect::<Vec<_>>()
                ),
            );
        }
        if let Some(tags) = &update.tags {
            body.insert("tags".into(), serde_json::json!(tags));
        }
        if let Some(enabled) = update.enabled {
            body.insert(
                "attributes".into(),
                serde_json::json!({ "enabled": enabled }),
            );
        }
        let url = self.url(&format!("/keys/{name}/{version}"), "");
        let answer = self
            .call(
                Method::Patch,
                &url,
                name,
                true,
                Some(&serde_json::Value::Object(body)),
            )
            .await?;
        self.bundle(&answer)
    }

    /// Delete a key with all its versions (`DELETE /keys/{name}`; with
    /// soft delete the key can be recovered or purged through the service).
    ///
    /// # Errors
    ///
    /// [`KmsError::NotFound`]; service errors.
    pub async fn delete_key(&self, name: &str) -> Result<(), NetError> {
        check_name(name)?;
        let url = self.url(&format!("/keys/{name}"), "");
        self.call(Method::Delete, &url, name, false, None).await?;
        Ok(())
    }
}
