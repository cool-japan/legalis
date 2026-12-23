//! What the AWS and Azure key stores share: options, the public-metadata
//! index from [`PublicKeyId`] to the service's key identifier, and the tags
//! that record retirement and rotation in the service.

use std::collections::BTreeMap;
use std::sync::{PoisonError, RwLock};
use std::time::Duration;

use legalis_crypto::CryptoError;
use legalis_crypto::aead::AeadAlgorithm;
use legalis_crypto::keystore::{KeyInfo, KeyStatus};
use legalis_crypto::sign::PublicKeyId;

use super::bridge::DEFAULT_CALL_TIMEOUT;

/// Tag marking a key as managed by a legalis key store (value
/// `legalis-crypto`); [`legalis_crypto::keystore::KeyBackend::list`] lists
/// only such keys and those registered explicitly.
pub const TAG_MANAGED: &str = "legalis-managed";
/// Tag recording retirement (value `retired`).
pub const TAG_STATUS: &str = "legalis-status";
/// Tag naming the key a rotated key replaced (value: its key id in hex).
pub const TAG_PREDECESSOR: &str = "legalis-predecessor";
/// Tag naming the AEAD of a symmetric key's data keys (value: the
/// algorithm id in decimal).
pub const TAG_AEAD: &str = "legalis-aead";
/// Value of [`TAG_MANAGED`].
pub const MANAGED_VALUE: &str = "legalis-crypto";
/// Value of [`TAG_STATUS`] for a retired key.
pub const RETIRED_VALUE: &str = "retired";

/// The single usage an RSA key is created with (a key serves one purpose).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum RsaKeyUsage {
    /// Signing and verification (the default).
    #[default]
    Sign,
    /// RSA-OAEP encryption / key wrapping.
    Encrypt,
}

/// Options of a key store backed by a key-management service.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct KmsStoreOptions {
    pub(crate) rsa_usage: RsaKeyUsage,
    pub(crate) call_timeout: Duration,
    pub(crate) max_listed_keys: usize,
    pub(crate) default_aead: AeadAlgorithm,
    pub(crate) description: String,
}

impl Default for KmsStoreOptions {
    fn default() -> Self {
        Self {
            rsa_usage: RsaKeyUsage::Sign,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            max_listed_keys: 1000,
            default_aead: AeadAlgorithm::default(),
            description: "legalis-crypto key".to_string(),
        }
    }
}

impl KmsStoreOptions {
    /// The defaults: RSA keys for signing, 120 s per call, at most 1000
    /// keys listed, the crate's default AEAD for data keys.
    pub fn new() -> Self {
        Self::default()
    }

    /// The usage of RSA keys created by `generate`.
    pub fn rsa_usage(mut self, usage: RsaKeyUsage) -> Self {
        self.rsa_usage = usage;
        self
    }

    /// The deadline of one synchronous call (retries included). A call that
    /// passes it ends in `CryptoError::Remote` with
    /// `RemoteFailure::OutcomeUnknown` (the request may have reached the
    /// service).
    pub fn call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout.max(Duration::from_millis(1));
        self
    }

    /// The most keys `list` reads from the service (1 to 100 000).
    pub fn max_listed_keys(mut self, max: usize) -> Self {
        self.max_listed_keys = max.clamp(1, 100_000);
        self
    }

    /// The AEAD used with data keys of symmetric keys that carry no
    /// [`TAG_AEAD`] tag.
    pub fn default_aead(mut self, algorithm: AeadAlgorithm) -> Self {
        self.default_aead = algorithm;
        self
    }

    /// The description given to created keys (never a secret).
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }
}

/// One indexed key: the service's identifier, the public metadata, and
/// provider-specific details.
#[derive(Debug, Clone)]
pub(crate) struct Entry<K> {
    pub(crate) native: String,
    pub(crate) info: KeyInfo,
    pub(crate) kind: K,
}

/// The index; holds public data only.
#[derive(Debug)]
pub(crate) struct Index<K> {
    entries: RwLock<BTreeMap<PublicKeyId, Entry<K>>>,
}

impl<K: Clone> Index<K> {
    pub(crate) fn new() -> Self {
        Self {
            entries: RwLock::new(BTreeMap::new()),
        }
    }

    pub(crate) fn get(&self, id: &PublicKeyId) -> Result<Entry<K>, CryptoError> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(id)
            .cloned()
            .ok_or_else(|| CryptoError::KeyNotFound {
                key_id: id.to_string(),
            })
    }

    pub(crate) fn insert(&self, entry: Entry<K>) {
        self.entries
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(entry.info.key_id(), entry);
    }

    pub(crate) fn all(&self) -> Vec<KeyInfo> {
        self.entries
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .map(|e| e.info.clone())
            .collect()
    }

    pub(crate) fn set_retired(&self, id: &PublicKeyId) {
        let mut entries = self.entries.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = entries.get_mut(id) {
            entry.info = KeyInfo::new(
                entry.info.public_key().clone(),
                entry.info.created_at(),
                KeyStatus::Retired,
            )
            .with_predecessor(entry.info.predecessor());
        }
    }
}

/// The key status from the service's enabled flag and the tags.
pub(crate) fn status_from(enabled: bool, tags: &BTreeMap<String, String>) -> KeyStatus {
    if !enabled || tags.get(TAG_STATUS).is_some_and(|v| v == RETIRED_VALUE) {
        KeyStatus::Retired
    } else {
        KeyStatus::Active
    }
}

/// The predecessor recorded in the tags, if it parses.
pub(crate) fn predecessor_from(tags: &BTreeMap<String, String>) -> Option<PublicKeyId> {
    let hex_id = tags.get(TAG_PREDECESSOR)?;
    let bytes = hex::decode(hex_id).ok()?;
    let array: [u8; 32] = bytes.try_into().ok()?;
    Some(PublicKeyId::from_bytes(array))
}

/// The AEAD recorded in the tags.
pub(crate) fn aead_from(tags: &BTreeMap<String, String>, default: AeadAlgorithm) -> AeadAlgorithm {
    tags.get(TAG_AEAD)
        .and_then(|v| v.parse::<u8>().ok())
        .and_then(|id| AeadAlgorithm::from_id(id).ok())
        .unwrap_or(default)
}

/// The error for using a retired key.
pub(crate) fn retired(id: &PublicKeyId) -> CryptoError {
    CryptoError::KeyUnusable {
        key_id: id.to_string(),
        reason: "retired".into(),
    }
}

/// The error for a key of the wrong kind.
pub(crate) fn unusable(id: &PublicKeyId, reason: &'static str) -> CryptoError {
    CryptoError::KeyUnusable {
        key_id: id.to_string(),
        reason: reason.into(),
    }
}

/// A `DataKeyDescriptor` whose 32-byte handle is
/// `SHA-256(F(domain) || F(native key id))`, so a symmetric service key
/// has the same [`PublicKeyId`] in every process.
pub(crate) fn data_key_descriptor(
    domain: &[u8],
    native: &str,
    aead: AeadAlgorithm,
) -> Result<legalis_crypto::keystore::DataKeyDescriptor, CryptoError> {
    let handle = super::envelope::binding(domain, native.as_bytes())?;
    let mut encoded = Vec::with_capacity(38);
    encoded.extend_from_slice(&legalis_crypto::keystore::DATA_KEY_MAGIC);
    encoded.push(1);
    encoded.push(aead.id());
    encoded.extend_from_slice(&handle);
    legalis_crypto::keystore::DataKeyDescriptor::from_bytes(&encoded)
}
