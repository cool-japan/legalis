//! The key back ends of [`HsmClient`] and its operations.
//!
//! Key types map onto legalis-crypto key specifications:
//!
//! | [`HsmKeyType`] | sizes | key | sign / verify | encrypt / decrypt |
//! |---|---|---|---|---|
//! | `RSA` | 2048, 3072, 4096 | classical RSA | RSA-PSS-SHA256 (raw, for interoperability) | RSA-OAEP-SHA256, short messages, the associated data as label; refused with AWS KMS and Azure Key Vault, where a generated RSA key only signs |
//! | `EC` | 256, 384, 521 | classical ECDSA P-256 / P-384 / P-521 | ECDSA with SHA-256 / 384 / 512, fixed `r ‖ s` | refused: a signing key is not reused for key agreement |
//! | `AES` | 256 | data key, AES-256-GCM | refused | the back end's AEAD envelope with associated data `F(HSM_ENCRYPTION) ‖ F(aad)` |
//!
//! RSA and ECDSA are classical algorithms, not post-quantum, and serve
//! interoperability with systems that need them; ECDSA signatures are
//! malleable and must never serve as identifiers. Post-quantum signing keys
//! (the hybrid Ed25519 + ML-DSA-65 default of legalis-crypto) have their own
//! methods, `generate_post_quantum_signing_key` / `sign_post_quantum` /
//! `verify_post_quantum`, because the 0.1.6 enum [`HsmKeyType`] has no
//! variant for them.
//!
//! Keys that the back end already holds (a software store or cloud service
//! opened again) are found by their key id; their metadata is read from the
//! back end, with an empty label.

use std::path::PathBuf;
use std::str::FromStr;

use legalis_crypto::CryptoError;
use legalis_crypto::aead::{AeadAlgorithm, Envelope};
use legalis_crypto::classical::{
    ClassicalAlgorithm, ClassicalKeySpec, ClassicalKeyType, ClassicalPublicKey, ClassicalSignature,
};
use legalis_crypto::keystore::{
    KeyBackend, KeyInfo, KeySpec, KeyStatus, MemoryKeyStore, PublicKeyMaterial, RawSignInput,
    RawSignatureScheme, SoftwareKeyStore, SoftwareKeyStoreOptions,
};
use legalis_crypto::sign::{PublicKeyId, Signature};

use super::*;
use crate::crypto_contexts::{HSM_ENCRYPTION, HSM_SIGNATURE};
use crate::error::{ServiceError, ServiceResult};

/// How [`HsmClient::connect`] reaches a remote key service: the HTTP client
/// (TLS trust anchors, proxies, timeouts) and whether a plain-`http`
/// endpoint (an emulator on a loopback address) is allowed, plus the
/// options of the software key store.
#[derive(Debug, Clone, Default)]
pub struct HsmConnectOptions {
    http_client: Option<legalis_net::http::HttpClient>,
    allow_plain_http: bool,
    software: Option<SoftwareKeyStoreOptions>,
}

impl HsmConnectOptions {
    /// Default options: HTTPS with the default HTTP client.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The HTTP client for AWS KMS / Azure Key Vault (and the Entra ID token
    /// endpoint).
    #[must_use]
    pub fn http_client(mut self, client: legalis_net::http::HttpClient) -> Self {
        self.http_client = Some(client);
        self
    }

    /// Allow a plain-`http` endpoint (only for an emulator on a loopback
    /// address; never for a real key service).
    #[must_use]
    pub fn allow_plain_http(mut self, allow: bool) -> Self {
        self.allow_plain_http = allow;
        self
    }

    /// Options of the `software` key store (Argon2id cost, lock timeout).
    #[must_use]
    pub fn software_store_options(mut self, options: SoftwareKeyStoreOptions) -> Self {
        self.software = Some(options);
        self
    }
}

/// The back end of an [`HsmClient`], or why there is none.
pub(super) enum BackendSlot {
    Ready(Arc<dyn KeyBackend>),
    Absent(Absent),
}

