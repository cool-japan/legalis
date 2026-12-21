//! SMTP submission client against the in-process mock SMTP server.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use base64::Engine as _;
use legalis_net::NetError;
use legalis_net::smtp::{
    Attachment, AuthMechanism, Envelope, Mailbox, Message, SmtpClient, SmtpCredentials, SmtpError,
    SmtpStep, SmtpTimeouts, TlsMode,
};
use legalis_net::test_util::smtp::{MockSmtpServer, SmtpFault};
use legalis_net::test_util::{ManualClock, ScriptedRandom, TestPki};

const WAIT: Duration = Duration::from_secs(10);
const PASSWORD: &str = "pa55-w0rd-SECRET";

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn message() -> Result<Message, NetError> {
    Message::builder()
        .from(Mailbox::new("sender@example.com")?.with_name("Légalis Sender")?)
        .to(Mailbox::new("alice@example.org")?)
        .cc(Mailbox::new("bob@example.org")?)
        .bcc(Mailbox::new("hidden@example.org")?)
        .subject("Quarterly filing")
        .text("Hello,\nthe filing is attached.\n.\n")
        .clock(Arc::new(ManualClock::starting_at(
            UNIX_EPOCH + Duration::from_secs(1_797_930_300),
        )))
        .random(Arc::new(ScriptedRandom::new([1, 2, 3, 4, 5, 6])))
        .build()
}

fn client_for(server: &MockSmtpServer) -> Result<legalis_net::smtp::SmtpClientBuilder, NetError> {
    let mut builder = SmtpClient::builder("localhost", server.port())
        .timeouts(SmtpTimeouts::uniform(Duration::from_secs(5)));
    if let Some(tls) = server.tls_options() {
        builder = builder.tls_options(tls);
    }
    Ok(builder)
}

fn smtp_error(err: &NetError) -> Option<&SmtpError> {
    match err {
        NetError::Smtp(inner) => Some(inner),
        _ => None,
    }
}

fn assert_no_secret(err: &NetError) {
    let shown = format!("{err} {err:?}");
    let plain = base64::engine::general_purpose::STANDARD.encode(format!("\0alice\0{PASSWORD}"));
    let login = base64::engine::general_purpose::STANDARD.encode(PASSWORD);
    assert!(!shown.contains(PASSWORD), "password leaked: {shown}");
    assert!(!shown.contains(&plain), "PLAIN token leaked: {shown}");
    assert!(!shown.contains(&login), "LOGIN token leaked: {shown}");
}

#[tokio::test]
async fn starttls_auth_plain_delivers_to_every_recipient_and_hides_bcc() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .credentials("alice", PASSWORD)
        .start()?;
    let client = client_for(&server)?
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?;
    let report = client.send(&message()?).await?;
    assert_eq!(report.accepted().len(), 3);
    assert!(report.rejected().is_empty());
    assert_eq!(report.reply().code(), 250);
    assert!(report.tls());
    assert_eq!(report.auth_mechanism(), Some(AuthMechanism::Plain));

    let mails = server.wait_for_messages(1, WAIT)?;
    let mail = &mails[0];
    assert_eq!(mail.mail_from(), "sender@example.com");
    assert_eq!(
        mail.rcpt_to(),
        ["alice@example.org", "bob@example.org", "hidden@example.org"]
    );
    assert!(mail.tls());
    assert_eq!(mail.authenticated_as(), Some("alice"));
    let data = mail.data_text();
    assert!(data.contains("To: alice@example.org\r\n"));
    assert!(data.contains("Cc: bob@example.org\r\n"));
    assert!(!data.contains("hidden@example.org"), "Bcc leaked: {data}");
    assert!(!data.to_ascii_lowercase().contains("bcc:"));
    assert!(data.contains("Date: Tue, 22 Dec 2026 09:05:00 +0000\r\n"));
    assert!(data.contains("Subject: Quarterly filing\r\n"));
    assert!(data.contains("From: =?utf-8?b?"));
    assert!(data.contains("Message-ID: <"));
    // The lone "." line of the body survived dot-stuffing.
    assert!(data.contains("\r\n.\r\n"));

    // The client spoke EHLO twice (before and after STARTTLS) and quit.
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    let ehlos = lines.iter().filter(|l| l.starts_with("EHLO ")).count();
    assert_eq!(ehlos, 2);
    assert_eq!(lines.last().map(String::as_str), Some("QUIT"));
    Ok(())
}

