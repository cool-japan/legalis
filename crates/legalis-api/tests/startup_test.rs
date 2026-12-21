//! Process start-up: `legalis_api::init_process` installs the Pure Rust
//! rustls crypto provider process-wide, so that third-party libraries that
//! build their own rustls/reqwest clients do not panic.
//!
//! nextest runs every test in its own process, so each test starts with no
//! process-wide provider installed.

use legalis_net::rustls::crypto::CryptoProvider;

#[test]
fn init_process_installs_the_crypto_provider() {
    assert!(
        CryptoProvider::get_default().is_none(),
        "precondition: a fresh test process has no default provider"
    );
    let outcome = legalis_api::init_process();
    assert!(outcome.is_ok(), "init_process failed: {outcome:?}");
    assert!(CryptoProvider::get_default().is_some());

    // A library-built reqwest 0.13 client (as opentelemetry-http builds
    // them) now works instead of panicking.
    let client = legalis_net::reqwest::Client::builder().build();
    assert!(client.is_ok(), "{client:?}");

    // Idempotent: later calls report the first outcome.
    let again = legalis_api::init_process();
    assert_eq!(again.ok(), outcome.ok());
}

#[cfg(feature = "otel-tracing")]
#[tokio::test]
async fn init_telemetry_installs_the_crypto_provider_first() {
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
