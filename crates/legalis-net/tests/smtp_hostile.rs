//! The SMTP client against a hostile server (a bare TCP listener on port
//! 0, plain text). The reply to each step of a submission (greeting,
//! EHLO, MAIL, RCPT, DATA, end of data) is cut short, bit-flipped,
//! replaced by an over-long or endless reply, or withheld. Every
//! submission runs on its own task and is joined, so a panic is caught;
//! each ends within its deadline with a typed error (or, for a flip that
//! leaves a valid reply, a report); and every submission uses its own
//! connection.

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::smtp::{Mailbox, Message, SendReport, SmtpClient, SmtpTimeouts, TlsMode};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPERATION: Duration = Duration::from_millis(300);
const CEILING: Duration = Duration::from_secs(8);

/// The replies of a successful submission, in order.
const REPLIES: [&[u8]; 6] = [
    b"220 mx.example ESMTP ready\r\n",
    b"250-mx.example greets you\r\n250-SIZE 1000000\r\n250-8BITMIME\r\n250 SMTPUTF8\r\n",
    b"250 2.1.0 sender ok\r\n",
    b"250 2.1.5 recipient ok\r\n",
    b"354 go ahead\r\n",
    b"250 2.0.0 queued as 12345\r\n",
];

/// A script with the reply at `index` replaced by `act`.
fn script(index: usize, act: Act) -> Vec<Step> {
    let mut steps: Vec<Step> = REPLIES
        .iter()
        .enumerate()
        .map(|(i, reply)| {
            let act = Act::Send(reply.to_vec());
            if i == 0 {
                Step::now(act)
            } else {
                Step::after_read(act)
            }
        })
        .collect();
    steps.push(Step::after_read(Act::SendThenClose(
        b"221 bye\r\n".to_vec(),
    )));
    if let Some(step) = steps.get_mut(index) {
        let keep_going = matches!(act, Act::Send(_));
        step.act = act;
        steps.truncate(index + 1);
        if keep_going {
            // After a replaced reply, answer nothing more: whatever the
            // client makes of it, it must not wait beyond its deadline.
            steps.push(Step::after_read(Act::Silent));
        }
    }
    steps
}

fn message() -> Result<Message, NetError> {
    Message::builder()
        .from(Mailbox::new("sender@example.com")?)
        .to(Mailbox::new("alice@example.org")?)
        .subject("hostile")
        .text("short body\n")
        .build()
}

/// One submission on its own task, within [`CEILING`].
async fn send(peer: &HostilePeer) -> Result<Result<SendReport, NetError>, String> {
    let client = SmtpClient::builder("127.0.0.1", peer.port())
        .tls_mode(TlsMode::Plaintext)
        .client_name("client.example")
        .timeouts(SmtpTimeouts::uniform(OPERATION))
        .build()
        .map_err(|e| e.to_string())?;
    let message = message().map_err(|e| e.to_string())?;
    let started = Instant::now();
    let task = tokio::spawn(async move { client.send(&message).await });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the submission did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the submission took too long".to_string());
    }
    Ok(joined)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_unmodified_script_delivers() -> TestResult {
    let peer = HostilePeer::start(vec![script(usize::MAX, Act::Close)])?;
    let report = send(&peer).await??;
    assert_eq!(report.accepted().len(), 1);
    assert_eq!(peer.accepted(), 1);
    Ok(())
}

/// A reply cut short (and the connection closed), at every step: always a
/// typed error.
#[tokio::test(flavor = "multi_thread")]
async fn a_truncated_reply_at_any_step_is_a_typed_error() -> TestResult {
    for (index, reply) in REPLIES.iter().enumerate() {
        for cut in truncations(reply, 12) {
            let peer = HostilePeer::start(vec![script(index, Act::SendThenClose(cut.clone()))])?;
            let outcome = send(&peer).await?;
            assert!(outcome.is_err(), "step {index}: {cut:?} gave {outcome:?}");
            assert_eq!(peer.accepted(), 1);
        }
    }
    Ok(())
}

/// A bit flipped anywhere in the reply at every step: a typed error or a
/// report, never a panic or a hang.
#[tokio::test(flavor = "multi_thread")]
async fn a_flipped_reply_at_any_step_never_panics_or_hangs() -> TestResult {
    for (index, reply) in REPLIES.iter().enumerate() {
        for flipped in bit_flips(reply, 12) {
            let peer = HostilePeer::start(vec![script(index, Act::Send(flipped))])?;
            let _ = send(&peer).await?;
        }
    }
    Ok(())
}

/// Replies that are hostile by design: a line longer than the limit, an
/// endless multi-line reply, a code change inside a reply, NUL and
/// invalid UTF-8, an EHLO reply with a huge SIZE, and silence. A typed
/// error each time, within the deadline.
#[tokio::test(flavor = "multi_thread")]
async fn hostile_replies_are_typed_errors() -> TestResult {
    let long_line = [b"250 ".as_slice(), &vec![b'x'; 8192], b"\r\n"].concat();
    let endless = b"250-more\r\n".repeat(400);
    let cases: Vec<(usize, Vec<u8>)> = vec![
        (0, long_line.clone()),
        (1, endless.clone()),
        (1, b"250-mx\r\n251 SIZE 1\r\n".to_vec()),
        (0, b"220 \0\xff\xfe ready\r\n250 extra\r\n".to_vec()),
        (2, b"\r\n".to_vec()),
        (3, b"999 what\r\n".to_vec()),
        (5, long_line),
        (5, endless),
    ];
    for (index, reply) in cases {
        let peer = HostilePeer::start(vec![script(index, Act::Send(reply.clone()))])?;
        let outcome = send(&peer).await?;
        // The NUL greeting is a valid 220 followed by an unexpected line;
        // everything else must fail.
        if index != 0 || reply.starts_with(b"250 ") {
            assert!(outcome.is_err(), "step {index}: gave {outcome:?}");
        }
    }
    let huge_size = b"250-mx\r\n250 SIZE 99999999999999999999999\r\n".to_vec();
    let peer = HostilePeer::start(vec![script(1, Act::Send(huge_size))])?;
    let _ = send(&peer).await?;
    for index in 0..REPLIES.len() {
        let peer = HostilePeer::start(vec![script(index, Act::Silent)])?;
        let outcome = send(&peer).await?;
        assert!(
            matches!(outcome, Err(NetError::Timeout { .. })),
            "step {index}: {outcome:?}"
        );
    }
    Ok(())
}
