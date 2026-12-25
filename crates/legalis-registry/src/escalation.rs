use super::*;

/// Escalation condition.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EscalationCondition {
    /// Time-based: escalate after duration
    AfterDuration { seconds: i64 },
    /// Overdue task or approval
    Overdue,
    /// SLA breach
    SlaBreach,
    /// No response after duration
    NoResponseAfter { seconds: i64 },
    /// Multiple rejections
    MultipleRejections { count: usize },
}

impl EscalationCondition {
    /// Whether the condition holds for `context`.
    ///
    /// `None` means the fact the condition needs is not in the context (no
    /// due date was looked up, no SLA is tracked, ...). It is never read as
    /// "not met".
    pub fn evaluate(&self, context: &EscalationContext) -> Option<bool> {
        let elapsed_at_least = |seconds: i64| {
            context
                .created_at
                .map(|created| (context.now - created).num_seconds() >= seconds)
        };
        match self {
            Self::AfterDuration { seconds } => elapsed_at_least(*seconds),
            Self::Overdue => context
                .due_date
                .map(|due| due.is_some_and(|due| context.now > due)),
            Self::SlaBreach => context
                .sla_status
                .map(|status| status == crate::sla::SlaStatus::Breached),
            Self::NoResponseAfter { seconds } => match context.has_response? {
                true => Some(false),
                false => elapsed_at_least(*seconds),
            },
            Self::MultipleRejections { count } => context.rejection_count.map(|n| n >= *count),
        }
    }

    /// Checks if the condition is met for a creation time, reading the wall
    /// clock.
    ///
    /// Only the two time conditions can be decided from these arguments; the
    /// others answer `false` because this signature cannot say "unknown".
    #[deprecated(
        since = "0.1.7",
        note = "use EscalationCondition::evaluate with an EscalationContext"
    )]
    pub fn is_met(&self, created_at: DateTime<Utc>, has_response: bool) -> bool {
        let context = EscalationContext::at(Utc::now())
            .with_created_at(created_at)
            .with_response(has_response);
        self.evaluate(&context) == Some(true)
    }
}

/// The facts escalation conditions are evaluated against. A fact that was not
/// supplied leaves the conditions that need it undetermined.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct EscalationContext {
    /// The time the conditions are evaluated at.
    pub now: DateTime<Utc>,
    /// When the entity was created.
    pub created_at: Option<DateTime<Utc>>,
    /// Whether anyone has responded.
    pub has_response: Option<bool>,
    /// The due date; `Some(None)` records that there is none.
    pub due_date: Option<Option<DateTime<Utc>>>,
    /// The SLA status of the entity.
    pub sla_status: Option<crate::sla::SlaStatus>,
    /// How often the entity has been rejected.
    pub rejection_count: Option<usize>,
}

impl EscalationContext {
    /// A context at `now` with no other facts.
    pub fn at(now: DateTime<Utc>) -> Self {
        Self {
            now,
            created_at: None,
            has_response: None,
            due_date: None,
            sla_status: None,
            rejection_count: None,
        }
    }

    /// The facts of an approval request: creation time, responses, rejections
    /// and due date. Only the responses of assigned approvers count, and a
    /// rejection counts once per approver (their latest response). A request
    /// that is no longer pending is never overdue.
    pub fn for_request(request: &crate::workflow::ApprovalRequest, now: DateTime<Utc>) -> Self {
        use crate::workflow::{ApprovalDecision, WorkflowStatus};
        let due = request
            .due_date
            .filter(|_| request.status == WorkflowStatus::PendingApproval);
        let rejections = request
            .counted_responses()
            .map(|r| r.approver.as_str())
            .collect::<HashSet<_>>()
            .into_iter()
            .filter(|approver| {
                request
                    .latest_response(approver)
                    .is_some_and(|r| r.decision == ApprovalDecision::Rejected)
            })
            .count();
        let mut context = Self::at(now)
            .with_created_at(request.created_at)
            .with_response(request.counted_responses().next().is_some())
            .with_rejection_count(rejections);
        context.due_date = Some(due);
        context
    }

    /// Sets the creation time.
    #[must_use]
    pub fn with_created_at(mut self, created_at: DateTime<Utc>) -> Self {
        self.created_at = Some(created_at);
        self
    }

    /// Records whether there was a response.
    #[must_use]
    pub fn with_response(mut self, has_response: bool) -> Self {
        self.has_response = Some(has_response);
        self
    }

    /// Records the due date (`None`: there is no due date).
    #[must_use]
    pub fn with_due_date(mut self, due_date: Option<DateTime<Utc>>) -> Self {
        self.due_date = Some(due_date);
        self
    }

    /// Records the SLA status.
    #[must_use]
    pub fn with_sla_status(mut self, status: crate::sla::SlaStatus) -> Self {
        self.sla_status = Some(status);
        self
    }

