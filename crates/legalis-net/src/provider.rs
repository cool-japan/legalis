//! The Pure Rust rustls crypto provider and its optional process-wide
//! installation.

use std::sync::{Arc, OnceLock};

use rustls::NamedGroup;
use rustls::crypto::{CryptoProvider, SupportedKxGroup};

use crate::error::NetError;
use crate::tls::{KeyExchangePolicy, X25519, X25519MLKEM768};

/// The classical NIST groups of `oxitls-rustcrypto-provider`, in its order.
fn nist_groups() -> impl Iterator<Item = &'static dyn SupportedKxGroup> {
    oxitls_rustcrypto_provider::provider()
        .kx_groups
        .into_iter()
        .filter(|group| matches!(group.name(), NamedGroup::secp256r1 | NamedGroup::secp384r1))
}

/// The key-exchange groups of `policy`, in order of preference. X25519 is
/// this crate's implementation (with the all-zero check); it is the first
/// classical group, so rustls takes its key share from the hybrid one.
pub(crate) fn kx_groups_for(policy: KeyExchangePolicy) -> Vec<&'static dyn SupportedKxGroup> {
    match policy {
        KeyExchangePolicy::PreferPostQuantum => [X25519MLKEM768, X25519]
            .into_iter()
            .chain(nist_groups())
            .collect(),
        KeyExchangePolicy::RequirePostQuantum => vec![X25519MLKEM768],
        KeyExchangePolicy::ClassicalOnly => std::iter::once(X25519).chain(nist_groups()).collect(),
    }
}

fn build(policy: KeyExchangePolicy) -> CryptoProvider {
    CryptoProvider {
        kx_groups: kx_groups_for(policy),
        ..oxitls_rustcrypto_provider::provider()
    }
}

/// The provider for `policy`, constructed once per policy and shared.
pub(crate) fn crypto_provider_for(policy: KeyExchangePolicy) -> Arc<CryptoProvider> {
    static PREFER: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    static REQUIRE: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    static CLASSICAL: OnceLock<Arc<CryptoProvider>> = OnceLock::new();
    let cell = match policy {
        KeyExchangePolicy::PreferPostQuantum => &PREFER,
        KeyExchangePolicy::RequirePostQuantum => &REQUIRE,
        KeyExchangePolicy::ClassicalOnly => &CLASSICAL,
    };
    Arc::clone(cell.get_or_init(|| Arc::new(build(policy))))
}

/// The rustls [`CryptoProvider`] used by every client and test server this
/// crate builds: `oxitls-rustcrypto-provider`, which is implemented in Pure
/// Rust (no C, no assembly, no system library), with this crate's
/// post-quantum hybrid group [`X25519MLKEM768`] offered first and X25519,
/// P-256 and P-384 after it ([`KeyExchangePolicy::PreferPostQuantum`]).
///
/// The provider is constructed once and shared. Other policies:
/// [`KeyExchangePolicy::crypto_provider`].
pub fn crypto_provider() -> Arc<CryptoProvider> {
    crypto_provider_for(KeyExchangePolicy::PreferPostQuantum)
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

/// Install the Pure Rust crypto provider (see [`crypto_provider`], with
/// post-quantum key exchange preferred) as the process-wide rustls default.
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
        match CryptoProvider::install_default(build(KeyExchangePolicy::PreferPostQuantum)) {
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
