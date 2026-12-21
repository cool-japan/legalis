//! Process start-up: `legalis_api::init_process` installs the Pure Rust
//! rustls crypto provider process-wide, so that third-party libraries that
//! build their own rustls/reqwest clients do not panic.
//!
//! The precondition below needs a process in which nothing has installed a
//! provider yet, so this binary holds exactly one test: nextest and plain
//! `cargo test` alike run it alone in its process. The `init_telemetry` test
//! lives in its own binary (`startup_otel_test.rs`) for the same reason.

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
