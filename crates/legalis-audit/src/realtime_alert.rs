//! Real-time alerting system for audit trail monitoring.
//!
//! [`AlertManager`] evaluates rules over audit records and throttles the
//! alerts they raise. [`AlertManager::evaluate`] only returns the alerts;
//! [`AlertManager::evaluate_and_dispatch`] also delivers them to the channels
//! of each rule through an [`AlertDispatcher`] and reports the outcome for
//! every channel. Rules run when one of the two is called; nothing runs in
//! the background.

mod dispatch;

pub use dispatch::{AlertDelivery, AlertDispatcher, AlertEmailSettings, AlertReport};

use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Duration, Timelike, Utc};
use legalis_core::clock::{Clock, SystemClock};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};
use uuid::Uuid;

/// Configuration for real-time alerting.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertConfig {
    /// Enable alert throttling
    pub enable_throttling: bool,
    /// Throttle window in seconds
    pub throttle_window_seconds: u64,
    /// Maximum alerts per window
    pub max_alerts_per_window: usize,
    /// Alert channels for rules that name none
    pub channels: Vec<AlertChannel>,
}

impl Default for AlertConfig {
    fn default() -> Self {
        Self {
            enable_throttling: true,
            throttle_window_seconds: 300, // 5 minutes
            max_alerts_per_window: 10,
            channels: vec![AlertChannel::Log],
        }
    }
}

/// Alert channel for delivery. What each one needs is described at
/// [`AlertDispatcher`]. `Debug` output shows only the origin of URLs, whose
/// paths can be secrets.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum AlertChannel {
    /// Log to system log
    Log,
    /// Email notification to an address
    Email(String),
    /// Webhook notification to a URL
    Webhook(String),
    /// Slack notification to an incoming webhook URL
    Slack(String),
    /// Custom channel, by the name it was registered with
    Custom(String),
}

impl std::fmt::Debug for AlertChannel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::delivery::url_origin_text;
        match self {
            Self::Log => f.write_str("Log"),
            Self::Email(address) => f.debug_tuple("Email").field(address).finish(),
            Self::Webhook(url) => f
                .debug_tuple("Webhook")
                .field(&url_origin_text(url))
                .finish(),
            Self::Slack(url) => f.debug_tuple("Slack").field(&url_origin_text(url)).finish(),
            Self::Custom(name) => f.debug_tuple("Custom").field(name).finish(),
        }
    }
}

/// Real-time alert.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Alert {
    /// Alert ID
    pub id: Uuid,
    /// Alert type
    pub alert_type: AlertType,
    /// Alert severity
    pub severity: AlertSeverity,
    /// Alert title
    pub title: String,
    /// Alert message
    pub message: String,
    /// Triggered timestamp
    pub triggered_at: DateTime<Utc>,
    /// Related record IDs
    pub related_records: Vec<Uuid>,
    /// Alert metadata
    pub metadata: HashMap<String, String>,
    /// Acknowledgement status
    pub acknowledged: bool,
}

/// Alert type classification.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum AlertType {
    /// Integrity violation
    IntegrityViolation,
    /// High override rate
    HighOverrideRate,
    /// Volume anomaly
    VolumeAnomaly,
    /// Unusual timing
    UnusualTiming,
    /// Compliance breach
    ComplianceBreach,
    /// Performance degradation
    PerformanceDegradation,
    /// Security incident
    SecurityIncident,
    /// Custom alert type
    Custom(String),
}

/// Alert severity level.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum AlertSeverity {
    Low,
    Medium,
    High,
    Critical,
}

/// Alert rule definition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AlertRule {
    /// Rule ID
    pub id: String,
    /// Rule name
    pub name: String,
    /// Rule enabled status
    pub enabled: bool,
    /// Alert type to generate
    pub alert_type: AlertType,
    /// Alert severity
    pub severity: AlertSeverity,
    /// Rule condition
    pub condition: RuleCondition,
    /// Channels to notify (when empty, those of [`AlertConfig::channels`])
    pub channels: Vec<AlertChannel>,
}