#[tokio::test]
async fn auth_login_is_used_when_plain_is_not_offered() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .credentials("alice", PASSWORD)
        .auth_mechanisms(&["LOGIN"])
        .start()?;
    let client = client_for(&server)?
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?;
    let report = client.send(&message()?).await?;
    assert_eq!(report.auth_mechanism(), Some(AuthMechanism::Login));
    assert_eq!(
        server.wait_for_messages(1, WAIT)?[0].authenticated_as(),
        Some("alice")
    );
    Ok(())
}

#[tokio::test]
async fn implicit_tls_session() -> TestResult {
    let server = MockSmtpServer::builder()
        .implicit_tls()
        .credentials("alice", PASSWORD)
        .start()?;
    let client = client_for(&server)?
        .tls_mode(TlsMode::Implicit)
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?;
    let report = client.send(&message()?).await?;
    assert!(report.tls());
    let mails = server.wait_for_messages(1, WAIT)?;
    assert!(mails[0].tls());
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(!lines.iter().any(|l| l == "STARTTLS"));
    Ok(())
}

#[tokio::test]
async fn required_tls_is_never_downgraded_to_clear_text() -> TestResult {
    // The server does not offer STARTTLS; the default mode requires it.
    let server = MockSmtpServer::builder()
        .credentials("alice", PASSWORD)
        .start()?;
    let client = SmtpClient::builder("localhost", server.port())
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .timeouts(SmtpTimeouts::uniform(Duration::from_secs(5)))
        .build()?;
    let err = client.send(&message()?).await.err().ok_or("must fail")?;
    assert!(
        matches!(
            smtp_error(&err),
            Some(SmtpError::StartTlsUnavailable { .. })
        ),
        "{err:?}"
    );
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(
        lines
            .iter()
            .all(|l| !l.starts_with("AUTH") && !l.starts_with("MAIL") && !l.starts_with("RCPT"))
    );
    Ok(())
}

#[tokio::test]
async fn credentials_are_not_sent_in_clear_text_unless_allowed() -> TestResult {
    let server = MockSmtpServer::builder()
        .credentials("alice", PASSWORD)
        .start()?;
    let refused = SmtpClient::builder("localhost", server.port())
        .tls_mode(TlsMode::Plaintext)
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must refuse")?;
    assert!(matches!(
        smtp_error(&refused),
        Some(SmtpError::AuthRequiresTls)
    ));
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(lines.iter().all(|l| !l.starts_with("AUTH")));

    let allowed = SmtpClient::builder("localhost", server.port())
        .tls_mode(TlsMode::Plaintext)
        .allow_auth_without_tls(true)
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?
        .send(&message()?)
        .await?;
    assert!(!allowed.tls());
    assert_eq!(
        server.wait_for_messages(1, WAIT)?[0].authenticated_as(),
        Some("alice")
    );
    Ok(())
}

#[tokio::test]
async fn authentication_failure_is_typed_and_leaks_no_credential() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .credentials("alice", "the-right-one")
        .start()?;
    let client = client_for(&server)?
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?;
    let err = client.send(&message()?).await.err().ok_or("must fail")?;
    match smtp_error(&err) {
        Some(SmtpError::AuthenticationFailed { reply, .. }) => {
            assert_eq!(reply.code(), 535);
            assert_eq!(
                reply.enhanced_code().map(|c| c.to_string()),
                Some("5.7.8".into())
            );
        }
        other => panic!("expected an authentication failure, got {other:?}"),
    }
    assert!(err.to_string().contains("535"));
    assert_no_secret(&err);
    assert!(!format!("{client:?}").contains(PASSWORD));
    assert!(server.messages().is_empty());
    Ok(())
}

