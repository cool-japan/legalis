//! Object storage for statute diffs: Amazon S3 and compatible stores, Azure
//! Blob Storage and Google Cloud Storage.
//!
//! [`CloudStorage`] writes every diff to the configured bucket through
//! [`legalis_net::blob`] and reads it back from there. It keeps a copy of what
//! it wrote or read for [`CloudStorageConfig::cache_ttl`] seconds; the copy
//! only saves requests and is never the place where a diff is stored.
//!
//! * Without credentials every operation is a "not configured" error
//!   ([`crate::DiffError::is_not_configured`]). There is no local fall-back.
//! * With [`CloudStorageConfig::encryption`] (the default) a diff is sealed
//!   before it leaves the process, so [`CloudStorage::with_keys`] has to supply
//!   the keys; without them nothing is sent. The ciphertext is bound to the
//!   object key, so an object that was copied to another key does not open, and
//!   an object that is not encrypted is refused.
//! * With `encryption: false` nothing here protects a diff from someone who
//!   can write to the bucket.
//!
//! The clients need the cargo feature `cloud-storage` (on by default); without
//! it every operation is an "unsupported" error.
//!
//! The synchronous methods run the request on a thread of its own and block
//! the caller; the `_async` methods are for async callers.

use crate::runtime::block_on_scoped;
use crate::{DiffResult, StatuteDiff};
use chrono::{DateTime, Utc};
use legalis_core::clock::{Clock, SystemClock};
use legalis_crypto::aead::KeyRing;
use legalis_net::HttpClientOptions;
use legalis_net::http::RetryPolicy;
use legalis_net::redact::REDACTED;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt;
use std::panic::AssertUnwindSafe;
use std::sync::Arc;

#[cfg(feature = "cloud-storage")]
mod object;
mod remote;
#[cfg(all(test, feature = "cloud-storage"))]
mod tests;

#[cfg(feature = "cloud-storage")]
pub use object::MAX_DIFF_BYTES;
use remote::Remote;

/// Cloud storage backend configuration.
///
/// `Debug` hides the secrets. Serialization does not, so that a configuration
/// can be saved: treat the serialized form as a secret.
#[derive(Clone, Serialize, Deserialize)]
pub enum CloudBackend {
    /// Amazon S3 storage
    S3 {
        /// S3 bucket name
        bucket: String,
        /// AWS region
        region: String,
        /// Access key ID
        access_key: String,
        /// Secret access key (sensitive)
        secret_key: String,
        /// Optional endpoint override for S3-compatible services, addressed
        /// as `<endpoint>/<bucket>/<key>`
        endpoint: Option<String>,
    },
    /// Azure Blob Storage
    Azure {
        /// Storage account name
        account_name: String,
        /// Container name
        container: String,
        /// Account key, Base64 as Azure shows it (sensitive)
        account_key: String,
        /// Optional endpoint override
        endpoint: Option<String>,
    },
    /// Google Cloud Storage
    GCS {
        /// GCS bucket name
        bucket: String,
        /// Project ID. No request on objects needs it; it is only shown in
        /// `Debug` output
        project_id: String,
        /// Service account credentials JSON (sensitive)
        credentials_json: String,
    },
}

impl fmt::Debug for CloudBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::S3 {
                bucket,
                region,
                access_key,
                secret_key: _,
                endpoint,
            } => f
                .debug_struct("S3")
                .field("bucket", bucket)
                .field("region", region)
                .field("access_key", access_key)
                .field("secret_key", &REDACTED)
                .field("endpoint", &endpoint.as_deref().map(redacted_url))
                .finish(),
            Self::Azure {
                account_name,
                container,
                account_key: _,
                endpoint,
            } => f
                .debug_struct("Azure")
                .field("account_name", account_name)
                .field("container", container)
                .field("account_key", &REDACTED)
                .field("endpoint", &endpoint.as_deref().map(redacted_url))
                .finish(),
            Self::GCS {
                bucket,
                project_id,
                credentials_json: _,
            } => f
                .debug_struct("GCS")
                .field("bucket", bucket)
                .field("project_id", project_id)
                .field("credentials_json", &REDACTED)
                .finish(),
        }
    }
}

