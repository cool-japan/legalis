//! The MQTT client against the in-process mock broker, for both protocol
//! versions: QoS 0 / 1 / 2, wildcards, retained messages, wills, session
//! resumption with DUP re-sends, lost sessions, limits, authentication,
//! TLS, keep-alive and hostile brokers.
#![cfg(feature = "mqtt")]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::mqtt::{
    MessageProperties, MqttClient, MqttClientBuilder, MqttError, MqttEvent, MqttTimeouts,
    ProtocolVersion, PublishOptions, QoS, ReasonCode, RetainHandling, SubscribeOptions, Will,
};
use legalis_net::test_util::mqtt::{AckKind, MockMqttBroker};
use legalis_net::test_util::{ScriptedRandom, TestPki};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const WAIT: Duration = Duration::from_secs(5);
const VERSIONS: [ProtocolVersion; 2] = [ProtocolVersion::V311, ProtocolVersion::V5];

fn fast_reconnect() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(50)
        .initial_backoff(Duration::from_millis(10))
        .max_backoff(Duration::from_millis(50))
        .no_max_elapsed()
}

fn builder(broker: &MockMqttBroker, version: ProtocolVersion) -> MqttClientBuilder {
    MqttClient::builder("127.0.0.1", broker.port())
        .version(version)
        .reconnect_policy(fast_reconnect())
        .timeouts(MqttTimeouts::new().operation(Duration::from_secs(3)))
}

/// A builder for a client whose session survives reconnects.
fn persistent(broker: &MockMqttBroker, version: ProtocolVersion, id: &str) -> MqttClientBuilder {
    let b = builder(broker, version).client_id(id).clean_start(false);
    match version {
        ProtocolVersion::V5 => b.session_expiry(Duration::from_secs(600)),
        _ => b,
    }
}

fn mqtt_error(err: &NetError) -> Option<&MqttError> {
    err.as_mqtt()
}

