//! Incident response automation for audit trail events.
//!
//! This module provides comprehensive incident response capabilities including
//! automated remediation, escalation workflows, playbooks, and incident correlation.

mod execution;

pub use execution::{
    ExecutionStatus, NotifierResponder, PlaybookExecution, ResponseError, ResponseExecutor,
    ResponseRequest,
};

use crate::{AuditError, AuditResult};
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use uuid::Uuid;

/// Incident severity.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
pub enum IncidentSeverity {
    Low,
    Medium,
    High,
    Critical,
}

/// Incident status.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum IncidentStatus {
    New,
    InProgress,
    Investigating,
    Contained,
    Resolved,
    Closed,
}

/// Incident category.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub enum IncidentCategory {
    IntegrityViolation,
    UnauthorizedAccess,
    DataBreach,
    ComplianceViolation,
    AnomalousActivity,
    SystemFailure,
    Custom(String),
}

/// Incident record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Incident {
    pub id: Uuid,
    pub severity: IncidentSeverity,
    pub status: IncidentStatus,
    pub category: IncidentCategory,
    pub title: String,
    pub description: String,
    pub triggered_at: DateTime<Utc>,
    pub related_records: Vec<Uuid>,
    pub assigned_to: Option<String>,
    pub actions_taken: Vec<ResponseAction>,
    pub metadata: HashMap<String, String>,
    pub resolved_at: Option<DateTime<Utc>>,
    pub resolution_notes: Option<String>,
}

/// Response action.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum ResponseAction {
    Alert {
        channel: String,
        sent_at: DateTime<Utc>,
    },
    Quarantine {
        resource_id: String,
        quarantined_at: DateTime<Utc>,
    },
    Escalate {
        escalated_to: String,
        escalated_at: DateTime<Utc>,
    },
    AutoRemediate {
        action: String,
        performed_at: DateTime<Utc>,
    },
    NotifyStakeholders {
        stakeholders: Vec<String>,
        notified_at: DateTime<Utc>,
    },
    CollectEvidence {
        evidence_id: String,
        collected_at: DateTime<Utc>,
    },
    BlockUser {
        user_id: String,
        blocked_at: DateTime<Utc>,
    },
    Custom {
        action: String,
        performed_at: DateTime<Utc>,
    },
}

/// Incident response playbook.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Playbook {
    pub id: String,
    pub name: String,
    pub description: String,
    pub triggers: Vec<PlaybookTrigger>,
    pub steps: Vec<PlaybookStep>,
    pub auto_execute: bool,
}

/// Playbook trigger condition.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlaybookTrigger {
    Severity(IncidentSeverity),
    Category(IncidentCategory),
    KeywordInTitle(String),
    RecordCountThreshold(usize),
}

/// Playbook step.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlaybookStep {
    pub order: usize,
    pub action_type: PlaybookActionType,
    pub description: String,
    pub required: bool,
}

/// Playbook action type.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub enum PlaybookActionType {
    Alert,
    Contain,
    Investigate,
    Remediate,
    Escalate,
    Document,
    Notify,
}

/// Escalation policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationPolicy {
    pub id: String,
    pub name: String,
    pub severity_threshold: IncidentSeverity,
    pub time_threshold_minutes: i64,
    pub escalation_chain: Vec<String>,
}

/// The next level and the time of the last attempt of one policy for one
/// incident.
type EscalationProgress = (usize, Option<DateTime<Utc>>);

/// Incident responder.
pub struct IncidentResponder {
    incidents: Vec<Incident>,
    playbooks: Vec<Playbook>,
    escalation_policies: Vec<EscalationPolicy>,
    executor: Option<Box<dyn ResponseExecutor>>,
    log: Vec<PlaybookExecution>,
    escalations: HashMap<(Uuid, String), EscalationProgress>,
}

impl IncidentResponder {
    /// Creates a new incident responder.
    pub fn new() -> Self {
        Self {
            incidents: Vec::new(),
            playbooks: Vec::new(),
            escalation_policies: Vec::new(),
            executor: None,
            log: Vec::new(),
            escalations: HashMap::new(),
        }
    }

