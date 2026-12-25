//! Carrying out playbook steps and escalations.
//!
//! The responder records a [`ResponseAction`] on an incident only when an
//! [`ResponseExecutor`] reports that it did it. What was planned, failed or
//! left undone is in the [`PlaybookExecution`] log.

use super::{Incident, IncidentSeverity, PlaybookActionType, ResponseAction};
use crate::notifications::Severity;
use crate::response::{Delivery, Notifier};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::panic::{RefUnwindSafe, UnwindSafe};
use uuid::Uuid;

/// One step that an executor is asked to carry out.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct ResponseRequest<'a> {
    /// The incident.
    pub incident: &'a Incident,
    /// What kind of step it is.
    pub action_type: &'a PlaybookActionType,
    /// The step's description.
    pub description: &'a str,
    /// Who an escalation goes to (escalation steps of an
    /// [`EscalationPolicy`](super::EscalationPolicy) only).
    pub target: Option<&'a str>,
}

/// Why a step was not (certainly) carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResponseError {
    /// This executor cannot do this kind of step.
    Unsupported(String),
    /// It was attempted and failed.
    Failed(String),
    /// It may or may not have happened; it is not retried.
    OutcomeUnknown(String),
}

impl std::fmt::Display for ResponseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(m) => write!(f, "unsupported: {m}"),
            Self::Failed(m) => write!(f, "failed: {m}"),
            Self::OutcomeUnknown(m) => write!(f, "outcome unknown: {m}"),
        }
    }
}

impl std::error::Error for ResponseError {}

/// Carries out response steps (alerting, containment, escalation, ...).
pub trait ResponseExecutor: Send + Sync + UnwindSafe + RefUnwindSafe {
    /// Carries out one step and returns the action that was performed.
    ///
    /// # Errors
    ///
    /// [`ResponseError`]; a step that did not certainly happen is never an
    /// `Ok`.
    fn execute(&self, request: &ResponseRequest<'_>) -> Result<ResponseAction, ResponseError>;
}

/// An executor that tells people through a [`Notifier`]: it does `Alert`,
/// `Notify` and `Escalate` steps and reports every other kind as
/// unsupported.
pub struct NotifierResponder {
    notifier: Box<dyn Notifier>,
    escalation_target: String,
}

impl NotifierResponder {
    /// Sends through `notifier`; a playbook's `Escalate` step without a target
    /// is recorded as escalated to `escalation_target`, the people behind the
    /// channel.
    pub fn new(notifier: Box<dyn Notifier>, escalation_target: impl Into<String>) -> Self {
        Self {
            notifier,
            escalation_target: escalation_target.into(),
        }
    }
}

impl ResponseExecutor for NotifierResponder {
    fn execute(&self, request: &ResponseRequest<'_>) -> Result<ResponseAction, ResponseError> {
        let target = request.target.unwrap_or(&self.escalation_target);
        let title = match request.action_type {
            PlaybookActionType::Alert => format!("Alert: {}", request.incident.title),
            PlaybookActionType::Notify => format!("Notice: {}", request.incident.title),
            PlaybookActionType::Escalate => {
                format!("Escalation to {target}: {}", request.incident.title)
            }
            other => {
                return Err(ResponseError::Unsupported(format!(
                    "a notification channel cannot perform {other:?} steps"
                )));
            }
        };
        let message = format!(
            "{}\nIncident {}\n{}",
            request.incident.description, request.incident.id, request.description
        );
        let severity = match request.incident.severity {
            IncidentSeverity::Low => Severity::Low,
            IncidentSeverity::Medium => Severity::Medium,
            IncidentSeverity::High => Severity::High,
            IncidentSeverity::Critical => Severity::Critical,
        };
        match self.notifier.notify(severity, &title, &message) {
            Ok(Delivery::Sent) => {}
            Ok(Delivery::Skipped(why)) => return Err(ResponseError::Failed(why)),
            Err(e) if e.is_outcome_unknown() => {
                return Err(ResponseError::OutcomeUnknown(e.to_string()));
            }
            Err(e) => return Err(ResponseError::Failed(e.to_string())),
        }
        let now = Utc::now();
        Ok(match request.action_type {
            PlaybookActionType::Escalate => ResponseAction::Escalate {
                escalated_to: target.to_string(),
                escalated_at: now,
            },
            PlaybookActionType::Notify => ResponseAction::NotifyStakeholders {
                stakeholders: vec![self.notifier.channel()],
                notified_at: now,
            },
            _ => ResponseAction::Alert {
                channel: self.notifier.channel(),
                sent_at: now,
            },
        })
    }
}

/// What became of a step.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ExecutionStatus {
    /// No executor is configured; nothing was done.
    Planned,
    /// Done, and recorded on the incident.
    Done,
    /// Attempted and failed.
    Failed,
    /// May or may not have happened.
    OutcomeUnknown,
    /// The executor cannot do this kind of step.
    Unsupported,
    /// Not attempted because an earlier required step did not succeed.
    NotAttempted,
}

/// One entry of the execution log.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[non_exhaustive]
pub struct PlaybookExecution {
    /// The incident.
    pub incident_id: Uuid,
    /// The playbook, or the escalation policy.
    pub source_id: String,
    /// The step's order number (the escalation level for a policy).
    pub step: usize,
    /// The kind of step.
    pub action_type: PlaybookActionType,
    /// What became of it.
    pub status: ExecutionStatus,
    /// The reason when it was not done.
    pub detail: String,
    /// When.
    pub at: DateTime<Utc>,
}

/// Runs one request against an optional executor.
pub(super) fn attempt(
    executor: Option<&dyn ResponseExecutor>,
    request: &ResponseRequest<'_>,
) -> (ExecutionStatus, String, Option<ResponseAction>) {
    let Some(executor) = executor else {
        return (
            ExecutionStatus::Planned,
            "no response executor is configured".to_string(),
            None,
        );
    };
    match executor.execute(request) {
        Ok(action) => (ExecutionStatus::Done, String::new(), Some(action)),
        Err(e) => {
            let status = match e {
                ResponseError::Unsupported(_) => ExecutionStatus::Unsupported,
                ResponseError::Failed(_) => ExecutionStatus::Failed,
                ResponseError::OutcomeUnknown(_) => ExecutionStatus::OutcomeUnknown,
            };
            (status, e.to_string(), None)
        }
    }
}
