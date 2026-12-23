//! Object storage: one facade, [`BlobClient`], over S3-compatible stores
//! (feature `blob-s3`), Azure Blob Storage (`blob-azure`) and Google Cloud
//! Storage (`blob-gcs`). Every backend feature is off by default, and
//! every request of every backend is sent by this crate's
//! [`HttpClient`](crate::http::HttpClient): signed with [`crate::sigv4`]
//! (S3), Shared Key (Azure) or an OAuth 2.0 bearer token obtained with a
//! service-account assertion (GCS). So every answer has a size limit,
//! retries pause on the injected clock, redirects are never followed, and
//! nothing is guessed: an answer without the object's size, or a listing
//! that is truncated without a continuation token, is an error.
//!
//! The client is built from a typed [`BlobConfig`];
//! [`BlobClient::from_config`] with `None` is the typed
//! [`NetError::NotConfigured`](crate::NetError::NotConfigured) error, never
//! a silent no-op.
//!
//! | operation | S3 | Azure | GCS |
//! |---|---|---|---|
//! | `put`, `get`, `head`, `delete` | yes | yes | yes |
//! | `list(prefix)` | every page (ListObjectsV2) | every page (List Blobs) | every page (JSON API) |
//! | `put_if_absent` (atomic) | `If-None-Match: *` | `If-None-Match: *` | `ifGenerationMatch=0` |
//! | `put_reader` (streaming upload) | multipart, 5 MiB parts | Put Block / Put Block List | resumable upload |
//! | `download_to` (streaming download) | ranged reads | ranged reads | ranged reads |
//!
//! Error messages carry the store's error code at most, shortened and
//! scrubbed of signatures and tokens.
//!
//! With the `blob-s3` and `test-util` features, against the mock S3 store
//! (which verifies every SigV4 signature):
//!
//! ```
//! # #[cfg(feature = "blob-s3")]
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::blob::{BlobClient, BlobConfig, S3Settings};
//! use legalis_net::test_util::blob::MockS3;
//!
//! let s3 = MockS3::start("eu-west-1", "evidence", "AKID", "secret")?;
//! let settings = S3Settings::new(&s3.endpoint(), "eu-west-1", "evidence", "AKID", "secret")
//!     .path_style(true);
//! let client = BlobClient::builder(BlobConfig::s3(settings))
//!     .http_options(s3.client_options())
//!     .build()?;
//! client.put_if_absent("cases/1.json", b"{}".to_vec()).await?;
//! assert_eq!(client.get("cases/1.json").await?, b"{}");
//! assert_eq!(client.list("cases/").await?, ["cases/1.json"]);
//! # Ok(())
//! # }
//! # #[cfg(not(feature = "blob-s3"))]
//! # fn main() {
//! #     let missing = legalis_net::blob::BlobClient::from_config(None);
//! #     assert!(matches!(missing, Err(ref e) if e.is_not_configured()));
//! # }
//! ```

#[cfg(feature = "blob-azure")]
mod azure;
mod client;
#[cfg(any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs"))]
mod common;
mod config;
mod error;
#[cfg(all(
    test,
    any(feature = "blob-s3", feature = "blob-azure", feature = "blob-gcs")
))]
mod fuzz;
#[cfg(feature = "blob-gcs")]
mod gcs;
#[cfg(feature = "blob-s3")]
mod s3;
#[cfg(any(feature = "blob-s3", feature = "blob-azure", test))]
mod s3_xml;

pub use client::{
    BlobClient, BlobClientBuilder, DEFAULT_DOWNLOAD_CHUNK_BYTES, DEFAULT_MAX_OBJECT_BYTES,
    MAX_KEY_BYTES, ObjectInfo, UPLOAD_PART_BYTES,
};
#[cfg(feature = "blob-azure")]
pub use config::AzureSettings;
#[cfg(feature = "blob-gcs")]
pub use config::GcsSettings;
#[cfg(feature = "blob-s3")]
pub use config::S3Settings;
pub use config::{BlobConfig, DEFAULT_BACKEND_TIMEOUT_SECS};
pub use error::BlobError;
