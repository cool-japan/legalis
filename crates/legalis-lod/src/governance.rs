//! Knowledge governance workflows for enterprise RDF management.
//!
//! This module provides tools for managing knowledge governance:
//! - Data stewardship workflows
//! - Approval processes for changes
//! - Data quality reviews
//! - Lifecycle management

use crate::Triple;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Workflow state for governance processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum WorkflowState {
    /// Initial state - draft
    Draft,
    /// Submitted for review
    PendingReview,
    /// Under review
    InReview,
    /// Approved
    Approved,
    /// Rejected
    Rejected,
    /// Published/active
    Published,
    /// Deprecated
    Deprecated,
    /// Archived
    Archived,
}

/// A governance workflow for knowledge changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GovernanceWorkflow {
    /// Workflow ID
    pub id: String,
    /// Workflow name
    pub name: String,
    /// Current state
    pub state: WorkflowState,
    /// Triples being governed
    pub triples: Vec<Triple>,
    /// Submitter
    pub submitter: String,
    /// Assigned reviewers
    pub reviewers: Vec<String>,
    /// Approvers
    pub approvers: Vec<String>,
    /// Reviews received
    pub reviews: Vec<Review>,
    /// Approval decisions
    pub approvals: Vec<Approval>,
    /// Created timestamp
    pub created_at: DateTime<Utc>,
    /// Last updated
    pub updated_at: DateTime<Utc>,
    /// Metadata
    pub metadata: HashMap<String, String>,
}

impl GovernanceWorkflow {
    /// Creates a new workflow.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        submitter: impl Into<String>,
        triples: Vec<Triple>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: id.into(),
            name: name.into(),
            state: WorkflowState::Draft,
            triples,
            submitter: submitter.into(),
            reviewers: Vec::new(),
            approvers: Vec::new(),
            reviews: Vec::new(),
            approvals: Vec::new(),
            created_at: now,
            updated_at: now,
            metadata: HashMap::new(),
        }
    }

    /// Assigns a reviewer.
    pub fn assign_reviewer(&mut self, reviewer: impl Into<String>) {
        let reviewer = reviewer.into();
        if !self.reviewers.contains(&reviewer) {
            self.reviewers.push(reviewer);
        }
        self.updated_at = Utc::now();
    }

    /// Assigns an approver. Every approver has to approve, also one who is
    /// assigned after the others did.
    pub fn assign_approver(&mut self, approver: impl Into<String>) {
        let approver = approver.into();
        if !self.approvers.contains(&approver) {
            self.approvers.push(approver);
        }
        self.updated_at = Utc::now();
    }

    /// Submits for review. The reviews and approvals of an earlier submission
    /// are discarded: they were about the triples as they were then.
    ///
    /// # Errors
    ///
    /// When this is no draft, nobody is assigned to review it, or the
    /// submitter is assigned to review or approve it.
    pub fn submit_for_review(&mut self) -> Result<(), String> {
        if self.state != WorkflowState::Draft {
            return Err("Can only submit from Draft state".to_string());
        }

        if self.reviewers.is_empty() {
            return Err("At least one reviewer must be assigned".to_string());
        }

        if self.reviewers.contains(&self.submitter) || self.approvers.contains(&self.submitter) {
            return Err(format!(
                "{} submits the changes and cannot review or approve them",
                self.submitter
            ));
        }

        self.reviews.clear();
        self.approvals.clear();
        self.state = WorkflowState::PendingReview;
        self.updated_at = Utc::now();
        Ok(())
    }

    /// Adds a review. One that rejects ends the workflow as
    /// [`WorkflowState::Rejected`]; one that requests changes makes it a
    /// draft again, to be submitted anew.
    ///
    /// # Errors
    ///
    /// When the workflow is not under review, or the reviewer is not
    /// assigned, is the submitter, or has already reviewed this submission.
    pub fn add_review(&mut self, review: Review) -> Result<(), String> {
        if self.state != WorkflowState::PendingReview && self.state != WorkflowState::InReview {
            return Err("Cannot review in current state".to_string());
        }
        self.check_person(&review.reviewer, &self.reviewers, "reviewer")?;
        if self.reviews.iter().any(|r| r.reviewer == review.reviewer) {
            return Err(format!("{} has already reviewed", review.reviewer));
        }

        self.state = match review.decision {
            ReviewDecision::Approve => WorkflowState::InReview,
            ReviewDecision::RequestChanges => WorkflowState::Draft,
            ReviewDecision::Reject => WorkflowState::Rejected,
        };
        self.reviews.push(review);
        self.updated_at = Utc::now();
        Ok(())
    }

    /// Whether someone may act as one of `assigned`.
    fn check_person(&self, person: &str, assigned: &[String], role: &str) -> Result<(), String> {
        if person == self.submitter {
            return Err(format!(
                "{person} submitted the changes and cannot judge them"
            ));
        }
        if !assigned.iter().any(|name| name == person) {
            return Err(format!("{person} is not an assigned {role}"));
        }
        Ok(())
    }

    /// Whether there are approvers and each of them approved.
    fn approved_by_all(&self) -> bool {
        !self.approvers.is_empty()
            && self.approvals.iter().all(|a| a.approved)
            && self
                .approvers
                .iter()
                .all(|name| self.approvals.iter().any(|a| a.approver == *name))
    }

    /// Adds an approval decision. The workflow is approved when every
    /// assigned approver has approved, and rejected as soon as one refuses.
    ///
    /// # Errors
    ///
    /// When the workflow has not been reviewed, or the approver is not
    /// assigned, is the submitter, or has already decided.
    pub fn add_approval(&mut self, approval: Approval) -> Result<(), String> {
        // An approved one still takes the decision of an approver who was
        // assigned later.
        if !matches!(
            self.state,
            WorkflowState::InReview | WorkflowState::Approved
        ) {
            return Err("Must be in review state to approve".to_string());
        }
        self.check_person(&approval.approver, &self.approvers, "approver")?;
        if self
            .approvals
            .iter()
            .any(|a| a.approver == approval.approver)
        {
            return Err(format!("{} has already decided", approval.approver));
        }

        let approved = approval.approved;
        self.approvals.push(approval);
        self.updated_at = Utc::now();
        if !approved {
            self.state = WorkflowState::Rejected;
        } else if self.approved_by_all() {
            self.state = WorkflowState::Approved;
        }

        Ok(())
    }

    /// Marks the workflow as published. The caller applies its triples.
    ///
    /// # Errors
    ///
    /// When it is not approved, or the approval of an assigned approver is
    /// not among those recorded.
    pub fn publish(&mut self) -> Result<(), String> {
        if self.state != WorkflowState::Approved {
            return Err("Must be approved before publishing".to_string());
        }
        if !self.approved_by_all() {
            return Err("Every assigned approver must have approved".to_string());
        }

        self.state = WorkflowState::Published;
        self.updated_at = Utc::now();
        Ok(())
    }

    /// Archives the workflow.
    pub fn archive(&mut self) {
        self.state = WorkflowState::Archived;
        self.updated_at = Utc::now();
    }
}

