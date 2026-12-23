//! The MQTT client (3.1.1 and 5.0) against a hostile broker (a bare TCP
//! listener on port 0). Every connect runs on its own task and is joined,
//! so a panic is caught; every wait has a deadline; and a connection that
//! delivered a malformed packet is dropped and replaced, never reused.
#![cfg(feature = "mqtt")]

mod common;

use std::time::{Duration, Instant};

use common::hostile::{Act, HostilePeer, Step, bit_flips, truncations};
use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::mqtt::{MqttClient, MqttClientBuilder, MqttTimeouts, ProtocolVersion};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPERATION: Duration = Duration::from_millis(400);
const CEILING: Duration = Duration::from_secs(8);

/// A successful CONNACK of each version (v5 with a few properties).
fn connack(version: ProtocolVersion) -> Vec<u8> {
    match version {
        ProtocolVersion::V5 => vec![
            0x20, 13, 0x00, 0x00, 10, // flags, reason, properties length
            0x21, 0x00, 0x14, // receive maximum 20
            0x24, 0x01, // maximum QoS 1
            0x13, 0x00, 0x1E, // server keep alive 30
            0x2A, 0x01, // shared subscriptions available
        ],
        _ => vec![0x20, 0x02, 0x00, 0x00],
    }
}

fn builder(
    peer: &HostilePeer,
    version: ProtocolVersion,
    retries: RetryPolicy,
) -> MqttClientBuilder {
    MqttClient::builder("127.0.0.1", peer.port())
        .version(version)
        .client_id("hostile-test")
        .timeouts(
            MqttTimeouts::new()
                .connect(OPERATION)
                .handshake(OPERATION)
                .operation(OPERATION),
        )
        .reconnect_policy(retries)
}

/// Connect on its own task, within [`CEILING`].
async fn connect(builder: MqttClientBuilder) -> Result<Result<MqttClient, NetError>, String> {
    let started = Instant::now();
    let task = tokio::spawn(builder.connect());
    let joined = tokio::time::timeout(CEILING, task)
        .await
        .map_err(|_| "the connect did not return within its deadline".to_string())?
        .map_err(|e| format!("the client task panicked: {e}"))?;
    if started.elapsed() > CEILING {
        return Err("the connect took too long".to_string());
    }
    Ok(joined)
}

const VERSIONS: [ProtocolVersion; 2] = [ProtocolVersion::V311, ProtocolVersion::V5];

/// The CONNACK cut short (and the connection closed), bit-flipped,
/// replaced by over-long or malformed packets, or withheld: a typed error
/// or a connected client, within the deadline; cuts and silence fail.
#[tokio::test(flavor = "multi_thread")]
async fn a_hostile_connack_never_panics_or_hangs() -> TestResult {
    for version in VERSIONS {
        let valid = connack(version);
        let mut cases: Vec<(Act, bool)> = truncations(&valid, 16)
            .into_iter()
            .map(|cut| (Act::SendThenClose(cut), true))
            .collect();
        cases.extend(
            bit_flips(&valid, 128)
                .into_iter()
                .map(|flipped| (Act::Send(flipped), false)),
        );
        cases.extend([
            // A remaining length of 268,435,455 (above any packet limit).
            (Act::Send(vec![0x20, 0xFF, 0xFF, 0xFF, 0x7F]), true),
            // Five length bytes; a non-minimal length; reserved flags.
            (Act::Send(vec![0x20, 0x80, 0x80, 0x80, 0x80, 0x01]), true),
            (Act::Send(vec![0x20, 0x82, 0x00, 0x00, 0x00]), true),
            (Act::Send(vec![0x21, 0x02, 0x00, 0x00]), true),
            // A PUBLISH before the CONNACK.
            (Act::Send(vec![0x30, 0x03, 0x00, 0x01, b'a']), true),
            (Act::Silent, true),
        ]);
        for (act, must_fail) in cases {
            let peer = HostilePeer::start(vec![vec![Step::after_read(act.clone())]])?;
            let outcome = connect(builder(&peer, version, RetryPolicy::no_retries())).await?;
            if must_fail {
                assert!(outcome.is_err(), "{version:?} {act:?} connected");
            }
            if let Ok(client) = outcome {
                client.disconnect().await;
            }
        }
    }
    Ok(())
}

/// After the CONNACK, a packet with reserved flags set: the client drops
/// the connection and reconnects on a new one.
#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_packet_drops_the_connection() -> TestResult {
    for version in VERSIONS {
        let peer = HostilePeer::start(vec![
            vec![
                Step::after_read(Act::Send(connack(version))),
                Step::now(Act::Send(vec![0x41, 0x02, 0x00, 0x07])),
            ],
            vec![Step::after_read(Act::Send(connack(version)))],
        ])?;
        let retries = RetryPolicy::new()
            .max_attempts(5)
            .initial_backoff(Duration::from_millis(10))
            .max_backoff(Duration::from_millis(50));
        let client = connect(builder(&peer, version, retries)).await??;
        let deadline = Instant::now() + CEILING;
        while peer.accepted() < 2 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        client.disconnect().await;
        assert!(
            peer.accepted() >= 2,
            "{version:?}: the broken connection was kept"
        );
        let received = peer.received();
        assert!(
            received.get(1).is_some_and(|c| c.first() == Some(&0x10)),
            "{version:?}: the second connection did not start with CONNECT"
        );
    }
    Ok(())
}

/// Every truncation and bit flip of a stream of packets a broker may send
/// after the CONNACK (PUBLISH at QoS 0, 1 and 2 with properties, PINGRESP,
/// DISCONNECT): the client never panics and disconnects within the
/// deadline.
#[tokio::test(flavor = "multi_thread")]
async fn mutated_packet_streams_never_panic_or_hang() -> TestResult {
    for version in VERSIONS {
        let stream: Vec<u8> = match version {
            ProtocolVersion::V5 => [
                &[0x30, 0x06, 0x00, 0x01, b'a', 0x00, b'h', b'i'][..],
                &[
                    0x32, 0x0B, 0x00, 0x01, b'a', 0x00, 0x05, 0x05, 0x01, 0x01, 0x23, 0x00, 0x01,
                ][..],
                &[0x34, 0x06, 0x00, 0x01, b'b', 0x00, 0x06, 0x00][..],
                &[0xD0, 0x00],
                &[0xE0, 0x01, 0x8B],
            ]
            .concat(),
            _ => [
                &[0x30, 0x05, 0x00, 0x01, b'a', b'h', b'i'][..],
                &[0x32, 0x06, 0x00, 0x01, b'a', 0x00, 0x05, b'x'][..],
                &[0x34, 0x05, 0x00, 0x01, b'b', 0x00, 0x06][..],
                &[0xD0, 0x00],
            ]
            .concat(),
        };
        let mut variants = truncations(&stream, 16);
        variants.extend(bit_flips(&stream, 48));
        for variant in variants {
            let peer = HostilePeer::start(vec![vec![
                Step::after_read(Act::Send([connack(version), variant].concat())),
                Step::after_read(Act::Silent),
            ]])?;
            let outcome = connect(builder(&peer, version, RetryPolicy::no_retries())).await?;
            if let Ok(client) = outcome {
                let task = tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    client.disconnect().await;
                });
                tokio::time::timeout(CEILING, task)
                    .await
                    .map_err(|_| "disconnect did not return")?
                    .map_err(|e| format!("the client task panicked: {e}"))?;
            }
        }
    }
    Ok(())
}
