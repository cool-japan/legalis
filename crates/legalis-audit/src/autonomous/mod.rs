//! Autonomous compliance (v0.3.3).
//!
//! This module turns the audit trail from something that is *inspected* into
//! something that *governs itself*. It implements a closed-loop compliance
//! controller built entirely from pure-Rust, statistically-grounded components
//! that reuse the crate's existing record, integrity, and quantum primitives —
//! no external service is involved.
//!
//! The loop has five cooperating parts, each usable independently:
//!
//! 1. [`monitor`] — **self-monitoring**: a [`ComplianceMonitor`] evaluates
//!    declarative [`Invariant`]s over derived [`MonitorMetrics`] and raises
//!    [`MonitorFinding`]s.
//! 2. [`predictive`] — **predictive compliance**: a [`ComplianceForecaster`]
//!    fits trend lines to historical compliance rates and forecasts when a rate
//!    will breach its threshold ([`DriftForecast`]).
//! 3. [`policy`] — **adaptive audit policies**: an [`AdaptiveAuditPolicy`]
//!    raises sampling and tightens thresholds under elevated [`RiskLevel`], and
//!    relaxes them as risk subsides — each move recorded as a
//!    [`PolicyAdjustment`].
//! 4. [`remediation`] — **auto-remediation**: a [`RemediationEngine`] maps
//!    findings to [`RemediationAction`]s via [`RemediationRule`]s under a strict
//!    dry-run/apply model, emitting a hash-chained [`RemediationRecord`].
//! 5. [`attestation`] — **continuous compliance attestation**: an
//!    [`AttestationEngine`] emits hash-chained and, when configured, signed
//!    [`ComplianceAttestation`]s pinning the exact records covered by each
//!    window.
//!
//! [`AutonomousComplianceEngine`] wires all five together into a single
//! [`run`](AutonomousComplianceEngine::run) call that observes a record set,
//! assesses risk, adapts policy, plans/applies remediation, and attests — and
//! returns one [`AutonomousCycleReport`] documenting everything it did.

pub mod attestation;
pub mod monitor;
pub mod policy;
pub mod predictive;
pub mod remediation;
pub mod signed;

#[allow(deprecated)]
pub use attestation::verify_attestation_chain;
pub use attestation::{
    AttestationCheck, AttestationEngine, AttestationSignature, AttestationVerdict, CheckOutcome,
    ComplianceAttestation, coverage_digest, verify_attestation_chain_with_keys,
};
pub use monitor::{
    Comparator, ComplianceMonitor, Invariant, MonitorFinding, MonitorMetrics, MonitorReport,
    MonitorSeverity, MonitoredMetric,
};
pub use policy::{
    AdaptiveAuditPolicy, AdaptivePolicyConfig, PolicyAdjustment, RiskAssessment, RiskLevel,
    ThresholdKnob,
};
pub use predictive::{
    ComplianceForecaster, DriftConfig, DriftDirection, DriftForecast, DriftReport, TrendFit,
};
pub use remediation::{
    ActionOutcome, ActionStatus, ExecutionMode, RecordingExecutor, RemediationAction,
    RemediationEngine, RemediationExecutor, RemediationKind, RemediationRecord, RemediationRule,
    RuleTrigger, verify_remediation_chain,
};
pub use signed::{SignedAttestation, verify_signed_attestation_chain};

use crate::response::{Delivery, Notifier, TicketClient};
use crate::{AuditRecord, AuditResult};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// Configuration for the closed-loop [`AutonomousComplianceEngine`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomousConfig {
    /// Trailing window the monitor / attestation operate over.
    pub observation_window: Duration,
    /// Whether to actually apply remediations (otherwise dry-run only).
    pub apply_remediation: bool,
    /// Whether to produce an attestation each cycle.
    pub attest: bool,
    /// Whether to run the drift forecaster each cycle.
    pub forecast: bool,
}

impl Default for AutonomousConfig {
    fn default() -> Self {
        Self {
            observation_window: Duration::days(7),
            apply_remediation: false,
            attest: true,
            forecast: true,
        }
    }
}

/// The full record of one autonomous compliance cycle.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AutonomousCycleReport {
    /// The monitoring pass outcome.
    pub monitor_report: MonitorReport,
    /// The forecast, when enabled.
    pub drift_report: Option<DriftReport>,
    /// The risk assessment that drove policy adaptation.
    pub risk: RiskAssessment,
    /// The policy adjustment applied this cycle.
    pub policy_adjustment: PolicyAdjustment,
    /// The remediation record produced this cycle.
    pub remediation: RemediationRecord,
    /// The attestation produced, when enabled.
    pub attestation: Option<ComplianceAttestation>,
    /// When the cycle ran.
    pub generated_at: DateTime<Utc>,
}

