//! Messages reach their destination, and count only once acknowledged.

use super::*;
use std::time::Duration;

#[cfg(any(
    feature = "stream-kafka",
    feature = "stream-nats",
    feature = "stream-kinesis"
))]
use legalis_net::http::RetryPolicy;
use legalis_net::test_util::{MockHttpServer, MockResponse};
use legalis_net::webhook::{EVENT_ID_HEADER, SIGNATURE_HEADER, WebhookSecret};

const SECRET: &str = "a-webhook-secret-of-some-length";

fn message() -> StreamMessage {
    let mut message = StreamMessage::new("statute.updated", "jp-tax-1", r#"{"version":2}"#);
    message.message_id = Uuid::from_u128(0x1234);
    message.timestamp = DateTime::<Utc>::from_timestamp(1_800_000_000, 0).unwrap_or_default();
    message
}

fn auth(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn unknown_and_disabled_streams_are_errors() {
    let mut manager = EventStreamManager::new();
    assert!(
        manager
            .try_publish("missing", message())
            .is_err_and(|e| matches!(e, ServiceError::InvalidInput(_)))
    );
    manager.add_stream(
        StreamConfig::new("off", StreamDestination::Webhook, "https://x.example", "t")
            .with_enabled(false),
    );
    assert!(manager.publish("off", message()).is_err());
    assert_eq!(manager.get_message_count("off"), 0);
}

#[test]
fn the_old_publish_no_longer_counts_messages_it_did_not_send() {
    // 0.1.6 counted this message as published without contacting anyone.
    let mut manager = EventStreamManager::new();
    manager.add_stream(StreamConfig::new(
        "hook",
        StreamDestination::Webhook,
        "https://127.0.0.1:1/hook",
        "t",
    ));
    let refused = manager.publish("hook", message());
    assert!(refused.is_err());
    assert_eq!(manager.get_message_count("hook"), 0);
}

#[test]
fn webhooks_are_signed_and_counted_after_a_2xx() {
    let server = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    server.on("POST", "/hook").respond(MockResponse::new(204));
    let mut manager = EventStreamManager::new()
        .with_connect_options(StreamConnectOptions::new().http(server.client_options()));
    manager.add_stream(
        StreamConfig::new(
            "hook",
            StreamDestination::Webhook,
            server.url("/hook"),
            "ignored",
        )
        .with_auth(auth(&[("secret", SECRET)])),
    );
    let receipt = manager
        .try_publish("hook", message())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(receipt.destination, StreamDestination::Webhook);
    assert_eq!(manager.get_message_count("hook"), 1);

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    let event_id = request.header(EVENT_ID_HEADER).unwrap_or_default();
    assert_eq!(event_id, Uuid::from_u128(0x1234).to_string());
    let signature = request.header(SIGNATURE_HEADER).unwrap_or_default();
    let timestamp: u64 = signature
        .split(',')
        .find_map(|part| part.strip_prefix("t="))
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| panic!("no timestamp in {signature}"));
    let secret = WebhookSecret::new(SECRET.as_bytes().to_vec()).unwrap_or_else(|e| panic!("{e}"));
    let verified = legalis_net::webhook::verify(
        signature,
        event_id,
        request.body(),
        &secret,
        Duration::from_secs(1),
        std::time::UNIX_EPOCH + Duration::from_secs(timestamp),
    );
    assert!(verified.is_ok(), "{verified:?}");
    let body: StreamMessage =
        serde_json::from_slice(request.body()).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(body.statute_id, "jp-tax-1");
    assert_eq!(body.payload, r#"{"version":2}"#);

    // A refusal is an error and is not counted.
    let failing = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    failing
        .on("POST", "/hook")
        .respond(MockResponse::text(400, "no"));
    let mut manager = EventStreamManager::new()
        .with_connect_options(StreamConnectOptions::new().http(failing.client_options()));
    manager.add_stream(
        StreamConfig::new(
            "hook",
            StreamDestination::Webhook,
            failing.url("/hook"),
            "t",
        )
        .with_auth(auth(&[("secret", SECRET)])),
    );
    assert!(manager.try_publish("hook", message()).is_err());
    assert_eq!(manager.get_message_count("hook"), 0);
}

#[test]
fn webhook_configuration_is_checked() {
    let mut manager = EventStreamManager::new();
    manager.add_stream(StreamConfig::new(
        "no-secret",
        StreamDestination::Webhook,
        "https://hooks.example/x",
        "t",
    ));
    assert!(
        manager
            .try_publish("no-secret", message())
            .is_err_and(|e| e.is_not_configured())
    );
    manager.add_stream(
        StreamConfig::new(
            "plain",
            StreamDestination::Webhook,
            "http://hooks.example/x",
            "t",
        )
        .with_auth(auth(&[("secret", SECRET)])),
    );
    assert!(
        manager
            .try_publish("plain", message())
            .is_err_and(|e| matches!(e, ServiceError::InvalidInput(_)))
    );
    manager.add_stream(StreamConfig::new(
        "empty",
        StreamDestination::Webhook,
        " ",
        "t",
    ));
    assert!(
        manager
            .try_publish("empty", message())
            .is_err_and(|e| e.is_not_configured())
    );
}

#[test]
fn debug_output_hides_credentials() {
    let config =
        StreamConfig::new("k", StreamDestination::Kafka, "broker:9092", "t").with_auth(auth(&[
            ("username", "svc"),
            ("password", "hunter2-very-secret"),
        ]));
    let text = format!("{config:?}");
    assert!(!text.contains("hunter2"), "{text}");
    assert!(text.contains("password"), "{text}");
    let manager = EventStreamManager::new();
    assert!(!format!("{manager:?}").contains("hunter2"));
}

#[test]
fn a_custom_publisher_is_used_and_its_errors_are_not_counted() {
    #[derive(Debug)]
    struct Flaky(Mutex<u32>);
    impl StreamPublisher for Flaky {
        fn publish<'a>(&'a self, message: &'a StreamMessage) -> PublishFuture<'a> {
            Box::pin(async move {
                let mut calls = lock(&self.0);
                *calls += 1;
                if *calls == 1 {
                    Err(ServiceError::OutcomeUnknown("ack lost".into()))
                } else {
                    Ok(PublishReceipt {
                        destination: StreamDestination::Nats,
                        reference: message.statute_id.clone(),
                        duplicate: false,
                    })
                }
            })
        }
    }
    let mut manager = EventStreamManager::new();
    manager.add_stream(StreamConfig::new(
        "custom",
        StreamDestination::Nats,
        "nats://unused",
        "s",
    ));
    manager.set_publisher("custom", Arc::new(Flaky(Mutex::new(0))));
    let first = manager.try_publish("custom", message());
    assert!(first.is_err_and(|e| e.is_outcome_unknown()));
    assert_eq!(manager.get_message_count("custom"), 0);
    assert!(manager.try_publish("custom", message()).is_ok());
    assert_eq!(manager.get_message_count("custom"), 1);
}

#[test]
fn publishing_from_inside_async_code_does_not_panic() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("{e}"));
    runtime.block_on(async {
        let mut manager = EventStreamManager::new();
        manager.add_stream(StreamConfig::new(
            "hook",
            StreamDestination::Webhook,
            "https://hooks.example/x",
            "t",
        ));
        assert!(manager.try_publish("hook", message()).is_err());
        // Dropping the manager (and its runtime) here must not panic.
        drop(manager);
    });
}

