//! Process-wide initialisation for programs that serve the Legalis API.
//!
//! The workspace builds reqwest 0.13 with `rustls-no-provider`, so no C
//! crypto library is linked. Clients built by [`legalis_net`] carry their
//! own Pure Rust provider, but third-party libraries that build rustls or
//! reqwest clients themselves rely on the process-wide default provider and
//! panic ("No rustls crypto provider is configured") without one.
//!
//! In this crate that concerns the `otel-tracing` feature:
//! `opentelemetry-otlp` is built with its default `http-proto` and
//! `reqwest-blocking-client` features, so `opentelemetry-http` compiles in a
//! reqwest 0.13 client that it builds on its own. (The exporter configured by
//! [`crate::telemetry::init_telemetry`] uses tonic, whose TLS features are
//! not enabled, so it does not build a rustls client today; the provider is
//! installed regardless so that switching exporters cannot introduce a
//! panic.) [`crate::telemetry::init_telemetry`] calls [`init_process`]
//! itself.
//!
//! Server binaries (the bundled `legalis-api-server`, the `legalis serve`
//! command) call [`init_process`] once, first thing in `main`.

/// Initialise process-wide state needed before serving the API: installs
/// the Pure Rust rustls crypto provider of [`legalis_net`] as the process
/// default, unless another provider is already installed (which is kept).
///
/// Idempotent and thread-safe; later calls return the first outcome.
///
/// # Errors
///
/// Whatever [`legalis_net::install_default_crypto_provider`] reports
/// (currently it never fails).
///
/// # Example
///
/// ```
/// let outcome = legalis_api::init_process()?;
/// # let _ = outcome;
/// # Ok::<(), legalis_net::NetError>(())
/// ```
pub fn init_process() -> Result<legalis_net::ProviderInstall, legalis_net::NetError> {
    legalis_net::install_default_crypto_provider()
}
