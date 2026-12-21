//! Syslog client (RFC 5424 over UDP, TCP and TLS) against the mock
//! collectors.

use std::sync::Arc;
use std::time::{Duration, UNIX_EPOCH};

use legalis_net::NetError;
use legalis_net::syslog::{
    Facility, SdElement, Severity, SyslogClient, SyslogError, SyslogMessage, SyslogTimeouts,
};
use legalis_net::test_util::syslog::MockSyslogCollector;
use legalis_net::test_util::{ManualClock, TestPki};

const WAIT: Duration = Duration::from_secs(10);

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn clock() -> Arc<ManualClock> {
    // 2026-12-22T09:05:00Z
    Arc::new(ManualClock::starting_at(
        UNIX_EPOCH + Duration::from_secs(1_797_930_300),
    ))
}

fn audit_message() -> Result<SyslogMessage, NetError> {
    Ok(SyslogMessage::new(Facility::Local4, Severity::Notice)
        .msgid("AUDIT")?
        .structured_data(
            SdElement::new("audit@32473")?
                .param("case", "C-1")?
                .param("note", "a \"quoted\" \\ value]")?,
        )
        .text("statute evaluated"))
}

const EXPECTED_HEAD: &str = "<165>1 2026-12-22T09:05:00.000000Z host.example legalis 42 AUDIT \
     [audit@32473 case=\"C-1\" note=\"a \\\"quoted\\\" \\\\ value\\]\"] \u{feff}statute evaluated";

#[tokio::test]
async fn udp_datagram_is_an_rfc5424_message() -> TestResult {
    let collector = MockSyslogCollector::udp()?;
    let client = SyslogClient::udp("127.0.0.1", collector.port())
        .hostname("host.example")?
        .app_name("legalis")?
        .procid("42")?
        .clock(clock())
        .build()?;
    client.send(&audit_message()?).await?;
    let frames = collector.wait_for(1, WAIT)?;
    assert_eq!(frames[0].text(), EXPECTED_HEAD);
    Ok(())
}

#[tokio::test]
async fn tcp_uses_octet_counting_framing() -> TestResult {
    let collector = MockSyslogCollector::tcp()?;
    let client = SyslogClient::tcp("127.0.0.1", collector.port())
        .hostname("host.example")?
        .app_name("legalis")?
        .procid("42")?
        .clock(clock())
        .build()?;
    client.send(&audit_message()?).await?;
    client
        .send(&SyslogMessage::new(Facility::User, Severity::Debug).bytes(b"raw\nbytes".to_vec()))
        .await?;
    let frames = collector.wait_for(2, WAIT)?;
    assert_eq!(frames[0].text(), EXPECTED_HEAD);
    assert_eq!(
        frames[1].payload(),
        b"<15>1 2026-12-22T09:05:00.000000Z host.example legalis 42 - - raw\nbytes"
    );
    // Both frames on one connection, each announced with its exact length.
    assert_eq!(collector.connections(), 1);
    let raw = collector.raw_stream_bytes();
    let first_len = EXPECTED_HEAD.len();
    assert!(raw.starts_with(format!("{first_len} <165>1").as_bytes()));
    Ok(())
}

#[tokio::test]
async fn tls_transport_and_reconnect_after_the_collector_closes() -> TestResult {
    let collector = MockSyslogCollector::builder()
        .tls()
        .close_after_frames(1)
        .start()?;
    let client = SyslogClient::tls(
        "localhost",
        collector.port(),
        collector.tls_options().ok_or("TLS")?,
    )
    .hostname("host.example")?
    .clock(clock())
    .build()?;
    client
        .send(&SyslogMessage::new(Facility::Auth, Severity::Warning).text("first"))
        .await?;
    collector.wait_for(1, WAIT)?;
    collector.wait_for_closed_connections(1, WAIT)?;
    client
        .send(&SyslogMessage::new(Facility::Auth, Severity::Warning).text("second"))
        .await?;
    let frames = collector.wait_for(2, WAIT)?;
    assert!(frames[0].text().ends_with("\u{feff}first"));
    assert!(frames[1].text().ends_with("\u{feff}second"));
    assert!(frames.iter().all(|f| f.tls()));
    assert_eq!(collector.connections(), 2);
    Ok(())
}

