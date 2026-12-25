//! [`KeyVaultKeyStore`]: legalis-crypto's `KeyBackend` on Azure Key Vault.

use std::fmt;
use std::time::SystemTime;

use legalis_crypto::CryptoError;
use legalis_crypto::aead::{AeadAlgorithm, SymmetricKey};
use legalis_crypto::classical::{
    ClassicalKeySpec, ClassicalKeyType, ClassicalPrivateKey, ClassicalSignature,
};
use legalis_crypto::kem::{KemCiphertext, KemSharedSecret, RecipientSecretKey};
use legalis_crypto::keystore::{
    GeneratedDataKey, KeyBackend, KeyInfo, KeySpec, KeyStatus, PublicKeyMaterial, RawSignInput,
    RawSignatureScheme,
};
use legalis_crypto::secret::SecretBytes;
use legalis_crypto::sign::{PublicKeyId, Signature, SigningKey};

use super::client::{KeyVaultClient, KeyVaultKeyUpdate};
use super::types::{
    KeyVaultCreateKey, KeyVaultCurve, KeyVaultEncryptionAlgorithm, KeyVaultKey,
    KeyVaultKeyOperation, KeyVaultSignatureAlgorithm,
};
use crate::error::NetError;
use crate::kms::KmsError;
use crate::kms::bridge::Bridge;
use crate::kms::digest::classical_digest;
use crate::kms::envelope::{
    DATA_KEY_DOMAIN, SEAL_DOMAIN, WrapService, binding, encode_wrapped_data_key, open_with_dek,
    parse_sealed, parse_wrapped_data_key, seal_with_dek, split_bound_key,
};
use crate::kms::error::to_crypto;
use crate::kms::store::{
    Entry, Index, KmsStoreOptions, MANAGED_VALUE, RETIRED_VALUE, RsaKeyUsage, TAG_AEAD,
    TAG_MANAGED, TAG_PREDECESSOR, TAG_STATUS, aead_from, data_key_descriptor, predecessor_from,
    retired, status_from, unusable,
};

const BACKEND_NAME: &str = "azure-key-vault";
/// Domain of the data-key descriptor handle of a wrapping key version.
const DESCRIPTOR_DOMAIN: &[u8] = b"legalis-net/kms/azure/data-key-descriptor/v1";
/// Size of the RSA key that wraps data keys.
const WRAPPING_KEY_BITS: u32 = 3072;
const WRAP: KeyVaultEncryptionAlgorithm = KeyVaultEncryptionAlgorithm::RsaOaep256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// EC or RSA signing key.
    Signing { key_type: ClassicalKeyType },
    /// RSA key-wrapping key used through `rsa_oaep_unwrap`.
    Wrapping,
    /// RSA key-wrapping key presented as a legalis-crypto data key.
    DataKey { aead: AeadAlgorithm },
}

/// A legalis-crypto [`KeyBackend`] whose keys live in Azure Key Vault (or
/// a Managed HSM) and never leave it.
///
/// | `KeySpec` | Key Vault key | Operations |
/// |---|---|---|
/// | `Classical(EcP256 / EcP384)` | `EC` P-256 / P-384, `sign`, `verify` | `sign_raw(Classical(ES256 / ES384))` |
/// | `Classical(Rsa*)` | `RSA`, usage from [`KmsStoreOptions::rsa_usage`] | `sign_raw` (RS*, PS*) or `rsa_oaep_unwrap` |
/// | `DataKey(aead)` | `RSA` 3072, `wrapKey`, `unwrapKey`, `encrypt`, `decrypt` | `seal` / `open`, `decrypt_data_key`, [`Self::generate_wrapped_data_key`] |
///
/// Key Vault offers no post-quantum algorithm: post-quantum signing keys
/// are [`CryptoError::Unsupported`] here (AWS KMS offers ML-DSA). Data
/// keys are generated locally and wrapped with RSA-OAEP-256 by the
/// service, together with a 32-byte binding to the caller's context; the
/// unwrapped binding is compared before the data key is used.
///
/// A key version is one legalis-crypto key; its service identifier is
/// `name/version`. Retirement removes the version's signing and wrapping
/// operations in the service (verification and unwrapping remain) and tags
/// it; rotation creates a new version with `rotate` and retires the old
/// one.
pub struct KeyVaultKeyStore {
    client: KeyVaultClient,
    options: KmsStoreOptions,
    index: Index<Kind>,
    bridge: Bridge,
}

