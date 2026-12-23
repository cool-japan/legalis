//! Oracle Integration for Off-Chain Facts
//!
//! This module provides oracle integration for bringing off-chain data onto
//! the blockchain for legal statute evaluation.
//!
//! * [`OracleRegistry`] holds feeds; [`OracleContext`] answers the
//!   questions of the evaluation engine from them (see its table of feed
//!   names).
//! * [`abi`] encodes the calls of Chainlink, API3 and Band Protocol price
//!   feeds and decodes their results strictly.
//! * `fetch` (feature `oracle`) fetches values from their sources through
//!   legalis-net: JSON over HTTP, Chainlink / API3 / Band through an
//!   Ethereum node, IPFS through a verifying gateway (feature `ipfs`), with
//!   freshness checks against the source's own time. An unconfigured source
//!   is `legalis_core::backend::BackendError::NotConfigured`.

use crate::EvaluationContext;
use crate::clock::{Clock, SystemClock};

pub mod abi;
#[cfg(test)]
mod abi_tests;
#[cfg(feature = "oracle")]
pub mod fetch;
#[cfg(all(test, feature = "oracle-tests"))]
mod fetch_tests;
use std::collections::HashMap;
use std::fmt;

/// Oracle data source type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub enum OracleSource {
    /// Chainlink oracle
    Chainlink,
    /// API3 oracle
    Api3,
    /// Band Protocol
    BandProtocol,
    /// Custom HTTP API
    HttpApi,
    /// IPFS
    Ipfs,
    /// Government database
    GovernmentDb,
    /// Internal database
    InternalDb,
}

impl fmt::Display for OracleSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OracleSource::Chainlink => write!(f, "Chainlink"),
            OracleSource::Api3 => write!(f, "API3"),
            OracleSource::BandProtocol => write!(f, "Band Protocol"),
            OracleSource::HttpApi => write!(f, "HTTP API"),
            OracleSource::Ipfs => write!(f, "IPFS"),
            OracleSource::GovernmentDb => write!(f, "Government Database"),
            OracleSource::InternalDb => write!(f, "Internal Database"),
        }
    }
}

/// Oracle data feed with metadata
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OracleFeed {
    /// Feed identifier
    pub id: String,
    /// Data source
    pub source: OracleSource,
    /// Current value
    pub value: OracleValue,
    /// Last update timestamp
    pub last_updated: u64,
    /// Update frequency in seconds
    pub update_frequency: u64,
    /// Confidence score (0.0 - 1.0)
    pub confidence: f64,
}

impl OracleFeed {
    /// Create a new oracle feed, updated now by the system clock (see
    /// [`OracleFeed::new_at`]).
    pub fn new(id: String, source: OracleSource, value: OracleValue) -> Self {
        Self::new_at(id, source, value, current_timestamp())
    }

    /// Create a new oracle feed last updated at `now` (Unix seconds).
    pub fn new_at(id: String, source: OracleSource, value: OracleValue, now: u64) -> Self {
        Self {
            id,
            source,
            value,
            last_updated: now,
            update_frequency: 3600, // Default: 1 hour
            confidence: 1.0,
        }
    }

    /// Update the feed value, now by the system clock (see
    /// [`OracleFeed::update_at`]).
    pub fn update(&mut self, value: OracleValue) {
        self.update_at(value, current_timestamp());
    }

    /// Update the feed value at `now` (Unix seconds).
    pub fn update_at(&mut self, value: OracleValue, now: u64) {
        self.value = value;
        self.last_updated = now;
    }

    /// Check if feed is stale by the system clock (see
    /// [`OracleFeed::is_stale_at`]).
    pub fn is_stale(&self) -> bool {
        self.is_stale_at(current_timestamp())
    }

    /// Whether the feed is stale at `now` (Unix seconds): older than twice
    /// its update frequency.
    #[must_use]
    pub fn is_stale_at(&self, now: u64) -> bool {
        self.age_seconds_at(now) > self.update_frequency.saturating_mul(2)
    }

