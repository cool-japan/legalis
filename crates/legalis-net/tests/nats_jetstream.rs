//! JetStream against the in-process mock: streams, publish acknowledgements
//! and de-duplicated retries, expectations, pull consumers, acknowledgement
//! (ack, nak, in-progress, term), redelivery after `ack_wait`, work queues,
//! and the typed refusal of push consumers.
#![cfg(feature = "nats")]

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::nats::jetstream::{
    ConsumerConfig, DeliverPolicy, PublishOptions, Retention, StreamConfig,
};
use legalis_net::nats::{NatsClient, NatsError, NatsTimeouts};
use legalis_net::test_util::nats::MockNatsServer;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PULL: Duration = Duration::from_millis(200);

async fn connect(server: &MockNatsServer) -> Result<NatsClient, NetError> {
    NatsClient::builder("127.0.0.1", server.port())
        .timeouts(NatsTimeouts::new().request(Duration::from_secs(2)))
        .connect()
        .await
}

fn js_code(err: &NetError) -> Option<(u16, u32)> {
    match err.as_nats() {
        Some(NatsError::JetStream { code, err_code, .. }) => Some((*code, *err_code)),
        _ => None,
    }
}

#[tokio::test]
async fn streams_publish_and_deduplicate() -> TestResult {
    let server = MockNatsServer::builder().jetstream(true).start()?;
    let nats = connect(&server).await?;
    let js = nats.jetstream();
    let info = js
        .create_stream(
            &StreamConfig::new("EVENTS", ["events.>"]).duplicate_window(Duration::from_secs(60)),
        )
        .await?;
    assert_eq!((info.name(), info.messages()), ("EVENTS", 0));
    assert_eq!(info.duplicate_window(), Duration::from_secs(60));
    // Creating it again with the same configuration is accepted.
    js.create_stream(&StreamConfig::new("EVENTS", ["events.>"]))
        .await?;
    let err = js
        .create_stream(&StreamConfig::new("EVENTS", ["other.>"]))
        .await
        .err()
        .ok_or("accepted")?;
    assert_eq!(js_code(&err), Some((400, 10058)));

    let ack = js.publish("events.enacted", b"1").await?;
    assert_eq!(
        (ack.stream(), ack.sequence(), ack.is_duplicate()),
        ("EVENTS", 1, false)
    );
    let options = PublishOptions::new().message_id("statute-7");
    assert_eq!(
        js.publish_with("events.enacted", options.clone(), b"2")
            .await?
            .sequence(),
        2
    );
    let again = js.publish_with("events.enacted", options, b"2").await?;
    assert!(again.is_duplicate());
    assert_eq!(again.sequence(), 2);

    // A lost acknowledgement is retried with the same message id, so the
    // message is stored once.
    server.drop_pub_acks(1);
    let js_fast = js.clone().timeout(Duration::from_millis(200));
    let ack = js_fast.publish("events.amended", b"3").await?;
    assert!(ack.is_duplicate(), "{ack:?}");
    assert_eq!(ack.sequence(), 3);
    assert_eq!(server.stream_message_count("EVENTS"), Some(3));
    // Without retries the loss is reported, with the message id that
    // makes publishing again safe.
    server.drop_pub_acks(1);
    let err = js_fast
        .clone()
        .publish_attempts(1)
        .publish("events.amended", b"4")
        .await
        .err()
        .ok_or("acked")?;
    let Some(NatsError::PublishOutcomeUnknown { message_id, .. }) = err.as_nats() else {
        return Err(format!("{err:?}").into());
    };
    let again = js
        .publish_with(
            "events.amended",
            PublishOptions::new().message_id(message_id.clone()),
            b"4",
        )
        .await?;
    assert!(again.is_duplicate(), "{again:?}");
    assert_eq!(again.sequence(), 4);

    // Expectations.
    let err = js
        .publish_with(
            "events.x",
            PublishOptions::new().expected_last_sequence(1),
            b"",
        )
        .await
        .err()
        .ok_or("accepted")?;
    assert_eq!(js_code(&err), Some((400, 10071)));
    let err = js
        .publish_with(
            "events.x",
            PublishOptions::new().expected_stream("OTHER"),
            b"",
        )
        .await
        .err()
        .ok_or("accepted")?;
    assert_eq!(js_code(&err), Some((400, 10060)));
    // No stream captures the subject.
    let err = js.publish("nowhere", b"").await.err().ok_or("accepted")?;
    assert_eq!(js_code(&err).map(|c| c.0), Some(503));

    let info = js.stream_info("EVENTS").await?;
    assert_eq!((info.messages(), info.last_sequence()), (4, 4));
    js.delete_stream("EVENTS").await?;
    let err = js.stream_info("EVENTS").await.err().ok_or("exists")?;
    assert_eq!(js_code(&err), Some((404, 10059)));
    assert!(js.stream_info("bad.name").await.is_err());
    Ok(())
}