#[cfg(not(feature = "stream-kafka"))]
#[test]
fn kafka_without_its_feature_is_unsupported() {
    let mut manager = EventStreamManager::new();
    manager.add_stream(StreamConfig::new(
        "k",
        StreamDestination::Kafka,
        "127.0.0.1:9092",
        "t",
    ));
    let err = manager.try_publish("k", message());
    assert!(err.is_err_and(|e| matches!(e, ServiceError::Unsupported { .. })));
}

#[cfg(feature = "stream-kafka")]
#[test]
fn kafka_records_are_keyed_by_statute_and_lost_answers_are_outcome_unknown() {
    use legalis_net::test_util::kafka::MockKafkaBroker;

    let broker = MockKafkaBroker::builder()
        .topic("statutes", 1)
        .start()
        .unwrap_or_else(|e| panic!("{e}"));
    let options = StreamConnectOptions::new()
        .allow_plaintext(true)
        .retry_policy(RetryPolicy::no_retries());
    let mut manager = EventStreamManager::new().with_connect_options(options);
    manager.add_stream(StreamConfig::new(
        "k",
        StreamDestination::Kafka,
        broker.bootstrap(),
        "statutes",
    ));
    let receipt = manager
        .try_publish("k", message())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(receipt.reference, "statutes/0@0");
    let records = broker
        .records("statutes", 0)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].key(), Some(&b"jp-tax-1"[..]));
    assert_eq!(manager.get_message_count("k"), 1);

    broker.drop_after_append(1);
    let lost = manager.try_publish("k", message());
    assert!(lost.is_err_and(|e| e.is_outcome_unknown()));
    assert_eq!(manager.get_message_count("k"), 1);
    // The publisher keeps working afterwards.
    assert!(manager.try_publish("k", message()).is_ok());
    assert_eq!(manager.get_message_count("k"), 2);
}