impl fmt::Debug for KeyVaultKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyVaultKeyStore")
            .field("client", &self.client)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

fn split_native(native: &str) -> (String, String) {
    match native.split_once('/') {
        Some((name, version)) => (name.to_string(), version.to_string()),
        None => (native.to_string(), String::new()),
    }
}

fn crypto(reason: impl fmt::Display) -> NetError {
    NetError::Crypto {
        reason: reason.to_string(),
    }
}

fn random_name() -> Result<String, CryptoError> {
    let mut bytes = [0_u8; 12];
    legalis_crypto::rand::fill_random(&mut bytes)?;
    Ok(format!("legalis-{}", hex::encode(bytes)))
}

/// An index entry for a key version.
fn entry_from(key: &KeyVaultKey, default_aead: AeadAlgorithm) -> Result<Entry<Kind>, NetError> {
    let native = format!("{}/{}", key.name(), key.version());
    let tags = key.tags();
    let enabled = key.enabled();
    let status = status_from(enabled, tags);
    let can_wrap = key.permits(&KeyVaultKeyOperation::WrapKey)
        || key.permits(&KeyVaultKeyOperation::UnwrapKey);
    let public = key.public_key().cloned().ok_or_else(|| {
        KmsError::unsupported(format!("{} keys through the key store", key.key_type()))
    })?;
    let (material, kind) = if key.key_type().is_rsa() && tags.contains_key(TAG_AEAD) && can_wrap {
        let aead = aead_from(tags, default_aead);
        let descriptor = data_key_descriptor(DESCRIPTOR_DOMAIN, &native, aead).map_err(crypto)?;
        (
            PublicKeyMaterial::DataKey(descriptor),
            Kind::DataKey { aead },
        )
    } else if key.key_type().is_rsa() && can_wrap {
        (PublicKeyMaterial::Classical(public), Kind::Wrapping)
    } else {
        let key_type = public.key_type();
        (
            PublicKeyMaterial::Classical(public),
            Kind::Signing { key_type },
        )
    };
    let created = key.created().unwrap_or(SystemTime::UNIX_EPOCH);
    let info = KeyInfo::new(material, created, status).with_predecessor(predecessor_from(tags));
    Ok(Entry { native, info, kind })
}

impl KeyVaultKeyStore {
    /// A store over `client` with default options.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] if the store's runtime cannot start.
    pub fn new(client: KeyVaultClient) -> Result<Self, CryptoError> {
        Self::with_options(client, KmsStoreOptions::new())
    }

