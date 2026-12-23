//! A NATS client (feature `nats`): the core protocol over TCP or TLS,
//! with subscriptions, queue groups, request/reply, headers, automatic
//! reconnection with resubscription, and [`jetstream`] for persisted
//! streams with at-least-once pull consumers.
//!
//! The protocol is implemented in this crate (no third-party NATS crate),
//! on the crate's TLS configuration.
//!
//! * [`NatsClient`] — one connection owned by a background task; clones
//!   share it. Build it with [`NatsClient::builder`] or from a
//!   `nats://` / `tls://` URL.
//! * [`Subscription`] — messages in a bounded queue, read with
//!   [`Subscription::next`] or [`Subscription::next_event`] (which also
//!   reports dropped messages and reconnections).
//! * [`NkeySeed`] / [`NatsCredentials`] — NKey and JWT (decentralised)
//!   authentication with Ed25519 signatures over the server nonce.
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::nats::NatsClient;
//! use legalis_net::test_util::nats::MockNatsServer;
//!
//! let server = MockNatsServer::start()?;
//! let nats = NatsClient::connect_url(&server.url()).await?;
//!
//! // A responder in a queue group.
//! let mut service = nats.queue_subscribe("svc.echo", "echoers").await?;
//! let responder = nats.clone();
//! tokio::spawn(async move {
//!     while let Some(request) = service.next().await {
//!         if let Some(reply) = request.reply() {
//!             let _ = responder.publish(reply, request.payload()).await;
//!         }
//!     }
//! });
//!
//! let answer = nats.request("svc.echo", b"ping").await?;
//! assert_eq!(answer.payload(), b"ping");
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! * TLS uses [`crate::TlsOptions`] (rustls, hybrid post-quantum key
//!   exchange first). When TLS is configured the client refuses a server
//!   that does not offer it ([`NatsError::TlsUnavailable`]) and never falls
//!   back to plain text; when the server requires TLS and none is
//!   configured, it fails with [`NatsError::TlsRequired`]. Bytes received
//!   after `INFO` and before the TLS handshake are refused.
//! * A token or password is sent only over TLS unless
//!   [`NatsClientBuilder::allow_auth_without_tls`] allows otherwise. NKey
//!   and JWT authentication send the public key (or JWT) and an Ed25519
//!   signature of the server's nonce, never the seed. Ed25519 is a
//!   classical algorithm: the NATS protocol defines no post-quantum
//!   alternative. Seeds, tokens and passwords are zeroised on drop and
//!   never appear in `Debug` output or errors.
//! * Everything read from the server is bounded: control lines (64 KiB),
//!   messages (the smaller of the server's `max_payload` plus headers and
//!   [`NatsClientBuilder::max_inbound_message`]), headers (parsed
//!   strictly), and subscription queues
//!   ([`NatsClientBuilder::subscription_capacity`]; excess messages are
//!   dropped and counted).
//! * Subjects, queue groups and header fields are validated before
//!   sending, so a caller's value cannot inject protocol operations.
//! * Request tokens and generated message ids come from the injected
//!   [`crate::http::RandomSource`] (the OS CSPRNG by default), so reply
//!   subjects are not guessable by other clients of the account.
//!
//! # Delivery and reconnection
//!
//! Core NATS delivers at most once (see [`NatsClient`]). After a lost
//! connection the client reconnects under
//! [`NatsClientBuilder::reconnect_policy`], subscribes again, and reports
//! [`SubscriptionEvent::Reconnected`] to every subscription. Publishes
//! made while disconnected wait (up to the request timeout) and are then
//! sent; a publish whose caller gave up is not sent. Pending requests fail
//! with [`NatsError::Disconnected`].
//!
//! # Not provided
//!
//! Cluster discovery (`connect_urls`) and switching between several
//! servers, WebSocket transport, and the `verbose` / `pedantic` modes are
//! not implemented. JetStream limits are listed in [`jetstream`].

mod client;
mod connection;
mod driver;
mod error;
#[cfg(test)]
mod fuzz;
mod headers;
pub mod jetstream;
mod message;
mod nkey;
mod options;
mod proto;
mod subscription;

pub use client::{NatsClient, NatsStats};
pub use error::NatsError;
pub use headers::Headers;
pub use message::Message;
pub use nkey::{NatsCredentials, NkeySeed};
pub use options::{
    DEFAULT_MAX_INBOUND_MESSAGE, DEFAULT_MAX_PINGS_OUTSTANDING, DEFAULT_PING_INTERVAL,
    DEFAULT_PORT, DEFAULT_SUBSCRIPTION_CAPACITY, NatsClientBuilder, NatsTimeouts,
};
pub use proto::ServerInfo;
pub use subscription::{Subscription, SubscriptionEvent};

#[cfg(any(test, feature = "test-util"))]
pub(crate) use nkey::decode_public_key;
#[cfg(any(test, feature = "test-util"))]
pub(crate) use proto::check_subject;