    /// Takes the SLA status of `entity_id` from `tracker` at this context's
    /// time; an entity the tracker does not know leaves it unrecorded.
    #[must_use]
    pub fn with_sla_from(mut self, tracker: &crate::sla::SlaTracker, entity_id: &str) -> Self {
        self.sla_status = tracker.status_of(entity_id, self.now);
        self
    }

    /// Records the number of rejections.
    #[must_use]
    pub fn with_rejection_count(mut self, count: usize) -> Self {
        self.rejection_count = Some(count);
        self
    }
}

/// What one escalation check found.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct EscalationOutcome {
    /// The actions of the rules that fired, highest priority first.
    pub actions: Vec<EscalationAction>,
    /// The enabled rules that could not be decided, because the context lacks
    /// the fact their condition needs: rule id and name. Their actions were
    /// not taken.
    pub undetermined: Vec<(Uuid, String)>,
}

/// Escalation action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum EscalationAction {
    /// Notify additional users
    Notify { users: Vec<String> },
    /// Reassign to different user
    Reassign { to_user: String },
    /// Escalate to manager
    EscalateToManager,
    /// Auto-approve
    AutoApprove,
    /// Custom action
    Custom(String),
}

/// Escalation rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationRule {
    /// Rule ID
    pub rule_id: Uuid,
    /// Rule name
    pub name: String,
    /// Condition to trigger escalation
    pub condition: EscalationCondition,
    /// Action to take
    pub action: EscalationAction,
    /// Priority (higher = evaluated first)
    pub priority: i32,
    /// Whether the rule is enabled
    pub enabled: bool,
}

impl EscalationRule {
    /// Creates a new escalation rule.
    pub fn new(
        name: impl Into<String>,
        condition: EscalationCondition,
        action: EscalationAction,
    ) -> Self {
        Self {
            rule_id: Uuid::new_v4(),
            name: name.into(),
            condition,
            action,
            priority: 0,
            enabled: true,
        }
    }

    /// Sets priority.
    pub fn with_priority(mut self, priority: i32) -> Self {
        self.priority = priority;
        self
    }

    /// Whether the rule fires for `context`; `None` when it is enabled but
    /// its condition cannot be decided.
    pub fn evaluate(&self, context: &EscalationContext) -> Option<bool> {
        if self.enabled {
            self.condition.evaluate(context)
        } else {
            Some(false)
        }
    }

    /// Checks if the rule should be triggered, reading the wall clock.
    #[deprecated(since = "0.1.7", note = "use EscalationRule::evaluate")]
    pub fn should_trigger(&self, created_at: DateTime<Utc>, has_response: bool) -> bool {
        let context = EscalationContext::at(Utc::now())
            .with_created_at(created_at)
            .with_response(has_response);
        self.evaluate(&context) == Some(true)
    }
}

/// Escalation event.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EscalationEvent {
    /// Event ID
    pub event_id: Uuid,
    /// Rule that triggered
    pub rule_id: Uuid,
    /// Entity that was escalated
    pub entity_id: String,
    /// Action taken
    pub action: EscalationAction,
    /// Timestamp
    pub escalated_at: DateTime<Utc>,
}

/// Escalation manager.
#[derive(Debug)]
pub struct EscalationManager {
    rules: Vec<EscalationRule>,
    events: Vec<EscalationEvent>,
}

impl EscalationManager {
    /// Creates a new escalation manager.
    pub fn new() -> Self {
        Self {
            rules: Vec::new(),
            events: Vec::new(),
        }
    }

    /// Adds an escalation rule.
    pub fn add_rule(&mut self, rule: EscalationRule) {
        self.rules.push(rule);
        // Sort by priority (descending)
        self.rules.sort_by_key(|b| std::cmp::Reverse(b.priority));
    }

    /// Evaluates every rule for `entity_id` against `context`, recording an
    /// event (at `context.now`) for each that fires. Rules whose condition the
    /// context cannot decide fire nothing and are listed in the outcome.
    pub fn check_escalations_with(
        &mut self,
        entity_id: impl Into<String>,
        context: &EscalationContext,
    ) -> EscalationOutcome {
        let entity_id = entity_id.into();
        let mut outcome = EscalationOutcome::default();
        for rule in &self.rules {
            match rule.evaluate(context) {
                Some(true) => {
                    self.events.push(EscalationEvent {
                        event_id: Uuid::new_v4(),
                        rule_id: rule.rule_id,
                        entity_id: entity_id.clone(),
                        action: rule.action.clone(),
                        escalated_at: context.now,
                    });
                    outcome.actions.push(rule.action.clone());
                }
                Some(false) => {}
                None => outcome.undetermined.push((rule.rule_id, rule.name.clone())),
            }
        }
        outcome
    }

