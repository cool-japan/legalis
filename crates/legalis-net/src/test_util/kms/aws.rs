//! An AWS KMS mock with real keys (feature `test-util` with `kms-aws`).

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use legalis_crypto::aead::{AeadAlgorithm, Envelope, KeyId, SymmetricKey, open, seal};
use legalis_crypto::classical::{ClassicalAlgorithm, ClassicalKeySpec, ClassicalPrivateKey};
use ml_dsa::common::array::Array;
use ml_dsa::{MlDsa44, MlDsa65, MlDsa87, MlDsaParams, Seed};
use zeroize::Zeroizing;

use super::der::ml_dsa_spki;
use super::sigv4_check::{Identity, json_error, verify};
use crate::error::NetError;
use crate::http::HttpClient;
use crate::test_util::http_server::{MockHttpServer, MockResponse, RecordedRequest};

const ACCOUNT: &str = "111122223333";
const BLOB_MAGIC: &[u8; 4] = b"MKMS";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Level {
    L44,
    L65,
    L87,
}

enum Material {
    Classical(Box<ClassicalPrivateKey>),
    MlDsa {
        level: Level,
        seed: Zeroizing<[u8; 32]>,
    },
    Symmetric(Vec<SymmetricKey>),
}

struct MockKey {
    key_id: String,
    arn: String,
    spec: String,
    usage: String,
    state: String,
    created: u64,
    description: String,
    tags: BTreeMap<String, String>,
    material: Material,
}

#[derive(Default)]
struct State {
    keys: BTreeMap<String, MockKey>,
    aliases: BTreeMap<String, String>,
    failing: VecDeque<(u16, String)>,
    tamper_signatures: usize,
    substitute_signer: Option<String>,
    calls: Vec<String>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A running AWS KMS mock; stops when dropped.
///
/// It serves the KMS JSON protocol on plain HTTP at `127.0.0.1:0` and
/// checks every request as the service does: the SigV4 signature is
/// recomputed for the configured key, region and service `kms` (and the
/// session token, when one is configured). Keys are real: ECDSA P-256 /
/// P-384 and RSA 2048 / 3072 / 4096 through legalis-crypto, ML-DSA-44 / 65 /
/// 87 through the `ml-dsa` crate (`RAW` messages with the empty context and
/// `EXTERNAL_MU`), and symmetric keys as AES-256 keys with in-place
/// rotation (ciphertext blobs are this mock's own format, not the
/// service's).
///
/// Operations: `CreateKey`, `DescribeKey`, `GetPublicKey`, `ListKeys`,
/// `ListResourceTags`, `TagResource`, `CreateAlias`, `Sign`, `Verify`,
/// `Encrypt`, `Decrypt`, `GenerateDataKey`, `RotateKeyOnDemand`,
/// `ScheduleKeyDeletion`, `DisableKey`, `EnableKey`. Failures are injected
/// with [`Self::fail_requests`], [`Self::tamper_signatures`] and
/// [`Self::answer_sign_with`].
///
/// ```
/// # fn main() -> Result<(), legalis_net::NetError> {
/// use legalis_net::test_util::kms::MockAwsKms;
///
/// let mock = MockAwsKms::start("us-east-1", "AKID", "secret")?;
/// assert!(mock.endpoint().starts_with("http://127.0.0.1:"));
/// assert_eq!(mock.key_count(), 0);
/// # Ok(())
/// # }
/// ```
pub struct MockAwsKms {
    server: MockHttpServer,
    state: Arc<Mutex<State>>,
}

impl std::fmt::Debug for MockAwsKms {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockAwsKms")
            .field("endpoint", &self.endpoint())
            .finish_non_exhaustive()
    }
}

impl MockAwsKms {
    /// Start a mock accepting requests signed with this key for `region`.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails.
    pub fn start(region: &str, access_key: &str, secret: &str) -> Result<Self, NetError> {
        Self::start_with(region, access_key, secret, None)
    }

    /// Like [`Self::start`], also requiring this STS session token.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails.
    pub fn start_with_session_token(
        region: &str,
        access_key: &str,
        secret: &str,
        token: &str,
    ) -> Result<Self, NetError> {
        Self::start_with(region, access_key, secret, Some(token.to_string()))
    }

    fn start_with(
        region: &str,
        access_key: &str,
        secret: &str,
        session_token: Option<String>,
    ) -> Result<Self, NetError> {
        let server = MockHttpServer::start()?;
        let state = Arc::new(Mutex::new(State::default()));
        let identity = Arc::new(Identity {
            access_key: access_key.to_string(),
            secret: secret.to_string(),
            session_token,
            region: region.to_string(),
            service: "kms",
        });
        let handler_state = Arc::clone(&state);
        server
            .on("POST", "/")
            .respond_with(move |request| handle(&identity, &handler_state, request));
        Ok(Self { server, state })
    }