    /// Carries out playbooks and escalations with `executor`. Without one,
    /// nothing is done: the steps are logged as
    /// [`ExecutionStatus::Planned`] and no action is recorded on incidents.
    pub fn with_executor(mut self, executor: Box<dyn ResponseExecutor>) -> Self {
        self.executor = Some(executor);
        self
    }

    /// What was planned, done and not done, oldest first.
    pub fn execution_log(&self) -> &[PlaybookExecution] {
        &self.log
    }

    /// Creates an incident.
    pub fn create_incident(
        &mut self,
        severity: IncidentSeverity,
        category: IncidentCategory,
        title: String,
        description: String,
    ) -> Uuid {
        let incident = Incident {
            id: Uuid::new_v4(),
            severity,
            status: IncidentStatus::New,
            category,
            title,
            description,
            triggered_at: Utc::now(),
            related_records: Vec::new(),
            assigned_to: None,
            actions_taken: Vec::new(),
            metadata: HashMap::new(),
            resolved_at: None,
            resolution_notes: None,
        };
        let id = incident.id;
        self.incidents.push(incident);

        // Try to auto-execute playbooks
        self.execute_playbooks(id);

        id
    }

    /// Updates incident status.
    pub fn update_status(&mut self, id: Uuid, status: IncidentStatus) -> AuditResult<()> {
        if let Some(incident) = self.incidents.iter_mut().find(|i| i.id == id) {
            incident.status = status;
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(id))
        }
    }

    /// Assigns an incident to a user.
    pub fn assign_incident(&mut self, id: Uuid, assignee: String) -> AuditResult<()> {
        if let Some(incident) = self.incidents.iter_mut().find(|i| i.id == id) {
            incident.assigned_to = Some(assignee);
            incident.status = IncidentStatus::InProgress;
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(id))
        }
    }

    /// Records an action taken on an incident.
    pub fn record_action(&mut self, id: Uuid, action: ResponseAction) -> AuditResult<()> {
        if let Some(incident) = self.incidents.iter_mut().find(|i| i.id == id) {
            incident.actions_taken.push(action);
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(id))
        }
    }

    /// Resolves an incident.
    pub fn resolve_incident(&mut self, id: Uuid, resolution_notes: String) -> AuditResult<()> {
        if let Some(incident) = self.incidents.iter_mut().find(|i| i.id == id) {
            incident.status = IncidentStatus::Resolved;
            incident.resolved_at = Some(Utc::now());
            incident.resolution_notes = Some(resolution_notes);
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(id))
        }
    }

    /// Closes an incident.
    pub fn close_incident(&mut self, id: Uuid) -> AuditResult<()> {
        if let Some(incident) = self.incidents.iter_mut().find(|i| i.id == id) {
            incident.status = IncidentStatus::Closed;
            Ok(())
        } else {
            Err(AuditError::RecordNotFound(id))
        }
    }

    /// Gets an incident by ID.
    pub fn get_incident(&self, id: Uuid) -> Option<&Incident> {
        self.incidents.iter().find(|i| i.id == id)
    }

    /// Gets all incidents with a specific status.
    pub fn get_incidents_by_status(&self, status: IncidentStatus) -> Vec<&Incident> {
        self.incidents
            .iter()
            .filter(|i| i.status == status)
            .collect()
    }

    /// Gets all open incidents.
    pub fn get_open_incidents(&self) -> Vec<&Incident> {
        self.incidents
            .iter()
            .filter(|i| !matches!(i.status, IncidentStatus::Resolved | IncidentStatus::Closed))
            .collect()
    }

    /// Gets high-severity incidents.
    pub fn get_critical_incidents(&self) -> Vec<&Incident> {
        self.incidents
            .iter()
            .filter(|i| {
                matches!(
                    i.severity,
                    IncidentSeverity::Critical | IncidentSeverity::High
                )
            })
            .collect()
    }

    /// Adds a response playbook.
    pub fn add_playbook(&mut self, playbook: Playbook) {
        self.playbooks.push(playbook);
    }

    /// Removes a playbook.
    pub fn remove_playbook(&mut self, playbook_id: &str) {
        self.playbooks.retain(|p| p.id != playbook_id);
    }

    /// Adds an escalation policy.
    pub fn add_escalation_policy(&mut self, policy: EscalationPolicy) {
        self.escalation_policies.push(policy);
    }

    /// Executes applicable playbooks for an incident, in step order. A step
    /// that is `required` and does not succeed stops its playbook.
    fn execute_playbooks(&mut self, incident_id: Uuid) {
        let Some(incident) = self.incidents.iter().find(|i| i.id == incident_id).cloned() else {
            return;
        };

        let applicable: Vec<Playbook> = self
            .playbooks
            .iter()
            .filter(|p| p.auto_execute && self.playbook_matches(&incident, p))
            .cloned()
            .collect();

        for playbook in applicable {
            let mut steps: Vec<&PlaybookStep> = playbook.steps.iter().collect();
            steps.sort_by_key(|s| s.order);
            let mut stopped = false;
            for step in steps {
                let (status, detail, action) = if stopped {
                    (
                        ExecutionStatus::NotAttempted,
                        "an earlier required step did not succeed".to_string(),
                        None,
                    )
                } else {
                    execution::attempt(
                        self.executor.as_deref(),
                        &ResponseRequest {
                            incident: &incident,
                            action_type: &step.action_type,
                            description: &step.description,
                            target: None,
                        },
                    )
                };
                stopped = stopped
                    || (step.required
                        && !matches!(status, ExecutionStatus::Done | ExecutionStatus::Planned));
                if let Some(action) = action
                    && let Err(e) = self.record_action(incident_id, action)
                {
                    tracing::error!("cannot record a response action: {e}");
                }
                self.log.push(PlaybookExecution {
                    incident_id,
                    source_id: playbook.id.clone(),
                    step: step.order,
                    action_type: step.action_type.clone(),
                    status,
                    detail,
                    at: Utc::now(),
                });
            }
        }
    }

    /// Checks if a playbook matches an incident.
    fn playbook_matches(&self, incident: &Incident, playbook: &Playbook) -> bool {
        playbook.triggers.iter().any(|trigger| match trigger {
            PlaybookTrigger::Severity(sev) => incident.severity == *sev,
            PlaybookTrigger::Category(cat) => incident.category == *cat,
            PlaybookTrigger::KeywordInTitle(keyword) => incident.title.contains(keyword),
            PlaybookTrigger::RecordCountThreshold(threshold) => {
                incident.related_records.len() >= *threshold
            }
        })
    }

    /// Checks and executes escalations for stale incidents, now.
    pub fn check_escalations(&mut self) -> Vec<Uuid> {
        self.check_escalations_at(Utc::now())
    }

    /// Escalates the open incidents that are older than a policy's time
    /// threshold, one level of its chain per threshold that passes, through
    /// the configured [`ResponseExecutor`]. Returns the incidents whose
    /// escalation was carried out. A level is not repeated once it was done or
    /// its outcome is unknown; a failed one is tried again by the next call.
    /// Without an executor nothing happens.
    pub fn check_escalations_at(&mut self, now: DateTime<Utc>) -> Vec<Uuid> {
        let mut escalated = Vec::new();
        let Some(executor) = self.executor.as_deref() else {
            return escalated;
        };

        for policy in &self.escalation_policies {
            let Some(wait) = Duration::try_minutes(policy.time_threshold_minutes) else {
                tracing::error!(policy = %policy.id, "escalation threshold out of range");
                continue;
            };
            for incident in &mut self.incidents {
                if incident.severity < policy.severity_threshold
                    || matches!(
                        incident.status,
                        IncidentStatus::Resolved | IncidentStatus::Closed
                    )
                {
                    continue;
                }
                let key = (incident.id, policy.id.clone());
                let (level, last) = self.escalations.get(&key).copied().unwrap_or((0, None));
                let Some(target) = policy.escalation_chain.get(level) else {
                    continue;
                };
                let since = last.unwrap_or(incident.triggered_at);
                if since.checked_add_signed(wait).is_none_or(|due| now <= due) {
                    continue;
                }
                let action_type = PlaybookActionType::Escalate;
                let (status, detail, action) = execution::attempt(
                    Some(executor),
                    &ResponseRequest {
                        incident,
                        action_type: &action_type,
                        description: &policy.name,
                        target: Some(target),
                    },
                );
                if let Some(action) = action {
                    incident.actions_taken.push(action);
                    escalated.push(incident.id);
                }
                if matches!(
                    status,
                    ExecutionStatus::Done | ExecutionStatus::OutcomeUnknown
                ) {
                    self.escalations.insert(key, (level + 1, Some(now)));
                }
                self.log.push(PlaybookExecution {
                    incident_id: incident.id,
                    source_id: policy.id.clone(),
                    step: level,
                    action_type,
                    status,
                    detail,
                    at: now,
                });
            }
        }

        escalated
    }

    /// Correlates similar incidents.
    pub fn correlate_incidents(&self, incident_id: Uuid) -> Vec<&Incident> {
        let incident = match self.get_incident(incident_id) {
            Some(inc) => inc,
            None => return Vec::new(),
        };

        self.incidents
            .iter()
            .filter(|i| {
                i.id != incident_id
                    && i.category == incident.category
                    && (Utc::now() - i.triggered_at).num_hours() < 24
            })
            .collect()
    }

    /// Gets incident statistics.
    pub fn get_statistics(&self) -> IncidentStatistics {
        let total = self.incidents.len();
        let open = self.get_open_incidents().len();
        let critical = self
            .incidents
            .iter()
            .filter(|i| i.severity == IncidentSeverity::Critical)
            .count();

        let avg_resolution_time = self.calculate_avg_resolution_time();

        let by_category = self.group_by_category();

        IncidentStatistics {
            total_incidents: total,
            open_incidents: open,
            critical_incidents: critical,
            avg_resolution_time_minutes: avg_resolution_time,
            incidents_by_category: by_category,
        }
    }

    /// Calculates average resolution time.
    fn calculate_avg_resolution_time(&self) -> f64 {
        let resolved: Vec<_> = self
            .incidents
            .iter()
            .filter(|i| i.resolved_at.is_some())
            .collect();

        if resolved.is_empty() {
            return 0.0;
        }

        let total_minutes: i64 = resolved
            .iter()
            .filter_map(|i| i.resolved_at.map(|at| (at - i.triggered_at).num_minutes()))
            .sum();

        total_minutes as f64 / resolved.len() as f64
    }

    /// Groups incidents by category.
    fn group_by_category(&self) -> HashMap<String, usize> {
        let mut counts = HashMap::new();
        for incident in &self.incidents {
            let category_name = format!("{:?}", incident.category);
            *counts.entry(category_name).or_insert(0) += 1;
        }
        counts
    }

    /// Returns all incidents.
    pub fn get_all_incidents(&self) -> &[Incident] {
        &self.incidents
    }
}

