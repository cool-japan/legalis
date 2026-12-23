//! An Apache Kafka client (feature `kafka`): producer, fetch, consumers of
//! assigned partitions with committed offsets, and consumer groups.
//!
//! The protocol is implemented in this crate, on the crate's TLS
//! configuration; no third-party Kafka crate is used. The client speaks
//! the flexible versions of each API and checks the versions every broker
//! offers with `ApiVersions` before use. Kafka 2.8 and later is required:
//! it is the first release with every version the client needs (`Produce`
//! v9 and `ListOffsets` v6 arrived in 2.8, `Fetch` v12 in 2.7). Older
//! brokers get a typed [`KafkaError::Unsupported`] naming the API. Tested
//! against Kafka 4.3 in KRaft mode.
//!
//! * [`KafkaClient`]: connections to the cluster, cached metadata
//!   (refreshed after `NOT_LEADER_OR_FOLLOWER`, unknown-topic and similar
//!   errors), [`KafkaClient::list_offset`], [`KafkaClient::fetch`],
//!   [`KafkaClient::create_topic`], committed offsets.
//! * [`KafkaProducer`]: record batches (message format v2: varints,
//!   CRC-32C, headers, timestamps), `acks=all` and idempotence by default,
//!   optional compression, the Java client's key partitioner (murmur2).
//! * [`KafkaConsumer`]: explicitly assigned partitions, positions, seek,
//!   commits under a group id.
//! * [`GroupConsumer`]: a consumer-group member (JoinGroup / SyncGroup /
//!   Heartbeat / LeaveGroup, the `range` assignor, offset commits within a
//!   generation).
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "multi_thread")]
//! # async fn main() -> Result<(), Box<dyn std::error::Error>> {
//! use legalis_net::kafka::{ConsumerOptions, KafkaClient, ProducerOptions, Record, TopicPartition};
//! use legalis_net::test_util::kafka::MockKafkaBroker;
//!
//! let broker = MockKafkaBroker::builder().topic("statute-events", 3).start()?;
//! let client = KafkaClient::connect([broker.bootstrap()]).await?;
//!
//! let producer = client.producer(ProducerOptions::new())?;
//! let written = producer
//!     .send("statute-events", Record::new(b"{\"amended\":42}".to_vec()).key(b"42".to_vec()))
//!     .await?;
//!
//! let mut consumer = client.consumer(ConsumerOptions::new().group_id("indexer"))?;
//! consumer.assign(&[TopicPartition::new("statute-events", written.partition())]).await?;
//! let records = consumer.poll().await?;
//! assert_eq!(records[0].value(), Some(&b"{\"amended\":42}"[..]));
//! consumer.commit().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! * TLS uses [`crate::TlsOptions`] (rustls with the crate's Pure Rust
//!   provider; the hybrid post-quantum key exchange X25519MLKEM768 is
//!   offered first). Every broker connection, including those to brokers
//!   learned from metadata, uses it.
//! * SASL PLAIN and SCRAM-SHA-256 / 512 are sent only over TLS unless
//!   [`KafkaClientBuilder::allow_sasl_without_tls`] allows otherwise.
//!   SCRAM never sends the password and verifies the broker's server
//!   signature in constant time; the PBKDF2 iteration count a broker asks
//!   for must lie within [`MIN_SCRAM_ITERATIONS`]..=[`MAX_SCRAM_ITERATIONS`].
//!   SCRAM's hashes and PBKDF2 are classical; the Kafka protocol has no
//!   post-quantum authentication, so the post-quantum protection of the
//!   credentials comes only from the TLS key exchange. Passwords are
//!   zeroised on drop and never appear in `Debug` output or errors.
//! * Everything read from a broker is bounded: response frames
//!   ([`KafkaClientBuilder::max_response_bytes`]), array lengths (checked
//!   against the bytes that remain), decompressed batches and record counts
//!   ([`FetchOptions::max_decompressed_bytes`]). Every frame is parsed
//!   strictly (every byte must be consumed) and must carry the correlation
//!   id of the request; a mismatch closes the connection. Every batch's
//!   CRC-32C is checked.
//! * What this does NOT protect against: a broker (or anyone holding the
//!   cluster's credentials) can return any records it likes; record
//!   contents are not authenticated end to end. Sign or encrypt payloads
//!   (for example with `legalis-crypto`) when that matters.
//!
//! # Delivery guarantees
//!
//! * A produce request is retried only when a retry cannot create a
//!   duplicate: when the request certainly did not reach the log (no byte
//!   written, or an error code that means "not appended", such as
//!   `NOT_LEADER_OR_FOLLOWER`), or when the producer is idempotent (the
//!   retry carries the same producer id and sequence number, so the broker
//!   discards a copy it already has). Otherwise the caller gets
//!   [`KafkaError::OutcomeUnknown`].
//! * A send whose future is dropped (cancelled by a timeout or a
//!   disconnected HTTP client) has an unknown outcome as well. The
//!   idempotent producer then obtains a new producer id before the next
//!   send to that partition, so the broker never takes a later batch for a
//!   duplicate of the cancelled one (that would lose the later records
//!   while reporting success).
//! * Consumers deliver at least once when the application commits only
//!   what it has processed.
//!
//! # Compression
//!
//! Fetched batches may use any codec: gzip, Snappy (xerial framing as
//! written by the Java client, or raw), LZ4 (frame format) and Zstandard,
//! all decoded by the OxiArc crates with an output limit.
//! [`ProducerOptions::compression`] writes the same codecs; the default is
//! no compression.
//!
//! # Not provided
//!
//! Transactions (transactional producers, `sendOffsetsToTransaction`),
//! the KIP-848 consumer group protocol, cooperative rebalancing and the
//! `sticky` / `roundrobin` assignors, static group membership, incremental
//! fetch sessions, fetching from follower replicas, message formats v0 /
//! v1 (Kafka 4 no longer writes them), SASL GSSAPI and OAUTHBEARER, and
//! `acks=0` (an unacknowledged send could only report a guess). A request
//! for one of these is refused with [`KafkaError::Unsupported`] or does
//! not exist in the API.

mod checksum;
mod client;
mod compression;
mod connection;
mod consumer;
mod error;
#[cfg(test)]
mod fuzz;
#[cfg(test)]
mod fuzz_session;
mod group;
mod options;
mod producer;
pub(crate) mod protocol;
pub(crate) mod record;
pub(crate) mod sasl;
pub(crate) mod wire;

pub use client::{
    IsolationLevel, KafkaClient, NewTopic, OffsetSpec, PartitionInfo, TopicCreation, TopicPartition,
};
pub use compression::Compression;
pub use consumer::{ConsumerOptions, FetchOptions, FetchedPartition, KafkaConsumer, StartOffset};
pub use error::{ErrorCode, KafkaError};
pub use group::{GroupConsumer, GroupOptions};
pub use options::{
    DEFAULT_COORDINATOR_TIMEOUT, DEFAULT_MAX_REQUEST_BYTES, DEFAULT_MAX_RESPONSE_BYTES,
    DEFAULT_METADATA_MAX_AGE, DEFAULT_PORT, KafkaClientBuilder, KafkaTimeouts,
};
pub use producer::{Acks, DEFAULT_MAX_BATCH_BYTES, KafkaProducer, ProducerOptions, RecordMetadata};
pub use record::{ConsumerRecord, Header, Record, TimestampType};
pub use sasl::{MAX_SCRAM_ITERATIONS, MIN_SCRAM_ITERATIONS, SaslCredentials, SaslMechanism};