    /// The endpoint for
    /// [`crate::kms::aws::AwsKmsClientBuilder::endpoint`].
    pub fn endpoint(&self) -> String {
        self.server.base_url()
    }

    /// An HTTP client for this mock (proxies disabled).
    ///
    /// # Errors
    ///
    /// HTTP client construction errors.
    pub fn http_client(&self) -> Result<HttpClient, NetError> {
        HttpClient::new(&self.server.client_options())
    }

    /// How many keys exist (pending deletion included).
    pub fn key_count(&self) -> usize {
        lock(&self.state).keys.len()
    }

    /// The tags of a key (by key id or ARN).
    pub fn tags(&self, key: &str) -> BTreeMap<String, String> {
        let state = lock(&self.state);
        resolve(&state, key)
            .and_then(|id| state.keys.get(&id))
            .map(|k| k.tags.clone())
            .unwrap_or_default()
    }

    /// Answer the next `times` requests with this HTTP status and error
    /// type (for example `400 ThrottlingException`).
    pub fn fail_requests(&self, status: u16, code: &str, times: usize) {
        let mut state = lock(&self.state);
        for _ in 0..times {
            state.failing.push_back((status, code.to_string()));
        }
    }

    /// Return a corrupted signature from the next `times` `Sign` calls (a
    /// faulty or impersonated service).
    pub fn tamper_signatures(&self, times: usize) {
        lock(&self.state).tamper_signatures += times;
    }

    /// Answer the next `Sign` call with a signature by the key `key` (by
    /// key id or ARN) and that key's ARN, whatever key was asked for (an
    /// impersonated or misrouting service).
    pub fn answer_sign_with(&self, key: &str) {
        lock(&self.state).substitute_signer = Some(key.to_string());
    }

    /// The `X-Amz-Target` actions received, in order.
    pub fn calls(&self) -> Vec<String> {
        lock(&self.state).calls.clone()
    }
}

type Answer = Result<serde_json::Value, MockResponse>;

fn ok(value: serde_json::Value) -> MockResponse {
    MockResponse::json(200, &value).header("content-type", "application/x-amz-json-1.1")
}

fn bad(code: &str, message: &str) -> MockResponse {
    json_error(400, code, message)
}

fn handle(identity: &Identity, state: &Mutex<State>, request: &RecordedRequest) -> MockResponse {
    let target = request
        .header("x-amz-target")
        .unwrap_or_default()
        .to_string();
    lock(state).calls.push(target.clone());
    if let Err(response) = verify(identity, request) {
        return response;
    }
    if request.header("content-type") != Some("application/x-amz-json-1.1") {
        return bad("SerializationException", "wrong content type");
    }
    if let Some((status, code)) = lock(state).failing.pop_front() {
        return json_error(status, &code, "injected failure");
    }
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(request.body()) else {
        return bad("SerializationException", "the body is not JSON");
    };
    let mut state = lock(state);
    let action = target.strip_prefix("TrentService.").unwrap_or_default();
    let answer = match action {
        "CreateKey" => create_key(&mut state, &identity.region, &body),
        "DescribeKey" => with_key(&state, &body, |k| {
            Ok(serde_json::json!({ "KeyMetadata": metadata(k) }))
        }),
        "GetPublicKey" => with_key(&state, &body, get_public_key),
        "ListKeys" => list_keys(&state, &body),
        "ListResourceTags" => with_key(&state, &body, |k| {
            let tags: Vec<_> = k
                .tags
                .iter()
                .map(|(key, value)| serde_json::json!({ "TagKey": key, "TagValue": value }))
                .collect();
            Ok(serde_json::json!({ "Tags": tags, "Truncated": false }))
        }),
        "TagResource" => tag_resource(&mut state, &body),
        "CreateAlias" => create_alias(&mut state, &body),
        "Sign" => sign(&mut state, &body),
        "Verify" => with_key(&state, &body, |k| verify_signature(k, &body)),
        "Encrypt" => with_key(&state, &body, |k| encrypt(k, &body)),
        "Decrypt" => decrypt(&state, &body),
        "GenerateDataKey" => with_key(&state, &body, |k| generate_data_key(k, &body)),
        "RotateKeyOnDemand" => with_key_mut(&mut state, &body, |k| match &mut k.material {
            Material::Symmetric(versions) => {
                let key = SymmetricKey::generate(AeadAlgorithm::Aes256Gcm)
                    .map_err(|_| json_error(500, "KMSInternalException", "rng"))?;
                versions.push(key);
                Ok(serde_json::json!({ "KeyId": k.arn }))
            }
            _ => Err(bad(
                "UnsupportedOperationException",
                "only symmetric keys rotate on demand",
            )),
        }),
        "ScheduleKeyDeletion" => with_key_mut(&mut state, &body, |k| {
            let days = body
                .get("PendingWindowInDays")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(30);
            if !(7..=30).contains(&days) {
                return Err(bad(
                    "ValidationException",
                    "PendingWindowInDays must be 7 to 30",
                ));
            }
            k.state = "PendingDeletion".into();
            Ok(
                serde_json::json!({ "KeyId": k.arn, "DeletionDate": now() + days * 86_400, "KeyState": "PendingDeletion", "PendingWindowInDays": days }),
            )
        }),
        "DisableKey" => with_key_mut(&mut state, &body, |k| {
            k.state = "Disabled".into();
            Ok(serde_json::json!({}))
        }),
        "EnableKey" => with_key_mut(&mut state, &body, |k| {
            k.state = "Enabled".into();
            Ok(serde_json::json!({}))
        }),
        _ => Err(bad("UnknownOperationException", "unknown target")),
    };
    match answer {
        Ok(value) => ok(value),
        Err(response) => response,
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

fn uuid() -> Result<String, MockResponse> {
    let mut bytes = [0_u8; 16];
    legalis_crypto::rand::fill_random(&mut bytes)
        .map_err(|_| json_error(500, "KMSInternalException", "rng"))?;
    let h = hex::encode(bytes);
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    ))
}

