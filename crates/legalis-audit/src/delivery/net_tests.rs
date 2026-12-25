//! Delivery against the in-process mock servers of legalis-net.

use super::*;
use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
use legalis_net::test_util::{ManualClock, MockHttpServer, MockResponse};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WALL: u64 = 1_798_000_000;

fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::starting_at(
        SystemTime::UNIX_EPOCH + Duration::from_secs(WALL),
    ))
}

fn deliverer(clock: &Arc<ManualClock>) -> ReportDeliverer {
    fast()
        .with_clock(clock.clone())
        .with_attempt_timeout(Duration::from_secs(5))
}

fn http_deliverer(server: &MockHttpServer, clock: &Arc<ManualClock>) -> ReportDeliverer {
    deliverer(clock).with_http_options(server.client_options())
}

fn email(port: u16, username: Option<&str>) -> DeliveryDestination {
    DeliveryDestination::Email {
        to: vec!["counsel@example.org".into()],
        cc: Some(vec!["registry@example.org".into()]),
        subject: "Quarterly audit".into(),
        body: "The report is attached.".into(),
        smtp_server: "localhost".into(),
        smtp_port: port,
        username: username.map(str::to_string),
        password: None,
    }
}

// ---------------------------------------------------------------------------
// E-mail
// ---------------------------------------------------------------------------

#[test]
fn email_is_submitted_over_starttls_with_the_report_attached() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let server = MockSmtpServer::builder().starttls().start()?;
    let clock = clock();
    let d = deliverer(&clock)
        .with_smtp_tls_options(server.tls_options().ok_or("TLS")?)
        .with_email_sender("audit@example.com");
    let config = DeliveryConfig::new(email(server.port(), None));
    let result = d.deliver(&report, &config)?;
    assert!(result.success);
    let mails = server.wait_for_messages(1, Duration::from_secs(5))?;
    assert_eq!(mails.len(), 1);
    assert!(mails[0].tls());
    assert_eq!(mails[0].mail_from(), "audit@example.com");
    assert_eq!(
        mails[0].rcpt_to(),
        ["counsel@example.org", "registry@example.org"]
    );
    let data = mails[0].data_text();
    assert!(data.contains("Subject: Quarterly audit"), "{data}");
    assert!(data.contains("report.txt"));
    assert!(data.contains(&legalis_crypto::encoding::base64_encode(REPORT)));
    assert_eq!(
        result.metadata.get("recipients").map(String::as_str),
        Some("counsel@example.org, registry@example.org")
    );
    Ok(())
}

#[test]
fn email_refuses_a_server_without_starttls_and_a_missing_sender() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let plain = MockSmtpServer::builder().start()?;
    let clock = clock();
    let config = DeliveryConfig::new(email(plain.port(), None)).with_retry(3, 1);
    let d = deliverer(&clock).with_email_sender("audit@example.com");
    let err = d.deliver(&report, &config).err().ok_or("must fail")?;
    assert!(err.to_string().contains("STARTTLS"), "{err}");
    assert!(plain.messages().is_empty());
    assert!(clock.sleeps().is_empty(), "a refusal is not retried");

    // No sender and a user name that is not an address.
    let config = DeliveryConfig::new(email(plain.port(), Some("svc-account")));
    let err = deliverer(&clock)
        .deliver(&report, &config)
        .err()
        .ok_or("must fail")?;
    assert!(err.is_not_configured(), "{err}");
    // The 0.1.6 entry point reports it in the result.
    let result = DeliveryService::deliver_with(&deliverer(&clock), &report, &config);
    assert!(!result.success);
    assert_eq!(
        result.metadata.get("failure").map(String::as_str),
        Some("not_configured")
    );
    Ok(())
}