/// Alert rule condition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RuleCondition {
    /// Override rate exceeds threshold
    OverrideRateThreshold { threshold: f64 },
    /// Decision volume exceeds threshold: records per minute between the
    /// oldest and the newest record, over at least one minute
    VolumeThreshold { decisions_per_minute: f64 },
    /// Percentage of night-time activity
    NightActivityThreshold { percentage: f64 },
    /// Discretionary rate threshold
    DiscretionaryRateThreshold { threshold: f64 },
    /// Custom condition, evaluated by the predicate registered for its
    /// description ([`AlertManager::register_condition`])
    Custom { description: String },
}

/// Alert history type.
type AlertHistory = Arc<RwLock<Vec<(DateTime<Utc>, AlertType)>>>;

/// Decides a [`RuleCondition::Custom`].
type Predicate = Arc<dyn Fn(&[AuditRecord]) -> bool + Send + Sync>;

/// The data behind the locks stays consistent when a holder panics (every
/// change is a single push, retain or assignment), so poison is ignored.
fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(PoisonError::into_inner)
}

/// Real-time alert manager.
pub struct AlertManager {
    config: AlertConfig,
    rules: Arc<RwLock<Vec<AlertRule>>>,
    active_alerts: Arc<RwLock<Vec<Alert>>>,
    alert_history: AlertHistory,
    conditions: RwLock<HashMap<String, Predicate>>,
    clock: Arc<dyn Clock>,
}

impl AlertManager {
    /// Creates a new alert manager with default configuration.
    pub fn new() -> Self {
        Self::with_config(AlertConfig::default())
    }

    /// Creates a new alert manager with custom configuration.
    pub fn with_config(config: AlertConfig) -> Self {
        Self {
            config,
            rules: Arc::new(RwLock::new(Vec::new())),
            active_alerts: Arc::new(RwLock::new(Vec::new())),
            alert_history: Arc::new(RwLock::new(Vec::new())),
            conditions: RwLock::new(HashMap::new()),
            clock: Arc::new(SystemClock),
        }
    }

    /// Uses `clock` for alert times and throttling.
    #[must_use]
    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Evaluates every [`RuleCondition::Custom`] with this `description`
    /// with `predicate`.
    pub fn register_condition(
        &self,
        description: impl Into<String>,
        predicate: impl Fn(&[AuditRecord]) -> bool + Send + Sync + 'static,
    ) {
        write(&self.conditions).insert(description.into(), Arc::new(predicate));
    }

    /// The ids of enabled rules that can never raise an alert because no
    /// predicate is registered for their custom condition.
    pub fn unevaluable_rules(&self) -> Vec<String> {
        let conditions = read(&self.conditions);
        read(&self.rules)
            .iter()
            .filter(|rule| rule.enabled)
            .filter(|rule| {
                matches!(&rule.condition, RuleCondition::Custom { description }
                    if !conditions.contains_key(description))
            })
            .map(|rule| rule.id.clone())
            .collect()
    }

    /// Adds an alert rule.
    pub fn add_rule(&self, rule: AlertRule) {
        let mut rules = write(&self.rules);
        rules.push(rule);
    }

    /// Removes an alert rule.
    pub fn remove_rule(&self, rule_id: &str) {
        let mut rules = write(&self.rules);
        rules.retain(|r| r.id != rule_id);
    }

    /// Evaluates all rules against current audit records and returns the
    /// alerts that throttling lets through. Nothing is sent: use
    /// [`AlertManager::evaluate_and_dispatch`] for that.
    ///
    /// A rule with an unregistered custom condition raises nothing and logs
    /// a warning ([`AlertManager::unevaluable_rules`]).
    pub fn evaluate(&self, records: &[AuditRecord]) -> AuditResult<Vec<Alert>> {
        let raised = self.evaluate_rules(records)?;
        Ok(raised.into_iter().map(|(alert, _)| alert).collect())
    }

    /// Evaluates all rules and delivers every alert to the channels of its
    /// rule, or to [`AlertConfig::channels`] when the rule names none,
    /// blocking the calling thread. The report has one entry per alert with
    /// the outcome for each channel; a failed delivery does not stop the
    /// others.
    ///
    /// # Errors
    ///
    /// The errors of [`AlertManager::evaluate`]. Failed deliveries are in the
    /// reports.
    pub fn evaluate_and_dispatch(
        &self,
        records: &[AuditRecord],
        dispatcher: &AlertDispatcher,
    ) -> AuditResult<Vec<AlertReport>> {
        let raised = self.evaluate_rules(records)?;
        Ok(raised
            .into_iter()
            .map(|(alert, channels)| {
                let deliveries = dispatcher.dispatch(&alert, &channels);
                AlertReport { alert, deliveries }
            })
            .collect())
    }

