//! The object-storage facade.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

#[cfg(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs"))]
use super::config::BackendConfig;
use super::config::BlobConfig;
use super::error::BlobError;
use crate::error::NetError;
use crate::http::{Clock, HttpClient, HttpClientOptions, RetryPolicy};

/// Default largest object [`BlobClient::get`] returns (64 MiB).
pub const DEFAULT_MAX_OBJECT_BYTES: u64 = 64 * 1024 * 1024;
/// Part size of streaming uploads (5 MiB, the S3 minimum).
pub const UPLOAD_PART_BYTES: usize = 5 * 1024 * 1024;
/// Default chunk size of streaming downloads (4 MiB).
pub const DEFAULT_DOWNLOAD_CHUNK_BYTES: u64 = 4 * 1024 * 1024;
/// Longest accepted object key in bytes (the S3 limit).
pub const MAX_KEY_BYTES: usize = 1024;

/// Metadata of an object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectInfo {
    pub(crate) key: String,
    pub(crate) size: u64,
    pub(crate) content_type: Option<String>,
    pub(crate) etag: Option<String>,
    pub(crate) last_modified: Option<String>,
}

impl ObjectInfo {
    /// The key.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The size in bytes, as the store reported it (an answer without a
    /// size is an error, never a size of 0).
    pub fn size(&self) -> u64 {
        self.size
    }

    /// The content type, when the store reports one.
    pub fn content_type(&self) -> Option<&str> {
        self.content_type.as_deref()
    }

    /// The entity tag, when the store reports one.
    pub fn etag(&self) -> Option<&str> {
        self.etag.as_deref()
    }

    /// The last modification time (HTTP date text), when reported.
    pub fn last_modified(&self) -> Option<&str> {
        self.last_modified.as_deref()
    }
}

enum Backend {
    #[cfg(feature = "blob-s3")]
    S3(Box<super::s3::S3Backend>),
    #[cfg(feature = "blob-azure")]
    Azure(Box<super::azure::AzureBackend>),
    #[cfg(feature = "blob-gcs")]
    Gcs(Box<super::gcs::GcsBackend>),
}

/// Builder for [`BlobClient`].
#[derive(Debug)]
pub struct BlobClientBuilder {
    config: BlobConfig,
    options: HttpClientOptions,
    retry: RetryPolicy,
    clock: Option<Arc<dyn Clock>>,
    attempt_timeout: Option<Duration>,
    max_object_bytes: u64,
    download_chunk_bytes: u64,
    follow_redirects: bool,
}

#[cfg_attr(
    not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
    allow(unused_variables, unreachable_code)
)]
impl BlobClientBuilder {
    /// HTTP options of the requests to the store (redirects are not
    /// followed, whatever these options say, unless
    /// [`Self::follow_redirects`] opts in).
    pub fn http_options(mut self, options: HttpClientOptions) -> Self {
        self.options = options;
        self
    }

    /// Follow HTTP redirects (off by default: a followed redirect would
    /// hand the signed requests and credentials to whatever origin the server
    /// names). With the opt-in, the redirect limit of the HTTP options
    /// applies.
    pub fn follow_redirects(mut self, follow: bool) -> Self {
        self.follow_redirects = follow;
        self
    }

    /// Retry policy of the requests to the store.
    pub fn retry_policy(mut self, policy: RetryPolicy) -> Self {
        self.retry = policy;
        self
    }

