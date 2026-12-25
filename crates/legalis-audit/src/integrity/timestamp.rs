//! RFC 3161 time-stamps of audit records.
//!
//! A time-stamp authority (TSA) signs the hash of a record together with
//! the time, which proves that the record existed at that time. With the
//! `net` feature (default), [`TsaTimestamper`] obtains such tokens from an
//! authority and [`TimestampToken::verify_with`] /
//! [`TimestampRegistry::verify_record_with`] verify stored tokens against
//! the trust anchors you configure (see [`rfc3161`] for what is checked;
//! revocation of the TSA's certificates only when the verifier has a
//! policy for it).
//!
//! What is time-stamped for a record is the hash of
//! [`record_timestamp_data`] (record id and record hash under
//! [`crate::contexts::RECORD_TIMESTAMP_DOMAIN`]).
//!
//! Only a verified token is evidence of time: the `timestamp` field of a
//! [`TimestampToken`] is a stored claim until [`TimestampToken::verify_with`]
//! has checked it against the token.
//!
//! # 0.1.6
//!
//! 0.1.6 never contacted an authority: `SimpleTimestampAuthority` encoded
//! `hash:time:tsa_id` in base64 and `TimestampToken::verify` accepted any
//! non-empty token. Such tokens carry no [`TIMESTAMP_FORMAT_KEY`] and never
//! verify.

#[cfg(feature = "net")]
pub mod rfc3161;

#[cfg(feature = "net")]
pub use legalis_net::x509::RevocationStatus;
pub use rfc3161::{TsaTimestamper, VerifiedRecordTimestamp, parse_hash_algorithm};

use crate::AuditRecord;
use crate::contexts::RECORD_TIMESTAMP_DOMAIN;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Metadata key of a [`TimestampToken`]: the token format. Tokens obtained
/// from an RFC 3161 authority carry [`TIMESTAMP_FORMAT_RFC3161`]; 0.1.6
/// tokens have no such entry.
pub const TIMESTAMP_FORMAT_KEY: &str = "legalis.timestamp.format";

/// [`TIMESTAMP_FORMAT_KEY`] value of a token that holds a DER RFC 3161
/// `TimeStampToken` (standard base64) in [`TimestampToken::token`].
pub const TIMESTAMP_FORMAT_RFC3161: &str = "rfc3161/1";

/// The data whose hash is time-stamped for `record`:
/// `RECORD_TIMESTAMP_DOMAIN || 0x00 || record id (16 bytes) || record_hash (UTF-8)`.
#[must_use]
pub fn record_timestamp_data(record: &AuditRecord) -> Vec<u8> {
    let mut data =
        Vec::with_capacity(RECORD_TIMESTAMP_DOMAIN.len() + 17 + record.record_hash.len());
    data.extend_from_slice(RECORD_TIMESTAMP_DOMAIN.as_bytes());
    data.push(0);
    data.extend_from_slice(record.id.as_bytes());
    data.extend_from_slice(record.record_hash.as_bytes());
    data
}

/// A timestamp token from a Time Stamping Authority.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TimestampToken {
    /// Unique identifier for this token
    pub id: Uuid,
    /// Record ID being timestamped
    pub record_id: Uuid,
    /// TSA identifier
    pub tsa_id: String,
    /// TSA name or URL
    pub tsa_name: String,
    /// Time when the token was issued. A stored claim: only the `genTime`
    /// returned by [`TimestampToken::verify_with`] is evidence of time.
    pub timestamp: DateTime<Utc>,
    /// Hash algorithm used (e.g., "SHA-256")
    pub hash_algorithm: String,
    /// Hash of the record being timestamped
    pub record_hash: String,
    /// The DER RFC 3161 `TimeStampToken`, standard base64 (when
    /// [`TIMESTAMP_FORMAT_KEY`] is [`TIMESTAMP_FORMAT_RFC3161`]).
    pub token: String,
    /// Serial number from TSA
    pub serial_number: Option<String>,
    /// Policy OID used by TSA
    pub policy_oid: Option<String>,
    /// Accuracy of the timestamp in microseconds
    pub accuracy_microseconds: Option<i64>,
    /// Additional metadata
    pub metadata: HashMap<String, String>,
}

