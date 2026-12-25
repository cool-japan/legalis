//! OpenTelemetry tracing integration for audit operations.
//!
//! - [`AuditSpan`] and [`AuditMetrics`] describe records and counters with
//!   OpenTelemetry names; they hold data and send nothing.
//! - [`TraceContext`] reads and writes the W3C `traceparent` header.
//! - `OtlpExporter` (feature `net`) sends records as spans and the counters
//!   as metrics to an OpenTelemetry collector over OTLP/HTTP with JSON.

#[cfg(feature = "net")]
mod otlp;

#[cfg(feature = "net")]
pub use otlp::{OtlpDelivery, OtlpExporter};

use crate::{AuditError, AuditRecord, AuditResult, EventType};
use std::collections::HashMap;

/// OpenTelemetry span attributes for audit records.
pub struct AuditSpan {
    attributes: HashMap<String, String>,
}

impl AuditSpan {
    /// Creates span attributes from an audit record.
    pub fn from_record(record: &AuditRecord) -> Self {
        let mut attributes = HashMap::new();

        // Core attributes
        attributes.insert("audit.record.id".to_string(), record.id.to_string());
        attributes.insert("audit.timestamp".to_string(), record.timestamp.to_rfc3339());
        attributes.insert(
            "audit.event_type".to_string(),
            format!("{:?}", record.event_type),
        );
        attributes.insert("audit.statute_id".to_string(), record.statute_id.clone());
        attributes.insert(
            "audit.subject_id".to_string(),
            record.subject_id.to_string(),
        );

        // Actor attributes
        match &record.actor {
            crate::Actor::System { component } => {
                attributes.insert("audit.actor.type".to_string(), "system".to_string());
                attributes.insert("audit.actor.component".to_string(), component.clone());
            }
            crate::Actor::User { user_id, role } => {
                attributes.insert("audit.actor.type".to_string(), "user".to_string());
                attributes.insert("audit.actor.user_id".to_string(), user_id.clone());
                attributes.insert("audit.actor.role".to_string(), role.clone());
            }
            crate::Actor::External { system_id } => {
                attributes.insert("audit.actor.type".to_string(), "external".to_string());
                attributes.insert("audit.actor.system_id".to_string(), system_id.clone());
            }
        }

        // Result attributes
        match &record.result {
            crate::DecisionResult::Deterministic { effect_applied, .. } => {
                attributes.insert("audit.result.type".to_string(), "deterministic".to_string());
                attributes.insert("audit.result.effect".to_string(), effect_applied.clone());
            }
            crate::DecisionResult::RequiresDiscretion { issue, .. } => {
                attributes.insert(
                    "audit.result.type".to_string(),
                    "requires_discretion".to_string(),
                );
                attributes.insert("audit.result.issue".to_string(), issue.clone());
            }
            crate::DecisionResult::Void { reason } => {
                attributes.insert("audit.result.type".to_string(), "void".to_string());
                attributes.insert("audit.result.reason".to_string(), reason.clone());
            }
            crate::DecisionResult::Overridden { justification, .. } => {
                attributes.insert("audit.result.type".to_string(), "overridden".to_string());
                attributes.insert(
                    "audit.result.justification".to_string(),
                    justification.clone(),
                );
            }
        }

        // Hash chain attributes
        attributes.insert("audit.record_hash".to_string(), record.record_hash.clone());
        if let Some(ref prev_hash) = record.previous_hash {
            attributes.insert("audit.previous_hash".to_string(), prev_hash.clone());
        }

        Self { attributes }
    }

    /// Gets the attributes as a HashMap.
    pub fn attributes(&self) -> &HashMap<String, String> {
        &self.attributes
    }

    /// Gets the span name for an event type.
    pub fn span_name(event_type: &EventType) -> &'static str {
        match event_type {
            EventType::AutomaticDecision => "audit.automatic_decision",
            EventType::DiscretionaryReview => "audit.discretionary_review",
            EventType::HumanOverride => "audit.human_override",
            EventType::Appeal => "audit.appeal",
            EventType::StatuteModified => "audit.statute_modified",
            EventType::SimulationRun => "audit.simulation_run",
        }
    }
}

/// Telemetry metrics for audit operations.
#[derive(Debug, Clone, Default)]
pub struct AuditMetrics {
    /// Total number of audit records created
    pub total_records: u64,
    /// Number of automatic decisions
    pub automatic_decisions: u64,
    /// Number of discretionary reviews
    pub discretionary_reviews: u64,
    /// Number of human overrides
    pub human_overrides: u64,
    /// Number of appeals
    pub appeals: u64,
    /// Number of integrity verification failures
    pub integrity_failures: u64,
    /// Number of integrity verification successes
    pub integrity_successes: u64,
}

