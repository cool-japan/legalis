//! Jira integration for audit trail export.
//!
//! [`JiraExporter`] formats records as issues of the Jira Cloud REST API v3
//! and, with the feature `net`, creates them
//! ([`JiraExporter::create_issue`], [`JiraExporter::create_issues`]) with
//! Basic authentication (e-mail address and API token).
//!
//! The description is an Atlassian Document Format document, as v3 demands.
//! Jira refuses fields that do not exist on the create screen, so the audit
//! id and time are sent as custom fields only where
//! [`JiraExporter::with_custom_field`] names one; both are always part of the
//! description. The public [`JiraIssue`] types describe the plain-text shape
//! of API v2.

#[cfg(feature = "net")]
mod client;

#[cfg(feature = "net")]
pub use client::{CreatedIssue, JiraBulkOutcome, JiraIssueFailure, MAX_BULK_ISSUES};

use crate::{AuditError, AuditRecord, AuditResult};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Configuration for Jira API.
///
/// `Debug` output hides the secrets.
#[derive(Clone)]
pub struct JiraConfig {
    /// Jira base URL (e.g., "<https://company.atlassian.net>")
    pub base_url: String,
    /// Username or email for authentication
    pub username: String,
    /// API token or password
    pub api_token: String,
    /// Default project key
    pub project_key: String,
    /// Default issue type (e.g., "Task", "Bug", "Story")
    pub default_issue_type: String,
}

impl std::fmt::Debug for JiraConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JiraConfig")
            .field("base_url", &self.base_url)
            .field("username", &self.username)
            .field("api_token", &redacted(&self.api_token))
            .field("project_key", &self.project_key)
            .field("default_issue_type", &self.default_issue_type)
            .finish()
    }
}

fn redacted(secret: &str) -> &'static str {
    if secret.is_empty() { "" } else { "REDACTED" }
}

impl JiraConfig {
    /// Creates a new Jira configuration.
    pub fn new(base_url: String, username: String, api_token: String, project_key: String) -> Self {
        Self {
            base_url,
            username,
            api_token,
            project_key,
            default_issue_type: "Task".to_string(),
        }
    }

    /// Sets the default issue type.
    pub fn with_issue_type(mut self, issue_type: String) -> Self {
        self.default_issue_type = issue_type;
        self
    }
}

/// Jira issue priority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IssuePriority {
    /// Highest priority
    Highest,
    /// High priority
    High,
    /// Medium priority
    Medium,
    /// Low priority
    Low,
    /// Lowest priority
    Lowest,
}

impl IssuePriority {
    /// Returns the Jira priority name.
    pub fn as_str(&self) -> &'static str {
        match self {
            IssuePriority::Highest => "Highest",
            IssuePriority::High => "High",
            IssuePriority::Medium => "Medium",
            IssuePriority::Low => "Low",
            IssuePriority::Lowest => "Lowest",
        }
    }
}

/// Jira issue format.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraIssue {
    /// Issue fields
    pub fields: JiraIssueFields,
}

/// Jira issue fields.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraIssueFields {
    /// Project
    pub project: JiraProject,
    /// Summary (title)
    pub summary: String,
    /// Description
    pub description: String,
    /// Issue type
    pub issuetype: JiraIssueType,
    /// Priority
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<JiraPriority>,
    /// Labels
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    /// Custom fields
    #[serde(flatten)]
    pub custom_fields: HashMap<String, serde_json::Value>,
}

/// Jira project reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraProject {
    /// Project key
    pub key: String,
}

/// Jira issue type reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraIssueType {
    /// Issue type name
    pub name: String,
}

/// Jira priority reference.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JiraPriority {
    /// Priority name
    pub name: String,
}

/// A value of the audit record for a custom field
/// ([`JiraExporter::with_custom_field`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum JiraAuditField {
    /// The record's id (a text field).
    RecordId,
    /// The record's time in RFC 3339 (a text or date-time field).
    Timestamp,
    /// The record's hash (a text field).
    RecordHash,
}

