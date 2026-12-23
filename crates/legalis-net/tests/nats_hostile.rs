//! The NATS client against a hostile server (a bare TCP listener on port
//! 0). Every connect runs on its own task and is joined, so a panic is
//! caught; every wait has a deadline; and a connection that delivered a
//! malformed operation is dropped and replaced, never reused.
#![cfg(feature = "nats")]

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::nats::{NatsClient, NatsTimeouts, NkeySeed};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPERATION: Duration = Duration::from_millis(400);
const CEILING: Duration = Duration::from_secs(8);

const INFO: &[u8] = b"INFO {\"server_id\":\"N1\",\"version\":\"2.10.22\",\"proto\":1,\"headers\":true,\"max_payload\":1048576}\r\n";

fn builder(peer: &HostilePeer, retries: RetryPolicy) -> legalis_net::nats::NatsClientBuilder {
    NatsClient::builder("127.0.0.1", peer.port())
        .timeouts(
            NatsTimeouts::new()
                .connect(OPERATION)
                .handshake(OPERATION)
                .request(OPERATION),
        )
        .reconnect_policy(retries)
}

/// Connect (and flush once) on its own task, within [`CEILING`].
async fn connect_and_flush(
    builder: legalis_net::nats::NatsClientBuilder,
) -> Result<Result<NatsClient, NetError>, String> {
    let started = Instant::now();
    let task = tokio::spawn(async move {
        let client = builder.connect().await?;
        client.flush().await?;
        Ok(client)
    });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the connect did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the connect took too long".to_string());
    }
    Ok(joined)
}

/// The INFO document and the PONG of the handshake cut short, bit-flipped
/// or withheld: a typed error or a working client, within the deadline.
#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_handshake_never_panics_or_hangs() -> TestResult {
    let mut scripts: Vec<(Vec<Step>, bool)> = Vec::new();
    for cut in truncations(INFO, 24) {
        scripts.push((vec![Step::now(Act::SendThenClose(cut))], true));
    }
    for flipped in bit_flips(INFO, 32) {
        scripts.push((
            vec![
                Step::now(Act::Send(flipped)),
                Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
                Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
            ],
            false,
        ));
    }
    for pong in [
        &b"PONG"[..],
        b"PO",
        b"PONG extra\r\n",
        b"-ERR 'Authorization Violation'\r\n",
    ] {
        scripts.push((
            vec![
                Step::now(Act::Send(INFO.to_vec())),
                Step::after_read(Act::SendThenClose(pong.to_vec())),
            ],
            true,
        ));
    }
    scripts.push((vec![Step::now(Act::Silent)], true));
    scripts.push((
        vec![
            Step::now(Act::Send(INFO.to_vec())),
            Step::after_read(Act::Silent),
        ],
        true,
    ));
    for (script, must_fail) in scripts {
        let peer = HostilePeer::start(vec![script.clone()])?;
        let outcome = connect_and_flush(builder(&peer, RetryPolicy::no_retries())).await?;
        if must_fail {
            assert!(outcome.is_err(), "{script:?} connected");
        }
        if let Ok(client) = outcome {
            client.close().await;
        }
    }
    Ok(())
}

/// A server that asks the client to sign a nonce that begins with the
/// framed-transcript prefix of legalis-crypto's signer: the raw Ed25519
/// signer refuses it, so NKey authentication ends with a typed crypto
/// error and no signature is sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_nonce_shaped_like_a_framed_transcript_is_refused() -> TestResult {
    let info = b"INFO {\"server_id\":\"N1\",\"proto\":1,\"headers\":true,\"auth_required\":true,\"max_payload\":1048576,\"nonce\":\"\\u0000\\u0000\\u0000\\u0000\\u0000\\u0000\\u0000\\u0016legalis-crypto/sign/v1 and more\"}\r\n";
    let peer = HostilePeer::start(vec![vec![
        Step::now(Act::Send(info.to_vec())),
        Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
    ]])?;
    let seed = NkeySeed::user_from_bytes(&[9; 32])?;
    let outcome = connect_and_flush(
        builder(&peer, RetryPolicy::no_retries())
            .nkey(seed)
            .allow_auth_without_tls(true),
    )
    .await?;
    assert!(
        matches!(outcome, Err(NetError::Crypto { .. })),
        "{:?}",
        outcome.as_ref().map(|_| "connected")
    );
    // Nothing that looks like a CONNECT with a signature went out.
    let sent = peer.received().concat();
    assert!(
        !String::from_utf8_lossy(&sent).contains("\"sig\""),
        "a signature was sent"
    );
    Ok(())
}