/// A review of knowledge changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    /// Reviewer ID
    pub reviewer: String,
    /// Review timestamp
    pub timestamp: DateTime<Utc>,
    /// Review decision
    pub decision: ReviewDecision,
    /// Comments
    pub comments: String,
    /// Quality rating (1-5)
    pub quality_rating: Option<u8>,
}

/// Review decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewDecision {
    /// Looks good
    Approve,
    /// Needs changes
    RequestChanges,
    /// Cannot proceed
    Reject,
}

impl Review {
    /// Creates a new review.
    pub fn new(
        reviewer: impl Into<String>,
        decision: ReviewDecision,
        comments: impl Into<String>,
    ) -> Self {
        Self {
            reviewer: reviewer.into(),
            timestamp: Utc::now(),
            decision,
            comments: comments.into(),
            quality_rating: None,
        }
    }

    /// Sets quality rating.
    pub fn with_rating(mut self, rating: u8) -> Self {
        self.quality_rating = Some(rating.min(5));
        self
    }
}

/// Approval decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approval {
    /// Approver ID
    pub approver: String,
    /// Timestamp
    pub timestamp: DateTime<Utc>,
    /// Approved or rejected
    pub approved: bool,
    /// Reason
    pub reason: String,
}

impl Approval {
    /// Creates a new approval.
    pub fn new(approver: impl Into<String>, approved: bool, reason: impl Into<String>) -> Self {
        Self {
            approver: approver.into(),
            timestamp: Utc::now(),
            approved,
            reason: reason.into(),
        }
    }
}