impl JiraAuditField {
    fn of(self, record: &AuditRecord) -> String {
        match self {
            // Jira's date-time fields take milliseconds and an offset
            // without a colon.
            Self::Timestamp => record
                .timestamp
                .format("%Y-%m-%dT%H:%M:%S%.3f%z")
                .to_string(),
            Self::RecordId => record.id.to_string(),
            Self::RecordHash => record.record_hash.clone(),
        }
    }
}

/// Jira's limit for a summary and for a label.
const MAX_SUMMARY_CHARS: usize = 255;

/// `text` on one line, cut to `max` characters.
fn one_line(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(max)
        .collect()
}

/// A label: no white space, at most 255 characters.
fn label(text: &str) -> String {
    one_line(text, MAX_SUMMARY_CHARS).replace(char::is_whitespace, "_")
}

fn event_title(event: &crate::EventType) -> &'static str {
    match event {
        crate::EventType::AutomaticDecision => "Automatic Decision",
        crate::EventType::DiscretionaryReview => "Discretionary Review",
        crate::EventType::HumanOverride => "Human Override",
        crate::EventType::Appeal => "Appeal",
        crate::EventType::StatuteModified => "Statute Modified",
        crate::EventType::SimulationRun => "Simulation Run",
    }
}

/// The record as an Atlassian Document Format document: a table of its
/// fields and the context and result as JSON.
fn describe(record: &AuditRecord) -> serde_json::Value {
    use serde_json::json;
    // ADF refuses empty text nodes.
    let text = |t: &str| {
        let t = if t.is_empty() { "-" } else { t };
        json!({ "type": "text", "text": t })
    };
    let cell = |kind: &str, t: &str| {
        json!({
            "type": kind,
            "attrs": {},
            "content": [{ "type": "paragraph", "content": [text(t)] }]
        })
    };
    let rows: Vec<serde_json::Value> = [
        ("ID", record.id.to_string()),
        ("Timestamp", record.timestamp.to_rfc3339()),
        ("Event Type", event_title(&record.event_type).to_string()),
        ("Actor", json!(record.actor).to_string()),
        ("Statute ID", record.statute_id.clone()),
        ("Subject ID", record.subject_id.to_string()),
        ("Record Hash", record.record_hash.clone()),
        (
            "Previous Hash",
            record
                .previous_hash
                .clone()
                .unwrap_or_else(|| "None".into()),
        ),
    ]
    .iter()
    .map(|(name, value)| {
        json!({
            "type": "tableRow",
            "content": [cell("tableHeader", name), cell("tableCell", value)]
        })
    })
    .collect();
    let heading =
        |t: &str| json!({ "type": "heading", "attrs": { "level": 3 }, "content": [text(t)] });
    let code = |value: serde_json::Value| {
        json!({
            "type": "codeBlock",
            "attrs": { "language": "json" },
            "content": [text(&format!("{value:#}"))]
        })
    };
    json!({
        "version": 1,
        "type": "doc",
        "content": [
            heading("Audit Record Details"),
            { "type": "table", "content": rows },
            heading("Context"),
            code(json!(record.context)),
            heading("Result"),
            code(json!(record.result)),
        ]
    })
}

/// Jira exporter for audit records.
pub struct JiraExporter {
    config: JiraConfig,
    custom_fields: Vec<(String, JiraAuditField)>,
    #[cfg(feature = "net")]
    http: crate::net_export::HttpSettings,
}

impl std::fmt::Debug for JiraExporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("JiraExporter")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl JiraExporter {
    /// Creates a new Jira exporter.
    pub fn new(config: JiraConfig) -> Self {
        Self {
            config,
            custom_fields: Vec::new(),
            #[cfg(feature = "net")]
            http: crate::net_export::HttpSettings::default(),
        }
    }

    /// Fills the custom field `id` (`customfield_10042`) of every issue with
    /// `value`.
    #[must_use]
    pub fn with_custom_field(mut self, id: impl Into<String>, value: JiraAuditField) -> Self {
        self.custom_fields.push((id.into(), value));
        self
    }

