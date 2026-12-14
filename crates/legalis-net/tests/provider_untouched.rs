//! Building clients must not depend on, nor modify, the process-wide rustls
//! crypto provider. This file is its own test binary so the global state is
//! not shared with other scenarios.

use rustls::crypto::CryptoProvider;

#[test]
fn building_clients_leaves_process_default_alone() {
    assert!(CryptoProvider::get_default().is_none());
    let _builder = legalis_net::client_builder().expect("builder must build");
    let _client = legalis_net::client().expect("client must build");
    let _config = legalis_net::http::rustls_client_config().expect("config must build");
    let _neutral = legalis_net::TlsOptions::new()
        .client_config(&[])
        .expect("config must build");
    assert!(
        CryptoProvider::get_default().is_none(),
        "building a client must not install a process-wide provider"
    );
}

#[test]
fn plain_reqwest_without_provider_is_the_bug_this_crate_avoids() {
    // Documented failure mode of reqwest's `rustls-no-provider` feature:
    // `reqwest::Client::builder().build()` with no provider installed
    // panics. legalis-net clients must build in exactly that situation.
    assert!(CryptoProvider::get_default().is_none());
    let plain = std::panic::catch_unwind(|| reqwest::Client::builder().build());
    assert!(
        plain.is_err(),
        "plain reqwest unexpectedly built without a provider; the workspace reqwest features changed"
    );
    assert!(CryptoProvider::get_default().is_none());
    let built = legalis_net::client();
    assert!(built.is_ok(), "{built:?}");
}
