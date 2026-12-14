//! Installing the provider into a clean process. Its own test binary so the
//! global state is isolated.

use rustls::crypto::CryptoProvider;

#[test]
fn install_on_clean_process_installs_full_provider() {
    assert!(CryptoProvider::get_default().is_none());
    let outcome = legalis_net::install_default_crypto_provider().expect("install must succeed");
    assert_eq!(outcome, legalis_net::ProviderInstall::Installed);
    let installed = CryptoProvider::get_default().map(|p| p.cipher_suites.len());
    assert_eq!(
        installed,
        Some(oxitls_rustcrypto_provider::provider().cipher_suites.len())
    );
    // Idempotent: the outcome of the first call is reported again.
    let again = legalis_net::install_default_crypto_provider().expect("idempotent");
    assert_eq!(again, legalis_net::ProviderInstall::Installed);
    // Plain reqwest clients now find the process-wide provider.
    assert!(reqwest::Client::builder().build().is_ok());
}
