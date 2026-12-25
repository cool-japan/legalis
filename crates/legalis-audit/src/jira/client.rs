//! Creating issues through the Jira Cloud REST API v3.

use super::{IssuePriority, JiraExporter};
use crate::net_export;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::{Request, Response};
use std::time::Duration;
use uuid::Uuid;

/// Most issues in one bulk request (Jira's limit).
pub const MAX_BULK_ISSUES: usize = 50;

/// An issue that Jira created.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CreatedIssue {
    /// The audit record the issue is about.
    pub record_id: Uuid,
    /// Jira's id.
    pub id: String,
    /// The issue key (`LEG-24`).
    pub key: String,
}

/// An issue of a bulk request that Jira refused.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct JiraIssueFailure {
    /// The audit record without an issue.
    pub record_id: Uuid,
    /// Jira's reasons.
    pub reason: String,
}

/// The outcome of [`JiraExporter::create_issues`]: Jira answers a bulk
/// request with success when at least one issue was created.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
#[must_use = "a bulk request can create some issues and refuse others"]
pub struct JiraBulkOutcome {
    /// The created issues, in the order of the records.
    pub created: Vec<CreatedIssue>,
    /// The refused ones.
    pub failed: Vec<JiraIssueFailure>,
}

impl JiraBulkOutcome {
    /// Whether every record has an issue.
    pub fn is_complete(&self) -> bool {
        self.failed.is_empty()
    }
}

#[derive(serde::Deserialize)]
struct Issue {
    id: String,
    key: String,
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ElementFailure {
    failed_element_number: usize,
    #[serde(default)]
    element_errors: serde_json::Value,
}

#[derive(serde::Deserialize)]
struct BulkAnswer {
    #[serde(default)]
    issues: Vec<Issue>,
    #[serde(default)]
    errors: Vec<ElementFailure>,
}

impl JiraExporter {
    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// The limit of one request (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.http.attempt_timeout = timeout;
        self
    }

    /// Creates an issue for `record`, blocking the calling thread (also
    /// inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`JiraExporter::create_issue_async`].
    pub fn create_issue(
        &self,
        record: &AuditRecord,
        priority: IssuePriority,
    ) -> AuditResult<CreatedIssue> {
        net_export::block_on(|| self.create_issue_async(record, priority))
    }

    /// Creates an issue for `record`.
    ///
    /// # Errors
    ///
    /// A not-configured error without a base URL, project or credentials;
    /// [`AuditError::ExportError`] with Jira's reasons for a refused request;
    /// an outcome-unknown error when the issue may or may not have been
    /// created. Nothing is retried: every request creates an issue.
    pub async fn create_issue_async(
        &self,
        record: &AuditRecord,
        priority: IssuePriority,
    ) -> AuditResult<CreatedIssue> {
        let response = self
            .post(&self.issue_endpoint(), self.export_issue(record, priority)?)
            .await?;
        let issue: Issue = response.json().map_err(|_| not_jira())?;
        Ok(CreatedIssue {
            record_id: record.id,
            id: issue.id,
            key: issue.key,
        })
    }

    /// Creates an issue from a summary and a plain-text description (no audit
    /// record), blocking the calling thread, and returns its key. Used for
    /// compliance tickets ([`crate::response::TicketClient`]).
    ///
    /// # Errors
    ///
    /// As [`JiraExporter::create_issue_async`].
    pub fn create_ticket(&self, summary: &str, description: &str) -> AuditResult<String> {
        let body = serde_json::to_string(&self.ticket_request(summary, description))?;
        net_export::block_on(|| async {
            let response = self.post(&self.issue_endpoint(), body).await?;
            let issue: Issue = response.json().map_err(|_| not_jira())?;
            Ok(issue.key)
        })
    }

