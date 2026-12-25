//! [`AwsKmsKeyStore`]: legalis-crypto's `KeyBackend` on AWS KMS.

use std::collections::BTreeMap;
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
use legalis_crypto::sign::{PublicKeyId, Signature, SignatureAlgorithm, SigningKey};

use super::client::AwsKmsClient;
use super::types::{
    AwsCreateKey, AwsEncryptionAlgorithm, AwsKeyMetadata, AwsKeySpec, AwsKeyState, AwsKeyUsage,
    AwsMessage, AwsSigningAlgorithm,
};
use crate::error::NetError;
use crate::kms::bridge::Bridge;
use crate::kms::digest::classical_digest;
use crate::kms::envelope::{
    self, DATA_KEY_DOMAIN, SEAL_DOMAIN, WrapService, encode_wrapped_data_key, open_with_dek,
    parse_sealed, parse_wrapped_data_key, seal_with_dek,
};
use crate::kms::error::to_crypto;
use crate::kms::mldsa::{self, MlDsaLevel};
use crate::kms::store::{
    Entry, Index, KmsStoreOptions, MANAGED_VALUE, RETIRED_VALUE, RsaKeyUsage, TAG_AEAD,
    TAG_MANAGED, TAG_PREDECESSOR, TAG_STATUS, aead_from, data_key_descriptor, predecessor_from,
    retired, status_from, unusable,
};

const BACKEND_NAME: &str = "aws-kms";
/// Domain of the data-key descriptor handle of a symmetric KMS key.
const DESCRIPTOR_DOMAIN: &[u8] = b"legalis-net/kms/aws/data-key-descriptor/v1";
/// Encryption-context key naming the purpose.
const CONTEXT_PURPOSE: &str = "legalis-purpose";
/// Encryption-context key carrying the SHA-256 of the caller's context.
const CONTEXT_BINDING: &str = "legalis-binding";

#[derive(Debug, Clone)]
pub(crate) enum Kind {
    MlDsa {
        level: MlDsaLevel,
        raw: Vec<u8>,
    },
    Classical {
        usage: AwsKeyUsage,
        key_type: ClassicalKeyType,
    },
    Symmetric {
        aead: AeadAlgorithm,
    },
}

/// A legalis-crypto [`KeyBackend`] whose keys live in AWS KMS and never
/// leave it.
///
/// | `KeySpec` | KMS key | Operations |
/// |---|---|---|
/// | `Signing(MlDsa65 / MlDsa87)` | `ML_DSA_65 / ML_DSA_87`, `SIGN_VERIFY` | `sign` (legalis-crypto framing, via `EXTERNAL_MU`), `sign_raw(MlDsa)` |
/// | `Classical(EcP256 / EcP384)` | `ECC_NIST_P256 / P384`, `SIGN_VERIFY` | `sign_raw(Classical(..))` |
/// | `Classical(Rsa*)` | `RSA_*`, usage from [`KmsStoreOptions::rsa_usage`] | `sign_raw` or `rsa_oaep_unwrap` |
/// | `DataKey(aead)` | `SYMMETRIC_DEFAULT` | `seal` / `open`, `decrypt_data_key`, [`Self::generate_wrapped_data_key`] |
///
/// Keys are found by [`PublicKeyId`] in an index of public metadata, filled
/// by `generate`, `list` and [`Self::register`]. Every signature is
/// verified locally before it is returned. Calls block the calling thread
/// (see the module documentation); use [`AwsKmsClient`] from async code.
pub struct AwsKmsKeyStore {
    client: AwsKmsClient,
    options: KmsStoreOptions,
    index: Index<Kind>,
    bridge: Bridge,
}

impl fmt::Debug for AwsKmsKeyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AwsKmsKeyStore")
            .field("client", &self.client)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

fn context(purpose: &[u8], binding: &[u8]) -> Result<BTreeMap<String, String>, CryptoError> {
    let mut map = BTreeMap::new();
    map.insert(
        CONTEXT_PURPOSE.to_string(),
        String::from_utf8_lossy(purpose).into_owned(),
    );
    map.insert(
        CONTEXT_BINDING.to_string(),
        hex::encode(envelope::binding(purpose, binding)?),
    );
    Ok(map)
}

impl AwsKmsKeyStore {
    /// A store over `client` with default options.
    ///
    /// # Errors
    ///
    /// [`CryptoError::Io`] if the store's runtime cannot start.
    pub fn new(client: AwsKmsClient) -> Result<Self, CryptoError> {
        Self::with_options(client, KmsStoreOptions::new())
    }