impl TimestampToken {
    /// Creates a new timestamp token record. This stores what it is given
    /// and verifies nothing; tokens obtained from an authority come from
    /// [`TsaTimestamper`].
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        record_id: Uuid,
        tsa_id: String,
        tsa_name: String,
        hash_algorithm: String,
        record_hash: String,
        token: String,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            record_id,
            tsa_id,
            tsa_name,
            timestamp: Utc::now(),
            hash_algorithm,
            record_hash,
            token,
            serial_number: None,
            policy_oid: None,
            accuracy_microseconds: None,
            metadata: HashMap::new(),
        }
    }

    /// Sets the serial number.
    pub fn with_serial_number(mut self, serial: String) -> Self {
        self.serial_number = Some(serial);
        self
    }

    /// Sets the policy OID.
    pub fn with_policy_oid(mut self, oid: String) -> Self {
        self.policy_oid = Some(oid);
        self
    }

    /// Sets the timestamp accuracy.
    pub fn with_accuracy(mut self, microseconds: i64) -> Self {
        self.accuracy_microseconds = Some(microseconds);
        self
    }

    /// Adds metadata to the token.
    pub fn with_metadata(mut self, key: String, value: String) -> Self {
        self.metadata.insert(key, value);
        self
    }

    /// Verifies this timestamp token against a record.
    ///
    /// A token can only be verified against trust anchors, which this
    /// method does not have: it always returns `false`. 0.1.6 accepted any
    /// non-empty token whose stored hash string matched.
    #[deprecated(
        since = "0.1.7",
        note = "it cannot verify without trust anchors; use TimestampToken::verify_with and a legalis_net::tsa::TimeStampVerifier"
    )]
    pub fn verify(&self, record: &AuditRecord) -> bool {
        tracing::warn!(
            record = %record.id,
            "TimestampToken::verify has no trust anchors and verifies nothing; use verify_with"
        );
        false
    }
}

/// Registry of timestamp tokens for audit records.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TimestampRegistry {
    /// Tokens indexed by record ID
    tokens: HashMap<Uuid, Vec<TimestampToken>>,
}

impl TimestampRegistry {
    /// Creates a new timestamp registry.
    pub fn new() -> Self {
        Self {
            tokens: HashMap::new(),
        }
    }

    /// Adds a timestamp token to the registry.
    pub fn add_token(&mut self, token: TimestampToken) {
        self.tokens.entry(token.record_id).or_default().push(token);
    }

    /// Gets all tokens for a specific record.
    pub fn get_tokens(&self, record_id: Uuid) -> Vec<&TimestampToken> {
        self.tokens
            .get(&record_id)
            .map(|tokens| tokens.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all tokens from a specific TSA.
    pub fn get_tsa_tokens(&self, tsa_id: &str) -> Vec<&TimestampToken> {
        self.tokens
            .values()
            .flatten()
            .filter(|token| token.tsa_id == tsa_id)
            .collect()
    }

    /// Verifies all tokens for a specific record.
    ///
    /// Without trust anchors nothing can be verified: always `false`
    /// (0.1.6 returned `true` for a record without tokens and accepted any
    /// non-empty token).
    #[deprecated(
        since = "0.1.7",
        note = "it cannot verify without trust anchors; use TimestampRegistry::verify_record_with"
    )]
    pub fn verify_record(&self, record: &AuditRecord) -> bool {
        tracing::warn!(
            record = %record.id,
            "TimestampRegistry::verify_record has no trust anchors and verifies nothing; use verify_record_with"
        );
        false
    }

    /// Gets the total number of tokens.
    pub fn token_count(&self) -> usize {
        self.tokens.values().map(|v| v.len()).sum()
    }

    /// Gets the number of unique TSAs.
    pub fn tsa_count(&self) -> usize {
        let mut tsas: Vec<&str> = self
            .tokens
            .values()
            .flatten()
            .map(|token| token.tsa_id.as_str())
            .collect();
        tsas.sort_unstable();
        tsas.dedup();
        tsas.len()
    }

    /// Gets the earliest stored timestamp for a record. These are stored
    /// claims, not verified times: see
    /// [`TimestampRegistry::earliest_verified_timestamp`].
    pub fn earliest_timestamp(&self, record_id: Uuid) -> Option<DateTime<Utc>> {
        self.tokens
            .get(&record_id)?
            .iter()
            .map(|token| token.timestamp)
            .min()
    }
}

