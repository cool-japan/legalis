//! Watchdog process integration for continuous monitoring.
//!
//! Health checks over figures that were really measured: host figures from a
//! [`SystemMetricsSource`], request figures from the requests your code
//! reports with [`Watchdog::record_request`]. A figure that was not measured
//! is `None`; with no figure at all there is no verdict.
//!
//! Recovery actions are carried out by a [`RecoveryHandler`] that you supply.

mod sources;

pub use sources::{ProcMetrics, RecoveryHandler, SystemMetrics, SystemMetricsSource};

use crate::{AuditError, AuditResult};
use chrono::{DateTime, Duration, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::Arc;

/// Window of the request figures, in seconds.
const REQUEST_WINDOW_SECONDS: i64 = 60;

/// Watchdog configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatchdogConfig {
    /// Health check interval in seconds
    pub check_interval_seconds: u64,
    /// Enable health checks
    pub health_check_enabled: bool,
    /// Enable automatic recovery
    pub auto_recovery: bool,
    /// Number of failures before triggering recovery
    pub failure_threshold: usize,
    /// Enable detailed metrics
    pub enable_metrics: bool,
    /// History retention window in hours
    pub history_window_hours: i64,
}

impl Default for WatchdogConfig {
    fn default() -> Self {
        Self {
            check_interval_seconds: 30,
            health_check_enabled: true,
            auto_recovery: true,
            failure_threshold: 3,
            enable_metrics: true,
            history_window_hours: 24,
        }
    }
}

/// Health status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum HealthStatus {
    Healthy,
    Degraded,
    Unhealthy,
    Critical,
    Recovering,
}

/// Component being monitored.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum MonitoredComponent {
    AuditTrail,
    Storage,
    IntegrityChecker,
    StreamingAnalyzer,
    AlertManager,
    Custom(String),
}

/// Health check result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheck {
    /// Health status
    pub status: HealthStatus,
    /// Check timestamp
    pub checked_at: DateTime<Utc>,
    /// Status message
    pub message: String,
    /// Component being checked
    pub component: MonitoredComponent,
    /// Additional metrics
    pub metrics: HealthMetrics,
}

/// Health metrics.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct HealthMetrics {
    /// CPU usage percentage (0-100)
    pub cpu_usage: Option<f64>,
    /// Memory usage in bytes
    pub memory_usage_bytes: Option<usize>,
    /// Disk usage percentage (0-100)
    pub disk_usage: Option<f64>,
    /// Request rate (requests/sec)
    pub request_rate: Option<f64>,
    /// Error rate (errors/sec)
    pub error_rate: Option<f64>,
    /// Average response time in milliseconds
    pub avg_response_time_ms: Option<f64>,
}

/// Recovery action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum RecoveryAction {
    Restart,
    ClearCache,
    ResetConnections,
    RollbackTransaction,
    NotifyAdministrator,
    Custom(String),
}

/// Recovery result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryResult {
    /// Whether recovery was successful
    pub success: bool,
    /// Actions taken
    pub actions_taken: Vec<RecoveryAction>,
    /// Recovery timestamp
    pub performed_at: DateTime<Utc>,
    /// Result message
    pub message: String,
}

/// Watchdog monitor.
pub struct Watchdog {
    config: WatchdogConfig,
    last_check: Option<DateTime<Utc>>,
    check_history: VecDeque<HealthCheck>,
    consecutive_failures: usize,
    recovery_history: Vec<RecoveryResult>,
    clock: Arc<dyn Clock>,
    metrics_source: Box<dyn SystemMetricsSource>,
    recovery_handler: Option<Box<dyn RecoveryHandler>>,
    /// Time, success and duration in milliseconds of the recent requests.
    requests: VecDeque<(DateTime<Utc>, bool, f64)>,
    /// Whether any request was ever reported.
    requests_tracked: bool,
}

impl Watchdog {
    /// Creates a new watchdog with default configuration.
    pub fn new() -> Self {
        Self::with_config(WatchdogConfig::default())
    }

