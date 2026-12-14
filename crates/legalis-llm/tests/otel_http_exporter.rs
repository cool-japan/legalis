//! Regression test: an OTLP/HTTP exporter builds its own (blocking) reqwest
//! client inside opentelemetry-otlp. With reqwest's `rustls-no-provider`
//! feature that client panicked unless a rustls crypto provider had been
//! installed process-wide. This lives in its own test binary because it
//! sets the global tracer provider.

use legalis_llm::otel::{OtelConfig, TracerProvider};

#[test]
fn tracer_provider_with_http_endpoint_does_not_panic() {
    let listener = match std::net::TcpListener::bind("127.0.0.1:0") {
        Ok(listener) => listener,
        Err(err) => panic!("cannot bind an ephemeral loopback port: {err}"),
    };
    let port = match listener.local_addr() {
        Ok(addr) => addr.port(),
        Err(err) => panic!("cannot read the bound address: {err}"),
    };
    drop(listener);

    let config = OtelConfig::new("legalis-llm-test")
        .with_otlp_endpoint(format!("http://127.0.0.1:{port}/v1/traces"));
    let provider = match TracerProvider::init(config) {
        Ok(provider) => provider,
        Err(err) => panic!("building the OTLP/HTTP exporter failed: {err:#}"),
    };
    // No spans were recorded, so shutting down has nothing to export.
    if let Err(err) = provider.shutdown() {
        panic!("shutdown failed: {err:#}");
    }
}