fn resolve(state: &State, key: &str) -> Option<String> {
    let alias = key
        .strip_prefix("arn:aws:kms:")
        .and_then(|rest| rest.split_once(":alias/"))
        .map(|(_, name)| format!("alias/{name}"))
        .or_else(|| key.starts_with("alias/").then(|| key.to_string()));
    if let Some(alias) = alias {
        return state.aliases.get(&alias).cloned();
    }
    let id = key.rsplit("key/").next().unwrap_or(key);
    state.keys.contains_key(id).then(|| id.to_string())
}

fn key_field(body: &serde_json::Value) -> Result<&str, MockResponse> {
    body.get("KeyId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad("ValidationException", "KeyId is missing"))
}

fn not_found(key: &str) -> MockResponse {
    bad("NotFoundException", &format!("Key '{key}' does not exist"))
}

fn with_key(state: &State, body: &serde_json::Value, f: impl FnOnce(&MockKey) -> Answer) -> Answer {
    let key = key_field(body)?;
    let id = resolve(state, key).ok_or_else(|| not_found(key))?;
    let k = state.keys.get(&id).ok_or_else(|| not_found(key))?;
    f(k)
}

fn with_key_mut(
    state: &mut State,
    body: &serde_json::Value,
    f: impl FnOnce(&mut MockKey) -> Answer,
) -> Answer {
    let key = key_field(body)?;
    let id = resolve(state, key).ok_or_else(|| not_found(key))?;
    let k = state.keys.get_mut(&id).ok_or_else(|| not_found(key))?;
    f(k)
}

fn usable(k: &MockKey) -> Result<(), MockResponse> {
    match k.state.as_str() {
        "Enabled" => Ok(()),
        "Disabled" => Err(bad("DisabledException", &format!("{} is disabled.", k.arn))),
        other => Err(bad(
            "KMSInvalidStateException",
            &format!("{} is {other}", k.arn),
        )),
    }
}

fn metadata(k: &MockKey) -> serde_json::Value {
    let signing: Vec<&str> = if k.usage != "SIGN_VERIFY" {
        Vec::new()
    } else {
        match k.spec.as_str() {
            "ECC_NIST_P256" => vec!["ECDSA_SHA_256"],
            "ECC_NIST_P384" => vec!["ECDSA_SHA_384"],
            s if s.starts_with("ML_DSA") => vec!["ML_DSA_SHAKE_256"],
            _ => vec![
                "RSASSA_PSS_SHA_256",
                "RSASSA_PSS_SHA_384",
                "RSASSA_PSS_SHA_512",
                "RSASSA_PKCS1_V1_5_SHA_256",
                "RSASSA_PKCS1_V1_5_SHA_384",
                "RSASSA_PKCS1_V1_5_SHA_512",
            ],
        }
    };
    let encryption: Vec<&str> = match (k.spec.as_str(), k.usage.as_str()) {
        ("SYMMETRIC_DEFAULT", _) => vec!["SYMMETRIC_DEFAULT"],
        (_, "ENCRYPT_DECRYPT") => vec!["RSAES_OAEP_SHA_1", "RSAES_OAEP_SHA_256"],
        _ => Vec::new(),
    };
    let mut value = serde_json::json!({
        "AWSAccountId": ACCOUNT,
        "KeyId": k.key_id,
        "Arn": k.arn,
        "CreationDate": k.created,
        "Enabled": k.state == "Enabled",
        "Description": k.description,
        "KeyUsage": k.usage,
        "KeyState": k.state,
        "Origin": "AWS_KMS",
        "KeyManager": "CUSTOMER",
        "KeySpec": k.spec,
        "CustomerMasterKeySpec": k.spec,
        "MultiRegion": false,
    });
    if let Some(map) = value.as_object_mut() {
        if !signing.is_empty() {
            map.insert("SigningAlgorithms".into(), serde_json::json!(signing));
        }
        if !encryption.is_empty() {
            map.insert("EncryptionAlgorithms".into(), serde_json::json!(encryption));
        }
    }
    value
}

fn internal(_: impl std::fmt::Debug) -> MockResponse {
    json_error(500, "KMSInternalException", "internal error")
}

fn create_key(state: &mut State, region: &str, body: &serde_json::Value) -> Answer {
    let spec = body
        .get("KeySpec")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("SYMMETRIC_DEFAULT")
        .to_string();
    let usage = body
        .get("KeyUsage")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("ENCRYPT_DECRYPT")
        .to_string();
    let classical = |s: ClassicalKeySpec| -> Result<Material, MockResponse> {
        Ok(Material::Classical(Box::new(
            ClassicalPrivateKey::generate(s).map_err(internal)?,
        )))
    };
    let ml_dsa = |level: Level| -> Result<Material, MockResponse> {
        let mut seed = Zeroizing::new([0_u8; 32]);
        legalis_crypto::rand::fill_random(seed.as_mut()).map_err(internal)?;
        Ok(Material::MlDsa { level, seed })
    };
    let material = match (spec.as_str(), usage.as_str()) {
        ("SYMMETRIC_DEFAULT", "ENCRYPT_DECRYPT") => Material::Symmetric(vec![
            SymmetricKey::generate(AeadAlgorithm::Aes256Gcm).map_err(internal)?,
        ]),
        ("ECC_NIST_P256", "SIGN_VERIFY") => classical(ClassicalKeySpec::EcP256)?,
        ("ECC_NIST_P384", "SIGN_VERIFY") => classical(ClassicalKeySpec::EcP384)?,
        ("RSA_2048", "SIGN_VERIFY" | "ENCRYPT_DECRYPT") => classical(ClassicalKeySpec::Rsa2048)?,
        ("RSA_3072", "SIGN_VERIFY" | "ENCRYPT_DECRYPT") => classical(ClassicalKeySpec::Rsa3072)?,
        ("RSA_4096", "SIGN_VERIFY" | "ENCRYPT_DECRYPT") => classical(ClassicalKeySpec::Rsa4096)?,
        ("ML_DSA_44", "SIGN_VERIFY") => ml_dsa(Level::L44)?,
        ("ML_DSA_65", "SIGN_VERIFY") => ml_dsa(Level::L65)?,
        ("ML_DSA_87", "SIGN_VERIFY") => ml_dsa(Level::L87)?,
        _ => {
            return Err(bad(
                "ValidationException",
                &format!("KeySpec {spec} with KeyUsage {usage} is not supported"),
            ));
        }
    };
    let key_id = uuid()?;
    let arn = format!("arn:aws:kms:{region}:{ACCOUNT}:key/{key_id}");
    let mut tags = BTreeMap::new();
    if let Some(list) = body.get("Tags").and_then(serde_json::Value::as_array) {
        for tag in list {
            let (Some(k), Some(v)) = (
                tag.get("TagKey").and_then(serde_json::Value::as_str),
                tag.get("TagValue").and_then(serde_json::Value::as_str),
            ) else {
                return Err(bad("TagException", "malformed tag"));
            };
            tags.insert(k.to_string(), v.to_string());
        }
    }
    let key = MockKey {
        key_id: key_id.clone(),
        arn,
        spec,
        usage,
        state: "Enabled".into(),
        created: now(),
        description: body
            .get("Description")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_string(),
        tags,
        material,
    };
    let value = serde_json::json!({ "KeyMetadata": metadata(&key) });
    state.keys.insert(key_id, key);
    Ok(value)
}

fn ml_dsa_public<P: MlDsaParams>(seed: &[u8; 32]) -> Vec<u8> {
    let seed: Seed = Array::from(*seed);
    let key = ml_dsa::SigningKey::<P>::from_seed(&seed);
    key.expanded_key().verifying_key().encode().to_vec()
}

fn ml_dsa_public_key(level: Level, seed: &[u8; 32]) -> Vec<u8> {
    match level {
        Level::L44 => ml_dsa_public::<MlDsa44>(seed),
        Level::L65 => ml_dsa_public::<MlDsa65>(seed),
        Level::L87 => ml_dsa_public::<MlDsa87>(seed),
    }
}

fn spki(k: &MockKey) -> Result<Vec<u8>, MockResponse> {
    match &k.material {
        Material::Classical(key) => Ok(key.public_key().to_spki_der().to_vec()),
        Material::MlDsa { level, seed } => {
            let oid_last = match level {
                Level::L44 => 17,
                Level::L65 => 18,
                Level::L87 => 19,
            };
            Ok(ml_dsa_spki(oid_last, &ml_dsa_public_key(*level, seed)))
        }
        Material::Symmetric(_) => Err(bad(
            "UnsupportedOperationException",
            "a symmetric key has no public key",
        )),
    }
}

fn get_public_key(k: &MockKey) -> Answer {
    let der = spki(k)?;
    Ok(serde_json::json!({
        "KeyId": k.arn,
        "PublicKey": B64.encode(der),
        "KeySpec": k.spec,
        "CustomerMasterKeySpec": k.spec,
        "KeyUsage": k.usage,
    }))
}

fn list_keys(state: &State, body: &serde_json::Value) -> Answer {
    let limit = body
        .get("Limit")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 1000) as usize;
    let marker = body.get("Marker").and_then(serde_json::Value::as_str);
    let mut keys: Vec<&MockKey> = state.keys.values().collect();
    keys.sort_by(|a, b| a.key_id.cmp(&b.key_id));
    let start = marker
        .and_then(|m| keys.iter().position(|k| k.key_id.as_str() > m))
        .unwrap_or(if marker.is_some() { keys.len() } else { 0 });
    let page: Vec<&MockKey> = keys.iter().skip(start).take(limit).copied().collect();
    let truncated = start + page.len() < keys.len();
    let mut value = serde_json::json!({
        "Keys": page.iter().map(|k| serde_json::json!({ "KeyId": k.key_id, "KeyArn": k.arn })).collect::<Vec<_>>(),
        "Truncated": truncated,
    });
    if let (true, Some(last), Some(map)) = (truncated, page.last(), value.as_object_mut()) {
        map.insert("NextMarker".into(), last.key_id.clone().into());
    }
    Ok(value)
}