impl AutonomousCycleReport {
    /// `true` when monitoring found no violations this cycle.
    pub fn is_healthy(&self) -> bool {
        self.monitor_report.is_healthy()
    }
}

/// A self-governing compliance controller.
///
/// Owns the monitor, forecaster, adaptive policy, remediation engine, and
/// attestation engine. Each [`run`](Self::run) consumes one attestation leaf
/// when signed attestation is enabled (size the attestation key accordingly).
pub struct AutonomousComplianceEngine {
    config: AutonomousConfig,
    monitor: ComplianceMonitor,
    forecaster: ComplianceForecaster,
    policy: AdaptiveAuditPolicy,
    remediation: RemediationEngine,
    attestation: AttestationEngine,
    notifier: Option<Box<dyn Notifier>>,
    tickets: Option<Box<dyn TicketClient>>,
}

impl AutonomousComplianceEngine {
    /// Builds a controller with the default monitor/forecaster/policy/
    /// remediation/attestation stack and the supplied config.
    pub fn new(config: AutonomousConfig) -> Self {
        let remediation = if config.apply_remediation {
            RemediationEngine::with_defaults().with_mode(ExecutionMode::Apply)
        } else {
            RemediationEngine::with_defaults()
        };
        Self {
            monitor: ComplianceMonitor::with_defaults(),
            forecaster: ComplianceForecaster::new(),
            policy: AdaptiveAuditPolicy::with_defaults(),
            remediation,
            attestation: AttestationEngine::with_defaults(),
            config,
            notifier: None,
            tickets: None,
        }
    }

    /// Builds a controller with default configuration.
    pub fn with_defaults() -> Self {
        Self::new(AutonomousConfig::default())
    }

    /// Replaces the monitor (builder style).
    pub fn with_monitor(mut self, monitor: ComplianceMonitor) -> Self {
        self.monitor = monitor;
        self
    }

