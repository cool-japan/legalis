//! A different crypto provider is installed process-wide before legalis-net
//! is used. Its own test binary so the global state is isolated.

use std::sync::Arc;

use rustls::crypto::CryptoProvider;

#[test]
fn foreign_provider_is_kept_and_clients_still_build() {
    let mut foreign = oxitls_rustcrypto_provider::provider();
    foreign.cipher_suites.truncate(1);
    assert!(foreign.install_default().is_ok());
    let before = CryptoProvider::get_default().map(|p| p.cipher_suites.len());
    assert_eq!(before, Some(1));

    let first = legalis_net::install_default_crypto_provider()
        .expect("must report Ok when a provider is already installed");
    assert_eq!(first, legalis_net::ProviderInstall::AlreadyPresent);
    let second = legalis_net::install_default_crypto_provider().expect("idempotent");
    assert_eq!(second, first);

    let after = CryptoProvider::get_default().map(|p| p.cipher_suites.len());
    assert_eq!(after, Some(1), "the foreign provider must not be replaced");

    let client = legalis_net::client();
    assert!(client.is_ok(), "{client:?}");
    let current: Option<&Arc<CryptoProvider>> = CryptoProvider::get_default();
    assert!(current.is_some());
}