    /// Creates one issue per record with bulk requests, blocking the calling
    /// thread (also inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`JiraExporter::create_issues_async`].
    pub fn create_issues(
        &self,
        records: &[AuditRecord],
        priority: IssuePriority,
    ) -> AuditResult<JiraBulkOutcome> {
        net_export::block_on(|| self.create_issues_async(records, priority))
    }

    /// Creates one issue per record with bulk requests of at most
    /// [`MAX_BULK_ISSUES`]. Issues that Jira refused are in
    /// [`JiraBulkOutcome::failed`].
    ///
    /// # Errors
    ///
    /// As [`JiraExporter::create_issue_async`] for a request that failed as a
    /// whole (also when Jira refused all of its issues); the message names
    /// the issues that earlier requests created.
    pub async fn create_issues_async(
        &self,
        records: &[AuditRecord],
        priority: IssuePriority,
    ) -> AuditResult<JiraBulkOutcome> {
        let mut outcome = JiraBulkOutcome::default();
        for (requests, chunk) in records.chunks(MAX_BULK_ISSUES).enumerate() {
            let sent = match self.export_batch_issues(chunk, priority) {
                Ok(body) => self.post(&self.bulk_issue_endpoint(), body).await,
                Err(e) => Err(e),
            };
            sent.and_then(|response| response.json().map_err(|_| not_jira()))
                .and_then(|answer| assign(answer, chunk, &mut outcome))
                .map_err(|e| with_created(e, &outcome, requests))?;
        }
        Ok(outcome)
    }

    async fn post(&self, url: &str, body: String) -> AuditResult<Response> {
        net_export::endpoint(&self.config.base_url, false, "Jira")?;
        if self.config.project_key.trim().is_empty() {
            return Err(AuditError::not_configured("Jira project key"));
        }
        let authorization =
            net_export::basic_auth(&self.config.username, &self.config.api_token, "Jira")?;
        let request = Request::post(url)?
            .header("Authorization", &authorization)?
            .header("Accept", "application/json")?
            .body(body.into_bytes(), "application/json")?;
        self.http
            .client()?
            .send(request)
            .await
            .map_err(|e| net_export::classify(e, false, "Jira"))
    }
}

fn not_jira() -> AuditError {
    AuditError::outcome_unknown("Jira: the answer is not an answer of the issue API")
}

/// Adds the issues of earlier requests to an error.
fn with_created(err: AuditError, outcome: &JiraBulkOutcome, requests: usize) -> AuditError {
    match net_export::after_delivering(err, outcome.created.len(), requests) {
        AuditError::ExportError(m) if !outcome.created.is_empty() => {
            let keys: Vec<&str> = outcome.created.iter().map(|i| i.key.as_str()).collect();
            let keys = net_export::one_line(&keys.join(", "), 4000);
            AuditError::ExportError(format!("{m}; issues created: {keys}"))
        }
        other => other,
    }
}