fn tag_resource(state: &mut State, body: &serde_json::Value) -> Answer {
    let tags = body
        .get("Tags")
        .and_then(serde_json::Value::as_array)
        .cloned()
        .unwrap_or_default();
    with_key_mut(state, body, |k| {
        for tag in tags {
            let (Some(name), Some(value)) = (
                tag.get("TagKey").and_then(serde_json::Value::as_str),
                tag.get("TagValue").and_then(serde_json::Value::as_str),
            ) else {
                return Err(bad("TagException", "malformed tag"));
            };
            if name.starts_with("aws:") {
                return Err(bad("TagException", "aws: tags are reserved"));
            }
            k.tags.insert(name.to_string(), value.to_string());
        }
        Ok(serde_json::json!({}))
    })
}

fn create_alias(state: &mut State, body: &serde_json::Value) -> Answer {
    let alias = body
        .get("AliasName")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad("ValidationException", "AliasName is missing"))?
        .to_string();
    let target = body
        .get("TargetKeyId")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad("ValidationException", "TargetKeyId is missing"))?;
    let id = resolve(state, target).ok_or_else(|| not_found(target))?;
    if state.aliases.contains_key(&alias) {
        return Err(bad("AlreadyExistsException", "the alias exists"));
    }
    state.aliases.insert(alias, id);
    Ok(serde_json::json!({}))
}