    /// Get age of data in seconds by the system clock (see
    /// [`OracleFeed::age_seconds_at`]).
    pub fn age_seconds(&self) -> u64 {
        self.age_seconds_at(current_timestamp())
    }

    /// The age of the data at `now` (Unix seconds); 0 for a feed updated
    /// after `now`.
    #[must_use]
    pub fn age_seconds_at(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_updated)
    }
}

/// Oracle value types
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum OracleValue {
    /// Boolean value
    Bool(bool),
    /// Integer value
    Integer(i64),
    /// Floating point value
    Float(f64),
    /// String value
    String(String),
    /// Bytes value
    Bytes(Vec<u8>),
}

impl OracleValue {
    /// Convert to boolean if possible
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            OracleValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// Convert to integer if possible
    pub fn as_integer(&self) -> Option<i64> {
        match self {
            OracleValue::Integer(i) => Some(*i),
            _ => None,
        }
    }

    /// Convert to float if possible
    pub fn as_float(&self) -> Option<f64> {
        match self {
            OracleValue::Float(f) => Some(*f),
            OracleValue::Integer(i) => Some(*i as f64),
            _ => None,
        }
    }

    /// Convert to string if possible
    pub fn as_string(&self) -> Option<&str> {
        match self {
            OracleValue::String(s) => Some(s),
            _ => None,
        }
    }
}

/// Oracle registry for managing data feeds
///
/// # Example
///
/// ```
/// use legalis_core::oracle::{OracleRegistry, OracleSource, OracleValue};
///
/// let mut registry = OracleRegistry::new();
///
/// registry.register_feed(
///     "age-verification",
///     OracleSource::GovernmentDb,
///     OracleValue::Integer(25),
/// );
///
/// let age = registry.get_value("age-verification")
///     .and_then(|v| v.as_integer())
///     .unwrap();
/// assert_eq!(age, 25);
/// ```
pub struct OracleRegistry {
    feeds: HashMap<String, OracleFeed>,
}

impl OracleRegistry {
    /// Create a new oracle registry
    pub fn new() -> Self {
        Self {
            feeds: HashMap::new(),
        }
    }

    /// Register a new oracle feed
    pub fn register_feed(
        &mut self,
        id: impl Into<String>,
        source: OracleSource,
        value: OracleValue,
    ) -> String {
        let id = id.into();
        let feed = OracleFeed::new(id.clone(), source, value);
        self.feeds.insert(id.clone(), feed);
        id
    }

    /// Update an existing feed, now by the system clock (see
    /// [`OracleRegistry::update_feed_at`]).
    pub fn update_feed(&mut self, id: &str, value: OracleValue) -> Result<(), OracleError> {
        self.update_feed_at(id, value, current_timestamp())
    }

    /// Update an existing feed at `now` (Unix seconds).
    pub fn update_feed_at(
        &mut self,
        id: &str,
        value: OracleValue,
        now: u64,
    ) -> Result<(), OracleError> {
        let feed = self
            .feeds
            .get_mut(id)
            .ok_or_else(|| OracleError::FeedNotFound(id.to_string()))?;

        feed.update_at(value, now);
        Ok(())
    }

    /// Get the current value from a feed
    pub fn get_value(&self, id: &str) -> Option<&OracleValue> {
        self.feeds.get(id).map(|feed| &feed.value)
    }

    /// Get a feed by ID
    pub fn get_feed(&self, id: &str) -> Option<&OracleFeed> {
        self.feeds.get(id)
    }

    /// Remove a feed
    pub fn remove_feed(&mut self, id: &str) -> Option<OracleFeed> {
        self.feeds.remove(id)
    }

    /// Get all feed IDs
    pub fn list_feeds(&self) -> Vec<&str> {
        self.feeds.keys().map(|s| s.as_str()).collect()
    }

    /// Get number of registered feeds
    pub fn feed_count(&self) -> usize {
        self.feeds.len()
    }

