//! The AWS KMS client (JSON protocol 1.1, `TrentService`, SigV4).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use legalis_crypto::aead::{AeadAlgorithm, SymmetricKey};
use legalis_crypto::classical::ClassicalSignature;
use legalis_crypto::secret::SecretBytes;
use serde::Deserialize;

use super::types::{
    AwsCreateKey, AwsDataKey, AwsEncryptionAlgorithm, AwsKeyListEntry, AwsKeyMetadata, AwsKeyPage,
    AwsKeySpec, AwsKeyState, AwsKeyUsage, AwsMessage, AwsPublicKey, AwsSignature,
    AwsSigningAlgorithm,
};
use crate::error::NetError;
use crate::http::{HttpClient, OsRandom, RandomSource, Request, Response, RetryPolicy};
use crate::kms::digest::classical_digest;
use crate::kms::error::{KmsError, KmsProvider};
use crate::kms::mldsa;
use crate::kms::transport::{Attempt, Caller, retry_after, send_once};
use crate::sigv4::{Credentials, SigV4Signer};

/// The largest message `Sign` accepts as `RAW`.
pub const MAX_RAW_MESSAGE_BYTES: usize = 4096;
/// The largest plaintext `Encrypt` accepts.
pub const MAX_ENCRYPT_PLAINTEXT_BYTES: usize = 4096;
/// The largest answer accepted from the service.
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
/// The largest signature or ciphertext accepted from the service.
const MAX_BLOB_BYTES: usize = 8192;
/// Public keys cached per client (public data only).
const MAX_CACHED_PUBLIC_KEYS: usize = 1024;
const TARGET_PREFIX: &str = "TrentService.";
const CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const PROVIDER: KmsProvider = KmsProvider::AwsKms;

/// Builder of an [`AwsKmsClient`].
pub struct AwsKmsClientBuilder {
    region: String,
    credentials: Option<Credentials>,
    endpoint: Option<String>,
    allow_http: bool,
    http: Option<HttpClient>,
    retry: RetryPolicy,
    random: Arc<dyn RandomSource>,
}

impl fmt::Debug for AwsKmsClientBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKmsClientBuilder")
            .field("region", &self.region)
            .field("credentials", &self.credentials)
            .field("endpoint", &self.endpoint)
            .finish_non_exhaustive()
    }
}

impl AwsKmsClientBuilder {
    /// The credentials (static access key and secret, optionally with an
    /// STS session token). Required: nothing is read from the environment
    /// or instance metadata.
    pub fn credentials(mut self, credentials: Credentials) -> Self {
        self.credentials = Some(credentials);
        self
    }

    /// The endpoint (default `https://kms.<region>.amazonaws.com`; FIPS,
    /// VPC or emulator endpoints go here).
    pub fn endpoint(mut self, url: impl Into<String>) -> Self {
        self.endpoint = Some(url.into().trim_end_matches('/').to_string());
        self
    }

    /// Allow an `http://` endpoint (an emulator on a loopback address).
    /// Plaintexts and data keys then travel in clear text.
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_http = allow;
        self
    }

    /// The HTTP client (TLS options, client certificates, timeouts, clock);
    /// by default one from [`crate::HttpClientOptions::new`]. Redirects are
    /// never followed.
    pub fn http_client(mut self, http: HttpClient) -> Self {
        self.http = Some(http);
        self
    }

    /// How throttled requests (and, for idempotent operations, internal
    /// errors and lost connections) are retried; default
    /// [`RetryPolicy::new`].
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
    /// [`NetError::NotConfigured`] without credentials or with an empty
    /// key, secret or region; [`KmsError::InvalidRequest`] for a malformed
    /// endpoint or an `http://` endpoint without
    /// [`Self::allow_plain_http`]; HTTP client construction errors.
    pub fn build(self) -> Result<AwsKmsClient, NetError> {
        let credentials = self
            .credentials
            .ok_or_else(|| NetError::not_configured("AWS KMS credentials"))?;
        let signer = SigV4Signer::new(credentials, &self.region, "kms")?;
        let endpoint = self
            .endpoint
            .unwrap_or_else(|| format!("https://kms.{}.amazonaws.com", self.region));
        let url = reqwest::Url::parse(&endpoint)
            .map_err(|e| KmsError::invalid(format!("the endpoint: {e}")))?;
        match url.scheme() {
            "https" => {}
            "http" if self.allow_http => {}
            "http" => {
                return Err(KmsError::invalid(
                    "a plain-http endpoint needs allow_plain_http(true)",
                )
                .into());
            }
            other => {
                return Err(
                    KmsError::invalid(format!("unsupported endpoint scheme {other}")).into(),
                );
            }
        }
        if url.path() != "/" || url.query().is_some() || url.host_str().is_none() {
            return Err(KmsError::invalid("the endpoint must be a bare origin").into());
        }
        let http = match self.http {
            Some(http) => http.without_redirects()?,
            None => HttpClient::new(&crate::HttpClientOptions::new())?.without_redirects()?,
        };
        Ok(AwsKmsClient {
            inner: Arc::new(Inner {
                caller: Caller {
                    http,
                    retry: self.retry,
                    random: self.random,
                    provider: PROVIDER,
                },
                signer: Arc::new(signer),
                url: format!("{endpoint}/"),
                public_keys: Mutex::new(HashMap::new()),
            }),
        })
    }
}

struct Inner {
    caller: Caller,
    signer: Arc<SigV4Signer>,
    url: String,
    public_keys: Mutex<HashMap<String, AwsPublicKey>>,
}

/// An AWS KMS client. Keys are addressed as the service addresses them: a
/// key id, key ARN, alias name (`alias/...`) or alias ARN.
///
/// Every signature the service returns is verified locally against the
/// key's public half (fetched with `GetPublicKey` and cached per ARN)
/// before it is returned; a signature that does not verify is
/// [`KmsError::SignatureMismatch`].
#[derive(Clone)]
pub struct AwsKmsClient {
    inner: Arc<Inner>,
}

