//! Azure Key Vault keys (feature `kms-azure`): an asynchronous client of
//! the data-plane keys API ([`KeyVaultClient`]) and a legalis-crypto key
//! store on it ([`KeyVaultKeyStore`]).
//!
//! Requests carry a bearer token from an
//! [`crate::kms::entra::AccessTokenSource`] (usually
//! [`crate::kms::entra::EntraClientCredentials`]); a 401 drops the cached
//! token and the request is repeated once with a new one. Answers are
//! limited to 1 MiB and parsed strictly; key identifiers in answers must
//! name the same vault, key and version that were asked for, and listing
//! links (`nextLink`) are followed only within the vault.
//!
//! Operations: create (EC P-256 / P-384 / P-521 / P-256K, RSA, in software
//! or HSM), get, list keys and versions, sign a digest (ES256, ES384,
//! RS256 to RS512, PS256 to PS512; verified locally), verify, wrap and
//! unwrap, encrypt and decrypt (RSA-OAEP-256), rotate, update operations /
//! tags / enabled, delete.
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use std::sync::Arc;
//! use legalis_net::kms::azure::{KeyVaultClient, KeyVaultCreateKey, KeyVaultCurve, KeyVaultSignatureAlgorithm};
//! use legalis_net::kms::entra::EntraClientCredentials;
//! use legalis_net::test_util::kms::MockKeyVault;
//!
//! let mock = MockKeyVault::start("tenant-1", "app-1", "app-secret")?;
//! let tokens = EntraClientCredentials::builder("tenant-1", "app-1", "app-secret")
//!     .authority_host(mock.authority_host())
//!     .http_client(mock.http_client()?)
//!     .build()?;
//! let client = KeyVaultClient::builder(mock.vault_url())
//!     .token_source(Arc::new(tokens))
//!     .http_client(mock.http_client()?)
//!     .build()?;
//! let key = client.create_key("signer", &KeyVaultCreateKey::ec(KeyVaultCurve::P256)).await?;
//! let digest = [0x42_u8; 32];
//! // Verified locally against the key's public half before it is returned.
//! let signature = client
//!     .sign("signer", Some(key.version()), KeyVaultSignatureAlgorithm::Es256, &digest)
//!     .await?;
//! assert_eq!(signature.as_bytes().len(), 64);
//! # Ok(())
//! # }
//! ```
//!
//! # Not provided
//!
//! Key Vault has no post-quantum algorithm, so post-quantum keys are not
//! available here (AWS KMS offers ML-DSA). Signatures on P-521 and
//! secp256k1 (`ES512`, `ES256K`), `RSA-OAEP` with SHA-1 and `RSA1_5`,
//! symmetric (`oct`) keys of Managed HSM, key import, backup and restore,
//! key release, rotation policies, and recovery or purge of deleted keys
//! are not implemented.

mod client;
mod store;
mod types;

pub use client::{
    DEFAULT_API_VERSION, KeyVaultClient, KeyVaultClientBuilder, KeyVaultKeyUpdate, MAX_LISTED,
    MAX_RESPONSE_BYTES, MAX_WRAP_INPUT_BYTES,
};
pub use store::KeyVaultKeyStore;
pub use types::{
    KeyVaultCreateKey, KeyVaultCurve, KeyVaultEncryptionAlgorithm, KeyVaultKey, KeyVaultKeyItem,
    KeyVaultKeyOperation, KeyVaultKeyType, KeyVaultSignature, KeyVaultSignatureAlgorithm,
};