    /// Get all stale feeds by the system clock (see
    /// [`OracleRegistry::stale_feeds_at`]).
    pub fn stale_feeds(&self) -> Vec<&str> {
        self.stale_feeds_at(current_timestamp())
    }

    /// The feeds that are stale at `now` (Unix seconds).
    pub fn stale_feeds_at(&self, now: u64) -> Vec<&str> {
        self.feeds
            .iter()
            .filter(|(_, feed)| feed.is_stale_at(now))
            .map(|(id, _)| id.as_str())
            .collect()
    }

    /// Query feeds by source
    pub fn feeds_by_source(&self, source: OracleSource) -> Vec<&OracleFeed> {
        self.feeds
            .values()
            .filter(|feed| feed.source == source)
            .collect()
    }
}

impl Default for OracleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

/// Oracle-backed evaluation context.
///
/// Every fact about the entity is read from a feed of the registry whose id
/// is `<entity id>-<key>`:
///
/// | question | feed id | value |
/// |---|---|---|
/// | age | `<e>-age` | integer `0..=u32::MAX` |
/// | income | `<e>-income` | integer `>= 0` |
/// | attribute `k` | `<e>-k` | string (local attributes set with [`OracleContext::set_attribute`] win) |
/// | percentage `c` | `<e>-c` | integer `0..=u32::MAX` |
/// | formula variable `v` | `<e>-v` | integer or float |
/// | residency | `<e>-residency_months` (integer), else `<e>-residency_start` (ISO 8601 date) |  |
/// | region of a type | `<e>-region-<type>` (e.g. `-region-country`, `-region-postal_code`), else `<e>-region` | string, compared with the region id |
/// | relationship of a type | `<e>-relationship-<type>` (e.g. `-relationship-parent_child`), else `<e>-relationship` | string target id, or `true` / `false` |
/// | duration in a unit | `<e>-duration_<unit>` (`days`, `weeks`, `months`, `years`) | integer `0..=u32::MAX` |
///
/// A missing feed, a value of another type, or a number outside the range of
/// the answer is "unknown" (`None`, or `false` for the yes/no questions);
/// nothing is converted with wrap-around. The region and relationship rows
/// fall back to the type-less feeds, which are the conventions of
/// [`crate::AttributeBasedContext`] (`region`, `relationship`). For a
/// relationship without a target, a string feed or `true` means the entity
/// has such a relationship.
///
/// The current date and time come from the injected clock
/// ([`OracleContext::with_clock`], the system clock by default).
///
/// # Example
///
/// ```
/// use legalis_core::{Condition, ComparisonOp, EvaluationContext, RegionType};
/// use legalis_core::oracle::{OracleContext, OracleRegistry, OracleSource, OracleValue};
///
/// let mut registry = OracleRegistry::new();
/// registry.register_feed("entity-123-age", OracleSource::GovernmentDb, OracleValue::Integer(30));
/// registry.register_feed(
///     "entity-123-region-country",
///     OracleSource::GovernmentDb,
///     OracleValue::String("JP".to_string()),
/// );
///
/// let context = OracleContext::new("entity-123", registry);
///
/// assert_eq!(context.get_age(), Some(30));
/// assert!(context.check_geographic(RegionType::Country, "JP"));
/// assert!(!context.check_geographic(RegionType::Country, "FR"));
/// ```
pub struct OracleContext {
    entity_id: String,
    registry: OracleRegistry,
    attributes: HashMap<String, bool>,
    clock: std::sync::Arc<dyn Clock>,
}