#[test]
fn transient_rejections_are_retried_and_lost_data_is_outcome_unknown() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let clock = clock();

    let grey = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::greylist("counsel@example.org"))
        .fault(SmtpFault::greylist("registry@example.org"))
        .start()?;
    let d = deliverer(&clock)
        .with_smtp_tls_options(grey.tls_options().ok_or("TLS")?)
        .with_email_sender("audit@example.com");
    let config = DeliveryConfig::new(email(grey.port(), None)).with_retry(3, 7);
    let result = DeliveryService::deliver_with(&d, &report, &config);
    assert!(!result.success);
    assert_eq!(result.attempts, 3);
    assert_eq!(
        clock.sleeps(),
        vec![Duration::from_secs(7), Duration::from_secs(7)]
    );

    let dropping = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::drop_during_data(3))
        .start()?;
    let clock = self::clock();
    let d = deliverer(&clock)
        .with_smtp_tls_options(dropping.tls_options().ok_or("TLS")?)
        .with_email_sender("audit@example.com");
    let config = DeliveryConfig::new(email(dropping.port(), None)).with_retry(3, 7);
    let err = d.deliver(&report, &config).err().ok_or("must fail")?;
    assert!(err.is_outcome_unknown(), "{err}");
    assert!(clock.sleeps().is_empty(), "never retried");
    let result = DeliveryService::deliver_with(&d, &report, &config);
    assert_eq!(
        result.metadata.get("failure").map(String::as_str),
        Some("outcome_unknown")
    );
    assert_eq!(result.attempts, 1);
    Ok(())
}

// ---------------------------------------------------------------------------
// S3
// ---------------------------------------------------------------------------

#[cfg(feature = "blob-s3")]
#[test]
fn s3_upload_is_signed_and_stored() -> TestResult {
    use legalis_net::test_util::blob::MockS3;
    let dir = tempdir()?;
    let report = report_file(&dir);
    let s3 = MockS3::start("eu-west-1", "audit-reports", "AKIDEXAMPLE", "s3cr3t")?;
    // legalis-net's MockS3 checks the signature date against the system
    // clock (as S3 does, 15 minutes of skew) and takes no injected clock,
    // so this one test starts its manual clock at the current time; the
    // test asserts nothing about time.
    let clock = Arc::new(ManualClock::new());
    let d = deliverer(&clock).with_http_options(s3.client_options());
    let destination = |secret: &str| DeliveryDestination::S3 {
        bucket: "audit-reports".into(),
        key_prefix: "/reports/2026/".into(),
        region: "eu-west-1".into(),
        endpoint: Some(s3.endpoint()),
        access_key: "AKIDEXAMPLE".into(),
        secret_key: secret.into(),
    };
    let config = DeliveryConfig::new(destination("s3cr3t"));
    let result = d.deliver(&report, &config)?;
    assert_eq!(
        result.metadata.get("key").map(String::as_str),
        Some("reports/2026/report.txt")
    );
    assert_eq!(s3.object("reports/2026/report.txt"), Some(REPORT.to_vec()));
    assert!(s3.verified_signatures() >= 1);

    // A wrong secret: the store refuses, nothing is stored, no retry.
    let config = DeliveryConfig::new(destination("wrong")).with_retry(3, 1);
    let before = s3.requests().len();
    assert!(d.deliver(&report, &config).is_err());
    assert_eq!(s3.requests().len(), before + 1);

    // No credentials at all.
    let config = DeliveryConfig::new(DeliveryDestination::S3 {
        bucket: "audit-reports".into(),
        key_prefix: String::new(),
        region: "eu-west-1".into(),
        endpoint: Some(s3.endpoint()),
        access_key: String::new(),
        secret_key: String::new(),
    });
    assert!(
        d.deliver(&report, &config)
            .err()
            .is_some_and(|e| e.is_not_configured())
    );
    Ok(())
}

#[test]
fn object_keys_have_no_empty_segments() {
    assert_eq!(channels::object_key("", "r.pdf"), "r.pdf");
    assert_eq!(channels::object_key("/a/b/", "r.pdf"), "a/b/r.pdf");
    assert_eq!(channels::object_key("a", "r.pdf"), "a/r.pdf");
}

// ---------------------------------------------------------------------------
// Webhook
// ---------------------------------------------------------------------------

fn webhook(server: &MockHttpServer, method: HttpMethod) -> DeliveryDestination {
    DeliveryDestination::Webhook {
        url: server.url("/hooks/audit"),
        method,
        headers: HashMap::from([("X-Tenant".to_string(), "acme".to_string())]),
        authentication: Some(WebhookAuth::Bearer {
            token: "tok-1".into(),
        }),
    }
}