async fn next(
    sub: &mut legalis_net::mqtt::MqttSubscription,
) -> Result<legalis_net::mqtt::MqttMessage, Box<dyn std::error::Error>> {
    Ok(tokio::time::timeout(WAIT, sub.next())
        .await?
        .ok_or("closed")?)
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn publish_and_subscribe_at_every_qos() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let mqtt = builder(&broker, version).connect().await?;
        let mut all = mqtt.subscribe("sensors/#", QoS::ExactlyOnce).await?;
        // Another client, as a broker sends one copy per client at the
        // highest QoS of its matching subscriptions.
        let capped = builder(&broker, version).connect().await?;
        let mut one = capped.subscribe("sensors/+/temp", QoS::AtLeastOnce).await?;
        assert_eq!(all.granted_qos(), QoS::ExactlyOnce);
        for (i, qos) in [QoS::AtMostOnce, QoS::AtLeastOnce, QoS::ExactlyOnce]
            .into_iter()
            .enumerate()
        {
            mqtt.publish(&format!("sensors/{i}/temp"), format!("{i}"), qos)
                .await?;
        }
        for i in 0..3 {
            let m = next(&mut all).await?;
            assert_eq!(m.topic(), format!("sensors/{i}/temp"));
            assert_eq!(
                m.qos(),
                [QoS::AtMostOnce, QoS::AtLeastOnce, QoS::ExactlyOnce][i]
            );
            assert_eq!(m.payload(), format!("{i}").as_bytes());
        }
        // The subscription's QoS caps the delivery.
        let qos: Vec<QoS> = [
            next(&mut one).await?,
            next(&mut one).await?,
            next(&mut one).await?,
        ]
        .iter()
        .map(|m| m.qos())
        .collect();
        assert_eq!(
            qos,
            [QoS::AtMostOnce, QoS::AtLeastOnce, QoS::AtLeastOnce],
            "{version:?}"
        );
        let received = broker.received();
        assert_eq!(received.len(), 3);
        assert!(received.iter().all(|r| !r.dup()));
        assert_eq!(mqtt.stats().messages_out(), 3);

        // Invalid topics and filters never reach the wire.
        for bad in ["", "a/+", "a/#", "a\u{0}b"] {
            let err = mqtt
                .publish(bad, b"", QoS::AtMostOnce)
                .await
                .err()
                .ok_or("sent")?;
            assert!(
                matches!(mqtt_error(&err), Some(MqttError::InvalidRequest { .. })),
                "{bad:?}"
            );
        }
        assert!(mqtt.subscribe("a/#/b", QoS::AtMostOnce).await.is_err());

        // Dropping a subscription unsubscribes it at the broker.
        let id = capped.client_id();
        drop(one);
        let deadline = std::time::Instant::now() + WAIT;
        while broker
            .subscriptions(&id)
            .iter()
            .any(|f| f == "sensors/+/temp")
        {
            assert!(std::time::Instant::now() < deadline);
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let id = mqtt.client_id();
        all.unsubscribe().await?;
        assert!(broker.subscriptions(&id).is_empty());
        capped.disconnect().await;
        mqtt.disconnect().await;
        assert!(mqtt.is_closed());
    }
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retained_messages_and_wills() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let publisher = builder(&broker, version)
            .will(
                Will::new("twins/1/status", b"offline")
                    .qos(QoS::AtLeastOnce)
                    .retain(true),
            )
            .connect()
            .await?;
        publisher
            .publish_with(
                "twins/1/status",
                b"online",
                PublishOptions::new(QoS::AtLeastOnce).retain(true),
            )
            .await?;
        assert_eq!(
            broker.retained("twins/1/status").as_deref(),
            Some(&b"online"[..])
        );
        let watcher = builder(&broker, version).connect().await?;
        let mut status = watcher
            .subscribe("twins/+/status", QoS::AtLeastOnce)
            .await?;
        let m = next(&mut status).await?;
        assert!(m.is_retained());
        assert_eq!(m.payload(), b"online");

        // A lost connection publishes the will.
        broker.kill_connections();
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            match tokio::time::timeout(WAIT, status.next_event())
                .await?
                .ok_or("closed")?
            {
                MqttEvent::Message(m) if m.payload() == b"offline" => break,
                _ => assert!(std::time::Instant::now() < deadline),
            }
        }
        assert_eq!(
            broker.retained("twins/1/status").as_deref(),
            Some(&b"offline"[..])
        );
        publisher.disconnect().await;
        watcher.disconnect().await;
    }

    // MQTT 5: DISCONNECT 0x04 asks for the will; a normal one discards it.
    let broker = MockMqttBroker::start()?;
    let watcher = builder(&broker, ProtocolVersion::V5).connect().await?;
    let mut wills = watcher.subscribe("wills/#", QoS::AtMostOnce).await?;
    let a = builder(&broker, ProtocolVersion::V5)
        .will(Will::new("wills/a", b"a"))
        .connect()
        .await?;
    a.disconnect_with(ReasonCode::WITH_WILL).await;
    assert_eq!(next(&mut wills).await?.topic(), "wills/a");
    let b = builder(&broker, ProtocolVersion::V5)
        .will(Will::new("wills/b", b"b"))
        .connect()
        .await?;
    b.disconnect().await;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), wills.next())
            .await
            .is_err()
    );
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_puback_is_resent_with_dup_in_the_resumed_session() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let mqtt = persistent(&broker, version, "twin-dup").connect().await?;
        broker.drop_next_acks(AckKind::PubAck, 1);
        mqtt.publish("twins/dup", b"reading", QoS::AtLeastOnce)
            .await?;
        let r = broker.received();
        assert_eq!(r.len(), 2, "{version:?} {r:?}");
        assert!(!r[0].dup() && r[1].dup());
        assert_eq!(r[0].packet_id(), r[1].packet_id());
        assert_eq!(r[1].payload(), b"reading");
        assert!(
            broker
                .connects()
                .last()
                .is_some_and(|c| c.session_present() && !c.clean_start())
        );
        assert_eq!(mqtt.stats().reconnects(), 1);
        mqtt.disconnect().await;
    }
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn qos2_resumes_with_pubrel_and_never_duplicates() -> TestResult {
    for version in VERSIONS {
        // PUBREC lost: the PUBLISH is re-sent with DUP, the broker stores it once.
        let broker = MockMqttBroker::start()?;
        let observer = builder(&broker, version).connect().await?;
        let mut seen = observer.subscribe("exact/#", QoS::ExactlyOnce).await?;
        let mqtt = persistent(&broker, version, "exact-1").connect().await?;
        broker.drop_next_acks(AckKind::PubRec, 1);
        mqtt.publish("exact/a", b"once", QoS::ExactlyOnce).await?;
        let r: Vec<_> = broker
            .received()
            .into_iter()
            .filter(|r| r.topic() == "exact/a")
            .collect();
        assert_eq!(r.len(), 2);
        assert!(r[1].dup());
        assert_eq!(next(&mut seen).await?.payload(), b"once");
        assert!(
            tokio::time::timeout(Duration::from_millis(200), seen.next())
                .await
                .is_err(),
            "delivered twice"
        );

        // PUBCOMP lost: the client re-sends PUBREL, not the message.
        broker.drop_next_acks(AckKind::PubComp, 1);
        mqtt.publish("exact/b", b"once more", QoS::ExactlyOnce)
            .await?;
        let r: Vec<_> = broker
            .received()
            .into_iter()
            .filter(|r| r.topic() == "exact/b")
            .collect();
        assert_eq!(r.len(), 1);
        assert_eq!(next(&mut seen).await?.payload(), b"once more");
        mqtt.disconnect().await;
        observer.disconnect().await;
    }
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_lost_session_resubscribes_and_fails_qos2_in_flight() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let mqtt = persistent(&broker, version, "forgetful").connect().await?;
        let mut sub = mqtt.subscribe("lost/#", QoS::AtLeastOnce).await?;
        broker.forget_sessions();
        let event = tokio::time::timeout(WAIT, sub.next_event())
            .await?
            .ok_or("closed")?;
        assert_eq!(
            event,
            MqttEvent::Reconnected {
                session_present: false
            }
        );
        broker.wait_for_subscription("forgetful", "lost/#", WAIT)?;
        mqtt.publish("lost/x", b"after", QoS::AtLeastOnce).await?;
        assert_eq!(next(&mut sub).await?.payload(), b"after");

        // A QoS 2 message whose PUBREC was lost together with the session
        // cannot complete exactly once.
        broker.hold_acks(true);
        let publisher = mqtt.clone();
        let pending =
            tokio::spawn(async move { publisher.publish("lost/q2", b"?", QoS::ExactlyOnce).await });
        broker.wait_for_received(2, WAIT)?;
        broker.forget_sessions();
        broker.hold_acks(false);
        let result = tokio::time::timeout(WAIT, pending).await??;
        let err = result.err().ok_or("completed")?;
        assert!(
            matches!(mqtt_error(&err), Some(MqttError::SessionLost)),
            "{version:?} {err:?}"
        );
        mqtt.disconnect().await;
    }
    Ok(())
}