/// Assigns the created issues, which Jira lists without a reference to the
/// request, to the records that did not fail.
fn assign(
    answer: BulkAnswer,
    records: &[AuditRecord],
    outcome: &mut JiraBulkOutcome,
) -> AuditResult<()> {
    let failures: std::collections::BTreeMap<usize, String> = answer
        .errors
        .into_iter()
        .map(|f| {
            let reason = net_export::one_line(&f.element_errors.to_string(), 500);
            (f.failed_element_number, reason)
        })
        .collect();
    let consistent = failures.keys().all(|&n| n < records.len())
        && failures.len() + answer.issues.len() == records.len();
    if !consistent {
        return Err(AuditError::outcome_unknown(format!(
            "Jira answered with {} issues and {} errors for {} records (keys: {})",
            answer.issues.len(),
            failures.len(),
            records.len(),
            net_export::one_line(
                &answer
                    .issues
                    .iter()
                    .map(|i| i.key.as_str())
                    .collect::<Vec<_>>()
                    .join(", "),
                500
            )
        )));
    }
    let mut issues = answer.issues.into_iter();
    for (n, record) in records.iter().enumerate() {
        match failures.get(&n) {
            Some(reason) => outcome.failed.push(JiraIssueFailure {
                record_id: record.id,
                reason: reason.clone(),
            }),
            None => outcome
                .created
                .extend(issues.next().map(|issue| CreatedIssue {
                    record_id: record.id,
                    id: issue.id,
                    key: issue.key,
                })),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::{JiraAuditField, JiraConfig};
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer) -> JiraExporter {
        JiraExporter::new(JiraConfig::new(
            server.url("/"),
            "a@example.com".into(),
            "tok".into(),
            "LEG".into(),
        ))
        .with_http_options(server.client_options())
        .with_attempt_timeout(Duration::from_secs(5))
    }

    #[test]
    fn an_issue_is_created_and_its_key_returned() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/rest/api/3/issue")
            .respond(MockResponse::text(
                201,
                r#"{"id":"10000","key":"LEG-24","self":"x"}"#,
            ));
        let mut record = sample(1);
        record.statute_id = "law 1\nb".into();
        let created = exporter(&server)
            .with_custom_field("customfield_10042", JiraAuditField::RecordId)
            .create_issue(&record, IssuePriority::High)?;
        assert_eq!(
            (created.id.as_str(), created.key.as_str()),
            ("10000", "LEG-24")
        );
        assert_eq!(created.record_id, record.id);
        let request = &server.requests()[0];
        // base64("a@example.com:tok"), computed with python3.
        assert_eq!(
            request.header("authorization"),
            Some("Basic YUBleGFtcGxlLmNvbTp0b2s=")
        );
        let body: serde_json::Value = request.json()?;
        assert_eq!(body["fields"]["customfield_10042"], record.id.to_string());
        assert_eq!(body["fields"]["labels"][2], "statute:law_1_b");
        assert_eq!(
            body["fields"]["summary"],
            "Audit Event: Automatic Decision - law 1 b"
        );
        assert_eq!(body["fields"]["description"]["type"], "doc");
        Ok(())
    }

    #[test]
    fn a_ticket_is_opened_from_text() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/rest/api/3/issue")
            .respond(MockResponse::text(201, r#"{"id":"1","key":"LEG-7"}"#));
        let key = crate::response::TicketClient::open_ticket(
            &exporter(&server),
            "Broken\nhashes",
            "two records",
        )?;
        assert_eq!(key, "LEG-7");
        let body: serde_json::Value = server.requests()[0].json()?;
        assert_eq!(body["fields"]["summary"], "Broken hashes");
        assert_eq!(body["fields"]["project"]["key"], "LEG");
        assert_eq!(
            body["fields"]["description"]["content"][0]["content"][0]["text"],
            "two records"
        );
        Ok(())
    }

    #[test]
    fn refusals_surface() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/rest/api/3/issue").respond_sequence([
            MockResponse::text(401, "Client must be authenticated"),
            MockResponse::text(400, r#"{"errorMessages":["Field 'priority' is required"]}"#),
            MockResponse::text(200, "<html></html>"),
        ]);
        let e = exporter(&server);
        let create = || {
            e.create_issue(&sample(1), IssuePriority::Low)
                .err()
                .ok_or("accepted")
        };
        assert!(create()?.to_string().contains("401"));
        assert!(create()?.to_string().contains("priority"));
        assert!(create()?.is_outcome_unknown());
        Ok(())
    }

    #[test]
    fn a_partly_refused_bulk_request_names_the_records() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/rest/api/3/issue/bulk")
            .respond_sequence([
                MockResponse::text(
                    201,
                    r#"{"issues":[{"id":"1","key":"LEG-1"},{"id":"2","key":"LEG-2"}],
                        "errors":[{"status":400,"failedElementNumber":1,
                                   "elementErrors":{"errors":{"issuetype":"invalid"}}}]}"#,
                ),
                MockResponse::text(201, r#"{"issues":[{"id":"1","key":"LEG-1"}],"errors":[]}"#),
            ]);
        let e = exporter(&server);
        let records: Vec<_> = (0..3).map(sample).collect();
        let outcome = e.create_issues(&records, IssuePriority::Low)?;
        assert!(!outcome.is_complete());
        assert_eq!(outcome.created[1].record_id, records[2].id);
        assert_eq!(outcome.created[1].key, "LEG-2");
        assert_eq!(outcome.failed[0].record_id, records[1].id);
        assert!(outcome.failed[0].reason.contains("issuetype"));
        // An answer that does not account for every record is no success.
        assert!(
            e.create_issues(&records, IssuePriority::Low)
                .is_err_and(|e| e.is_outcome_unknown())
        );
        Ok(())
    }

    #[test]
    fn bulk_requests_hold_at_most_fifty_issues() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/rest/api/3/issue/bulk")
            .respond_with(|request| {
                let body: serde_json::Value = request.json().unwrap_or_default();
                let n = body["issueUpdates"].as_array().map_or(0, Vec::len);
                let issues: Vec<_> = (0..n)
                    .map(|i| serde_json::json!({"id": i.to_string(), "key": format!("K-{i}")}))
                    .collect();
                MockResponse::json(201, &serde_json::json!({"issues": issues, "errors": []}))
            });
        let records: Vec<_> = (0..51).map(sample).collect();
        let outcome = exporter(&server).create_issues(&records, IssuePriority::Low)?;
        assert_eq!(outcome.created.len(), 51);
        assert_eq!(server.request_count(), 2);
        Ok(())
    }

    #[test]
    fn a_later_failure_names_the_issues_created_before() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let issues: Vec<_> = (0..50)
            .map(|i| serde_json::json!({"id": i.to_string(), "key": format!("K-{i}")}))
            .collect();
        server
            .on("POST", "/rest/api/3/issue/bulk")
            .respond_sequence([
                MockResponse::json(201, &serde_json::json!({"issues": issues, "errors": []})),
                MockResponse::reset(),
            ]);
        let records: Vec<_> = (0..51).map(sample).collect();
        let err = exporter(&server)
            .create_issues(&records, IssuePriority::Low)
            .err()
            .ok_or("no error")?;
        assert!(err.is_outcome_unknown(), "{err}");
        assert!(err.to_string().contains("K-0, K-1") && err.to_string().contains("K-49"));
        Ok(())
    }

    #[test]
    fn missing_settings_are_not_configured() {
        for (url, user, token, project) in [
            ("", "u", "t", "P"),
            ("https://j.example", "", "t", "P"),
            ("https://j.example", "u", "", "P"),
            ("https://j.example", "u", "t", ""),
        ] {
            let e = JiraExporter::new(JiraConfig::new(
                url.into(),
                user.into(),
                token.into(),
                project.into(),
            ));
            assert!(
                e.create_issue(&sample(1), IssuePriority::Low)
                    .is_err_and(|e| e.is_not_configured())
            );
        }
    }

    proptest::proptest! {
        /// Whatever the server answers: no panic, and an accepted answer
        /// accounts for every record once.
        #[test]
        fn mutated_bulk_answers_account_for_every_record(at in 0usize..200, with in 0u8..=255) {
            let mut bytes = br#"{"issues":[{"id":"1","key":"K-1"}],"errors":[{"status":400,"failedElementNumber":1,"elementErrors":{"errors":{"a":"b"}}}]}"#.to_vec();
            let at = at % bytes.len();
            bytes[at] = with;
            if let Ok(answer) = serde_json::from_slice::<BulkAnswer>(&bytes) {
                let records = [sample(0), sample(1)];
                let mut outcome = JiraBulkOutcome::default();
                if assign(answer, &records, &mut outcome).is_ok() {
                    proptest::prop_assert_eq!(outcome.created.len() + outcome.failed.len(), 2);
                }
            }
        }
    }
}