#[tokio::test]
async fn per_recipient_results_for_greylisting_and_rejection() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::greylist("bob@example.org"))
        .fault(SmtpFault::reject_recipient("hidden@example.org"))
        .start()?;
    let report = client_for(&server)?.build()?.send(&message()?).await?;
    assert_eq!(report.accepted().len(), 1);
    assert_eq!(report.accepted()[0].address(), "alice@example.org");
    let rejected = report.rejected();
    assert_eq!(rejected.len(), 2);
    let bob = rejected
        .iter()
        .find(|r| r.address() == "bob@example.org")
        .ok_or("bob")?;
    assert_eq!(bob.reply().code(), 450);
    assert!(bob.is_transient());
    let hidden = rejected
        .iter()
        .find(|r| r.address() == "hidden@example.org")
        .ok_or("hidden")?;
    assert_eq!(hidden.reply().code(), 550);
    assert!(!hidden.is_transient());
    assert_eq!(
        hidden.reply().enhanced_code().map(|c| c.to_string()),
        Some("5.1.1".into())
    );
    assert_eq!(
        server.wait_for_messages(1, WAIT)?[0].rcpt_to(),
        ["alice@example.org"]
    );
    Ok(())
}

#[tokio::test]
async fn every_recipient_rejected_is_an_error_and_no_data_is_sent() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::reject_recipient("alice@example.org"))
        .fault(SmtpFault::greylist("bob@example.org"))
        .fault(SmtpFault::reject_recipient("hidden@example.org"))
        .start()?;
    let err = client_for(&server)?
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must fail")?;
    match smtp_error(&err) {
        Some(SmtpError::AllRecipientsRejected { results, .. }) => assert_eq!(results.len(), 3),
        other => panic!("expected AllRecipientsRejected, got {other:?}"),
    }
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(!lines.iter().any(|l| l == "DATA"));
    assert!(lines.iter().any(|l| l == "RSET"));
    Ok(())
}

#[tokio::test]
async fn connection_dropped_during_data_is_an_error() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::drop_during_data(2))
        .start()?;
    let err = client_for(&server)?
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("a dropped connection must not be reported as delivered")?;
    assert!(
        matches!(
            err,
            NetError::Transport { .. } | NetError::Protocol { .. } | NetError::Timeout { .. }
        ),
        "{err:?}"
    );
    assert!(server.messages().is_empty());
    Ok(())
}

#[tokio::test]
async fn greeting_timeout() -> TestResult {
    let server = MockSmtpServer::builder()
        .fault(SmtpFault::stall_greeting())
        .start()?;
    let client = SmtpClient::builder("localhost", server.port())
        .tls_mode(TlsMode::Plaintext)
        .timeouts(
            SmtpTimeouts::uniform(Duration::from_secs(5)).greeting(Duration::from_millis(200)),
        )
        .build()?;
    let err = client
        .send(&message()?)
        .await
        .err()
        .ok_or("must time out")?;
    assert!(err.is_timeout(), "{err:?}");
    assert!(err.to_string().contains("greeting"), "{err}");
    Ok(())
}

#[tokio::test]
async fn server_side_rejection_of_the_message() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::reject_data(554, "5.6.0 content rejected"))
        .start()?;
    let err = client_for(&server)?
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must fail")?;
    match smtp_error(&err) {
        Some(SmtpError::Rejected { command, reply, .. }) => {
            assert_eq!(*command, SmtpStep::DataEnd);
            assert_eq!(command.to_string(), "end of data");
            assert_eq!(reply.code(), 554);
            assert!(reply.is_permanent());
        }
        other => panic!("expected Rejected, got {other:?}"),
    }
    Ok(())
}

#[tokio::test]
async fn malformed_server_reply_is_a_protocol_error() -> TestResult {
    let server = MockSmtpServer::builder()
        .fault(SmtpFault::raw_greeting("hello, I am not SMTP"))
        .start()?;
    let err = SmtpClient::builder("localhost", server.port())
        .tls_mode(TlsMode::Plaintext)
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must fail")?;
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn untrusted_certificate_is_rejected() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .credentials("alice", PASSWORD)
        .start()?;
    let other_ca = TestPki::generate()?;
    let err = SmtpClient::builder("localhost", server.port())
        .tls_options(other_ca.tls_options())
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .timeouts(SmtpTimeouts::uniform(Duration::from_secs(5)))
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must reject the certificate")?;
    assert!(
        matches!(
            err,
            NetError::Transport {
                kind: legalis_net::TransportKind::Tls,
                ..
            }
        ),
        "{err:?}"
    );
    assert!(legalis_net::is_certificate_error(&err));
    assert_no_secret(&err);
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(lines.iter().all(|l| !l.starts_with("AUTH")));
    Ok(())
}