/// A recorded failure to open the back end, replayed by every operation.
#[derive(Clone)]
pub(super) struct Absent {
    unsupported: bool,
    not_configured: bool,
    message: String,
}

impl Absent {
    fn from_error(err: &ServiceError) -> Self {
        Self {
            unsupported: err.is_unsupported(),
            not_configured: err.is_not_configured(),
            message: match err.backend_error() {
                Some(backend) => backend.what().to_string(),
                None => err.to_string(),
            },
        }
    }

    fn to_error(&self) -> ServiceError {
        if self.unsupported {
            ServiceError::unsupported(self.message.clone())
        } else if self.not_configured {
            ServiceError::not_configured(self.message.clone())
        } else {
            ServiceError::Internal(format!(
                "the HSM back end could not be opened: {}",
                self.message
            ))
        }
    }
}

impl BackendSlot {
    pub(super) fn open(config: &HsmConfig, options: &HsmConnectOptions) -> Self {
        match open_backend(config, options) {
            Ok(backend) => BackendSlot::Ready(backend),
            Err(err) => BackendSlot::Absent(Absent::from_error(&err)),
        }
    }

    fn get(&self) -> ServiceResult<Arc<dyn KeyBackend>> {
        match self {
            BackendSlot::Ready(backend) => Ok(Arc::clone(backend)),
            BackendSlot::Absent(absent) => Err(absent.to_error()),
        }
    }
}

fn normalized(provider: &str) -> String {
    provider
        .trim()
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '_'))
        .flat_map(char::to_lowercase)
        .collect()
}

fn credential<'a>(config: &'a HsmConfig, name: &str, what: &str) -> ServiceResult<&'a str> {
    match config.credentials.get(name).map(String::as_str) {
        Some(value) if !value.is_empty() => Ok(value),
        _ => Err(ServiceError::not_configured(format!(
            "{what} (HSM credential `{name}`)"
        ))),
    }
}

fn open_backend(
    config: &HsmConfig,
    options: &HsmConnectOptions,
) -> ServiceResult<Arc<dyn KeyBackend>> {
    match normalized(&config.provider).as_str() {
        "memory" | "inmemory" => Ok(Arc::new(MemoryKeyStore::new())),
        "software" | "file" | "softwarekeystore" => {
            if config.endpoint.trim().is_empty() {
                return Err(ServiceError::not_configured(
                    "software key store directory (HSM endpoint)",
                ));
            }
            let passphrase = credential(config, "passphrase", "software key store passphrase")?;
            let store = SoftwareKeyStore::open(
                PathBuf::from(&config.endpoint),
                passphrase.as_bytes(),
                options.software.clone().unwrap_or_default(),
            )?;
            Ok(Arc::new(store))
        }
        "awskms" | "kms" => open_aws(config, options),
        "azurekeyvault" | "azurekv" | "keyvault" => open_azure(config, options),
        "pkcs#11" | "pkcs11" => Err(ServiceError::unsupported(
            "PKCS#11 modules need a native driver, which this Pure Rust crate does not load; \
             plug a KeyBackend for the module in with HsmClient::with_backend",
        )),
        "awscloudhsm" | "cloudhsm" => Err(ServiceError::unsupported(
            "AWS CloudHSM is reached through its PKCS#11 / JCE client libraries (native code); \
             use AWS KMS (provider `aws-kms`) or plug a KeyBackend in with HsmClient::with_backend",
        )),
        "" => Err(ServiceError::not_configured("HSM provider")),
        _ => Err(ServiceError::unsupported(format!(
            "HSM provider `{}` (known: memory, software, aws-kms, azure-key-vault)",
            config.provider
        ))),
    }
}