impl fmt::Debug for AwsKmsClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKmsClient")
            .field("url", &self.inner.url)
            .field("region", &self.inner.signer.region())
            .finish_non_exhaustive()
    }
}

fn is_throttling(code: &str) -> bool {
    matches!(
        code,
        "ThrottlingException" | "Throttling" | "RequestLimitExceeded" | "TooManyRequestsException"
    )
}

fn is_access_denied(code: &str) -> bool {
    matches!(
        code,
        "AccessDeniedException"
            | "UnrecognizedClientException"
            | "InvalidSignatureException"
            | "IncompleteSignature"
            | "MissingAuthenticationToken"
            | "ExpiredTokenException"
            | "InvalidClientTokenId"
            | "KMSAccessDeniedException"
    )
}

fn is_unusable(code: &str) -> bool {
    matches!(
        code,
        "DisabledException"
            | "KMSInvalidStateException"
            | "InvalidKeyUsageException"
            | "IncorrectKeyException"
            | "KeyUnavailableException"
    )
}

/// Classifies an answer of the JSON protocol.
fn classify(response: Response, http: &HttpClient, key: &str) -> Attempt {
    let status = response.status();
    if (200..300).contains(&status) {
        return Attempt::Done(response);
    }
    let json: Option<serde_json::Value> = serde_json::from_slice(response.body()).ok();
    let field = |name: &str| {
        json.as_ref()
            .and_then(|v| v.get(name).or_else(|| v.get(name.to_lowercase())))
            .and_then(serde_json::Value::as_str)
            .map(str::to_string)
    };
    let code = field("__type")
        .map(|t| t.rsplit('#').next().unwrap_or_default().to_string())
        .or_else(|| {
            response
                .header("x-amzn-errortype")
                .map(|t| t.split(':').next().unwrap_or_default().to_string())
        })
        .unwrap_or_else(|| format!("HTTP{status}"));
    let message: String = field("message")
        .or_else(|| field("Message"))
        .unwrap_or_default()
        .chars()
        .take(512)
        .collect();
    if is_throttling(&code) || status == 429 {
        return Attempt::Throttled {
            code,
            retry_after: retry_after(&response, http),
        };
    }
    if is_access_denied(&code) || status == 403 {
        return Attempt::Fatal(
            KmsError::AccessDenied {
                provider: PROVIDER,
                code,
                message,
            }
            .into(),
        );
    }
    if code == "NotFoundException" {
        return Attempt::Fatal(
            KmsError::NotFound {
                provider: PROVIDER,
                key: key.to_string(),
            }
            .into(),
        );
    }
    if status >= 500 {
        let error = KmsError::Service {
            provider: PROVIDER,
            status,
            code,
            message,
        };
        return Attempt::Internal(error);
    }
    if is_unusable(&code) {
        return Attempt::Fatal(
            KmsError::KeyUnusable {
                provider: PROVIDER,
                key: key.to_string(),
                reason: format!("{code}: {message}"),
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

fn malformed(reason: impl Into<String>) -> NetError {
    KmsError::malformed(PROVIDER, reason).into()
}

fn blob(value: &str, what: &str) -> Result<Vec<u8>, NetError> {
    if value.len() > MAX_BLOB_BYTES * 2 {
        return Err(malformed(format!("{what} is too long")));
    }
    B64.decode(value)
        .map_err(|_| malformed(format!("{what} is not base64")))
}

/// The JSON answer of `action`. Actions without output members
/// (`TagResource`, `CreateAlias`, ...) may answer with an empty body.
fn answer_json(action: &str, body: &[u8]) -> Result<serde_json::Value, NetError> {
    if body.iter().all(u8::is_ascii_whitespace) {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_slice(body).map_err(|_| malformed(format!("{action}: the answer is not JSON")))
}

fn check_key_id(key: &str) -> Result<(), NetError> {
    if key.is_empty() || key.len() > 2048 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(
            KmsError::invalid("a KMS key id must be 1 to 2048 printable ASCII characters").into(),
        );
    }
    Ok(())
}

/// Whether the key ARN a `Sign` answer names is the key that was asked
/// for: the same ARN for a key ARN; an ARN of this region ending in
/// `:key/<id>` for a bare key id. An alias can be re-pointed by its owner,
/// so for an alias only the form (a key ARN of this region) is checked.
fn answer_names_requested_key(requested: &str, answered: &str, region: &str) -> bool {
    let Some((prefix, answered_id)) = answered.rsplit_once(":key/") else {
        return false;
    };
    // arn:<partition>:kms:<region>:<account>
    let fields: Vec<&str> = prefix.split(':').collect();
    let well_formed = matches!(
        fields.as_slice(),
        ["arn", partition, "kms", r, account]
            if !partition.is_empty() && *r == region && !account.is_empty()
    ) && !answered_id.is_empty()
        && !answered_id.contains(['/', ':']);
    if !well_formed {
        return false;
    }
    if requested.starts_with("arn:") {
        if requested.contains(":alias/") {
            return true;
        }
        return requested == answered;
    }
    if requested.starts_with("alias/") {
        return true;
    }
    requested == answered_id
}

fn context_json(context: &BTreeMap<String, String>) -> serde_json::Value {
    serde_json::Value::Object(
        context
            .iter()
            .map(|(k, v)| (k.clone(), serde_json::Value::String(v.clone())))
            .collect(),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct MetadataAnswer {
    key_id: String,
    arn: String,
    #[serde(default)]
    key_spec: Option<String>,
    #[serde(default)]
    customer_master_key_spec: Option<String>,
    #[serde(default)]
    key_usage: Option<String>,
    #[serde(default)]
    key_state: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    creation_date: Option<f64>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    signing_algorithms: Option<Vec<String>>,
    #[serde(default)]
    encryption_algorithms: Option<Vec<String>>,
}

impl MetadataAnswer {
    fn into_metadata(self) -> AwsKeyMetadata {
        let created = self
            .creation_date
            .filter(|s| s.is_finite() && *s >= 0.0 && *s < 1.0e11)
            .map_or(UNIX_EPOCH, |s| UNIX_EPOCH + Duration::from_secs(s as u64));
        let spec = self
            .key_spec
            .or(self.customer_master_key_spec)
            .unwrap_or_else(|| "SYMMETRIC_DEFAULT".to_string());
        let state = self.key_state.unwrap_or_else(|| "Enabled".to_string());
        AwsKeyMetadata {
            key_id: self.key_id,
            arn: self.arn,
            key_spec: AwsKeySpec::parse(&spec),
            key_usage: AwsKeyUsage::parse(self.key_usage.as_deref().unwrap_or("ENCRYPT_DECRYPT")),
            enabled: self.enabled.unwrap_or(state == "Enabled"),
            key_state: AwsKeyState::parse(&state),
            creation_date: created,
            description: self.description.unwrap_or_default(),
            signing_algorithms: self.signing_algorithms.unwrap_or_default(),
            encryption_algorithms: self.encryption_algorithms.unwrap_or_default(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct KeyMetadataEnvelope {
    key_metadata: MetadataAnswer,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct PublicKeyAnswer {
    key_id: String,
    public_key: String,
    #[serde(default)]
    key_spec: Option<String>,
    #[serde(default)]
    customer_master_key_spec: Option<String>,
    #[serde(default)]
    key_usage: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SignAnswer {
    key_id: String,
    signature: String,
    signing_algorithm: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VerifyAnswer {
    signature_valid: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EncryptAnswer {
    ciphertext_blob: String,
    #[serde(default)]
    key_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DecryptAnswer {
    plaintext: String,
    #[serde(default)]
    key_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DataKeyAnswer {
    ciphertext_blob: String,
    plaintext: String,
    key_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListKeysAnswer {
    #[serde(default)]
    keys: Option<Vec<ListEntry>>,
    #[serde(default)]
    next_marker: Option<String>,
    #[serde(default)]
    truncated: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListEntry {
    key_id: String,
    key_arn: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TagsAnswer {
    #[serde(default)]
    tags: Option<Vec<TagEntry>>,
    #[serde(default)]
    next_marker: Option<String>,
    #[serde(default)]
    truncated: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct TagEntry {
    tag_key: String,
    tag_value: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct DeletionAnswer {
    #[serde(default)]
    deletion_date: Option<f64>,
}

impl AwsKmsClient {
    /// A builder for `region`.
    pub fn builder(region: impl Into<String>) -> AwsKmsClientBuilder {
        AwsKmsClientBuilder {
            region: region.into(),
            credentials: None,
            endpoint: None,
            allow_http: false,
            http: None,
            retry: RetryPolicy::new(),
            random: Arc::new(OsRandom),
        }
    }

    /// The region.
    pub fn region(&self) -> &str {
        self.inner.signer.region()
    }

    /// One action of the JSON protocol; `key` names the key for errors.
    async fn call(
        &self,
        action: &str,
        key: &str,
        idempotent: bool,
        body: &serde_json::Value,
    ) -> Result<serde_json::Value, NetError> {
        let bytes = serde_json::to_vec(body)
            .map_err(|e| KmsError::invalid(format!("the request body: {e}")))?;
        let target = format!("{TARGET_PREFIX}{action}");
        let http = &self.inner.caller.http;
        let response = self
            .inner
            .caller
            .run(action, idempotent, |_| {
                let request = Request::post(&self.inner.url)
                    .and_then(|r| r.header("x-amz-target", &target))
                    .and_then(|r| r.body(bytes.clone(), CONTENT_TYPE))
                    .map(|r| r.signer(self.inner.signer.clone()));
                async move {
                    match request {
                        Ok(request) => {
                            send_once(http, request, MAX_RESPONSE_BYTES, |response| {
                                classify(response, http, key)
                            })
                            .await
                        }
                        Err(error) => Attempt::Fatal(error),
                    }
                }
            })
            .await?;
        answer_json(action, response.body())
    }

    fn parse<T: serde::de::DeserializeOwned>(
        action: &str,
        value: serde_json::Value,
    ) -> Result<T, NetError> {
        serde_json::from_value(value).map_err(|e| malformed(format!("{action}: {e}")))
    }

    /// Create a key (`CreateKey`). Not retried when its outcome is unknown
    /// ([`KmsError::OutcomeUnknown`]): a retry could create a second key.
    ///
    /// # Errors
    ///
    /// [`KmsError::AccessDenied`], [`KmsError::Service`] (for example
    /// `LimitExceededException`, `UnsupportedOperationException` for a key
    /// spec the region lacks), [`KmsError::OutcomeUnknown`].
    pub async fn create_key(&self, request: &AwsCreateKey) -> Result<AwsKeyMetadata, NetError> {
        if let AwsKeySpec::Other(spec) = &request.key_spec {
            return Err(KmsError::unsupported(format!("creating a {spec} key")).into());
        }
        let mut body = serde_json::json!({
            "KeySpec": request.key_spec.as_str(),
            "KeyUsage": request.key_usage.as_str(),
        });
        if let Some(map) = body.as_object_mut() {
            if !request.description.is_empty() {
                map.insert("Description".into(), request.description.clone().into());
            }
            if !request.tags.is_empty() {
                let tags: Vec<serde_json::Value> = request
                    .tags
                    .iter()
                    .map(|(k, v)| serde_json::json!({ "TagKey": k, "TagValue": v }))
                    .collect();
                map.insert("Tags".into(), serde_json::Value::Array(tags));
            }
        }
        let answer = self.call("CreateKey", "(new key)", false, &body).await?;
        Ok(Self::parse::<KeyMetadataEnvelope>("CreateKey", answer)?
            .key_metadata
            .into_metadata())
    }

    /// Metadata of a key (`DescribeKey`).
    ///
    /// # Errors
    ///
    /// [`KmsError::NotFound`], [`KmsError::AccessDenied`], service errors.
    pub async fn describe_key(&self, key: &str) -> Result<AwsKeyMetadata, NetError> {
        check_key_id(key)?;
        let answer = self
            .call(
                "DescribeKey",
                key,
                true,
                &serde_json::json!({ "KeyId": key }),
            )
            .await?;
        Ok(Self::parse::<KeyMetadataEnvelope>("DescribeKey", answer)?
            .key_metadata
            .into_metadata())
    }

    /// The public half of an asymmetric key (`GetPublicKey`); cached per
    /// ARN.
    ///
    /// # Errors
    ///
    /// As [`Self::describe_key`]; [`KmsError::MalformedResponse`] for a
    /// public key that does not parse.
    pub async fn get_public_key(&self, key: &str) -> Result<AwsPublicKey, NetError> {
        check_key_id(key)?;
        if let Some(cached) = self.cached_public_key(key) {
            return Ok(cached);
        }
        let answer = self
            .call(
                "GetPublicKey",
                key,
                true,
                &serde_json::json!({ "KeyId": key }),
            )
            .await?;
        let parsed: PublicKeyAnswer = Self::parse("GetPublicKey", answer)?;
        let spki_der = blob(&parsed.public_key, "PublicKey")?;
        let spec = parsed
            .key_spec
            .or(parsed.customer_master_key_spec)
            .unwrap_or_default();
        let public = AwsPublicKey {
            arn: parsed.key_id,
            spki_der,
            key_spec: AwsKeySpec::parse(&spec),
            key_usage: AwsKeyUsage::parse(parsed.key_usage.as_deref().unwrap_or_default()),
        };
        if public.classical().is_none() && public.ml_dsa().is_none() {
            return Err(malformed(format!(
                "GetPublicKey: an unusable {} public key",
                public.key_spec
            )));
        }
        if let Some((level, raw)) = public.ml_dsa()
            && raw.len() != level.public_key_len()
        {
            return Err(malformed("GetPublicKey: an ML-DSA key of the wrong length"));
        }
        let mut cache = self
            .inner
            .public_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if cache.len() >= MAX_CACHED_PUBLIC_KEYS {
            cache.clear();
        }
        cache.insert(public.arn.clone(), public.clone());
        Ok(public)
    }

    fn cached_public_key(&self, key: &str) -> Option<AwsPublicKey> {
        // Only ARNs are cached by: an alias can be re-pointed.
        self.inner
            .public_keys
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
    }

    /// One page of the account's keys (`ListKeys`, at most `limit`, 1 to
    /// 1000).
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn list_keys(
        &self,
        limit: u32,
        marker: Option<&str>,
    ) -> Result<AwsKeyPage, NetError> {
        let mut body = serde_json::json!({ "Limit": limit.clamp(1, 1000) });
        if let (Some(marker), Some(map)) = (marker, body.as_object_mut()) {
            map.insert("Marker".into(), marker.into());
        }
        let answer = self.call("ListKeys", "(list)", true, &body).await?;
        let parsed: ListKeysAnswer = Self::parse("ListKeys", answer)?;
        Ok(AwsKeyPage {
            keys: parsed
                .keys
                .unwrap_or_default()
                .into_iter()
                .map(|k| AwsKeyListEntry {
                    key_id: k.key_id,
                    key_arn: k.key_arn,
                })
                .collect(),
            next_marker: parsed
                .next_marker
                .filter(|_| parsed.truncated.unwrap_or(true)),
        })
    }

    /// The tags of a key (`ListResourceTags`, every page, at most 1000
    /// tags).
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn list_tags(&self, key: &str) -> Result<BTreeMap<String, String>, NetError> {
        check_key_id(key)?;
        let mut tags = BTreeMap::new();
        let mut marker: Option<String> = None;
        loop {
            let mut body = serde_json::json!({ "KeyId": key, "Limit": 50 });
            if let (Some(m), Some(map)) = (&marker, body.as_object_mut()) {
                map.insert("Marker".into(), m.clone().into());
            }
            let answer = self.call("ListResourceTags", key, true, &body).await?;
            let parsed: TagsAnswer = Self::parse("ListResourceTags", answer)?;
            for tag in parsed.tags.unwrap_or_default() {
                tags.insert(tag.tag_key, tag.tag_value);
            }
            if tags.len() > 1000 {
                return Err(malformed("ListResourceTags: more than 1000 tags"));
            }
            match parsed
                .next_marker
                .filter(|_| parsed.truncated.unwrap_or(true))
            {
                Some(next) if Some(&next) != marker.as_ref() => marker = Some(next),
                _ => return Ok(tags),
            }
        }
    }

    /// Add or replace tags (`TagResource`).
    ///
    /// # Errors
    ///
    /// Service errors.
    pub async fn tag_key(
        &self,
        key: &str,
        tags: &BTreeMap<String, String>,
    ) -> Result<(), NetError> {
        check_key_id(key)?;
        let tags: Vec<serde_json::Value> = tags
            .iter()
            .map(|(k, v)| serde_json::json!({ "TagKey": k, "TagValue": v }))
            .collect();
        self.call(
            "TagResource",
            key,
            true,
            &serde_json::json!({ "KeyId": key, "Tags": tags }),
        )
        .await?;
        Ok(())
    }

    /// Point an alias (`alias/...`) at a key (`CreateAlias`).
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a name not starting with `alias/`;
    /// service errors (`AlreadyExistsException`).
    pub async fn create_alias(&self, alias: &str, key: &str) -> Result<(), NetError> {
        check_key_id(key)?;
        if !alias.starts_with("alias/") || alias.starts_with("alias/aws/") || alias.len() > 256 {
            return Err(
                KmsError::invalid("an alias name is alias/<name>, not alias/aws/...").into(),
            );
        }
        self.call(
            "CreateAlias",
            key,
            false,
            &serde_json::json!({ "AliasName": alias, "TargetKeyId": key }),
        )
        .await?;
        Ok(())
    }

    /// Rotate the key material of a symmetric key in place
    /// (`RotateKeyOnDemand`): the key id stays, old ciphertexts still
    /// decrypt. Asymmetric keys cannot be rotated in place by the service;
    /// create a new key instead.
    ///
    /// # Errors
    ///
    /// Service errors; [`KmsError::OutcomeUnknown`].
    pub async fn rotate_key_on_demand(&self, key: &str) -> Result<(), NetError> {
        check_key_id(key)?;
        self.call(
            "RotateKeyOnDemand",
            key,
            false,
            &serde_json::json!({ "KeyId": key }),
        )
        .await?;
        Ok(())
    }

    /// Schedule the deletion of a key after `pending_days` (7 to 30)
    /// (`ScheduleKeyDeletion`); returns the deletion time.
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a window outside 7..=30; service
    /// errors.
    pub async fn schedule_key_deletion(
        &self,
        key: &str,
        pending_days: u32,
    ) -> Result<Option<SystemTime>, NetError> {
        check_key_id(key)?;
        if !(7..=30).contains(&pending_days) {
            return Err(KmsError::invalid("the deletion window is 7 to 30 days").into());
        }
        let answer = self
            .call(
                "ScheduleKeyDeletion",
                key,
                true,
                &serde_json::json!({ "KeyId": key, "PendingWindowInDays": pending_days }),
            )
            .await?;
        let parsed: DeletionAnswer = Self::parse("ScheduleKeyDeletion", answer)?;
        Ok(parsed
            .deletion_date
            .filter(|s| s.is_finite() && *s >= 0.0 && *s < 1.0e11)
            .map(|s| UNIX_EPOCH + Duration::from_secs(s as u64)))
    }

    /// Sign with an asymmetric key (`Sign`), then verify the signature
    /// locally against the key's public half.
    ///
    /// The answer must name the key asked for (the same ARN for a key
    /// ARN, an ARN of this region with the same key id for a bare key id;
    /// for an alias, which its owner may re-point, any key ARN of this
    /// region). The public key is the one cached for that ARN, or else
    /// fetched from the same service, so this check protects against a
    /// faulty service; it pins the key against an impersonated one only
    /// when the public key was cached from the genuine service before. To
    /// pin a public key independently of the service, use
    /// [`super::AwsKmsKeyStore`], which verifies against the public key
    /// recorded when the key was registered.
    ///
    /// `Raw` messages are at most [`MAX_RAW_MESSAGE_BYTES`]; classical
    /// algorithms take a `Digest` of their hash length; ML-DSA takes `Raw`
    /// or `ExternalMu`.
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a message form or size the
    /// algorithm does not take; [`KmsError::SignatureMismatch`] when the
    /// returned signature does not verify; [`KmsError::MalformedResponse`]
    /// when the answer names another key or algorithm; service errors.
    pub async fn sign(
        &self,
        key: &str,
        algorithm: AwsSigningAlgorithm,
        message: AwsMessage<'_>,
    ) -> Result<AwsSignature, NetError> {
        check_key_id(key)?;
        let (bytes, message_type) = match (algorithm.classical(), message) {
            (_, AwsMessage::Raw(m)) if m.is_empty() || m.len() > MAX_RAW_MESSAGE_BYTES => {
                return Err(KmsError::invalid(format!(
                    "a RAW message must have 1 to {MAX_RAW_MESSAGE_BYTES} bytes; sign a digest or mu instead"
                ))
                .into());
            }
            (_, AwsMessage::Raw(m)) => (m, "RAW"),
            (Some(c), AwsMessage::Digest(d)) if d.len() == c.digest_len() => (d, "DIGEST"),
            (None, AwsMessage::ExternalMu(mu)) => (&mu[..], "EXTERNAL_MU"),
            _ => {
                return Err(KmsError::invalid(format!(
                    "{algorithm} does not take this message form"
                ))
                .into());
            }
        };
        let body = serde_json::json!({
            "KeyId": key,
            "Message": B64.encode(bytes),
            "MessageType": message_type,
            "SigningAlgorithm": algorithm.as_str(),
        });
        let answer = self.call("Sign", key, true, &body).await?;
        let parsed: SignAnswer = Self::parse("Sign", answer)?;
        if parsed.signing_algorithm != algorithm.as_str() {
            return Err(malformed(format!(
                "Sign: asked for {algorithm}, answered {}",
                parsed.signing_algorithm
            )));
        }
        if !answer_names_requested_key(key, &parsed.key_id, self.region()) {
            return Err(malformed("Sign: the answer names another key"));
        }
        let signature = blob(&parsed.signature, "Signature")?;
        let public = self.get_public_key(&parsed.key_id).await?;
        verify_locally(&public, algorithm, message, &signature)?;
        Ok(AwsSignature {
            arn: parsed.key_id,
            algorithm,
            bytes: signature,
        })
    }

    /// Ask the service to verify a signature (`Verify`); `Ok(false)` when
    /// it does not verify. Prefer local verification with the public key
    /// where possible.
    ///
    /// # Errors
    ///
    /// As [`Self::sign`], except signature mismatches.
    pub async fn verify(
        &self,
        key: &str,
        algorithm: AwsSigningAlgorithm,
        message: AwsMessage<'_>,
        signature: &[u8],
    ) -> Result<bool, NetError> {
        check_key_id(key)?;
        let (bytes, message_type) = match message {
            AwsMessage::Raw(m) => (m, "RAW"),
            AwsMessage::Digest(d) => (d, "DIGEST"),
            AwsMessage::ExternalMu(mu) => (&mu[..], "EXTERNAL_MU"),
        };
        if bytes.is_empty()
            || bytes.len() > MAX_RAW_MESSAGE_BYTES
            || signature.len() > MAX_BLOB_BYTES
        {
            return Err(KmsError::invalid("message or signature out of range").into());
        }
        let body = serde_json::json!({
            "KeyId": key,
            "Message": B64.encode(bytes),
            "MessageType": message_type,
            "Signature": B64.encode(signature),
            "SigningAlgorithm": algorithm.as_str(),
        });
        match self.call("Verify", key, true, &body).await {
            Ok(answer) => Ok(Self::parse::<VerifyAnswer>("Verify", answer)?.signature_valid),
            Err(NetError::Kms(e)) if e.code() == Some("KMSInvalidSignatureException") => Ok(false),
            Err(error) => Err(error),
        }
    }

    /// Encrypt at most [`MAX_ENCRYPT_PLAINTEXT_BYTES`] with a KMS key
    /// (`Encrypt`); `context` is the encryption context (symmetric keys
    /// only; it must be given again to decrypt).
    ///
    /// # Errors
    ///
    /// [`KmsError::InvalidRequest`] for a plaintext out of range or a
    /// context with an RSA key; service errors.
    pub async fn encrypt(
        &self,
        key: &str,
        algorithm: AwsEncryptionAlgorithm,
        plaintext: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Result<Vec<u8>, NetError> {
        check_key_id(key)?;
        if plaintext.is_empty() || plaintext.len() > MAX_ENCRYPT_PLAINTEXT_BYTES {
            return Err(KmsError::invalid(format!(
                "a plaintext must have 1 to {MAX_ENCRYPT_PLAINTEXT_BYTES} bytes"
            ))
            .into());
        }
        let mut body = serde_json::json!({
            "KeyId": key,
            "Plaintext": B64.encode(plaintext),
            "EncryptionAlgorithm": algorithm.as_str(),
        });
        add_context(&mut body, algorithm, context)?;
        let answer = self.call("Encrypt", key, true, &body).await?;
        let parsed: EncryptAnswer = Self::parse("Encrypt", answer)?;
        let _ = parsed.key_id;
        blob(&parsed.ciphertext_blob, "CiphertextBlob")
    }

    /// Decrypt with a KMS key (`Decrypt`); the key is always named, so a
    /// ciphertext of another key is refused rather than decrypted with it.
    ///
    /// # Errors
    ///
    /// Service errors (`InvalidCiphertextException` for a wrong context or
    /// altered ciphertext, `IncorrectKeyException`);
    /// [`KmsError::MalformedResponse`] when the answer names another key.
    pub async fn decrypt(
        &self,
        key: &str,
        algorithm: AwsEncryptionAlgorithm,
        ciphertext: &[u8],
        context: &BTreeMap<String, String>,
    ) -> Result<SecretBytes, NetError> {
        check_key_id(key)?;
        if ciphertext.is_empty() || ciphertext.len() > MAX_BLOB_BYTES {
            return Err(KmsError::invalid("a ciphertext must have 1 to 8192 bytes").into());
        }
        let mut body = serde_json::json!({
            "KeyId": key,
            "CiphertextBlob": B64.encode(ciphertext),
            "EncryptionAlgorithm": algorithm.as_str(),
        });
        add_context(&mut body, algorithm, context)?;
        let answer = self.call("Decrypt", key, true, &body).await?;
        let parsed: DecryptAnswer = Self::parse("Decrypt", answer)?;
        if let Some(answered) = &parsed.key_id
            && key.starts_with("arn:")
            && key.contains(":key/")
            && answered != key
        {
            return Err(malformed("Decrypt: the answer names another key"));
        }
        let plain = zeroize::Zeroizing::new(blob(&parsed.plaintext, "Plaintext")?);
        Ok(SecretBytes::from_slice(&plain))
    }

    /// A fresh 256-bit data key (`GenerateDataKey`, `KeySpec: AES_256`)
    /// under a symmetric KMS key, bound to `context`.
    ///
    /// # Errors
    ///
    /// Service errors; [`KmsError::MalformedResponse`] for a plaintext that
    /// is not 32 bytes.
    pub async fn generate_data_key(
        &self,
        key: &str,
        algorithm: AeadAlgorithm,
        context: &BTreeMap<String, String>,
    ) -> Result<AwsDataKey, NetError> {
        check_key_id(key)?;
        let mut body = serde_json::json!({ "KeyId": key, "KeySpec": "AES_256" });
        add_context(&mut body, AwsEncryptionAlgorithm::SymmetricDefault, context)?;
        let answer = self.call("GenerateDataKey", key, true, &body).await?;
        let parsed: DataKeyAnswer = Self::parse("GenerateDataKey", answer)?;
        let plain = zeroize::Zeroizing::new(blob(&parsed.plaintext, "Plaintext")?);
        let plaintext = SymmetricKey::from_slice(algorithm, &plain)
            .map_err(|_| malformed("GenerateDataKey: the data key is not 32 bytes"))?;
        let ciphertext_blob = blob(&parsed.ciphertext_blob, "CiphertextBlob")?;
        if ciphertext_blob.is_empty() {
            return Err(malformed("GenerateDataKey: an empty ciphertext blob"));
        }
        Ok(AwsDataKey {
            arn: parsed.key_id,
            plaintext,
            ciphertext_blob,
        })
    }
}

fn add_context(
    body: &mut serde_json::Value,
    algorithm: AwsEncryptionAlgorithm,
    context: &BTreeMap<String, String>,
) -> Result<(), NetError> {
    if context.is_empty() {
        return Ok(());
    }
    if algorithm != AwsEncryptionAlgorithm::SymmetricDefault {
        return Err(KmsError::invalid("an encryption context needs a symmetric key").into());
    }
    if let Some(map) = body.as_object_mut() {
        map.insert("EncryptionContext".into(), context_json(context));
    }
    Ok(())
}

/// Verifies what `Sign` returned against the public key.
pub(crate) fn verify_locally(
    public: &AwsPublicKey,
    algorithm: AwsSigningAlgorithm,
    message: AwsMessage<'_>,
    signature: &[u8],
) -> Result<(), NetError> {
    let mismatch = || -> NetError {
        KmsError::SignatureMismatch {
            provider: PROVIDER,
            key: public.arn.clone(),
        }
        .into()
    };
    match algorithm.classical() {
        Some(classical) => {
            let key = public.classical().ok_or_else(mismatch)?;
            let digest = match message {
                AwsMessage::Digest(d) => d.to_vec(),
                AwsMessage::Raw(m) => classical_digest(classical, m)?,
                AwsMessage::ExternalMu(_) => return Err(mismatch()),
            };
            let parsed = if key.key_type() == legalis_crypto::classical::ClassicalKeyType::Rsa {
                ClassicalSignature::from_rsa(classical, signature)
            } else {
                ClassicalSignature::from_ecdsa_der(classical, signature)
            }
            .map_err(|_| mismatch())?;
            key.verify_digest(classical, &digest, &parsed)
                .map_err(|_| mismatch())
        }
        None => {
            let (level, raw) = public.ml_dsa().ok_or_else(mismatch)?;
            let mu = match message {
                AwsMessage::ExternalMu(mu) => *mu,
                AwsMessage::Raw(m) => mldsa::raw_mu(level, &raw, m).map_err(|_| mismatch())?,
                AwsMessage::Digest(_) => return Err(mismatch()),
            };
            if signature.len() != level.signature_len()
                || !mldsa::verify_mu(level, &raw, &mu, signature)
            {
                return Err(mismatch());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    const ID: &str = "1234abcd-12ab-34cd-56ef-1234567890ab";
    const ARN: &str = "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";

    #[test]
    fn sign_answers_must_name_the_requested_key() {
        let region = "eu-west-1";
        // A key ARN binds exactly; a bare id binds the id and the region.
        assert!(answer_names_requested_key(ARN, ARN, region));
        assert!(answer_names_requested_key(ID, ARN, region));
        let other = ARN.replace("1234abcd", "9999abcd");
        assert!(!answer_names_requested_key(ARN, &other, region));
        assert!(!answer_names_requested_key(ID, &other, region));
        let other_account = ARN.replace("111122223333", "444455556666");
        assert!(!answer_names_requested_key(ARN, &other_account, region));
        assert!(answer_names_requested_key(ID, &other_account, region));
        // Another region is refused whatever was asked.
        let elsewhere = ARN.replace("eu-west-1", "us-east-1");
        for requested in [ARN, ID, "alias/signing", "arn:aws:kms:eu-west-1:1:alias/x"] {
            assert!(!answer_names_requested_key(requested, &elsewhere, region));
        }
        // An alias, which may be re-pointed, binds only the form.
        assert!(answer_names_requested_key("alias/signing", ARN, region));
        assert!(answer_names_requested_key(
            "arn:aws:kms:eu-west-1:111122223333:alias/signing",
            ARN,
            region
        ));
        // Malformed answers.
        for answered in [
            "",
            ID,
            "arn:aws:kms:eu-west-1:111122223333:alias/signing",
            "arn:aws:kms:eu-west-1::key/1234abcd-12ab-34cd-56ef-1234567890ab",
            "arn::kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab",
            "arn:aws:s3:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab",
            "arn:aws:kms:eu-west-1:111122223333:key/",
            "arn:aws:kms:eu-west-1:111122223333:key/a/b",
            "arn:aws:kms:eu-west-1:111122223333:extra:key/1234abcd-12ab-34cd-56ef-1234567890ab",
        ] {
            assert!(
                !answer_names_requested_key("alias/signing", answered, region),
                "{answered}"
            );
        }
    }

    proptest! {
        #[test]
        fn key_binding_never_panics(requested in ".{0,80}", answered in ".{0,120}") {
            let _ = answer_names_requested_key(&requested, &answered, "eu-west-1");
        }

        #[test]
        fn well_formed_answers_for_the_requested_id_bind(
            id in "[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}",
            account in "[0-9]{12}",
        ) {
            let arn = format!("arn:aws:kms:eu-west-1:{account}:key/{id}");
            prop_assert!(answer_names_requested_key(&id, &arn, "eu-west-1"));
            prop_assert!(answer_names_requested_key(&arn, &arn, "eu-west-1"));
            prop_assert!(!answer_names_requested_key(&id, &arn, "eu-west-2"));
        }
    }

    fn parse<T: serde::de::DeserializeOwned>(body: &[u8]) -> Result<T, NetError> {
        AwsKmsClient::parse("Test", answer_json("Test", body)?)
    }

    #[test]
    fn empty_answers_are_empty_objects() -> Result<(), NetError> {
        // local-kms answers TagResource with an empty body.
        assert_eq!(answer_json("TagResource", b"")?, serde_json::json!({}));
        assert_eq!(answer_json("TagResource", b" \r\n")?, serde_json::json!({}));
        assert!(answer_json("TagResource", b"<html>").is_err());
        Ok(())
    }

    #[test]
    fn null_lists_are_empty() -> Result<(), NetError> {
        // local-kms answers ListResourceTags with "Tags": null.
        let tags: TagsAnswer = parse(br#"{"Tags":null,"Truncated":false}"#)?;
        assert!(tags.tags.unwrap_or_default().is_empty());
        let keys: ListKeysAnswer = parse(br#"{"Keys":null}"#)?;
        assert!(keys.keys.unwrap_or_default().is_empty());
        let tags: TagsAnswer = parse(br#"{"Tags":[{"TagKey":"a","TagValue":"b"}]}"#)?;
        assert_eq!(tags.tags.map(|t| t.len()), Some(1));
        assert!(parse::<TagsAnswer>(br#"{"Tags":[{"TagKey":1}]}"#).is_err());
        Ok(())
    }

    #[test]
    fn key_ids_and_blobs_are_checked() {
        assert!(check_key_id("").is_err());
        assert!(check_key_id(&"k".repeat(4096)).is_err());
        assert!(check_key_id("alias/statutes").is_ok());
        assert!(blob("not base64!", "PublicKey").is_err());
        assert!(matches!(blob("AAEC", "PublicKey"), Ok(b) if b == [0, 1, 2]));
    }

    proptest! {
        #[test]
        fn answer_parsers_never_panic(body in proptest::collection::vec(any::<u8>(), 0..512)) {
            let _ = parse::<MetadataAnswer>(&body);
            let _ = parse::<KeyMetadataEnvelope>(&body);
            let _ = parse::<PublicKeyAnswer>(&body);
            let _ = parse::<SignAnswer>(&body);
            let _ = parse::<VerifyAnswer>(&body);
            let _ = parse::<EncryptAnswer>(&body);
            let _ = parse::<DecryptAnswer>(&body);
            let _ = parse::<DataKeyAnswer>(&body);
            let _ = parse::<ListKeysAnswer>(&body);
            let _ = parse::<TagsAnswer>(&body);
            let _ = parse::<DeletionAnswer>(&body);
        }

        #[test]
        fn blob_and_key_id_checks_never_panic(text in "\\PC{0,300}") {
            let _ = blob(&text, "x");
            let _ = check_key_id(&text);
        }

        #[test]
        fn tag_lists_round_trip(pairs in proptest::collection::btree_map("[a-z]{1,8}", "[a-z0-9]{0,8}", 0..20)) {
            let tags: Vec<serde_json::Value> = pairs
                .iter()
                .map(|(k, v)| serde_json::json!({ "TagKey": k, "TagValue": v }))
                .collect();
            let body = serde_json::to_vec(&serde_json::json!({ "Tags": tags }))
                .map_err(|e| TestCaseError::fail(e.to_string()))?;
            let parsed: TagsAnswer = parse(&body).map_err(|e| TestCaseError::fail(e.to_string()))?;
            let back: BTreeMap<String, String> = parsed
                .tags
                .unwrap_or_default()
                .into_iter()
                .map(|t| (t.tag_key, t.tag_value))
                .collect();
            prop_assert_eq!(back, pairs);
        }
    }

    const KEY_ARN: &str =
        "arn:aws:kms:eu-west-1:111122223333:key/1234abcd-12ab-34cd-56ef-1234567890ab";

    /// Valid answers of every operation this client parses (AWS KMS API
    /// reference examples, shortened).
    fn answer_samples() -> Vec<Vec<u8>> {
        let metadata = serde_json::json!({
            "KeyId": "1234abcd-12ab-34cd-56ef-1234567890ab",
            "Arn": KEY_ARN,
            "KeySpec": "ECC_NIST_P256",
            "KeyUsage": "SIGN_VERIFY",
            "KeyState": "Enabled",
            "Enabled": true,
            "CreationDate": 1.7e9,
            "SigningAlgorithms": ["ECDSA_SHA_256"],
        });
        [
            serde_json::json!({ "KeyMetadata": metadata }),
            serde_json::json!({
                "KeyId": KEY_ARN,
                "PublicKey": "MFkwEwYHKoZIzj0CAQYIKoZIzj0DAQcDQgAE",
                "KeySpec": "ECC_NIST_P256",
                "KeyUsage": "SIGN_VERIFY",
            }),
            serde_json::json!({
                "KeyId": KEY_ARN,
                "Signature": "MEUCIQDf",
                "SigningAlgorithm": "ECDSA_SHA_256",
            }),
            serde_json::json!({ "SignatureValid": true, "KeyId": KEY_ARN }),
            serde_json::json!({ "CiphertextBlob": "AQIDBA==", "KeyId": KEY_ARN }),
            serde_json::json!({
                "CiphertextBlob": "AQIDBA==",
                "Plaintext": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
                "KeyId": KEY_ARN,
            }),
            serde_json::json!({
                "Keys": [{ "KeyId": "1234abcd-12ab-34cd-56ef-1234567890ab", "KeyArn": KEY_ARN }],
                "NextMarker": "eyJ0IjoxfQ",
                "Truncated": true,
            }),
            serde_json::json!({ "Tags": [{ "TagKey": "status", "TagValue": "active" }] }),
            serde_json::json!({ "KeyId": KEY_ARN, "DeletionDate": 1.8e9 }),
        ]
        .iter()
        .map(|v| v.to_string().into_bytes())
        .collect()
    }

    fn parse_every_answer(body: &[u8]) {
        if let Ok(answer) = parse::<KeyMetadataEnvelope>(body) {
            let _ = answer.key_metadata.into_metadata();
        }
        if let Ok(answer) = parse::<PublicKeyAnswer>(body) {
            let _ = blob(&answer.public_key, "PublicKey");
            let _ = answer_names_requested_key("alias/x", &answer.key_id, "eu-west-1");
        }
        if let Ok(answer) = parse::<SignAnswer>(body) {
            let _ = blob(&answer.signature, "Signature");
        }
        if let Ok(answer) = parse::<DataKeyAnswer>(body) {
            let _ = blob(&answer.plaintext, "Plaintext");
            let _ = blob(&answer.ciphertext_blob, "CiphertextBlob");
        }
        let _ = parse::<VerifyAnswer>(body);
        let _ = parse::<EncryptAnswer>(body);
        let _ = parse::<DecryptAnswer>(body);
        let _ = parse::<ListKeysAnswer>(body);
        let _ = parse::<TagsAnswer>(body);
        let _ = parse::<DeletionAnswer>(body);
    }

    #[test]
    fn answer_samples_parse() {
        let samples = answer_samples();
        assert!(parse::<KeyMetadataEnvelope>(&samples[0]).is_ok());
        assert!(parse::<PublicKeyAnswer>(&samples[1]).is_ok());
        assert!(parse::<SignAnswer>(&samples[2]).is_ok());
        assert!(parse::<VerifyAnswer>(&samples[3]).is_ok());
        assert!(parse::<EncryptAnswer>(&samples[4]).is_ok());
        assert!(parse::<DataKeyAnswer>(&samples[5]).is_ok());
        assert!(parse::<ListKeysAnswer>(&samples[6]).is_ok());
        assert!(parse::<TagsAnswer>(&samples[7]).is_ok());
        assert!(parse::<DeletionAnswer>(&samples[8]).is_ok());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        #[test]
        fn mutated_answers_never_panic(body in crate::fuzz_support::one_mutated_text(answer_samples())) {
            parse_every_answer(&body);
        }

        #[test]
        fn mutated_arns_and_key_ids_never_panic(text in crate::fuzz_support::one_mutated_text(vec![
            KEY_ARN.as_bytes().to_vec(),
            b"alias/statutes".to_vec(),
            b"1234abcd-12ab-34cd-56ef-1234567890ab".to_vec(),
        ])) {
            let text = String::from_utf8_lossy(&text);
            let _ = check_key_id(&text);
            let _ = answer_names_requested_key(&text, KEY_ARN, "eu-west-1");
            let _ = answer_names_requested_key(KEY_ARN, &text, "eu-west-1");
            let _ = answer_names_requested_key("alias/statutes", &text, "eu-west-1");
        }
    }
}