impl OracleContext {
    /// Create a new oracle-backed context
    pub fn new(entity_id: impl Into<String>, registry: OracleRegistry) -> Self {
        Self {
            entity_id: entity_id.into(),
            registry,
            attributes: HashMap::new(),
            clock: std::sync::Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for the current date, the current time and the
    /// residency computed from `<e>-residency_start`.
    #[must_use]
    pub fn with_clock(mut self, clock: std::sync::Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// The registry's feeds that are stale by this context's clock (see
    /// [`OracleContext::with_clock`]).
    pub fn stale_feeds(&self) -> Vec<&str> {
        self.registry
            .stale_feeds_at(crate::clock::unix_seconds_u64(self.clock.as_ref()))
    }

    /// Set an attribute
    pub fn set_attribute(&mut self, key: String, value: bool) {
        self.attributes.insert(key, value);
    }

    /// Get entity ID
    pub fn entity_id(&self) -> &str {
        &self.entity_id
    }

    /// Get the registry
    pub fn registry(&self) -> &OracleRegistry {
        &self.registry
    }

    /// Get mutable registry
    pub fn registry_mut(&mut self) -> &mut OracleRegistry {
        &mut self.registry
    }

    fn feed(&self, key: &str) -> Option<&OracleValue> {
        self.registry
            .get_value(&format!("{}-{}", self.entity_id, key))
    }

    fn feed_u32(&self, key: &str) -> Option<u32> {
        self.feed(key)
            .and_then(OracleValue::as_integer)
            .and_then(|i| u32::try_from(i).ok())
    }

    /// A yes/no fact: a string feed is compared with `target` (any string
    /// when `target` is `None`); a boolean feed answers only when there is
    /// no target.
    fn matches_feed(&self, key: &str, target: Option<&str>) -> Option<bool> {
        match self.feed(key)? {
            OracleValue::String(s) => Some(target.is_none_or(|t| s == t)),
            OracleValue::Bool(b) if target.is_none() => Some(*b),
            _ => Some(false),
        }
    }
}

impl EvaluationContext for OracleContext {
    fn get_attribute(&self, key: &str) -> Option<String> {
        // Try local attributes first
        if let Some(value) = self.attributes.get(key) {
            return Some(value.to_string());
        }

        // Try oracle feed
        self.feed(key)
            .and_then(|v| v.as_string())
            .map(|s| s.to_string())
    }

    fn get_age(&self) -> Option<u32> {
        self.feed_u32("age")
    }

    fn get_income(&self) -> Option<u64> {
        self.feed("income")
            .and_then(OracleValue::as_integer)
            .and_then(|i| u64::try_from(i).ok())
    }

    fn get_percentage(&self, key: &str) -> Option<u32> {
        self.feed_u32(key)
    }

    fn evaluate_formula(&self, formula: &str) -> Option<f64> {
        self.try_evaluate_formula(formula).ok()
    }

    fn try_evaluate_formula(&self, formula: &str) -> Result<f64, String> {
        let resolve = |name: &str| -> Option<f64> { self.feed(name).and_then(|v| v.as_float()) };
        formula_eval::eval(formula, &resolve)
    }

    fn get_current_timestamp(&self) -> Option<i64> {
        Some(self.clock.unix_seconds())
    }

    fn get_current_date(&self) -> Option<chrono::NaiveDate> {
        Some(self.clock.today())
    }

    fn check_geographic(&self, region_type: crate::RegionType, region_id: &str) -> bool {
        self.try_check_geographic(region_type, region_id)
            .unwrap_or(false)
    }

    fn check_relationship(
        &self,
        relationship_type: crate::RelationshipType,
        target_id: Option<&str>,
    ) -> bool {
        self.try_check_relationship(relationship_type, target_id)
            .unwrap_or(false)
    }

    /// The feed `region-<type>` (`region-country`, ...), else the feed
    /// `region`; `None` when neither is fed.
    fn try_check_geographic(
        &self,
        region_type: crate::RegionType,
        region_id: &str,
    ) -> Option<bool> {
        let typed = format!("region-{}", crate::trait_impls::region_key(region_type));
        self.matches_feed(&typed, Some(region_id))
            .or_else(|| self.matches_feed("region", Some(region_id)))
    }

    /// The feed `relationship-<type>` (`relationship-spouse`, ...), else the
    /// feed `relationship`; `None` when neither is fed.
    fn try_check_relationship(
        &self,
        relationship_type: crate::RelationshipType,
        target_id: Option<&str>,
    ) -> Option<bool> {
        let typed = format!(
            "relationship-{}",
            crate::trait_impls::relationship_key(relationship_type)
        );
        self.matches_feed(&typed, target_id)
            .or_else(|| self.matches_feed("relationship", target_id))
    }

    fn get_residency_months(&self) -> Option<u32> {
        // A directly stored residency_months feed wins.
        if self.feed("residency_months").is_some() {
            return self.feed_u32("residency_months");
        }
        // Otherwise whole calendar months from residency_start (ISO 8601) to
        // the clock's date (Civil Code style corresponding-day counting,
        // see `period::months::whole_months_between`).
        let start = self
            .feed("residency_start")
            .and_then(|v| v.as_string())
            .and_then(|s| s.parse::<chrono::NaiveDate>().ok())?;
        let months = crate::period::months::whole_months_between(start, self.clock.today()).ok()?;
        u32::try_from(months.max(0)).ok()
    }

    fn get_duration(&self, unit: crate::DurationUnit) -> Option<u32> {
        let key = format!("duration_{unit:?}").to_lowercase();
        self.feed_u32(&key)
    }
}

/// Helper function to get current timestamp
fn current_timestamp() -> u64 {
    crate::clock::unix_seconds_u64(&crate::clock::SystemClock)
}

/// Pure-Rust recursive-descent arithmetic formula evaluator (bounded in
/// length, nesting and magnitude; see the module documentation).
pub(crate) mod formula_eval;

/// Oracle request for fetching data
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OracleRequest {
    /// Request ID
    pub id: String,
    /// Data source
    pub source: OracleSource,
    /// Query parameters
    pub params: HashMap<String, String>,
    /// Callback contract address (if on-chain)
    pub callback_address: Option<String>,
    /// Request timestamp
    pub timestamp: u64,
}

impl OracleRequest {
    /// Create a new oracle request, timestamped by the system clock (see
    /// [`OracleRequest::new_at`]).
    pub fn new(id: String, source: OracleSource) -> Self {
        Self::new_at(id, source, current_timestamp())
    }

    /// Create a new oracle request made at `timestamp` (Unix seconds).
    pub fn new_at(id: String, source: OracleSource, timestamp: u64) -> Self {
        Self {
            id,
            source,
            params: HashMap::new(),
            callback_address: None,
            timestamp,
        }
    }

    /// Add a parameter to the request
    pub fn with_param(mut self, key: String, value: String) -> Self {
        self.params.insert(key, value);
        self
    }

    /// Set callback address
    pub fn with_callback(mut self, address: String) -> Self {
        self.callback_address = Some(address);
        self
    }
}

/// Oracle response with data
#[derive(Debug, Clone)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct OracleResponse {
    /// Request ID this responds to
    pub request_id: String,
    /// Response value
    pub value: OracleValue,
    /// Confidence score
    pub confidence: f64,
    /// Response timestamp
    pub timestamp: u64,
}

impl OracleResponse {
    /// Create a new oracle response, timestamped by the system clock (see
    /// [`OracleResponse::new_at`]).
    pub fn new(request_id: String, value: OracleValue, confidence: f64) -> Self {
        Self::new_at(request_id, value, confidence, current_timestamp())
    }

    /// Create a new oracle response given at `timestamp` (Unix seconds).
    pub fn new_at(request_id: String, value: OracleValue, confidence: f64, timestamp: u64) -> Self {
        Self {
            request_id,
            value,
            confidence,
            timestamp,
        }
    }
}

/// Oracle errors
#[derive(Debug, Clone, thiserror::Error)]
pub enum OracleError {
    #[error("Feed not found: {0}")]
    FeedNotFound(String),

    #[error("Invalid value type: expected {expected}, got {actual}")]
    InvalidValueType { expected: String, actual: String },

    #[error("Stale data: {0}")]
    StaleData(String),

    #[error("Oracle unavailable: {0}")]
    OracleUnavailable(String),

    #[error("Request failed: {0}")]
    RequestFailed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_oracle_value_conversions() {
        let bool_val = OracleValue::Bool(true);
        assert_eq!(bool_val.as_bool(), Some(true));
        assert_eq!(bool_val.as_integer(), None);

        let int_val = OracleValue::Integer(42);
        assert_eq!(int_val.as_integer(), Some(42));
        assert_eq!(int_val.as_float(), Some(42.0));
    }

    #[test]
    fn test_oracle_registry() {
        let mut registry = OracleRegistry::new();

        registry.register_feed(
            "test-feed",
            OracleSource::Chainlink,
            OracleValue::Integer(100),
        );

        assert_eq!(registry.feed_count(), 1);

        let value = registry.get_value("test-feed").unwrap();
        assert_eq!(value.as_integer(), Some(100));
    }

    #[test]
    fn test_feed_update() {
        let mut registry = OracleRegistry::new();

        registry.register_feed("price-feed", OracleSource::Api3, OracleValue::Float(1.5));

        registry
            .update_feed("price-feed", OracleValue::Float(2.0))
            .unwrap();

        let value = registry.get_value("price-feed").unwrap();
        assert_eq!(value.as_float(), Some(2.0));
    }

    #[test]
    fn test_oracle_context() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "entity-123-age",
            OracleSource::GovernmentDb,
            OracleValue::Integer(30),
        );

        let context = OracleContext::new("entity-123", registry);

        assert_eq!(context.get_age(), Some(30));
    }

