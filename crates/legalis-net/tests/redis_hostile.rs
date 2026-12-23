//! The Redis client against a hostile server (a bare TCP listener on port
//! 0): after a protocol error the connection is dropped, never reused, and
//! every mutated, truncated or missing reply at every step ends the call
//! with a typed error within its deadline, without a panic.
#![cfg(feature = "redis")]

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::redis::{Command, Protocol, RedisClient, RedisTimeouts, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The operation deadline of every client here.
const OPERATION: Duration = Duration::from_millis(400);
/// What a call may take at most (the deadline plus scheduling slack).
const CEILING: Duration = Duration::from_secs(5);

fn client(peer: &HostilePeer, protocol: Protocol) -> Result<RedisClient, NetError> {
    RedisClient::builder("127.0.0.1", peer.port())
        .protocol(protocol)
        .timeouts(RedisTimeouts::new().connect(OPERATION).operation(OPERATION))
        .retry_policy(RetryPolicy::no_retries())
        .build()
}

/// Run `command` on its own task: it must finish within [`CEILING`] and the
/// task must not panic. Returns the call's result.
async fn run(redis: &RedisClient, command: Command) -> Result<Result<Value, NetError>, String> {
    let redis = redis.clone();
    let started = Instant::now();
    let task = tokio::spawn(async move { redis.call(command).await });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the call did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the call took too long".to_string());
    }
    Ok(joined)
}

/// Regression for the gatekeeper's finding: the fix of the CR LF panic
/// asserted only the error. A reply that begins with CR LF and is followed
/// by a valid reply (`\r\n+PONG\r\n`) must cost the connection: the next
/// call opens a second connection, sends its command there, and gets that
/// connection's answer (`+OK`), not the `+PONG` left in the first one.
#[tokio::test(flavor = "multi_thread")]
async fn regression_a_protocol_error_drops_the_connection() -> TestResult {
    let peer = HostilePeer::start(vec![
        vec![Step::after_read(Act::Send(b"\r\n+PONG\r\n".to_vec()))],
        vec![Step::after_read(Act::Send(b"+OK\r\n".to_vec()))],
    ])?;
    let redis = client(&peer, Protocol::Resp2)?;
    let first = run(&redis, Command::new("PING")).await?;
    assert!(matches!(first, Err(NetError::Protocol { .. })), "{first:?}");
    let second = run(&redis, Command::new("SET").arg("k").arg("v")).await?;
    assert_eq!(second?, Value::Simple("OK".to_string()));
    assert_eq!(peer.accepted(), 2, "the broken connection was reused");
    let received = peer.received();
    assert_eq!(received.len(), 2);
    assert_eq!(received[0], b"*1\r\n$4\r\nPING\r\n");
    assert_eq!(received[1], b"*3\r\n$3\r\nSET\r\n$1\r\nk\r\n$1\r\nv\r\n");
    Ok(())
}

/// Every truncation (a close in the middle of the reply), bit flip and
/// silence of the reply to a `GET` under RESP2: a typed error or (for a
/// flip that leaves a valid reply) a value, always within the deadline;
/// truncations and silence are always errors.
#[tokio::test(flavor = "multi_thread")]
async fn mutated_replies_never_panic_or_hang() -> TestResult {
    let valid = b"*3\r\n$5\r\nhello\r\n:42\r\n*1\r\n+x\r\n".to_vec();
    for cut in truncations(&valid, 64) {
        let peer = HostilePeer::start(vec![vec![Step::after_read(Act::SendThenClose(
            cut.clone(),
        ))]])?;
        let outcome = run(
            &client(&peer, Protocol::Resp2)?,
            Command::new("GET").arg("k"),
        )
        .await?;
        assert!(outcome.is_err(), "{cut:?} gave {outcome:?}");
    }
    for flipped in bit_flips(&valid, 64) {
        let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(flipped.clone()))]])?;
        let _ = run(
            &client(&peer, Protocol::Resp2)?,
            Command::new("GET").arg("k"),
        )
        .await?;
    }
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Silent)]])?;
    let outcome = run(
        &client(&peer, Protocol::Resp2)?,
        Command::new("GET").arg("k"),
    )
    .await?;
    assert!(
        matches!(outcome, Err(NetError::Timeout { .. })),
        "{outcome:?}"
    );
    Ok(())
}

/// The RESP3 handshake (`HELLO 3`) answered with a cut, flipped or missing
/// map: a typed error within the deadline, never a panic, and the
/// half-open connection is not kept (the next call reconnects).
#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_hello_reply_is_a_typed_error() -> TestResult {
    let hello = b"%3\r\n+server\r\n+redis\r\n+version\r\n+7.2.0\r\n+proto\r\n:3\r\n".to_vec();
    let mut replies: Vec<(Vec<u8>, bool)> = truncations(&hello, 48)
        .into_iter()
        .map(|cut| (cut, true))
        .collect();
    replies.extend(bit_flips(&hello, 48).into_iter().map(|b| (b, false)));
    for (reply, must_fail) in replies {
        let act = if must_fail {
            Act::SendThenClose(reply.clone())
        } else {
            Act::Send(reply.clone())
        };
        let peer = HostilePeer::start(vec![vec![
            Step::after_read(act),
            Step::after_read(Act::Send(b"+PONG\r\n".to_vec())),
        ]])?;
        let redis = client(&peer, Protocol::Resp3)?;
        let outcome = run(&redis, Command::new("PING")).await?;
        if must_fail {
            assert!(outcome.is_err(), "{reply:?} gave {outcome:?}");
        }
        if outcome.is_err() {
            let _ = run(&redis, Command::new("PING")).await?;
            assert!(
                peer.accepted() >= 2,
                "a connection whose handshake failed was reused"
            );
        }
    }
    Ok(())
}