fn redacted_url(url: &str) -> String {
    legalis_net::redact::redact_url(url)
}

/// Cloud storage configuration
#[derive(Debug, Clone)]
pub struct CloudStorageConfig {
    /// Cloud backend to use
    pub backend: CloudBackend,
    /// Compress stored diffs (Zstandard). Reading does not depend on it: each
    /// object says whether it is compressed
    pub compression: bool,
    /// Encrypt diffs before they are sent, with the keys given to
    /// [`CloudStorage::with_keys`], and refuse objects that are not encrypted
    pub encryption: bool,
    /// How long the local copy of a diff is used, in seconds; 0 keeps none
    pub cache_ttl: u64,
}

impl Default for CloudStorageConfig {
    fn default() -> Self {
        Self {
            backend: CloudBackend::S3 {
                bucket: "legalis-diffs".to_string(),
                region: "us-east-1".to_string(),
                access_key: String::new(),
                secret_key: String::new(),
                endpoint: None,
            },
            compression: true,
            encryption: true,
            cache_ttl: 3600,
        }
    }
}

struct CacheEntry {
    diff: StatuteDiff,
    /// Length of the diff as JSON.
    size: usize,
    stored_at: DateTime<Utc>,
}

/// The local copies.
struct Cache {
    entries: HashMap<String, CacheEntry>,
    ttl: u64,
    clock: Arc<dyn Clock>,
}

impl Cache {
    fn fresh(&self, key: &str) -> Option<StatuteDiff> {
        let entry = self.entries.get(key)?;
        let age = self.clock.now().signed_duration_since(entry.stored_at);
        // A negative age (the clock was set back) says nothing: not fresh.
        let age = u64::try_from(age.num_milliseconds()).ok()? / 1000;
        (age < self.ttl).then(|| entry.diff.clone())
    }

    fn insert(&mut self, key: &str, diff: StatuteDiff, size: usize) {
        if self.ttl > 0 {
            let stored_at = self.clock.now();
            self.entries.insert(
                key.to_string(),
                CacheEntry {
                    diff,
                    size,
                    stored_at,
                },
            );
        }
    }

    fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }
}

/// Cloud storage client for statute diffs
pub struct CloudStorage {
    config: CloudStorageConfig,
    cache: Cache,
    remote: Remote,
}

impl fmt::Debug for CloudStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CloudStorage")
            .field("config", &self.config)
            .field("cached", &self.cache.entries.len())
            .finish_non_exhaustive()
    }
}

impl CloudStorage {
    /// Creates a client. Nothing is sent and nothing is checked before the
    /// first operation.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_crypto::aead::{AeadAlgorithm, KeyId, KeyRing, SymmetricKey};
    /// use legalis_diff::cloud::{CloudBackend, CloudStorage, CloudStorageConfig};
    ///
    /// let mut keys = KeyRing::new();
    /// keys.insert_primary(
    ///     KeyId::new("diffs-2026")?,
    ///     SymmetricKey::generate(AeadAlgorithm::XChaCha20Poly1305)?,
    /// )?;
    /// let storage = CloudStorage::new(CloudStorageConfig {
    ///     backend: CloudBackend::S3 {
    ///         bucket: "my-bucket".to_string(),
    ///         region: "us-west-2".to_string(),
    ///         access_key: "key".to_string(),
    ///         secret_key: "secret".to_string(),
    ///         endpoint: None,
    ///     },
    ///     compression: true,
    ///     encryption: true,
    ///     cache_ttl: 3600,
    /// })
    /// .with_keys(keys);
    /// assert_eq!(storage.cache_stats().entries, 0);
    /// # Ok::<(), legalis_crypto::CryptoError>(())
    /// ```
    pub fn new(config: CloudStorageConfig) -> Self {
        Self {
            cache: Cache {
                entries: HashMap::new(),
                ttl: config.cache_ttl,
                clock: Arc::new(SystemClock),
            },
            config,
            remote: Remote::default(),
        }
    }