    /// Creates a watchdog with custom configuration.
    pub fn with_config(config: WatchdogConfig) -> Self {
        Self {
            config,
            last_check: None,
            check_history: VecDeque::new(),
            consecutive_failures: 0,
            recovery_history: Vec::new(),
            clock: Arc::new(SystemClock),
            metrics_source: Box::new(ProcMetrics::new()),
            recovery_handler: None,
            requests: VecDeque::new(),
            requests_tracked: false,
        }
    }

    /// Takes the time from `clock`.
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Reads the host with `source` instead of [`ProcMetrics`].
    pub fn with_metrics_source(mut self, source: Box<dyn SystemMetricsSource>) -> Self {
        self.metrics_source = source;
        self
    }

    /// Carries out recovery actions with `handler`. Without one, recovery is
    /// not configured.
    pub fn with_recovery_handler(mut self, handler: Box<dyn RecoveryHandler>) -> Self {
        self.recovery_handler = Some(handler);
        self
    }

    /// Reports one request of the monitored service; the request rate, error
    /// rate and response time of the next checks cover the last minute.
    pub fn record_request(&mut self, success: bool, response_time: std::time::Duration) {
        let now = self.clock.now();
        self.requests_tracked = true;
        self.requests
            .push_back((now, success, response_time.as_secs_f64() * 1000.0));
        self.trim_requests(now);
    }

    fn trim_requests(&mut self, now: DateTime<Utc>) {
        let cutoff = now - Duration::seconds(REQUEST_WINDOW_SECONDS);
        while self.requests.front().is_some_and(|r| r.0 <= cutoff) {
            self.requests.pop_front();
        }
    }

    /// Performs a health check of `component` on the measured figures.
    ///
    /// # Errors
    ///
    /// A not-configured error when nothing was measured (metrics disabled, or
    /// neither the metrics source nor any reported request has a figure): a
    /// component nothing is known about is not healthy.
    pub fn health_check(&mut self, component: MonitoredComponent) -> AuditResult<HealthCheck> {
        let now = self.clock.now();
        self.last_check = Some(now);

        if !self.config.enable_metrics {
            return Err(AuditError::not_configured(
                "health metrics (enable_metrics is off)",
            ));
        }
        let metrics = self.collect_metrics(now);
        // Exactly the figures `determine_status` judges: memory in bytes and
        // the request rate have no limit to be held against.
        if metrics.cpu_usage.is_none()
            && metrics.disk_usage.is_none()
            && metrics.error_rate.is_none()
        {
            return Err(AuditError::not_configured(
                "health metrics (no CPU, disk or error figure to judge)",
            ));
        }

        let status = self.determine_status(&metrics);

        let message = match status {
            HealthStatus::Healthy => "All measured figures are within limits".to_string(),
            HealthStatus::Degraded => "System performance degraded".to_string(),
            HealthStatus::Unhealthy => "System health check failed".to_string(),
            HealthStatus::Critical => "Critical system failure detected".to_string(),
            HealthStatus::Recovering => "System recovering from failure".to_string(),
        };

        let mut check = HealthCheck {
            status: status.clone(),
            checked_at: now,
            message,
            component,
            metrics,
        };

        // Track failures
        match status {
            HealthStatus::Unhealthy | HealthStatus::Critical => {
                self.consecutive_failures += 1;
            }
            HealthStatus::Healthy => {
                self.consecutive_failures = 0;
            }
            _ => {}
        }

        // Auto-recovery if enabled
        if self.config.auto_recovery && self.consecutive_failures >= self.config.failure_threshold {
            match self.attempt_recovery() {
                Ok(result) if result.success => {}
                Ok(result) => check.message = format!("{}; {}", check.message, result.message),
                Err(e) => check.message = format!("{}; recovery: {e}", check.message),
            }
        }

        // Add to history
        self.check_history.push_back(check.clone());

        // Trim history
        let cutoff = crate::timespan::before(
            now,
            crate::timespan::hours(self.config.history_window_hours),
        );
        while self
            .check_history
            .front()
            .is_some_and(|c| c.checked_at < cutoff)
        {
            self.check_history.pop_front();
        }

        Ok(check)
    }