    /// The create request for one record.
    fn to_jira_issue(&self, record: &AuditRecord, priority: IssuePriority) -> serde_json::Value {
        let mut fields = serde_json::json!({
            "project": { "key": self.config.project_key },
            "summary": one_line(
                &format!(
                    "Audit Event: {} - {}",
                    event_title(&record.event_type),
                    record.statute_id
                ),
                MAX_SUMMARY_CHARS,
            ),
            "description": describe(record),
            "issuetype": { "name": self.config.default_issue_type },
            "priority": { "name": priority.as_str() },
            "labels": ["audit", "legalis", label(&format!("statute:{}", record.statute_id))],
        });
        if let Some(fields) = fields.as_object_mut() {
            for (id, value) in &self.custom_fields {
                fields.insert(id.clone(), value.of(record).into());
            }
        }
        serde_json::json!({ "fields": fields })
    }

    /// The create request for an issue that is not about one record.
    #[cfg(feature = "net")]
    fn ticket_request(&self, summary: &str, description: &str) -> serde_json::Value {
        let description = if description.is_empty() {
            "-"
        } else {
            description
        };
        serde_json::json!({ "fields": {
            "project": { "key": self.config.project_key },
            "summary": one_line(summary, MAX_SUMMARY_CHARS),
            "description": {
                "type": "doc",
                "version": 1,
                "content": [{
                    "type": "paragraph",
                    "content": [{ "type": "text", "text": description }]
                }]
            },
            "issuetype": { "name": self.config.default_issue_type },
            "labels": ["audit", "legalis"],
        } })
    }

    /// Exports an audit record as a Jira issue JSON.
    pub fn export_issue(
        &self,
        record: &AuditRecord,
        priority: IssuePriority,
    ) -> AuditResult<String> {
        let issue = self.to_jira_issue(record, priority);
        serde_json::to_string(&issue).map_err(|e| AuditError::ExportError(e.to_string()))
    }

    /// Exports multiple audit records as Jira issues.
    pub fn export_issues(
        &self,
        records: &[AuditRecord],
        priority: IssuePriority,
    ) -> AuditResult<Vec<String>> {
        records
            .iter()
            .map(|record| self.export_issue(record, priority))
            .collect()
    }

    /// Creates a batch issue creation payload.
    pub fn export_batch_issues(
        &self,
        records: &[AuditRecord],
        priority: IssuePriority,
    ) -> AuditResult<String> {
        let issues: Vec<serde_json::Value> = records
            .iter()
            .map(|record| self.to_jira_issue(record, priority))
            .collect();

        let payload = serde_json::json!({
            "issueUpdates": issues
        });

        serde_json::to_string(&payload).map_err(|e| AuditError::ExportError(e.to_string()))
    }

    fn base_url(&self) -> &str {
        self.config.base_url.trim_end_matches('/')
    }

    /// Returns the issue creation API endpoint URL.
    pub fn issue_endpoint(&self) -> String {
        format!("{}/rest/api/3/issue", self.base_url())
    }

    /// Returns the bulk issue creation API endpoint URL.
    pub fn bulk_issue_endpoint(&self) -> String {
        format!("{}/rest/api/3/issue/bulk", self.base_url())
    }

    /// Returns the search API endpoint URL.
    pub fn search_endpoint(&self) -> String {
        format!("{}/rest/api/3/search", self.base_url())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Actor, DecisionContext, DecisionResult, EventType};
    use std::collections::HashMap;
    use uuid::Uuid;

    fn create_test_record() -> AuditRecord {
        AuditRecord::new(
            EventType::AutomaticDecision,
            Actor::System {
                component: "test".to_string(),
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
    fn test_jira_config() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        )
        .with_issue_type("Bug".to_string());

        assert_eq!(config.base_url, "https://company.atlassian.net");
        assert_eq!(config.project_key, "LEG");
        assert_eq!(config.default_issue_type, "Bug");
    }

    #[test]
    fn test_issue_priority() {
        assert_eq!(IssuePriority::Highest.as_str(), "Highest");
        assert_eq!(IssuePriority::High.as_str(), "High");
        assert_eq!(IssuePriority::Medium.as_str(), "Medium");
        assert_eq!(IssuePriority::Low.as_str(), "Low");
        assert_eq!(IssuePriority::Lowest.as_str(), "Lowest");
    }

    #[test]
    fn test_export_issue() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);
        let record = create_test_record();

