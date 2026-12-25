//! Submission through a scripted transport and, with feature `net`, through
//! the gateway protocol against legalis-net's in-process HTTPS mock server.

use super::*;
use std::collections::VecDeque;
use std::sync::Mutex;

/// A transport that answers from a script and records what it was sent.
#[derive(Debug, Default)]
pub(super) struct ScriptedTransport {
    answers: Mutex<VecDeque<AuditResult<RegulatorReceipt>>>,
    submitted: Mutex<Vec<Uuid>>,
}

impl ScriptedTransport {
    pub(super) fn new(answers: Vec<AuditResult<RegulatorReceipt>>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            submitted: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn submitted(&self) -> Vec<Uuid> {
        self.submitted.lock().map(|s| s.clone()).unwrap_or_default()
    }

    fn next(&self) -> AuditResult<RegulatorReceipt> {
        self.answers
            .lock()
            .map_err(|_| AuditError::ExportError("poisoned".into()))?
            .pop_front()
            .unwrap_or_else(|| Err(AuditError::ExportError("script exhausted".into())))
    }
}

impl SubmissionTransport for ScriptedTransport {
    fn submit(
        &self,
        _endpoint: &SubmissionEndpoint,
        submission: &RegulatorySubmission,
    ) -> AuditResult<RegulatorReceipt> {
        if let Ok(mut s) = self.submitted.lock() {
            s.push(submission.id);
        }
        self.next()
    }

    fn status(
        &self,
        _endpoint: &SubmissionEndpoint,
        _receipt_number: &str,
    ) -> AuditResult<RegulatorReceipt> {
        self.next()
    }
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn report() -> ComplianceReport {
    ComplianceReport {
        total_decisions: 12,
        automatic_decisions: 9,
        discretionary_decisions: 2,
        human_overrides: 1,
        integrity_verified: true,
        generated_at: chrono::TimeZone::with_ymd_and_hms(&Utc, 2026, 12, 24, 9, 30, 0)
            .single()
            .unwrap_or_default(),
    }
}

fn clock() -> Arc<legalis_core::clock::FixedClock> {
    Arc::new(legalis_core::clock::FixedClock::new(report().generated_at))
}

fn gdpr_draft(api: &mut SubmissionApi) -> AuditResult<Uuid> {
    api.create_submission_with_metadata(
        "GDPR".into(),
        &[],
        &report(),
        SubmissionFormat::Json,
        HashMap::from([
            ("organization_id".to_string(), "ORG-1".to_string()),
            ("dpo_contact".to_string(), "dpo@example.org".to_string()),
        ]),
    )
}

#[test]
fn rejections_and_unknown_outcomes_are_not_success() -> TestResult {
    let rejected = RegulatorReceipt::new(
        "GW-9",
        AcknowledgementStatus::Rejected,
        Some("schema errors".into()),
    )?;
    let transport = Arc::new(ScriptedTransport::new(vec![
        Err(AuditError::outcome_unknown("connection reset")),
        Ok(rejected),
    ]));
    let mut api = SubmissionApi::new()
        .with_transport(transport)
        .with_clock(clock());
    let id = gdpr_draft(&mut api)?;

    let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
    assert!(err.is_outcome_unknown());
    let s = api.get_submission(id).ok_or("submission")?;
    assert_eq!(s.status, SubmissionStatus::Draft);
    assert!(s.submitted_at.is_none());
    assert!(!s.metadata.contains_key(RECEIPT_NUMBER_KEY));

    let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
    assert!(err.to_string().contains("schema errors"), "{err}");
    let s = api.get_submission(id).ok_or("submission")?;
    assert_eq!(s.status, SubmissionStatus::Rejected);
    assert_eq!(
        s.metadata.get(RECEIPT_NUMBER_KEY).map(String::as_str),
        Some("GW-9")
    );
    assert!(api.confirm_submission(id).is_err());
    Ok(())
}

#[test]
fn metadata_rules() -> TestResult {
    let mut api = SubmissionApi::new();
    let id = gdpr_draft(&mut api)?;
    assert!(api.set_metadata(id, RECEIPT_NUMBER_KEY, "forged").is_err());
    assert!(api.set_metadata(Uuid::nil(), "a", "b").is_err());
    let reserved = HashMap::from([(SUBMITTED_TO_KEY.to_string(), "x".to_string())]);
    assert!(
        api.create_submission_with_metadata(
            "X".into(),
            &[],
            &report(),
            SubmissionFormat::Csv,
            reserved
        )
        .is_err()
    );
    let xbrl = api.create_submission_with_metadata(
        "SOX".into(),
        &[],
        &report(),
        SubmissionFormat::Xbrl,
        HashMap::from([("cik".to_string(), "320193".to_string())]),
    )?;
    assert!(api.set_metadata(xbrl, "cik", "1").is_err());
    api.set_metadata(xbrl, "form_type", "10-K")?;
    // The default profiles have no URL.
    assert_eq!(api.endpoint("sec-edgar").map(|e| e.url.as_str()), Some(""));
    Ok(())
}

#[test]
fn receipt_numbers_are_one_safe_segment() {
    for good in ["GW-1", "a.b_c-9", "X"] {
        assert!(is_valid_receipt_number(good), "{good}");
    }
    let long = "a".repeat(129);
    for bad in [
        "",
        ".",
        "..",
        "../x",
        "a/b",
        "a b",
        "a%2e",
        "a?b",
        long.as_str(),
    ] {
        assert!(!is_valid_receipt_number(bad), "{bad}");
        assert!(RegulatorReceipt::new(bad, AcknowledgementStatus::Pending, None).is_err());
    }
}

#[cfg(feature = "net")]
mod gateway {
    use super::*;
    use legalis_net::test_util::{MockHttpServer, MockResponse};
    use serde_json::json;

