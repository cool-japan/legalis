//! Backups in an object store.

use super::{BackupStorage, StorageFuture};
use crate::LodError;
use legalis_net::NetError;
use legalis_net::blob::{BlobClient, BlobError};

/// Objects of an S3 bucket, an Azure container or a Google Cloud Storage
/// bucket (features `backup-s3`, `backup-azure` and `backup-gcs`).
///
/// The store and its credentials are those of the client. Make one with
/// `BlobClient::from_config`, which reports a missing configuration.
#[derive(Debug)]
pub struct BlobStorage {
    client: BlobClient,
    prefix: String,
}

fn failed(error: NetError) -> LodError {
    let text = format!("backup storage: {error}");
    if error.is_not_configured() {
        LodError::not_configured(text)
    } else if error.is_outcome_unknown() {
        LodError::outcome_unknown(text)
    } else {
        LodError::SerializationError(text)
    }
}

impl BlobStorage {
    /// The objects whose keys begin with `prefix`, such as `graphs/`; it may
    /// be empty.
    pub fn new(client: BlobClient, prefix: impl Into<String>) -> Self {
        Self {
            client,
            prefix: prefix.into(),
        }
    }

    fn key(&self, name: &str) -> String {
        format!("{}{name}", self.prefix)
    }
}

impl BackupStorage for BlobStorage {
    fn put_new<'a>(&'a self, name: &'a str, bytes: Vec<u8>) -> StorageFuture<'a, bool> {
        Box::pin(async move {
            match self.client.put_if_absent(&self.key(name), bytes).await {
                Ok(()) => Ok(true),
                Err(error) => match error.as_blob() {
                    Some(BlobError::AlreadyExists { .. }) => Ok(false),
                    _ => Err(failed(error)),
                },
            }
        })
    }

    fn get<'a>(&'a self, name: &'a str, limit: u64) -> StorageFuture<'a, Option<Vec<u8>>> {
        Box::pin(async move {
            let key = self.key(name);
            let missing = |error: NetError| match error.as_blob() {
                Some(BlobError::NotFound { .. }) => Ok(None),
                _ => Err(failed(error)),
            };
            // The size is known before anything is fetched.
            match self.client.head(&key).await {
                Err(error) => return missing(error),
                Ok(object) if object.size() > limit => {
                    return Err(LodError::SerializationError(format!(
                        "backup storage: {key} has more than {limit} bytes"
                    )));
                }
                Ok(_) => {}
            }
            self.client.get(&key).await.map(Some).or_else(missing)
        })
    }

    fn list<'a>(&'a self, prefix: &'a str) -> StorageFuture<'a, Vec<String>> {
        Box::pin(async move {
            let keys = self.client.list(&self.key(prefix)).await.map_err(failed)?;
            Ok(keys
                .into_iter()
                .filter_map(|key| key.strip_prefix(&self.prefix).map(String::from))
                .collect())
        })
    }

    fn delete<'a>(&'a self, name: &'a str) -> StorageFuture<'a, ()> {
        Box::pin(async move {
            match self.client.delete(&self.key(name)).await {
                Err(error) if !matches!(error.as_blob(), Some(BlobError::NotFound { .. })) => {
                    Err(failed(error))
                }
                _ => Ok(()),
            }
        })
    }
}
