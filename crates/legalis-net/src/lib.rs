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
//! - [`x509`]: X.509 certificates, RFC 5280 certification path validation
//!   for caller-chosen purposes and validation times, CRLs and revocation
//!   policies, detached signatures and CMS `SignedData` verification and
//!   creation (RSA, ECDSA, Ed25519 and ML-DSA);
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
//! - `llm` (feature `llm`): chat requests to language-model services (OpenAI
//!   and compatible, Anthropic, Cohere) and their answers;
//! - `redis` (feature `redis`): a Redis client (RESP2 / RESP3, AUTH,
//!   SELECT, TLS, pipelining, typed commands, pub/sub, reconnection that
//!   never re-sends a non-idempotent command);
//! - `nats` (feature `nats`): a NATS client (TLS, token / password / NKey /
//!   JWT authentication, subscriptions, queue groups, request / reply,
//!   resubscription on reconnect) with JetStream publish and pull
//!   consumers;
//! - `mqtt` (feature `mqtt`): an MQTT 3.1.1 / 5.0 client (QoS 0 / 1 / 2,
//!   retained messages, wills, TLS, session resumption with DUP re-sends);
//! - `kafka` (feature `kafka`): an Apache Kafka client implemented in this
//!   crate (record batches with CRC-32C and gzip / Snappy / LZ4 / Zstandard
//!   compression, idempotent `acks=all` producer, fetch, consumer groups,
//!   committed offsets, SASL PLAIN / SCRAM over TLS);
//! - `kinesis` (feature `kinesis`): an Amazon Kinesis Data Streams producer
//!   (`PutRecord` / `PutRecords` signed with SigV4, per-record failures
//!   retried and reported);
//! - `kms` (features `kms-aws`, `kms-azure`): legalis-crypto key stores
//!   whose keys stay in AWS KMS (SigV4; ML-DSA, ECDSA, RSA, envelope
//!   encryption with `GenerateDataKey`) or Azure Key Vault (Entra ID
//!   client-credentials tokens; ECDSA, RSA, RSA-OAEP key wrapping), every
//!   returned signature verified locally;
//! - `consul` (feature `consul`): Consul discovery (health-filtered
//!   instances, blocking queries and watches, catalog, agent registration
//!   with checks, KV with check-and-set, ACL tokens, mutual TLS);
//! - `saml` (feature `saml`): a SAML 2.0 Web Browser SSO service provider
//!   (strict XML parser, exclusive canonicalization, XML Signature
//!   verification with keys from identity-provider metadata only,
//!   HTTP-Redirect / HTTP-POST requests, response checks, replay store,
//!   RSA-OAEP / AES-GCM encrypted assertions);
//! - `opentimestamps` (feature `opentimestamps`): the OpenTimestamps proof
//!   format, calendar submission and upgrade, and verification against
//!   Bitcoin block headers from Esplora and / or Bitcoin Core with
//!   proof-of-work checks;
//! - `ipfs` (feature `ipfs`): Kubo RPC and trustless-gateway clients that
//!   verify every byte against its CID (dag-pb / UnixFS walking, CAR,
//!   a Kubo-compatible importer);
//! - `test_util` (feature `test-util`): in-process HTTP(S), line-protocol
//!   and UDP mock servers, stateful SMTP, syslog, memcached, RESP2 / RESP3
//!   (Redis), NATS (with JetStream), MQTT, LDAP, OpenID Connect, SAML, Neo4j, Kubernetes, S3 and Ethereum mocks, a mock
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
//! - `llm`: the `llm` module (no extra dependency). Off by default.
//! - `redis`, `nats`, `mqtt`: the messaging clients of the same names,
//!   implemented in this crate without extra dependencies. Off by default.
//! - `kafka`: the `kafka` module (adds the Pure Rust oxiarc-deflate /
//!   -snappy / -lz4 / -zstd codecs; SCRAM's PBKDF2 and HMAC come from
//!   legalis-crypto). Off by default.
//! - `kinesis`: the `kinesis` module (no extra dependency). Off by default.
//! - `kms-aws`: the `kms::aws` module (no extra dependency; ML-DSA
//!   signatures over an externally computed μ are verified with
//!   legalis-crypto). Off by default.
//! - `kms-azure`: the `kms::azure` and `kms::entra` modules (no extra
//!   dependency). Off by default.
//! - `consul`: the `consul` module (no extra dependency). Off by default.
//! - `saml`: the `saml` module (adds the oxixml-xml parser and
//!   oxiarc-deflate; AES-GCM comes from legalis-crypto). Off by default.
//! - `opentimestamps`: the `opentimestamps` module (no extra dependency).
//!   Off by default.
//! - `tls-server`: `tls::TlsServerOptions` and `tls::TlsListener`, the server
//!   side of TLS.
//! - `ipfs`: the `ipfs` module (adds `tokio-stream` for streamed uploads).
//!   Off by default.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod asn1;
mod civil_time;
mod digest;
mod error;
#[cfg(test)]
mod fuzz_support;
#[cfg(test)]
mod fuzz_text;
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
#[cfg(feature = "llm")]
pub mod llm;
pub mod memcached;
pub mod neo4j;
pub mod oidc;
pub mod smtp;
pub mod syslog;
pub mod tsa;
pub mod x509;

#[cfg(feature = "consul")]
pub mod consul;
#[cfg(feature = "ipfs")]
pub mod ipfs;
#[cfg(feature = "kafka")]
pub mod kafka;
#[cfg(feature = "kinesis")]
pub mod kinesis;
#[cfg(any(feature = "kms-aws", feature = "kms-azure"))]
pub mod kms;
#[cfg(feature = "mqtt")]
pub mod mqtt;
#[cfg(feature = "nats")]
pub mod nats;
#[cfg(feature = "opentimestamps")]
pub mod opentimestamps;
#[cfg(feature = "redis")]
pub mod redis;
#[cfg(feature = "saml")]
pub mod saml;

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