    /// Clock of the requests to the store (timeouts, pauses between
    /// retries, signature and token times).
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Limit per attempt of the requests to the store (default: the
    /// backend settings' timeout).
    pub fn attempt_timeout(mut self, timeout: Duration) -> Self {
        self.attempt_timeout = Some(timeout);
        self
    }

    /// Largest object [`BlobClient::get`] accepts (default
    /// [`DEFAULT_MAX_OBJECT_BYTES`]).
    pub fn max_object_bytes(mut self, limit: u64) -> Self {
        self.max_object_bytes = limit;
        self
    }

    /// Chunk size of [`BlobClient::download_to`] (default
    /// [`DEFAULT_DOWNLOAD_CHUNK_BYTES`]).
    pub fn download_chunk_bytes(mut self, chunk: u64) -> Self {
        self.download_chunk_bytes = chunk.max(1);
        self
    }

    /// Build the client.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for a missing endpoint, region, bucket
    /// or credential; [`NetError::Blob`] for an unusable credential (an
    /// account key that is not Base64, a service-account file without an
    /// RSA key); [`NetError::InvalidUrl`]; whatever
    /// [`HttpClientOptions::build`] reports.
    pub fn build(self) -> Result<BlobClient, NetError> {
        let backend_timeout: Option<Duration> = match self.config.backend {
            #[cfg(feature = "blob-s3")]
            BackendConfig::S3(ref settings) => Some(settings.timeout),
            #[cfg(feature = "blob-azure")]
            BackendConfig::Azure(ref settings) => Some(settings.timeout),
            #[cfg(feature = "blob-gcs")]
            BackendConfig::Gcs(ref settings) => Some(settings.timeout),
        };
        let options = if self.follow_redirects {
            self.options
        } else {
            self.options.max_redirects(0)
        };
        let mut builder = HttpClient::builder(options)
            .retry_policy(self.retry)
            .max_response_bytes(self.max_object_bytes);
        if let Some(clock) = self.clock {
            builder = builder.clock(clock);
        }
        if let Some(timeout) = self.attempt_timeout.or(backend_timeout) {
            builder = builder.attempt_timeout(timeout);
        }
        let http = builder.build()?;
        let backend = match self.config.backend {
            #[cfg(feature = "blob-s3")]
            BackendConfig::S3(ref settings) => {
                Backend::S3(Box::new(super::s3::S3Backend::new(settings)?))
            }
            #[cfg(feature = "blob-azure")]
            BackendConfig::Azure(ref settings) => {
                Backend::Azure(Box::new(super::azure::AzureBackend::new(settings)?))
            }
            #[cfg(feature = "blob-gcs")]
            BackendConfig::Gcs(ref settings) => {
                Backend::Gcs(Box::new(super::gcs::GcsBackend::new(settings)?))
            }
        };
        Ok(BlobClient {
            backend,
            http,
            max_object_bytes: self.max_object_bytes,
            download_chunk_bytes: self.download_chunk_bytes,
            name: self.config.backend_name(),
        })
    }
}

/// One object-storage interface over S3, Azure Blob Storage and Google
/// Cloud Storage (each behind its own cargo feature).
///
/// See the [module documentation](super) for what each backend supports.
pub struct BlobClient {
    #[cfg_attr(
        not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
        allow(dead_code)
    )]
    backend: Backend,
    #[cfg_attr(
        not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
        allow(dead_code)
    )]
    http: HttpClient,
    #[cfg_attr(
        not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
        allow(dead_code)
    )]
    max_object_bytes: u64,
    #[cfg_attr(
        not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
        allow(dead_code)
    )]
    download_chunk_bytes: u64,
    name: &'static str,
}

impl fmt::Debug for BlobClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobClient")
            .field("backend", &self.name)
            .field("max_object_bytes", &self.max_object_bytes)
            .finish_non_exhaustive()
    }
}

fn check_key(key: &str) -> Result<(), NetError> {
    if key.is_empty() {
        return Err(BlobError::InvalidKey {
            reason: "empty".to_string(),
        }
        .into());
    }
    if key.len() > MAX_KEY_BYTES {
        return Err(BlobError::InvalidKey {
            reason: format!("longer than {MAX_KEY_BYTES} bytes"),
        }
        .into());
    }
    Ok(())
}