    /// Collects the measured figures.
    fn collect_metrics(&mut self, now: DateTime<Utc>) -> HealthMetrics {
        let host = self.metrics_source.sample();
        self.trim_requests(now);
        let window = REQUEST_WINDOW_SECONDS as f64;
        let count = self.requests.len();
        let failures = self.requests.iter().filter(|r| !r.1).count();
        let rate = |n: usize| self.requests_tracked.then(|| n as f64 / window);
        HealthMetrics {
            cpu_usage: host.cpu_usage,
            memory_usage_bytes: host.memory_usage_bytes,
            disk_usage: host.disk_usage,
            request_rate: rate(count),
            error_rate: rate(failures),
            avg_response_time_ms: (count > 0)
                .then(|| self.requests.iter().map(|r| r.2).sum::<f64>() / count as f64),
        }
    }

    /// Determines health status based on metrics.
    fn determine_status(&self, metrics: &HealthMetrics) -> HealthStatus {
        let mut issues = 0;

        if let Some(cpu) = metrics.cpu_usage {
            if cpu > 90.0 {
                return HealthStatus::Critical;
            } else if cpu > 75.0 {
                issues += 1;
            }
        }

        if let Some(disk) = metrics.disk_usage {
            if disk > 95.0 {
                return HealthStatus::Critical;
            } else if disk > 80.0 {
                issues += 1;
            }
        }

        if let Some(error_rate) = metrics.error_rate {
            if error_rate > 10.0 {
                return HealthStatus::Unhealthy;
            } else if error_rate > 5.0 {
                issues += 1;
            }
        }

        if issues > 0 {
            HealthStatus::Degraded
        } else {
            HealthStatus::Healthy
        }
    }

    /// Carries out the recovery actions that the number of consecutive
    /// failures calls for, with the [`RecoveryHandler`]. `actions_taken` lists
    /// only the actions that happened, `success` is true when every one did,
    /// and the failure count is reset only when actions were carried out and
    /// all succeeded. Below the failure threshold
    /// there is nothing to do.
    ///
    /// # Errors
    ///
    /// A not-configured error without a handler.
    pub fn attempt_recovery(&mut self) -> AuditResult<RecoveryResult> {
        let Some(handler) = self.recovery_handler.as_deref() else {
            return Err(AuditError::not_configured("watchdog recovery handler"));
        };
        let mut wanted = Vec::new();
        if self.consecutive_failures >= self.config.failure_threshold {
            wanted.push(RecoveryAction::ClearCache);
            wanted.push(RecoveryAction::ResetConnections);

            if self.consecutive_failures >= self.config.failure_threshold.saturating_mul(2) {
                wanted.push(RecoveryAction::NotifyAdministrator);
            }
        }

        let mut done = Vec::new();
        let mut failed = Vec::new();
        for action in wanted {
            match handler.recover(&action) {
                Ok(()) => done.push(action),
                Err(e) => failed.push(format!("{action:?}: {e}")),
            }
        }

        let success = failed.is_empty();
        let message = if !success {
            format!("Recovery failed: {}", failed.join("; "))
        } else if done.is_empty() {
            "Nothing to recover".to_string()
        } else {
            "Recovery actions executed".to_string()
        };
        let result = RecoveryResult {
            success,
            actions_taken: done,
            performed_at: self.clock.now(),
            message,
        };

        self.recovery_history.push(result.clone());
        if success && !result.actions_taken.is_empty() {
            self.consecutive_failures = 0;
        }

        Ok(result)
    }

    /// Checks if health check is due.
    pub fn is_due_for_check(&self) -> bool {
        if let Some(last) = self.last_check {
            (self.clock.now() - last).num_seconds() >= self.config.check_interval_seconds as i64
        } else {
            true
        }
    }

    /// Gets check history.
    pub fn get_check_history(&self) -> Vec<HealthCheck> {
        self.check_history.iter().cloned().collect()
    }

    /// Gets recovery history.
    pub fn get_recovery_history(&self) -> &[RecoveryResult] {
        &self.recovery_history
    }

