//! Kafka-specific failures, carried in [`NetError::Kafka`], and the broker
//! error codes.

use std::fmt;

use crate::error::NetError;

/// A Kafka protocol error code as returned by a broker.
///
/// The known codes have names and a retriable flag taken from the Kafka
/// protocol documentation; unknown codes keep their number.
///
/// ```
/// use legalis_net::kafka::ErrorCode;
///
/// assert_eq!(ErrorCode::NOT_LEADER_OR_FOLLOWER.name(), "NOT_LEADER_OR_FOLLOWER");
/// assert!(ErrorCode::NOT_LEADER_OR_FOLLOWER.is_retriable());
/// assert!(!ErrorCode::from_code(10).is_retriable()); // MESSAGE_TOO_LARGE
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ErrorCode(i16);

macro_rules! error_codes {
    ($( $(#[$doc:meta])* $name:ident = $code:literal, $retriable:literal; )*) => {
        impl ErrorCode {
            $( $(#[$doc])* pub const $name: ErrorCode = ErrorCode($code); )*

            /// The protocol name of the code (`"UNKNOWN"` for codes this
            /// client does not know).
            pub fn name(self) -> &'static str {
                match self.0 {
                    $( $code => stringify!($name), )*
                    _ => "UNKNOWN",
                }
            }

            /// Whether the protocol marks the error as retriable: the same
            /// request may succeed later (after a metadata refresh, a
            /// coordinator lookup or a pause).
            pub fn is_retriable(self) -> bool {
                match self.0 {
                    $( $code => $retriable, )*
                    _ => false,
                }
            }
        }
    };
}

error_codes! {
    /// An unexpected server error.
    UNKNOWN_SERVER_ERROR = -1, false;
    /// No error.
    NONE = 0, false;
    /// The requested offset is outside the range kept by the broker.
    OFFSET_OUT_OF_RANGE = 1, false;
    /// A message failed its CRC check, exceeds the valid size or is
    /// otherwise corrupt.
    CORRUPT_MESSAGE = 2, true;
    /// The topic or partition does not exist on this broker.
    UNKNOWN_TOPIC_OR_PARTITION = 3, true;
    /// The requested fetch size is invalid.
    INVALID_FETCH_SIZE = 4, false;
    /// A leader election is in progress.
    LEADER_NOT_AVAILABLE = 5, true;
    /// This broker is not the leader (or a follower) of the partition.
    NOT_LEADER_OR_FOLLOWER = 6, true;
    /// The request timed out on the broker.
    REQUEST_TIMED_OUT = 7, true;
    /// The broker is not available.
    BROKER_NOT_AVAILABLE = 8, false;
    /// The replica is not available.
    REPLICA_NOT_AVAILABLE = 9, true;
    /// The request included a message larger than the broker accepts.
    MESSAGE_TOO_LARGE = 10, false;
    /// The metadata of the offset commit is too large.
    OFFSET_METADATA_TOO_LARGE = 12, false;
    /// The server disconnected before a response was received.
    NETWORK_EXCEPTION = 13, true;
    /// The coordinator is loading.
    COORDINATOR_LOAD_IN_PROGRESS = 14, true;
    /// The coordinator is not available.
    COORDINATOR_NOT_AVAILABLE = 15, true;
    /// This is not the correct coordinator.
    NOT_COORDINATOR = 16, true;
    /// The topic name is invalid or the topic is internal.
    INVALID_TOPIC_EXCEPTION = 17, false;
    /// A batch is larger than the segment size.
    RECORD_LIST_TOO_LARGE = 18, false;
    /// Fewer in-sync replicas than required; nothing was appended.
    NOT_ENOUGH_REPLICAS = 19, true;
    /// The batch was appended with fewer in-sync replicas than required.
    NOT_ENOUGH_REPLICAS_AFTER_APPEND = 20, true;
    /// The required-acks value is invalid.
    INVALID_REQUIRED_ACKS = 21, false;
    /// The generation id of the group member is not current.
    ILLEGAL_GENERATION = 22, false;
    /// The member's protocol type or protocols are incompatible with the
    /// group.
    INCONSISTENT_GROUP_PROTOCOL = 23, false;
    /// The group id is invalid.
    INVALID_GROUP_ID = 24, false;
    /// The coordinator does not know this member id.
    UNKNOWN_MEMBER_ID = 25, false;
    /// The session timeout is outside the broker's allowed range.
    INVALID_SESSION_TIMEOUT = 26, false;
    /// The group is rebalancing; the member must rejoin.
    REBALANCE_IN_PROGRESS = 27, false;
    /// The committing offset data size is not valid.
    INVALID_COMMIT_OFFSET_SIZE = 28, false;
    /// Topic authorization failed.
    TOPIC_AUTHORIZATION_FAILED = 29, false;
    /// Group authorization failed.
    GROUP_AUTHORIZATION_FAILED = 30, false;
    /// Cluster authorization failed.
    CLUSTER_AUTHORIZATION_FAILED = 31, false;
    /// A timestamp is out of the acceptable range.
    INVALID_TIMESTAMP = 32, false;
    /// The broker does not support the requested SASL mechanism.
    UNSUPPORTED_SASL_MECHANISM = 33, false;
    /// The request is not valid in the current SASL state.
    ILLEGAL_SASL_STATE = 34, false;
    /// The version of the API is not supported.
    UNSUPPORTED_VERSION = 35, false;
    /// The topic already exists.
    TOPIC_ALREADY_EXISTS = 36, false;
    /// The number of partitions is invalid.
    INVALID_PARTITIONS = 37, false;
    /// The replication factor is invalid.
    INVALID_REPLICATION_FACTOR = 38, false;
    /// A configuration is invalid.
    INVALID_CONFIG = 40, false;
    /// This is not the controller.
    NOT_CONTROLLER = 41, true;
    /// The request is malformed or not supported by this broker.
    INVALID_REQUEST = 42, false;
    /// A policy refused the request.
    POLICY_VIOLATION = 44, false;
    /// The broker received an out-of-order sequence number.
    OUT_OF_ORDER_SEQUENCE_NUMBER = 45, false;
    /// The broker received a duplicate sequence number.
    DUPLICATE_SEQUENCE_NUMBER = 46, false;
    /// The producer epoch is older than the broker's.
    INVALID_PRODUCER_EPOCH = 47, false;
    /// The producer attempted a transactional operation in an invalid
    /// state.
    INVALID_TXN_STATE = 48, false;
    /// The producer id is not mapped to a transactional id.
    INVALID_PRODUCER_ID_MAPPING = 49, false;
    /// Concurrent transactions on the same transactional id.
    CONCURRENT_TRANSACTIONS = 51, true;
    /// The disk is unavailable.
    KAFKA_STORAGE_ERROR = 56, true;
    /// SASL authentication failed.
    SASL_AUTHENTICATION_FAILED = 58, false;
    /// The broker has no state for this producer id.
    UNKNOWN_PRODUCER_ID = 59, false;
    /// The broker's listener for this request is missing.
    LISTENER_NOT_FOUND = 72, true;
    /// The leader epoch in the request is older than the broker's.
    FENCED_LEADER_EPOCH = 74, true;
    /// The leader epoch in the request is newer than the broker's.
    UNKNOWN_LEADER_EPOCH = 75, true;
    /// The broker does not support the compression type.
    UNSUPPORTED_COMPRESSION_TYPE = 76, false;
    /// The leader high watermark has not caught up.
    OFFSET_NOT_AVAILABLE = 78, true;
    /// The group member needs a member id; it was returned.
    MEMBER_ID_REQUIRED = 79, false;
    /// The group reached its maximum size.
    GROUP_MAX_SIZE_REACHED = 81, false;
    /// A record failed broker-side validation.
    INVALID_RECORD = 87, false;
    /// There are unstable offsets that need to be cleared.
    UNSTABLE_OFFSET_COMMIT = 88, true;
    /// A throttling quota was exceeded.
    THROTTLING_QUOTA_EXCEEDED = 89, true;
    /// The producer was fenced by a newer instance.
    PRODUCER_FENCED = 90, false;
    /// The topic id is unknown.
    UNKNOWN_TOPIC_ID = 100, true;
}

impl ErrorCode {
    /// The code for a raw number.
    pub fn from_code(code: i16) -> Self {
        Self(code)
    }

    /// The raw number.
    pub fn code(self) -> i16 {
        self.0
    }

    /// Whether this is [`ErrorCode::NONE`].
    pub fn is_ok(self) -> bool {
        self.0 == 0
    }

    /// Whether the error means the client's metadata (partition leaders,
    /// topics) is stale and must be refreshed before a retry.
    pub(crate) fn invalidates_metadata(self) -> bool {
        matches!(self.0, 3 | 5 | 6 | 9 | 13 | 72 | 74 | 75 | 100)
    }

    /// Whether the error means the group coordinator moved.
    pub(crate) fn coordinator_moved(self) -> bool {
        matches!(self.0, 14..=16)
    }

    /// Whether a produce request answered with this error was certainly
    /// not appended to the log, so that sending it again cannot create a
    /// duplicate. `REQUEST_TIMED_OUT` and `NOT_ENOUGH_REPLICAS_AFTER_APPEND`
    /// are retriable but the batch may already be in the log.
    pub(crate) fn produce_not_appended(self) -> bool {
        matches!(self.0, 2 | 3 | 5 | 6 | 19 | 72 | 74 | 75 | 89 | 100)
    }
}

impl fmt::Debug for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.name(), self.0)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.name(), self.0)
    }
}