/// Time Stamping Authority (TSA) configuration.
#[derive(Debug, Clone)]
pub struct TsaConfig {
    /// TSA identifier
    pub tsa_id: String,
    /// TSA name
    pub tsa_name: String,
    /// TSA URL (where `application/timestamp-query` requests are POSTed).
    /// Empty by default: a [`TsaTimestamper`] then reports that the
    /// authority is not configured.
    pub tsa_url: String,
    /// Hash algorithm of the message imprint: SHA-256 (default), SHA-384
    /// or SHA-512.
    pub hash_algorithm: String,
    /// Policy OID (if required by TSA)
    pub policy_oid: Option<String>,
    /// Request timeout in seconds
    pub timeout_seconds: u64,
}

impl Default for TsaConfig {
    fn default() -> Self {
        Self {
            tsa_id: "default-tsa".to_string(),
            tsa_name: "Default TSA".to_string(),
            tsa_url: String::new(),
            hash_algorithm: "SHA-256".to_string(),
            policy_oid: None,
            timeout_seconds: 30,
        }
    }
}

impl TsaConfig {
    /// Creates a new TSA configuration.
    pub fn new(tsa_id: String, tsa_name: String, tsa_url: String) -> Self {
        Self {
            tsa_id,
            tsa_name,
            tsa_url,
            ..Default::default()
        }
    }

    /// Sets the hash algorithm.
    pub fn with_hash_algorithm(mut self, algorithm: String) -> Self {
        self.hash_algorithm = algorithm;
        self
    }

    /// Sets the policy OID.
    pub fn with_policy_oid(mut self, oid: String) -> Self {
        self.policy_oid = Some(oid);
        self
    }

    /// Sets the timeout.
    pub fn with_timeout(mut self, seconds: u64) -> Self {
        self.timeout_seconds = seconds;
        self
    }
}

/// The 0.1.6 self-issuing "authority". It never contacted an authority;
/// it now produces only unsubmitted tokens (empty `token`, no serial,
/// policy or accuracy), which never verify. Use [`TsaTimestamper`].
pub struct SimpleTimestampAuthority {
    config: TsaConfig,
}

impl SimpleTimestampAuthority {
    /// Creates a new simple TSA.
    pub fn new(config: TsaConfig) -> Self {
        Self { config }
    }

    /// Returns an unsubmitted token for an audit record: no authority is
    /// contacted, `token` is empty and the token never verifies. 0.1.6
    /// returned a self-issued token with an invented serial number and
    /// accuracy.
    #[deprecated(
        since = "0.1.7",
        note = "it issues nothing; use TsaTimestamper (RFC 3161) with the authority's trust anchors"
    )]
    pub fn timestamp(&self, record: &AuditRecord) -> TimestampToken {
        tracing::warn!(
            record = %record.id,
            tsa = %self.config.tsa_id,
            "SimpleTimestampAuthority contacts no authority; the token is unsubmitted"
        );
        TimestampToken::new(
            record.id,
            self.config.tsa_id.clone(),
            self.config.tsa_name.clone(),
            self.config.hash_algorithm.clone(),
            record.record_hash.clone(),
            String::new(),
        )
    }

    /// Unsubmitted tokens for several records (see
    /// [`SimpleTimestampAuthority::timestamp`]).
    #[deprecated(
        since = "0.1.7",
        note = "it issues nothing; use TsaTimestamper::timestamp_batch"
    )]
    pub fn timestamp_batch(&self, records: &[AuditRecord]) -> Vec<TimestampToken> {
        #[allow(deprecated)]
        records.iter().map(|r| self.timestamp(r)).collect()
    }
}

/// Timestamp verification result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TimestampVerification {
    /// Timestamp is valid
    Valid,
    /// Timestamp is invalid
    Invalid(String),
    /// No timestamp available
    NoTimestamp,
}

impl TimestampVerification {
    /// Checks if the verification succeeded.
    pub fn is_valid(&self) -> bool {
        matches!(self, TimestampVerification::Valid)
    }