    #[test]
    fn test_stale_detection() {
        // Review finding: staleness read the wall clock; it now takes the
        // time, so a fixed clock drives it.
        let mut feed = OracleFeed::new_at(
            "test".to_string(),
            OracleSource::HttpApi,
            OracleValue::Integer(1),
            1_700_000_000,
        );
        feed.update_frequency = 60; // 1 minute
        assert!(!feed.is_stale_at(1_700_000_120));
        assert!(feed.is_stale_at(1_700_000_121));
        assert_eq!(feed.age_seconds_at(1_700_000_200), 200);
        assert_eq!(feed.age_seconds_at(1_600_000_000), 0);
        feed.update_at(OracleValue::Integer(2), 1_700_000_200);
        assert!(!feed.is_stale_at(1_700_000_300));

        let mut registry = OracleRegistry::new();
        registry.register_feed("f", OracleSource::HttpApi, OracleValue::Integer(1));
        registry
            .update_feed_at("f", OracleValue::Integer(3), 1_700_000_000)
            .unwrap();
        assert!(registry.stale_feeds_at(1_700_000_000 + 7200).is_empty());
        assert_eq!(registry.stale_feeds_at(1_700_000_000 + 7201), vec!["f"]);
        let clock = crate::clock::FixedClock::from_unix_seconds(1_700_000_000 + 7201).unwrap();
        let context = OracleContext::new("e", registry).with_clock(std::sync::Arc::new(clock));
        assert_eq!(context.stale_feeds(), vec!["f"]);
        assert_eq!(
            OracleRequest::new_at("r".into(), OracleSource::HttpApi, 5).timestamp,
            5
        );
        assert_eq!(
            OracleResponse::new_at("r".into(), OracleValue::Integer(1), 1.0, 6).timestamp,
            6
        );
    }