    /// Replaces the adaptive policy (builder style).
    pub fn with_policy(mut self, policy: AdaptiveAuditPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Replaces the remediation engine (builder style).
    pub fn with_remediation(mut self, remediation: RemediationEngine) -> Self {
        self.remediation = remediation;
        self
    }

    /// Replaces the attestation engine (builder style); use this to enable
    /// signing via [`AttestationEngine::with_signing`].
    pub fn with_attestation(mut self, attestation: AttestationEngine) -> Self {
        self.attestation = attestation;
        self
    }

    /// Sends the alerts of apply-mode remediation through `notifier`.
    /// Without one, `RaiseAlert` actions are skipped.
    pub fn with_notifier(mut self, notifier: Box<dyn Notifier>) -> Self {
        self.notifier = Some(notifier);
        self
    }

    /// Opens the tickets of apply-mode remediation with `tickets`. Without
    /// one, `OpenTicket` actions are skipped.
    pub fn with_ticket_client(mut self, tickets: Box<dyn TicketClient>) -> Self {
        self.tickets = Some(tickets);
        self
    }

    /// Read-only access to the current adaptive policy (e.g. to observe the
    /// evolving sampling rate / thresholds).
    pub fn policy(&self) -> &AdaptiveAuditPolicy {
        &self.policy
    }

    /// Runs one full autonomous cycle over `records`.
    ///
    /// Pipeline: monitor → (forecast) → assess risk → adapt policy →
    /// remediate → (attest). In apply mode the engine carries the actions out
    /// itself: thresholds and the sampling rate of its own policy are changed,
    /// an integrity check verifies the hash chain of `records`, and alerts and
    /// tickets go to the channels configured with
    /// [`Self::with_notifier`] / [`Self::with_ticket_client`]. An action it
    /// cannot carry out (quarantine, or no channel) is recorded as skipped.
    /// Supply a custom executor with [`Self::run_with_executor`].
    pub fn run(&mut self, records: &[AuditRecord]) -> AuditResult<AutonomousCycleReport> {
        self.run_cycle(records, None)
    }

    /// Like [`Self::run`] but with a caller-supplied remediation executor
    /// (consulted only when remediation is in apply mode).
    pub fn run_with_executor(
        &mut self,
        records: &[AuditRecord],
        executor: &mut dyn RemediationExecutor,
    ) -> AuditResult<AutonomousCycleReport> {
        self.run_cycle(records, Some(executor))
    }

    fn run_cycle(
        &mut self,
        records: &[AuditRecord],
        executor: Option<&mut dyn RemediationExecutor>,
    ) -> AuditResult<AutonomousCycleReport> {
        let now = Utc::now();

        // Scope to the observation window relative to the latest record.
        let scoped = scope_window(records, self.config.observation_window);

        // 1. Monitor.
        let monitor_report = self.monitor.evaluate(&scoped);

        // 2. Forecast (optional).
        let drift_report = if self.config.forecast {
            Some(self.forecaster.forecast(&scoped))
        } else {
            None
        };

        // 3. Assess risk from findings + forecasts.
        let risk = assess_risk(&monitor_report, drift_report.as_ref());

        // 4. Adapt policy.
        let policy_adjustment = self.policy.adapt(&risk);

        // 5. Remediate (dry-run or apply per config).
        let remediation = match executor {
            Some(executor) => self
                .remediation
                .remediate(&monitor_report.findings, executor),
            None => {
                let mut own = EngineExecutor {
                    policy: &mut self.policy,
                    records,
                    notifier: self.notifier.as_deref(),
                    tickets: self.tickets.as_deref(),
                };
                self.remediation
                    .remediate(&monitor_report.findings, &mut own)
            }
        };

        // 6. Attest (optional).
        let attestation = if self.config.attest {
            let start = scoped
                .iter()
                .map(|r| r.timestamp)
                .min()
                .unwrap_or(now - self.config.observation_window);
            let end = scoped.iter().map(|r| r.timestamp).max().unwrap_or(now);
            Some(self.attestation.attest_records(&scoped, start, end)?)
        } else {
            None
        };

        Ok(AutonomousCycleReport {
            monitor_report,
            drift_report,
            risk,
            policy_adjustment,
            remediation,
            attestation,
            generated_at: now,
        })
    }
}

impl Default for AutonomousComplianceEngine {
    fn default() -> Self {
        Self::with_defaults()
    }
}

/// The executor of [`AutonomousComplianceEngine::run`].
struct EngineExecutor<'a> {
    policy: &'a mut AdaptiveAuditPolicy,
    records: &'a [AuditRecord],
    notifier: Option<&'a dyn Notifier>,
    tickets: Option<&'a dyn TicketClient>,
}

impl RemediationExecutor for EngineExecutor<'_> {
    fn execute(&mut self, action: &RemediationAction) -> Result<String, String> {
        match self.execute_outcome(action) {
            ActionOutcome::Applied(detail) => Ok(detail),
            ActionOutcome::Declined(detail) | ActionOutcome::Failed(detail) => Err(detail),
        }
    }

    fn execute_outcome(&mut self, action: &RemediationAction) -> ActionOutcome {
        match &action.kind {
            RemediationKind::TightenPolicyThreshold { metric, delta } => {
                match self.policy.tighten_threshold(*metric, *delta) {
                    Some(adjustment) => {
                        let change = adjustment.threshold_changes.get(metric.label());
                        ActionOutcome::Applied(match change {
                            Some((from, to)) => {
                                format!("threshold {} tightened {from} -> {to}", metric.label())
                            }
                            None => format!("threshold {} tightened", metric.label()),
                        })
                    }
                    None => ActionOutcome::Declined(format!(
                        "no threshold of {} can be tightened further",
                        metric.label()
                    )),
                }
            }
            RemediationKind::IncreaseSamplingRate { new_rate } => {
                match self.policy.raise_sampling_rate(*new_rate) {
                    Some(a) => ActionOutcome::Applied(format!(
                        "sampling rate raised {} -> {}",
                        a.previous_sampling_rate, a.new_sampling_rate
                    )),
                    None => ActionOutcome::Declined(format!(
                        "the sampling rate is already at least {new_rate}"
                    )),
                }
            }
            RemediationKind::TriggerIntegrityCheck => {
                // The action is the check; its verdict is in the detail.
                ActionOutcome::Applied(match crate::chain::verify_chain(self.records) {
                    Ok(_) => format!(
                        "integrity check of {} records: hash chain verified",
                        self.records.len()
                    ),
                    Err(e) => format!("integrity check FAILED: {e}"),
                })
            }
            RemediationKind::RaiseAlert { severity } => {
                let Some(notifier) = self.notifier else {
                    return ActionOutcome::Declined("no alert channel is configured".to_string());
                };
                let title = format!("Compliance alert: {}", action.invariant_id);
                match notifier.notify(notification_severity(*severity), &title, &title) {
                    Ok(Delivery::Sent) => {
                        ActionOutcome::Applied(format!("alert sent via {}", notifier.channel()))
                    }
                    Ok(Delivery::Skipped(why)) => ActionOutcome::Declined(why),
                    Err(e) => ActionOutcome::Failed(e.to_string()),
                }
            }
            RemediationKind::OpenTicket { subject } => {
                let Some(tickets) = self.tickets else {
                    return ActionOutcome::Declined("no ticket client is configured".to_string());
                };
                let body = format!(
                    "Invariant '{}' was violated (finding {}).",
                    action.invariant_id, action.finding_id
                );
                match tickets.open_ticket(subject, &body) {
                    Ok(id) => ActionOutcome::Applied(format!("ticket {id} opened")),
                    Err(e) => ActionOutcome::Failed(e.to_string()),
                }
            }
            RemediationKind::Quarantine { scope } => ActionOutcome::Declined(format!(
                "quarantine of '{scope}' needs an executor of your own"
            )),
            RemediationKind::NoOp => ActionOutcome::Declined("nothing to do".to_string()),
        }
    }
}