impl Default for IncidentResponder {
    fn default() -> Self {
        Self::new()
    }
}

/// Incident statistics.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IncidentStatistics {
    pub total_incidents: usize,
    pub open_incidents: usize,
    pub critical_incidents: usize,
    pub avg_resolution_time_minutes: f64,
    pub incidents_by_category: HashMap<String, usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_incident_responder() {
        let mut responder = IncidentResponder::new();
        let id = responder.create_incident(
            IncidentSeverity::High,
            IncidentCategory::IntegrityViolation,
            "Test".to_string(),
            "Description".to_string(),
        );

        assert_eq!(responder.get_open_incidents().len(), 1);
        responder.resolve_incident(id, "Fixed".to_string()).unwrap();
        assert_eq!(responder.get_open_incidents().len(), 0);
    }

    #[test]
    fn test_incident_assignment() {
        let mut responder = IncidentResponder::new();
        let id = responder.create_incident(
            IncidentSeverity::Medium,
            IncidentCategory::AnomalousActivity,
            "Test".to_string(),
            "Description".to_string(),
        );

        responder.assign_incident(id, "user-1".to_string()).unwrap();

        let incident = responder.get_incident(id).unwrap();
        assert_eq!(incident.assigned_to, Some("user-1".to_string()));
        assert_eq!(incident.status, IncidentStatus::InProgress);
    }

    #[test]
    fn test_incident_actions() {
        let mut responder = IncidentResponder::new();
        let id = responder.create_incident(
            IncidentSeverity::Critical,
            IncidentCategory::DataBreach,
            "Test".to_string(),
            "Description".to_string(),
        );

        let action = ResponseAction::Alert {
            channel: "slack".to_string(),
            sent_at: Utc::now(),
        };

        responder.record_action(id, action).unwrap();

        let incident = responder.get_incident(id).unwrap();
        assert!(!incident.actions_taken.is_empty());
    }

    #[test]
    fn test_playbook_execution() {
        let mut responder = IncidentResponder::new();

        let playbook = Playbook {
            id: "test-playbook".to_string(),
            name: "Test Playbook".to_string(),
            description: "Test".to_string(),
            triggers: vec![PlaybookTrigger::Severity(IncidentSeverity::Critical)],
            steps: vec![PlaybookStep {
                order: 1,
                action_type: PlaybookActionType::Alert,
                description: "Send alert".to_string(),
                required: true,
            }],
            auto_execute: true,
        };

        responder.add_playbook(playbook);

        let id = responder.create_incident(
            IncidentSeverity::Critical,
            IncidentCategory::SystemFailure,
            "Critical failure".to_string(),
            "System down".to_string(),
        );

        let incident = responder.get_incident(id).unwrap();
        assert!(incident.actions_taken.is_empty(), "nothing was sent");
        assert_eq!(responder.execution_log().len(), 1);
        assert_eq!(
            responder.execution_log()[0].status,
            ExecutionStatus::Planned
        );
    }

    fn notify_playbook() -> Playbook {
        let step = |order, action_type, required| PlaybookStep {
            order,
            action_type,
            description: "d".to_string(),
            required,
        };
        Playbook {
            id: "p".to_string(),
            name: "p".to_string(),
            description: String::new(),
            triggers: vec![PlaybookTrigger::Severity(IncidentSeverity::Critical)],
            // Listed out of order on purpose.
            steps: vec![
                step(3, PlaybookActionType::Notify, false),
                step(1, PlaybookActionType::Alert, true),
                step(2, PlaybookActionType::Contain, true),
            ],
            auto_execute: true,
        }
    }

    fn open(responder: &mut IncidentResponder) -> Uuid {
        responder.create_incident(
            IncidentSeverity::Critical,
            IncidentCategory::DataBreach,
            "t".to_string(),
            "d".to_string(),
        )
    }

    #[test]
    fn steps_run_in_order_and_a_required_failure_stops_them() {
        use crate::response::test_support::ScriptedNotifier;
        let notifier = ScriptedNotifier::default();
        let sent = notifier.sent.clone();
        let mut responder = IncidentResponder::new()
            .with_executor(Box::new(NotifierResponder::new(Box::new(notifier), "ops")));
        responder.add_playbook(notify_playbook());
        let id = open(&mut responder);
        // Alert is sent; Contain is unsupported by a notifier and required.
        let statuses: Vec<_> = responder.execution_log().iter().map(|e| e.status).collect();
        assert_eq!(
            statuses,
            [
                ExecutionStatus::Done,
                ExecutionStatus::Unsupported,
                ExecutionStatus::NotAttempted
            ]
        );
        assert_eq!(*sent.lock().unwrap(), ["Alert: t"]);
        let actions = &responder.get_incident(id).unwrap().actions_taken;
        assert_eq!(actions.len(), 1);
        assert!(
            matches!(&actions[0], ResponseAction::Alert { channel, .. } if channel == "scripted")
        );
    }

    #[test]
    fn a_failing_executor_is_recorded_as_failed() {
        use crate::response::test_support::ScriptedNotifier;
        let notifier = ScriptedNotifier {
            fail: true,
            ..Default::default()
        };
        let mut responder = IncidentResponder::new()
            .with_executor(Box::new(NotifierResponder::new(Box::new(notifier), "ops")));
        responder.add_playbook(notify_playbook());
        let id = open(&mut responder);
        assert_eq!(responder.execution_log()[0].status, ExecutionStatus::Failed);
        assert!(responder.get_incident(id).unwrap().actions_taken.is_empty());
    }

    #[test]
    fn escalation_walks_the_chain_once_per_level() {
        use crate::response::test_support::ScriptedNotifier;
        let notifier = ScriptedNotifier::default();
        let sent = notifier.sent.clone();
        let mut responder = IncidentResponder::new()
            .with_executor(Box::new(NotifierResponder::new(Box::new(notifier), "ops")));
        responder.add_escalation_policy(EscalationPolicy {
            id: "e".to_string(),
            name: "e".to_string(),
            severity_threshold: IncidentSeverity::High,
            time_threshold_minutes: 60,
            escalation_chain: vec!["lead".to_string(), "cto".to_string()],
        });
        let id = open(&mut responder);
        let start = responder.get_incident(id).unwrap().triggered_at;
        let at = |minutes| start + Duration::minutes(minutes);
        assert!(responder.check_escalations_at(at(30)).is_empty());
        assert_eq!(responder.check_escalations_at(at(61)), [id]);
        assert!(
            responder.check_escalations_at(at(62)).is_empty(),
            "no repeat"
        );
        assert_eq!(responder.check_escalations_at(at(122)), [id]);
        assert!(
            responder.check_escalations_at(at(1000)).is_empty(),
            "chain ended"
        );
        assert_eq!(
            *sent.lock().unwrap(),
            ["Escalation to lead: t", "Escalation to cto: t"]
        );
        assert_eq!(responder.get_incident(id).unwrap().actions_taken.len(), 2);
    }

    #[test]
    fn test_incident_correlation() {
        let mut responder = IncidentResponder::new();

        let id1 = responder.create_incident(
            IncidentSeverity::Medium,
            IncidentCategory::AnomalousActivity,
            "Test 1".to_string(),
            "Description 1".to_string(),
        );

        let _id2 = responder.create_incident(
            IncidentSeverity::Low,
            IncidentCategory::AnomalousActivity,
            "Test 2".to_string(),
            "Description 2".to_string(),
        );

        let correlated = responder.correlate_incidents(id1);
        assert_eq!(correlated.len(), 1);
    }

    #[test]
    fn test_incident_statistics() {
        let mut responder = IncidentResponder::new();

        responder.create_incident(
            IncidentSeverity::Critical,
            IncidentCategory::DataBreach,
            "Critical".to_string(),
            "Test".to_string(),
        );

        responder.create_incident(
            IncidentSeverity::Low,
            IncidentCategory::AnomalousActivity,
            "Low".to_string(),
            "Test".to_string(),
        );

        let stats = responder.get_statistics();
        assert_eq!(stats.total_incidents, 2);
        assert_eq!(stats.open_incidents, 2);
        assert_eq!(stats.critical_incidents, 1);
    }

    #[test]
    fn test_status_updates() {
        let mut responder = IncidentResponder::new();

        let id = responder.create_incident(
            IncidentSeverity::High,
            IncidentCategory::ComplianceViolation,
            "Test".to_string(),
            "Test".to_string(),
        );

        responder
            .update_status(id, IncidentStatus::Investigating)
            .unwrap();
        let incident = responder.get_incident(id).unwrap();
        assert_eq!(incident.status, IncidentStatus::Investigating);

        responder
            .resolve_incident(id, "Resolved".to_string())
            .unwrap();
        assert!(responder.get_incident(id).unwrap().resolved_at.is_some());
    }
}