fn classical_algorithm(name: &str) -> Option<ClassicalAlgorithm> {
    Some(match name {
        "ECDSA_SHA_256" => ClassicalAlgorithm::EcdsaP256Sha256,
        "ECDSA_SHA_384" => ClassicalAlgorithm::EcdsaP384Sha384,
        "RSASSA_PSS_SHA_256" => ClassicalAlgorithm::RsaPssSha256,
        "RSASSA_PSS_SHA_384" => ClassicalAlgorithm::RsaPssSha384,
        "RSASSA_PSS_SHA_512" => ClassicalAlgorithm::RsaPssSha512,
        "RSASSA_PKCS1_V1_5_SHA_256" => ClassicalAlgorithm::RsaPkcs1v15Sha256,
        "RSASSA_PKCS1_V1_5_SHA_384" => ClassicalAlgorithm::RsaPkcs1v15Sha384,
        "RSASSA_PKCS1_V1_5_SHA_512" => ClassicalAlgorithm::RsaPkcs1v15Sha512,
        _ => return None,
    })
}

struct SignInput {
    algorithm: String,
    message: Vec<u8>,
    message_type: String,
}

fn sign_input(body: &serde_json::Value) -> Result<SignInput, MockResponse> {
    let algorithm = body
        .get("SigningAlgorithm")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| bad("ValidationException", "SigningAlgorithm is missing"))?
        .to_string();
    let message = body
        .get("Message")
        .and_then(serde_json::Value::as_str)
        .and_then(|m| B64.decode(m).ok())
        .ok_or_else(|| bad("ValidationException", "Message is missing or not base64"))?;
    if message.is_empty() || message.len() > 4096 {
        return Err(bad(
            "ValidationException",
            "Message must have 1 to 4096 bytes",
        ));
    }
    let message_type = body
        .get("MessageType")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("RAW")
        .to_string();
    Ok(SignInput {
        algorithm,
        message,
        message_type,
    })
}