/// A Kafka error: a broker error code, a refused authentication, a request
/// refused before anything was sent, or a produce whose outcome is
/// unknown.
///
/// Transport failures, timeouts and malformed frames are reported as
/// [`NetError::Transport`], [`NetError::Timeout`] and
/// [`NetError::Protocol`]. Credentials never appear in messages.
///
/// ```
/// use legalis_net::NetError;
/// use legalis_net::kafka::{ErrorCode, KafkaError};
///
/// let err: NetError = KafkaError::broker(ErrorCode::OFFSET_OUT_OF_RANGE, "fetch from events-0").into();
/// assert_eq!(err.as_kafka().and_then(KafkaError::error_code), Some(ErrorCode::OFFSET_OUT_OF_RANGE));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum KafkaError {
    /// A broker answered with an error code.
    #[error("Kafka broker error {code} during {context}{}", message.as_deref().map(|m| format!(": {m}")).unwrap_or_default())]
    #[non_exhaustive]
    Broker {
        /// The error code.
        code: ErrorCode,
        /// What was being done, e.g. `"produce to events-3"`.
        context: String,
        /// The broker's error message, when it sent one.
        message: Option<String>,
    },

    /// SASL authentication failed: wrong credentials, a server signature
    /// that does not verify (SCRAM), or a refused mechanism.
    #[error("Kafka SASL authentication failed: {reason}")]
    #[non_exhaustive]
    AuthenticationFailed {
        /// What failed; never contains a credential.
        reason: String,
    },

    /// The broker does not offer the configured SASL mechanism.
    #[error("the Kafka broker does not offer SASL {mechanism} (it offers {offered:?})")]
    #[non_exhaustive]
    MechanismNotOffered {
        /// The configured mechanism.
        mechanism: String,
        /// The mechanisms the broker offers.
        offered: Vec<String>,
    },

    /// SASL PLAIN credentials (or SCRAM, if configured so) would cross a
    /// connection without TLS, and that was not allowed.
    #[error(
        "Kafka SASL credentials would be sent without TLS (use TLS, or allow_sasl_without_tls)"
    )]
    AuthRequiresTls,

    /// A request, record or option was refused before anything was sent.
    #[error("invalid Kafka request: {reason}")]
    #[non_exhaustive]
    InvalidRequest {
        /// Why it was refused.
        reason: String,
    },

    /// A record or batch is larger than the configured limit; nothing was
    /// sent.
    #[error("Kafka record batch of {size} bytes exceeds the limit of {limit} bytes")]
    #[non_exhaustive]
    RecordTooLarge {
        /// The encoded size.
        size: usize,
        /// The limit.
        limit: usize,
    },

    /// A produce request was sent but its outcome is unknown: the
    /// connection broke or a deadline passed after the request was
    /// written, or the broker answered with an error that does not say
    /// whether the batch was appended. The records may or may not be in
    /// the log. Sending them again may create duplicates (unless the
    /// producer is idempotent, in which case the client already retried
    /// with the same sequence numbers).
    #[error("outcome of the Kafka produce to {topic}-{partition} is unknown: {reason}")]
    #[non_exhaustive]
    OutcomeUnknown {
        /// The topic.
        topic: String,
        /// The partition.
        partition: i32,
        /// What happened.
        reason: String,
    },

    /// The broker (or this client) does not provide something that was
    /// asked for: an API version range with no overlap, a compression
    /// codec, an old message format. Nothing was sent, or the data was not
    /// decoded.
    #[error("not supported: {what}")]
    #[non_exhaustive]
    Unsupported {
        /// What is missing.
        what: String,
    },

    /// A record batch failed its integrity checks (CRC-32C, lengths,
    /// record count) or could not be decompressed.
    #[error("corrupt Kafka record batch at offset {offset} of {topic}-{partition}: {reason}")]
    #[non_exhaustive]
    CorruptBatch {
        /// The topic.
        topic: String,
        /// The partition.
        partition: i32,
        /// The batch's base offset.
        offset: i64,
        /// What was wrong.
        reason: String,
    },

    /// The topic or partition is not known to the cluster (after a
    /// metadata refresh).
    #[error("unknown Kafka topic or partition {topic}-{partition}")]
    #[non_exhaustive]
    UnknownPartition {
        /// The topic.
        topic: String,
        /// The partition (-1 when the whole topic is unknown).
        partition: i32,
    },

    /// The consumer is not assigned this partition.
    #[error("partition {topic}-{partition} is not assigned to this consumer")]
    #[non_exhaustive]
    NotAssigned {
        /// The topic.
        topic: String,
        /// The partition.
        partition: i32,
    },

    /// The consumer group member was removed from the group or the group
    /// moved to a new generation; the member must rejoin (the next
    /// [`super::GroupConsumer::poll`] does so).
    #[error("the Kafka consumer group {group} is rebalancing ({code})")]
    #[non_exhaustive]
    Rebalance {
        /// The group.
        group: String,
        /// The code that announced it.
        code: ErrorCode,
    },

    /// The client or consumer was closed.
    #[error("the Kafka client is closed")]
    Closed,
}