        let result = exporter.export_issue(&record, IssuePriority::Medium);
        assert!(result.is_ok());

        let json = result.unwrap();
        assert!(json.contains("\"summary\""));
        assert!(json.contains("\"description\""));
        assert!(json.contains("\"project\""));
        assert!(json.contains("\"LEG\""));
    }

    #[test]
    fn test_export_multiple_issues() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);

        let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();

        let result = exporter.export_issues(&records, IssuePriority::High);
        assert!(result.is_ok());

        let issues = result.unwrap();
        assert_eq!(issues.len(), 3);

        for issue in issues {
            assert!(issue.contains("\"summary\""));
            assert!(issue.contains("\"LEG\""));
        }
    }

    #[test]
    fn test_export_batch_issues() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);

        let records: Vec<AuditRecord> = (0..3).map(|_| create_test_record()).collect();

        let result = exporter.export_batch_issues(&records, IssuePriority::Lowest);
        assert!(result.is_ok());

        let batch = result.unwrap();
        assert!(batch.contains("\"issueUpdates\""));
        assert!(batch.contains("\"LEG\""));
    }

    #[test]
    fn test_jira_issue_structure() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);
        let record = create_test_record();

        let issue = exporter.to_jira_issue(&record, IssuePriority::High);

        let fields = &issue["fields"];
        assert_eq!(fields["project"]["key"], "LEG");
        assert!(fields["summary"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(fields["description"]["type"], "doc");
        assert_eq!(fields["description"]["version"], 1);
        assert_eq!(fields["issuetype"]["name"], "Task");
        assert_eq!(fields["priority"]["name"], "High");
        assert_eq!(fields["labels"][2], "statute:statute-123");
    }

    #[test]
    fn test_endpoint_urls() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);

        let issue_url = exporter.issue_endpoint();
        assert_eq!(issue_url, "https://company.atlassian.net/rest/api/3/issue");

        let bulk_url = exporter.bulk_issue_endpoint();
        assert_eq!(
            bulk_url,
            "https://company.atlassian.net/rest/api/3/issue/bulk"
        );

        let search_url = exporter.search_endpoint();
        assert_eq!(
            search_url,
            "https://company.atlassian.net/rest/api/3/search"
        );
    }

    #[test]
    fn test_issue_json_format() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);
        let record = create_test_record();

        let json = exporter
            .export_issue(&record, IssuePriority::Medium)
            .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert!(parsed.get("fields").is_some());
        let fields = parsed.get("fields").unwrap();
        assert!(fields.get("project").is_some());
        assert!(fields.get("summary").is_some());
        assert!(fields.get("description").is_some());
        assert!(fields.get("issuetype").is_some());
        assert!(fields.get("priority").is_some());
        assert!(fields.get("labels").is_some());
    }

    #[test]
    fn test_issue_description_format() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);
        let record = create_test_record();

        let issue = exporter.to_jira_issue(&record, IssuePriority::Low);

        // Verify Jira Wiki markup is used
        let content = &issue["fields"]["description"]["content"];
        assert_eq!(content[0]["type"], "heading");
        assert_eq!(content[1]["type"], "table");
        assert_eq!(content[3]["type"], "codeBlock");
    }

    #[test]
    fn test_issue_labels() {
        let config = JiraConfig::new(
            "https://company.atlassian.net".to_string(),
            "user@example.com".to_string(),
            "api_token".to_string(),
            "LEG".to_string(),
        );
        let exporter = JiraExporter::new(config);
        let record = create_test_record();

        let issue = exporter.to_jira_issue(&record, IssuePriority::Medium);

        let labels: Vec<String> =
            serde_json::from_value(issue["fields"]["labels"].clone()).unwrap();
        assert!(labels.contains(&"audit".to_string()));
        assert!(labels.contains(&"legalis".to_string()));
        assert!(labels.iter().any(|l| l.starts_with("statute:")));
    }
}
