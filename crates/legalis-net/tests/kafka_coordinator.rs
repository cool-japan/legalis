//! Group-coordinator discovery against a broker that is still starting:
//! `FindCoordinator` and the group requests answer
//! `COORDINATOR_LOAD_IN_PROGRESS`, `COORDINATOR_NOT_AVAILABLE` or
//! `NOT_COORDINATOR` for a while, as a freshly started Kafka does. The
//! client retries them with backoff until the coordinator deadline
//! (`KafkaTimeouts::coordinator`, 60 s by default like the Java client's
//! `default.api.timeout.ms`), whatever the attempt count of the retry
//! policy, and reports a typed timeout when the deadline passes.
#![cfg(all(feature = "kafka", feature = "test-util"))]

use std::sync::Arc;
use std::time::Duration;

use legalis_net::NetError;
use legalis_net::TimeoutScope;
use legalis_net::http::RetryPolicy;
use legalis_net::kafka::{
    ErrorCode, FetchOptions, GroupOptions, KafkaClient, KafkaClientBuilder, KafkaTimeouts,
    TopicPartition,
};
use legalis_net::test_util::ManualClock;
use legalis_net::test_util::kafka::{MockKafkaApi, MockKafkaBroker};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Three attempts, as the gatekeeper found: far fewer than a starting
/// broker needs.
fn few_retries() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(3)
        .initial_backoff(Duration::from_millis(100))
        .max_backoff(Duration::from_secs(1))
        .max_elapsed(Duration::from_secs(5))
}

fn builder(broker: &MockKafkaBroker, clock: &Arc<ManualClock>) -> KafkaClientBuilder {
    KafkaClient::builder([broker.bootstrap()])
        .client_id("legalis-test")
        .retry_policy(few_retries())
        .clock(clock.clone())
}

fn group_options(group: &str) -> GroupOptions {
    GroupOptions::new(group)
        .session_timeout(Duration::from_secs(5))
        .rebalance_timeout(Duration::from_secs(5))
        .heartbeat_interval(Duration::from_secs(60))
        .fetch(FetchOptions::new().max_wait(Duration::from_millis(20)))
}

/// Regression: with a retry policy of three attempts, eight
/// `COORDINATOR_LOAD_IN_PROGRESS` answers to `FindCoordinator` failed the
/// first group operation of a fresh broker.
#[tokio::test(flavor = "multi_thread")]
async fn regression_find_coordinator_waits_for_a_loading_coordinator() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let clock = Arc::new(ManualClock::new());
    let client = builder(&broker, &clock).connect().await?;
    broker.fail_next(
        MockKafkaApi::FindCoordinator,
        ErrorCode::COORDINATOR_LOAD_IN_PROGRESS,
        8,
    );
    let consumer = client.consumer(legalis_net::kafka::ConsumerOptions::new().group_id("g"))?;
    consumer
        .commit_offsets(&[(TopicPartition::new("t", 0), 3)])
        .await?;
    assert_eq!(broker.committed("g", "t", 0), Some(3));
    assert_eq!(broker.request_count(MockKafkaApi::FindCoordinator), 9);
    assert!(clock.elapsed() < Duration::from_secs(60));
    Ok(())
}

/// Regression: a coordinator that answers `NOT_COORDINATOR` and then
/// `COORDINATOR_LOAD_IN_PROGRESS` to `JoinGroup` several times (it was
/// elected but has not loaded the group yet) failed `group_consumer`.
#[tokio::test(flavor = "multi_thread")]
async fn regression_join_group_waits_for_the_coordinator_to_become_ready() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 2).start()?;
    let clock = Arc::new(ManualClock::new());
    let client = builder(&broker, &clock).connect().await?;
    broker.fail_next(
        MockKafkaApi::FindCoordinator,
        ErrorCode::COORDINATOR_NOT_AVAILABLE,
        3,
    );
    broker.fail_next(MockKafkaApi::JoinGroup, ErrorCode::NOT_COORDINATOR, 4);
    broker.fail_next(
        MockKafkaApi::JoinGroup,
        ErrorCode::COORDINATOR_LOAD_IN_PROGRESS,
        4,
    );
    let consumer = client.group_consumer(group_options("g"), &["t"]).await?;
    assert_eq!(consumer.assignment().len(), 2);
    assert!(broker.request_count(MockKafkaApi::JoinGroup) >= 9);
    consumer.close().await?;
    Ok(())
}