    /// Gets current health status.
    pub fn get_current_status(&self) -> Option<HealthStatus> {
        self.check_history.back().map(|c| c.status.clone())
    }

    /// Gets consecutive failure count.
    pub fn get_consecutive_failures(&self) -> usize {
        self.consecutive_failures
    }

    /// The share of checks in the history that were healthy or degraded, in
    /// percent; NaN when nothing was checked.
    pub fn calculate_uptime(&self) -> f64 {
        if self.check_history.is_empty() {
            return f64::NAN;
        }

        let healthy_checks = self
            .check_history
            .iter()
            .filter(|c| matches!(c.status, HealthStatus::Healthy | HealthStatus::Degraded))
            .count();

        (healthy_checks as f64 / self.check_history.len() as f64) * 100.0
    }

    /// Gets the average of each figure over the checks that measured it.
    pub fn get_average_metrics(&self) -> HealthMetrics {
        let mean = |pick: &dyn Fn(&HealthMetrics) -> Option<f64>| {
            let values: Vec<f64> = self
                .check_history
                .iter()
                .filter_map(|c| pick(&c.metrics))
                .collect();
            (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
        };
        HealthMetrics {
            cpu_usage: mean(&|m| m.cpu_usage),
            memory_usage_bytes: mean(&|m| m.memory_usage_bytes.map(|v| v as f64))
                .map(|v| v as usize),
            disk_usage: mean(&|m| m.disk_usage),
            request_rate: mean(&|m| m.request_rate),
            error_rate: mean(&|m| m.error_rate),
            avg_response_time_ms: mean(&|m| m.avg_response_time_ms),
        }
    }

    /// Resets the watchdog state.
    pub fn reset(&mut self) {
        self.check_history.clear();
        self.consecutive_failures = 0;
        self.recovery_history.clear();
        self.last_check = None;
        self.requests.clear();
        self.requests_tracked = false;
    }

    /// Returns the configuration.
    pub fn config(&self) -> &WatchdogConfig {
        &self.config
    }
}

impl Default for Watchdog {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::clock::FixedClock;
    use std::sync::Mutex;

    struct Scripted(SystemMetrics);
    impl SystemMetricsSource for Scripted {
        fn sample(&self) -> SystemMetrics {
            self.0
        }
    }

    fn at() -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default()
    }

    fn watchdog(cpu: f64) -> Watchdog {
        Watchdog::new()
            .with_clock(Arc::new(FixedClock::new(at())))
            .with_metrics_source(Box::new(Scripted(SystemMetrics {
                cpu_usage: Some(cpu),
                memory_usage_bytes: Some(2048),
                disk_usage: None,
            })))
    }

    /// Fails the actions listed in `refuse`; remembers the others.
    #[derive(Default)]
    struct Handler {
        refuse: Vec<RecoveryAction>,
        done: Arc<Mutex<Vec<RecoveryAction>>>,
    }
    impl RecoveryHandler for Handler {
        fn recover(&self, action: &RecoveryAction) -> Result<(), String> {
            if self.refuse.contains(action) {
                return Err("refused".to_string());
            }
            self.done.lock().expect("lock").push(action.clone());
            Ok(())
        }
    }

    #[test]
    fn a_check_reports_what_was_measured() {
        let mut watchdog = watchdog(25.5);
        assert!(watchdog.is_due_for_check());
        let check = watchdog
            .health_check(MonitoredComponent::AuditTrail)
            .expect("check");
        assert_eq!(check.status, HealthStatus::Healthy);
        assert_eq!(check.metrics.cpu_usage, Some(25.5));
        assert_eq!(check.metrics.disk_usage, None);
        assert_eq!(check.metrics.error_rate, None);
        assert_eq!(watchdog.calculate_uptime(), 100.0);
        assert!(!watchdog.is_due_for_check());
    }