    /// A store with these options.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_options(
        client: KeyVaultClient,
        options: KmsStoreOptions,
    ) -> Result<Self, CryptoError> {
        Ok(Self {
            bridge: Bridge::new(options.call_timeout, BACKEND_NAME)?,
            client,
            options,
            index: Index::new(),
        })
    }

    /// The asynchronous client.
    pub fn client(&self) -> &KeyVaultClient {
        &self.client
    }

    /// The `name/version` of an indexed key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when the key is not indexed.
    pub fn key_version(&self, id: &PublicKeyId) -> Result<String, CryptoError> {
        Ok(self.index.get(id)?.native)
    }

    /// Index an existing key version (`name/version`, or `name` for the
    /// latest version) and return its metadata. A key tagged
    /// [`TAG_AEAD`] with wrapping operations is a data key; another RSA key
    /// with wrapping operations serves `rsa_oaep_unwrap`; others sign.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; [`CryptoError::Unsupported`] for keys
    /// this store does not offer (P-521, secp256k1, symmetric keys);
    /// service errors.
    pub fn register(&self, key: &str) -> Result<KeyInfo, CryptoError> {
        let (name, version) = split_native(key);
        let client = self.client.clone();
        let default_aead = self.options.default_aead;
        let entry = self.run(key, async move {
            let version = (!version.is_empty()).then_some(version);
            let loaded = client.get_key(&name, version.as_deref()).await?;
            entry_from(&loaded, default_aead)
        })?;
        let info = entry.info.clone();
        self.index.insert(entry);
        Ok(info)
    }

    /// Envelope encryption: a fresh local data key, wrapped by the
    /// service together with a binding to `context` (an `LGKD` wrapped
    /// key, see [`crate::kms::envelope`]). The parts of
    /// what [`KeyBackend::generate_data_key`] returns; unwrap with
    /// [`KeyBackend::decrypt_data_key`].
    ///
    /// # Errors
    ///
    /// As [`KeyBackend::seal`].
    pub fn generate_wrapped_data_key(
        &self,
        id: &PublicKeyId,
        context: &[u8],
    ) -> Result<(SymmetricKey, Vec<u8>), CryptoError> {
        let (native, aead) = self.active_data_key(id)?;
        let dek = SymmetricKey::generate(aead)?;
        let wrapped = self.wrap_bound(&native, &dek, &binding(DATA_KEY_DOMAIN, context)?)?;
        let encoded = encode_wrapped_data_key(WrapService::Azure, aead, &wrapped)?;
        Ok((dek, encoded))
    }

    fn run<T: Send + 'static>(
        &self,
        native: &str,
        future: impl std::future::Future<Output = Result<T, NetError>> + Send + 'static,
    ) -> Result<T, CryptoError> {
        self.bridge
            .run(future)?
            .map_err(|e| to_crypto(e, native, BACKEND_NAME))
    }

    fn active(&self, id: &PublicKeyId) -> Result<Entry<Kind>, CryptoError> {
        let entry = self.index.get(id)?;
        if entry.info.status() == KeyStatus::Retired {
            return Err(retired(id));
        }
        Ok(entry)
    }

    fn active_data_key(&self, id: &PublicKeyId) -> Result<(String, AeadAlgorithm), CryptoError> {
        let entry = self.active(id)?;
        match entry.kind {
            Kind::DataKey { aead } => Ok((entry.native, aead)),
            _ => Err(unusable(id, "not a data key")),
        }
    }

    fn wrap_bound(
        &self,
        native: &str,
        dek: &SymmetricKey,
        bound: &[u8; 32],
    ) -> Result<Vec<u8>, CryptoError> {
        let mut input = zeroize::Zeroizing::new(Vec::with_capacity(64));
        input.extend_from_slice(dek.expose_secret());
        input.extend_from_slice(bound);
        let (name, version) = split_native(native);
        let client = self.client.clone();
        self.run(native, async move {
            let (_, wrapped) = client.wrap_key(&name, Some(&version), WRAP, &input).await?;
            Ok(wrapped)
        })
    }

    fn unwrap_bound(
        &self,
        native: &str,
        aead: AeadAlgorithm,
        wrapped: &[u8],
        bound: &[u8; 32],
    ) -> Result<SymmetricKey, CryptoError> {
        let (name, version) = split_native(native);
        let client = self.client.clone();
        let wrapped = wrapped.to_vec();
        let plain = self
            .bridge
            .run(async move { client.unwrap_key(&name, &version, WRAP, &wrapped).await })?
            .map_err(|e| unwrap_error(e, native))?;
        split_bound_key(aead, plain.expose(), bound)
    }

    fn create(
        &self,
        spec: KeySpec,
        predecessor: Option<PublicKeyId>,
        rsa_usage: RsaKeyUsage,
    ) -> Result<KeyInfo, CryptoError> {
        let rsa = |bits: u32| match rsa_usage {
            RsaKeyUsage::Encrypt => KeyVaultCreateKey::rsa_wrapping(bits),
            _ => KeyVaultCreateKey::rsa_signing(bits),
        };
        let mut request = match spec {
            KeySpec::Classical(ClassicalKeySpec::EcP256) => KeyVaultCreateKey::ec(KeyVaultCurve::P256),
            KeySpec::Classical(ClassicalKeySpec::EcP384) => KeyVaultCreateKey::ec(KeyVaultCurve::P384),
            KeySpec::Classical(ClassicalKeySpec::Rsa2048) => rsa(2048),
            KeySpec::Classical(ClassicalKeySpec::Rsa3072) => rsa(3072),
            KeySpec::Classical(ClassicalKeySpec::Rsa4096) => rsa(4096),
            // `encrypt` / `decrypt` too: some Key Vault implementations
            // (lowkey-vault) check them for `wrapKey` / `unwrapKey`; it is
            // the same RSA-OAEP operation.
            KeySpec::DataKey(aead) => KeyVaultCreateKey::rsa_wrapping(WRAPPING_KEY_BITS)
                .tag(TAG_AEAD, aead.id().to_string()),
            KeySpec::Signing(algorithm) => {
                return Err(CryptoError::Unsupported {
                    what: format!(
                        "{algorithm} signing keys in Azure Key Vault (it offers no post-quantum or hybrid signature algorithm; use AWS KMS for ML-DSA)"
                    )
                    .into(),
                });
            }
            KeySpec::Encryption(_) => {
                return Err(CryptoError::Unsupported {
                    what: "legalis-crypto encryption (KEM) keys in Azure Key Vault".into(),
                });
            }
            _ => {
                return Err(CryptoError::Unsupported {
                    what: "this key spec in Azure Key Vault".into(),
                });
            }
        }
        .tag(TAG_MANAGED, MANAGED_VALUE);
        if let Some(previous) = predecessor {
            request = request.tag(TAG_PREDECESSOR, previous.to_hex());
        }
        let name = random_name()?;
        let client = self.client.clone();
        let default_aead = self.options.default_aead;
        let entry = self.run(&name.clone(), async move {
            let key = client.create_key(&name, &request).await?;
            entry_from(&key, default_aead)
        })?;
        let info = entry.info.clone();
        self.index.insert(entry);
        Ok(info)
    }
}