    /// The keys that diffs are encrypted with (the primary key of the ring)
    /// and decrypted with (the key an object names).
    #[must_use]
    pub fn with_keys(mut self, keys: KeyRing) -> Self {
        self.remote.keys = Some(keys);
        self
    }

    /// HTTP options of the requests: private certificate authorities, proxies,
    /// connection timeout.
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.remote.options = AssertUnwindSafe(options);
        self
    }

    /// Which failed requests are repeated, and how often.
    #[must_use]
    pub fn with_retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.remote.retry = policy;
        self
    }

    /// Another endpoint of the store. It replaces the one in the backend
    /// configuration, and is the only way to set one for
    /// [`CloudBackend::GCS`], whose configuration has no such field.
    #[must_use]
    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.remote.endpoint = Some(endpoint.into());
        self
    }

    /// The clock that decides when a cached diff is too old.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.cache.clock = clock;
        self
    }

    /// Stores a diff in the bucket under `key`, replacing what is there.
    ///
    /// # Examples
    ///
    /// ```
    /// use legalis_core::{Statute, Effect, EffectType};
    /// use legalis_diff::{diff, cloud::{CloudStorage, CloudStorageConfig}};
    ///
    /// let old = Statute::new("law", "Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let new = Statute::new("law", "New Title", Effect::new(EffectType::Grant, "Benefit"));
    /// let diff_result = diff(&old, &new).unwrap();
    ///
    /// // The default configuration has no credentials.
    /// let mut storage = CloudStorage::new(CloudStorageConfig::default());
    /// let error = storage.store("diff-001", &diff_result).unwrap_err();
    /// assert!(error.is_not_configured() || error.is_unsupported());
    /// ```
    ///
    /// # Errors
    ///
    /// "Not configured" without credentials or, with encryption, without keys
    /// (nothing is sent); a refusal or failure of the store. After an error
    /// for which [`crate::DiffError::is_outcome_unknown`] is true the object may
    /// have been written; storing it again is safe.
    pub fn store(&mut self, key: &str, diff: &StatuteDiff) -> DiffResult<()> {
        block_on_scoped(self.store_async(key, diff))?
    }

    /// [`Self::store`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::store`].
    pub async fn store_async(&mut self, key: &str, diff: &StatuteDiff) -> DiffResult<()> {
        // Whatever happens, the copy of the former object is no longer known
        // to be right.
        self.cache.remove(key);
        let session = self.remote.connect(&self.config)?;
        let size = session.put(key, diff).await?;
        self.cache.insert(key, diff.clone(), size);
        Ok(())
    }

    /// Retrieves a diff: from the local copy while it is fresh, otherwise from
    /// the bucket. `None` means that the bucket has no such object.
    ///
    /// # Errors
    ///
    /// "Not configured" without credentials; a refusal or failure of the
    /// store; an object that is damaged, was not written by this module, does
    /// not decrypt, or is not encrypted although the configuration asks for
    /// encryption.
    pub fn retrieve(&mut self, key: &str) -> DiffResult<Option<StatuteDiff>> {
        if let Some(diff) = self.cache.fresh(key) {
            return Ok(Some(diff));
        }
        block_on_scoped(self.retrieve_async(key))?
    }

    /// [`Self::retrieve`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::retrieve`].
    pub async fn retrieve_async(&mut self, key: &str) -> DiffResult<Option<StatuteDiff>> {
        if let Some(diff) = self.cache.fresh(key) {
            return Ok(Some(diff));
        }
        self.cache.remove(key);
        let session = self.remote.connect(&self.config)?;
        let Some((diff, size)) = session.get(key).await? else {
            return Ok(None);
        };
        self.cache.insert(key, diff.clone(), size);
        Ok(Some(diff))
    }

    /// Deletes a diff from the bucket. Deleting what is not there succeeds.
    ///
    /// # Errors
    ///
    /// "Not configured" without credentials; a refusal or failure of the
    /// store.
    pub fn delete(&mut self, key: &str) -> DiffResult<()> {
        block_on_scoped(self.delete_async(key))?
    }

    /// [`Self::delete`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::delete`].
    pub async fn delete_async(&mut self, key: &str) -> DiffResult<()> {
        self.cache.remove(key);
        self.remote.connect(&self.config)?.delete(key).await
    }

    /// The keys of all objects in the bucket that start with `prefix`, sorted.
    /// The bucket may hold objects that are not diffs; they are listed too.
    ///
    /// # Errors
    ///
    /// "Not configured" without credentials; a refusal or failure of the
    /// store.
    pub fn list(&self, prefix: Option<&str>) -> DiffResult<Vec<String>> {
        block_on_scoped(self.list_async(prefix))?
    }

    /// [`Self::list`] for async callers.
    ///
    /// # Errors
    ///
    /// As [`Self::list`].
    pub async fn list_async(&self, prefix: Option<&str>) -> DiffResult<Vec<String>> {
        let session = self.remote.connect(&self.config)?;
        let mut keys = session.list(prefix.unwrap_or_default()).await?;
        keys.sort();
        Ok(keys)
    }

    /// Clears the local cache. The bucket is not touched.
    pub fn clear_cache(&mut self) {
        self.cache.entries.clear();
    }

    /// Gets cache statistics
    pub fn cache_stats(&self) -> CacheStats {
        CacheStats {
            entries: self.cache.entries.len(),
            size_bytes: self.cache.entries.values().map(|entry| entry.size).sum(),
        }
    }
}