fn ml_dsa_sign_with<P: MlDsaParams>(
    seed: &[u8; 32],
    input: &SignInput,
) -> Result<Vec<u8>, MockResponse> {
    let seed: Seed = Array::from(*seed);
    let key = ml_dsa::SigningKey::<P>::from_seed(&seed);
    let expanded = key.expanded_key();
    let signature = match input.message_type.as_str() {
        // The service's RAW: pure ML-DSA, empty context (μ computed by the
        // ml-dsa crate, independently of the client's μ code).
        "RAW" => expanded
            .sign_deterministic(&input.message, b"")
            .map_err(internal)?,
        "EXTERNAL_MU" => {
            let mu: [u8; 64] = input
                .message
                .as_slice()
                .try_into()
                .map_err(|_| bad("ValidationException", "EXTERNAL_MU must be 64 bytes"))?;
            expanded.sign_mu_deterministic(&Array::from(mu))
        }
        _ => {
            return Err(bad(
                "ValidationException",
                "ML_DSA_SHAKE_256 takes RAW or EXTERNAL_MU",
            ));
        }
    };
    Ok(signature.encode().to_vec())
}

fn sign_with(k: &MockKey, input: &SignInput) -> Result<Vec<u8>, MockResponse> {
    usable(k)?;
    if k.usage != "SIGN_VERIFY" {
        return Err(bad(
            "InvalidKeyUsageException",
            "the key is not a signing key",
        ));
    }
    match &k.material {
        Material::MlDsa { level, seed } => {
            if input.algorithm != "ML_DSA_SHAKE_256" {
                return Err(bad(
                    "InvalidKeyUsageException",
                    "wrong algorithm for ML-DSA",
                ));
            }
            match level {
                Level::L44 => ml_dsa_sign_with::<MlDsa44>(seed, input),
                Level::L65 => ml_dsa_sign_with::<MlDsa65>(seed, input),
                Level::L87 => ml_dsa_sign_with::<MlDsa87>(seed, input),
            }
        }
        Material::Classical(key) => {
            let algorithm = classical_algorithm(&input.algorithm)
                .filter(|a| key.public_key().supports(*a))
                .ok_or_else(|| bad("InvalidKeyUsageException", "wrong algorithm for the key"))?;
            let signature = match input.message_type.as_str() {
                "RAW" => key.sign(algorithm, &input.message),
                "DIGEST" => key.sign_digest(algorithm, &input.message),
                _ => return Err(bad("ValidationException", "wrong MessageType")),
            }
            .map_err(|_| bad("ValidationException", "the digest has the wrong length"))?;
            if algorithm.ec_curve().is_some() {
                signature.to_der().map_err(internal)
            } else {
                Ok(signature.as_bytes().to_vec())
            }
        }
        Material::Symmetric(_) => Err(bad(
            "InvalidKeyUsageException",
            "a symmetric key cannot sign",
        )),
    }
}

fn sign(state: &mut State, body: &serde_json::Value) -> Answer {
    let input = sign_input(body)?;
    let tamper = state.tamper_signatures > 0;
    let substitute = state.substitute_signer.take();
    let key = match &substitute {
        Some(other) => other.as_str(),
        None => key_field(body)?,
    };
    let id = resolve(state, key).ok_or_else(|| not_found(key))?;
    let k = state.keys.get(&id).ok_or_else(|| not_found(key))?;
    let arn = k.arn.clone();
    let mut signature = sign_with(k, &input)?;
    if tamper {
        state.tamper_signatures -= 1;
        if let Some(last) = signature.last_mut() {
            *last ^= 0x01;
        }
    }
    Ok(serde_json::json!({
        "KeyId": arn,
        "Signature": B64.encode(signature),
        "SigningAlgorithm": input.algorithm,
    }))
}