#[tokio::test]
async fn plaintext_injected_after_starttls_is_refused() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .fault(SmtpFault::inject_after_starttls("250 injected"))
        .start()?;
    let err = client_for(&server)?
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must fail")?;
    assert!(matches!(err, NetError::Protocol { .. }), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn raw_messages_are_dot_stuffed_and_crlf_normalised() -> TestResult {
    let server = MockSmtpServer::builder().starttls().start()?;
    let envelope = Envelope::new(
        Mailbox::new("sender@example.com")?,
        vec![Mailbox::new("alice@example.org")?],
    )?;
    let raw = b"Subject: raw\n\n.leading dot\r\n..two dots\rbare cr\nend".to_vec();
    client_for(&server)?
        .build()?
        .send_raw(&envelope, &raw)
        .await?;
    let mails = server.wait_for_messages(1, WAIT)?;
    assert_eq!(
        mails[0].data_text(),
        "Subject: raw\r\n\r\n.leading dot\r\n..two dots\r\nbare cr\r\nend\r\n"
    );
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(lines.iter().any(|l| l == "..leading dot"));
    assert!(lines.iter().any(|l| l == "...two dots"));
    Ok(())
}

#[tokio::test]
async fn size_extension_limit_is_enforced_before_data() -> TestResult {
    let server = MockSmtpServer::builder()
        .starttls()
        .size_limit(64)
        .start()?;
    let err = client_for(&server)?
        .build()?
        .send(&message()?)
        .await
        .err()
        .ok_or("must fail")?;
    assert!(
        matches!(
            smtp_error(&err),
            Some(SmtpError::MessageTooLarge { limit: 64, .. })
        ),
        "{err:?}"
    );
    let lines = server.wait_for_sessions(1, WAIT)?[0].received().to_vec();
    assert!(!lines.iter().any(|l| l.starts_with("MAIL")));
    Ok(())
}

#[tokio::test]
async fn attachments_are_sent_as_multipart_mixed() -> TestResult {
    let server = MockSmtpServer::builder().starttls().start()?;
    let message = Message::builder()
        .from(Mailbox::new("sender@example.com")?)
        .to(Mailbox::new("alice@example.org")?)
        .subject("Report")
        .text("See attached.")
        .attachment(Attachment::new(
            "résumé.pdf",
            "application/pdf",
            vec![0_u8, 1, 2, 255],
        )?)
        .build()?;
    client_for(&server)?.build()?.send(&message).await?;
    let data = server.wait_for_messages(1, WAIT)?[0].data_text();
    assert!(data.contains("Content-Type: multipart/mixed; boundary=\""));
    assert!(data.contains("Content-Type: application/pdf"));
    assert!(data.contains("filename*=utf-8''r%C3%A9sum%C3%A9.pdf"));
    assert!(data.contains("AAEC/w=="));
    Ok(())
}

/// Collects everything a tracing subscriber writes.
#[derive(Clone, Default)]
struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for Capture {
    type Writer = Capture;

    fn make_writer(&'a self) -> Self::Writer {
        self.clone()
    }
}

#[tokio::test]
async fn trace_logs_never_contain_credentials() -> TestResult {
    let capture = Capture::default();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(capture.clone())
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let server = MockSmtpServer::builder()
        .starttls()
        .credentials("alice", PASSWORD)
        .start()?;
    client_for(&server)?
        .credentials(SmtpCredentials::new("alice", PASSWORD))
        .build()?
        .send(&message()?)
        .await?;
    let failed = client_for(&server)?
        .credentials(SmtpCredentials::new("alice", format!("{PASSWORD}-wrong")))
        .auth_mechanisms(&[AuthMechanism::Login])
        .build()?
        .send(&message()?)
        .await;
    assert!(failed.is_err());

    let logs = String::from_utf8_lossy(
        &capture
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
    .into_owned();
    assert!(
        logs.contains("SMTP reply"),
        "the capture must see the client's logs"
    );
    let plain = base64::engine::general_purpose::STANDARD.encode(format!("\0alice\0{PASSWORD}"));
    let login = base64::engine::general_purpose::STANDARD.encode(format!("{PASSWORD}-wrong"));
    for secret in [PASSWORD, plain.as_str(), login.as_str()] {
        assert!(!logs.contains(secret), "a credential reached the logs");
    }
    Ok(())
}