fn notification_severity(severity: MonitorSeverity) -> crate::notifications::Severity {
    use crate::notifications::Severity;
    match severity {
        MonitorSeverity::Info => Severity::Low,
        MonitorSeverity::Warning => Severity::Medium,
        MonitorSeverity::Critical => Severity::Critical,
    }
}

/// Scopes records to the trailing `window` relative to the latest timestamp.
fn scope_window(records: &[AuditRecord], window: Duration) -> Vec<AuditRecord> {
    if records.is_empty() {
        return Vec::new();
    }
    let latest = records
        .iter()
        .map(|r| r.timestamp)
        .max()
        .unwrap_or_else(Utc::now);
    let cutoff = latest - window;
    records
        .iter()
        .filter(|r| r.timestamp >= cutoff)
        .cloned()
        .collect()
}

/// Derives a [`RiskAssessment`] from the monitor report and (optional) forecast.
///
/// Risk blends three signals: the *density* of findings (per invariant), the
/// peak *severity* observed, and (when forecasting) whether a breach is
/// already-or-imminently predicted.
fn assess_risk(report: &MonitorReport, drift: Option<&DriftReport>) -> RiskAssessment {
    let mut factors = std::collections::HashMap::new();

    // Finding pressure: findings relative to invariants evaluated.
    let pressure = if report.invariants_evaluated == 0 {
        0.0
    } else {
        (report.findings.len() as f64 / report.invariants_evaluated as f64).clamp(0.0, 1.0)
    };
    factors.insert("finding_pressure".to_string(), pressure);

    // Peak severity weight.
    let severity_weight = match report.max_severity() {
        Some(MonitorSeverity::Critical) => 1.0,
        Some(MonitorSeverity::Warning) => 0.5,
        Some(MonitorSeverity::Info) => 0.2,
        None => 0.0,
    };
    factors.insert("severity_weight".to_string(), severity_weight);

    // Forecast pressure: any already-or-imminent breach raises risk.
    let forecast_weight = drift
        .map(|d| {
            let impending = d.impending_breaches();
            if impending.is_empty() {
                0.0
            } else if impending.iter().any(|f| f.already_breached) {
                1.0
            } else {
                0.6
            }
        })
        .unwrap_or(0.0);
    factors.insert("forecast_weight".to_string(), forecast_weight);

    // Composite: weighted toward severity and forecast.
    let mut score =
        (pressure * 0.3 + severity_weight * 0.4 + forecast_weight * 0.3).clamp(0.0, 1.0);

    // Severity floors: a single critical violation is intrinsically high risk
    // regardless of how few invariants fired, and an already-breached forecast
    // is likewise high. This prevents a lone-but-severe finding from being
    // diluted by a large invariant universe.
    match report.max_severity() {
        Some(MonitorSeverity::Critical) => score = score.max(0.6),
        Some(MonitorSeverity::Warning) => score = score.max(0.3),
        _ => {}
    }
    if forecast_weight >= 1.0 {
        score = score.max(0.6);
    }

    RiskAssessment::new(score.clamp(0.0, 1.0), factors)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap as StdHashMap;
    use uuid::Uuid;

    fn det(ts: DateTime<Utc>) -> AuditRecord {
        let mut r = AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "engine".to_string(),
            },
            "s".to_string(),
            Uuid::new_v4(),
            DecisionContext::default(),
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: StdHashMap::new(),
            },
            None,
        );
        r.timestamp = ts;
        r.relink(None);
        r
    }

    fn voided(ts: DateTime<Utc>) -> AuditRecord {
        let mut r = det(ts);
        r.result = DecisionResult::Void {
            reason: "logic error".to_string(),
        };
        r.relink(None);
        r
    }

    fn chain(records: &mut [AuditRecord]) {
        let mut prev: Option<String> = None;
        for r in records.iter_mut() {
            r.relink(prev.clone());
            prev = Some(r.record_hash.clone());
        }
    }

    #[test]
    fn test_cycle_clean_is_healthy_low_risk() {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> =
            (0..10).map(|i| det(now - Duration::hours(i))).collect();
        chain(&mut records);
        let mut engine = AutonomousComplianceEngine::with_defaults();
        let report = engine.run(&records).expect("run");
        assert!(report.is_healthy());
        assert_eq!(report.risk.level, RiskLevel::Low);
        assert!(report.attestation.is_some());
        assert_eq!(
            report.attestation.as_ref().unwrap().verdict,
            AttestationVerdict::Compliant
        );
        // Dry-run by default: remediation actions, if any, are planned not applied.
        assert_eq!(report.remediation.mode, ExecutionMode::DryRun);
    }

    #[test]
    fn test_cycle_voids_raise_risk_and_tighten_policy() {
        let now = Utc::now();
        let mut records = Vec::new();
        for i in 0..10 {
            records.push(voided(now - Duration::hours(i)));
        }
        for i in 10..14 {
            records.push(det(now - Duration::hours(i)));
        }
        chain(&mut records);

        let mut engine = AutonomousComplianceEngine::with_defaults();
        let base_rate = engine.policy().sampling_rate();
        let report = engine.run(&records).expect("run");

        assert!(!report.is_healthy());
        assert!(report.risk.level >= RiskLevel::High);
        // Policy should have tightened: sampling raised.
        assert!(engine.policy().sampling_rate() > base_rate);
        // Attestation should be non-compliant.
        assert_eq!(
            report.attestation.as_ref().unwrap().verdict,
            AttestationVerdict::NonCompliant
        );
    }

    fn voided_engine() -> (AutonomousComplianceEngine, Vec<AuditRecord>) {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> =
            (0..10).map(|i| voided(now - Duration::hours(i))).collect();
        records.reverse();
        chain(&mut records);
        let config = AutonomousConfig {
            apply_remediation: true,
            ..Default::default()
        };
        (AutonomousComplianceEngine::new(config), records)
    }

    #[test]
    fn test_apply_mode_executes_remediation() {
        let (mut engine, records) = voided_engine();
        let report = engine.run(&records).expect("run");
        assert_eq!(report.remediation.mode, ExecutionMode::Apply);
        let check = report
            .remediation
            .actions
            .iter()
            .find(|a| a.kind == RemediationKind::TriggerIntegrityCheck)
            .expect("void ceiling asks for an integrity check");
        assert_eq!(check.status, ActionStatus::Applied);
        assert!(
            check.detail.ends_with("hash chain verified"),
            "{}",
            check.detail
        );
    }

    #[test]
    fn a_recording_executor_applies_nothing() {
        let (mut engine, records) = voided_engine();
        let mut exec = RecordingExecutor::default();
        let report = engine.run_with_executor(&records, &mut exec).expect("run");
        assert!(!exec.executed.is_empty());
        assert_eq!(report.remediation.count_status(ActionStatus::Applied), 0);
        assert!(report.remediation.count_status(ActionStatus::Skipped) > 0);
    }

    fn rule(action: RemediationKind) -> RemediationEngine {
        RemediationEngine::new()
            .add_rule(RemediationRule::new(
                "r",
                "r",
                RuleTrigger::any(MonitorSeverity::Info),
                action,
            ))
            .with_mode(ExecutionMode::Apply)
    }

    fn statuses(
        engine: &mut AutonomousComplianceEngine,
        records: &[AuditRecord],
    ) -> Vec<ActionStatus> {
        engine
            .run(records)
            .expect("run")
            .remediation
            .actions
            .iter()
            .map(|a| a.status)
            .collect()
    }

    #[test]
    fn an_applied_threshold_changes_the_policy() {
        let (engine, records) = voided_engine();
        let mut engine = engine.with_remediation(rule(RemediationKind::TightenPolicyThreshold {
            metric: MonitoredMetric::OverrideRate,
            delta: 0.5,
        }));
        let report = engine.run(&records).expect("run");
        assert_eq!(report.remediation.actions[0].status, ActionStatus::Applied);
        assert_eq!(
            engine.policy().threshold(MonitoredMetric::OverrideRate),
            Some(0.1),
            "clamped at the floor"
        );
    }

    #[test]
    fn a_ticket_is_applied_only_with_a_client_that_accepts_it() {
        use crate::response::test_support::ScriptedNotifier;
        let ticket = || {
            rule(RemediationKind::OpenTicket {
                subject: "s".to_string(),
            })
        };
        let (engine, records) = voided_engine();
        let mut without = engine.with_remediation(ticket());
        assert!(
            statuses(&mut without, &records)
                .iter()
                .all(|s| *s == ActionStatus::Skipped)
        );

        let client = ScriptedNotifier::default();
        let sent = client.sent.clone();
        let mut with = voided_engine()
            .0
            .with_remediation(ticket())
            .with_ticket_client(Box::new(client));
        assert_eq!(statuses(&mut with, &records)[0], ActionStatus::Applied);
        assert_eq!(sent.lock().expect("lock")[0], "s");

        let mut failing = voided_engine()
            .0
            .with_remediation(ticket())
            .with_ticket_client(Box::new(ScriptedNotifier {
                fail: true,
                ..Default::default()
            }));
        assert!(
            statuses(&mut failing, &records)
                .iter()
                .all(|s| *s == ActionStatus::Failed)
        );
    }

    #[test]
    fn test_signed_attestation_cycle() {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> = (0..5).map(|i| det(now - Duration::hours(i))).collect();
        chain(&mut records);
        let att_engine = AttestationEngine::with_defaults()
            .with_signing(4)
            .expect("sign");
        let key = att_engine.public_key().expect("key");
        let mut engine = AutonomousComplianceEngine::with_defaults().with_attestation(att_engine);
        let report = engine.run(&records).expect("run");
        let att = report.attestation.expect("attestation");
        assert!(att.signature.is_some());
        att.verify_with_key(&key).expect("verify");
    }

    #[test]
    fn test_multiple_cycles_chain_attestations() {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> = (0..5).map(|i| det(now - Duration::hours(i))).collect();
        chain(&mut records);
        let att_engine = AttestationEngine::with_defaults()
            .with_signing(4)
            .expect("sign");
        let key = att_engine.public_key().expect("key");
        let mut engine = AutonomousComplianceEngine::with_defaults().with_attestation(att_engine);

        let r1 = engine.run(&records).expect("run1");
        let r2 = engine.run(&records).expect("run2");
        let a1 = r1.attestation.expect("a1");
        let a2 = r2.attestation.expect("a2");
        assert_eq!(
            a2.previous_hash.as_deref(),
            Some(a1.attestation_hash.as_str())
        );
        verify_attestation_chain_with_keys(&[a1, a2], &[key]).expect("chain");
    }

    #[test]
    fn test_empty_records_cycle() {
        let mut engine = AutonomousComplianceEngine::with_defaults();
        let report = engine.run(&[]).expect("run");
        assert!(report.is_healthy());
        assert_eq!(report.risk.level, RiskLevel::Low);
    }

    #[test]
    fn test_assess_risk_blends_signals() {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> =
            (0..6).map(|i| voided(now - Duration::hours(i))).collect();
        chain(&mut records);
        let monitor = ComplianceMonitor::with_defaults();
        let report = monitor.evaluate(&records);
        let risk = assess_risk(&report, None);
        assert!(risk.score > 0.0);
        assert!(risk.factors.contains_key("severity_weight"));
    }

    #[test]
    fn test_cycle_report_serializes() {
        let now = Utc::now();
        let mut records: Vec<AuditRecord> = (0..8).map(|i| det(now - Duration::hours(i))).collect();
        chain(&mut records);
        let mut engine = AutonomousComplianceEngine::with_defaults();
        let report = engine.run(&records).expect("run");
        let json = serde_json::to_string(&report).expect("serialize");
        assert!(json.contains("monitor_report"));
    }
}
