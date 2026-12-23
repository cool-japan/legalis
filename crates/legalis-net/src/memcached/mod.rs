//! Memcached text-protocol client.
//!
//! [`MemcachedClient`] speaks the ASCII protocol over TCP or TLS: `get` /
//! `gets` (single and multi-key), `set` / `add` / `replace` / `append` /
//! `prepend` / `cas`, `delete`, `incr` / `decr`, `touch`, `flush_all` and
//! `version`, plus memcached's ASCII authentication. Keys are checked
//! before anything is sent (1 to 250 bytes, no whitespace or control
//! characters, so no command injection), values are capped in both
//! directions, every operation has a deadline, and server errors are typed
//! ([`MemcachedError`]).
//!
//! The stateful mock server for tests is
//! `legalis_net::test_util::memcached::MockMemcachedServer` (feature
//! `test-util`).
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use std::time::Duration;
//! use legalis_net::NetError;
//! use legalis_net::memcached::{CasOutcome, Expiry, MemcachedClient, MemcachedError, StoreOptions};
//! use legalis_net::test_util::memcached::MockMemcachedServer;
//!
//! let server = MockMemcachedServer::start()?;
//! let cache = MemcachedClient::builder("127.0.0.1", server.port()).build()?;
//! let options = StoreOptions::new().expiry(Expiry::After(Duration::from_secs(60)));
//! cache.set("session:1", b"alice", options).await?;
//! let item = cache.gets("session:1").await?.ok_or("stored")?;
//! let token = item.cas().ok_or("gets returns a token")?;
//! assert_eq!(cache.cas("session:1", b"bob", token, options).await?, CasOutcome::Stored);
//!
//! // A key with a line break is refused before anything is sent.
//! let err = cache.get("x\r\nflush_all").await.err().ok_or("refused")?;
//! assert!(matches!(&err, NetError::Memcached(e) if matches!(**e, MemcachedError::InvalidKey { .. })));
//! # Ok(())
//! # }
//! ```

mod client;
mod error;
#[cfg(test)]
mod fuzz;
mod protocol;
mod types;

pub use client::{DEFAULT_MAX_VALUE_SIZE, DEFAULT_PORT, MemcachedClient, MemcachedClientBuilder};
pub use error::MemcachedError;
pub use protocol::MAX_KEY_LENGTH;
pub use types::{CasOutcome, Expiry, Item, MemcachedCredentials, MemcachedTimeouts, StoreOptions};