    fn evaluate_rules(
        &self,
        records: &[AuditRecord],
    ) -> AuditResult<Vec<(Alert, Vec<AlertChannel>)>> {
        let rules = read(&self.rules).clone();
        let mut raised = Vec::new();
        for rule in rules.into_iter().filter(|r| r.enabled) {
            if let Some(alert) = self.evaluate_rule(&rule, records)?
                && self.should_send_alert(&alert)
            {
                self.record_alert(&alert);
                let channels = if rule.channels.is_empty() {
                    self.config.channels.clone()
                } else {
                    rule.channels
                };
                raised.push((alert, channels));
            }
        }
        let mut active = write(&self.active_alerts);
        active.extend(raised.iter().map(|(alert, _)| alert.clone()));
        let cutoff = self.clock.now() - Duration::hours(24);
        active.retain(|a| a.triggered_at >= cutoff);
        Ok(raised)
    }

    fn throttle_window(&self) -> Duration {
        i64::try_from(self.config.throttle_window_seconds)
            .ok()
            .and_then(Duration::try_seconds)
            // Longer than any history: a hundred years.
            .map_or(Duration::days(36_500), |w| w.min(Duration::days(36_500)))
    }

    /// Evaluates a single rule.
    fn evaluate_rule(
        &self,
        rule: &AlertRule,
        records: &[AuditRecord],
    ) -> AuditResult<Option<Alert>> {
        let triggered = match &rule.condition {
            RuleCondition::OverrideRateThreshold { threshold } => {
                let override_count = records
                    .iter()
                    .filter(|r| matches!(r.result, crate::DecisionResult::Overridden { .. }))
                    .count();

                let rate = if !records.is_empty() {
                    (override_count as f64 / records.len() as f64) * 100.0
                } else {
                    0.0
                };

                rate > *threshold
            }
            RuleCondition::VolumeThreshold {
                decisions_per_minute,
            } => {
                if records.len() < 2 {
                    return Ok(None);
                }

                let times = records.iter().map(|r| r.timestamp);
                let (Some(first), Some(last)) = (times.clone().min(), times.max()) else {
                    return Ok(None);
                };
                let minutes = (last - first).as_seconds_f64() / 60.0;
                let current_rate = records.len() as f64 / minutes.max(1.0);

                current_rate > *decisions_per_minute
            }
            RuleCondition::NightActivityThreshold { percentage } => {
                let night_count = records
                    .iter()
                    .filter(|r| {
                        let hour = r.timestamp.time().hour();
                        !(6..22).contains(&hour)
                    })
                    .count();

                let night_percentage = if !records.is_empty() {
                    (night_count as f64 / records.len() as f64) * 100.0
                } else {
                    0.0
                };

                night_percentage > *percentage
            }
            RuleCondition::DiscretionaryRateThreshold { threshold } => {
                let discretionary_count = records
                    .iter()
                    .filter(|r| {
                        matches!(r.result, crate::DecisionResult::RequiresDiscretion { .. })
                    })
                    .count();

                let rate = if !records.is_empty() {
                    (discretionary_count as f64 / records.len() as f64) * 100.0
                } else {
                    0.0
                };

                rate > *threshold
            }
            RuleCondition::Custom { description } => {
                let predicate = read(&self.conditions).get(description).cloned();
                match predicate {
                    Some(predicate) => predicate(records),
                    None => {
                        tracing::warn!(
                            rule = %rule.id,
                            "no predicate is registered for this rule's custom condition"
                        );
                        false
                    }
                }
            }
        };

        if triggered {
            let related_records = records.iter().map(|r| r.id).take(10).collect();

            let message = match &rule.condition {
                RuleCondition::OverrideRateThreshold { threshold } => {
                    format!("Override rate exceeded threshold of {}%", threshold)
                }
                RuleCondition::VolumeThreshold {
                    decisions_per_minute,
                } => {
                    format!(
                        "Decision volume exceeded {} decisions/minute",
                        decisions_per_minute
                    )
                }
                RuleCondition::NightActivityThreshold { percentage } => {
                    format!("Night-time activity exceeded {}% threshold", percentage)
                }
                RuleCondition::DiscretionaryRateThreshold { threshold } => {
                    format!("Discretionary rate exceeded threshold of {}%", threshold)
                }
                RuleCondition::Custom { description } => description.clone(),
            };

            Ok(Some(Alert {
                id: Uuid::new_v4(),
                alert_type: rule.alert_type.clone(),
                severity: rule.severity.clone(),
                title: rule.name.clone(),
                message,
                triggered_at: self.clock.now(),
                related_records,
                metadata: HashMap::new(),
                acknowledged: false,
            }))
        } else {
            Ok(None)
        }
    }