/// Maps an unwrap failure: the service refusing the ciphertext itself
/// (400) means a wrong or altered wrapped key.
fn unwrap_error(error: NetError, native: &str) -> CryptoError {
    if let NetError::Kms(kms) = &error
        && let KmsError::Service { status: 400, .. } = kms.as_ref()
    {
        return CryptoError::VerificationFailed {
            what: "wrapped key",
        };
    }
    to_crypto(error, native, BACKEND_NAME)
}

fn not_importable() -> CryptoError {
    CryptoError::Unsupported {
        what: "importing private keys into Azure Key Vault through the key store (keys are created in the service)".into(),
    }
}

impl KeyBackend for KeyVaultKeyStore {
    fn backend_name(&self) -> &str {
        BACKEND_NAME
    }

    fn generate(&self, spec: KeySpec) -> Result<KeyInfo, CryptoError> {
        self.create(spec, None, self.options.rsa_usage)
    }

    fn import_signing_key(&self, key: SigningKey) -> Result<KeyInfo, CryptoError> {
        drop(key);
        Err(not_importable())
    }

    fn import_encryption_key(&self, key: RecipientSecretKey) -> Result<KeyInfo, CryptoError> {
        drop(key);
        Err(not_importable())
    }

    fn import_classical_key(&self, key: ClassicalPrivateKey) -> Result<KeyInfo, CryptoError> {
        drop(key);
        Err(not_importable())
    }

    fn key_info(&self, id: &PublicKeyId) -> Result<KeyInfo, CryptoError> {
        Ok(self.index.get(id)?.info)
    }

    /// Lists every version of the keys tagged as managed by a legalis
    /// store (and those registered with [`KeyVaultKeyStore::register`]),
    /// reading at most [`KmsStoreOptions::max_listed_keys`] versions.
    fn list(&self) -> Result<Vec<KeyInfo>, CryptoError> {
        let client = self.client.clone();
        let max = self.options.max_listed_keys;
        let default_aead = self.options.default_aead;
        let entries = self.run("(list)", async move {
            let mut entries = Vec::new();
            let keys = client.list_keys(max).await?;
            for key in keys {
                if key.tags().get(TAG_MANAGED).map(String::as_str) != Some(MANAGED_VALUE) {
                    continue;
                }
                for version in client.list_versions(key.name(), max).await? {
                    if entries.len() >= max {
                        return Ok(entries);
                    }
                    let Some(v) = version.version() else { continue };
                    let loaded = client.get_key(key.name(), Some(v)).await?;
                    if let Ok(entry) = entry_from(&loaded, default_aead) {
                        entries.push(entry);
                    }
                }
            }
            Ok(entries)
        })?;
        for entry in entries {
            self.index.insert(entry);
        }
        Ok(self.index.all())
    }

    fn sign(
        &self,
        id: &PublicKeyId,
        context: &str,
        message: &[u8],
    ) -> Result<Signature, CryptoError> {
        let _ = (context, message);
        self.index.get(id)?;
        Err(unusable(
            id,
            "Azure Key Vault keys are classical and make only raw signatures (sign_raw)",
        ))
    }

    fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>, CryptoError> {
        let entry = self.active(id)?;
        let (Kind::Signing { .. }, RawSignatureScheme::Classical(alg)) = (entry.kind, scheme)
        else {
            return Err(match entry.kind {
                Kind::Signing { .. } => CryptoError::Unsupported {
                    what: format!("raw {scheme:?} signatures in Azure Key Vault").into(),
                },
                _ => unusable(id, "not a signing key"),
            });
        };
        let public = entry
            .info
            .public_key()
            .as_classical()
            .cloned()
            .ok_or_else(|| unusable(id, "not a classical key"))?;
        if !public.supports(alg) {
            return Err(CryptoError::Unsupported {
                what: format!("{alg} with this key").into(),
            });
        }
        let digest = match input {
            RawSignInput::Message(m) => {
                classical_digest(alg, m).map_err(|e| to_crypto(e, &entry.native, BACKEND_NAME))?
            }
            RawSignInput::Digest(d) if d.len() == alg.digest_len() => d.to_vec(),
            RawSignInput::Digest(_) => {
                return Err(CryptoError::Malformed {
                    what: "digest",
                    reason: format!("{alg} signs a {}-byte digest", alg.digest_len()).into(),
                });
            }
            _ => {
                return Err(CryptoError::Unsupported {
                    what: "this raw signing input".into(),
                });
            }
        };
        let algorithm = KeyVaultSignatureAlgorithm::from_classical(alg).ok_or_else(|| {
            CryptoError::Unsupported {
                what: format!("{alg} in Azure Key Vault").into(),
            }
        })?;
        let (name, version) = split_native(&entry.native);
        let client = self.client.clone();
        let digest2 = digest.clone();
        let returned = self.run(&entry.native, async move {
            Ok(client
                .sign(&name, Some(&version), algorithm, &digest2)
                .await?
                .into_bytes())
        })?;
        let signature = if public.key_type() == ClassicalKeyType::Rsa {
            ClassicalSignature::from_rsa(alg, &returned)?
        } else {
            ClassicalSignature::from_ecdsa_fixed(alg, &returned)?
        };
        public.verify_digest(alg, &digest, &signature)?;
        Ok(signature.as_bytes().to_vec())
    }

    fn decapsulate(
        &self,
        id: &PublicKeyId,
        ciphertext: &KemCiphertext,
    ) -> Result<KemSharedSecret, CryptoError> {
        let _ = ciphertext;
        self.index.get(id)?;
        Err(unusable(id, "not an encryption key"))
    }

    /// Removes the version's `sign` / `wrapKey` / `encrypt` operations in
    /// the service (keeping `verify`, `unwrapKey`, `decrypt`) and tags it
    /// retired.
    fn retire(&self, id: &PublicKeyId) -> Result<(), CryptoError> {
        let entry = self.index.get(id)?;
        if entry.info.status() == KeyStatus::Retired {
            return Ok(());
        }
        let (name, version) = split_native(&entry.native);
        let client = self.client.clone();
        let kind = entry.kind;
        self.run(&entry.native, async move {
            let current = client.get_key(&name, Some(&version)).await?;
            let mut tags = current.tags().clone();
            tags.insert(TAG_STATUS.to_string(), RETIRED_VALUE.to_string());
            let ops = match kind {
                Kind::Signing { .. } => vec![KeyVaultKeyOperation::Verify],
                Kind::Wrapping | Kind::DataKey { .. } => {
                    vec![
                        KeyVaultKeyOperation::UnwrapKey,
                        KeyVaultKeyOperation::Decrypt,
                    ]
                }
            };
            client
                .update_key(
                    &name,
                    &version,
                    &KeyVaultKeyUpdate::new().key_ops(ops).tags(tags),
                )
                .await?;
            Ok(())
        })?;
        self.index.set_retired(id);
        Ok(())
    }

    fn can_rsa_oaep_unwrap(&self, id: &PublicKeyId) -> Result<bool, CryptoError> {
        Ok(self.index.get(id)?.kind == Kind::Wrapping)
    }

    fn rsa_oaep_unwrap(
        &self,
        id: &PublicKeyId,
        ciphertext: &[u8],
    ) -> Result<SecretBytes, CryptoError> {
        let entry = self.index.get(id)?;
        if entry.kind != Kind::Wrapping {
            return Err(unusable(id, "not an RSA key-wrapping key"));
        }
        let (name, version) = split_native(&entry.native);
        let client = self.client.clone();
        let ciphertext = ciphertext.to_vec();
        self.bridge
            .run(async move { client.unwrap_key(&name, &version, WRAP, &ciphertext).await })?
            .map_err(|e| unwrap_error(e, &entry.native))
    }