#[tokio::test]
async fn plain_tcp_reconnects_after_the_collector_closes() -> TestResult {
    let collector = MockSyslogCollector::builder()
        .close_after_frames(1)
        .start()?;
    let client = SyslogClient::tcp("127.0.0.1", collector.port()).build()?;
    for (index, text) in ["one", "two", "three"].into_iter().enumerate() {
        client
            .send(&SyslogMessage::new(Facility::Daemon, Severity::Error).text(text))
            .await?;
        // Let the collector close the connection before the next message,
        // so every message after the first must detect the closed
        // connection and reconnect.
        collector.wait_for(index + 1, WAIT)?;
        collector.wait_for_closed_connections(index + 1, WAIT)?;
    }
    let frames = collector.wait_for(3, WAIT)?;
    assert_eq!(frames.len(), 3);
    assert_eq!(collector.connections(), 3);
    Ok(())
}

#[tokio::test]
async fn untrusted_certificate_is_rejected() -> TestResult {
    let collector = MockSyslogCollector::tls()?;
    let other = TestPki::generate()?;
    let client = SyslogClient::tls("localhost", collector.port(), other.tls_options()).build()?;
    let err = client
        .send(&SyslogMessage::new(Facility::User, Severity::Error).text("x"))
        .await
        .err()
        .ok_or("must fail")?;
    assert!(legalis_net::is_certificate_error(&err), "{err:?}");
    assert!(collector.messages().is_empty());
    Ok(())
}

#[tokio::test]
async fn handshake_timeout() -> TestResult {
    let collector = MockSyslogCollector::builder().tls().stall().start()?;
    let client = SyslogClient::tls(
        "localhost",
        collector.port(),
        collector.tls_options().ok_or("TLS")?,
    )
    .timeouts(SyslogTimeouts::uniform(Duration::from_millis(300)))
    .build()?;
    let err = client
        .send(&SyslogMessage::new(Facility::User, Severity::Error).text("x"))
        .await
        .err()
        .ok_or("must time out")?;
    assert!(err.is_timeout(), "{err:?}");
    assert!(err.to_string().contains("TLS handshake"), "{err}");
    Ok(())
}

#[tokio::test]
async fn write_timeout_when_the_collector_stops_reading() -> TestResult {
    let collector = MockSyslogCollector::builder().stall().start()?;
    let client = SyslogClient::tcp("127.0.0.1", collector.port())
        .max_message_size(64 * 1024 * 1024)
        .timeouts(SyslogTimeouts::uniform(Duration::from_millis(500)))
        .build()?;
    let big =
        SyslogMessage::new(Facility::User, Severity::Info).bytes(vec![b'x'; 48 * 1024 * 1024]);
    let err = client.send(&big).await.err().ok_or("must time out")?;
    assert!(err.is_timeout(), "{err:?}");
    Ok(())
}

#[tokio::test]
async fn connection_refused_is_a_transport_error() -> TestResult {
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        listener.local_addr()?.port()
    };
    let client = SyslogClient::tcp("127.0.0.1", port)
        .timeouts(SyslogTimeouts::uniform(Duration::from_secs(5)))
        .build()?;
    let err = client
        .send(&SyslogMessage::new(Facility::User, Severity::Error).text("x"))
        .await
        .err()
        .ok_or("must fail")?;
    assert!(
        matches!(
            err,
            NetError::Transport {
                kind: legalis_net::TransportKind::Connect,
                ..
            }
        ),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test]
async fn oversized_udp_message_is_refused_not_truncated() -> TestResult {
    let collector = MockSyslogCollector::udp()?;
    let client = SyslogClient::udp("127.0.0.1", collector.port()).build()?;
    let err = client
        .send(&SyslogMessage::new(Facility::User, Severity::Info).text("y".repeat(4000)))
        .await
        .err()
        .ok_or("must fail")?;
    match &err {
        NetError::Syslog(inner) => assert!(matches!(
            **inner,
            SyslogError::MessageTooLarge { limit: 2048, .. }
        )),
        other => panic!("expected MessageTooLarge, got {other:?}"),
    }
    assert!(collector.messages().is_empty());
    Ok(())
}