    /// Checks if an alert should be sent based on throttling rules.
    fn should_send_alert(&self, alert: &Alert) -> bool {
        if !self.config.enable_throttling {
            return true;
        }

        let history = read(&self.alert_history);
        let cutoff = self.clock.now() - self.throttle_window();

        let recent_count = history
            .iter()
            .filter(|(ts, alert_type)| *ts >= cutoff && *alert_type == alert.alert_type)
            .count();

        recent_count < self.config.max_alerts_per_window
    }

    /// Records an alert in history.
    fn record_alert(&self, alert: &Alert) {
        let mut history = write(&self.alert_history);
        history.push((alert.triggered_at, alert.alert_type.clone()));

        // Cleanup old history
        let cutoff = self.clock.now() - self.throttle_window().max(Duration::hours(1));
        history.retain(|(ts, _)| *ts >= cutoff);
    }

    /// Acknowledges an alert.
    pub fn acknowledge_alert(&self, alert_id: Uuid) -> AuditResult<()> {
        let mut active = write(&self.active_alerts);

        if let Some(alert) = active.iter_mut().find(|a| a.id == alert_id) {
            alert.acknowledged = true;
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(alert_id))
        }
    }

    /// Gets all active alerts.
    pub fn get_active_alerts(&self) -> Vec<Alert> {
        read(&self.active_alerts).clone()
    }

    /// Gets unacknowledged alerts.
    pub fn get_unacknowledged_alerts(&self) -> Vec<Alert> {
        read(&self.active_alerts)
            .iter()
            .filter(|a| !a.acknowledged)
            .cloned()
            .collect()
    }

    /// Clears all acknowledged alerts.
    pub fn clear_acknowledged(&self) {
        let mut active = write(&self.active_alerts);
        active.retain(|a| !a.acknowledged);
    }

    /// Returns the configuration.
    pub fn config(&self) -> &AlertConfig {
        &self.config
    }
}