fn verify_signature(k: &MockKey, body: &serde_json::Value) -> Answer {
    let input = sign_input(body)?;
    let signature = body
        .get("Signature")
        .and_then(serde_json::Value::as_str)
        .and_then(|s| B64.decode(s).ok())
        .ok_or_else(|| bad("ValidationException", "Signature is missing"))?;
    usable(k)?;
    let valid = match &k.material {
        Material::Classical(key) => {
            let algorithm = classical_algorithm(&input.algorithm)
                .ok_or_else(|| bad("InvalidKeyUsageException", "wrong algorithm"))?;
            let parsed = if algorithm.ec_curve().is_some() {
                legalis_crypto::classical::ClassicalSignature::from_ecdsa_der(algorithm, &signature)
            } else {
                legalis_crypto::classical::ClassicalSignature::from_rsa(algorithm, &signature)
            };
            parsed.is_ok_and(|sig| match input.message_type.as_str() {
                "DIGEST" => key
                    .public_key()
                    .verify_digest(algorithm, &input.message, &sig)
                    .is_ok(),
                _ => key
                    .public_key()
                    .verify(algorithm, &input.message, &sig)
                    .is_ok(),
            })
        }
        Material::MlDsa { .. } => {
            // Re-sign deterministically is not a verification; verify μ.
            let pk_der = spki(k)?;
            let spki = crate::x509::SubjectPublicKeyInfo::from_der(&pk_der).map_err(internal)?;
            let pk = spki.key_bytes().to_vec();
            ml_dsa_verify(k, &pk, &input, &signature)?
        }
        Material::Symmetric(_) => {
            return Err(bad(
                "InvalidKeyUsageException",
                "a symmetric key cannot verify",
            ));
        }
    };
    if valid {
        Ok(
            serde_json::json!({ "KeyId": k.arn, "SignatureValid": true, "SigningAlgorithm": input.algorithm }),
        )
    } else {
        Err(bad(
            "KMSInvalidSignatureException",
            "the signature is not valid",
        ))
    }
}

fn ml_dsa_verify_with<P: MlDsaParams>(pk: &[u8], input: &SignInput, signature: &[u8]) -> bool {
    let Ok(encoded) = ml_dsa::EncodedVerifyingKey::<P>::try_from(pk) else {
        return false;
    };
    let key = ml_dsa::VerifyingKey::<P>::decode(&encoded);
    let Ok(encoded) = ml_dsa::EncodedSignature::<P>::try_from(signature) else {
        return false;
    };
    let Some(sig) = ml_dsa::Signature::<P>::decode(&encoded) else {
        return false;
    };
    match input.message_type.as_str() {
        "EXTERNAL_MU" => <[u8; 64]>::try_from(input.message.as_slice())
            .is_ok_and(|mu| key.verify_mu(&Array::from(mu), &sig)),
        _ => key.verify_with_context(&input.message, b"", &sig),
    }
}

fn ml_dsa_verify(
    k: &MockKey,
    pk: &[u8],
    input: &SignInput,
    signature: &[u8],
) -> Result<bool, MockResponse> {
    let Material::MlDsa { level, .. } = &k.material else {
        return Err(internal("not ML-DSA"));
    };
    Ok(match level {
        Level::L44 => ml_dsa_verify_with::<MlDsa44>(pk, input, signature),
        Level::L65 => ml_dsa_verify_with::<MlDsa65>(pk, input, signature),
        Level::L87 => ml_dsa_verify_with::<MlDsa87>(pk, input, signature),
    })
}

/// The canonical form of an encryption context (sorted JSON).
fn context_bytes(body: &serde_json::Value) -> Result<Vec<u8>, MockResponse> {
    let mut map = BTreeMap::new();
    if let Some(context) = body.get("EncryptionContext") {
        let object = context
            .as_object()
            .ok_or_else(|| bad("ValidationException", "EncryptionContext is not an object"))?;
        for (k, v) in object {
            let v = v
                .as_str()
                .ok_or_else(|| bad("ValidationException", "context values are strings"))?;
            map.insert(k.clone(), v.to_string());
        }
    }
    serde_json::to_vec(&map).map_err(internal)
}

fn symmetric_encrypt(
    k: &MockKey,
    plaintext: &[u8],
    context: &[u8],
) -> Result<Vec<u8>, MockResponse> {
    let Material::Symmetric(versions) = &k.material else {
        return Err(internal("not symmetric"));
    };
    let version = versions.len() - 1;
    let key = versions.last().ok_or_else(|| internal("no version"))?;
    let key_id = KeyId::new(k.key_id.clone()).map_err(internal)?;
    let envelope = seal(key, &key_id, plaintext, context).map_err(internal)?;
    let mut blob = BLOB_MAGIC.to_vec();
    blob.extend_from_slice(k.key_id.as_bytes());
    blob.push(u8::try_from(version).map_err(internal)?);
    blob.extend_from_slice(&envelope.to_bytes());
    Ok(blob)
}

