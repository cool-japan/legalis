//! AWS KMS (feature `kms-aws`): an asynchronous client of the KMS JSON
//! API ([`AwsKmsClient`]) and a legalis-crypto key store on it
//! ([`AwsKmsKeyStore`]).
//!
//! Requests are signed with this crate's [`crate::sigv4`] signer (service
//! `kms`) and sent by [`crate::http::HttpClient`] without following
//! redirects; answers are limited to 1 MiB and parsed strictly.
//! Credentials come only from explicit configuration
//! ([`crate::sigv4::Credentials`], optionally with an STS session token);
//! without them [`AwsKmsClientBuilder::build`] is
//! [`crate::NetError::NotConfigured`].
//!
//! Operations: `CreateKey`, `DescribeKey`, `GetPublicKey`, `ListKeys`,
//! `ListResourceTags`, `TagResource`, `CreateAlias`, `Sign`, `Verify`,
//! `Encrypt`, `Decrypt`, `GenerateDataKey`, `RotateKeyOnDemand`,
//! `ScheduleKeyDeletion`. ML-DSA-44 / 65 / 87 keys sign `RAW` messages
//! or an externally computed μ (`EXTERNAL_MU`), so messages of any size
//! and legalis-crypto's framed signatures work without the 4096-byte limit.
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::kms::aws::{AwsCreateKey, AwsKmsClient, AwsMessage, AwsSigningAlgorithm};
//! use legalis_net::sigv4::Credentials;
//! use legalis_net::test_util::kms::MockAwsKms;
//!
//! let mock = MockAwsKms::start("eu-west-1", "AKIDEXAMPLE", "secret")?;
//! let client = AwsKmsClient::builder("eu-west-1")
//!     .credentials(Credentials::new("AKIDEXAMPLE", "secret"))
//!     .endpoint(mock.endpoint())
//!     .allow_plain_http(true)
//!     .http_client(mock.http_client()?)
//!     .build()?;
//! let key = client.create_key(&AwsCreateKey::ml_dsa_65()).await?;
//! // Verified locally against the key's public half before it is returned.
//! let signature = client
//!     .sign(key.arn(), AwsSigningAlgorithm::MlDsaShake256, AwsMessage::Raw(b"statute 42"))
//!     .await?;
//! assert_eq!(signature.as_bytes().len(), 3309);
//! # Ok(())
//! # }
//! ```
//!
//! # Not provided
//!
//! Signing algorithms whose results this crate cannot verify locally
//! (ECDSA with SHA-512, P-521, secp256k1, Ed25519, SM2) are not offered;
//! nor are HMAC keys, ML-KEM keys (`Encapsulate` / `Decapsulate`), key
//! agreement, imported key material, grants, key policies, multi-Region
//! replication or custom key stores. Credentials are never read from the
//! environment, profiles or instance metadata.

mod client;
mod store;
mod types;

pub use client::{
    AwsKmsClient, AwsKmsClientBuilder, MAX_ENCRYPT_PLAINTEXT_BYTES, MAX_RAW_MESSAGE_BYTES,
    MAX_RESPONSE_BYTES,
};
pub use store::AwsKmsKeyStore;
pub use types::{
    AwsCreateKey, AwsDataKey, AwsEncryptionAlgorithm, AwsKeyListEntry, AwsKeyMetadata, AwsKeyPage,
    AwsKeySpec, AwsKeyState, AwsKeyUsage, AwsMessage, AwsPublicKey, AwsSignature,
    AwsSigningAlgorithm,
};