/// Cache statistics
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheStats {
    /// Number of cached entries, including those that are too old to be used
    /// and were not asked for since
    pub entries: usize,
    /// Total length in bytes of the cached diffs as JSON
    pub size_bytes: usize,
}

/// Uploads several diffs, one after the other over one client, and returns
/// their keys.
///
/// # Errors
///
/// The first failure. The diffs before it are stored, those after it were not
/// sent; [`batch_upload_each`] reports each one.
pub fn batch_upload(
    storage: &mut CloudStorage,
    diffs: &[(String, StatuteDiff)],
) -> DiffResult<Vec<String>> {
    let results = upload(storage, diffs, true)?;
    results
        .into_iter()
        .map(|(key, result)| result.map(|()| key))
        .collect()
}

/// Uploads several diffs, goes on after a failure, and reports the result for
/// each key.
///
/// # Errors
///
/// When no request could be made at all ("not configured").
pub fn batch_upload_each(
    storage: &mut CloudStorage,
    diffs: &[(String, StatuteDiff)],
) -> DiffResult<Vec<(String, DiffResult<()>)>> {
    upload(storage, diffs, false)
}

fn upload(
    storage: &mut CloudStorage,
    diffs: &[(String, StatuteDiff)],
    stop_at_failure: bool,
) -> DiffResult<Vec<(String, DiffResult<()>)>> {
    if diffs.is_empty() {
        return Ok(Vec::new());
    }
    block_on_scoped(async {
        let session = storage.remote.connect(&storage.config)?;
        session.check_writable()?;
        let mut results = Vec::with_capacity(diffs.len());
        for (key, diff) in diffs {
            storage.cache.remove(key);
            let result = session.put(key, diff).await;
            let failed = result.is_err();
            results.push((
                key.clone(),
                result.map(|size| storage.cache.insert(key, diff.clone(), size)),
            ));
            if failed && stop_at_failure {
                break;
            }
        }
        Ok(results)
    })?
}

/// Downloads several diffs over one client. A key that the bucket does not
/// have is missing from the result.
///
/// # Errors
///
/// The first failure, as [`CloudStorage::retrieve`].
pub fn batch_download(
    storage: &mut CloudStorage,
    keys: &[String],
) -> DiffResult<Vec<(String, StatuteDiff)>> {
    block_on_scoped(async {
        let mut session = None;
        let mut diffs = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(diff) = storage.cache.fresh(key) {
                diffs.push((key.clone(), diff));
                continue;
            }
            storage.cache.remove(key);
            let session = match &session {
                Some(session) => session,
                None => session.insert(storage.remote.connect(&storage.config)?),
            };
            if let Some((diff, size)) = session.get(key).await? {
                storage.cache.insert(key, diff.clone(), size);
                diffs.push((key.clone(), diff));
            }
        }
        Ok(diffs)
    })?
}