    fn endpoint(server: &MockHttpServer, auth: bool) -> SubmissionEndpoint {
        SubmissionEndpoint {
            id: "gdpr-dpa".into(),
            name: "test gateway".into(),
            url: server.url("/gateway"),
            supported_formats: vec![SubmissionFormat::Json, SubmissionFormat::Xbrl],
            required_fields: vec!["organization_id".into()],
            authentication_required: auth,
        }
    }

    fn api(server: &MockHttpServer, transport: HttpSubmissionTransport) -> SubmissionApi {
        let mut api = SubmissionApi::new()
            .with_transport(Arc::new(transport))
            .with_clock(clock());
        api.register_endpoint(endpoint(server, true));
        api
    }

    fn transport(server: &MockHttpServer) -> HttpSubmissionTransport {
        HttpSubmissionTransport::new(server.client_options().no_proxy())
            .with_attempt_timeout(std::time::Duration::from_secs(10))
            .with_credentials(
                "gdpr-dpa",
                SubmissionCredentials::Bearer {
                    token: "s3cret".into(),
                },
            )
    }

    #[test]
    fn submission_and_confirmation_go_through_the_gateway() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/gateway").respond(MockResponse::json(
            202,
            &json!({"receipt_number": "GW-42", "status": "pending", "message": "queued"}),
        ));
        server.on("GET", "/gateway/GW-42").respond_sequence([
            MockResponse::json(
                200,
                &json!({"receipt_number": "GW-42", "status": "pending"}),
            ),
            MockResponse::json(
                200,
                &json!({"receipt_number": "GW-42", "status": "accepted"}),
            ),
        ]);
        let mut api = api(&server, transport(&server));
        let id = gdpr_draft(&mut api)?;

        let receipt = api.submit(id, "gdpr-dpa")?;
        assert_eq!(receipt.receipt_number, "GW-42");
        assert_eq!(receipt.status, SubmissionStatus::Submitted);
        assert_eq!(receipt.submitted_at, report().generated_at);

        let requests = server.requests();
        let post = &requests[0];
        assert!(post.is_tls());
        assert_eq!(post.method(), "POST");
        assert_eq!(post.header("authorization"), Some("Bearer s3cret"));
        assert_eq!(
            post.header("idempotency-key"),
            Some(id.to_string().as_str())
        );
        let body: serde_json::Value = post.json()?;
        assert_eq!(body["protocol"], transport::GATEWAY_PROTOCOL);
        assert_eq!(body["submission_id"], id.to_string());
        assert_eq!(body["format"], "json");
        assert_eq!(body["metadata"]["organization_id"], "ORG-1");
        assert_eq!(body["metadata"].as_object().ok_or("metadata")?.len(), 2);
        assert!(
            body["content"]
                .as_str()
                .ok_or("content")?
                .contains("total_decisions")
        );