impl Default for AlertManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;

    fn create_test_record(hours_ago: i64, is_override: bool) -> AuditRecord {
        let timestamp = Utc::now() - Duration::hours(hours_ago);

        let result = if is_override {
            DecisionResult::Overridden {
                original_result: Box::new(DecisionResult::Deterministic {
                    effect_applied: "approved".to_string(),
                    parameters: HashMap::new(),
                }),
                new_result: Box::new(DecisionResult::Deterministic {
                    effect_applied: "denied".to_string(),
                    parameters: HashMap::new(),
                }),
                justification: "test".to_string(),
            }
        } else {
            DecisionResult::Deterministic {
                effect_applied: "approved".to_string(),
                parameters: HashMap::new(),
            }
        };

        AuditRecord {
            id: Uuid::new_v4(),
            timestamp,
            event_type: EventType::AutomaticDecision,
            actor: Actor::System {
                component: "test".to_string(),
            },
            statute_id: "test-statute".to_string(),
            subject_id: Uuid::new_v4(),
            context: DecisionContext::default(),
            result,
            previous_hash: None,
            record_hash: String::new(),
        }
    }

    #[test]
    fn test_alert_manager_creation() {
        let manager = AlertManager::new();
        assert_eq!(manager.config().throttle_window_seconds, 300);
    }

    #[test]
    fn test_add_remove_rule() {
        let manager = AlertManager::new();

        let rule = AlertRule {
            id: "test-rule".to_string(),
            name: "Test Rule".to_string(),
            enabled: true,
            alert_type: AlertType::HighOverrideRate,
            severity: AlertSeverity::High,
            condition: RuleCondition::OverrideRateThreshold { threshold: 20.0 },
            channels: vec![AlertChannel::Log],
        };

        manager.add_rule(rule);

        let rules = manager.rules.read().expect("rwlock read poisoned");
        assert_eq!(rules.len(), 1);
        drop(rules);

        manager.remove_rule("test-rule");

        let rules = manager.rules.read().expect("rwlock read poisoned");
        assert_eq!(rules.len(), 0);
    }

    #[test]
    fn test_alert_evaluation() {
        let manager = AlertManager::new();

        let rule = AlertRule {
            id: "override-rule".to_string(),
            name: "High Override Rate".to_string(),
            enabled: true,
            alert_type: AlertType::HighOverrideRate,
            severity: AlertSeverity::High,
            condition: RuleCondition::OverrideRateThreshold { threshold: 20.0 },
            channels: vec![AlertChannel::Log],
        };

        manager.add_rule(rule);

        // Create records with high override rate
        let records: Vec<_> = (0..10).map(|i| create_test_record(i, i < 5)).collect();

        let alerts = manager.evaluate(&records).unwrap();
        assert!(!alerts.is_empty());
        assert_eq!(alerts[0].alert_type, AlertType::HighOverrideRate);
    }

    #[test]
    fn test_alert_throttling() {
        let config = AlertConfig {
            max_alerts_per_window: 2,
            ..Default::default()
        };

        let manager = AlertManager::with_config(config);

        let rule = AlertRule {
            id: "test-rule".to_string(),
            name: "Test Rule".to_string(),
            enabled: true,
            alert_type: AlertType::HighOverrideRate,
            severity: AlertSeverity::High,
            condition: RuleCondition::OverrideRateThreshold { threshold: 10.0 },
            channels: vec![AlertChannel::Log],
        };

        manager.add_rule(rule);

        let records: Vec<_> = (0..10).map(|i| create_test_record(i, true)).collect();

        // First evaluation should trigger alert
        let alerts1 = manager.evaluate(&records).unwrap();
        assert_eq!(alerts1.len(), 1);

        // Second evaluation should trigger alert
        let alerts2 = manager.evaluate(&records).unwrap();
        assert_eq!(alerts2.len(), 1);

        // Third evaluation should be throttled
        let alerts3 = manager.evaluate(&records).unwrap();
        assert_eq!(alerts3.len(), 0);
    }

    #[test]
    fn test_acknowledge_alert() {
        let manager = AlertManager::new();

        let rule = AlertRule {
            id: "test-rule".to_string(),
            name: "Test Rule".to_string(),
            enabled: true,
            alert_type: AlertType::HighOverrideRate,
            severity: AlertSeverity::High,
            condition: RuleCondition::OverrideRateThreshold { threshold: 20.0 },
            channels: vec![AlertChannel::Log],
        };

        manager.add_rule(rule);

        let records: Vec<_> = (0..10).map(|i| create_test_record(i, i < 5)).collect();

        let alerts = manager.evaluate(&records).unwrap();
        assert!(!alerts.is_empty());

        let alert_id = alerts[0].id;
        manager.acknowledge_alert(alert_id).unwrap();

        let unack = manager.get_unacknowledged_alerts();
        assert_eq!(unack.len(), 0);
    }

    #[test]
    fn test_get_active_alerts() {
        let manager = AlertManager::new();

        // Use OverrideRateThreshold instead of VolumeThreshold
        // since VolumeThreshold requires time spread between records
        let rule = AlertRule {
            id: "test-rule".to_string(),
            name: "Test Rule".to_string(),
            enabled: true,
            alert_type: AlertType::HighOverrideRate,
            severity: AlertSeverity::Medium,
            condition: RuleCondition::OverrideRateThreshold { threshold: 20.0 },
            channels: vec![AlertChannel::Log],
        };

        manager.add_rule(rule);

        // Create records with >20% override rate (50 overrides out of 100 = 50%)
        let records: Vec<_> = (0..100).map(|i| create_test_record(0, i < 50)).collect();

        manager.evaluate(&records).unwrap();

        let active = manager.get_active_alerts();
        assert!(!active.is_empty());
    }

    use crate::chain::tests::sample;
    use legalis_core::clock::FixedClock;

    fn rule(condition: RuleCondition, channels: Vec<AlertChannel>) -> AlertRule {
        AlertRule {
            id: "r".to_string(),
            name: "Rule".to_string(),
            enabled: true,
            alert_type: AlertType::VolumeAnomaly,
            severity: AlertSeverity::High,
            condition,
            channels,
        }
    }

    #[test]
    fn a_burst_within_a_minute_exceeds_the_volume_threshold() {
        let manager = AlertManager::new();
        manager.add_rule(rule(
            RuleCondition::VolumeThreshold {
                decisions_per_minute: 50.0,
            },
            vec![],
        ));
        let at = |seconds: i64| {
            let mut record = sample(1);
            record.timestamp = sample(0).timestamp + Duration::milliseconds(seconds * 100);
            record
        };
        let mut burst: Vec<_> = (0..100).map(at).collect();
        assert_eq!(manager.evaluate(&burst).unwrap().len(), 1);
        burst.reverse();
        assert_eq!(manager.evaluate(&burst).unwrap().len(), 1, "any order");
        assert!(manager.evaluate(&burst[..40]).unwrap().is_empty());
    }

    #[test]
    fn custom_conditions_need_a_registered_predicate() {
        let manager = AlertManager::new();
        let description = "more than two records".to_string();
        manager.add_rule(rule(
            RuleCondition::Custom {
                description: description.clone(),
            },
            vec![],
        ));
        let records: Vec<_> = (0..3).map(sample).collect();
        assert!(manager.evaluate(&records).unwrap().is_empty());
        assert_eq!(manager.unevaluable_rules(), ["r"]);
        manager.register_condition(description, |records| records.len() > 2);
        assert!(manager.unevaluable_rules().is_empty());
        assert_eq!(manager.evaluate(&records).unwrap().len(), 1);
        assert!(manager.evaluate(&records[..2]).unwrap().is_empty());
    }

    #[test]
    fn throttling_covers_windows_longer_than_an_hour() {
        let start = sample(0).timestamp;
        let manager = |hours: i64, history: AlertHistory| {
            let mut manager = AlertManager::with_config(AlertConfig {
                throttle_window_seconds: 3 * 3600,
                max_alerts_per_window: 1,
                ..Default::default()
            })
            .with_clock(Arc::new(FixedClock::new(start + Duration::hours(hours))));
            manager.alert_history = history;
            manager.add_rule(rule(
                RuleCondition::OverrideRateThreshold { threshold: 10.0 },
                vec![],
            ));
            manager
        };
        let records = [create_test_record(0, true)];
        let history = AlertHistory::default();
        let raised: Vec<usize> = [0, 2, 4]
            .into_iter()
            .map(|h| {
                manager(h, history.clone())
                    .evaluate(&records)
                    .unwrap()
                    .len()
            })
            .collect();
        assert_eq!(raised, [1, 0, 1]);
    }

    #[test]
    fn alerts_go_to_the_channels_of_the_rule_or_of_the_configuration() {
        let manager = AlertManager::with_config(AlertConfig {
            channels: vec![AlertChannel::Custom("default".into())],
            ..Default::default()
        });
        let condition = RuleCondition::OverrideRateThreshold { threshold: 10.0 };
        manager.add_rule(rule(condition.clone(), vec![]));
        manager.add_rule(rule(
            condition,
            vec![AlertChannel::Log, AlertChannel::Custom("missing".into())],
        ));
        let seen = Arc::new(RwLock::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let dispatcher = AlertDispatcher::new().with_custom_channel("default", move |alert| {
            write(&sink).push(alert.id);
            Ok(())
        });
        let reports = manager
            .evaluate_and_dispatch(&[create_test_record(0, true)], &dispatcher)
            .unwrap();
        assert_eq!(reports.len(), 2);
        assert!(reports[0].is_delivered());
        assert_eq!(*read(&seen), [reports[0].alert.id]);
        assert!(!reports[1].is_delivered());
        assert!(reports[1].deliveries[0].result.is_ok());
        assert!(
            reports[1].deliveries[1]
                .result
                .as_ref()
                .is_err_and(|e| e.is_not_configured())
        );
    }
}