    #[test]
    fn test_feeds_by_source() {
        let mut registry = OracleRegistry::new();

        registry.register_feed("feed1", OracleSource::Chainlink, OracleValue::Integer(1));
        registry.register_feed("feed2", OracleSource::Api3, OracleValue::Integer(2));
        registry.register_feed("feed3", OracleSource::Chainlink, OracleValue::Integer(3));

        let chainlink_feeds = registry.feeds_by_source(OracleSource::Chainlink);
        assert_eq!(chainlink_feeds.len(), 2);
    }

    #[test]
    fn test_oracle_request() {
        let request = OracleRequest::new("req-1".to_string(), OracleSource::HttpApi)
            .with_param("entity_id".to_string(), "123".to_string())
            .with_callback("0xabc".to_string());

        assert_eq!(request.params.get("entity_id").unwrap(), "123");
        assert_eq!(request.callback_address.unwrap(), "0xabc");
    }

    #[test]
    fn test_oracle_response() {
        let response = OracleResponse::new("req-1".to_string(), OracleValue::Bool(true), 0.95);

        assert_eq!(response.request_id, "req-1");
        assert_eq!(response.confidence, 0.95);
    }

    #[test]
    fn test_source_display() {
        assert_eq!(OracleSource::Chainlink.to_string(), "Chainlink");
        assert_eq!(
            OracleSource::GovernmentDb.to_string(),
            "Government Database"
        );
    }