        // Pending: refused and still submitted.
        assert!(api.confirm_submission(id).is_err());
        assert_eq!(
            api.get_submission(id).ok_or("s")?.status,
            SubmissionStatus::Submitted
        );
        api.confirm_submission(id)?;
        let s = api.get_submission(id).ok_or("s")?;
        assert_eq!(s.status, SubmissionStatus::Confirmed);
        assert_eq!(
            s.metadata.get(REGULATOR_MESSAGE_KEY).map(String::as_str),
            Some("queued")
        );
        let last = server.requests();
        assert_eq!(last.len(), 3);
        assert_eq!(last[2].path(), "/gateway/GW-42");
        Ok(())
    }

    #[test]
    fn refusals_surface_and_leave_the_draft() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/gateway")
            .respond(MockResponse::text(422, "organization_id unknown"));
        let mut api = api(&server, transport(&server));
        let id = gdpr_draft(&mut api)?;
        let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
        assert!(err.to_string().contains("422"), "{err}");
        assert!(!err.is_outcome_unknown());
        assert_eq!(
            api.get_submission(id).ok_or("s")?.status,
            SubmissionStatus::Draft
        );
        Ok(())
    }

    #[test]
    fn lost_answers_are_outcome_unknown() -> TestResult {
        for response in [
            MockResponse::reset(),
            MockResponse::text(502, "bad gateway"),
        ] {
            let server = MockHttpServer::start_tls()?;
            server.on("POST", "/gateway").respond(response);
            let mut api = api(&server, transport(&server));
            let id = gdpr_draft(&mut api)?;
            let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
            assert!(err.is_outcome_unknown(), "{err}");
            assert_eq!(
                api.get_submission(id).ok_or("s")?.status,
                SubmissionStatus::Draft
            );
            assert_eq!(server.request_count(), 1, "not retried");
        }
        Ok(())
    }

    #[test]
    fn invalid_answers_are_not_receipts() -> TestResult {
        for answer in [
            json!({"receipt_number": "../admin", "status": "pending"}),
            json!({"receipt_number": "", "status": "pending"}),
            json!({"receipt_number": "GW-1", "status": "filed"}),
            json!({"status": "accepted"}),
        ] {
            let server = MockHttpServer::start_tls()?;
            server
                .on("POST", "/gateway")
                .respond(MockResponse::json(200, &answer));
            let mut api = api(&server, transport(&server));
            let id = gdpr_draft(&mut api)?;
            assert!(api.submit(id, "gdpr-dpa").is_err(), "{answer}");
            assert_eq!(
                api.get_submission(id).ok_or("s")?.status,
                SubmissionStatus::Draft
            );
        }
        // A status answer for another receipt.
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/gateway").respond(MockResponse::json(
            200,
            &json!({"receipt_number": "GW-5", "status": "pending"}),
        ));
        server
            .on("GET", "/gateway/GW-5")
            .respond(MockResponse::json(
                200,
                &json!({"receipt_number": "GW-6", "status": "accepted"}),
            ));
        let mut api = api(&server, transport(&server));
        let id = gdpr_draft(&mut api)?;
        api.submit(id, "gdpr-dpa")?;
        assert!(api.confirm_submission(id).is_err());
        assert_eq!(
            api.get_submission(id).ok_or("s")?.status,
            SubmissionStatus::Submitted
        );
        Ok(())
    }

    #[test]
    fn missing_configuration_is_not_configured() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        // No credentials for an endpoint that requires them.
        let bare = HttpSubmissionTransport::new(server.client_options().no_proxy());
        let mut api = api(&server, bare);
        let id = gdpr_draft(&mut api)?;
        let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
        assert!(err.is_not_configured(), "{err}");
        assert_eq!(server.request_count(), 0);

        // The built-in profile has no URL.
        let mut api = SubmissionApi::new().with_transport(Arc::new(transport(&server)));
        let id = gdpr_draft(&mut api)?;
        let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
        assert!(err.is_not_configured(), "{err}");

        // Plain http is refused unless allowed explicitly.
        let plain = MockHttpServer::start()?;
        let mut api = SubmissionApi::new().with_transport(Arc::new(transport(&plain)));
        api.register_endpoint(endpoint(&plain, true));
        let id = gdpr_draft(&mut api)?;
        let err = api.submit(id, "gdpr-dpa").err().ok_or("must fail")?;
        assert!(err.to_string().contains("https"), "{err}");
        assert_eq!(plain.request_count(), 0);
        Ok(())
    }

    #[tokio::test(flavor = "current_thread")]
    async fn submitting_from_inside_a_runtime_does_not_panic() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server.on("POST", "/gateway").respond(MockResponse::json(
            200,
            &json!({"receipt_number": "GW-3", "status": "accepted"}),
        ));
        let mut api = api(&server, transport(&server));
        let id = gdpr_draft(&mut api)?;
        let receipt = api.submit(id, "gdpr-dpa")?;
        assert_eq!(receipt.status, SubmissionStatus::Confirmed);
        assert!(api.get_submission(id).ok_or("s")?.confirmed_at.is_some());
        Ok(())
    }

    #[test]
    fn credentials_are_redacted() {
        let creds = SubmissionCredentials::Basic {
            username: "filer".into(),
            password: "hunter2".into(),
        };
        let text = format!("{creds:?}");
        assert!(text.contains("filer") && !text.contains("hunter2"));
        let t = HttpSubmissionTransport::default().with_credentials(
            "x",
            SubmissionCredentials::ApiKey {
                header: "X-Key".into(),
                key: "k-123".into(),
            },
        );
        assert!(!format!("{t:?}").contains("k-123"));
    }
}