    /// Checks if there's no timestamp.
    pub fn is_missing(&self) -> bool {
        matches!(self, TimestampVerification::NoTimestamp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn create_test_record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
            },
            "statute-123".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            },
            None,
        )
    }

    #[test]
    fn test_timestamp_token_creation() {
        let record = create_test_record();
        let token = TimestampToken::new(
            record.id,
            "tsa-1".to_string(),
            "Test TSA".to_string(),
            "SHA-256".to_string(),
            record.record_hash.clone(),
            "token-data".to_string(),
        );

        assert_eq!(token.record_id, record.id);
        assert_eq!(token.tsa_id, "tsa-1");
        assert_eq!(token.hash_algorithm, "SHA-256");
    }

    #[test]
    fn test_timestamp_registry() {
        let record = create_test_record();
        let mut registry = TimestampRegistry::new();

        let token1 = TimestampToken::new(
            record.id,
            "tsa-1".to_string(),
            "TSA 1".to_string(),
            "SHA-256".to_string(),
            record.record_hash.clone(),
            "token1".to_string(),
        );

        let token2 = TimestampToken::new(
            record.id,
            "tsa-2".to_string(),
            "TSA 2".to_string(),
            "SHA-256".to_string(),
            record.record_hash.clone(),
            "token2".to_string(),
        );

        registry.add_token(token1);
        registry.add_token(token2);

        assert_eq!(registry.token_count(), 2);
        assert_eq!(registry.tsa_count(), 2);
        assert_eq!(registry.get_tokens(record.id).len(), 2);
    }

    #[test]
    #[allow(deprecated)]
    fn test_timestamp_verification() {
        let record = create_test_record();
        let token = TimestampToken::new(
            record.id,
            "tsa-1".to_string(),
            "Test TSA".to_string(),
            "SHA-256".to_string(),
            record.record_hash.clone(),
            "token-data".to_string(),
        );

        // 0.1.6 accepted any non-empty token; without trust anchors
        // nothing verifies now.
        assert!(!token.verify(&record));
        let mut registry = TimestampRegistry::new();
        assert!(!registry.verify_record(&record));
        registry.add_token(token);
        assert!(!registry.verify_record(&record));
    }

    #[test]
    #[allow(deprecated)]
    fn test_simple_tsa() {
        let record = create_test_record();
        let config = TsaConfig::new(
            "test-tsa".to_string(),
            "Test TSA".to_string(),
            "https://tsa.test.com".to_string(),
        );
        let tsa = SimpleTimestampAuthority::new(config);

        let token = tsa.timestamp(&record);
        assert_eq!(token.record_id, record.id);
        assert_eq!(token.tsa_id, "test-tsa");
        // Unsubmitted: no token, no invented serial / accuracy.
        assert!(token.token.is_empty());
        assert_eq!(token.serial_number, None);
        assert_eq!(token.accuracy_microseconds, None);
        assert!(!token.verify(&record));
    }

    #[test]
    #[allow(deprecated)]
    fn test_batch_timestamping() {
        let records = vec![create_test_record(), create_test_record()];
        let config = TsaConfig::default();
        let tsa = SimpleTimestampAuthority::new(config);

        let tokens = tsa.timestamp_batch(&records);
        assert_eq!(tokens.len(), 2);
        assert!(tokens.iter().all(|t| t.token.is_empty()));
    }

    #[test]
    fn test_earliest_timestamp() {
        let record = create_test_record();
        let mut registry = TimestampRegistry::new();

        let token = TimestampToken::new(
            record.id,
            "tsa-1".to_string(),
            "TSA 1".to_string(),
            "SHA-256".to_string(),
            record.record_hash.clone(),
            "token1".to_string(),
        );

        registry.add_token(token.clone());

        let earliest = registry.earliest_timestamp(record.id);
        assert!(earliest.is_some());
        assert_eq!(earliest.unwrap(), token.timestamp);
    }

    #[test]
    fn test_tsa_config() {
        let config = TsaConfig::new(
            "tsa-1".to_string(),
            "Test TSA".to_string(),
            "https://tsa.test.com".to_string(),
        )
        .with_hash_algorithm("SHA-512".to_string())
        .with_policy_oid("1.2.3.4".to_string())
        .with_timeout(60);

        assert_eq!(config.hash_algorithm, "SHA-512");
        assert_eq!(config.policy_oid, Some("1.2.3.4".to_string()));
        assert_eq!(config.timeout_seconds, 60);
        // No invented default endpoint.
        assert!(TsaConfig::default().tsa_url.is_empty());
    }

    #[test]
    fn test_timestamp_verification_enum() {
        assert!(TimestampVerification::Valid.is_valid());
        assert!(!TimestampVerification::NoTimestamp.is_valid());
        assert!(TimestampVerification::NoTimestamp.is_missing());
        assert!(!TimestampVerification::Invalid("error".to_string()).is_valid());
    }
}

#[cfg(all(test, feature = "net"))]
#[path = "timestamp/rfc3161_tests.rs"]
mod rfc3161_tests;
