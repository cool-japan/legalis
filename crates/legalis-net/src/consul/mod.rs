//! Consul service discovery over the agent HTTP API (feature `consul`).
//!
//! What a service gateway needs:
//!
//! * health-filtered instances of a service
//!   ([`ConsulClient::health_service`]) with blocking queries
//!   ([`QueryOptions::blocking`], [`QueryMeta::index`]), and a watch that
//!   yields each change ([`ConsulClient::watch_health`], [`HealthWatch`]);
//! * the catalog ([`ConsulClient::catalog_services`],
//!   [`ConsulClient::catalog_service`]);
//! * agent service registration and deregistration with HTTP, TCP and TTL
//!   checks ([`ServiceRegistration`], [`AgentCheck`],
//!   [`ConsulClient::update_ttl_check`]);
//! * the KV store with check-and-set ([`ConsulClient::kv_get`],
//!   [`ConsulClient::kv_put`], [`KvWrite::cas`], [`ConsulClient::kv_delete`]);
//! * the ACL token header and TLS with client certificates
//!   ([`ConsulClientBuilder::token`], [`ConsulClientBuilder::tls_options`]).
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use std::time::Duration;
//! use legalis_net::consul::{AgentCheck, ConsulClient, QueryOptions, ServiceRegistration};
//! use legalis_net::test_util::consul::MockConsul;
//!
//! let agent = MockConsul::start()?;
//! let consul = ConsulClient::builder(agent.address())
//!     .allow_plain_http(true)
//!     .http_options(agent.client_options())
//!     .build()?;
//! consul
//!     .register_service(
//!         &ServiceRegistration::new("statutes")
//!             .id("statutes-1")
//!             .address("10.0.0.7")
//!             .port(8443)
//!             .check(AgentCheck::ttl(Duration::from_secs(30))),
//!     )
//!     .await?;
//! consul.update_ttl_check("service:statutes-1", &legalis_net::consul::CheckStatus::Passing, "ok").await?;
//! let healthy = consul.health_service("statutes", true, &[], &QueryOptions::new()).await?;
//! assert_eq!(healthy.value()[0].address(), "10.0.0.7");
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! * The ACL token is sent as `X-Consul-Token`, kept in a zeroising buffer,
//!   redacted in `Debug` and in the crate's request logs, and never part of
//!   an error. Without a token the agent applies its anonymous policy.
//! * The address must be `https` unless `allow_plain_http(true)` is given
//!   (a local agent on a loopback address); TLS uses this crate's
//!   configuration (Pure Rust, hybrid post-quantum key exchange offered
//!   first, full certificate verification, client certificates for agents
//!   with `verify_incoming`). Redirects are never followed.
//! * Answers are bounded (16 MiB by default) and parsed strictly; KV keys
//!   and service names are validated and percent-encoded, KV values in
//!   `Debug` show only their length.
//! * Reads and idempotent writes are retried under the client's
//!   [`crate::http::RetryPolicy`]; check-and-set writes and deletes are
//!   never retried, so a reported `false` always means the condition
//!   failed. Access denied (403) is never retried.
//! * Consul's own guarantees apply: default reads come from the leader,
//!   [`Consistency::Stale`] reads may be stale by
//!   [`QueryMeta::last_contact`]. Service health is what the agents report;
//!   it is not an authentication of the instance — use mTLS to the
//!   instance for that.
//!
//! # Not provided
//!
//! Sessions and locks, prepared queries, Connect (service mesh) intentions
//! and certificates, ACL management, events, snapshots and the operator
//! API are not implemented; DNS discovery is not used.

mod client;
mod error;
mod kv;
mod types;
mod watch;

pub use client::{
    ConsulClient, ConsulClientBuilder, DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_REQUEST_TIMEOUT,
};
pub use error::ConsulError;
pub use kv::KvWrite;
pub use types::{
    AgentCheck, CheckStatus, Consistency, HealthCheck, KvPair, MAX_ENTRIES, MAX_KV_VALUE,
    MAX_NAME_LEN, MAX_TAGS, MAX_WAIT, Node, QueryMeta, QueryOptions, QueryResult, ServiceEntry,
    ServiceInstance, ServiceRegistration,
};
pub use watch::{DEFAULT_WATCH_WAIT, HealthWatch};