    #[test]
    fn test_get_percentage_found() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "entity-1-ownership",
            OracleSource::InternalDb,
            OracleValue::Integer(30),
        );
        let context = OracleContext::new("entity-1", registry);
        assert_eq!(context.get_percentage("ownership"), Some(30));
    }

    #[test]
    fn test_get_percentage_not_found() {
        let registry = OracleRegistry::new();
        let context = OracleContext::new("entity-1", registry);
        assert_eq!(context.get_percentage("ownership"), None);
    }

    #[test]
    fn test_get_current_date_comes_from_the_clock() {
        let registry = OracleRegistry::new();
        let clock = crate::clock::FixedClock::from_unix_seconds(1_700_000_000).unwrap();
        let context =
            OracleContext::new("entity-1", registry).with_clock(std::sync::Arc::new(clock));
        // 1_700_000_000 s after the epoch is 2023-11-14T22:13:20Z.
        assert_eq!(
            context.get_current_date(),
            chrono::NaiveDate::from_ymd_opt(2023, 11, 14)
        );
        assert_eq!(context.get_current_timestamp(), Some(1_700_000_000));
    }

    #[test]
    fn residency_from_start_counts_whole_months_on_the_clock() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "e-residency_start",
            OracleSource::GovernmentDb,
            OracleValue::String("2024-01-31".to_string()),
        );
        let at = |y, m, d| {
            let date = chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
            std::sync::Arc::new(crate::clock::FixedClock::new(
                date.and_hms_opt(12, 0, 0).unwrap().and_utc(),
            ))
        };
        // 31 Jan -> 29 Feb 2024 is not yet a whole month (the corresponding
        // day of February is clamped to the 29th, so it is reached on the
        // 29th); a month-number difference would claim 1.
        let ctx = OracleContext::new("e", registry).with_clock(at(2024, 2, 28));
        assert_eq!(ctx.get_residency_months(), Some(0));
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "e-residency_start",
            OracleSource::GovernmentDb,
            OracleValue::String("2024-01-31".to_string()),
        );
        let ctx = OracleContext::new("e", registry).with_clock(at(2025, 1, 30));
        assert_eq!(ctx.get_residency_months(), Some(11));
    }

    #[test]
    fn out_of_range_numbers_are_unknown() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "e-residency_months",
            OracleSource::GovernmentDb,
            OracleValue::Integer(-3),
        );
        registry.register_feed(
            "e-share",
            OracleSource::GovernmentDb,
            OracleValue::Integer(i64::from(u32::MAX) + 1),
        );
        registry.register_feed(
            "e-relationship",
            OracleSource::GovernmentDb,
            OracleValue::Bool(false),
        );
        let ctx = OracleContext::new("e", registry);
        assert_eq!(ctx.get_residency_months(), None);
        assert_eq!(ctx.get_percentage("share"), None);
        assert!(!ctx.check_relationship(crate::RelationshipType::Spouse, None));
        // A boolean feed does not name a target.
        assert!(!ctx.check_relationship(crate::RelationshipType::Spouse, Some("x")));
    }

    #[test]
    fn geographic_condition_evaluates_through_feeds() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "e-region-postal_code",
            OracleSource::GovernmentDb,
            OracleValue::String("100-0001".to_string()),
        );
        let ctx = OracleContext::new("e", registry);
        let c = crate::Condition::Geographic {
            region_type: crate::RegionType::PostalCode,
            region_id: "100-0001".to_string(),
        };
        assert_eq!(c.evaluate(&ctx), Ok(true));
        let c = crate::Condition::Geographic {
            region_type: crate::RegionType::PostalCode,
            region_id: "100-0002".to_string(),
        };
        assert_eq!(c.evaluate(&ctx), Ok(false));
    }

    #[test]
    fn test_get_residency_months_from_stored_value() {
        let mut registry = OracleRegistry::new();
        registry.register_feed(
            "entity-1-residency_months",
            OracleSource::GovernmentDb,
            OracleValue::Integer(24),
        );
        let context = OracleContext::new("entity-1", registry);
        assert_eq!(context.get_residency_months(), Some(24));
    }

    #[test]
    fn test_evaluate_formula_basic_arithmetic() {
        let registry = OracleRegistry::new();
        let context = OracleContext::new("entity-1", registry);
        assert_eq!(context.evaluate_formula("2 + 3 * 4"), Some(14.0));
    }

    #[test]
    fn test_evaluate_formula_precedence_with_parens() {
        let registry = OracleRegistry::new();
        let context = OracleContext::new("entity-1", registry);
        assert_eq!(context.evaluate_formula("(2 + 3) * 4"), Some(20.0));
    }

    #[test]
    fn test_evaluate_formula_division_by_zero() {
        // Test the underlying evaluator directly for error detail
        let resolver = |_: &str| -> Option<f64> { None };
        let result = super::formula_eval::eval("5 / 0", &resolver);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().contains("division by zero"),
            "Expected 'division by zero' error"
        );
    }

    #[test]
    fn test_evaluate_formula_unknown_variable() {
        let resolver = |_: &str| -> Option<f64> { None };
        let result = super::formula_eval::eval("x + 1", &resolver);
        assert!(result.is_err());
        assert!(
            result.unwrap_err().contains("unknown variable"),
            "Expected 'unknown variable' error"
        );
    }

    #[test]
    fn feeds_geographic_from_feed() {
        let mut r = OracleRegistry::new();
        r.register_feed(
            "e1-region-country",
            OracleSource::GovernmentDb,
            OracleValue::String("JP".into()),
        );
        let ctx = OracleContext::new("e1", r);
        assert!(ctx.check_geographic(crate::RegionType::Country, "JP"));
        assert!(!ctx.check_geographic(crate::RegionType::Country, "US"));
        assert!(!ctx.check_geographic(crate::RegionType::City, "JP"));
    }

    #[test]
    fn feeds_relationship_and_duration_from_feed() {
        let mut r = OracleRegistry::new();
        r.register_feed(
            "e1-relationship-spouse",
            OracleSource::GovernmentDb,
            OracleValue::String("p2".into()),
        );
        r.register_feed(
            "e1-duration_months",
            OracleSource::InternalDb,
            OracleValue::Integer(14),
        );
        let ctx = OracleContext::new("e1", r);
        assert!(ctx.check_relationship(crate::RelationshipType::Spouse, Some("p2")));
        assert!(ctx.check_relationship(crate::RelationshipType::Spouse, None));
        assert!(!ctx.check_relationship(crate::RelationshipType::Spouse, Some("p3")));
        assert!(!ctx.check_relationship(crate::RelationshipType::Employment, None));
        assert_eq!(ctx.get_duration(crate::DurationUnit::Months), Some(14));
        assert_eq!(ctx.get_duration(crate::DurationUnit::Days), None);
    }

    #[test]
    fn feeds_negative_age_is_not_fabricated() {
        let mut r = OracleRegistry::new();
        r.register_feed(
            "e1-age",
            OracleSource::GovernmentDb,
            OracleValue::Integer(-1),
        );
        r.register_feed(
            "e1-income",
            OracleSource::GovernmentDb,
            OracleValue::Integer(-5),
        );
        let ctx = OracleContext::new("e1", r);
        assert_eq!(ctx.get_age(), None);
        assert_eq!(ctx.get_income(), None);
    }
}