    /// Checks the time conditions of the rules, reading the wall clock.
    ///
    /// Rules on a due date, an SLA or rejections cannot be decided from these
    /// arguments; this method neither fires nor reports them.
    #[deprecated(
        since = "0.1.7",
        note = "use EscalationManager::check_escalations_with"
    )]
    pub fn check_escalations(
        &mut self,
        entity_id: impl Into<String>,
        created_at: DateTime<Utc>,
        has_response: bool,
    ) -> Vec<EscalationAction> {
        let context = EscalationContext::at(Utc::now())
            .with_created_at(created_at)
            .with_response(has_response);
        self.check_escalations_with(entity_id, &context).actions
    }

    /// Gets escalation events for an entity.
    pub fn events_for_entity(&self, entity_id: &str) -> Vec<&EscalationEvent> {
        self.events
            .iter()
            .filter(|e| e.entity_id == entity_id)
            .collect()
    }

    /// Gets all rules.
    pub fn rules(&self) -> &[EscalationRule] {
        &self.rules
    }
}

impl Default for EscalationManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sla::{SlaDefinition, SlaMetric, SlaStatus, SlaTracker};
    use crate::workflow::{ApprovalDecision, ApprovalRequest, ApprovalResponse, ChangeType};
    use chrono::{Duration, TimeZone};

    fn now() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2025, 6, 1, 12, 0, 0)
            .single()
            .expect("valid date")
    }

    fn request() -> ApprovalRequest {
        let mut request = ApprovalRequest::new(ChangeType::Create, "alice", "change")
            .with_approver("bob")
            .with_approver("carol");
        request.submit();
        request.created_at = now() - Duration::days(3);
        request.due_date = Some(now() - Duration::hours(1));
        request
    }

    #[test]
    fn every_condition_fires_with_the_facts_of_a_request() {
        let mut request = request();
        let context = EscalationContext::for_request(&request, now());
        assert_eq!(EscalationCondition::Overdue.evaluate(&context), Some(true));
        let waiting = EscalationCondition::NoResponseAfter { seconds: 3600 };
        assert_eq!(waiting.evaluate(&context), Some(true));
        let rejected = EscalationCondition::MultipleRejections { count: 2 };
        assert_eq!(rejected.evaluate(&context), Some(false));
        // What others say is not a response to the request.
        for approver in ["mallory", "alice"] {
            request.add_response(ApprovalResponse::new(approver, ApprovalDecision::Rejected));
        }
        let context = EscalationContext::for_request(&request, now());
        assert_eq!(rejected.evaluate(&context), Some(false));
        assert_eq!(waiting.evaluate(&context), Some(true));
        for approver in ["bob", "bob"] {
            request.add_response(ApprovalResponse::new(approver, ApprovalDecision::Rejected));
        }
        let context = EscalationContext::for_request(&request, now());
        assert_eq!(rejected.evaluate(&context), Some(false), "one rejection");
        request.add_response(ApprovalResponse::new("carol", ApprovalDecision::Rejected));
        let context = EscalationContext::for_request(&request, now());
        assert_eq!(rejected.evaluate(&context), Some(true));
        assert_eq!(waiting.evaluate(&context), Some(false));
        assert_eq!(EscalationCondition::SlaBreach.evaluate(&context), None);
    }

    #[test]
    fn an_sla_breach_comes_from_the_tracker() {
        let mut tracker = SlaTracker::new();
        let sla = tracker.add_definition(SlaDefinition::new("a", SlaMetric::TimeToApproval, 60));
        tracker.start_tracking_at(sla, "S-1", now());
        let soon = now() + Duration::seconds(1);
        let later = now() + Duration::seconds(3600);
        let breach = EscalationCondition::SlaBreach;
        let at = |when| EscalationContext::at(when).with_sla_from(&tracker, "S-1");
        assert_eq!(breach.evaluate(&at(soon)), Some(false));
        assert_eq!(breach.evaluate(&at(later)), Some(true));
        assert_eq!(tracker.status_of("S-1", later), Some(SlaStatus::Breached));
        assert_eq!(tracker.status_of("other", later), None);
    }

    #[test]
    fn a_missing_fact_takes_no_action_and_is_reported() {
        let mut manager = EscalationManager::new();
        manager.add_rule(EscalationRule::new(
            "approve late",
            EscalationCondition::Overdue,
            EscalationAction::AutoApprove,
        ));
        let outcome = manager.check_escalations_with("S-1", &EscalationContext::at(now()));
        assert!(outcome.actions.is_empty());
        assert_eq!(outcome.undetermined.len(), 1);
        assert!(manager.events_for_entity("S-1").is_empty());

        let context = EscalationContext::at(now()).with_due_date(None);
        let outcome = manager.check_escalations_with("S-1", &context);
        assert!(outcome.actions.is_empty() && outcome.undetermined.is_empty());

        let context = EscalationContext::at(now()).with_due_date(Some(now() - Duration::days(1)));
        let outcome = manager.check_escalations_with("S-1", &context);
        assert!(matches!(
            outcome.actions[..],
            [EscalationAction::AutoApprove]
        ));
        assert_eq!(manager.events_for_entity("S-1")[0].escalated_at, now());
    }
}