#[cfg(feature = "kms-aws")]
fn open_aws(config: &HsmConfig, options: &HsmConnectOptions) -> ServiceResult<Arc<dyn KeyBackend>> {
    use legalis_net::kms::aws::{AwsKmsClient, AwsKmsKeyStore};
    use legalis_net::sigv4::Credentials;

    let region = credential(config, "region", "AWS region")?;
    let access_key = credential(config, "access_key_id", "AWS access key id")?;
    let secret = credential(config, "secret_access_key", "AWS secret access key")?;
    let mut credentials = Credentials::new(access_key, secret);
    if let Some(token) = config
        .credentials
        .get("session_token")
        .filter(|t| !t.is_empty())
    {
        credentials = credentials.with_session_token(token.clone());
    }
    let mut builder = AwsKmsClient::builder(region)
        .credentials(credentials)
        .allow_plain_http(options.allow_plain_http);
    if !config.endpoint.trim().is_empty() {
        builder = builder.endpoint(config.endpoint.trim());
    }
    if let Some(http) = &options.http_client {
        builder = builder.http_client(http.clone());
    }
    Ok(Arc::new(AwsKmsKeyStore::new(builder.build()?)?))
}

#[cfg(not(feature = "kms-aws"))]
fn open_aws(config: &HsmConfig, options: &HsmConnectOptions) -> ServiceResult<Arc<dyn KeyBackend>> {
    let _ = (config, options);
    Err(ServiceError::unsupported(
        "AWS KMS key store (enable the cargo feature `kms-aws` of legalis-registry)",
    ))
}

#[cfg(feature = "kms-azure")]
fn open_azure(
    config: &HsmConfig,
    options: &HsmConnectOptions,
) -> ServiceResult<Arc<dyn KeyBackend>> {
    use legalis_net::kms::azure::{KeyVaultClient, KeyVaultKeyStore};
    use legalis_net::kms::entra::EntraClientCredentials;

    if config.endpoint.trim().is_empty() {
        return Err(ServiceError::not_configured(
            "Azure Key Vault URL (HSM endpoint)",
        ));
    }
    let tenant = credential(config, "tenant_id", "Entra ID tenant")?;
    let client_id = credential(config, "client_id", "Entra ID client id")?;
    let secret = credential(config, "client_secret", "Entra ID client secret")?;
    let mut tokens = EntraClientCredentials::builder(tenant, client_id, secret)
        .allow_plain_http(options.allow_plain_http);
    if let Some(host) = config
        .credentials
        .get("authority_host")
        .filter(|h| !h.is_empty())
    {
        tokens = tokens.authority_host(host.clone());
    }
    if let Some(http) = &options.http_client {
        tokens = tokens.http_client(http.clone());
    }
    let mut builder = KeyVaultClient::builder(config.endpoint.trim())
        .token_source(Arc::new(tokens.build()?))
        .allow_plain_http(options.allow_plain_http);
    if let Some(http) = &options.http_client {
        builder = builder.http_client(http.clone());
    }
    Ok(Arc::new(KeyVaultKeyStore::new(builder.build()?)?))
}

#[cfg(not(feature = "kms-azure"))]
fn open_azure(
    config: &HsmConfig,
    options: &HsmConnectOptions,
) -> ServiceResult<Arc<dyn KeyBackend>> {
    let _ = (config, options);
    Err(ServiceError::unsupported(
        "Azure Key Vault key store (enable the cargo feature `kms-azure` of legalis-registry)",
    ))
}

fn spec_for(key_type: HsmKeyType, key_size: u32) -> ServiceResult<KeySpec> {
    let spec = match (key_type, key_size) {
        (HsmKeyType::RSA, 2048) => KeySpec::Classical(ClassicalKeySpec::Rsa2048),
        (HsmKeyType::RSA, 3072) => KeySpec::Classical(ClassicalKeySpec::Rsa3072),
        (HsmKeyType::RSA, 4096) => KeySpec::Classical(ClassicalKeySpec::Rsa4096),
        (HsmKeyType::EC, 256) => KeySpec::Classical(ClassicalKeySpec::EcP256),
        (HsmKeyType::EC, 384) => KeySpec::Classical(ClassicalKeySpec::EcP384),
        (HsmKeyType::EC, 521) => KeySpec::Classical(ClassicalKeySpec::EcP521),
        (HsmKeyType::AES, 256) => KeySpec::DataKey(AeadAlgorithm::Aes256Gcm),
        (key_type, size) => {
            return Err(ServiceError::invalid(format!(
                "{key_type:?} keys of {size} bits are not available (RSA: 2048, 3072, 4096; EC: 256, 384, 521; AES: 256)"
            )));
        }
    };
    Ok(spec)
}