fn encrypt(k: &MockKey, body: &serde_json::Value) -> Answer {
    usable(k)?;
    if k.usage != "ENCRYPT_DECRYPT" {
        return Err(bad("InvalidKeyUsageException", "the key does not encrypt"));
    }
    let plaintext = body
        .get("Plaintext")
        .and_then(serde_json::Value::as_str)
        .and_then(|p| B64.decode(p).ok())
        .ok_or_else(|| bad("ValidationException", "Plaintext is missing"))?;
    if plaintext.is_empty() || plaintext.len() > 4096 {
        return Err(bad(
            "ValidationException",
            "Plaintext must have 1 to 4096 bytes",
        ));
    }
    let algorithm = body
        .get("EncryptionAlgorithm")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("SYMMETRIC_DEFAULT");
    let blob = match (&k.material, algorithm) {
        (Material::Symmetric(_), "SYMMETRIC_DEFAULT") => {
            symmetric_encrypt(k, &plaintext, &context_bytes(body)?)?
        }
        (Material::Classical(key), "RSAES_OAEP_SHA_256") => key
            .public_key()
            .rsa_oaep_encrypt(&plaintext)
            .map_err(|_| bad("ValidationException", "the plaintext is too long"))?,
        _ => {
            return Err(bad(
                "InvalidKeyUsageException",
                "wrong algorithm for the key",
            ));
        }
    };
    Ok(serde_json::json!({
        "KeyId": k.arn,
        "CiphertextBlob": B64.encode(blob),
        "EncryptionAlgorithm": algorithm,
    }))
}

fn decrypt(state: &State, body: &serde_json::Value) -> Answer {
    let blob = body
        .get("CiphertextBlob")
        .and_then(serde_json::Value::as_str)
        .and_then(|b| B64.decode(b).ok())
        .ok_or_else(|| bad("ValidationException", "CiphertextBlob is missing"))?;
    let invalid = || bad("InvalidCiphertextException", "");
    let named = body
        .get("KeyId")
        .and_then(serde_json::Value::as_str)
        .map(|key| resolve(state, key).ok_or_else(|| not_found(key)))
        .transpose()?;
    let algorithm = body
        .get("EncryptionAlgorithm")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("SYMMETRIC_DEFAULT");
    if algorithm == "SYMMETRIC_DEFAULT" {
        if blob.len() < 4 + 36 + 1 || &blob[..4] != BLOB_MAGIC {
            return Err(invalid());
        }
        let key_id = String::from_utf8_lossy(&blob[4..40]).into_owned();
        if named.as_ref().is_some_and(|n| *n != key_id) {
            return Err(bad(
                "IncorrectKeyException",
                "the ciphertext was made with another key",
            ));
        }
        let k = state.keys.get(&key_id).ok_or_else(invalid)?;
        usable(k)?;
        let Material::Symmetric(versions) = &k.material else {
            return Err(invalid());
        };
        let key = versions.get(usize::from(blob[40])).ok_or_else(invalid)?;
        let envelope = Envelope::from_bytes(&blob[41..]).map_err(|_| invalid())?;
        let id = KeyId::new(key_id).map_err(internal)?;
        let plain = Zeroizing::new(
            open(key, &id, &envelope, &context_bytes(body)?).map_err(|_| invalid())?,
        );
        return Ok(serde_json::json!({
            "KeyId": k.arn,
            "Plaintext": B64.encode(plain.as_slice()),
            "EncryptionAlgorithm": "SYMMETRIC_DEFAULT",
        }));
    }
    let id = named.ok_or_else(|| bad("ValidationException", "KeyId is required for RSA"))?;
    let k = state.keys.get(&id).ok_or_else(invalid)?;
    usable(k)?;
    match (&k.material, algorithm, k.usage.as_str()) {
        (Material::Classical(key), "RSAES_OAEP_SHA_256", "ENCRYPT_DECRYPT") => {
            let plain = key.rsa_oaep_decrypt(&blob).map_err(|_| invalid())?;
            Ok(serde_json::json!({
                "KeyId": k.arn,
                "Plaintext": B64.encode(plain.expose()),
                "EncryptionAlgorithm": algorithm,
            }))
        }
        _ => Err(bad(
            "InvalidKeyUsageException",
            "wrong algorithm for the key",
        )),
    }
}

fn generate_data_key(k: &MockKey, body: &serde_json::Value) -> Answer {
    usable(k)?;
    if !matches!(k.material, Material::Symmetric(_)) {
        return Err(bad("InvalidKeyUsageException", "not a symmetric key"));
    }
    let spec = body.get("KeySpec").and_then(serde_json::Value::as_str);
    let bytes = body
        .get("NumberOfBytes")
        .and_then(serde_json::Value::as_u64);
    let len = match (spec, bytes) {
        (Some("AES_256"), None) => 32,
        (Some("AES_128"), None) => 16,
        (None, Some(n)) if (1..=1024).contains(&n) => n as usize,
        _ => return Err(bad("ValidationException", "KeySpec or NumberOfBytes")),
    };
    let mut plain = Zeroizing::new(vec![0_u8; len]);
    legalis_crypto::rand::fill_random(plain.as_mut_slice()).map_err(internal)?;
    let blob = symmetric_encrypt(k, &plain, &context_bytes(body)?)?;
    Ok(serde_json::json!({
        "KeyId": k.arn,
        "Plaintext": B64.encode(plain.as_slice()),
        "CiphertextBlob": B64.encode(blob),
    }))
}
