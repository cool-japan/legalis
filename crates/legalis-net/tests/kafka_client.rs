//! The Kafka client against the mock broker.
#![cfg(all(feature = "kafka", feature = "test-util"))]

use std::time::Duration;

use legalis_net::NetError;
use legalis_net::http::RetryPolicy;
use legalis_net::kafka::{
    Acks, Compression, ConsumerOptions, ErrorCode, FetchOptions, GroupOptions, IsolationLevel,
    KafkaClient, KafkaClientBuilder, KafkaError, NewTopic, OffsetSpec, ProducerOptions, Record,
    SaslCredentials, SaslMechanism, StartOffset, TopicCreation, TopicPartition,
};
use legalis_net::test_util::TestPki;
use legalis_net::test_util::kafka::{MockKafkaApi, MockKafkaBroker};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn quick_retries() -> RetryPolicy {
    RetryPolicy::new()
        .max_attempts(4)
        .initial_backoff(Duration::from_millis(10))
        .max_backoff(Duration::from_millis(50))
        .max_elapsed(Duration::from_secs(5))
}

fn builder(broker: &MockKafkaBroker) -> KafkaClientBuilder {
    KafkaClient::builder([broker.bootstrap()])
        .client_id("legalis-test")
        .retry_policy(quick_retries())
}

fn kafka(error: &NetError) -> Option<&KafkaError> {
    error.as_kafka()
}

fn code(error: &NetError) -> Option<ErrorCode> {
    error.as_kafka().and_then(KafkaError::error_code)
}

#[tokio::test(flavor = "multi_thread")]
async fn produce_and_fetch_with_every_codec() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let mut expected = 0_i64;
    for codec in [
        Compression::None,
        Compression::Gzip,
        Compression::Snappy,
        Compression::Lz4,
        Compression::Zstd,
    ] {
        let producer = client.producer(ProducerOptions::new().compression(codec))?;
        let records: Vec<Record> = (0..25)
            .map(|i| {
                Record::new(format!("{}-{i}-{}", codec.name(), "payload ".repeat(i)).into_bytes())
                    .key(format!("k{i}").into_bytes())
                    .header("codec", codec.name())
                    .partition(0)
            })
            .collect();
        for (i, result) in producer
            .send_all("t", records)
            .await?
            .into_iter()
            .enumerate()
        {
            let meta = result.map_err(|e| e.to_string())?;
            assert_eq!(meta.offset(), Some(expected + i as i64));
            assert_eq!(meta.topic(), "t");
        }
        let batches = broker.raw_batches("t", 0)?;
        let last = batches.last().ok_or("no batch")?;
        // The codec is in the low three bits of the attributes (byte 22).
        let bits = i16::from_be_bytes([last[21], last[22]]) & 7;
        assert_eq!(Compression::from_name(codec.name()), Some(codec));
        assert_eq!(
            bits,
            match codec {
                Compression::None => 0,
                Compression::Gzip => 1,
                Compression::Snappy => 2,
                Compression::Lz4 => 3,
                _ => 4,
            }
        );
        let fetched = client
            .fetch(&TopicPartition::new("t", 0), expected, &FetchOptions::new())
            .await?;
        assert_eq!(fetched.records().len(), 25, "{codec:?}");
        let fifth = &fetched.records()[5];
        assert_eq!(fifth.offset(), expected + 5);
        assert_eq!(fifth.key(), Some(&b"k5"[..]));
        assert_eq!(fifth.header("codec"), Some(codec.name().as_bytes()));
        assert_eq!(
            fifth.value(),
            Some(format!("{}-5-{}", codec.name(), "payload ".repeat(5)).as_bytes())
        );
        expected += 25;
        assert_eq!(fetched.next_offset(), expected);
        assert_eq!(fetched.high_watermark(), expected);
    }
    // The mock's own decoding agrees.
    assert_eq!(broker.records("t", 0)?.len(), 125);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn acks_all_and_idempotence_are_the_defaults() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    assert_eq!(producer.options().acks_value(), Acks::All);
    assert!(producer.options().is_idempotent());
    producer.send("t", Record::new(b"x".to_vec())).await?;
    assert_eq!(broker.last_produce_acks(), Some(-1));
    assert_eq!(broker.request_count(MockKafkaApi::InitProducerId), 1);
    // A producer id and sequence 0 were stamped on the batch.
    let batch = &broker.raw_batches("t", 0)?[0];
    let producer_id = i64::from_be_bytes(batch[43..51].try_into()?);
    let sequence = i32::from_be_bytes(batch[53..57].try_into()?);
    assert!(producer_id >= 0);
    assert_eq!(sequence, 0);

    // Idempotence needs acks=all.
    let err = client
        .producer(ProducerOptions::new().acks(Acks::Leader))
        .err()
        .ok_or("idempotent acks=1 accepted")?;
    assert!(matches!(
        kafka(&err),
        Some(KafkaError::InvalidRequest { .. })
    ));
    let leader_only =
        client.producer(ProducerOptions::new().acks(Acks::Leader).idempotent(false))?;
    leader_only.send("t", Record::new(b"y".to_vec())).await?;
    assert_eq!(broker.last_produce_acks(), Some(1));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn an_idempotent_retry_does_not_duplicate() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    broker.time_out_after_append(1);
    let meta = producer.send("t", Record::new(b"once".to_vec())).await?;
    assert_eq!(meta.offset(), Some(0));
    broker.drop_after_append(1);
    let meta = producer.send("t", Record::new(b"twice".to_vec())).await?;
    assert_eq!(meta.offset(), Some(1));
    let records = broker.records("t", 0)?;
    assert_eq!(
        records.len(),
        2,
        "the retries were recognised as duplicates"
    );
    assert_eq!(broker.request_count(MockKafkaApi::Produce), 4);
    Ok(())
}