    #[test]
    fn memory_alone_is_no_verdict_and_nothing_to_recover_resets_nothing() {
        let mut memory_only =
            Watchdog::new().with_metrics_source(Box::new(Scripted(SystemMetrics {
                memory_usage_bytes: Some(1),
                ..Default::default()
            })));
        let err = memory_only
            .health_check(MonitoredComponent::Storage)
            .expect_err("nothing judged");
        assert!(err.is_not_configured(), "{err}");

        let mut two = watchdog(99.0).with_recovery_handler(Box::new(Handler::default()));
        for _ in 0..2 {
            two.health_check(MonitoredComponent::AuditTrail)
                .expect("check");
        }
        let result = two.attempt_recovery().expect("result");
        assert!(result.actions_taken.is_empty());
        assert_eq!(two.get_consecutive_failures(), 2);
    }

    #[test]
    fn nothing_measured_is_no_verdict() {
        let mut watchdog =
            Watchdog::new().with_metrics_source(Box::new(Scripted(SystemMetrics::default())));
        let err = watchdog
            .health_check(MonitoredComponent::Storage)
            .expect_err("no figures");
        assert!(err.is_not_configured(), "{err}");
        assert!(watchdog.calculate_uptime().is_nan());
    }

    #[test]
    fn request_figures_come_from_reported_requests() {
        let clock = Arc::new(FixedClock::new(at()));
        let mut watchdog = watchdog(1.0).with_clock(clock);
        for i in 0..1200 {
            watchdog.record_request(i % 2 == 0, std::time::Duration::from_millis(30));
        }
        let check = watchdog
            .health_check(MonitoredComponent::Storage)
            .expect("check");
        assert_eq!(check.metrics.request_rate, Some(20.0));
        assert_eq!(check.metrics.error_rate, Some(10.0));
        assert_eq!(check.metrics.avg_response_time_ms, Some(30.0));
        // 10 errors a second are above the degraded limit of 5.
        assert_eq!(check.status, HealthStatus::Degraded);
    }

    #[test]
    fn recovery_runs_the_handler_and_reports_failures() {
        assert!(
            Watchdog::new()
                .attempt_recovery()
                .expect_err("no handler")
                .is_not_configured()
        );
        let handler = Handler {
            refuse: vec![RecoveryAction::ResetConnections],
            ..Default::default()
        };
        let done = handler.done.clone();
        let mut failing = watchdog(99.0).with_recovery_handler(Box::new(handler));
        for _ in 0..2 {
            failing
                .health_check(MonitoredComponent::AuditTrail)
                .expect("check");
        }
        let third = failing
            .health_check(MonitoredComponent::AuditTrail)
            .expect("check");
        assert_eq!(third.status, HealthStatus::Critical);
        assert!(
            third.message.contains("Recovery failed"),
            "{}",
            third.message
        );
        let result = &failing.get_recovery_history()[0];
        assert!(!result.success);
        assert_eq!(result.actions_taken, [RecoveryAction::ClearCache]);
        assert_eq!(*done.lock().expect("lock"), [RecoveryAction::ClearCache]);
        assert_eq!(failing.get_consecutive_failures(), 3, "not recovered");

        let mut working = watchdog(99.0).with_recovery_handler(Box::new(Handler::default()));
        for _ in 0..3 {
            working
                .health_check(MonitoredComponent::AuditTrail)
                .expect("check");
        }
        assert!(working.get_recovery_history()[0].success);
        assert_eq!(working.get_consecutive_failures(), 0);
    }

    #[test]
    fn averages_cover_only_measured_figures_and_reset_clears() {
        let mut watchdog = watchdog(10.0);
        for _ in 0..3 {
            watchdog
                .health_check(MonitoredComponent::StreamingAnalyzer)
                .expect("check");
        }
        let average = watchdog.get_average_metrics();
        assert_eq!(average.cpu_usage, Some(10.0));
        assert_eq!(average.memory_usage_bytes, Some(2048));
        assert_eq!(average.disk_usage, None);
        assert_eq!(watchdog.get_check_history().len(), 3);
        assert_eq!(watchdog.get_current_status(), Some(HealthStatus::Healthy));
        watchdog.reset();
        assert!(watchdog.get_check_history().is_empty());
        assert_eq!(watchdog.get_current_status(), None);
    }
}