#[cfg_attr(
    not(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")),
    allow(unused_variables, unused_mut, unreachable_code)
)]
impl BlobClient {
    /// A builder for `config`.
    pub fn builder(config: BlobConfig) -> BlobClientBuilder {
        BlobClientBuilder {
            config,
            options: HttpClientOptions::new(),
            retry: RetryPolicy::new(),
            clock: None,
            attempt_timeout: None,
            max_object_bytes: DEFAULT_MAX_OBJECT_BYTES,
            download_chunk_bytes: DEFAULT_DOWNLOAD_CHUNK_BYTES,
            follow_redirects: false,
        }
    }

    /// A client with default settings for `config`, or the typed
    /// `NotConfigured` error when there is no configuration.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] for `None`; otherwise as
    /// [`BlobClientBuilder::build`].
    pub fn from_config(config: Option<BlobConfig>) -> Result<Self, NetError> {
        match config {
            Some(config) => Self::builder(config).build(),
            None => Err(NetError::not_configured("object storage")),
        }
    }

    /// The backend name (`s3`, `azure`, `gcs`).
    pub fn backend_name(&self) -> &'static str {
        self.name
    }

    /// Store `body` under `key`, replacing any existing object.
    ///
    /// # Errors
    ///
    /// [`NetError::Blob`] ([`BlobError::InvalidKey`],
    /// [`BlobError::AccessDenied`], [`BlobError::InvalidResponse`]);
    /// [`NetError::Status`] for other HTTP failures; timeouts and
    /// transport errors.
    pub async fn put(&self, key: &str, body: Vec<u8>) -> Result<(), NetError> {
        check_key(key)?;
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.put(&self.http, key, body).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.put(&self.http, key, body).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.put(&self.http, key, body).await,
        }
    }

    /// Store `body` under `key` only if no object exists there, atomically
    /// on the server (S3 and Azure `If-None-Match: *`, GCS
    /// `ifGenerationMatch=0`).
    ///
    /// # Errors
    ///
    /// [`BlobError::AlreadyExists`] when the key exists; otherwise as
    /// [`Self::put`].
    pub async fn put_if_absent(&self, key: &str, body: Vec<u8>) -> Result<(), NetError> {
        check_key(key)?;
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.put_if_absent(&self.http, key, body).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.put_if_absent(&self.http, key, body).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.put_if_absent(&self.http, key, body).await,
        }
    }

    /// Upload everything `reader` yields. Bodies up to
    /// [`UPLOAD_PART_BYTES`] go up in one request; longer ones in parts of
    /// that size (an S3 multipart upload, Azure Put Block / Put Block
    /// List, a GCS resumable upload), so memory use stays at one part (two
    /// on GCS, which reads one ahead to mark the last). Returns the number
    /// of bytes stored.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when reading fails (an S3 multipart upload is then
    /// aborted, a GCS upload session cancelled, uncommitted Azure blocks
    /// are discarded by the service); otherwise as [`Self::put`].
    pub async fn put_reader<R>(&self, key: &str, mut reader: R) -> Result<u64, NetError>
    where
        R: tokio::io::AsyncRead + Unpin + Send,
    {
        check_key(key)?;
        let first = read_chunk(&mut reader, UPLOAD_PART_BYTES).await?;
        if first.len() < UPLOAD_PART_BYTES {
            let length = first.len() as u64;
            self.put(key, first).await?;
            return Ok(length);
        }
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => {
                s3.multipart(&self.http, key, first, &mut reader, UPLOAD_PART_BYTES)
                    .await
            }
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => {
                azure
                    .put_blocks(&self.http, key, first, &mut reader, UPLOAD_PART_BYTES)
                    .await
            }
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => {
                gcs.put_resumable(&self.http, key, first, &mut reader, UPLOAD_PART_BYTES)
                    .await
            }
        }
    }

    /// The whole object.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`]; [`NetError::TooLarge`] above the
    /// configured object limit (enforced while reading);
    /// [`NetError::Status`] for other HTTP failures; timeouts and
    /// transport errors.
    pub async fn get(&self, key: &str) -> Result<Vec<u8>, NetError> {
        check_key(key)?;
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.get(&self.http, key, self.max_object_bytes).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.get(&self.http, key, self.max_object_bytes).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.get(&self.http, key, self.max_object_bytes).await,
        }
    }

    /// Bytes `start..=end` of the object and its total size.
    async fn get_range(&self, key: &str, start: u64, end: u64) -> Result<(Vec<u8>, u64), NetError> {
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.get_range(&self.http, key, start, end).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.get_range(&self.http, key, start, end).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.get_range(&self.http, key, start, end).await,
        }
    }

    /// Write the object to `writer` in ranged reads of the configured
    /// chunk size, so memory use stays at one chunk. Returns the number of
    /// bytes written.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] when writing fails; [`BlobError::InvalidResponse`]
    /// when the store answers another range than the one asked; otherwise
    /// as [`Self::get`].
    pub async fn download_to<W>(&self, key: &str, writer: &mut W) -> Result<u64, NetError>
    where
        W: tokio::io::AsyncWrite + Unpin + Send,
    {
        use tokio::io::AsyncWriteExt as _;
        check_key(key)?;
        let write_error = |e| NetError::Io {
            context: "writing a downloaded object".to_string(),
            source: e,
        };
        let mut offset = 0u64;
        loop {
            let end = offset.saturating_add(self.download_chunk_bytes - 1);
            let (chunk, total) = self.get_range(key, offset, end).await?;
            writer.write_all(&chunk).await.map_err(write_error)?;
            offset += chunk.len() as u64;
            if offset >= total || chunk.is_empty() {
                writer.flush().await.map_err(write_error)?;
                return Ok(offset);
            }
        }
    }

    /// Metadata of the object.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`]; [`BlobError::InvalidResponse`] when the
    /// store answers without a valid size (S3 and Azure: `Content-Length`;
    /// GCS: the object resource's `size`); otherwise as [`Self::get`].
    pub async fn head(&self, key: &str) -> Result<ObjectInfo, NetError> {
        check_key(key)?;
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.head(&self.http, key).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.head(&self.http, key).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.head(&self.http, key).await,
        }
    }

    /// Delete the object.
    ///
    /// # Errors
    ///
    /// [`BlobError::NotFound`] where the store reports it (Azure, GCS; S3
    /// answers success for a missing key); otherwise as [`Self::put`].
    pub async fn delete(&self, key: &str) -> Result<(), NetError> {
        check_key(key)?;
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.delete(&self.http, key).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.delete(&self.http, key).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.delete(&self.http, key).await,
        }
    }

    /// Every key starting with `prefix` (all pages).
    ///
    /// # Errors
    ///
    /// [`BlobError::InvalidResponse`] for a listing that cannot be parsed,
    /// is truncated without a continuation token, or repeats its token;
    /// otherwise as [`Self::get`].
    pub async fn list(&self, prefix: &str) -> Result<Vec<String>, NetError> {
        match self.backend {
            #[cfg(feature = "blob-s3")]
            Backend::S3(ref s3) => s3.list(&self.http, prefix).await,
            #[cfg(feature = "blob-azure")]
            Backend::Azure(ref azure) => azure.list(&self.http, prefix).await,
            #[cfg(feature = "blob-gcs")]
            Backend::Gcs(ref gcs) => gcs.list(&self.http, prefix).await,
        }
    }
}

/// Read until `size` bytes or the end of `reader`.
pub(crate) async fn read_chunk<R>(reader: &mut R, size: usize) -> Result<Vec<u8>, NetError>
where
    R: tokio::io::AsyncRead + Unpin + Send,
{
    use tokio::io::AsyncReadExt as _;
    let mut chunk = vec![0u8; size];
    let mut filled = 0;
    while filled < size {
        let read = reader
            .read(&mut chunk[filled..])
            .await
            .map_err(|e| NetError::Io {
                context: "reading an upload body".to_string(),
                source: e,
            })?;
        if read == 0 {
            break;
        }
        filled += read;
    }
    chunk.truncate(filled);
    Ok(chunk)
}
