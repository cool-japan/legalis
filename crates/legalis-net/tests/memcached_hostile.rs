//! The memcached client against a hostile server (a bare TCP listener on
//! port 0). Every call runs on its own task and is joined, so a panic is
//! caught; every call has a deadline; and after a malformed reply the
//! connection is dropped, never reused.

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::memcached::{MemcachedClient, MemcachedTimeouts};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPERATION: Duration = Duration::from_millis(400);
const CEILING: Duration = Duration::from_secs(5);

fn client(peer: &HostilePeer, max_value: usize) -> Result<MemcachedClient, NetError> {
    MemcachedClient::builder("127.0.0.1", peer.port())
        .timeouts(MemcachedTimeouts::uniform(OPERATION))
        .max_value_size(max_value)
        .build()
}

/// `get k` on its own task, within [`CEILING`]; `Err` for a panic or a
/// hang, otherwise the call's own result (`Some(value)` for a hit).
async fn get(mc: &MemcachedClient) -> Result<Result<Option<Vec<u8>>, NetError>, String> {
    let mc = mc.clone();
    let started = Instant::now();
    let task = tokio::spawn(async move {
        mc.get("k")
            .await
            .map(|item| item.map(|i| i.value().to_vec()))
    });
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the call did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the call took too long".to_string());
    }
    Ok(joined)
}

/// A reply with trailing garbage after `END` cannot be told apart from
/// the next reply; a value block that is one byte too long leaves the
/// connection out of step. Both end the call with a typed error, and the
/// next call opens a new connection and gets that connection's answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_reply_drops_the_connection() -> TestResult {
    let peer = HostilePeer::start(vec![
        vec![Step::after_read(Act::Send(
            b"VALUE k 0 1\r\nxy\r\nEND\r\n".to_vec(),
        ))],
        vec![Step::after_read(Act::Send(
            b"VALUE k 0 2\r\nok\r\nEND\r\n".to_vec(),
        ))],
    ])?;
    let mc = client(&peer, 1024)?;
    let first = get(&mc).await?;
    assert!(matches!(first, Err(NetError::Protocol { .. })), "{first:?}");
    let second = get(&mc).await?;
    assert_eq!(second?, Some(b"ok".to_vec()));
    assert_eq!(peer.accepted(), 2, "the broken connection was reused");
    let received = peer.received();
    assert_eq!(received[0], b"get k\r\n");
    assert_eq!(received[1], b"get k\r\n");
    Ok(())
}

/// A server that announces a value of `usize::MAX` bytes to a client with
/// no value limit: a typed protocol error, not an arithmetic overflow, and
/// no allocation of the announced size.
#[tokio::test(flavor = "multi_thread")]
async fn regression_a_value_of_usize_max_bytes_is_a_typed_error() -> TestResult {
    let reply = format!("VALUE k 0 {}\r\n", usize::MAX).into_bytes();
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(reply))]])?;
    let outcome = get(&client(&peer, usize::MAX)?).await?;
    assert!(
        matches!(outcome, Err(NetError::Protocol { .. })),
        "{outcome:?}"
    );
    // A large announced value that never arrives: the deadline, not an
    // up-front allocation of what the server claimed.
    let reply = format!("VALUE k 0 {}\r\n", 1_u64 << 40).into_bytes();
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(reply))]])?;
    let outcome = get(&client(&peer, usize::MAX)?).await?;
    assert!(
        matches!(outcome, Err(NetError::Timeout { .. })),
        "{outcome:?}"
    );
    Ok(())
}

/// Every truncation, bit flip and silence of a `get` reply: a typed error
/// or a value, within the deadline, never a panic; truncations and
/// silence are always errors.
#[tokio::test(flavor = "multi_thread")]
async fn mutated_replies_never_panic_or_hang() -> TestResult {
    let valid = b"VALUE k 7 5\r\na\r\nb\0\r\nEND\r\n".to_vec();
    for cut in truncations(&valid, 64) {
        let peer = HostilePeer::start(vec![vec![Step::after_read(Act::SendThenClose(
            cut.clone(),
        ))]])?;
        let outcome = get(&client(&peer, 1024)?).await?;
        assert!(outcome.is_err(), "{cut:?} gave {outcome:?}");
    }
    for flipped in bit_flips(&valid, 64) {
        let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(flipped))]])?;
        let _ = get(&client(&peer, 1024)?).await?;
    }
    for hostile in [
        &b"VALUE k 0 1\r\nx\r\nVALUE k 0 1\r\ny\r\nEND\r\n"[..],
        b"VALUE other 0 1\r\nx\r\nEND\r\n",
        b"VALUE k 0 -1\r\n",
        b"VALUE k 99999999999 1\r\nx\r\nEND\r\n",
        b"VALUE k 0 1 2 3\r\nx\r\nEND\r\n",
        b"VALUE \xff 0 1\r\nx\r\nEND\r\n",
        b"SERVER_ERROR out of memory\r\n",
        b"\r\n",
    ] {
        let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(hostile.to_vec()))]])?;
        let outcome = get(&client(&peer, 1024)?).await?;
        assert!(outcome.is_err(), "{hostile:?} gave {outcome:?}");
    }
    let long_line = vec![b'A'; 64 * 1024];
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Send(long_line))]])?;
    let outcome = get(&client(&peer, 1024)?).await?;
    assert!(
        matches!(outcome, Err(NetError::Protocol { .. })),
        "{outcome:?}"
    );
    let peer = HostilePeer::start(vec![vec![Step::after_read(Act::Silent)]])?;
    let outcome = get(&client(&peer, 1024)?).await?;
    assert!(
        matches!(outcome, Err(NetError::Timeout { .. })),
        "{outcome:?}"
    );
    Ok(())
}