/// A coordinator that never becomes ready: a typed timeout once the
/// configured deadline has passed on the injected clock, not after the
/// attempt count, and not a hang.
#[tokio::test(flavor = "multi_thread")]
async fn a_coordinator_that_never_loads_times_out_at_the_deadline() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let clock = Arc::new(ManualClock::new());
    let client = builder(&broker, &clock)
        .timeouts(KafkaTimeouts::new().coordinator(Duration::from_secs(20)))
        .connect()
        .await?;
    broker.fail_next(
        MockKafkaApi::FindCoordinator,
        ErrorCode::COORDINATOR_LOAD_IN_PROGRESS,
        usize::MAX,
    );
    let consumer = client.consumer(legalis_net::kafka::ConsumerOptions::new().group_id("g"))?;
    let err = tokio::time::timeout(
        Duration::from_secs(60),
        consumer.commit_offsets(&[(TopicPartition::new("t", 0), 1)]),
    )
    .await?
    .err()
    .ok_or("a commit without a coordinator succeeded")?;
    assert!(
        matches!(
            err,
            NetError::Timeout {
                scope: TimeoutScope::Operation,
                after,
                ..
            } if after == Duration::from_secs(20)
        ),
        "{err:?}"
    );
    assert!(broker.request_count(MockKafkaApi::FindCoordinator) > 3);
    let elapsed = clock.elapsed();
    assert!(
        elapsed >= Duration::from_secs(20) && elapsed <= Duration::from_secs(21),
        "{elapsed:?}"
    );
    Ok(())
}

/// Errors that are not about the coordinator keep the policy's attempt
/// count: `GROUP_AUTHORIZATION_FAILED` is not retried at all.
#[tokio::test(flavor = "multi_thread")]
async fn other_find_coordinator_errors_are_not_retried_until_the_deadline() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let clock = Arc::new(ManualClock::new());
    let client = builder(&broker, &clock).connect().await?;
    broker.fail_next(
        MockKafkaApi::FindCoordinator,
        ErrorCode::GROUP_AUTHORIZATION_FAILED,
        usize::MAX,
    );
    let consumer = client.consumer(legalis_net::kafka::ConsumerOptions::new().group_id("g"))?;
    let err = consumer
        .commit_offsets(&[(TopicPartition::new("t", 0), 1)])
        .await
        .err()
        .ok_or("an unauthorised commit succeeded")?;
    assert_eq!(
        err.as_kafka().and_then(|e| e.error_code()),
        Some(ErrorCode::GROUP_AUTHORIZATION_FAILED)
    );
    assert_eq!(broker.request_count(MockKafkaApi::FindCoordinator), 1);
    Ok(())
}

/// Regression: once the member was given up for not polling, the heartbeat
/// task went round its loop without ever yielding when the clock is manual
/// (its sleeps are over at once). It could then not be aborted, and dropping
/// the runtime waited for it for ever. `close()` usually won the race, so the
/// test above hung only now and then, on a loaded machine.
#[test]
fn regression_a_given_up_member_does_not_block_the_runtime() -> TestResult {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> TestResult {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()?;
            runtime.block_on(async {
                let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
                let clock = Arc::new(ManualClock::new());
                let client = builder(&broker, &clock).connect().await?;
                let consumer = client.group_consumer(group_options("g"), &["t"]).await?;
                // The first heartbeat finds the last poll 60 s ago.
                while consumer.generation() >= 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                consumer.close().await?;
                Ok::<(), Box<dyn std::error::Error>>(())
            })
            // The runtime is dropped here.
        })();
        let _ = done.send(result.map_err(|e| e.to_string()));
    });
    finished.recv_timeout(Duration::from_secs(30))??;
    Ok(())
}