/// A random source that always fails, so backoff pauses are not jittered.
#[derive(Debug)]
struct NoJitter;

impl legalis_net::http::RandomSource for NoJitter {
    fn next_u64(&self) -> Option<u64> {
        None
    }
}

/// A send cancelled after its batch was appended (the caller's future was
/// dropped) leaves the sequence number in doubt: the next send must not
/// reuse it, or the broker takes the new batch for a duplicate of the
/// cancelled one and the new record is lost while `send` reports success.
#[tokio::test(flavor = "multi_thread")]
async fn a_cancelled_idempotent_send_does_not_swallow_the_next_record() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = KafkaClient::builder([broker.bootstrap()])
        .client_id("legalis-test")
        // No jitter: every pause is the full backoff.
        .random(std::sync::Arc::new(NoJitter))
        .retry_policy(
            RetryPolicy::new()
                .max_attempts(4)
                .initial_backoff(Duration::from_secs(5))
                .max_backoff(Duration::from_secs(5))
                .max_elapsed(Duration::from_secs(30)),
        )
        .connect()
        .await?;
    let producer = client.producer(ProducerOptions::new())?;
    producer.send("t", Record::new(b"warm".to_vec())).await?;
    // Appended, then answered REQUEST_TIMED_OUT: the client sits in its
    // five-second backoff when the caller gives up.
    broker.time_out_after_append(1);
    let cancelled = tokio::time::timeout(
        Duration::from_millis(500),
        producer.send("t", Record::new(b"A-cancelled".to_vec())),
    )
    .await;
    assert!(cancelled.is_err(), "the send was not cancelled");
    let meta = tokio::time::timeout(
        Duration::from_secs(10),
        producer.send("t", Record::new(b"B-must-be-written".to_vec())),
    )
    .await??;
    let values: Vec<Vec<u8>> = broker
        .records("t", 0)?
        .iter()
        .filter_map(|r| r.value().map(<[u8]>::to_vec))
        .collect();
    assert_eq!(
        values,
        vec![
            b"warm".to_vec(),
            b"A-cancelled".to_vec(),
            b"B-must-be-written".to_vec()
        ]
    );
    assert_eq!(meta.offset(), Some(2));
    Ok(())
}

