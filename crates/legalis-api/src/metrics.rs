//! Prometheus metrics for the API.
//!
//! The metrics are process-wide statics initialised on first use
//! ([`std::sync::LazyLock`]). Each one is wrapped in [`Metric`], which never
//! panics: if a metric cannot be created (invalid name or labels) or a label
//! set does not match, the error is logged and the update is skipped, so a
//! metrics problem can never take a request handler down.

use prometheus::core::Collector;
use prometheus::{
    Encoder, HistogramOpts, HistogramVec, IntCounter, IntCounterVec, IntGauge, Registry,
    TextEncoder,
};
use std::sync::{LazyLock, Once};

/// A metric that may have failed to build. Updates on a failed metric are
/// no-ops; the failure was logged once when the metric was created.
pub struct Metric<T> {
    name: &'static str,
    inner: Option<T>,
}

impl<T> Metric<T> {
    /// Wrap the result of a prometheus constructor, logging a failure.
    fn build(name: &'static str, result: prometheus::Result<T>) -> Self {
        let inner = match result {
            Ok(metric) => Some(metric),
            Err(e) => {
                tracing::error!(metric = name, error = %e, "cannot create metric; it is disabled");
                None
            }
        };
        Self { name, inner }
    }

    // Only the tests use this so far.
    #[cfg(test)]
    /// Whether the metric was created and records updates.
    pub fn is_enabled(&self) -> bool {
        self.inner.is_some()
    }
}

impl<T: Collector + Clone + 'static> Metric<T> {
    /// Register the metric with `registry`; failures are logged.
    fn register(&self, registry: &Registry) {
        if let Some(metric) = &self.inner
            && let Err(e) = registry.register(Box::new(metric.clone()))
        {
            tracing::error!(metric = self.name, error = %e, "cannot register metric");
        }
    }
}

/// Look up a child of a metric vector, logging a label mismatch instead of
/// panicking as prometheus' own `with_label_values` does.
fn child<V, C>(
    name: &'static str,
    vec: Option<&V>,
    lookup: impl FnOnce(&V) -> prometheus::Result<C>,
) -> Metric<C> {
    let inner = vec.and_then(|v| match lookup(v) {
        Ok(child) => Some(child),
        Err(e) => {
            tracing::error!(metric = name, error = %e, "invalid metric labels; update skipped");
            None
        }
    });
    Metric { name, inner }
}

impl Metric<IntCounterVec> {
    /// The counter for `values` (one per label name).
    pub fn with_label_values(&self, values: &[&str]) -> Metric<IntCounter> {
        child(self.name, self.inner.as_ref(), |v| {
            v.get_metric_with_label_values(values)
        })
    }
}

#[cfg(test)]
use prometheus::Histogram;

// Only the tests use this so far.
#[cfg(test)]
impl Metric<HistogramVec> {
    /// The histogram for `values` (one per label name).
    pub fn with_label_values(&self, values: &[&str]) -> Metric<Histogram> {
        child(self.name, self.inner.as_ref(), |v| {
            v.get_metric_with_label_values(values)
        })
    }
}

impl Metric<IntCounter> {
    /// Increment by one.
    pub fn inc(&self) {
        if let Some(m) = &self.inner {
            m.inc();
        }
    }

    /// Increment by `v`.
    pub fn inc_by(&self, v: u64) {
        if let Some(m) = &self.inner {
            m.inc_by(v);
        }
    }

    // Only the tests use this so far.
    #[cfg(test)]
    /// Current value (0 for a disabled metric).
    pub fn get(&self) -> u64 {
        self.inner.as_ref().map_or(0, IntCounter::get)
    }
}

impl Metric<IntGauge> {
    /// Increment by one.
    pub fn inc(&self) {
        if let Some(m) = &self.inner {
            m.inc();
        }
    }

    /// Decrement by one.
    pub fn dec(&self) {
        if let Some(m) = &self.inner {
            m.dec();
        }
    }

    // Only the tests use this so far.
    #[cfg(test)]
    /// Set to `v`.
    pub fn set(&self, v: i64) {
        if let Some(m) = &self.inner {
            m.set(v);
        }
    }
}