/// The classical signature algorithm of a key.
fn signature_algorithm(public: &ClassicalPublicKey) -> ClassicalAlgorithm {
    match public.key_type() {
        ClassicalKeyType::EcP256 => ClassicalAlgorithm::EcdsaP256Sha256,
        ClassicalKeyType::EcP384 => ClassicalAlgorithm::EcdsaP384Sha384,
        ClassicalKeyType::EcP521 => ClassicalAlgorithm::EcdsaP521Sha512,
        _ => ClassicalAlgorithm::RsaPssSha256,
    }
}

/// The associated data of a value sealed through the HSM client:
/// `F(HSM_ENCRYPTION) || F(aad)` with `F(x) = u64be(len(x)) || x`.
fn sealing_aad(aad: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HSM_ENCRYPTION.len() + aad.len() + 16);
    for part in [HSM_ENCRYPTION.as_bytes(), aad] {
        out.extend_from_slice(&(part.len() as u64).to_be_bytes());
        out.extend_from_slice(part);
    }
    out
}

fn created_at(info: &KeyInfo) -> DateTime<Utc> {
    DateTime::<Utc>::from(info.created_at())
}

impl HsmClient {
    pub(super) fn from_slot(config: HsmConfig, slot: BackendSlot) -> Self {
        Self {
            config,
            keys: Arc::new(Mutex::new(HashMap::new())),
            backend: Mutex::new(slot),
        }
    }

    /// Open the back end named by `config.provider` now, reporting why it
    /// cannot be used.
    ///
    /// # Errors
    ///
    /// [`ServiceError::NotConfigured`] for a missing endpoint or credential
    /// (see [`HsmConfig`] for the names); [`ServiceError::Unsupported`] for
    /// PKCS#11, AWS CloudHSM, an unknown provider, or a cloud provider whose
    /// cargo feature is off; the back end's own errors (for example a wrong
    /// software-store passphrase).
    pub fn connect(config: HsmConfig, options: HsmConnectOptions) -> ServiceResult<Self> {
        let backend = open_backend(&config, &options)?;
        Ok(Self::from_slot(config, BackendSlot::Ready(backend)))
    }

    /// A client on a back end supplied by the caller: the seam for key
    /// stores this crate does not open itself (a PKCS#11 adapter, another
    /// cloud service). `config.provider` is then only a label.
    pub fn with_backend(config: HsmConfig, backend: Arc<dyn KeyBackend>) -> Self {
        Self::from_slot(config, BackendSlot::Ready(backend))
    }

    /// The configuration this client was made from.
    pub fn config(&self) -> &HsmConfig {
        &self.config
    }

    /// The key back end, for operations the 0.1.6 interface has no words
    /// for (post-quantum signing keys, key rotation, envelope encryption).
    ///
    /// # Errors
    ///
    /// The error that kept the back end from opening.
    pub fn key_backend(&self) -> ServiceResult<Arc<dyn KeyBackend>> {
        lock(&self.backend).get()
    }

    /// The back end, the key id and the metadata of a key: one generated
    /// through this client, or one the back end already holds (a software
    /// store or cloud service opened again), whose metadata is then read
    /// from the back end (with an empty label) and remembered.
    fn key(&self, key_id: &str) -> ServiceResult<(Arc<dyn KeyBackend>, PublicKeyId, HsmKey)> {
        let backend = self.key_backend()?;
        let known = lock(&self.keys).get(key_id).cloned();
        if let Some(key) = known {
            let id = PublicKeyId::from_str(key_id)?;
            return Ok((backend, id, key));
        }
        let not_found = || ServiceError::invalid(format!("Key not found: {key_id}"));
        let id = PublicKeyId::from_str(key_id).map_err(|_| not_found())?;
        let info = match backend.key_info(&id) {
            Ok(info) => info,
            Err(CryptoError::KeyNotFound { .. }) => return Err(not_found()),
            Err(err) => return Err(err.into()),
        };
        let (key_type, key_size) = describe(info.public_key()).ok_or_else(|| {
            ServiceError::invalid(format!(
                "key {key_id} is not an RSA, EC or AES-256-GCM key (use HsmClient::key_backend)"
            ))
        })?;
        let key = HsmKey {
            key_id: key_id.to_string(),
            key_type,
            label: String::new(),
            created_at: created_at(&info),
            key_size,
            exportable: false,
        };
        if info.status() == KeyStatus::Active {
            lock(&self.keys).insert(key.key_id.clone(), key.clone());
        }
        Ok((backend, id, key))
    }

