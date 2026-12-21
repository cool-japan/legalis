//! Typed configuration of the object-storage backends. Each backend is
//! available only with its cargo feature; `Debug` output never shows a
//! secret.

#[cfg(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs"))]
use std::fmt;
#[cfg(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs"))]
use std::time::Duration;

#[cfg(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs"))]
use crate::redact::REDACTED;

/// Default limit per attempt of the requests to a store.
pub const DEFAULT_BACKEND_TIMEOUT_SECS: u64 = 30;

/// Settings of an S3-compatible store (feature `blob-s3`).
#[cfg(feature = "blob-s3")]
#[derive(Clone, PartialEq, Eq)]
pub struct S3Settings {
    pub(crate) endpoint: String,
    pub(crate) region: String,
    pub(crate) bucket: String,
    pub(crate) access_key_id: String,
    pub(crate) secret_access_key: String,
    pub(crate) session_token: Option<String>,
    pub(crate) path_style: bool,
    pub(crate) timeout: Duration,
}

#[cfg(feature = "blob-s3")]
impl fmt::Debug for S3Settings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("S3Settings")
            .field("endpoint", &self.endpoint)
            .field("region", &self.region)
            .field("bucket", &self.bucket)
            .field("access_key_id", &self.access_key_id)
            .field("secret_access_key", &REDACTED)
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| REDACTED),
            )
            .field("path_style", &self.path_style)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[cfg(feature = "blob-s3")]
impl S3Settings {
    /// An endpoint (`https://s3.eu-west-1.amazonaws.com`, or a MinIO /
    /// Ceph URL), region, bucket and static credentials. Virtual-host
    /// addressing and a 30 s limit per attempt by default; retries follow
    /// [`super::BlobClientBuilder::retry_policy`].
    pub fn new(
        endpoint: &str,
        region: &str,
        bucket: &str,
        access_key_id: &str,
        secret_access_key: &str,
    ) -> Self {
        Self {
            endpoint: endpoint.trim_end_matches('/').to_string(),
            region: region.to_string(),
            bucket: bucket.to_string(),
            access_key_id: access_key_id.to_string(),
            secret_access_key: secret_access_key.to_string(),
            session_token: None,
            path_style: false,
            timeout: Duration::from_secs(DEFAULT_BACKEND_TIMEOUT_SECS),
        }
    }

    /// Temporary credentials' session token.
    pub fn session_token(mut self, token: &str) -> Self {
        self.session_token = Some(token.to_string());
        self
    }

    /// Path-style addressing (`<endpoint>/<bucket>/<key>`), needed by most
    /// S3-compatible stores.
    pub fn path_style(mut self, path_style: bool) -> Self {
        self.path_style = path_style;
        self
    }

    /// Limit per attempt of the requests to the store, unless
    /// [`super::BlobClientBuilder::attempt_timeout`] sets one.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// The bucket.
    pub fn bucket(&self) -> &str {
        &self.bucket
    }
}

/// Settings of an Azure Blob Storage container (feature `blob-azure`).
#[cfg(feature = "blob-azure")]
#[derive(Clone, PartialEq, Eq)]
pub struct AzureSettings {
    pub(crate) account_name: String,
    pub(crate) account_key_b64: String,
    pub(crate) container: String,
    pub(crate) endpoint: Option<String>,
    pub(crate) timeout: Duration,
}

#[cfg(feature = "blob-azure")]
impl fmt::Debug for AzureSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AzureSettings")
            .field("account_name", &self.account_name)
            .field("account_key_b64", &REDACTED)
            .field("container", &self.container)
            .field("endpoint", &self.endpoint)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[cfg(feature = "blob-azure")]
impl AzureSettings {
    /// Shared Key credentials (account name, Base64 account key) and the
    /// container.
    pub fn new(account_name: &str, account_key_b64: &str, container: &str) -> Self {
        Self {
            account_name: account_name.to_string(),
            account_key_b64: account_key_b64.to_string(),
            container: container.to_string(),
            endpoint: None,
            timeout: Duration::from_secs(DEFAULT_BACKEND_TIMEOUT_SECS),
        }
    }