/// Data stewardship assignment.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DataSteward {
    /// Steward ID
    pub id: String,
    /// Name
    pub name: String,
    /// Email
    pub email: String,
    /// Areas of responsibility (URI patterns)
    pub areas: Vec<String>,
    /// Active status
    pub active: bool,
}

impl DataSteward {
    /// Creates a new data steward.
    pub fn new(id: impl Into<String>, name: impl Into<String>, email: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            email: email.into(),
            areas: Vec::new(),
            active: true,
        }
    }

    /// Adds an area of responsibility.
    pub fn add_area(&mut self, area: impl Into<String>) {
        self.areas.push(area.into());
    }

    /// Checks if responsible for a resource.
    ///
    /// An area with `*` describes the whole URI, see
    /// [`crate::rbac::AccessPolicy::matches_resource`]. Any other area covers
    /// the resource it names and what is below it: `https://e.org/legal`
    /// covers `https://e.org/legal/1`, not `https://e.org/legally`.
    pub fn is_responsible_for(&self, resource_uri: &str) -> bool {
        let covers = |pattern: &str| crate::rbac::covers(pattern, resource_uri);
        self.areas.iter().any(|area| {
            if area.contains('*') {
                covers(area)
            } else if area.is_empty() {
                false
            } else if area.ends_with(['/', '#', '?', ':']) {
                covers(&format!("{area}*"))
            } else {
                covers(area)
                    || ["/", "#", "?"]
                        .iter()
                        .any(|end| covers(&format!("{area}{end}*")))
            }
        })
    }
}

/// Manager for governance workflows.
pub struct GovernanceManager {
    /// All workflows
    workflows: HashMap<String, GovernanceWorkflow>,
    /// Data stewards
    stewards: HashMap<String, DataSteward>,
}

impl GovernanceManager {
    /// Creates a new governance manager.
    pub fn new() -> Self {
        Self {
            workflows: HashMap::new(),
            stewards: HashMap::new(),
        }
    }

    /// Adds a workflow.
    pub fn add_workflow(&mut self, workflow: GovernanceWorkflow) -> Result<(), String> {
        if self.workflows.contains_key(&workflow.id) {
            return Err(format!("Workflow {} already exists", workflow.id));
        }
        self.workflows.insert(workflow.id.clone(), workflow);
        Ok(())
    }

    /// Gets a workflow.
    pub fn get_workflow(&self, id: &str) -> Option<&GovernanceWorkflow> {
        self.workflows.get(id)
    }

    /// Gets a mutable workflow.
    pub fn get_workflow_mut(&mut self, id: &str) -> Option<&mut GovernanceWorkflow> {
        self.workflows.get_mut(id)
    }

    /// Lists workflows by state.
    pub fn list_by_state(&self, state: WorkflowState) -> Vec<&GovernanceWorkflow> {
        self.workflows
            .values()
            .filter(|w| w.state == state)
            .collect()
    }

    /// Adds a data steward.
    pub fn add_steward(&mut self, steward: DataSteward) -> Result<(), String> {
        if self.stewards.contains_key(&steward.id) {
            return Err(format!("Steward {} already exists", steward.id));
        }
        self.stewards.insert(steward.id.clone(), steward);
        Ok(())
    }

    /// Finds steward responsible for a resource.
    pub fn find_steward_for(&self, resource_uri: &str) -> Option<&DataSteward> {
        self.stewards
            .values()
            .find(|s| s.active && s.is_responsible_for(resource_uri))
    }
}