impl AuditMetrics {
    /// Creates a new metrics instance.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records a new audit event.
    pub fn record_event(&mut self, event_type: &EventType) {
        self.total_records += 1;
        match event_type {
            EventType::AutomaticDecision => self.automatic_decisions += 1,
            EventType::DiscretionaryReview => self.discretionary_reviews += 1,
            EventType::HumanOverride => self.human_overrides += 1,
            EventType::Appeal => self.appeals += 1,
            EventType::StatuteModified | EventType::SimulationRun => {}
        }
    }

    /// Records an integrity verification result.
    pub fn record_verification(&mut self, success: bool) {
        if success {
            self.integrity_successes += 1;
        } else {
            self.integrity_failures += 1;
        }
    }

    /// Gets metric names and values for OpenTelemetry.
    pub fn to_otel_metrics(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("audit.records.total", self.total_records),
            ("audit.decisions.automatic", self.automatic_decisions),
            ("audit.decisions.discretionary", self.discretionary_reviews),
            ("audit.decisions.overrides", self.human_overrides),
            ("audit.appeals.total", self.appeals),
            ("audit.integrity.failures", self.integrity_failures),
            ("audit.integrity.successes", self.integrity_successes),
        ]
    }
}

/// Whether `text` is `len` lower-case hex digits, not all zero.
fn is_trace_id(text: &str, len: usize) -> bool {
    text.len() == len
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        && text.bytes().any(|b| b != b'0')
}

/// Trace context for distributed tracing (W3C Trace Context). The fields
/// can hold anything; [`TraceContext::is_valid`] tells whether they are ids
/// that other systems accept.
#[derive(Debug, Clone)]
pub struct TraceContext {
    /// Trace ID
    pub trace_id: String,
    /// Span ID
    pub span_id: String,
    /// Parent span ID (optional)
    pub parent_span_id: Option<String>,
    /// Trace flags
    pub trace_flags: u8,
}

impl TraceContext {
    /// Creates a trace context from checked ids.
    ///
    /// # Errors
    ///
    /// [`AuditError::InvalidRecord`] unless the trace id is 32 and the span
    /// id 16 lower-case hex digits, neither all zero.
    pub fn try_new(trace_id: &str, span_id: &str) -> AuditResult<Self> {
        let context = Self::new(trace_id.to_string(), span_id.to_string());
        if context.is_valid() {
            Ok(context)
        } else {
            Err(AuditError::InvalidRecord(
                "not a W3C trace id (32 hex digits) and span id (16 hex digits)".into(),
            ))
        }
    }

    /// A new trace with random ids, marked as sampled.
    ///
    /// # Errors
    ///
    /// The error of the random number generator.
    pub fn generate() -> AuditResult<Self> {
        use legalis_crypto::encoding::hex_encode;
        loop {
            let trace: [u8; 16] = legalis_crypto::rand::random_array()?;
            let span: [u8; 8] = legalis_crypto::rand::random_array()?;
            let mut context = Self::new(hex_encode(&trace), hex_encode(&span));
            context.trace_flags = 1;
            if context.is_valid() {
                return Ok(context);
            }
        }
    }

    /// Whether the trace, span and parent span ids are well-formed.
    #[must_use]
    pub fn is_valid(&self) -> bool {
        is_trace_id(&self.trace_id, 32)
            && is_trace_id(&self.span_id, 16)
            && self
                .parent_span_id
                .as_deref()
                .is_none_or(|id| is_trace_id(id, 16))
    }

    /// Creates a new trace context without checking the ids (see
    /// [`TraceContext::try_new`]).
    pub fn new(trace_id: String, span_id: String) -> Self {
        Self {
            trace_id,
            span_id,
            parent_span_id: None,
            trace_flags: 0,
        }
    }

    /// Sets the parent span ID.
    pub fn with_parent(mut self, parent_span_id: String) -> Self {
        self.parent_span_id = Some(parent_span_id);
        self
    }

    /// Encodes the trace context as W3C traceparent header. The result is a
    /// valid header only for a valid context ([`TraceContext::is_valid`]).
    pub fn to_traceparent(&self) -> String {
        format!(
            "00-{}-{}-{:02x}",
            self.trace_id, self.span_id, self.trace_flags
        )
    }