#[test]
fn webhook_posts_the_report_and_fails_on_errors() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let server = MockHttpServer::start()?;
    server.on("POST", "/hooks/audit").respond_sequence([
        MockResponse::text(200, "thanks"),
        MockResponse::text(500, "boom"),
    ]);
    let clock = clock();
    let d = http_deliverer(&server, &clock);
    let config = DeliveryConfig::new(webhook(&server, HttpMethod::Post)).with_retry(3, 2);
    let result = d.deliver(&report, &config)?;
    assert_eq!(
        result.metadata.get("status").map(String::as_str),
        Some("200")
    );
    let requests = server.requests();
    assert_eq!(requests[0].body(), REPORT);
    assert_eq!(requests[0].header("authorization"), Some("Bearer tok-1"));
    assert_eq!(requests[0].header("x-tenant"), Some("acme"));
    assert_eq!(requests[0].header("content-type"), Some("text/plain"));

    // A 500 to an unsigned POST: a failure, and not repeated (it may have
    // been processed).
    let err = d.deliver(&report, &config).err().ok_or("must fail")?;
    assert!(err.to_string().contains("500"), "{err}");
    assert_eq!(server.requests().len(), 2);

    // GET cannot carry the report.
    let config = DeliveryConfig::new(webhook(&server, HttpMethod::Get));
    assert!(d.deliver(&report, &config).is_err());
    assert_eq!(server.requests().len(), 2);
    Ok(())
}

#[test]
fn signed_webhooks_keep_their_event_id_across_retries() -> TestResult {
    use legalis_net::webhook::{WebhookSecret, verify};
    let dir = tempdir()?;
    let report = report_file(&dir);
    let server = MockHttpServer::start()?;
    server.on("POST", "/hooks/audit").respond_sequence([
        MockResponse::text(503, "busy"),
        MockResponse::text(502, "bad gateway"),
        MockResponse::text(200, "ok"),
    ]);
    let clock = clock();
    let secret = WebhookSecret::new(vec![7u8; 32])?;
    let d = http_deliverer(&server, &clock).with_webhook_signing_secret(secret.clone());
    let config = DeliveryConfig::new(webhook(&server, HttpMethod::Post)).with_retry(3, 4);
    let result = d.deliver(&report, &config)?;
    assert_eq!(result.attempts, 3);
    assert_eq!(
        clock.sleeps(),
        vec![Duration::from_secs(4), Duration::from_secs(4)]
    );
    let requests = server.requests();
    let ids: Vec<&str> = requests
        .iter()
        .filter_map(|r| r.header("legalis-event-id"))
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.iter().all(|id| *id == ids[0]));
    let last = requests.last().ok_or("no request")?;
    let header = last.header("legalis-signature").ok_or("unsigned")?;
    let now = SystemTime::UNIX_EPOCH + Duration::from_secs(WALL + 8);
    verify(
        header,
        ids[0],
        last.body(),
        &secret,
        Duration::from_secs(60),
        now,
    )?;
    // Another secret does not verify.
    let other = WebhookSecret::new(vec![8u8; 32])?;
    assert!(
        verify(
            header,
            ids[0],
            last.body(),
            &other,
            Duration::from_secs(60),
            now
        )
        .is_err()
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Slack and Teams
// ---------------------------------------------------------------------------

#[test]
fn slack_message_carries_the_report_and_checks_the_answer() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/services/T0/B0/secret")
        .respond_sequence([
            MockResponse::text(200, "ok"),
            MockResponse::text(400, "invalid_payload"),
            MockResponse::text(200, "no_text"),
        ]);
    let clock = clock();
    let d = http_deliverer(&server, &clock);
    let config = DeliveryConfig::new(DeliveryDestination::Slack {
        webhook_url: server.url("/services/T0/B0/secret"),
        channel: Some("#audit".into()),
        username: Some("auditor".into()),
        icon_emoji: None,
    });
    let result = d.deliver(&report, &config)?;
    assert_eq!(
        result.metadata.get("report_inline").map(String::as_str),
        Some("true")
    );
    assert!(!result.metadata.values().any(|v| v.contains("secret")));
    let body: serde_json::Value = server.requests()[0].json()?;
    let text = body["text"].as_str().ok_or("text")?;
    assert!(text.contains("quarterly audit report: 42 decisions"));
    assert!(text.contains(&legalis_crypto::hash::sha256(REPORT).to_hex()));
    assert_eq!(body["channel"], "#audit");
    assert_eq!(body["username"], "auditor");
    let err = d
        .deliver(&report, &config)
        .err()
        .ok_or("400 invalid_payload")?;
    assert!(err.to_string().contains("400"), "{err}");
    assert!(
        !err.to_string().contains("secret"),
        "webhook URL leaked: {err}"
    );
    let legacy = DeliveryService::deliver_with(&d, &report, &config);
    assert!(!legacy.success, "200 without ok");
    let text = format!("{:?} {:?}", legacy.error, legacy.metadata);
    assert!(!text.contains("secret"), "webhook URL leaked: {text}");
    Ok(())
}