/// An MQTT 3.1.1 broker cannot announce its packet limit; it closes the
/// connection on a packet above it. Re-sending that publish on every
/// reconnection must not loop for ever: the losses back off, and after the
/// reconnect policy's attempts the publish fails and leaves the session,
/// so later publishes go through.
// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_publish_the_broker_keeps_refusing_fails_instead_of_looping() -> TestResult {
    let broker = MockMqttBroker::builder().max_packet_size(1024).start()?;
    let mqtt = persistent(&broker, ProtocolVersion::V311, "stubborn")
        .reconnect_policy(
            RetryPolicy::new()
                .max_attempts(3)
                .initial_backoff(Duration::from_millis(10))
                .max_backoff(Duration::from_millis(50))
                .no_max_elapsed(),
        )
        .timeouts(MqttTimeouts::new().operation(Duration::from_secs(10)))
        .connect()
        .await?;
    let started = std::time::Instant::now();
    let err = mqtt
        .publish("big/x", vec![7_u8; 4096], QoS::AtLeastOnce)
        .await
        .err()
        .ok_or("the oversized publish was acknowledged")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::SendFailed { .. })),
        "{err:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(8));
    // The publish after it goes through on the next connection.
    mqtt.publish("small/x", b"fine", QoS::AtLeastOnce).await?;
    let connections = broker.connections();
    assert!(connections <= 6, "{connections} connections");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(broker.connections(), connections, "the storm continued");
    mqtt.disconnect().await;

    // The same at QoS 2. The given-up message's packet identifier stays
    // reserved until a PUBREL / PUBCOMP exchange releases it (the broker
    // may hold it in its inbound QoS 2 state); later QoS 2 messages are
    // delivered, and the given-up one is not counted as published.
    let exactly = persistent(&broker, ProtocolVersion::V311, "stubborn-2")
        .reconnect_policy(
            RetryPolicy::new()
                .max_attempts(3)
                .initial_backoff(Duration::from_millis(10))
                .max_backoff(Duration::from_millis(50))
                .no_max_elapsed(),
        )
        .timeouts(MqttTimeouts::new().operation(Duration::from_secs(10)))
        .connect()
        .await?;
    let err = exactly
        .publish("big/q2", vec![7_u8; 4096], QoS::ExactlyOnce)
        .await
        .err()
        .ok_or("the oversized QoS 2 publish completed")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::SendFailed { .. })),
        "{err:?}"
    );
    for i in 0..3 {
        exactly
            .publish(&format!("small/q2/{i}"), b"fine", QoS::ExactlyOnce)
            .await?;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(exactly.stats().messages_out(), 3);
    assert_eq!(
        broker
            .received()
            .iter()
            .filter(|r| r.topic().starts_with("small/q2/"))
            .count(),
        3
    );
    exactly.disconnect().await;

    // With an outbound limit, the client refuses before sending.
    let limited = builder(&broker, ProtocolVersion::V311)
        .max_outbound_packet_size(1024)
        .connect()
        .await?;
    let err = limited
        .publish("big/y", vec![7_u8; 4096], QoS::AtLeastOnce)
        .await
        .err()
        .ok_or("sent")?;
    assert!(
        matches!(
            mqtt_error(&err),
            Some(MqttError::PacketTooLarge { limit: 1024, .. })
        ),
        "{err:?}"
    );
    limited.disconnect().await;
    Ok(())
}