#[cfg(feature = "stream-nats")]
#[test]
fn nats_needs_a_jetstream_ack_and_reports_a_lost_one() {
    use legalis_net::nats::NatsClient;
    use legalis_net::nats::jetstream::StreamConfig as JsStream;
    use legalis_net::test_util::nats::MockNatsServer;

    let server = MockNatsServer::builder()
        .jetstream(true)
        .start()
        .unwrap_or_else(|e| panic!("{e}"));
    let options = StreamConnectOptions::new()
        .allow_plaintext(true)
        .ack_timeout(Duration::from_millis(300))
        .retry_policy(RetryPolicy::no_retries());
    let mut manager = EventStreamManager::new().with_connect_options(options);
    manager.add_stream(StreamConfig::new(
        "n",
        StreamDestination::Nats,
        server.url(),
        "registry.events",
    ));
    // No stream captures the subject: nothing acknowledges, nothing counts.
    assert!(manager.try_publish("n", message()).is_err());
    assert_eq!(manager.get_message_count("n"), 0);

    let url = server.url();
    crate::runtime::block_on_dedicated(async move {
        let client = NatsClient::connect_url(&url).await?;
        client
            .jetstream()
            .create_stream(&JsStream::new("REGISTRY", ["registry.>"]))
            .await
            .map(|_| ())
    })
    .unwrap_or_else(|e| panic!("{e}"))
    .unwrap_or_else(|e| panic!("{e}"));

    let receipt = manager
        .try_publish("n", message())
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(receipt.reference, "REGISTRY#1");
    assert_eq!(server.stream_message_count("REGISTRY"), Some(1));
    // The same message id again is recognised as a duplicate.
    let again = manager
        .try_publish("n", message())
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(again.duplicate);
    assert_eq!(server.stream_message_count("REGISTRY"), Some(1));

    server.drop_pub_acks(1);
    let mut fresh = message();
    fresh.message_id = Uuid::from_u128(0x5678);
    let lost = manager.try_publish("n", fresh);
    assert!(lost.is_err_and(|e| e.is_outcome_unknown()));
    assert_eq!(manager.get_message_count("n"), 2);
}

#[cfg(feature = "stream-kinesis")]
#[test]
fn kinesis_records_are_signed_and_lost_answers_are_outcome_unknown() {
    use legalis_net::test_util::kinesis::MockKinesis;

    let mock = MockKinesis::start("eu-central-1", "AKIDTEST", "kinesis-secret")
        .unwrap_or_else(|e| panic!("{e}"));
    mock.create_stream("registry", 2);
    let client = mock.http_client().unwrap_or_else(|e| panic!("{e}"));
    let options = StreamConnectOptions::new()
        .allow_plaintext(true)
        .http_client(client)
        .retry_policy(RetryPolicy::no_retries());
    let mut manager = EventStreamManager::new().with_connect_options(options);
    manager.add_stream(
        StreamConfig::new(
            "kin",
            StreamDestination::Kinesis,
            "eu-central-1",
            "registry",
        )
        .with_auth(auth(&[
            ("access_key_id", "AKIDTEST"),
            ("secret_access_key", "kinesis-secret"),
            ("endpoint", &mock.endpoint()),
        ])),
    );
    let receipt = manager
        .try_publish("kin", message())
        .unwrap_or_else(|e| panic!("{e}"));
    let stored = mock.records("registry");
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].partition_key(), "jp-tax-1");
    assert!(receipt.reference.ends_with(stored[0].sequence_number()));

    mock.drop_after_store(1);
    let lost = manager.try_publish("kin", message());
    assert!(lost.is_err_and(|e| e.is_outcome_unknown()));
    assert_eq!(manager.get_message_count("kin"), 1);

    // Without credentials nothing is sent.
    manager.add_stream(StreamConfig::new(
        "anon",
        StreamDestination::Kinesis,
        "eu-central-1",
        "registry",
    ));
    assert!(
        manager
            .try_publish("anon", message())
            .is_err_and(|e| e.is_not_configured())
    );
}

#[test]
fn public_types_keep_their_auto_traits() {
    fn check<T: Send + Sync + Unpin + std::panic::UnwindSafe + std::panic::RefUnwindSafe>() {}
    check::<EventStreamManager>();
    check::<StreamConfig>();
    check::<StreamMessage>();
    check::<crate::api_extensions::SubscriptionManager>();
    check::<crate::api_extensions::grpc::GrpcStatuteService>();
    check::<crate::api_extensions::sdk_gen::SdkGenerator>();
    check::<crate::api_extensions::sdk_gen::SdkConfig>();
}

#[test]
fn a_webhook_answer_lost_after_sending_is_outcome_unknown() {
    let server = MockHttpServer::start_tls().unwrap_or_else(|e| panic!("{e}"));
    server.on("POST", "/hook").respond(MockResponse::close());
    let client = legalis_net::http::HttpClient::builder(server.client_options())
        .retry_policy(legalis_net::http::RetryPolicy::no_retries())
        .build()
        .unwrap_or_else(|e| panic!("{e}"));
    let mut manager = EventStreamManager::new()
        .with_connect_options(StreamConnectOptions::new().http_client(client));
    manager.add_stream(
        StreamConfig::new("hook", StreamDestination::Webhook, server.url("/hook"), "t")
            .with_auth(auth(&[("secret", SECRET)])),
    );
    let lost = manager.try_publish("hook", message());
    assert!(lost.is_err_and(|e| e.is_outcome_unknown()));
    assert_eq!(server.request_count(), 1);
    assert_eq!(manager.get_message_count("hook"), 0);
}