    /// A store with these options.
    ///
    /// # Errors
    ///
    /// As [`Self::new`].
    pub fn with_options(
        client: AwsKmsClient,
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
    pub fn client(&self) -> &AwsKmsClient {
        &self.client
    }

    /// The KMS key ARN of an indexed key.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`] when the key is not indexed.
    pub fn arn(&self, id: &PublicKeyId) -> Result<String, CryptoError> {
        Ok(self.index.get(id)?.native)
    }

    /// Index an existing KMS key (key id, ARN, alias or alias ARN) and
    /// return its metadata.
    ///
    /// # Errors
    ///
    /// [`CryptoError::KeyNotFound`]; [`CryptoError::Unsupported`] for a key
    /// spec this store does not offer (ML-DSA-44, P-521, HMAC, ...);
    /// service errors.
    pub fn register(&self, key: &str) -> Result<KeyInfo, CryptoError> {
        let client = self.client.clone();
        let key_owned = key.to_string();
        let default_aead = self.options.default_aead;
        let entry = self
            .bridge
            .run(async move { load_entry(&client, &key_owned, default_aead).await })?
            .map_err(|e| to_crypto(e, key, BACKEND_NAME))?;
        let info = entry.info.clone();
        self.index.insert(entry);
        Ok(info)
    }

    /// Envelope encryption through KMS `GenerateDataKey`: the plaintext
    /// data key and an `LGKD` wrapped key (see [`crate::kms::envelope`])
    /// bound to `context`. These are the
    /// parts of what [`KeyBackend::generate_data_key`] returns; unwrap with
    /// [`KeyBackend::decrypt_data_key`].
    ///
    /// # Errors
    ///
    /// As [`KeyBackend::seal`].
    pub fn generate_wrapped_data_key(
        &self,
        id: &PublicKeyId,
        context_bytes: &[u8],
    ) -> Result<(SymmetricKey, Vec<u8>), CryptoError> {
        let (arn, aead) = self.active_symmetric(id)?;
        let ctx = context(DATA_KEY_DOMAIN, context_bytes)?;
        let client = self.client.clone();
        let arn2 = arn.clone();
        let key = self
            .bridge
            .run(async move { client.generate_data_key(&arn2, aead, &ctx).await })?
            .map_err(|e| to_crypto(e, &arn, BACKEND_NAME))?;
        let (plaintext, blob) = key.into_parts();
        let wrapped = encode_wrapped_data_key(WrapService::Aws, aead, &blob)?;
        Ok((plaintext, wrapped))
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

    fn active_symmetric(&self, id: &PublicKeyId) -> Result<(String, AeadAlgorithm), CryptoError> {
        let entry = self.active(id)?;
        match entry.kind {
            Kind::Symmetric { aead } => Ok((entry.native, aead)),
            _ => Err(unusable(id, "not a data key")),
        }
    }

    fn create(
        &self,
        spec: KeySpec,
        predecessor: Option<PublicKeyId>,
        rsa_usage: RsaKeyUsage,
    ) -> Result<KeyInfo, CryptoError> {
        let (key_spec, usage) = match spec {
            KeySpec::Signing(SignatureAlgorithm::MlDsa65) => {
                (AwsKeySpec::MlDsa65, AwsKeyUsage::SignVerify)
            }
            KeySpec::Signing(SignatureAlgorithm::MlDsa87) => {
                (AwsKeySpec::MlDsa87, AwsKeyUsage::SignVerify)
            }
            KeySpec::Classical(ClassicalKeySpec::EcP256) => {
                (AwsKeySpec::EccNistP256, AwsKeyUsage::SignVerify)
            }
            KeySpec::Classical(ClassicalKeySpec::EcP384) => {
                (AwsKeySpec::EccNistP384, AwsKeyUsage::SignVerify)
            }
            KeySpec::Classical(rsa) => {
                let spec = match rsa {
                    ClassicalKeySpec::Rsa2048 => AwsKeySpec::Rsa2048,
                    ClassicalKeySpec::Rsa3072 => AwsKeySpec::Rsa3072,
                    ClassicalKeySpec::Rsa4096 => AwsKeySpec::Rsa4096,
                    other => {
                        return Err(CryptoError::Unsupported {
                            what: format!("{other:?} keys in AWS KMS").into(),
                        });
                    }
                };
                let usage = match rsa_usage {
                    RsaKeyUsage::Encrypt => AwsKeyUsage::EncryptDecrypt,
                    _ => AwsKeyUsage::SignVerify,
                };
                (spec, usage)
            }
            KeySpec::DataKey(_) => (AwsKeySpec::SymmetricDefault, AwsKeyUsage::EncryptDecrypt),
            KeySpec::Signing(other) => {
                return Err(CryptoError::Unsupported {
                    what: format!(
                        "{other} signing keys in AWS KMS (it offers ML-DSA-65 and ML-DSA-87; hybrids and SLH-DSA are not available)"
                    )
                    .into(),
                });
            }
            KeySpec::Encryption(_) => {
                return Err(CryptoError::Unsupported {
                    what: "legalis-crypto encryption (KEM) keys in AWS KMS".into(),
                });
            }
            _ => {
                return Err(CryptoError::Unsupported {
                    what: "this key spec in AWS KMS".into(),
                });
            }
        };
        let mut request = AwsCreateKey::new(key_spec, usage)
            .description(self.options.description.clone())
            .tag(TAG_MANAGED, MANAGED_VALUE);
        if let KeySpec::DataKey(aead) = spec {
            request = request.tag(TAG_AEAD, aead.id().to_string());
        }
        if let Some(previous) = predecessor {
            request = request.tag(TAG_PREDECESSOR, previous.to_hex());
        }
        let client = self.client.clone();
        let default_aead = self.options.default_aead;
        let entry = self.run("(new key)", async move {
            let metadata = client.create_key(&request).await?;
            load_entry(&client, metadata.arn(), default_aead).await
        })?;
        let info = entry.info.clone();
        self.index.insert(entry);
        Ok(info)
    }

    fn sign_message(
        &self,
        entry: &Entry<Kind>,
        algorithm: AwsSigningAlgorithm,
        message: Vec<u8>,
        mu: Option<[u8; 64]>,
    ) -> Result<Vec<u8>, CryptoError> {
        let client = self.client.clone();
        let arn = entry.native.clone();
        self.run(&entry.native, async move {
            let message = match &mu {
                Some(mu) => AwsMessage::ExternalMu(mu),
                None => AwsMessage::Digest(&message),
            };
            Ok(client.sign(&arn, algorithm, message).await?.into_bytes())
        })
    }
}

/// Reads metadata, tags and (for asymmetric keys) the public key, and
/// builds an index entry.
async fn load_entry(
    client: &AwsKmsClient,
    key: &str,
    default_aead: AeadAlgorithm,
) -> Result<Entry<Kind>, NetError> {
    let metadata = client.describe_key(key).await?;
    let tags = client.list_tags(metadata.arn()).await?;
    entry_from(client, &metadata, &tags, default_aead).await
}

async fn entry_from(
    client: &AwsKmsClient,
    metadata: &AwsKeyMetadata,
    tags: &BTreeMap<String, String>,
    default_aead: AeadAlgorithm,
) -> Result<Entry<Kind>, NetError> {
    let unsupported = |what: String| -> NetError { crate::kms::KmsError::unsupported(what).into() };
    let enabled = metadata.enabled() && *metadata.key_state() == AwsKeyState::Enabled;
    let status = status_from(enabled, tags);
    let arn = metadata.arn().to_string();
    let (material, kind) = match metadata.key_spec() {
        AwsKeySpec::SymmetricDefault => {
            let aead = aead_from(tags, default_aead);
            let descriptor = data_key_descriptor(DESCRIPTOR_DOMAIN, &arn, aead).map_err(|e| {
                NetError::Crypto {
                    reason: e.to_string(),
                }
            })?;
            (
                PublicKeyMaterial::DataKey(descriptor),
                Kind::Symmetric { aead },
            )
        }
        AwsKeySpec::MlDsa65 | AwsKeySpec::MlDsa87 => {
            let public = client.get_public_key(&arn).await?;
            let (level, raw) = public
                .ml_dsa()
                .ok_or_else(|| unsupported("a non-ML-DSA public key for an ML-DSA spec".into()))?;
            let key = mldsa::legalis_public_key(level, &raw).map_err(|e| NetError::Crypto {
                reason: e.to_string(),
            })?;
            (PublicKeyMaterial::Signing(key), Kind::MlDsa { level, raw })
        }
        AwsKeySpec::Rsa2048
        | AwsKeySpec::Rsa3072
        | AwsKeySpec::Rsa4096
        | AwsKeySpec::EccNistP256
        | AwsKeySpec::EccNistP384 => {
            let public = client.get_public_key(&arn).await?;
            let key = public
                .classical()
                .ok_or_else(|| unsupported("an unusable classical public key".into()))?;
            let kind = Kind::Classical {
                usage: metadata.key_usage().clone(),
                key_type: key.key_type(),
            };
            (PublicKeyMaterial::Classical(key), kind)
        }
        other => {
            return Err(unsupported(format!(
                "{other} keys through the legalis-crypto key store (use AwsKmsClient)"
            )));
        }
    };
    let created = metadata.creation_date().max(SystemTime::UNIX_EPOCH);
    let info = KeyInfo::new(material, created, status).with_predecessor(predecessor_from(tags));
    Ok(Entry {
        native: arn,
        info,
        kind,
    })
}

fn not_importable() -> CryptoError {
    CryptoError::Unsupported {
        what: "importing private keys into AWS KMS (keys are created in the service)".into(),
    }
}

impl KeyBackend for AwsKmsKeyStore {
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

    /// Lists the keys tagged as managed by a legalis store (and those
    /// registered with [`AwsKmsKeyStore::register`]), reading at most
    /// [`KmsStoreOptions::max_listed_keys`] keys from the service. Keys of
    /// a spec legalis-crypto cannot represent are skipped.
    fn list(&self) -> Result<Vec<KeyInfo>, CryptoError> {
        let client = self.client.clone();
        let max = self.options.max_listed_keys;
        let default_aead = self.options.default_aead;
        let entries = self.run("(list)", async move {
            let mut entries = Vec::new();
            let mut marker: Option<String> = None;
            let mut seen = 0_usize;
            loop {
                let page = client.list_keys(100, marker.as_deref()).await?;
                for listed in &page.keys {
                    seen += 1;
                    if seen > max {
                        return Ok(entries);
                    }
                    let tags = match client.list_tags(&listed.key_arn).await {
                        Ok(tags) => tags,
                        // Keys of other owners (AWS managed keys) may refuse.
                        Err(NetError::Kms(e))
                            if matches!(
                                *e,
                                crate::kms::KmsError::AccessDenied { .. }
                                    | crate::kms::KmsError::NotFound { .. }
                            ) =>
                        {
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                    if tags.get(TAG_MANAGED).map(String::as_str) != Some(MANAGED_VALUE) {
                        continue;
                    }
                    let metadata = client.describe_key(&listed.key_arn).await?;
                    if *metadata.key_state() == AwsKeyState::PendingDeletion {
                        continue;
                    }
                    if let Ok(entry) = entry_from(&client, &metadata, &tags, default_aead).await {
                        entries.push(entry);
                    }
                }
                match page.next_marker {
                    Some(next) if Some(&next) != marker.as_ref() => marker = Some(next),
                    _ => return Ok(entries),
                }
            }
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
        let entry = self.active(id)?;
        let Kind::MlDsa { level, .. } = &entry.kind else {
            return Err(match entry.kind {
                Kind::Classical { .. } => {
                    unusable(id, "a classical key makes only raw signatures (sign_raw)")
                }
                _ => unusable(id, "not a signing key"),
            });
        };
        let public = entry
            .info
            .public_key()
            .as_signing()
            .cloned()
            .ok_or_else(|| unusable(id, "not a signing key"))?;
        let algorithm = level
            .signature_algorithm()
            .ok_or_else(|| unusable(id, "ML-DSA-44"))?;
        let mu = mldsa::framed_mu(&public, context, message)?;
        let material = self.sign_message(
            &entry,
            AwsSigningAlgorithm::MlDsaShake256,
            Vec::new(),
            Some(mu),
        )?;
        let signature = mldsa::legalis_signature(algorithm, id, &material)?;
        public.verify(context, message, &signature).map_err(|_| {
            CryptoError::VerificationFailed {
                what: "signature returned by the key-management service",
            }
        })?;
        Ok(signature)
    }

    fn sign_raw(
        &self,
        id: &PublicKeyId,
        scheme: RawSignatureScheme,
        input: RawSignInput<'_>,
    ) -> Result<Vec<u8>, CryptoError> {
        let entry = self.active(id)?;
        match (&entry.kind, scheme, input) {
            (Kind::Classical { usage, key_type }, RawSignatureScheme::Classical(alg), input) => {
                if *usage != AwsKeyUsage::SignVerify {
                    return Err(unusable(id, "an encryption key cannot sign"));
                }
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
                    RawSignInput::Message(m) => classical_digest(alg, m)
                        .map_err(|e| to_crypto(e, &entry.native, BACKEND_NAME))?,
                    RawSignInput::Digest(d) if d.len() == alg.digest_len() => d.to_vec(),
                    RawSignInput::Digest(_) => {
                        return Err(CryptoError::Malformed {
                            what: "digest",
                            reason: format!("{alg} signs a {}-byte digest", alg.digest_len())
                                .into(),
                        });
                    }
                    _ => {
                        return Err(CryptoError::Unsupported {
                            what: "this raw signing input".into(),
                        });
                    }
                };
                let aws = AwsSigningAlgorithm::from_classical(alg).ok_or_else(|| {
                    CryptoError::Unsupported {
                        what: format!("{alg} in AWS KMS").into(),
                    }
                })?;
                let returned = self.sign_message(&entry, aws, digest.clone(), None)?;
                let signature = if *key_type == ClassicalKeyType::Rsa {
                    ClassicalSignature::from_rsa(alg, &returned)?
                } else {
                    ClassicalSignature::from_ecdsa_der(alg, &returned)?
                };
                // Checked again in the legalis-crypto encoding (r || s).
                public.verify_digest(alg, &digest, &signature)?;
                Ok(signature.as_bytes().to_vec())
            }
            (Kind::MlDsa { raw, level }, RawSignatureScheme::MlDsa, RawSignInput::Message(m)) => {
                let mu = mldsa::raw_mu(*level, raw, m)?;
                let signature = self.sign_message(
                    &entry,
                    AwsSigningAlgorithm::MlDsaShake256,
                    Vec::new(),
                    Some(mu),
                )?;
                if !mldsa::verify_mu(*level, raw, &mu, &signature) {
                    return Err(CryptoError::VerificationFailed {
                        what: "signature returned by the key-management service",
                    });
                }
                Ok(signature)
            }
            (Kind::MlDsa { .. }, RawSignatureScheme::MlDsa, _) => Err(CryptoError::Unsupported {
                what: "raw signing of a digest with a non-classical key".into(),
            }),
            (Kind::Symmetric { .. }, _, _) => Err(unusable(id, "not a signing key")),
            _ => Err(CryptoError::Unsupported {
                what: format!("raw {scheme:?} signature with this key").into(),
            }),
        }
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

    fn retire(&self, id: &PublicKeyId) -> Result<(), CryptoError> {
        let entry = self.index.get(id)?;
        if entry.info.status() == KeyStatus::Retired {
            return Ok(());
        }
        let client = self.client.clone();
        let arn = entry.native.clone();
        self.run(&entry.native, async move {
            let mut tags = BTreeMap::new();
            tags.insert(TAG_STATUS.to_string(), RETIRED_VALUE.to_string());
            client.tag_key(&arn, &tags).await
        })?;
        self.index.set_retired(id);
        Ok(())
    }

    fn can_rsa_oaep_unwrap(&self, id: &PublicKeyId) -> Result<bool, CryptoError> {
        Ok(matches!(
            self.index.get(id)?.kind,
            Kind::Classical {
                usage: AwsKeyUsage::EncryptDecrypt,
                key_type: ClassicalKeyType::Rsa,
            }
        ))
    }

    fn rsa_oaep_unwrap(
        &self,
        id: &PublicKeyId,
        ciphertext: &[u8],
    ) -> Result<SecretBytes, CryptoError> {
        let entry = self.index.get(id)?;
        if !self.can_rsa_oaep_unwrap(id)? {
            return Err(unusable(id, "not an RSA encryption key"));
        }
        let client = self.client.clone();
        let arn = entry.native.clone();
        let ciphertext = ciphertext.to_vec();
        self.run(&entry.native, async move {
            client
                .decrypt(
                    &arn,
                    AwsEncryptionAlgorithm::RsaesOaepSha256,
                    &ciphertext,
                    &BTreeMap::new(),
                )
                .await
        })
        .map_err(|e| match e {
            CryptoError::Io { .. }
            | CryptoError::Remote { .. }
            | CryptoError::KeyNotFound { .. } => e,
            _ => CryptoError::VerificationFailed {
                what: "RSA-OAEP ciphertext",
            },
        })
    }

    /// Envelope encryption: a fresh data key from KMS `GenerateDataKey`
    /// (encryption context bound to `associated_data`) encrypts `plaintext`
    /// locally; the result is `LGKE` sealed data (see
    /// [`crate::kms::envelope`]) holding the wrapped key, not the bare
    /// `LGAE` envelope of the software stores.
    fn seal(
        &self,
        id: &PublicKeyId,
        plaintext: &[u8],
        associated_data: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let (arn, aead) = self.active_symmetric(id)?;
        let ctx = context(SEAL_DOMAIN, associated_data)?;
        let client = self.client.clone();
        let arn2 = arn.clone();
        let key = self.run(&arn, async move {
            client.generate_data_key(&arn2, aead, &ctx).await
        })?;
        seal_with_dek(
            WrapService::Aws,
            id,
            key.ciphertext_blob(),
            key.plaintext(),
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
        if !matches!(entry.kind, Kind::Symmetric { .. }) {
            return Err(unusable(id, "not a data key"));
        }
        let parsed = parse_sealed(sealed)?;
        if parsed.service != WrapService::Aws {
            return Err(unusable(id, "sealed by another key-management service"));
        }
        let ctx = context(SEAL_DOMAIN, associated_data)?;
        let dek = self.unwrap_dek(&entry.native, parsed.aead, parsed.wrapped, ctx)?;
        open_with_dek(&parsed, id, &dek, associated_data)
    }

    /// Envelope encryption: [`AwsKmsKeyStore::generate_wrapped_data_key`] as a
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
        context_bytes: &[u8],
    ) -> Result<SymmetricKey, CryptoError> {
        let entry = self.index.get(id)?;
        if !matches!(entry.kind, Kind::Symmetric { .. }) {
            return Err(unusable(id, "not a data key"));
        }
        let parsed = parse_wrapped_data_key(wrapped)?;
        if parsed.service != WrapService::Aws {
            return Err(unusable(id, "wrapped by another key-management service"));
        }
        let ctx = context(DATA_KEY_DOMAIN, context_bytes)?;
        self.unwrap_dek(&entry.native, parsed.aead, parsed.wrapped, ctx)
    }

    fn rotate(&self, id: &PublicKeyId) -> Result<KeyInfo, CryptoError> {
        let entry = self.active(id)?;
        let spec = match &entry.kind {
            Kind::Symmetric { aead } => KeySpec::DataKey(*aead),
            _ => match entry.info.public_key() {
                PublicKeyMaterial::Signing(k) => KeySpec::Signing(k.algorithm()),
                PublicKeyMaterial::Classical(k) => {
                    KeySpec::Classical(match (k.key_type(), k.rsa_bits()) {
                        (ClassicalKeyType::EcP256, _) => ClassicalKeySpec::EcP256,
                        (ClassicalKeyType::EcP384, _) => ClassicalKeySpec::EcP384,
                        (_, Some(2048)) => ClassicalKeySpec::Rsa2048,
                        (_, Some(3072)) => ClassicalKeySpec::Rsa3072,
                        (_, Some(4096)) => ClassicalKeySpec::Rsa4096,
                        _ => {
                            return Err(CryptoError::Unsupported {
                                what: "rotating a key of this size".into(),
                            });
                        }
                    })
                }
                _ => return Err(unusable(id, "cannot be rotated")),
            },
        };
        // Keep the RSA usage of the old key.
        let usage = match &entry.kind {
            Kind::Classical {
                usage: AwsKeyUsage::EncryptDecrypt,
                ..
            } => RsaKeyUsage::Encrypt,
            Kind::Classical { .. } => RsaKeyUsage::Sign,
            _ => self.options.rsa_usage,
        };
        let info = self.create(spec, Some(*id), usage)?;
        // The successor exists before the old key is retired: a failure
        // here leaves two active keys, never none.
        self.retire(id)?;
        Ok(info)
    }
}

impl AwsKmsKeyStore {
    fn unwrap_dek(
        &self,
        arn: &str,
        aead: AeadAlgorithm,
        wrapped: &[u8],
        ctx: BTreeMap<String, String>,
    ) -> Result<SymmetricKey, CryptoError> {
        let client = self.client.clone();
        let arn2 = arn.to_string();
        let wrapped = wrapped.to_vec();
        let plain = self
            .run(arn, async move {
                client
                    .decrypt(
                        &arn2,
                        AwsEncryptionAlgorithm::SymmetricDefault,
                        &wrapped,
                        &ctx,
                    )
                    .await
            })
            .map_err(|e| match e {
                CryptoError::Io { .. }
                | CryptoError::Remote { .. }
                | CryptoError::KeyNotFound { .. } => e,
                _ => CryptoError::VerificationFailed {
                    what: "wrapped data key",
                },
            })?;
        SymmetricKey::from_slice(aead, plain.expose())
    }
}