    /// Generate a key (see the table in the module documentation).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a size the key type does not
    /// have; the back end's errors (absent back end, a cloud service that
    /// does not offer the key type).
    pub fn try_generate_key(
        &self,
        label: String,
        key_type: HsmKeyType,
        key_size: u32,
    ) -> ServiceResult<HsmKey> {
        let spec = spec_for(key_type, key_size)?;
        let backend = self.key_backend()?;
        let info = backend.generate(spec)?;
        let key = HsmKey {
            key_id: info.key_id().to_string(),
            key_type,
            label,
            created_at: created_at(&info),
            key_size,
            exportable: false,
        };
        lock(&self.keys).insert(key.key_id.clone(), key.clone());
        Ok(key)
    }

    /// Sign `data` with an RSA or EC key.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown key or an AES key; the
    /// back end's errors (a retired key, a remote failure).
    pub fn try_sign(&self, key_id: &str, data: &[u8]) -> ServiceResult<Vec<u8>> {
        let (backend, id, key) = self.key(key_id)?;
        let public = classical_public(&*backend, &id, &key)?;
        let algorithm = signature_algorithm(&public);
        Ok(backend.sign_raw(
            &id,
            RawSignatureScheme::Classical(algorithm),
            RawSignInput::Message(data),
        )?)
    }