/// A refusal after an earlier attempt that may have been appended leaves
/// the sequence number in doubt too: the next send must not reuse it.
#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_after_an_ambiguous_attempt_resets_the_sequence() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = KafkaClient::builder([broker.bootstrap()])
        .client_id("legalis-test")
        .random(std::sync::Arc::new(NoJitter))
        .retry_policy(
            RetryPolicy::new()
                .max_attempts(4)
                .initial_backoff(Duration::from_secs(1))
                .max_backoff(Duration::from_secs(1))
                .max_elapsed(Duration::from_secs(30)),
        )
        .connect()
        .await?;
    let producer = client.producer(ProducerOptions::new())?;
    producer.send("t", Record::new(b"warm".to_vec())).await?;
    let produced = broker.request_count(MockKafkaApi::Produce);
    // Appended, answer lost; the retry (after one second) is refused.
    broker.drop_after_append(1);
    let sender = producer.clone();
    let first =
        tokio::spawn(async move { sender.send("t", Record::new(b"A-maybe".to_vec())).await });
    tokio::time::timeout(Duration::from_secs(5), async {
        while broker.request_count(MockKafkaApi::Produce) <= produced {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await?;
    broker.fail_next(
        MockKafkaApi::Produce,
        ErrorCode::TOPIC_AUTHORIZATION_FAILED,
        1,
    );
    let err = first.await?.err().ok_or("the refused send succeeded")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::OutcomeUnknown { .. })),
        "{err:?}"
    );
    producer
        .send("t", Record::new(b"B-must-be-written".to_vec()))
        .await?;
    let values: Vec<Vec<u8>> = broker
        .records("t", 0)?
        .iter()
        .filter_map(|r| r.value().map(<[u8]>::to_vec))
        .collect();
    assert_eq!(
        values,
        vec![
            b"warm".to_vec(),
            b"A-maybe".to_vec(),
            b"B-must-be-written".to_vec()
        ]
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_lost_answer_is_reported_without_idempotence() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new().idempotent(false))?;
    broker.drop_after_append(1);
    let err = producer
        .send("t", Record::new(b"maybe".to_vec()))
        .await
        .err()
        .ok_or("a lost answer was reported as success")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::OutcomeUnknown { .. })),
        "{err:?}"
    );
    broker.time_out_after_append(1);
    let err = producer
        .send("t", Record::new(b"maybe again".to_vec()))
        .await
        .err()
        .ok_or("a timed-out append was reported as success")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::OutcomeUnknown { .. })),
        "{err:?}"
    );
    // Both did reach the log; nothing was sent twice.
    assert_eq!(broker.records("t", 0)?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn not_leader_refreshes_metadata_and_retries() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 2).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new().idempotent(false))?;
    producer
        .send("t", Record::new(b"warm".to_vec()).partition(1))
        .await?;
    let before = broker.request_count(MockKafkaApi::Metadata);
    broker.fail_next(MockKafkaApi::Produce, ErrorCode::NOT_LEADER_OR_FOLLOWER, 2);
    let meta = producer
        .send("t", Record::new(b"moved".to_vec()).partition(1))
        .await?;
    assert_eq!(meta.offset(), Some(1));
    assert!(broker.request_count(MockKafkaApi::Metadata) > before);
    assert_eq!(broker.records("t", 1)?.len(), 2);

    // A fatal code is returned as is, after a single attempt.
    broker.fail_next(
        MockKafkaApi::Produce,
        ErrorCode::TOPIC_AUTHORIZATION_FAILED,
        1,
    );
    let err = producer
        .send("t", Record::new(b"denied".to_vec()).partition(1))
        .await
        .err()
        .ok_or("an authorization failure succeeded")?;
    assert_eq!(code(&err), Some(ErrorCode::TOPIC_AUTHORIZATION_FAILED));
    assert_eq!(broker.records("t", 1)?.len(), 2);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn keys_choose_partitions_like_the_java_client() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 6).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    // From the Java client's DefaultPartitioner / BuiltInPartitioner:
    // toPositive(murmur2(key)) % numPartitions.
    // murmur2 values from the Java client's UtilsTest.
    for (key, hash) in [
        ("21", -973_932_308_i32),
        ("foobar", -790_332_482),
        ("a-little-bit-long-string", -985_981_536),
    ] {
        let partition = (hash & 0x7fff_ffff) % 6;
        let meta = producer
            .send("t", Record::new(b"v".to_vec()).key(key.as_bytes().to_vec()))
            .await?;
        assert_eq!(meta.partition(), partition, "{key}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn assigned_consumer_commits_and_resumes() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 2).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    for i in 0..10 {
        producer
            .send(
                "t",
                Record::new(format!("{i}").into_bytes()).partition(i % 2),
            )
            .await?;
    }
    let tp0 = TopicPartition::new("t", 0);
    let tp1 = TopicPartition::new("t", 1);
    let fetch = FetchOptions::new().max_wait(Duration::from_millis(50));
    let mut consumer =
        client.consumer(ConsumerOptions::new().group_id("g").fetch(fetch.clone()))?;
    consumer.assign(&[tp0.clone(), tp1.clone()]).await?;
    let records = consumer.poll().await?;
    assert_eq!(records.len(), 10);
    assert_eq!(consumer.position(&tp0), Some(5));
    consumer.commit_offsets(&[(tp0.clone(), 3)]).await?;
    consumer.commit_offsets(&[(tp1.clone(), 5)]).await?;
    assert_eq!(broker.committed("g", "t", 0), Some(3));
    assert_eq!(
        client
            .committed_offsets("g", &[tp0.clone(), tp1.clone()])
            .await?[&tp0],
        Some(3)
    );

    let mut again = client.consumer(ConsumerOptions::new().group_id("g").fetch(fetch.clone()))?;
    again.assign(&[tp0.clone(), tp1.clone()]).await?;
    let rest = again.poll().await?;
    assert_eq!(rest.len(), 2);
    assert!(rest.iter().all(|r| r.partition() == 0 && r.offset() >= 3));
    // An empty poll returns after the fetch wait, with nothing.
    assert!(again.poll().await?.is_empty());
    again.seek(&tp1, 0)?;
    assert_eq!(again.poll().await?.len(), 5);
    let err = again
        .seek(&TopicPartition::new("t", 9), 0)
        .err()
        .ok_or("seek on an unassigned partition")?;
    assert!(matches!(kafka(&err), Some(KafkaError::NotAssigned { .. })));

    // Start at the end: only new records.
    let mut latest = client.consumer(
        ConsumerOptions::new()
            .start(StartOffset::Latest)
            .fetch(fetch.clone()),
    )?;
    latest.assign(std::slice::from_ref(&tp0)).await?;
    assert!(latest.poll().await?.is_empty());
    producer
        .send("t", Record::new(b"new".to_vec()).partition(0))
        .await?;
    let new = latest.poll().await?;
    assert_eq!(new.len(), 1);
    assert_eq!(new[0].value(), Some(&b"new"[..]));

    // Without a group, commits are refused.
    let err = latest.commit().await.err().ok_or("commit without group")?;
    assert!(matches!(err, NetError::NotConfigured { .. }), "{err:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn fetch_errors_are_typed() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let tp = TopicPartition::new("t", 0);
    let err = client
        .fetch(&tp, 5, &FetchOptions::new())
        .await
        .err()
        .ok_or("out of range fetch succeeded")?;
    assert_eq!(code(&err), Some(ErrorCode::OFFSET_OUT_OF_RANGE));
    let err = client
        .fetch(&TopicPartition::new("missing", 0), 0, &FetchOptions::new())
        .await
        .err()
        .ok_or("fetch of an unknown topic succeeded")?;
    assert!(err.as_kafka().is_some(), "{err:?}");
    // A corrupted stored batch is detected by its CRC.
    let producer = client.producer(ProducerOptions::new().idempotent(false))?;
    producer.send("t", Record::new(b"good".to_vec())).await?;
    let mut bad = broker.raw_batches("t", 0)?[0].clone();
    let last = bad.len() - 1;
    bad[last] ^= 0xff;
    assert!(
        broker.append_batch("t", 0, &bad).is_err(),
        "the mock checks CRCs too"
    );
    // Positions reset on out-of-range when asked to.
    let mut consumer = client.consumer(
        ConsumerOptions::new()
            .reset_on_out_of_range(true)
            .fetch(FetchOptions::new().max_wait(Duration::from_millis(20))),
    )?;
    consumer.assign(std::slice::from_ref(&tp)).await?;
    consumer.seek(&tp, 100)?;
    assert!(consumer.poll().await?.is_empty());
    assert_eq!(consumer.position(&tp), Some(0));
    assert_eq!(consumer.poll().await?.len(), 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn list_offsets_and_create_topics() -> TestResult {
    let broker = MockKafkaBroker::builder().start()?;
    let client = builder(&broker).connect().await?;
    assert_eq!(
        client.create_topic(&NewTopic::new("fresh", 3)).await?,
        TopicCreation::Created
    );
    assert_eq!(
        client.create_topic(&NewTopic::new("fresh", 3)).await?,
        TopicCreation::AlreadyExists
    );
    assert_eq!(client.partitions("fresh").await?.len(), 3);
    let producer = client.producer(ProducerOptions::new())?;
    for ts in [1_000, 2_000, 3_000] {
        producer
            .send(
                "fresh",
                Record::new(b"v".to_vec()).partition(0).timestamp_ms(ts),
            )
            .await?;
    }
    let tp = TopicPartition::new("fresh", 0);
    let rc = IsolationLevel::ReadCommitted;
    assert_eq!(client.list_offset(&tp, OffsetSpec::Earliest, rc).await?, 0);
    assert_eq!(client.list_offset(&tp, OffsetSpec::Latest, rc).await?, 3);
    assert_eq!(
        client
            .list_offset(&tp, OffsetSpec::Timestamp(1_500), rc)
            .await?,
        1
    );
    let fetched = client.fetch(&tp, 0, &FetchOptions::new()).await?;
    assert_eq!(fetched.records()[2].timestamp_ms(), 3_000);
    // Unknown topics are not created behind the caller's back.
    let err = client
        .partitions("never-created")
        .await
        .err()
        .ok_or("an unknown topic resolved")?;
    assert!(err.as_kafka().is_some(), "{err:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn group_members_share_partitions() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 4).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    for i in 0..40 {
        producer
            .send(
                "t",
                Record::new(format!("{i}").into_bytes()).partition(i % 4),
            )
            .await?;
    }
    let options = GroupOptions::new("g")
        .session_timeout(Duration::from_secs(5))
        .rebalance_timeout(Duration::from_secs(5))
        .heartbeat_interval(Duration::from_millis(50))
        .fetch(FetchOptions::new().max_wait(Duration::from_millis(50)));
    let mut first = client.group_consumer(options.clone(), &["t"]).await?;
    assert_eq!(first.assignment().len(), 4);
    assert_eq!(first.generation(), 1);
    let joiner = {
        let client = client.clone();
        let options = options.clone();
        tokio::spawn(async move { client.group_consumer(options, &["t"]).await })
    };
    // The first member learns of the rebalance from its heartbeat and
    // rejoins in poll().
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut early = Vec::new();
    while !joiner.is_finished() {
        let records = first.poll().await?;
        early.push((first.generation(), records.len()));
        assert!(
            std::time::Instant::now() < deadline,
            "the join did not complete"
        );
    }
    let mut second = joiner.await??;
    // Range assignment: the members (in member-id order) get 0-1 and 2-3.
    let mut a = first.assignment();
    let b = second.assignment();
    assert_eq!(a.len(), 2);
    assert_eq!(b.len(), 2);
    a.extend(b);
    a.sort();
    assert_eq!(
        a,
        (0..4)
            .map(|p| TopicPartition::new("t", p))
            .collect::<Vec<_>>()
    );
    // Read everything (positions restarted at committed / earliest);
    // what the first member read in the new generation before the second
    // finished joining counts.
    assert_eq!(first.generation(), second.generation());
    let mut seen: usize = early
        .iter()
        .filter(|(g, _)| *g == first.generation())
        .map(|(_, n)| n)
        .sum();
    for _ in 0..20 {
        seen += first.poll().await?.len();
        seen += second.poll().await?.len();
    }
    assert_eq!(seen, 40);
    first.commit().await?;
    second.commit().await?;
    for p in 0..4 {
        assert_eq!(broker.committed("g", "t", p), Some(10));
    }
    // A commit for a partition owned by the other member is refused here.
    let other = second.assignment()[0].clone();
    let err = first
        .commit_offsets(&[(other, 1)])
        .await
        .err()
        .ok_or("committed someone else's partition")?;
    assert!(matches!(kafka(&err), Some(KafkaError::NotAssigned { .. })));
    // The second leaves; the first takes everything over.
    second.close().await?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while first.assignment().len() != 4 {
        assert!(first.poll().await?.is_empty(), "everything was committed");
        assert!(
            std::time::Instant::now() < deadline,
            "no rebalance after leave"
        );
    }
    assert_eq!(broker.group_members("g").1.len(), 1);
    first.close().await?;
    assert!(broker.group_members("g").1.is_empty());
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn commits_after_a_rebalance_are_refused() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 2).start()?;
    let client = builder(&broker).connect().await?;
    let options = GroupOptions::new("g2")
        .session_timeout(Duration::from_secs(5))
        .rebalance_timeout(Duration::from_secs(5))
        .heartbeat_interval(Duration::from_secs(60))
        .fetch(FetchOptions::new().max_wait(Duration::from_millis(20)));
    let first = client.group_consumer(options.clone(), &["t"]).await?;
    broker.fail_next(MockKafkaApi::OffsetCommit, ErrorCode::ILLEGAL_GENERATION, 1);
    let err = first.commit().await.err().ok_or("stale commit accepted")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::Rebalance { .. })),
        "{err:?}"
    );
    // An assigned consumer cannot commit for a group with members.
    let consumer = client.consumer(ConsumerOptions::new().group_id("g2"))?;
    let err = consumer
        .commit_offsets(&[(TopicPartition::new("t", 0), 1)])
        .await
        .err()
        .ok_or("a non-member commit to an active group was accepted")?;
    assert!(err.as_kafka().is_some(), "{err:?}");
    first.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sasl_mechanisms_over_tls() -> TestResult {
    let pki = TestPki::generate()?;
    let broker = MockKafkaBroker::builder()
        .topic("t", 1)
        .tls(&pki)
        .sasl_user("alice", "correct horse")
        .start()?;
    for credentials in [
        SaslCredentials::plain("alice", "correct horse"),
        SaslCredentials::scram_sha256("alice", "correct horse"),
        SaslCredentials::scram_sha512("alice", "correct horse"),
    ] {
        let mechanism = credentials.mechanism();
        let client = builder(&broker)
            .tls(pki.tls_options())
            .sasl(credentials)
            .connect()
            .await?;
        client
            .producer(ProducerOptions::new())?
            .send("t", Record::new(b"secret".to_vec()))
            .await?;
        let last = broker.authentications().pop().ok_or("no authentication")?;
        assert_eq!(last, (mechanism.name().to_string(), "alice".to_string()));
        let wrong = SaslCredentials::new(mechanism, "alice", "wrong");
        let err = builder(&broker)
            .tls(pki.tls_options())
            .sasl(wrong)
            .connect()
            .await
            .err()
            .ok_or("a wrong password was accepted")?;
        assert!(
            matches!(kafka(&err), Some(KafkaError::AuthenticationFailed { .. })),
            "{mechanism:?}: {err:?}"
        );
        // The password never appears in the error or in Debug output.
        assert!(!format!("{err:?}{err}").contains("correct horse"));
    }
    assert!(!format!("{:?}", SaslCredentials::plain("u", "hunter2")).contains("hunter2"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sasl_without_tls_is_refused_unless_allowed() -> TestResult {
    let broker = MockKafkaBroker::builder()
        .topic("t", 1)
        .sasl_user("bob", "pw")
        .sasl_mechanisms(&[SaslMechanism::ScramSha512])
        .start()?;
    let err = builder(&broker)
        .sasl(SaslCredentials::scram_sha512("bob", "pw"))
        .connect()
        .await
        .err()
        .ok_or("SASL went out in plain text")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::AuthRequiresTls)),
        "{err:?}"
    );
    let client = builder(&broker)
        .sasl(SaslCredentials::scram_sha512("bob", "pw"))
        .allow_sasl_without_tls(true)
        .connect()
        .await?;
    assert_eq!(client.partitions("t").await?.len(), 1);
    let err = builder(&broker)
        .sasl(SaslCredentials::plain("bob", "pw"))
        .allow_sasl_without_tls(true)
        .connect()
        .await
        .err()
        .ok_or("an unoffered mechanism was used")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::MechanismNotOffered { .. })),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn scram_iteration_counts_are_bounded() -> TestResult {
    let pki = TestPki::generate()?;
    let broker = MockKafkaBroker::builder()
        .tls(&pki)
        .sasl_user("carol", "pw")
        .scram_iterations(1024)
        .start()?;
    let err = builder(&broker)
        .tls(pki.tls_options())
        .sasl(SaslCredentials::scram_sha256("carol", "pw"))
        .connect()
        .await
        .err()
        .ok_or("a weak iteration count was accepted")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::AuthenticationFailed { .. })),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_apis_and_limits_are_reported() -> TestResult {
    let broker = MockKafkaBroker::builder()
        .topic("t", 1)
        .without_api(MockKafkaApi::Fetch)
        .start()?;
    let client = builder(&broker).connect().await?;
    let err = client
        .fetch(&TopicPartition::new("t", 0), 0, &FetchOptions::new())
        .await
        .err()
        .ok_or("fetch without the API succeeded")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::Unsupported { .. })),
        "{err:?}"
    );

    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker)
        .max_request_bytes(64 * 1024)
        .connect()
        .await?;
    let producer = client.producer(ProducerOptions::new())?;
    let err = producer
        .send("t", Record::new(vec![7_u8; 200 * 1024]))
        .await
        .err()
        .ok_or("an oversized record was sent")?;
    assert!(
        matches!(kafka(&err), Some(KafkaError::RecordTooLarge { .. })),
        "{err:?}"
    );
    assert!(broker.records("t", 0)?.is_empty());

    // A response larger than the limit is refused.
    producer
        .send("t", Record::new(vec![1_u8; 40 * 1024]))
        .await?;
    producer
        .send("t", Record::new(vec![2_u8; 40 * 1024]))
        .await?;
    let small = builder(&broker)
        .max_response_bytes(16 * 1024)
        .connect()
        .await?;
    let err = small
        .fetch(&TopicPartition::new("t", 0), 0, &FetchOptions::new())
        .await
        .err()
        .ok_or("an oversized response was accepted")?;
    assert!(
        matches!(err, NetError::TooLarge { .. }) || matches!(err, NetError::RetryExhausted { .. }),
        "{err:?}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnects_after_the_broker_drops_connections() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    producer.send("t", Record::new(b"1".to_vec())).await?;
    let before = broker.connections();
    broker.disconnect_all();
    tokio::time::sleep(Duration::from_millis(200)).await;
    producer.send("t", Record::new(b"2".to_vec())).await?;
    assert!(broker.connections() > before);
    assert_eq!(broker.records("t", 0)?.len(), 2);
    client.close();
    let err = producer
        .send("t", Record::new(b"3".to_vec()))
        .await
        .err()
        .ok_or("send after close")?;
    assert!(matches!(kafka(&err), Some(KafkaError::Closed)), "{err:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn persistent_fetch_failures_surface_from_poll() -> TestResult {
    let broker = MockKafkaBroker::builder().topic("t", 1).start()?;
    let client = builder(&broker).connect().await?;
    let producer = client.producer(ProducerOptions::new())?;
    producer.send("t", Record::new(b"kept".to_vec())).await?;
    let tp = TopicPartition::new("t", 0);
    let mut consumer = client.consumer(
        ConsumerOptions::new().fetch(FetchOptions::new().max_wait(Duration::from_millis(10))),
    )?;
    consumer.assign(std::slice::from_ref(&tp)).await?;
    // quick_retries allows 4 attempts: three polls return nothing, the
    // fourth reports the error.
    broker.fail_next(MockKafkaApi::Fetch, ErrorCode::NOT_LEADER_OR_FOLLOWER, 4);
    for _ in 0..3 {
        assert!(consumer.poll().await?.is_empty());
    }
    let err = consumer
        .poll()
        .await
        .err()
        .ok_or("a persistent failure was hidden")?;
    assert_eq!(code(&err), Some(ErrorCode::NOT_LEADER_OR_FOLLOWER));
    assert_eq!(consumer.position(&tp), Some(0));
    // Once the broker recovers, reading resumes where it stopped.
    let records = consumer.poll().await?;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].value(), Some(&b"kept"[..]));
    Ok(())
}