    /// Another endpoint than `https://<account>.blob.core.windows.net`
    /// (Azurite, sovereign clouds).
    pub fn endpoint(mut self, endpoint: &str) -> Self {
        self.endpoint = Some(endpoint.trim_end_matches('/').to_string());
        self
    }

    /// Limit per attempt of the requests to the store, unless
    /// [`super::BlobClientBuilder::attempt_timeout`] sets one.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

/// Settings of a Google Cloud Storage bucket (feature `blob-gcs`).
#[cfg(feature = "blob-gcs")]
#[derive(Clone, PartialEq, Eq)]
pub struct GcsSettings {
    pub(crate) bucket: String,
    pub(crate) service_account_json: String,
    pub(crate) endpoint: Option<String>,
    pub(crate) oauth_endpoint: Option<String>,
    pub(crate) timeout: Duration,
}

#[cfg(feature = "blob-gcs")]
impl fmt::Debug for GcsSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GcsSettings")
            .field("bucket", &self.bucket)
            .field("service_account_json", &REDACTED)
            .field("endpoint", &self.endpoint)
            .field("oauth_endpoint", &self.oauth_endpoint)
            .field("timeout", &self.timeout)
            .finish()
    }
}

#[cfg(feature = "blob-gcs")]
impl GcsSettings {
    /// The bucket and the service-account key file contents (JSON with
    /// `client_email`, `private_key` as an RSA PKCS#8 or PKCS#1 PEM, and
    /// optionally `token_uri`).
    pub fn new(bucket: &str, service_account_json: &str) -> Self {
        Self {
            bucket: bucket.to_string(),
            service_account_json: service_account_json.to_string(),
            endpoint: None,
            oauth_endpoint: None,
            timeout: Duration::from_secs(DEFAULT_BACKEND_TIMEOUT_SECS),
        }
    }

    /// Another storage endpoint than `https://storage.googleapis.com`.
    pub fn endpoint(mut self, endpoint: &str) -> Self {
        self.endpoint = Some(endpoint.trim_end_matches('/').to_string());
        self
    }

    /// Another OAuth token endpoint than the key file's `token_uri`.
    pub fn oauth_endpoint(mut self, endpoint: &str) -> Self {
        self.oauth_endpoint = Some(endpoint.to_string());
        self
    }

    /// Limit per attempt of the requests to the store, unless
    /// [`super::BlobClientBuilder::attempt_timeout`] sets one.
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BackendConfig {
    #[cfg(feature = "blob-s3")]
    S3(S3Settings),
    #[cfg(feature = "blob-azure")]
    Azure(AzureSettings),
    #[cfg(feature = "blob-gcs")]
    Gcs(GcsSettings),
}

/// Which store to use. Construct it with the constructor of an enabled
/// backend feature; without any backend feature no value can be built,
/// and [`super::BlobClient::from_config`] with `None` is the typed
/// `NotConfigured` error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobConfig {
    pub(crate) backend: BackendConfig,
}

impl BlobConfig {
    /// An S3-compatible store.
    #[cfg(feature = "blob-s3")]
    pub fn s3(settings: S3Settings) -> Self {
        Self {
            backend: BackendConfig::S3(settings),
        }
    }

    /// An Azure Blob Storage container.
    #[cfg(feature = "blob-azure")]
    pub fn azure(settings: AzureSettings) -> Self {
        Self {
            backend: BackendConfig::Azure(settings),
        }
    }

    /// A Google Cloud Storage bucket.
    #[cfg(feature = "blob-gcs")]
    pub fn gcs(settings: GcsSettings) -> Self {
        Self {
            backend: BackendConfig::Gcs(settings),
        }
    }

    /// The backend name (`s3`, `azure`, `gcs`).
    pub fn backend_name(&self) -> &'static str {
        match self.backend {
            #[cfg(feature = "blob-s3")]
            BackendConfig::S3(_) => "s3",
            #[cfg(feature = "blob-azure")]
            BackendConfig::Azure(_) => "azure",
            #[cfg(feature = "blob-gcs")]
            BackendConfig::Gcs(_) => "gcs",
        }
    }
}
