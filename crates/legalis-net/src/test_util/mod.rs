//! In-process mock servers and test doubles (feature `test-util`).
//!
//! Enable the feature in the `[dev-dependencies]` of a crate that talks to
//! the network:
//!
//! ```toml
//! [dev-dependencies]
//! legalis-net = { workspace = true, features = ["test-util"] }
//! ```
//!
//! Every server binds `127.0.0.1:0`, runs on its own background thread
//! (so it works from `#[test]` and `#[tokio::test]` alike), records what it
//! receives behind a mutex, stops when dropped, and never blocks a test
//! without a deadline: idle connections are dropped after 10 s and every
//! `wait_for_*` method takes a timeout.
//!
//! - [`MockHttpServer`]: scripted HTTP/1.1 routes over plain TCP or TLS,
//!   response queues, delays, connection resets, request recording.
//! - [`MockLineServer`]: scripted line protocols with implicit TLS or
//!   STARTTLS upgrade (NATS and other line-per-step protocols).
//! - [`MockUdpSink`]: collects datagrams.
//! - [`TestPki`]: a CA and server certificate generated at run time, and
//!   the matching client trust settings.
//! - [`ManualClock`] and [`ScriptedRandom`]: deterministic time and jitter
//!   for [`crate::http::HttpClient`].
//! - [`smtp::MockSmtpServer`]: a stateful SMTP server (STARTTLS, implicit
//!   TLS, AUTH PLAIN / LOGIN) with injectable failures: greylisting,
//!   rejected recipients, a dropped connection during `DATA`, a stalled or
//!   malformed greeting, STARTTLS injection.
//! - [`syslog::MockSyslogCollector`]: UDP, TCP and TLS collectors with
//!   octet-counting framing, optional connection closing and stalling.
//! - [`memcached::MockMemcachedServer`]: a memcached text-protocol server
//!   with real state, expiry on a movable clock, ASCII authentication, TLS
//!   and injectable stalls and replies.
//! - [`resp::MockRedisServer`]: a RESP2 / RESP3 server with real state
//!   (strings, hashes, counters, expiry, databases, `SCAN`), `AUTH` with a
//!   password or ACL users, `HELLO`, pub/sub with patterns, pipelining,
//!   and injectable lost or slow replies and resets.
//! - `nats::MockNatsServer` (with the `nats` feature): a NATS server with
//!   real routing, queue groups, token / password / NKey / JWT
//!   authentication, TLS, and a JetStream emulation (streams, pull
//!   consumers, acknowledgements, redelivery).
//! - `mqtt::MockMqttBroker` (with the `mqtt` feature): an MQTT 3.1.1 /
//!   5.0 broker with persistent sessions, QoS 0 / 1 / 2 in both
//!   directions, retained messages, wills, shared subscriptions, limits,
//!   TLS and injectable lost acknowledgements, forgotten sessions and
//!   resets.
//! - `kafka::MockKafkaBroker` (with the `kafka` feature): a single-node
//!   Kafka broker (metadata, produce with CRC and idempotence checks,
//!   fetch, list offsets, the classic consumer-group protocol, committed
//!   offsets, SASL PLAIN / SCRAM, TLS) with injectable error codes, lost
//!   produce answers and dropped connections.
//! - `kinesis::MockKinesis` (with the `kinesis` feature): Kinesis
//!   `PutRecord` / `PutRecords` with SigV4 verification and injectable
//!   per-record and whole-request failures.
//! - `kms::MockAwsKms` (with the `kms-aws` feature): AWS KMS with SigV4
//!   verification and real keys (ECDSA, RSA, ML-DSA with `RAW` and
//!   `EXTERNAL_MU`, AES data keys), injectable failures and tampered
//!   signatures.
//! - `kms::MockKeyVault` (with the `kms-azure` feature): an Azure Key Vault
//!   keys API and Entra ID token endpoint over TLS with real keys, enforced
//!   key operations, token expiry and revocation, paging and injectable
//!   failures.
//! - `consul::MockConsul` (with the `consul` feature): a Consul agent
//!   (health, catalog, agent registration with TTL checks, KV with
//!   check-and-set, blocking queries, ACL tokens, optional mutual TLS).
//! - `saml::MockIdentityProvider` (with the `saml` feature): a SAML 2.0
//!   identity provider issuing RSA / ECDSA signed (and optionally
//!   encrypted) responses, and each XML Signature wrapping and parser
//!   attack on request.
//! - `opentimestamps::{MockCalendar, MockEsplora, MockBitcoind}` (with the
//!   `opentimestamps` feature): a calendar server that commits submissions
//!   into regtest blocks with real proof of work, an Esplora API and a
//!   Bitcoin Core JSON-RPC node serving given (or lying) headers, and the
//!   OpenTimestamps project's example proofs.
//! - `ipfs::MockIpfsNode` (with the `ipfs` feature): a Kubo RPC API and
//!   trustless gateway over an in-memory block store, with faults (corrupt
//!   blocks, wrong CIDs, error replies, malformed CARs).
//! - [`ldap::MockLdapServer`]: an LDAPv3 directory with password checks,
//!   STARTTLS / LDAPS and scripted failures (result codes, referrals,
//!   protocol errors, disconnects, stalls, STARTTLS injection).
//! - [`tsa::MockTsa`]: an RFC 3161 time-stamp authority that issues real
//!   signed tokens from a run-time CA and misbehaves on request.
//! - [`x509::TestCa`]: a run-time X.509 PKI (roots, intermediates, end
//!   entities with chosen key types including ML-DSA, purposes, validity
//!   periods, name constraints, policies) with CRLs and a CRL server.
//!
//! - [`oidc::MockIdentityProvider`]: an OpenID Connect provider over TLS
//!   that issues real EdDSA or ES256 ID tokens, rotates keys and misbehaves
//!   on request.
//! - [`neo4j::MockNeo4j`]: both Neo4j HTTP APIs with authentication and
//!   transactions.
//! - [`k8s::MockKubeApi`]: a Kubernetes API server over TLS (scale
//!   subresource, pod metrics, `Status` errors).
//! - [`blob::MockS3`]: a path-style S3 endpoint that verifies every SigV4
//!   signature; [`blob::MockAzureBlob`]: an Azure Blob Storage endpoint
//!   that recomputes every Shared Key signature; [`blob::MockGcs`]: a GCS
//!   JSON API endpoint with a token endpoint that verifies the RS256
//!   service-account assertion.
//! - [`ethereum::MockEthereumNode`]: a JSON-RPC node that validates raw
//!   EIP-1559 transactions and mines blocks on request.
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::test_util::{MockHttpServer, MockResponse};
//!
//! let server = MockHttpServer::start_tls()?;
//! server.on("POST", "/hook").respond(MockResponse::new(204));
//! let client = server.client_options().build()?;
//! let status = client.post(server.url("/hook")).body("{}").send().await?.status();
//! assert_eq!(status.as_u16(), 204);
//! assert!(server.requests()[0].is_tls());
//! # Ok(())
//! # }
//! ```

mod clock;
mod duplex;
mod http_server;
mod io;
mod line_server;
mod pki;
mod udp;

pub use clock::{ManualClock, ScriptedRandom};
pub use http_server::{MockHttpServer, MockResponse, RecordedRequest, RouteBuilder};
pub use line_server::{LineMatch, MockLineServer, MockLineServerBuilder, Transcript};
pub use pki::{DEFAULT_SERVER_NAMES, TestClientCertificate, TestPki};
pub use udp::{Datagram, MockUdpSink};

pub mod smtp;

pub mod syslog;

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
pub mod ldap;
pub mod memcached;
#[cfg(feature = "mqtt")]
pub mod mqtt;
#[cfg(feature = "nats")]
pub mod nats;
#[cfg(feature = "opentimestamps")]
pub mod opentimestamps;
pub mod resp;
#[cfg(feature = "saml")]
pub mod saml;
pub mod tsa;
pub mod x509;

pub mod oidc;

pub mod neo4j;

pub mod k8s;

pub mod blob;

pub mod ethereum;
