//! An Amazon Kinesis Data Streams producer (feature `kinesis`):
//! `PutRecord` and `PutRecords` over the JSON protocol, signed with this
//! crate's [`crate::sigv4`] signer and sent by [`crate::http::HttpClient`].
//!
//! [`KinesisClient::put_records`] reports the outcome of every record. A
//! record refused with `ProvisionedThroughputExceededException` or
//! `InternalFailure` was not written (the service says so per record), so
//! it is sent again under the client's retry policy; any other per-record
//! error, or the last retriable one, is returned in that record's result.
//! A request refused as a whole for throttling is retried too. A request
//! whose outcome is unknown (connection lost after sending, a 5xx answer)
//! is not retried unless [`KinesisClientBuilder::retry_ambiguous`] allows
//! duplicates: [`KinesisError::OutcomeUnknown`] is returned instead. When
//! a later request of a `put_records` call fails as a whole, the records
//! already written keep their outcome; the failed request's records carry
//! its error and the rest [`KinesisError::NotSent`].
//!
//! # Example
//!
//! ```
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::kinesis::{KinesisClient, KinesisRecord};
//! use legalis_net::sigv4::Credentials;
//! use legalis_net::test_util::kinesis::MockKinesis;
//!
//! let mock = MockKinesis::start("eu-west-1", "AKIDEXAMPLE", "secret")?;
//! mock.create_stream("statute-events", 2);
//! let client = KinesisClient::builder("eu-west-1", Credentials::new("AKIDEXAMPLE", "secret"))
//!     .endpoint(mock.endpoint())
//!     .allow_plain_http(true)
//!     .http_client(mock.http_client()?)
//!     .build()?;
//! let written = client
//!     .put_record("statute-events", &KinesisRecord::new("statute-42", b"amended".to_vec()))
//!     .await?;
//! assert!(written.shard_id().starts_with("shardId-"));
//! assert_eq!(mock.records("statute-events").len(), 1);
//! # Ok(())
//! # }
//! ```
//!
//! # Security model
//!
//! * Every request is signed with AWS Signature Version 4 (HMAC-SHA256
//!   over the method, path, headers and a SHA-256 hash of the body), so it
//!   cannot be modified or replayed outside the signature's validity
//!   window. SigV4 is a classical symmetric scheme defined by AWS; there is
//!   no post-quantum alternative in the protocol. TLS uses the crate's
//!   defaults (hybrid post-quantum key exchange offered first).
//! * Plain `http://` endpoints are refused unless
//!   [`KinesisClientBuilder::allow_plain_http`] is set (for local
//!   emulators).
//! * Redirects are never followed; answers are limited to 4 MiB and parsed
//!   strictly (a result count that does not match the request is an
//!   error, never a guess).
//! * The secret access key never appears in `Debug` output or errors;
//!   record data is not logged.
//!
//! # Not provided
//!
//! Reading (`GetRecords`, `SubscribeToShard`), stream management
//! (`CreateStream`, resharding) and the Kinesis Producer Library's record
//! aggregation are not implemented; there is no API for them.
//! `SequenceNumberForOrdering` is not offered either.

mod client;
mod error;

pub use client::{
    KinesisClient, KinesisClientBuilder, KinesisRecord, MAX_PARTITION_KEY_CHARS, MAX_RECORD_BYTES,
    MAX_RECORDS_PER_REQUEST, MAX_REQUEST_BYTES, PutRecordOutput, PutRecordsOutput,
};
pub use error::KinesisError;