    /// Verify a signature of [`HsmClient::try_sign`]: `Ok(true)` only for a
    /// valid signature by this key over `data`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown key or an AES key;
    /// errors reading the public key.
    pub fn try_verify(&self, key_id: &str, data: &[u8], signature: &[u8]) -> ServiceResult<bool> {
        let (backend, id, key) = self.key(key_id)?;
        let public = classical_public(&*backend, &id, &key)?;
        let algorithm = signature_algorithm(&public);
        let Ok(signature) = ClassicalSignature::from_bytes(algorithm, signature) else {
            return Ok(false);
        };
        match public.verify(algorithm, data, &signature) {
            Ok(()) => Ok(true),
            Err(CryptoError::VerificationFailed { .. }) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }

    /// Encrypt `data` (see [`HsmClient::try_encrypt_with_aad`]; no
    /// associated data).
    ///
    /// # Errors
    ///
    /// As for [`HsmClient::try_encrypt_with_aad`].
    pub fn try_encrypt(&self, key_id: &str, data: &[u8]) -> ServiceResult<Vec<u8>> {
        self.try_encrypt_with_aad(key_id, data, b"")
    }

    /// Encrypt `data` with an AES key (the back end's AEAD envelope, bound
    /// to `aad`) or an RSA key (RSA-OAEP-SHA256, `aad` as the label).
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown key;
    /// [`ServiceError::Unsupported`] for EC keys, which are ECDSA signing
    /// keys and are not reused for key agreement, and for associated data
    /// with an RSA key whose back end has no RSA-OAEP labels (AWS KMS, Azure
    /// Key Vault), and for an RSA key the back end keeps for signing (every
    /// RSA key generated in those two), because the result could not be
    /// decrypted; the back end's
    /// errors (a retired key, a message too long for RSA-OAEP).
    pub fn try_encrypt_with_aad(
        &self,
        key_id: &str,
        data: &[u8],
        aad: &[u8],
    ) -> ServiceResult<Vec<u8>> {
        let (backend, id, key) = self.key(key_id)?;
        match key.key_type {
            HsmKeyType::AES => Ok(backend.seal(&id, data, &sealing_aad(aad))?),
            HsmKeyType::RSA => {
                // Encryption needs only the public key, so it would succeed
                // with a key the back end does not decrypt with, and with a
                // label it does not take back: the data would be lost.
                if !backend.can_rsa_oaep_unwrap(&id)? {
                    return Err(ServiceError::unsupported(
                        "encryption with this RSA key (the back end keeps it for signing; \
                         use an AES key)",
                    ));
                }
                if !aad.is_empty() && !backend.supports_rsa_oaep_labels() {
                    return Err(ServiceError::unsupported(
                        "associated data with an RSA key of this back end (it has no \
                         RSA-OAEP labels; use an AES key)",
                    ));
                }
                let public = classical_public(&*backend, &id, &key)?;
                Ok(public.rsa_oaep_encrypt_with_label(data, aad)?)
            }
            HsmKeyType::EC => Err(ServiceError::unsupported(
                "encryption with an EC key (it is a signing key; use an AES or RSA key)",
            )),
        }
    }

    /// Decrypt `encrypted_data` (no associated data).
    ///
    /// # Errors
    ///
    /// As for [`HsmClient::try_decrypt_with_aad`].
    pub fn try_decrypt(&self, key_id: &str, encrypted_data: &[u8]) -> ServiceResult<Vec<u8>> {
        self.try_decrypt_with_aad(key_id, encrypted_data, b"")
    }

    /// Decrypt what [`HsmClient::try_encrypt_with_aad`] produced with the
    /// same key and `aad`.
    ///
    /// # Errors
    ///
    /// [`ServiceError::Crypto`] with a verification failure for altered
    /// data, other associated data or another key;
    /// [`ServiceError::InvalidInput`] for an unknown key;
    /// [`ServiceError::Unsupported`] for EC keys, and for associated data
    /// with an RSA key whose back end has no RSA-OAEP labels (AWS KMS,
    /// Azure Key Vault).
    pub fn try_decrypt_with_aad(
        &self,
        key_id: &str,
        encrypted_data: &[u8],
        aad: &[u8],
    ) -> ServiceResult<Vec<u8>> {
        let (backend, id, key) = self.key(key_id)?;
        match key.key_type {
            HsmKeyType::AES => Ok(backend
                .open(&id, encrypted_data, &sealing_aad(aad))?
                .expose()
                .to_vec()),
            HsmKeyType::RSA => Ok(backend
                .rsa_oaep_unwrap_with_label(&id, encrypted_data, aad)?
                .expose()
                .to_vec()),
            HsmKeyType::EC => Err(ServiceError::unsupported(
                "decryption with an EC key (it is a signing key; use an AES or RSA key)",
            )),
        }
    }

    /// Retire a key in the back end and forget it here.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for an unknown key; the back end's
    /// errors (the key stays listed when retirement fails).
    pub fn try_delete_key(&self, key_id: &str) -> ServiceResult<()> {
        let (backend, id, _) = self.key(key_id)?;
        backend.retire(&id)?;
        lock(&self.keys).remove(key_id);
        Ok(())
    }

    /// The nonce of a value sealed by an AES key of a legalis-crypto store
    /// (`LGAE` envelope), if the bytes are one.
    pub(super) fn envelope_nonce(sealed: &[u8]) -> Option<Vec<u8>> {
        Envelope::from_bytes(sealed)
            .ok()
            .map(|envelope| envelope.nonce().to_vec())
    }

    /// The type of a key of this client or its back end.
    pub(super) fn key_type_of(&self, key_id: &str) -> Option<HsmKeyType> {
        self.key(key_id).ok().map(|(_, _, key)| key.key_type)
    }

    /// Generate a post-quantum signing key in the back end: the hybrid
    /// Ed25519 + ML-DSA-65 default of legalis-crypto (`KeySpec::signing()`),
    /// in which both halves must verify. Returns its key id. Such keys have
    /// no [`HsmKeyType`] (a 0.1.6 enum without a post-quantum variant), so
    /// they are not in [`HsmClient::list_keys`]; use them with
    /// [`HsmClient::sign_post_quantum`] / [`HsmClient::verify_post_quantum`].
    ///
    /// # Errors
    ///
    /// The back end's errors (for example a cloud service that offers no
    /// hybrid keys: AWS KMS and Azure Key Vault do not).
    pub fn generate_post_quantum_signing_key(&self) -> ServiceResult<String> {
        Ok(self
            .key_backend()?
            .generate(KeySpec::signing())?
            .key_id()
            .to_string())
    }

    /// Sign `data` with a post-quantum (or any legalis-crypto) signing key
    /// of the back end, under the context
    /// [`crate::crypto_contexts::HSM_SIGNATURE`]. Returns the encoded
    /// signature.
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a malformed key id; the back end's
    /// errors (unknown, retired or non-signing key).
    pub fn sign_post_quantum(&self, key_id: &str, data: &[u8]) -> ServiceResult<Vec<u8>> {
        let id = PublicKeyId::from_str(key_id)
            .map_err(|_| ServiceError::invalid(format!("Key not found: {key_id}")))?;
        Ok(self
            .key_backend()?
            .sign(&id, HSM_SIGNATURE, data)?
            .to_bytes())
    }

    /// Verify a signature of [`HsmClient::sign_post_quantum`]: `Ok(true)`
    /// only for a valid signature by this key over `data` under
    /// [`crate::crypto_contexts::HSM_SIGNATURE`].
    ///
    /// # Errors
    ///
    /// [`ServiceError::InvalidInput`] for a malformed key id or a key that is
    /// not a signing key; the back end's errors.
    pub fn verify_post_quantum(
        &self,
        key_id: &str,
        data: &[u8],
        signature: &[u8],
    ) -> ServiceResult<bool> {
        let id = PublicKeyId::from_str(key_id)
            .map_err(|_| ServiceError::invalid(format!("Key not found: {key_id}")))?;
        let PublicKeyMaterial::Signing(public) = self.key_backend()?.public_key(&id)? else {
            return Err(ServiceError::invalid(format!(
                "key {key_id} is not a signing key"
            )));
        };
        let Ok(signature) = Signature::from_bytes(signature) else {
            return Ok(false);
        };
        match public.verify(HSM_SIGNATURE, data, &signature) {
            Ok(()) => Ok(true),
            Err(CryptoError::VerificationFailed { .. }) => Ok(false),
            Err(err) => Err(err.into()),
        }
    }
}

/// The [`HsmKeyType`] and size of a stored key, if it has one.
fn describe(public: &PublicKeyMaterial) -> Option<(HsmKeyType, u32)> {
    match public {
        PublicKeyMaterial::Classical(key) => match key.key_type() {
            ClassicalKeyType::EcP256 => Some((HsmKeyType::EC, 256)),
            ClassicalKeyType::EcP384 => Some((HsmKeyType::EC, 384)),
            ClassicalKeyType::EcP521 => Some((HsmKeyType::EC, 521)),
            ClassicalKeyType::Rsa => key
                .rsa_bits()
                .and_then(|bits| u32::try_from(bits).ok())
                .map(|bits| (HsmKeyType::RSA, bits)),
            _ => None,
        },
        PublicKeyMaterial::DataKey(descriptor)
            if descriptor.algorithm() == AeadAlgorithm::Aes256Gcm =>
        {
            Some((HsmKeyType::AES, 256))
        }
        _ => None,
    }
}

fn classical_public(
    backend: &dyn KeyBackend,
    id: &PublicKeyId,
    key: &HsmKey,
) -> ServiceResult<ClassicalPublicKey> {
    match backend.public_key(id)? {
        PublicKeyMaterial::Classical(public) => Ok(public),
        _ => Err(ServiceError::invalid(format!(
            "{:?} key {} cannot sign or verify",
            key.key_type, key.key_id
        ))),
    }
}
