//! Key-management service mocks (feature `test-util` with `kms-aws` or
//! `kms-azure`): services that implement the same operations as the real
//! ones with real keys, so tests exercise real signatures and real
//! encryption.
//!
//! - `MockAwsKms` (with `kms-aws`): the AWS KMS JSON protocol with SigV4
//!   verification.
//! - `MockKeyVault` (with `kms-azure`): the Azure Key Vault keys API with an
//!   Entra ID client-credentials token endpoint, over TLS.

#[cfg(feature = "kms-aws")]
mod aws;
#[cfg(feature = "kms-azure")]
mod azure;
#[cfg(feature = "kms-aws")]
mod der;
#[cfg(feature = "kms-aws")]
mod sigv4_check;

#[cfg(feature = "kms-aws")]
pub use aws::MockAwsKms;
#[cfg(feature = "kms-azure")]
pub use azure::MockKeyVault;
