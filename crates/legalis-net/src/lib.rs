//! Legalis-Net: the TLS-correct HTTP client for Legalis-RS integrations.
//!
//! The workspace builds reqwest with its `rustls-no-provider` feature so that
//! no C crypto library (aws-lc, ring's assembly, OpenSSL) is linked. A plain
//! `reqwest::Client::new()` then panics with "No rustls crypto provider is
//! configured". This crate is the one place that builds HTTP clients
//! correctly: each client carries a preconfigured rustls configuration
//! backed by a Pure Rust crypto provider (`oxitls-rustcrypto-provider`) and
//! the Mozilla root certificates (`webpki-roots`), with full certificate
//! verification.
//!
//! # Example
//!
//! ```
//! use std::time::Duration;
//!
//! // Default client: Mozilla roots, user agent `legalis-net/<version>`,
//! // connect timeout 10 s, total timeout 120 s, at most 10 redirects.
//! let client = legalis_net::client()?;
//!
//! // Custom options, e.g. a stricter timeout.
//! let strict = legalis_net::HttpClientOptions::new()
//!     .timeout(Duration::from_secs(15))
//!     .build()?;
//! # drop((client, strict));
//! # Ok::<(), legalis_net::NetError>(())
//! ```
//!
//! Trusting a private CA in addition to the public roots:
//!
//! ```no_run
//! # async fn run() -> Result<(), Box<dyn std::error::Error>> {
//! let ca_pem = std::fs::read("internal-ca.pem")?;
//! let client = legalis_net::HttpClientOptions::new()
//!     .add_root_certificates_pem(&ca_pem)?
//!     .build()?;
//! let body = client.get("https://intranet.example/").send().await?.text().await?;
//! # drop(body);
//! # Ok(())
//! # }
//! ```
//!
//! Non-HTTP TLS clients (SMTP, LDAP, database drivers, ...) take their
//! [`rustls::ClientConfig`] from [`TlsOptions::client_config`], passing the
//! ALPN identifiers of their own protocol (or none); the HTTP-flavoured
//! configuration is [`http::rustls_client_config`].
//!
//! HTTP clients honour the proxy environment variables (`HTTP_PROXY`,
//! `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`) by default; use
//! [`HttpClientOptions::no_proxy`] to connect directly.
//!
//! Code that builds its own rustls or reqwest clients (for example an
//! OpenTelemetry OTLP exporter) should call
//! [`install_default_crypto_provider`] once at start-up.
//!
//! # Features
//!
//! - `http2`: enables reqwest's HTTP/2 support and offers `h2` via ALPN in
//!   addition to `http/1.1`.

#![forbid(unsafe_code)]

mod error;
pub mod http;
mod provider;
pub mod tls;

pub use error::NetError;
pub use http::{
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_MAX_REDIRECTS, DEFAULT_TIMEOUT, HttpClientOptions, USER_AGENT,
    client, client_builder, is_certificate_error, rustls_error_in_chain,
};
pub use provider::{ProviderInstall, crypto_provider, install_default_crypto_provider};
pub use tls::TlsOptions;

/// Re-export of the reqwest version the clients are built with.
pub use reqwest;
/// Re-export of the rustls version the TLS configuration is built with.
pub use rustls;