/// A timeout only ends the wait: a QoS 1 message still queued behind a
/// full inflight window when its caller gave up is delivered later.
// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_timed_out_queued_publish_is_still_delivered() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let mqtt = persistent(&broker, version, "patient")
            .max_inflight(1)
            .timeouts(MqttTimeouts::new().operation(Duration::from_millis(400)))
            .connect()
            .await?;
        broker.hold_acks(true);
        for payload in [&b"A"[..], b"B"] {
            let err = mqtt
                .publish("held/x", payload, QoS::AtLeastOnce)
                .await
                .err()
                .ok_or("acknowledged while acks are held")?;
            assert!(matches!(err, NetError::Timeout { .. }), "{err:?}");
        }
        // Only A was admitted; B waits for room in the window.
        broker.wait_for_received(1, WAIT)?;
        broker.hold_acks(false);
        broker.kill_connections();
        tokio::time::timeout(WAIT, async {
            while !broker.received().iter().any(|r| r.payload() == b"B") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .map_err(|_| format!("{version:?}: B was never sent"))?;
        mqtt.disconnect().await;
    }
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_queued_while_offline_arrive_on_resume() -> TestResult {
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        let first = persistent(&broker, version, "offline-twin")
            .connect()
            .await?;
        let sub = first.subscribe("queue/#", QoS::AtLeastOnce).await?;
        drop(sub);
        // Re-subscribe without dropping (the drop above unsubscribed).
        let _keep = first.subscribe("queue/#", QoS::AtLeastOnce).await?;
        first.disconnect().await;
        broker.publish("queue/a", b"while away", QoS::AtLeastOnce, false);
        let again = persistent(&broker, version, "offline-twin")
            .connect()
            .await?;
        assert!(again.broker_info().session_present());
        // The broker sends what it queued right after CONNACK, before a
        // later subscribe() could register: that message matches no local
        // subscription and is counted as unrouted.
        tokio::time::timeout(WAIT, async {
            while again.stats().unrouted() < 1 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        assert_eq!(again.stats().unrouted(), 1, "{version:?}");
        again.disconnect().await;

        // Subscriptions given at connect exist before anything is read.
        broker.publish("queue/b", b"also away", QoS::AtLeastOnce, false);
        let (third, mut subs) = persistent(&broker, version, "offline-twin")
            .connect_with_subscriptions(&[("queue/#", SubscribeOptions::new(QoS::AtLeastOnce))])
            .await?;
        assert!(third.broker_info().session_present());
        let mut sub = subs.pop().ok_or("no subscription")?;
        assert_eq!(sub.granted_qos(), QoS::AtLeastOnce);
        // However late the application looks, the message is there.
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(next(&mut sub).await?.payload(), b"also away");
        assert_eq!(third.stats().unrouted(), 0);
        third.disconnect().await;
    }
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn broker_limits_are_honoured() -> TestResult {
    let broker = MockMqttBroker::builder()
        .max_packet_size(256)
        .maximum_qos(QoS::AtLeastOnce)
        .without_retain()
        .receive_maximum(2)
        .start()?;
    let mqtt = builder(&broker, ProtocolVersion::V5).connect().await?;
    let info = mqtt.broker_info();
    assert_eq!(
        (
            info.maximum_qos(),
            info.retain_available(),
            info.receive_maximum()
        ),
        (QoS::AtLeastOnce, false, 2)
    );
    let err = mqtt
        .publish("big", vec![0_u8; 300], QoS::AtMostOnce)
        .await
        .err()
        .ok_or("sent")?;
    assert!(
        matches!(
            mqtt_error(&err),
            Some(MqttError::PacketTooLarge { limit: 256, .. })
        ),
        "{err:?}"
    );
    let err = mqtt
        .publish("q", b"", QoS::ExactlyOnce)
        .await
        .err()
        .ok_or("sent")?;
    assert!(matches!(
        mqtt_error(&err),
        Some(MqttError::NotSupportedByBroker { .. })
    ));
    let err = mqtt
        .publish_with("r", b"x", PublishOptions::new(QoS::AtMostOnce).retain(true))
        .await
        .err()
        .ok_or("sent")?;
    assert!(matches!(
        mqtt_error(&err),
        Some(MqttError::NotSupportedByBroker { .. })
    ));
    // Many QoS 1 publishes with a receive maximum of 2 all complete.
    let mut tasks = Vec::new();
    for i in 0..10 {
        let m = mqtt.clone();
        tasks.push(tokio::spawn(async move {
            m.publish(&format!("n/{i}"), b"x", QoS::AtLeastOnce).await
        }));
    }
    for t in tasks {
        t.await??;
    }
    assert_eq!(broker.received().len(), 10);
    // The granted QoS is capped.
    let sub = mqtt.subscribe("n/#", QoS::ExactlyOnce).await?;
    assert_eq!(sub.granted_qos(), QoS::AtLeastOnce);

    // Fields too long for their 16-bit length prefix are refused, never
    // truncated on the wire.
    let long = "x".repeat(70_000);
    let err = mqtt
        .publish_with(
            "n/long",
            b"",
            PublishOptions::new(QoS::AtMostOnce)
                .properties(MessageProperties::new().user_property("k", long.clone())),
        )
        .await
        .err()
        .ok_or("sent")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::InvalidRequest { .. })),
        "{err:?}"
    );
    let err = builder(&broker, ProtocolVersion::V5)
        .will(Will::new("w", long.as_bytes()))
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::InvalidRequest { .. })),
        "{err:?}"
    );
    let err = builder(&broker, ProtocolVersion::V5)
        .client_id(long.clone())
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::InvalidRequest { .. })),
        "{err:?}"
    );
    let err = mqtt
        .publish(&long, b"", QoS::AtMostOnce)
        .await
        .err()
        .ok_or("sent")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::InvalidRequest { .. })),
        "{err:?}"
    );
    assert_eq!(
        broker
            .received()
            .iter()
            .filter(|r| r.topic().len() > 1000)
            .count(),
        0
    );

    // Packets above the client's own limit are refused by the client.
    let small = builder(&broker, ProtocolVersion::V311)
        .max_packet_size(128)
        .connect()
        .await?;
    let mut big = small.subscribe("big/#", QoS::AtMostOnce).await?;
    broker.publish("big/x", &[1_u8; 200], QoS::AtMostOnce, false);
    let event = tokio::time::timeout(WAIT, big.next_event())
        .await?
        .ok_or("closed")?;
    assert!(matches!(event, MqttEvent::Reconnected { .. }), "{event:?}");
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn properties_and_subscription_options() -> TestResult {
    let broker = MockMqttBroker::start()?;
    let mqtt = builder(&broker, ProtocolVersion::V5).connect().await?;
    let mut own = mqtt
        .subscribe_with(
            "loop/#",
            SubscribeOptions::new(QoS::AtLeastOnce).no_local(true),
        )
        .await?;
    let mut props = mqtt.subscribe("props/#", QoS::AtLeastOnce).await?;
    mqtt.publish("loop/x", b"mine", QoS::AtLeastOnce).await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), own.next())
            .await
            .is_err(),
        "no local"
    );
    let properties = MessageProperties::new()
        .content_type("application/json")
        .correlation_data(b"c-1".to_vec())
        .response_topic("replies/1")
        .user_property("schema", "v2")
        .message_expiry(Duration::from_secs(60));
    mqtt.publish_with(
        "props/a",
        b"{}",
        PublishOptions::new(QoS::AtLeastOnce).properties(properties),
    )
    .await?;
    let m = next(&mut props).await?;
    let p = m.properties();
    assert_eq!(p.content_type_value(), Some("application/json"));
    assert_eq!(p.correlation_data_value(), Some(&b"c-1"[..]));
    assert_eq!(p.response_topic_value(), Some("replies/1"));
    assert_eq!(
        p.user_properties(),
        [("schema".to_string(), "v2".to_string())]
    );

    mqtt.publish_with(
        "retained/x",
        b"r",
        PublishOptions::new(QoS::AtMostOnce).retain(true),
    )
    .await?;
    let mut never = mqtt
        .subscribe_with(
            "retained/#",
            SubscribeOptions::new(QoS::AtMostOnce).retain_handling(RetainHandling::DoNotSend),
        )
        .await?;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), never.next())
            .await
            .is_err()
    );
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authentication_and_tls() -> TestResult {
    let pki = TestPki::generate()?;
    let broker = MockMqttBroker::builder()
        .tls(&pki)
        .user("sim", b"pa55")
        .start()?;
    for version in VERSIONS {
        let mqtt = builder(&broker, version)
            .tls(pki.tls_options())
            .server_name("localhost")
            .username("sim")
            .password("pa55")
            .connect()
            .await?;
        let mut sub = mqtt.subscribe("secure", QoS::AtLeastOnce).await?;
        mqtt.publish("secure", b"tls", QoS::AtLeastOnce).await?;
        assert_eq!(next(&mut sub).await?.payload(), b"tls");
        assert!(mqtt.target().starts_with("mqtts://"));
        assert!(!format!("{mqtt:?}").contains("pa55"));
        let err = builder(&broker, version)
            .tls(pki.tls_options())
            .username("sim")
            .password("wrong")
            .connect()
            .await
            .err()
            .ok_or("connected")?;
        assert!(
            mqtt_error(&err).is_some_and(MqttError::is_auth_failure),
            "{version:?} {err:?}"
        );
        assert!(!format!("{err:?}").contains("wrong"));
    }
    let groups = broker.tls_key_exchange_groups();
    assert!(
        !groups.is_empty() && groups.iter().all(|g| g.contains("MLKEM")),
        "{groups:?}"
    );
    let recorded = broker.connects();
    assert!(
        recorded
            .iter()
            .all(|c| c.username() == Some("sim") && c.has_password())
    );

    // Credentials never go out in clear text unless allowed.
    let plain = MockMqttBroker::start()?;
    let err = builder(&plain, ProtocolVersion::V5)
        .username("u")
        .password("p")
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(matches!(mqtt_error(&err), Some(MqttError::AuthRequiresTls)));

    // A broker that speaks only 3.1.1 refuses 5.0 with a typed code.
    let old = MockMqttBroker::builder().v311_only().start()?;
    let err = builder(&old, ProtocolVersion::V5)
        .connect()
        .await
        .err()
        .ok_or("connected")?;
    assert!(
        matches!(mqtt_error(&err), Some(MqttError::ConnectionRefused { code, .. }) if code.value() == 0x84),
        "{err:?}"
    );
    builder(&old, ProtocolVersion::V311)
        .connect()
        .await?
        .disconnect()
        .await;
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_alive_detects_a_silent_broker() -> TestResult {
    let broker = MockMqttBroker::start()?;
    let mqtt = builder(&broker, ProtocolVersion::V5)
        .keep_alive(Duration::from_secs(1))
        .timeouts(MqttTimeouts::new().handshake(Duration::from_millis(300)))
        .connect()
        .await?;
    let mut sub = mqtt.subscribe("x", QoS::AtMostOnce).await?;
    broker.ignore_pings(true);
    broker.wait_for_connections(2, Duration::from_secs(10))?;
    broker.ignore_pings(false);
    let event = tokio::time::timeout(Duration::from_secs(10), sub.next_event())
        .await?
        .ok_or("closed")?;
    assert!(matches!(event, MqttEvent::Reconnected { .. }), "{event:?}");
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_subscriber_holds_qos1_and_drops_qos0() -> TestResult {
    let broker = MockMqttBroker::start()?;
    let mqtt = builder(&broker, ProtocolVersion::V5)
        .subscription_capacity(2)
        .connect()
        .await?;
    let mut sub = mqtt.subscribe("flow/#", QoS::AtLeastOnce).await?;
    for i in 0..5 {
        broker.publish(&format!("flow/q0/{i}"), b"0", QoS::AtMostOnce, false);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        tokio::time::timeout(WAIT, sub.next_event()).await?,
        Some(MqttEvent::Dropped { count: 3 })
    );
    next(&mut sub).await?;
    next(&mut sub).await?;
    for i in 0..5 {
        broker.publish(
            &format!("flow/q1/{i}"),
            format!("{i}").as_bytes(),
            QoS::AtLeastOnce,
            false,
        );
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    for i in 0..5 {
        assert_eq!(next(&mut sub).await?.payload(), format!("{i}").as_bytes());
    }
    assert_eq!(sub.dropped(), 3);
    Ok(())
}

// The mock's wait helpers block the thread, so the client needs another.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hostile_brokers_are_bounded() -> TestResult {
    let cases: [&[u8]; 4] = [
        b"\x20\x02\x00\x00\x30\xff\xff\xff\xff\x7f",
        b"\x20\x02\x00\x00\x36\x03\x00\x01a",
        b"\x20\x02\x00\x00\xf0\x00",
        b"\x20\x02\x00\x00\x90\x03\x00\x07\x01",
    ];
    for script in cases {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let bytes = script.to_vec();
        let handle = std::thread::spawn(move || {
            if let Ok((mut tcp, _)) = listener.accept() {
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0_u8; 1024];
                let _ = tcp.read(&mut buf);
                let _ = tcp.write_all(&bytes);
                std::thread::sleep(Duration::from_millis(300));
            }
        });
        let mqtt = MqttClient::builder("127.0.0.1", port)
            .version(ProtocolVersion::V311)
            .reconnect_policy(RetryPolicy::no_retries())
            .connect()
            .await?;
        // The connection is dropped and reconnecting fails: the client closes.
        let deadline = std::time::Instant::now() + WAIT;
        while !mqtt.is_closed() {
            assert!(std::time::Instant::now() < deadline, "{script:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = handle.join();
    }

    // A first packet that is not CONNACK, and a broker that never answers.
    for script in [&b"\xd0\x00"[..], b""] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let port = listener.local_addr()?.port();
        let bytes = script.to_vec();
        let handle = std::thread::spawn(move || {
            if let Ok((mut tcp, _)) = listener.accept() {
                let _ = tcp.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0_u8; 1024];
                let _ = tcp.read(&mut buf);
                let _ = tcp.write_all(&bytes);
                std::thread::sleep(Duration::from_millis(500));
            }
        });
        let err = MqttClient::builder("127.0.0.1", port)
            .timeouts(MqttTimeouts::new().handshake(Duration::from_millis(200)))
            .connect()
            .await
            .err()
            .ok_or("connected")?;
        assert!(
            err.is_timeout() || matches!(err, NetError::Protocol { .. }),
            "{err:?}"
        );
        let _ = handle.join();
    }
    Ok(())
}

/// Retained copies of `topic` that reach `sub` before a marker the
/// subscriber publishes itself. The broker handles one connection's
/// packets in order, so every `SUBSCRIBE` the client wrote before the
/// marker has been answered (with its retained copy) before the marker.
async fn retained_copies_before_marker(
    client: &MqttClient,
    sub: &mut legalis_net::mqtt::MqttSubscription,
    topic: &str,
) -> Result<usize, Box<dyn std::error::Error>> {
    client.publish(topic, b"marker", QoS::AtLeastOnce).await?;
    let mut copies = 0;
    loop {
        let m = next(sub).await?;
        if m.payload() == b"marker" {
            return Ok(copies);
        }
        assert_eq!(m.payload(), b"retained");
        copies += 1;
    }
}

/// Regression: `subscribe()` right after `connect()` registered the filter
/// before the connection task had run its start-up `resume`, which sent a
/// `SUBSCRIBE` for every registered filter; the command then sent a second
/// one. The broker answered each with the retained message, so one
/// retained message reached the caller twice, even at QoS 0 ("at most
/// once"). A current-thread runtime makes the race deterministic.
#[tokio::test]
async fn regression_an_immediate_subscribe_delivers_a_retained_message_once() -> TestResult {
    for version in VERSIONS {
        for qos in [QoS::AtMostOnce, QoS::AtLeastOnce] {
            let broker = MockMqttBroker::start()?;
            broker.publish("r/t", b"retained", QoS::AtLeastOnce, true);
            let client = builder(&broker, version).connect().await?;
            let mut sub = client.subscribe("r/t", qos).await?;
            let copies = retained_copies_before_marker(&client, &mut sub, "r/t").await?;
            assert_eq!(copies, 1, "{version:?} {qos:?}");
            client.disconnect().await;
        }
    }
    Ok(())
}

/// Regression: `connect_with_subscriptions` registered its filters before
/// the connection task started, so the start-up `resume` and the initial
/// `SUBSCRIBE` both subscribed them.
#[tokio::test]
async fn regression_initial_subscriptions_deliver_a_retained_message_once() -> TestResult {
    for version in VERSIONS {
        for qos in [QoS::AtMostOnce, QoS::AtLeastOnce] {
            let broker = MockMqttBroker::start()?;
            broker.publish("r/t", b"retained", QoS::AtLeastOnce, true);
            let (client, mut subs) = builder(&broker, version)
                .connect_with_subscriptions(&[("r/t", SubscribeOptions::new(qos))])
                .await?;
            let sub = subs.first_mut().ok_or("no subscription")?;
            let copies = retained_copies_before_marker(&client, sub, "r/t").await?;
            assert_eq!(copies, 1, "{version:?} {qos:?}");
            client.disconnect().await;
        }
    }
    Ok(())
}

/// Regression, same defect on reconnection: a `subscribe()` made while the
/// client waits to reconnect is held and sent after the new connection's
/// `resume`, which had already resubscribed it (it was registered), so the
/// broker answered two `SUBSCRIBE`s with the retained message.
#[tokio::test]
async fn regression_a_subscribe_during_reconnection_delivers_a_retained_message_once() -> TestResult
{
    for version in VERSIONS {
        let broker = MockMqttBroker::start()?;
        broker.publish("r/t", b"retained", QoS::AtLeastOnce, true);
        // A fixed 500 ms pause before reconnecting (the jitter draw is
        // `value % (ceiling + 1)`, so the ceiling itself), so the
        // subscription below is made while the client waits.
        let client = builder(&broker, version)
            .reconnect_policy(
                RetryPolicy::new()
                    .max_attempts(50)
                    .initial_backoff(Duration::from_millis(500))
                    .max_backoff(Duration::from_millis(500))
                    .no_max_elapsed(),
            )
            .random(std::sync::Arc::new(ScriptedRandom::constant(500_000_000)))
            .connect()
            .await?;
        let mut other = client.subscribe("other/x", QoS::AtMostOnce).await?;
        broker.kill_connections();
        tokio::time::sleep(Duration::from_millis(100)).await;
        // Normally held until the reconnection; if the loss was not seen
        // yet (a loaded machine), it fails with `Disconnected`: try again.
        let mut sub = None;
        for _ in 0..20 {
            match client.subscribe("r/t", QoS::AtMostOnce).await {
                Ok(s) => {
                    sub = Some(s);
                    break;
                }
                Err(e) if matches!(mqtt_error(&e), Some(MqttError::Disconnected { .. })) => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let mut sub = sub.ok_or("subscribe never succeeded")?;
        // The subscription was made across a reconnection.
        match tokio::time::timeout(WAIT, other.next_event()).await? {
            Some(MqttEvent::Reconnected { .. }) => {}
            event => return Err(format!("{version:?}: {event:?}").into()),
        }
        let copies = retained_copies_before_marker(&client, &mut sub, "r/t").await?;
        assert_eq!(copies, 1, "{version:?}");
        client.disconnect().await;
    }
    Ok(())
}
