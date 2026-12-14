//! The Pure Rust rustls crypto provider and its optional process-wide
//! installation.

use std::sync::{Arc, OnceLock};

use rustls::crypto::CryptoProvider;

use crate::error::NetError;

/// The rustls [`CryptoProvider`] used by every client this crate builds:
/// `oxitls-rustcrypto-provider`, which is implemented in Pure Rust (no C,
/// no assembly, no system library).
///
/// The provider is constructed once and shared.
pub fn crypto_provider() -> Arc<CryptoProvider> {
    static PROVIDER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| Arc::new(oxitls_rustcrypto_provider::provider())))
}

/// Outcome of [`install_default_crypto_provider`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ProviderInstall {
    /// This crate installed its Pure Rust provider as the process default.
    Installed,
    /// Another provider was already the process default; it was left in
    /// place.
    AlreadyPresent,
}

/// Install the Pure Rust crypto provider (see [`crypto_provider`]) as the
/// process-wide rustls default.
///
/// Clients built by this crate never need this: they carry their own
/// provider. Call it once at start-up when other code builds rustls or
/// reqwest clients on its own (for example an OpenTelemetry OTLP exporter);
/// with reqwest's `rustls-no-provider` feature such clients otherwise panic
/// with "No rustls crypto provider is configured".
///
/// The function is idempotent and thread-safe. The first call decides the
/// outcome and every later call returns the same value. A provider that is
/// already installed (by anyone) is kept, and the call returns
/// `Ok(ProviderInstall::AlreadyPresent)`.
///
/// # Errors
///
/// Currently never fails; the `Result` leaves room for providers whose
/// installation can fail.
pub fn install_default_crypto_provider() -> Result<ProviderInstall, NetError> {
    static OUTCOME: OnceLock<ProviderInstall> = OnceLock::new();
    let outcome = *OUTCOME.get_or_init(|| {
        match CryptoProvider::install_default(oxitls_rustcrypto_provider::provider()) {
            Ok(()) => {
                tracing::debug!("installed the Pure Rust rustls crypto provider process-wide");
                ProviderInstall::Installed
            }
            Err(_already) => {
                tracing::debug!("a rustls crypto provider was already installed; kept it");
                ProviderInstall::AlreadyPresent
            }
        }
    });
    Ok(outcome)
}