// Only the tests use this so far.
#[cfg(test)]
impl Metric<Histogram> {
    /// Record one observation.
    pub fn observe(&self, v: f64) {
        if let Some(m) = &self.inner {
            m.observe(v);
        }
    }
}

fn counter_vec(name: &'static str, help: &str, labels: &[&str]) -> Metric<IntCounterVec> {
    Metric::build(
        name,
        IntCounterVec::new(prometheus::Opts::new(name, help), labels),
    )
}

fn histogram_vec(name: &'static str, help: &str, labels: &[&str]) -> Metric<HistogramVec> {
    Metric::build(
        name,
        HistogramVec::new(HistogramOpts::new(name, help), labels),
    )
}

fn counter(name: &'static str, help: &str) -> Metric<IntCounter> {
    Metric::build(name, IntCounter::new(name, help))
}

fn gauge(name: &'static str, help: &str) -> Metric<IntGauge> {
    Metric::build(name, IntGauge::new(name, help))
}

/// Global metrics registry.
pub static REGISTRY: LazyLock<Registry> = LazyLock::new(Registry::new);

/// Total HTTP requests counter.
pub static HTTP_REQUESTS_TOTAL: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_http_requests_total",
        "Total HTTP requests",
        &["method", "path", "status"],
    )
});

/// HTTP request duration histogram.
pub static HTTP_REQUEST_DURATION: LazyLock<Metric<HistogramVec>> = LazyLock::new(|| {
    histogram_vec(
        "legalis_http_request_duration_seconds",
        "HTTP request duration in seconds",
        &["method", "path"],
    )
});

/// Total statutes gauge.
pub static STATUTES_TOTAL: LazyLock<Metric<IntGauge>> =
    LazyLock::new(|| gauge("legalis_statutes_total", "Total number of statutes"));

/// Total verification requests counter.
pub static VERIFICATIONS_TOTAL: LazyLock<Metric<IntCounter>> =
    LazyLock::new(|| counter("legalis_verifications_total", "Total verification requests"));

/// Total simulation requests counter.
pub static SIMULATIONS_TOTAL: LazyLock<Metric<IntCounter>> =
    LazyLock::new(|| counter("legalis_simulations_total", "Total simulation requests"));

/// Statute operations counter (by operation type: create, update, delete,
/// version).
pub static STATUTE_OPERATIONS: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_statute_operations_total",
        "Total statute operations",
        &["operation"],
    )
});

/// Verification results counter (by result type: passed, failed).
pub static VERIFICATION_RESULTS: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_verification_results_total",
        "Total verification results",
        &["result"],
    )
});

/// Simulation outcome distribution (by outcome type: deterministic,
/// discretionary, void).
pub static SIMULATION_OUTCOMES: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_simulation_outcomes_total",
        "Total simulation outcomes",
        &["outcome"],
    )
});

/// Audit log entries counter (by event type).
pub static AUDIT_LOG_ENTRIES: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_audit_log_entries_total",
        "Total audit log entries",
        &["event_type"],
    )
});

/// Permission operations counter (by operation type: grant, revoke).
pub static PERMISSION_OPERATIONS: LazyLock<Metric<IntCounterVec>> = LazyLock::new(|| {
    counter_vec(
        "legalis_permission_operations_total",
        "Total permission operations",
        &["operation"],
    )
});

/// Active WebSocket connections gauge.
pub static WEBSOCKET_CONNECTIONS: LazyLock<Metric<IntGauge>> = LazyLock::new(|| {
    gauge(
        "legalis_websocket_connections",
        "Active WebSocket connections",
    )
});

/// GraphQL query duration histogram.
pub static GRAPHQL_QUERY_DURATION: LazyLock<Metric<HistogramVec>> = LazyLock::new(|| {
    histogram_vec(
        "legalis_graphql_query_duration_seconds",
        "GraphQL query duration in seconds",
        &["query_name"],
    )
});

static INIT: Once = Once::new();

