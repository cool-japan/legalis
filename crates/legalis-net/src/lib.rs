//! Legalis-Net: outbound network clients for Legalis-RS integrations, and
//! the mock servers their tests run against.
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
//! On top of that it provides:
//!
//! - [`http::HttpClient`]: retries with exponential backoff and full
//!   jitter, `Retry-After`, idempotency rules, per-attempt and total
//!   timeouts, a response-size limit, typed status errors, JSON helpers and
//!   credential redaction ([`redact`]);
//! - [`webhook`]: HMAC-SHA256 signed outbound webhooks with delivery
//!   reports, and receiver-side verification with a replay window;
//! - [`sigv4`]: AWS Signature Version 4 (headers and presigned URLs);
//! - [`jsonrpc`]: a JSON-RPC 2.0 client (calls, notifications, batches);
//! - [`smtp`]: SMTP submission with required STARTTLS or implicit TLS,
//!   AUTH PLAIN / LOGIN, per-recipient results, and an RFC 5322 / MIME
//!   message builder that makes header injection impossible;
//! - [`syslog`]: RFC 5424 messages over UDP, TCP (octet counting) and TLS,
//!   with reconnects;
//! - [`memcached`]: a memcached text-protocol client with key validation,
//!   value caps, ASCII authentication and TLS;
//! - [`ldap`]: an LDAPv3 client (STARTTLS / LDAPS, simple bind that
//!   refuses empty passwords and clear-text binds, searches with RFC 4515
//!   filters, typed result codes, referrals reported) and a service-account
//!   authentication flow;
//! - [`tsa`]: an RFC 3161 time-stamp client and verifier (CMS signature,
//!   signed attributes, signer certificate purpose and chain at `genTime`),
//!   with re-verification of stored tokens;
//! - [`oidc`]: an OpenID Connect relying party (discovery with exact issuer
//!   match, authorization code with PKCE, three client authentication
//!   methods, ID-token verification with JWKS caching and rotation,
//!   UserInfo, refresh, RP-initiated logout);
//! - [`neo4j`]: Neo4j over the Query API v2 and the legacy transactional
//!   HTTP API, with parameterised statements, typed rows and transactions;
//! - [`k8s`]: a minimal Kubernetes client (in-cluster or explicit
//!   configuration, rotating tokens, scale subresource, pod metrics);
//! - [`blob`]: one object-storage facade over S3, Azure Blob Storage and
//!   Google Cloud Storage (features `blob-s3`, `blob-azure`, `blob-gcs`);
//! - [`ethereum`]: typed Ethereum JSON-RPC calls, RLP, EIP-1559 transaction
//!   signing and a data-anchoring helper;
//! - `test_util` (feature `test-util`): in-process HTTP(S), line-protocol
//!   and UDP mock servers, stateful SMTP, syslog, memcached, RESP2 (Redis),
//!   LDAP, OpenID Connect, Neo4j, Kubernetes, S3 and Ethereum mocks, a mock
//!   time-stamp authority, a run-time test PKI, a manual clock.
//!
//! Every operation does the real thing or returns a typed [`NetError`]; an
//! integration that is not configured reports [`NetError::NotConfigured`].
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
//! - `test-util`: the `test_util` module (mock servers, test PKI, manual
//!   clock). Enable it for dev-dependencies only.
//! - `blob-s3`, `blob-azure`, `blob-gcs`: the object-storage backends of
//!   [`blob::BlobClient`]. Off by default.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod asn1;
mod civil_time;
mod digest;
mod error;
pub mod http;
mod provider;
pub mod redact;
mod stream;
pub mod tls;

pub mod jsonrpc;
pub mod sigv4;
pub mod webhook;

pub mod blob;
pub mod ethereum;
pub mod k8s;
pub mod ldap;
pub mod memcached;
pub mod neo4j;
pub mod oidc;
pub mod smtp;
pub mod syslog;
pub mod tsa;

#[cfg(feature = "test-util")]
pub mod test_util;

pub use error::{BoxError, NetError, TimeoutScope, TransportKind};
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
