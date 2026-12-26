//! The bucket behind a [`super::CloudStorage`].

use super::CloudStorageConfig;
use crate::service_error::ServiceError;
use crate::{DiffResult, StatuteDiff};
use legalis_crypto::aead::KeyRing;
use legalis_net::HttpClientOptions;
use legalis_net::http::RetryPolicy;
use std::panic::AssertUnwindSafe;

/// Everything needed to reach the bucket that is not in the configuration.
///
/// The client itself is not kept: its pooled connections belong to the
/// runtime that opened them, and the synchronous operations each have their
/// own.
#[derive(Default)]
pub(super) struct Remote {
    pub(super) keys: Option<KeyRing>,
    /// Only read and cloned after it was set, so a panic during an operation
    /// cannot leave it half changed.
    pub(super) options: AssertUnwindSafe<HttpClientOptions>,
    pub(super) retry: RetryPolicy,
    pub(super) endpoint: Option<String>,
}

#[cfg(feature = "cloud-storage")]
mod session {
    use super::super::CloudBackend;
    use super::super::object::Codec;
    use super::{CloudStorageConfig, DiffResult, Remote, ServiceError, StatuteDiff};
    use legalis_net::NetError;
    use legalis_net::blob::{
        AzureSettings, BlobClient, BlobConfig, BlobError, GcsSettings, S3Settings,
    };

    /// A client and the form in which it stores diffs.
    pub(crate) struct Session<'a> {
        client: BlobClient,
        codec: Codec<'a>,
    }

    fn net(err: NetError) -> crate::DiffError {
        ServiceError::from(err).into()
    }

    fn is_not_found(err: &NetError) -> bool {
        matches!(err, NetError::Blob(inner) if matches!(**inner, BlobError::NotFound { .. }))
    }

    /// The endpoint of a region of AWS. The region becomes part of a host
    /// name, so nothing but a region name may get into it.
    fn aws_endpoint(region: &str) -> Result<String, ServiceError> {
        if region.is_empty() {
            return Err(ServiceError::not_configured("region of the S3 bucket"));
        }
        let well_formed = region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        if !well_formed {
            return Err(ServiceError::invalid(format!(
                "{region:?} is not the name of an AWS region"
            )));
        }
        let suffix = if region.starts_with("cn-") { ".cn" } else { "" };
        Ok(format!("https://s3.{region}.amazonaws.com{suffix}"))
    }

    fn blob_config(
        backend: &CloudBackend,
        endpoint: Option<&str>,
    ) -> Result<BlobConfig, ServiceError> {
        Ok(match backend {
            CloudBackend::S3 {
                bucket,
                region,
                access_key,
                secret_key,
                endpoint: configured,
            } => {
                let custom = endpoint.or(configured.as_deref());
                let url = match custom {
                    Some(url) => url.to_string(),
                    None => aws_endpoint(region)?,
                };
                // A bucket name with dots is not covered by the certificate
                // of the virtual host.
                let path_style = custom.is_some() || bucket.contains('.');
                BlobConfig::s3(
                    S3Settings::new(&url, region, bucket, access_key, secret_key)
                        .path_style(path_style),
                )
            }
            CloudBackend::Azure {
                account_name,
                container,
                account_key,
                endpoint: configured,
            } => {
                let settings = AzureSettings::new(account_name, account_key, container);
                BlobConfig::azure(match endpoint.or(configured.as_deref()) {
                    Some(url) => settings.endpoint(url),
                    None => settings,
                })
            }
            CloudBackend::GCS {
                bucket,
                project_id: _,
                credentials_json,
            } => {
                let settings = GcsSettings::new(bucket, credentials_json);
                BlobConfig::gcs(match endpoint {
                    Some(url) => settings.endpoint(url),
                    None => settings,
                })
            }
        })
    }

    impl Remote {
        /// A client for the configured bucket. Sends nothing.
        pub(crate) fn connect(&self, config: &CloudStorageConfig) -> DiffResult<Session<'_>> {
            let codec = Codec {
                compress: config.compression,
                encrypt: config.encryption,
                keys: self.keys.as_ref(),
            };
            let blob = blob_config(&config.backend, self.endpoint.as_deref())?;
            let client = BlobClient::builder(blob)
                .http_options(self.options.0.clone())
                .retry_policy(self.retry.clone())
                .build()
                .map_err(net)?;
            Ok(Session { client, codec })
        }
    }

    impl Session<'_> {
        /// Whether diffs can be written as the configuration asks.
        pub(crate) fn check_writable(&self) -> DiffResult<()> {
            self.codec.check()
        }

        pub(crate) async fn put(&self, key: &str, diff: &StatuteDiff) -> DiffResult<usize> {
            self.check_writable()?;
            let (object, size) = self.codec.encode(key, diff)?;
            self.client.put(key, object).await.map_err(net)?;
            Ok(size)
        }

        pub(crate) async fn get(&self, key: &str) -> DiffResult<Option<(StatuteDiff, usize)>> {
            match self.client.get(key).await {
                Ok(object) => self.codec.decode(key, &object).map(Some),
                Err(err) if is_not_found(&err) => Ok(None),
                Err(err) => Err(net(err)),
            }
        }

        pub(crate) async fn delete(&self, key: &str) -> DiffResult<()> {
            match self.client.delete(key).await {
                // S3 answers success for a missing key; Azure and Google say so.
                Err(err) if !is_not_found(&err) => Err(net(err)),
                _ => Ok(()),
            }
        }

        pub(crate) async fn list(&self, prefix: &str) -> DiffResult<Vec<String>> {
            self.client.list(prefix).await.map_err(net)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::aws_endpoint;

        #[test]
        fn only_a_region_name_gets_into_the_host() {
            assert_eq!(
                aws_endpoint("eu-west-1").ok().as_deref(),
                Some("https://s3.eu-west-1.amazonaws.com")
            );
            assert_eq!(
                aws_endpoint("cn-north-1").ok().as_deref(),
                Some("https://s3.cn-north-1.amazonaws.com.cn")
            );
            assert!(aws_endpoint("").is_err_and(|err| err.is_not_configured()));
            for bad in ["evil.example/", "a@b", "EU", "x.y"] {
                assert!(aws_endpoint(bad).is_err(), "{bad}");
            }
        }
    }
}

#[cfg(not(feature = "cloud-storage"))]
mod session {
    use super::{CloudStorageConfig, DiffResult, Remote, ServiceError, StatuteDiff};

    /// Cannot be created without the feature.
    pub(crate) enum Session {}

    impl Remote {
        pub(crate) fn connect(&self, _config: &CloudStorageConfig) -> DiffResult<Session> {
            let Self {
                keys: _,
                options: _,
                retry: _,
                endpoint: _,
            } = self;
            Err(ServiceError::unsupported("cloud storage (cargo feature `cloud-storage`)").into())
        }
    }

    impl Session {
        pub(crate) fn check_writable(&self) -> DiffResult<()> {
            match *self {}
        }

        pub(crate) async fn put(&self, _key: &str, _diff: &StatuteDiff) -> DiffResult<usize> {
            match *self {}
        }

        pub(crate) async fn get(&self, _key: &str) -> DiffResult<Option<(StatuteDiff, usize)>> {
            match *self {}
        }

        pub(crate) async fn delete(&self, _key: &str) -> DiffResult<()> {
            match *self {}
        }

        pub(crate) async fn list(&self, _prefix: &str) -> DiffResult<Vec<String>> {
            match *self {}
        }
    }
}
