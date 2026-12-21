//! `init_telemetry` installs the Pure Rust rustls crypto provider before it
//! builds any exporter.
//!
//! A test binary of its own (required feature `otel-tracing`): it installs
//! the process-wide provider and the global tracing subscriber, which must
//! not race with `startup_test.rs`, whose precondition is a process with no
//! provider installed.

use legalis_net::rustls::crypto::CryptoProvider;

#[tokio::test]
async fn init_telemetry_installs_the_crypto_provider_first() {
    assert!(
        CryptoProvider::get_default().is_none(),
        "precondition: this binary's only test starts with no default provider"
    );
    let config = legalis_api::telemetry::OtelConfig {
        otlp_endpoint: Some("http://127.0.0.1:4317".to_string()),
        ..legalis_api::telemetry::OtelConfig::default()
    };
    // The global subscriber may only be set once per process; this test
    // process sets it here for the first time.
    let result = legalis_api::telemetry::init_telemetry(config);
    assert!(result.is_ok(), "{result:?}");
    assert!(CryptoProvider::get_default().is_some());
}