#[tokio::test]
async fn pull_consumers_acknowledge_and_redeliver() -> TestResult {
    let server = MockNatsServer::builder().jetstream(true).start()?;
    let nats = connect(&server).await?;
    let js = nats.jetstream();
    js.create_stream(&StreamConfig::new("LAWS", ["laws.>"]))
        .await?;
    for i in 1..=3 {
        js.publish(&format!("laws.{i}"), format!("law {i}")).await?;
    }
    let consumer = js
        .create_consumer(
            "LAWS",
            &ConsumerConfig::durable("indexer").ack_wait(Duration::from_millis(300)),
        )
        .await?;
    let batch = consumer.fetch(10, PULL).await?;
    assert_eq!(batch.len(), 3);
    let meta = batch[0].metadata();
    assert_eq!((meta.stream(), meta.consumer()), ("LAWS", "indexer"));
    assert_eq!(
        (meta.stream_sequence(), meta.delivered(), meta.pending()),
        (1, 1, 2)
    );
    assert_eq!(batch[0].subject(), "laws.1");
    batch[0].ack_confirmed().await?;
    batch[1].nak().await?;
    batch[2].term().await?;
    nats.flush().await?;

    // The nak'd message comes back, delivered twice; the terminated one
    // does not.
    let again = consumer.fetch(10, PULL).await?;
    assert_eq!(again.len(), 1);
    assert_eq!(
        (
            again[0].metadata().stream_sequence(),
            again[0].metadata().delivered()
        ),
        (2, 2)
    );

    // Not acknowledged: delivered again after ack_wait; in_progress
    // extends the wait.
    again[0].in_progress().await?;
    assert!(
        consumer
            .fetch(1, Duration::from_millis(100))
            .await?
            .is_empty()
    );
    tokio::time::sleep(Duration::from_millis(350)).await;
    let third = consumer.fetch(1, PULL).await?;
    assert_eq!(third.len(), 1);
    assert_eq!(third[0].metadata().delivered(), 3);
    third[0].ack_confirmed().await?;
    assert_eq!(server.consumer_acks("LAWS", "indexer"), Some(2));

    // Batches are honoured and an empty pull returns nothing after expiry.
    for i in 4..=8 {
        js.publish(&format!("laws.{i}"), b"x").await?;
    }
    let two = consumer.fetch(2, PULL).await?;
    assert_eq!(two.len(), 2);
    for m in &two {
        m.ack().await?;
    }
    let rest = consumer.fetch(10, PULL).await?;
    assert_eq!(rest.len(), 3);
    for m in &rest {
        m.ack_confirmed().await?;
    }
    let started = std::time::Instant::now();
    assert!(consumer.fetch(5, PULL).await?.is_empty());
    assert!(started.elapsed() < Duration::from_secs(2));

    let info = consumer.info().await?;
    assert_eq!((info.ack_pending(), info.pending()), (0, 0));
    assert!(consumer.fetch(0, PULL).await.is_err());
    Ok(())
}

#[tokio::test]
async fn consumers_are_durable_and_typed_when_missing() -> TestResult {
    let server = MockNatsServer::builder().jetstream(true).start()?;
    let nats = connect(&server).await?;
    let js = nats.jetstream();
    js.create_stream(&StreamConfig::new("Q", ["q.*"]).retention(Retention::WorkQueue))
        .await?;
    js.publish("q.a", b"old").await?;
    let config = ConsumerConfig::durable("work")
        .filter_subject("q.*")
        .deliver_policy(DeliverPolicy::All)
        .max_deliver(3);
    js.create_consumer("Q", &config).await?;
    // Another client binds to the same durable consumer.
    let other = connect(&server).await?;
    let bound = other.jetstream().consumer("Q", "work").await?;
    let batch = bound.fetch(5, PULL).await?;
    assert_eq!(batch.len(), 1);
    batch[0].ack_confirmed().await?;
    // Work-queue retention removes acknowledged messages.
    assert_eq!(server.stream_message_count("Q"), Some(0));

    let err = js.consumer("Q", "missing").await.err().ok_or("exists")?;
    assert_eq!(js_code(&err), Some((404, 10014)));
    let err = js
        .create_consumer("NOPE", &config)
        .await
        .err()
        .ok_or("created")?;
    assert_eq!(js_code(&err), Some((404, 10059)));
    let err = js
        .push_consumer("Q", "work")
        .await
        .err()
        .ok_or("supported")?;
    assert!(matches!(err.as_nats(), Some(NatsError::Unsupported { .. })));
    js.delete_consumer("Q", "work").await?;
    let err = bound.fetch(1, PULL).await.err().ok_or("fetched")?;
    assert_eq!(js_code(&err).map(|c| c.0), Some(503));
    Ok(())
}

#[tokio::test]
async fn jetstream_disabled_is_reported() -> TestResult {
    let server = MockNatsServer::start()?;
    let nats = connect(&server).await?;
    let err = nats
        .jetstream()
        .create_stream(&StreamConfig::new("S", ["s"]))
        .await
        .err()
        .ok_or("created")?;
    assert_eq!(js_code(&err).map(|c| c.0), Some(503));
    Ok(())
}