/// After the handshake, a message whose header size exceeds its total
/// size: the connection is dropped and the client reconnects on a new
/// connection instead of reading on in an unknown state.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_message_drops_the_connection() -> TestResult {
    // INFO, the PONG of the handshake, the PONG of the flush, then `then`
    // once the client subscribes.
    let handshake = |then: Act| {
        vec![
            Step::now(Act::Send(INFO.to_vec())),
            Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
            Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
            Step::after_read(then),
        ]
    };
    let peer = HostilePeer::start(vec![
        handshake(Act::Send(
            b"HMSG a 1 30 20\r\nNATS/1.0\r\n\r\nxxxxxxxx\r\n".to_vec(),
        )),
        handshake(Act::Send(b"PONG\r\n".to_vec())),
    ])?;
    let retries = RetryPolicy::new()
        .max_attempts(5)
        .initial_backoff(Duration::from_millis(10))
        .max_backoff(Duration::from_millis(50));
    let client = connect_and_flush(builder(&peer, retries)).await??;
    let _subscription = client.subscribe("a").await?;
    let deadline = Instant::now() + CEILING;
    while peer.accepted() < 2 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    client.close().await;
    assert!(peer.accepted() >= 2, "the broken connection was kept");
    let received = peer.received();
    assert!(
        received.get(1).is_some_and(|c| c.starts_with(b"CONNECT ")),
        "the second connection did not start with a handshake"
    );
    Ok(())
}

/// Every truncation and bit flip of a stream of valid server operations
/// after the handshake: the client never panics, and every call it makes
/// returns within its deadline.
#[tokio::test(flavor = "multi_thread")]
async fn mutated_operation_streams_never_panic_or_hang() -> TestResult {
    let stream: &[u8] = b"MSG a 1 5\r\nhello\r\nHMSG a 1 _INBOX.r 18 20\r\nNATS/1.0\r\nK: v\r\n\r\nhi\r\nPING\r\n+OK\r\n-ERR 'Stale Connection'\r\n";
    let mut variants = truncations(stream, 16);
    variants.extend(bit_flips(stream, 32));
    for variant in variants {
        let peer = HostilePeer::start(vec![vec![
            Step::now(Act::Send(INFO.to_vec())),
            Step::after_read(Act::Send([b"PONG\r\n".as_slice(), &variant].concat())),
            Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
        ]])?;
        let outcome = connect_and_flush(builder(&peer, RetryPolicy::no_retries())).await?;
        if let Ok(client) = outcome {
            let task = tokio::spawn(async move {
                let _ = client.flush().await;
                client.close().await;
            });
            tokio::time::timeout(CEILING, task)
                .await
                .map_err(|_| "flush did not return")?
                .map_err(|e| format!("the client task panicked: {e}"))?;
        }
    }
    Ok(())
}

/// A publish the server refuses (`-ERR 'Permissions Violation ...'`) is
/// reported by the next flush even when the error was read before the
/// flush began. The flush used to compare against the error count at the
/// moment it started, so an error that had already arrived (the usual case
/// under load) was lost and the flush returned `Ok`.
#[tokio::test(flavor = "multi_thread")]
async fn regression_an_error_that_arrived_before_the_flush_is_reported() -> TestResult {
    let peer = HostilePeer::start(vec![vec![
        Step::now(Act::Send(INFO.to_vec())),
        Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
        Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
        Step::after_read(Act::Send(
            b"-ERR 'Permissions Violation for Publish to \"restricted\"'\r\n".to_vec(),
        )),
        Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
        Step::after_read(Act::Send(b"PONG\r\n".to_vec())),
    ]])?;
    let client = connect_and_flush(builder(&peer, RetryPolicy::no_retries())).await??;
    client.publish("restricted", b"x").await?;
    // Let the -ERR arrive and be read before the flush starts.
    let deadline = Instant::now() + CEILING;
    while peer
        .received()
        .concat()
        .windows(3)
        .filter(|w| w == b"PUB")
        .count()
        < 1
        && Instant::now() < deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    let flushed = client.flush().await;
    assert!(
        matches!(
            flushed.as_ref().map_err(|e| e.as_nats()),
            Err(Some(
                legalis_net::nats::NatsError::PermissionViolation { .. }
            ))
        ),
        "{flushed:?}"
    );
    // Reported once: the next flush is clean, and the connection stayed.
    client.flush().await?;
    assert_eq!(peer.accepted(), 1);
    client.close().await;
    Ok(())
}