/// Initialize and register all metrics.
/// This function is idempotent and safe to call multiple times.
pub fn init() {
    INIT.call_once(|| {
        let registry: &Registry = &REGISTRY;
        HTTP_REQUESTS_TOTAL.register(registry);
        HTTP_REQUEST_DURATION.register(registry);
        STATUTES_TOTAL.register(registry);
        VERIFICATIONS_TOTAL.register(registry);
        SIMULATIONS_TOTAL.register(registry);
        STATUTE_OPERATIONS.register(registry);
        VERIFICATION_RESULTS.register(registry);
        SIMULATION_OUTCOMES.register(registry);
        AUDIT_LOG_ENTRIES.register(registry);
        PERMISSION_OPERATIONS.register(registry);
        WEBSOCKET_CONNECTIONS.register(registry);
        GRAPHQL_QUERY_DURATION.register(registry);
    });
}

/// Encode metrics into Prometheus text format.
pub fn encode() -> Result<String, prometheus::Error> {
    let encoder = TextEncoder::new();
    let metric_families = REGISTRY.gather();
    let mut buffer = vec![];
    encoder.encode(&metric_families, &mut buffer)?;
    String::from_utf8(buffer)
        .map_err(|e| prometheus::Error::Msg(format!("Failed to convert metrics to UTF-8: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_metrics_build_and_are_exported_after_init() {
        init();
        init(); // idempotent
        for enabled in [
            HTTP_REQUESTS_TOTAL.is_enabled(),
            HTTP_REQUEST_DURATION.is_enabled(),
            STATUTES_TOTAL.is_enabled(),
            VERIFICATIONS_TOTAL.is_enabled(),
            SIMULATIONS_TOTAL.is_enabled(),
            STATUTE_OPERATIONS.is_enabled(),
            VERIFICATION_RESULTS.is_enabled(),
            SIMULATION_OUTCOMES.is_enabled(),
            AUDIT_LOG_ENTRIES.is_enabled(),
            PERMISSION_OPERATIONS.is_enabled(),
            WEBSOCKET_CONNECTIONS.is_enabled(),
            GRAPHQL_QUERY_DURATION.is_enabled(),
        ] {
            assert!(enabled);
        }

        STATUTES_TOTAL.set(3);
        VERIFICATIONS_TOTAL.inc();
        STATUTE_OPERATIONS.with_label_values(&["create"]).inc();
        SIMULATION_OUTCOMES.with_label_values(&["void"]).inc_by(2);
        HTTP_REQUEST_DURATION
            .with_label_values(&["GET", "/health"])
            .observe(0.01);

        let text = encode().unwrap_or_else(|e| panic!("encode: {e}"));
        assert!(text.contains("legalis_statutes_total 3"), "{text}");
        assert!(text.contains("legalis_verifications_total"), "{text}");
        assert!(
            text.contains("legalis_statute_operations_total{operation=\"create\"}"),
            "{text}"
        );
        assert!(
            text.contains("legalis_simulation_outcomes_total{outcome=\"void\"} 2"),
            "{text}"
        );
        assert!(
            text.contains("legalis_http_request_duration_seconds_count"),
            "{text}"
        );
    }

    #[test]
    fn invalid_metric_is_disabled_instead_of_panicking() {
        let broken = counter("not a valid name!", "help");
        assert!(!broken.is_enabled());
        broken.inc();
        broken.inc_by(5);
        assert_eq!(broken.get(), 0);

        let broken_vec = counter_vec("also invalid-", "help", &["l"]);
        assert!(!broken_vec.is_enabled());
        broken_vec.with_label_values(&["x"]).inc();
    }

    #[test]
    fn label_count_mismatch_is_skipped_instead_of_panicking() {
        let vec = counter_vec("legalis_test_label_mismatch_total", "help", &["a"]);
        assert!(vec.is_enabled());
        let child = vec.with_label_values(&["x", "y"]);
        assert!(!child.is_enabled());
        child.inc();
        let ok = vec.with_label_values(&["x"]);
        ok.inc();
        assert_eq!(ok.get(), 1);
    }
}
