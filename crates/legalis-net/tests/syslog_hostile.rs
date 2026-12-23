//! The TCP syslog sender against a hostile collector (a bare TCP listener
//! on port 0): a collector that talks back (syslog collectors never send),
//! closes after each message, or closes at once. Every send runs on its
//! own task and is joined, so a panic is caught; each ends within its
//! deadline; and a connection the collector closed is never written to
//! again.

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step};
use legalis_net::NetError;
use legalis_net::syslog::{Facility, Severity, SyslogClient, SyslogMessage, SyslogTimeouts};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const CEILING: Duration = Duration::from_secs(8);

fn client(peer: &HostilePeer) -> Result<SyslogClient, NetError> {
    SyslogClient::tcp("127.0.0.1", peer.port())
        .app_name("hostile")?
        .timeouts(SyslogTimeouts::uniform(Duration::from_millis(400)))
        .build()
}

async fn send(client: &SyslogClient, text: &str) -> Result<Result<(), NetError>, String> {
    let client = client.clone();
    let message = SyslogMessage::new(Facility::Local0, Severity::Info).text(text);
    let started = Instant::now();
    let task = tokio::spawn(async move { client.send(&message).await });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the send did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the send took too long".to_string());
    }
    Ok(joined)
}

/// Wait (bounded) until the peer has received `needle` on some connection.
async fn wait_for(peer: &HostilePeer, needle: &str) -> bool {
    let deadline = Instant::now() + CEILING;
    while Instant::now() < deadline {
        if peer
            .received()
            .iter()
            .any(|c| String::from_utf8_lossy(c).contains(needle))
        {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

/// A collector that answers every message with garbage (CR, LF, NUL,
/// invalid UTF-8, 300 KiB of it): the bytes are discarded, nothing panics,
/// and every message arrives.
#[tokio::test(flavor = "multi_thread")]
async fn a_collector_that_talks_back_is_ignored() -> TestResult {
    let garbage = [b"\r\n\0\xff\xfe".repeat(16), vec![b'x'; 300 * 1024]].concat();
    let peer = HostilePeer::start(vec![vec![
        Step::after_read(Act::Send(garbage.clone())),
        Step::after_read(Act::Send(garbage)),
        Step::after_read(Act::Silent),
    ]])?;
    let syslog = client(&peer)?;
    for n in 0..3 {
        send(&syslog, &format!("message {n}")).await??;
        assert!(
            wait_for(&peer, &format!("message {n}")).await,
            "message {n} lost"
        );
    }
    Ok(())
}

/// A collector that closes the connection after each message: the next
/// message goes out on a new connection, never into the closed one.
#[tokio::test(flavor = "multi_thread")]
async fn a_closed_connection_is_replaced_not_reused() -> TestResult {
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Close)]])?;
    let syslog = client(&peer)?;
    for n in 0..3 {
        send(&syslog, &format!("closing {n}")).await??;
        assert!(
            wait_for(&peer, &format!("closing {n}")).await,
            "message {n} lost"
        );
        // Let the close reach the client before the next send.
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(peer.accepted(), 3);
    for (n, connection) in peer.received().iter().enumerate() {
        let text = String::from_utf8_lossy(connection);
        assert_eq!(text.matches("closing").count(), 1, "connection {n}: {text}");
    }
    Ok(())
}

/// A collector that accepts and closes at once, every time: a typed error
/// within the deadline, or the message on a later connection; never a
/// panic or a hang.
#[tokio::test(flavor = "multi_thread")]
async fn a_collector_that_closes_at_once_never_hangs() -> TestResult {
    let peer = HostilePeer::start(vec![vec![Step::now(Act::Close)]])?;
    let syslog = client(&peer)?;
    for n in 0..5 {
        let _ = send(&syslog, &format!("lost {n}")).await?;
    }
    Ok(())
}