impl KafkaError {
    /// A [`KafkaError::Broker`] without a broker message.
    pub fn broker(code: ErrorCode, context: impl Into<String>) -> Self {
        Self::Broker {
            code,
            context: context.into(),
            message: None,
        }
    }

    /// The broker error code, for [`KafkaError::Broker`] and
    /// [`KafkaError::Rebalance`].
    pub fn error_code(&self) -> Option<ErrorCode> {
        match self {
            Self::Broker { code, .. } | Self::Rebalance { code, .. } => Some(*code),
            _ => None,
        }
    }

    pub(crate) fn invalid(reason: impl Into<String>) -> Self {
        Self::InvalidRequest {
            reason: reason.into(),
        }
    }

    pub(crate) fn unsupported(what: impl Into<String>) -> Self {
        Self::Unsupported { what: what.into() }
    }
}

impl From<KafkaError> for NetError {
    fn from(err: KafkaError) -> Self {
        NetError::Kafka(Box::new(err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_names_and_flags() {
        assert_eq!(ErrorCode::from_code(6), ErrorCode::NOT_LEADER_OR_FOLLOWER);
        assert_eq!(
            format!("{}", ErrorCode::from_code(27)),
            "REBALANCE_IN_PROGRESS (27)"
        );
        assert_eq!(ErrorCode::from_code(9999).name(), "UNKNOWN");
        assert!(!ErrorCode::from_code(9999).is_retriable());
        assert!(ErrorCode::REQUEST_TIMED_OUT.is_retriable());
        assert!(!ErrorCode::REQUEST_TIMED_OUT.produce_not_appended());
        assert!(ErrorCode::NOT_LEADER_OR_FOLLOWER.produce_not_appended());
        let e = KafkaError::Broker {
            code: ErrorCode::MESSAGE_TOO_LARGE,
            context: "produce to t-0".into(),
            message: Some("too big".into()),
        };
        assert_eq!(
            e.to_string(),
            "Kafka broker error MESSAGE_TOO_LARGE (10) during produce to t-0: too big"
        );
    }
}