impl Default for GovernanceManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;

    fn sample_triples() -> Vec<Triple> {
        vec![Triple {
            subject: "http://example.org/Entity1".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("owl:Class".to_string()),
        }]
    }

    #[test]
    fn test_workflow_creation() {
        let workflow = GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        assert_eq!(workflow.id, "wf1");
        assert_eq!(workflow.state, WorkflowState::Draft);
        assert_eq!(workflow.submitter, "user1");
    }

    #[test]
    fn test_workflow_submission() {
        let mut workflow =
            GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        workflow.assign_reviewer("reviewer1");

        assert!(workflow.submit_for_review().is_ok());
        assert_eq!(workflow.state, WorkflowState::PendingReview);
    }

    #[test]
    fn test_workflow_review() {
        let mut workflow =
            GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        workflow.assign_reviewer("reviewer1");
        workflow.submit_for_review().unwrap();

        let review = Review::new("reviewer1", ReviewDecision::Approve, "Looks good").with_rating(5);

        assert!(workflow.add_review(review).is_ok());
        assert_eq!(workflow.state, WorkflowState::InReview);
    }

    #[test]
    fn test_workflow_approval() {
        let mut workflow =
            GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        workflow.assign_reviewer("reviewer1");
        workflow.assign_approver("approver1");
        workflow.submit_for_review().unwrap();

        let review = Review::new("reviewer1", ReviewDecision::Approve, "Good");
        workflow.add_review(review).unwrap();

        let approval = Approval::new("approver1", true, "Approved");
        workflow.add_approval(approval).unwrap();

        assert_eq!(workflow.state, WorkflowState::Approved);
    }

    #[test]
    fn test_workflow_rejection() {
        let mut workflow =
            GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        workflow.assign_reviewer("reviewer1");
        workflow.assign_approver("approver1");
        workflow.submit_for_review().unwrap();

        let review = Review::new("reviewer1", ReviewDecision::Reject, "Issues found");
        workflow.add_review(review).unwrap();

        assert_eq!(workflow.state, WorkflowState::Rejected);

        let approval = Approval::new("approver1", true, "Approved all the same");
        assert!(workflow.add_approval(approval).is_err());
        assert_eq!(workflow.state, WorkflowState::Rejected);
    }

    fn reviewed(approvers: &[&str]) -> GovernanceWorkflow {
        let mut workflow = GovernanceWorkflow::new("wf1", "Test", "user1", sample_triples());
        workflow.assign_reviewer("reviewer1");
        for approver in approvers {
            workflow.assign_approver(*approver);
        }
        workflow.submit_for_review().unwrap();
        let review = Review::new("reviewer1", ReviewDecision::Approve, "Good");
        workflow.add_review(review).unwrap();
        workflow
    }

    #[test]
    fn every_assigned_approver_decides_once() {
        let approve = |name: &str| Approval::new(name, true, "");
        let mut workflow = reviewed(&["a", "a", "b"]);
        for stranger in ["user1", "reviewer1", "x"] {
            assert!(workflow.add_approval(approve(stranger)).is_err());
        }
        workflow.add_approval(approve("a")).unwrap();
        assert!(workflow.add_approval(approve("a")).is_err());
        assert!(workflow.publish().is_err());
        workflow.add_approval(approve("b")).unwrap();
        assert_eq!(workflow.state, WorkflowState::Approved);
        // Someone assigned later has to agree as well.
        workflow.assign_approver("c");
        assert!(workflow.publish().is_err());
        workflow.add_approval(approve("c")).unwrap();
        assert!(workflow.publish().is_ok());

        let mut refused = reviewed(&["a", "b"]);
        refused
            .add_approval(Approval::new("a", false, "no"))
            .unwrap();
        assert_eq!(refused.state, WorkflowState::Rejected);
        assert!(refused.add_approval(approve("b")).is_err());

        // Without an approver nothing is approved.
        assert!(reviewed(&[]).add_approval(approve("x")).is_err());
    }

    #[test]
    fn requested_changes_begin_a_new_round() {
        let mut workflow = GovernanceWorkflow::new("wf1", "Test", "user1", sample_triples());
        workflow.assign_reviewer("r1");
        workflow.assign_reviewer("r2");
        workflow.assign_approver("a");
        workflow.assign_approver("b");
        workflow.submit_for_review().unwrap();
        let review = |name: &str, decision| Review::new(name, decision, "");
        workflow
            .add_review(review("r1", ReviewDecision::Approve))
            .unwrap();
        assert!(
            workflow
                .add_review(review("r1", ReviewDecision::Approve))
                .is_err()
        );
        workflow.add_approval(Approval::new("a", true, "")).unwrap();
        workflow
            .add_review(review("r2", ReviewDecision::RequestChanges))
            .unwrap();
        assert_eq!(workflow.state, WorkflowState::Draft);
        assert!(workflow.add_approval(Approval::new("b", true, "")).is_err());

        workflow.submit_for_review().unwrap();
        workflow
            .add_review(review("r1", ReviewDecision::Approve))
            .unwrap();
        // The approval of the first version does not count for this one.
        workflow.add_approval(Approval::new("b", true, "")).unwrap();
        assert_eq!(workflow.state, WorkflowState::InReview);
        workflow.add_approval(Approval::new("a", true, "")).unwrap();
        assert_eq!(workflow.state, WorkflowState::Approved);
    }

    #[test]
    fn the_submitter_is_no_judge() {
        for approver in [false, true] {
            let mut workflow = GovernanceWorkflow::new("wf1", "Test", "user1", sample_triples());
            workflow.assign_reviewer("r");
            if approver {
                workflow.assign_approver("user1");
            } else {
                workflow.assign_reviewer("user1");
            }
            assert!(workflow.submit_for_review().is_err());
        }
    }

    #[test]
    fn an_area_ends_at_a_boundary() {
        let responsible = |area: &str, uri: &str| {
            let mut steward = DataSteward::new("s", "s", "s@example.com");
            steward.add_area(area);
            steward.is_responsible_for(uri)
        };
        for (area, uri, expected) in [
            ("https://e.org/legal", "https://e.org/legal", true),
            ("https://e.org/legal", "https://e.org/legal/1", true),
            ("https://e.org/legal", "https://e.org/legal#a", true),
            ("https://e.org/legal", "https://e.org/legally", false),
            ("https://e.org/legal", "https://e.org/legal/../x", false),
            ("https://e.org", "https://e.org/a", true),
            ("https://e.org", "https://e.org.evil.test/a", false),
            ("https://e.org/ns#", "https://e.org/ns#A", true),
            ("legalis:", "legalis:A", true),
            ("", "https://e.org/", false),
        ] {
            assert_eq!(responsible(area, uri), expected, "{area} {uri}");
        }
    }

    #[test]
    fn test_workflow_publish() {
        let mut workflow =
            GovernanceWorkflow::new("wf1", "Test Workflow", "user1", sample_triples());
        workflow.state = WorkflowState::Approved;
        // The state alone is no approval.
        assert!(workflow.publish().is_err());

        let mut workflow = reviewed(&["approver1"]);
        let approval = Approval::new("approver1", true, "Approved");
        workflow.add_approval(approval).unwrap();
        assert!(workflow.publish().is_ok());
        assert_eq!(workflow.state, WorkflowState::Published);
    }

    #[test]
    fn test_data_steward() {
        let mut steward = DataSteward::new("steward1", "John Doe", "john@example.com");
        steward.add_area("http://example.org/legal/*");

        assert!(steward.is_responsible_for("http://example.org/legal/statute1"));
        assert!(!steward.is_responsible_for("http://example.org/finance/data1"));
    }

    #[test]
    fn test_governance_manager() {
        let mut manager = GovernanceManager::new();

        let workflow = GovernanceWorkflow::new("wf1", "Test", "user1", sample_triples());
        assert!(manager.add_workflow(workflow).is_ok());

        assert!(manager.get_workflow("wf1").is_some());

        // Try to add duplicate
        let workflow2 = GovernanceWorkflow::new("wf1", "Duplicate", "user2", sample_triples());
        assert!(manager.add_workflow(workflow2).is_err());
    }

    #[test]
    fn test_list_by_state() {
        let mut manager = GovernanceManager::new();

        let mut wf1 = GovernanceWorkflow::new("wf1", "Test1", "user1", sample_triples());
        wf1.state = WorkflowState::Draft;
        manager.add_workflow(wf1).unwrap();

        let mut wf2 = GovernanceWorkflow::new("wf2", "Test2", "user2", sample_triples());
        wf2.state = WorkflowState::Approved;
        manager.add_workflow(wf2).unwrap();

        let draft_workflows = manager.list_by_state(WorkflowState::Draft);
        assert_eq!(draft_workflows.len(), 1);

        let approved_workflows = manager.list_by_state(WorkflowState::Approved);
        assert_eq!(approved_workflows.len(), 1);
    }

    #[test]
    fn test_find_steward_for_resource() {
        let mut manager = GovernanceManager::new();

        let mut steward = DataSteward::new("steward1", "John", "john@example.com");
        steward.add_area("http://example.org/legal/*");
        manager.add_steward(steward).unwrap();

        let found = manager.find_steward_for("http://example.org/legal/statute1");
        assert!(found.is_some());
        assert_eq!(found.unwrap().id, "steward1");

        let not_found = manager.find_steward_for("http://example.org/other/data");
        assert!(not_found.is_none());
    }
}
