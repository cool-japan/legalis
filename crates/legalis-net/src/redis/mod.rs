//! Redis client (feature `redis`): RESP2 and RESP3, TLS, ACL
//! authentication, pipelining, per-command deadlines, safe reconnection,
//! typed helpers and pub/sub.
//!
//! [`RedisClient`] speaks RESP2 by default and RESP3 through `HELLO 3`
//! ([`Protocol`]), over TCP or TLS ([`crate::TlsOptions`], so the Pure Rust
//! provider and the hybrid post-quantum key exchange apply). It
//! authenticates with a password or an ACL user ([`RedisCredentials`]),
//! selects a database, and runs any command through
//! [`RedisClient::call`] or several in one round trip through
//! [`RedisClient::pipeline`]. Typed helpers cover strings (`GET`, `SET`
//! with `EX` / `PX` / `KEEPTTL` / `NX` / `XX`, `MGET`, `MSET`, `INCR`),
//! keys (`DEL`, `EXISTS`, `PEXPIRE`, `PTTL`, `SCAN`), hashes and
//! `PUBLISH`; [`Subscriber`] receives `SUBSCRIBE` / `PSUBSCRIBE` messages.
//!
//! The in-process server for tests is
//! `legalis_net::test_util::resp::MockRedisServer` (feature `test-util`).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::redis::{RedisClient, RedisCredentials, ScanOptions, SetOptions, Ttl, glob_escape};
//! use legalis_net::test_util::resp::MockRedisServer;
//!
//! let server = MockRedisServer::builder().user("cache", "s3cret").start()?;
//! let redis = RedisClient::builder("127.0.0.1", server.port())
//!     .credentials(RedisCredentials::user("cache", "s3cret")?)
//!     .allow_auth_without_tls(true) // loopback test server only
//!     .build()?;
//!
//! let stored = redis
//!     .set("api:statute:1", b"{}", SetOptions::new().ex(Duration::from_secs(60)).nx())
//!     .await?;
//! assert!(stored);
//! assert!(matches!(redis.ttl("api:statute:1").await?, Ttl::Remaining(_)));
//!
//! // Clear only this namespace, without the blocking KEYS command.
//! let pattern = format!("{}*", glob_escape("api:"));
//! let keys = redis.scan_all(&ScanOptions::new().pattern(pattern), 10_000).await?;
//! assert_eq!(redis.del(&keys).await?, 1);
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! - **Transport.** With [`RedisClientBuilder::tls`] the server certificate
//!   is verified against the configured roots and the name; key exchange
//!   follows the [`crate::TlsOptions`] policy (hybrid X25519MLKEM768
//!   preferred). Without TLS nothing is confidential or authenticated: use
//!   plain connections only on loopback or a protected network.
//! - **Credentials** are refused on a plain connection unless
//!   [`RedisClientBuilder::allow_auth_without_tls`] is set, are zeroised on
//!   drop together with the encoded `AUTH` / `HELLO` command, and never
//!   appear in `Debug`, errors or logs (URLs are redacted).
//! - **Injection.** Arguments travel as length-prefixed bulk strings, so no
//!   key or value can start a second command. [`glob_escape`] makes a
//!   literal prefix safe inside a `SCAN MATCH` pattern.
//! - **Hostile replies.** Every reply is bounded ([`ReplyLimits`]: string
//!   length, number of values, nesting depth, total bytes; declared counts
//!   are checked before anything is allocated) and parsed strictly; a
//!   malformed or oversized reply fails the command with
//!   [`crate::NetError::Protocol`] and closes the connection. Arbitrary
//!   bytes never panic the decoder (property-tested).
//! - **Exactly what was asked.** A command is sent again on a new
//!   connection only when nothing of it was written, when it is idempotent,
//!   or when the server refused it with a transient error. Otherwise a lost
//!   reply is [`RedisError::OutcomeUnknown`], never a guessed answer; a
//!   connection abandoned mid-command is never reused.
//! - **Deadlines.** A command's deadline covers the whole call: the wait
//!   for the shared connection, connecting, TLS, the handshake, every
//!   attempt and every pause between attempts. A slow or silent server
//!   costs the caller at most that deadline.
//!
//! **Not provided:** Redis Cluster redirections (`MOVED` / `ASK` are
//! returned as [`RedisError::Server`]), Sentinel discovery, client-side
//! caching (`CLIENT TRACKING`), blocking commands that hold the connection
//! longer than the per-command deadline, and RESP3 streamed strings (a
//! server never sends them to clients today; they are refused as a
//! protocol error). Pub/sub is at most once: messages published while a
//! [`Subscriber`] reconnects are lost, and the gap is reported as
//! [`PubSubEvent::Reconnected`].

mod client;
mod codec;
mod command;
mod commands;
mod config;
mod connection;
mod error;
mod pubsub;
mod value;

pub use client::{RedisClient, RedisClientBuilder};
pub use codec::ReplyLimits;
pub use command::{Command, Pipeline};
pub use commands::{ScanOptions, ScanPage, SetOptions, Ttl, glob_escape};
pub use config::{DEFAULT_PORT, NegotiatedProtocol, Protocol, RedisCredentials, RedisTimeouts};
pub use error::{RedisError, ServerError};
pub use pubsub::{
    DEFAULT_PING_INTERVAL, DEFAULT_QUEUE_LIMIT, PubSubEvent, PubSubMessage, Subscriber,
};
pub use value::Value;