    /// Envelope encryption: a fresh local data key, wrapped by the
    /// service with RSA-OAEP-256 together with a binding to
    /// `associated_data`, encrypts `plaintext` locally; the result is
    /// `LGKE` sealed data (see [`crate::kms::envelope`]).
    fn seal(
        &self,
        id: &PublicKeyId,
        plaintext: &[u8],
        associated_data: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let (native, aead) = self.active_data_key(id)?;
        let dek = SymmetricKey::generate(aead)?;
        let wrapped = self.wrap_bound(&native, &dek, &binding(SEAL_DOMAIN, associated_data)?)?;
        seal_with_dek(
            WrapService::Azure,
            id,
            &wrapped,
            &dek,
            plaintext,
            associated_data,
        )
    }

    fn open(
        &self,
        id: &PublicKeyId,
        sealed: &[u8],
        associated_data: &[u8],
    ) -> Result<SecretBytes, CryptoError> {
        let entry = self.index.get(id)?;
        if !matches!(entry.kind, Kind::DataKey { .. }) {
            return Err(unusable(id, "not a data key"));
        }
        let parsed = parse_sealed(sealed)?;
        if parsed.service != WrapService::Azure {
            return Err(unusable(id, "sealed by another key-management service"));
        }
        let dek = self.unwrap_bound(
            &entry.native,
            parsed.aead,
            parsed.wrapped,
            &binding(SEAL_DOMAIN, associated_data)?,
        )?;
        open_with_dek(&parsed, id, &dek, associated_data)
    }

    /// Envelope encryption: [`KeyVaultKeyStore::generate_wrapped_data_key`] as a
    /// `GeneratedDataKey` (the plaintext data key and its `LGKD` wrapped
    /// form, which [`KeyBackend::decrypt_data_key`] unwraps).
    fn generate_data_key(
        &self,
        id: &PublicKeyId,
        context: &[u8],
    ) -> Result<GeneratedDataKey, CryptoError> {
        let (key, wrapped) = self.generate_wrapped_data_key(id, context)?;
        GeneratedDataKey::new(key, wrapped)
    }

    fn decrypt_data_key(
        &self,
        id: &PublicKeyId,
        wrapped: &[u8],
        context: &[u8],
    ) -> Result<SymmetricKey, CryptoError> {
        let entry = self.index.get(id)?;
        if !matches!(entry.kind, Kind::DataKey { .. }) {
            return Err(unusable(id, "not a data key"));
        }
        let parsed = parse_wrapped_data_key(wrapped)?;
        if parsed.service != WrapService::Azure {
            return Err(unusable(id, "wrapped by another key-management service"));
        }
        self.unwrap_bound(
            &entry.native,
            parsed.aead,
            parsed.wrapped,
            &binding(DATA_KEY_DOMAIN, context)?,
        )
    }

    /// A new version of the same key (`rotate`), tagged with its
    /// predecessor; the old version is then retired.
    fn rotate(&self, id: &PublicKeyId) -> Result<KeyInfo, CryptoError> {
        let entry = self.active(id)?;
        let (name, version) = split_native(&entry.native);
        let client = self.client.clone();
        let default_aead = self.options.default_aead;
        let predecessor = id.to_hex();
        let new_entry = self.run(&entry.native, async move {
            let old = client.get_key(&name, Some(&version)).await?;
            let rotated = client.rotate_key(&name).await?;
            let mut tags = old.tags().clone();
            tags.remove(TAG_STATUS);
            tags.insert(TAG_PREDECESSOR.to_string(), predecessor);
            let updated = client
                .update_key(
                    &name,
                    rotated.version(),
                    &KeyVaultKeyUpdate::new()
                        .key_ops(old.key_ops().iter().cloned())
                        .tags(tags),
                )
                .await?;
            entry_from(&updated, default_aead)
        })?;
        let info = new_entry.info.clone();
        self.index.insert(new_entry);
        // The successor exists before the old version is retired.
        self.retire(id)?;
        Ok(info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_identifiers_split() {
        assert_eq!(split_native("k/v1"), ("k".into(), "v1".into()));
        assert_eq!(split_native("k"), ("k".into(), String::new()));
    }
}
