//! Interoperability with a real Apache Kafka broker (ignored by default).
//!
//! Set before `cargo nextest run --run-ignored all`:
//!
//! * `LEGALIS_TEST_KAFKA_ADDR`: `host:port` of a plaintext listener of a
//!   single-node KRaft broker (the `apache/kafka` image) that advertises
//!   that same address.
//! * `LEGALIS_TEST_KAFKA_CONTAINER`: the name of the broker's container.
//!   With it (and `docker` on `PATH`) the tests also run the broker's own
//!   tools (`kafka-console-consumer.sh`, `kafka-console-producer.sh`,
//!   `kafka-dump-log.sh`, `kafka-consumer-groups.sh`) inside it, as an
//!   independent implementation on the other end.
//! * `LEGALIS_TEST_KAFKA_SASL_ADDR`, `LEGALIS_TEST_KAFKA_SASL_USER` and
//!   `LEGALIS_TEST_KAFKA_SASL_PASSWORD`: a `SASL_SSL` listener that accepts
//!   PLAIN, SCRAM-SHA-256 and SCRAM-SHA-512 for that user, with
//!   `LEGALIS_TEST_KAFKA_CA_PEM` (a file) the CA of its certificate.
//!
//! Each test skips (passes without checking anything) when its variables
//! are unset.
#![cfg(feature = "kafka")]

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use legalis_net::TlsOptions;
use legalis_net::kafka::{
    Compression, ConsumerOptions, FetchOptions, GroupOptions, IsolationLevel, KafkaClient,
    KafkaError, NewTopic, OffsetSpec, ProducerOptions, Record, SaslCredentials, TopicCreation,
    TopicPartition,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn suffix() -> String {
    format!(
        "{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    )
}

async fn client() -> Result<Option<KafkaClient>, Box<dyn std::error::Error>> {
    let Some(addr) = env("LEGALIS_TEST_KAFKA_ADDR") else {
        eprintln!("LEGALIS_TEST_KAFKA_ADDR is not set; skipping");
        return Ok(None);
    };
    Ok(Some(KafkaClient::connect([addr]).await?))
}

/// The container to run the broker's tools in, when docker is available.
fn container() -> Option<String> {
    let name = env("LEGALIS_TEST_KAFKA_CONTAINER")?;
    let docker = Command::new("docker").arg("--version").output().ok()?;
    if !docker.status.success() {
        eprintln!("docker is not on PATH; skipping the broker-tool checks");
        return None;
    }
    Some(name)
}

/// Run a Kafka tool inside the broker container, feeding `stdin`.
fn tool(
    container: &str,
    args: &[&str],
    stdin: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    use std::io::Write;
    let mut command = Command::new("docker");
    command.arg("exec").arg("-i").arg(container).args(args);
    command.stdin(std::process::Stdio::piped());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = command.spawn()?;
    if let (Some(mut pipe), Some(text)) = (child.stdin.take(), stdin) {
        pipe.write_all(text.as_bytes())?;
    }
    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!(
            "{args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(output.stdout)?)
}

/// The in-container address of the broker (the advertised one works
/// inside the container too, because it listens on the same port).
fn inner_bootstrap() -> Option<String> {
    env("LEGALIS_TEST_KAFKA_ADDR")
}

async fn create(client: &KafkaClient, name: &str, partitions: i32) -> TestResult {
    let created = client
        .create_topic(&NewTopic::new(name, partitions))
        .await?;
    assert_eq!(created, TopicCreation::Created);
    assert_eq!(
        client
            .create_topic(&NewTopic::new(name, partitions))
            .await?,
        TopicCreation::AlreadyExists
    );
    // Wait for the leader to be elected.
    for _ in 0..50 {
        if client
            .partitions(name)
            .await?
            .iter()
            .all(|p| p.leader().is_some())
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err("no leader".into())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kafka broker: set LEGALIS_TEST_KAFKA_ADDR"]
async fn produced_here_read_by_the_console_consumer() -> TestResult {
    let Some(client) = client().await? else {
        return Ok(());
    };
    for codec in [
        Compression::None,
        Compression::Gzip,
        Compression::Snappy,
        Compression::Lz4,
        Compression::Zstd,
    ] {
        let topic = format!("legalis-produce-{}-{}", codec.name(), suffix());
        create(&client, &topic, 1).await?;
        let producer = client.producer(ProducerOptions::new().compression(codec))?;
        let records: Vec<Record> = (0..20)
            .map(|i| {
                Record::new(format!("value-{i}-{}", "x".repeat(i * 7)).into_bytes())
                    .key(format!("key-{i}").into_bytes())
                    .header("trace", format!("t{i}"))
            })
            .collect();
        let results = producer.send_all(&topic, records).await?;
        for (i, result) in results.iter().enumerate() {
            let meta = result.as_ref().map_err(|e| e.to_string())?;
            assert_eq!(meta.offset(), Some(i as i64));
        }
        // Our own fetch.
        let fetched = client
            .fetch(&TopicPartition::new(&topic, 0), 0, &FetchOptions::new())
            .await?;
        assert_eq!(fetched.records().len(), 20);
        assert_eq!(fetched.records()[3].header("trace"), Some(&b"t3"[..]));
        assert_eq!(
            client
                .list_offset(
                    &TopicPartition::new(&topic, 0),
                    OffsetSpec::Latest,
                    IsolationLevel::ReadCommitted
                )
                .await?,
            20
        );
        let (Some(container), Some(bootstrap)) = (container(), inner_bootstrap()) else {
            continue;
        };
        let out = tool(
            &container,
            &[
                "/opt/kafka/bin/kafka-console-consumer.sh",
                "--bootstrap-server",
                &bootstrap,
                "--topic",
                &topic,
                "--from-beginning",
                "--max-messages",
                "20",
                "--timeout-ms",
                "30000",
                "--property",
                "print.key=true",
                "--property",
                "print.headers=true",
                "--property",
                "key.separator=|",
            ],
            None,
        )?;
        // Kafka 4 prints deprecation notices for some options on stdout.
        let lines: Vec<&str> = out.lines().filter(|l| !l.starts_with("Option ")).collect();
        assert_eq!(lines.len(), 20, "{codec:?}: {out}");
        for (i, line) in lines.iter().enumerate() {
            assert_eq!(
                *line,
                format!("trace:t{i}|key-{i}|value-{i}-{}", "x".repeat(i * 7)),
                "{codec:?}"
            );
        }
        // The broker's own log dump validates every batch CRC.
        let dump = tool(
            &container,
            &[
                "/opt/kafka/bin/kafka-dump-log.sh",
                "--files",
                &format!("/tmp/kafka-logs/{topic}-0/00000000000000000000.log"),
            ],
            None,
        )?;
        assert!(dump.contains("isvalid: true"), "{dump}");
        assert!(!dump.contains("isvalid: false"), "{dump}");
        assert!(
            dump.contains(&format!("compresscodec: {}", codec.name())),
            "{codec:?}: {dump}"
        );
        // The idempotent producer stamped a producer id and sequences.
        assert!(dump.contains("baseSequence: 0"), "{dump}");
        assert!(!dump.contains("producerId: -1"), "{dump}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kafka broker and its container: set LEGALIS_TEST_KAFKA_ADDR and LEGALIS_TEST_KAFKA_CONTAINER"]
async fn console_producer_batches_fetched_here() -> TestResult {
    let Some(client) = client().await? else {
        return Ok(());
    };
    let (Some(container), Some(bootstrap)) = (container(), inner_bootstrap()) else {
        eprintln!("LEGALIS_TEST_KAFKA_CONTAINER is not set; skipping");
        return Ok(());
    };
    for codec in ["none", "gzip", "snappy", "lz4", "zstd"] {
        let topic = format!("legalis-console-{codec}-{}", suffix());
        create(&client, &topic, 1).await?;
        let input: String = (0..30)
            .map(|i| format!("k{i}:line {i} {codec}\n"))
            .collect();
        tool(
            &container,
            &[
                "/opt/kafka/bin/kafka-console-producer.sh",
                "--bootstrap-server",
                &bootstrap,
                "--topic",
                &topic,
                "--compression-codec",
                codec,
                "--property",
                "parse.key=true",
                "--property",
                "key.separator=:",
            ],
            Some(&input),
        )?;
        let mut records = Vec::new();
        let mut offset = 0;
        for _ in 0..20 {
            let fetched = client
                .fetch(
                    &TopicPartition::new(&topic, 0),
                    offset,
                    &FetchOptions::new(),
                )
                .await?;
            offset = fetched.next_offset();
            records.extend(fetched.into_records());
            if records.len() >= 30 {
                break;
            }
        }
        assert_eq!(records.len(), 30, "{codec}");
        for (i, record) in records.iter().enumerate() {
            assert_eq!(record.offset(), i as i64);
            assert_eq!(record.key(), Some(format!("k{i}").as_bytes()));
            assert_eq!(record.value(), Some(format!("line {i} {codec}").as_bytes()));
        }
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kafka broker and its container: set LEGALIS_TEST_KAFKA_ADDR and LEGALIS_TEST_KAFKA_CONTAINER"]
async fn keyed_records_go_where_the_java_client_puts_them() -> TestResult {
    let Some(client) = client().await? else {
        return Ok(());
    };
    let (Some(container), Some(bootstrap)) = (container(), inner_bootstrap()) else {
        eprintln!("LEGALIS_TEST_KAFKA_CONTAINER is not set; skipping");
        return Ok(());
    };
    let java_topic = format!("legalis-keys-java-{}", suffix());
    let our_topic = format!("legalis-keys-ours-{}", suffix());
    create(&client, &java_topic, 6).await?;
    create(&client, &our_topic, 6).await?;
    let keys: Vec<String> = (0..40).map(|i| format!("statute-{i}")).collect();
    let input: String = keys.iter().map(|k| format!("{k}:v\n")).collect();
    tool(
        &container,
        &[
            "/opt/kafka/bin/kafka-console-producer.sh",
            "--bootstrap-server",
            &bootstrap,
            "--topic",
            &java_topic,
            "--property",
            "parse.key=true",
            "--property",
            "key.separator=:",
        ],
        Some(&input),
    )?;
    let producer = client.producer(ProducerOptions::new())?;
    let mut ours = BTreeMap::new();
    for key in &keys {
        let meta = producer
            .send(
                &our_topic,
                Record::new(b"v".to_vec()).key(key.as_bytes().to_vec()),
            )
            .await?;
        ours.insert(key.clone(), meta.partition());
    }
    let mut java = BTreeMap::new();
    for partition in 0..6 {
        let fetched = client
            .fetch(
                &TopicPartition::new(&java_topic, partition),
                0,
                &FetchOptions::new(),
            )
            .await?;
        for record in fetched.records() {
            let key = String::from_utf8(record.key().unwrap_or_default().to_vec())?;
            java.insert(key, partition);
        }
    }
    assert_eq!(java.len(), keys.len());
    assert_eq!(ours, java);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kafka broker: set LEGALIS_TEST_KAFKA_ADDR"]
async fn consumer_groups_share_partitions_and_commit() -> TestResult {
    let Some(client) = client().await? else {
        return Ok(());
    };
    let topic = format!("legalis-group-{}", suffix());
    let group = format!("legalis-group-{}", suffix());
    create(&client, &topic, 4).await?;
    let producer = client.producer(ProducerOptions::new())?;
    for i in 0..40 {
        producer
            .send(
                &topic,
                Record::new(format!("{i}").into_bytes()).partition(i % 4),
            )
            .await?;
    }
    let options = GroupOptions::new(&group)
        .session_timeout(Duration::from_secs(10))
        .rebalance_timeout(Duration::from_secs(20))
        .heartbeat_interval(Duration::from_millis(500))
        .fetch(FetchOptions::new().max_wait(Duration::from_millis(200)));
    let mut first = client.group_consumer(options.clone(), &[&topic]).await?;
    assert_eq!(first.assignment().len(), 4);
    // A second member joins: the first must rejoin on its next poll.
    let client2 = client.clone();
    let options2 = options.clone();
    let topic2 = topic.clone();
    let second = tokio::spawn(async move { client2.group_consumer(options2, &[&topic2]).await });
    // (generation, records) of every poll of the first member while the
    // second joins.
    let mut seen = Vec::new();
    for _ in 0..60 {
        let records = first.poll().await?;
        seen.push((first.generation(), records.len()));
        if second.is_finished() {
            break;
        }
    }
    let mut second = second.await??;
    let mut a = first.assignment();
    let b = second.assignment();
    assert_eq!(a.len() + b.len(), 4, "{a:?} {b:?}");
    a.extend(b.iter().cloned());
    a.sort();
    a.dedup();
    assert_eq!(a.len(), 4);
    // Each member reads its partitions to the end and commits. Records the
    // first member read in the new generation while the second was still
    // finishing its join count too.
    let generation = first.generation();
    assert_eq!(second.generation(), generation);
    let mut total: usize = seen
        .iter()
        .filter(|(g, _)| *g == generation)
        .map(|(_, n)| n)
        .sum();
    for _ in 0..20 {
        total += first.poll().await?.len();
        total += second.poll().await?.len();
    }
    assert_eq!(total, 40, "every record read once after the rebalance");
    first.commit().await?;
    second.commit().await?;
    let committed = client
        .committed_offsets(
            &group,
            &(0..4)
                .map(|p| TopicPartition::new(&topic, p))
                .collect::<Vec<_>>(),
        )
        .await?;
    for (tp, offset) in &committed {
        assert_eq!(*offset, Some(10), "{tp}");
    }
    if let (Some(container), Some(bootstrap)) = (container(), inner_bootstrap()) {
        let out = tool(
            &container,
            &[
                "/opt/kafka/bin/kafka-consumer-groups.sh",
                "--bootstrap-server",
                &bootstrap,
                "--describe",
                "--group",
                &group,
            ],
            None,
        )?;
        let rows: Vec<&str> = out.lines().filter(|l| l.contains(&topic)).collect();
        assert_eq!(rows.len(), 4, "{out}");
        for row in rows {
            let cols: Vec<&str> = row.split_whitespace().collect();
            // GROUP TOPIC PARTITION CURRENT-OFFSET LOG-END-OFFSET LAG ...
            assert_eq!(cols[3], "10", "{row}");
            assert_eq!(cols[5], "0", "{row}");
        }
    }
    second.close().await?;
    first.close().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a Kafka broker: set LEGALIS_TEST_KAFKA_ADDR"]
async fn assigned_consumer_commits_as_a_non_member() -> TestResult {
    let Some(client) = client().await? else {
        return Ok(());
    };
    let topic = format!("legalis-assigned-{}", suffix());
    let group = format!("legalis-assigned-{}", suffix());
    create(&client, &topic, 2).await?;
    let producer = client.producer(ProducerOptions::new())?;
    for i in 0..10 {
        producer
            .send(
                &topic,
                Record::new(format!("{i}").into_bytes()).partition(1),
            )
            .await?;
    }
    let tp = TopicPartition::new(&topic, 1);
    let mut consumer = client.consumer(ConsumerOptions::new().group_id(&group))?;
    consumer.assign(std::slice::from_ref(&tp)).await?;
    let records = consumer.poll().await?;
    assert_eq!(records.len(), 10);
    consumer.commit_offsets(&[(tp.clone(), 6)]).await?;
    let mut again = client.consumer(ConsumerOptions::new().group_id(&group))?;
    again.assign(std::slice::from_ref(&tp)).await?;
    assert_eq!(again.position(&tp), Some(6));
    let rest = again.poll().await?;
    assert_eq!(rest.first().map(|r| r.offset()), Some(6));
    // Out of range is reported, not papered over.
    let err = client
        .fetch(&tp, 1000, &FetchOptions::new())
        .await
        .err()
        .ok_or("fetch beyond the end succeeded")?;
    assert_eq!(
        err.as_kafka()
            .and_then(KafkaError::error_code)
            .map(|c| c.code()),
        Some(1)
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a SASL Kafka listener: set LEGALIS_TEST_KAFKA_SASL_ADDR and friends"]
async fn sasl_plain_and_scram() -> TestResult {
    let (Some(addr), Some(user), Some(password)) = (
        env("LEGALIS_TEST_KAFKA_SASL_ADDR"),
        env("LEGALIS_TEST_KAFKA_SASL_USER"),
        env("LEGALIS_TEST_KAFKA_SASL_PASSWORD"),
    ) else {
        eprintln!("LEGALIS_TEST_KAFKA_SASL_* is not set; skipping");
        return Ok(());
    };
    // SASL_SSL with a CA, or SASL_PLAINTEXT (explicitly allowed) without.
    let tls = match env("LEGALIS_TEST_KAFKA_CA_PEM") {
        Some(path) => Some(TlsOptions::new().add_root_certificates_pem(&std::fs::read(path)?)?),
        None => None,
    };
    let builder = |credentials: SaslCredentials| {
        let builder = KafkaClient::builder([addr.clone()]).sasl(credentials);
        match &tls {
            Some(tls) => builder.tls(tls.clone()),
            None => builder.allow_sasl_without_tls(true),
        }
    };
    for credentials in [
        SaslCredentials::plain(&user, &password),
        SaslCredentials::scram_sha256(&user, &password),
        SaslCredentials::scram_sha512(&user, &password),
    ] {
        let mechanism = credentials.mechanism();
        let client = builder(credentials).connect().await?;
        let topic = format!("legalis-sasl-{}", suffix());
        create(&client, &topic, 1).await?;
        let meta = client
            .producer(ProducerOptions::new())?
            .send(&topic, Record::new(b"secured".to_vec()))
            .await?;
        assert_eq!(meta.offset(), Some(0), "{mechanism:?}");
        let fetched = client
            .fetch(&TopicPartition::new(&topic, 0), 0, &FetchOptions::new())
            .await?;
        assert_eq!(fetched.records()[0].value(), Some(&b"secured"[..]));
        // A wrong password is refused, with a typed error.
        let wrong = SaslCredentials::new(mechanism, &user, "wrong-password");
        let err = builder(wrong)
            .connect()
            .await
            .err()
            .ok_or("a wrong password was accepted")?;
        assert!(
            matches!(
                err.as_kafka(),
                Some(KafkaError::AuthenticationFailed { .. })
            ),
            "{mechanism:?}: {err}"
        );
        assert!(!format!("{err:?}").contains(&password));
    }
    Ok(())
}