    /// Parses a W3C traceparent header; `None` unless it is well-formed.
    /// Of versions after `00` the known fields are read, as the
    /// specification asks for.
    pub fn from_traceparent(traceparent: &str) -> Option<Self> {
        let known = traceparent.get(..55)?;
        let rest = &traceparent[55..];
        let mut parts = known.split('-');
        let (version, trace_id, span_id, flags) =
            (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
        let hex_byte = |text: &str| {
            let lower = text.len() == 2
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            lower.then(|| u8::from_str_radix(text, 16).ok()).flatten()
        };
        let extension_ok = match hex_byte(version)? {
            0xff => false,
            0 => rest.is_empty(),
            _ => rest.is_empty() || rest.starts_with('-'),
        };
        if !extension_ok || parts.next().is_some() {
            return None;
        }
        let mut context = Self::new(trace_id.to_string(), span_id.to_string());
        context.trace_flags = hex_byte(flags)?;
        context.is_valid().then_some(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test-engine".to_string(),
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
    fn test_audit_span_from_record() {
        let record = create_test_record();
        let span = AuditSpan::from_record(&record);

        let attrs = span.attributes();
        assert!(attrs.contains_key("audit.record.id"));
        assert!(attrs.contains_key("audit.timestamp"));
        assert!(attrs.contains_key("audit.event_type"));
        assert!(attrs.contains_key("audit.statute_id"));
        assert!(attrs.contains_key("audit.subject_id"));
        assert_eq!(attrs.get("audit.actor.type"), Some(&"system".to_string()));
    }

    #[test]
    fn test_span_names() {
        assert_eq!(
            AuditSpan::span_name(&EventType::AutomaticDecision),
            "audit.automatic_decision"
        );
        assert_eq!(
            AuditSpan::span_name(&EventType::HumanOverride),
            "audit.human_override"
        );
    }

    #[test]
    fn test_audit_metrics() {
        let mut metrics = AuditMetrics::new();

        metrics.record_event(&EventType::AutomaticDecision);
        metrics.record_event(&EventType::AutomaticDecision);
        metrics.record_event(&EventType::HumanOverride);
        metrics.record_verification(true);
        metrics.record_verification(false);

        assert_eq!(metrics.total_records, 3);
        assert_eq!(metrics.automatic_decisions, 2);
        assert_eq!(metrics.human_overrides, 1);
        assert_eq!(metrics.integrity_successes, 1);
        assert_eq!(metrics.integrity_failures, 1);
    }

    #[test]
    fn test_otel_metrics() {
        let mut metrics = AuditMetrics::new();
        metrics.record_event(&EventType::AutomaticDecision);

        let otel_metrics = metrics.to_otel_metrics();
        assert!(
            otel_metrics
                .iter()
                .any(|(name, _)| *name == "audit.records.total")
        );
        assert!(
            otel_metrics
                .iter()
                .any(|(name, val)| *name == "audit.decisions.automatic" && *val == 1)
        );
    }

    #[test]
    fn test_trace_context_traceparent() {
        let ctx = TraceContext::new(
            "0af7651916cd43dd8448eb211c80319c".to_string(),
            "00f067aa0ba902b7".to_string(),
        );

        let traceparent = ctx.to_traceparent();
        assert_eq!(
            traceparent,
            "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-00"
        );
    }

    #[test]
    fn test_parse_traceparent() {
        let traceparent = "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-01";
        let ctx = TraceContext::from_traceparent(traceparent).unwrap();

        assert_eq!(ctx.trace_id, "0af7651916cd43dd8448eb211c80319c");
        assert_eq!(ctx.span_id, "00f067aa0ba902b7");
        assert_eq!(ctx.trace_flags, 1);
    }

    #[test]
    fn test_parse_invalid_traceparent() {
        assert!(TraceContext::from_traceparent("invalid").is_none());
        assert!(TraceContext::from_traceparent("01-abc-def-00").is_none());
    }

    #[test]
    fn traceparents_of_later_versions_are_read() {
        let ids = "0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7";
        let read = |text: String| TraceContext::from_traceparent(&text).is_some();
        assert!(read(format!("cc-{ids}-01")));
        assert!(read(format!("cc-{ids}-01-what-comes")));
        assert!(!read(format!("cc-{ids}-01.what")));
        assert!(!read(format!("ff-{ids}-01")));
        assert!(!read(format!("00-{ids}-01-more")));
        assert!(!read(format!("00-{ids}-0x")));
        assert!(!read(format!("+0-{ids}-01")));
    }

    #[test]
    fn generated_contexts_are_valid_and_differ() {
        let a = TraceContext::generate().unwrap();
        let b = TraceContext::generate().unwrap();
        assert!(a.is_valid());
        assert_ne!(a.trace_id, b.trace_id);
        let read = TraceContext::from_traceparent(&a.to_traceparent()).unwrap();
        assert_eq!((read.trace_id, read.span_id), (a.trace_id, a.span_id));
        assert!(TraceContext::try_new("abc", "def").is_err());
    }

    proptest::proptest! {
        /// Whatever a peer sends: no panic, and only valid ids are accepted.
        #[test]
        fn mutated_traceparents_never_yield_invalid_ids(
            at in 0usize..60,
            with in proptest::prelude::any::<char>(),
            cut in 0usize..80,
        ) {
            let text = "00-0af7651916cd43dd8448eb211c80319c-00f067aa0ba902b7-01";
            let mut chars: Vec<char> = text.chars().collect();
            if at < chars.len() {
                chars[at] = with;
            } else {
                chars.push(with);
            }
            chars.truncate(cut);
            let mutated: String = chars.into_iter().collect();
            if let Some(context) = TraceContext::from_traceparent(&mutated) {
                proptest::prop_assert!(context.is_valid());
            }
        }
    }
}