#[test]
fn slack_escapes_markup_and_never_inlines_binary() {
    assert_eq!(
        channels::slack_escape("<b>&``` x"),
        "&lt;b&gt;&amp;`\u{200b}`` x"
    );
    let payload = client::Payload {
        content: vec![0, 159, 146, 150],
        file_name: "r.bin".into(),
        content_type: "application/octet-stream",
        sha256_hex: "00".into(),
        event_id: None,
    };
    let (body, inline) = channels::slack_payload(&payload, None, None, None);
    assert!(!inline);
    assert!(
        body["text"]
            .as_str()
            .is_some_and(|t| t.contains("not included"))
    );
    let (_, inline) = channels::teams_payload(&payload);
    assert!(!inline);
}

#[test]
fn teams_card_is_accepted_only_with_a_real_acknowledgement() -> TestResult {
    let dir = tempdir()?;
    let report = report_file(&dir);
    let server = MockHttpServer::start()?;
    server
        .on("POST", "/workflows/x-secret-sig")
        .respond_sequence([
            MockResponse::new(202),
            MockResponse::text(200, "1"),
            MockResponse::text(200, "Webhook message delivery failed with error: 413"),
            MockResponse::text(404, "gone"),
        ]);
    let clock = clock();
    let d = http_deliverer(&server, &clock);
    let config = DeliveryConfig::new(DeliveryDestination::Teams {
        webhook_url: server.url("/workflows/x-secret-sig"),
    });
    assert!(d.deliver(&report, &config)?.success);
    let body: serde_json::Value = server.requests()[0].json()?;
    assert_eq!(body["type"], "message");
    let card = &body["attachments"][0];
    assert_eq!(
        card["contentType"],
        "application/vnd.microsoft.card.adaptive"
    );
    assert_eq!(card["content"]["type"], "AdaptiveCard");
    assert!(
        card["content"]["body"][1]["text"]
            .as_str()
            .is_some_and(|t| t.contains("42 decisions"))
    );
    assert!(d.deliver(&report, &config)?.success, "legacy 200 \"1\"");
    assert!(d.deliver(&report, &config).is_err(), "legacy error text");
    let legacy = DeliveryService::deliver_with(&d, &report, &config);
    assert!(!legacy.success, "404");
    let text = format!("{:?}", legacy.error);
    assert!(text.contains("404"), "{text}");
    assert!(!text.contains("x-secret-sig"), "webhook URL leaked: {text}");
    Ok(())
}

#[test]
fn secret_webhook_paths_are_scrubbed_from_messages() {
    let url = "https://hooks.slack.com/services/T0AAA/B0BBB/abcdefSECRET";
    let text = format!("HTTP 400 from {url}: bad; path /services/T0AAA/B0BBB/abcdefSECRET");
    let clean = channels::scrub_text(&text, url);
    assert!(!clean.contains("abcdefSECRET"), "{clean}");
    assert!(clean.contains("hooks.slack.com"), "{clean}");
}

#[test]
fn smtp_timeout_steps_are_classified() {
    assert!(channels::timeout_before_data("smtp://h:25 (RCPT TO)"));
    assert!(channels::timeout_before_data("smtp://h:25 (connect)"));
    assert!(!channels::timeout_before_data("smtp://h:25 (end of data)"));
    assert!(!channels::timeout_before_data(
        "smtp://h:25 (message transfer)"
    ));
    assert_eq!(channels::header_safe("räport %.pdf"), "r%C3%A4port %25.pdf");
}
