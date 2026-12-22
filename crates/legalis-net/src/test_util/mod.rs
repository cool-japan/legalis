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
//! - [`resp::MockRedisServer`]: a RESP2 server with real state (strings,
//!   hashes, counters, expiry, databases, `AUTH`, `PUBLISH` counting,
//!   pipelining) for code that uses a Redis client.
//! - [`ldap::MockLdapServer`]: an LDAPv3 directory with password checks,
//!   STARTTLS / LDAPS and scripted failures (result codes, referrals,
//!   protocol errors, disconnects, stalls, STARTTLS injection).
//! - [`tsa::MockTsa`]: an RFC 3161 time-stamp authority that issues real
//!   signed tokens from a run-time CA and misbehaves on request.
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

pub mod ldap;
pub mod memcached;
pub mod resp;
pub mod tsa;

pub mod oidc;

pub mod neo4j;

pub mod k8s;

pub mod blob;

pub mod ethereum;
