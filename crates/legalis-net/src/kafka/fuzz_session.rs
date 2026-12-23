//! Mutated-valid property tests of the Kafka response parsers.
//!
//! A real client session against the mock broker (SCRAM-SHA-256 login,
//! topic creation, idempotent produce with every codec, fetch, list
//! offsets, a consumer group with join / sync / heartbeat / commit /
//! offset fetch / leave) records every request and response frame. Each
//! response is then decoded the way the client decodes it, for its API key
//! and version: valid frames decode and re-encode to the same bytes, and
//! every truncation, bit flip and length-field edit of every frame, and
//! random structural mutations, return a value or an error without a
//! panic. Record batches (every codec, as the mock stored them) are
//! mutated the same way, also with the CRC recomputed so that the edits
//! reach the record decoder behind the checksum.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use proptest::prelude::*;

use super::checksum::crc32c;
use super::protocol::admin::CreateTopicsResponse;
use super::protocol::fetch::{FetchResponse, ListOffsetsResponse};
use super::protocol::group::{
    ErrorOnlyResponse, FindCoordinatorResponse, JoinGroupResponse, LeaveGroupResponse,
    OffsetCommitResponse, OffsetFetchResponse, SyncGroupResponse,
};
use super::protocol::metadata::MetadataResponse;
use super::protocol::produce::{InitProducerIdResponse, ProduceResponse};
use super::protocol::{
    ApiVersionsResponse, Message, SaslAuthenticateResponse, SaslHandshakeResponse,
    decode_request_header, first_flexible_version, header_flexible,
};
use super::record::{DecodeLimits, decode_batch, decode_batches};
use super::wire::{Reader, Writer};
use super::{
    Compression, ConsumerOptions, FetchOptions, GroupOptions, KafkaClient, NewTopic,
    ProducerOptions, Record, SaslCredentials, TopicPartition,
};
use crate::test_util::kafka::{MockKafkaBroker, MockKafkaBrokerBuilder};

const LIMITS: DecodeLimits = DecodeLimits {
    max_batch_bytes: 1 << 20,
    max_records: 1 << 12,
};

/// One recorded response: API key, version, and the response body after
/// the correlation id and header tags.
#[derive(Debug, Clone)]
struct Exchange {
    key: i16,
    version: i16,
    body: Vec<u8>,
}

struct Recording {
    exchanges: Vec<Exchange>,
    batches: Vec<Vec<u8>>,
}

fn split_exchange(request: &[u8], response: &[u8]) -> Option<Exchange> {
    let mut r = Reader::new(request);
    let header = decode_request_header(&mut r, first_flexible_version).ok()?;
    let first = first_flexible_version(header.api_key).unwrap_or(i16::MAX);
    let (_, flexible) = header_flexible(header.api_key, header.api_version, first);
    let mut r = Reader::new(response);
    let correlation = r.i32().ok()?;
    if correlation != header.correlation_id {
        return None;
    }
    r.tags(flexible).ok()?;
    let body = r.take(r.remaining()).ok()?.to_vec();
    Some(Exchange {
        key: header.api_key,
        version: header.api_version,
        body,
    })
}

async fn workload(broker: &MockKafkaBroker) -> Result<(), crate::NetError> {
    let client = KafkaClient::builder([broker.bootstrap()])
        .sasl(SaslCredentials::scram_sha256("fuzz", "fuzz-password"))
        .allow_sasl_without_tls(true)
        .connect()
        .await?;
    client.create_topic(&NewTopic::new("f", 2)).await?;
    for (i, codec) in [
        Compression::None,
        Compression::Gzip,
        Compression::Snappy,
        Compression::Lz4,
        Compression::Zstd,
    ]
    .into_iter()
    .enumerate()
    {
        let producer = client.producer(
            ProducerOptions::new()
                .compression(codec)
                .idempotent(i % 2 == 0),
        )?;
        let records = (0..4)
            .map(|n| {
                Record::new(format!("value {n} {}", "x".repeat(n * 7)).into_bytes())
                    .key(format!("key{n}").into_bytes())
                    .header("h", "v")
                    .partition(i32::try_from(n % 2).unwrap_or(0))
            })
            .collect();
        for result in producer.send_all("f", records).await? {
            result.map_err(|e| crate::NetError::protocol(e.to_string()))?;
        }
    }
    let options = FetchOptions::new().max_wait(Duration::from_millis(10));
    for partition in 0..2 {
        let tp = TopicPartition::new("f", partition);
        client.fetch(&tp, 0, &options).await?;
        client
            .list_offset(
                &tp,
                super::OffsetSpec::Latest,
                super::IsolationLevel::ReadCommitted,
            )
            .await?;
    }
    client
        .commit_offsets("g-plain", &[(TopicPartition::new("f", 0), 1)])
        .await?;
    client
        .committed_offsets("g-plain", &[TopicPartition::new("f", 0)])
        .await?;
    let mut group = client
        .group_consumer(
            GroupOptions::new("g")
                .heartbeat_interval(Duration::from_millis(20))
                .fetch(options.clone()),
            &["f"],
        )
        .await?;
    group.poll().await?;
    tokio::time::sleep(Duration::from_millis(60)).await;
    group.commit().await?;
    group.close().await?;
    let consumer = client.consumer(ConsumerOptions::new().group_id("g2"))?;
    drop(consumer);
    client.close();
    Ok(())
}

fn record() -> Result<Recording, String> {
    let broker = MockKafkaBrokerBuilder::default()
        .sasl_user("fuzz", "fuzz-password")
        .start()
        .map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime
        .block_on(workload(&broker))
        .map_err(|e| e.to_string())?;
    let exchanges = broker
        .exchanges()
        .iter()
        .filter_map(|(request, response)| split_exchange(request, response))
        .collect();
    let mut batches = Vec::new();
    for partition in 0..2 {
        batches.extend(
            broker
                .raw_batches("f", partition)
                .map_err(|e| e.to_string())?,
        );
    }
    Ok(Recording { exchanges, batches })
}

fn recording() -> &'static Recording {
    static RECORDING: OnceLock<Recording> = OnceLock::new();
    RECORDING.get_or_init(|| match record() {
        Ok(recording) => recording,
        Err(e) => panic!("recording the mock session failed: {e}"),
    })
}

/// Decode `data` as `M` at `version` the way the client does (the whole
/// body must be consumed); on success, also re-encode it.
fn decode_as<M: Message>(data: &[u8], version: i16) -> Result<Vec<u8>, String> {
    let mut r = Reader::new(data);
    let message = M::decode(&mut r, version)?;
    r.finish("fuzz")?;
    let mut w = Writer::new();
    message.encode(&mut w, version)?;
    Ok(w.into_inner())
}

/// Decode a response body of API `key`; `None` for an API this client
/// does not parse.
fn decode_response(key: i16, version: i16, data: &[u8]) -> Option<Result<Vec<u8>, String>> {
    Some(match key {
        0 => decode_as::<ProduceResponse>(data, version),
        1 => {
            let decoded = decode_as::<FetchResponse>(data, version);
            // The record sets inside, as the consumer reads them.
            let mut r = Reader::new(data);
            if let Ok(response) = FetchResponse::decode(&mut r, version) {
                for topic in &response.topics {
                    for partition in &topic.partitions {
                        if let Some(records) = &partition.records {
                            let _ = decode_batches(records, LIMITS);
                        }
                    }
                }
            }
            decoded
        }
        2 => decode_as::<ListOffsetsResponse>(data, version),
        3 => decode_as::<MetadataResponse>(data, version),
        8 => decode_as::<OffsetCommitResponse>(data, version),
        9 => decode_as::<OffsetFetchResponse>(data, version),
        10 => decode_as::<FindCoordinatorResponse>(data, version),
        11 => decode_as::<JoinGroupResponse>(data, version),
        12 => decode_as::<ErrorOnlyResponse>(data, version),
        13 => decode_as::<LeaveGroupResponse>(data, version),
        14 => decode_as::<SyncGroupResponse>(data, version),
        17 => decode_as::<SaslHandshakeResponse>(data, version),
        18 => decode_as::<ApiVersionsResponse>(data, version),
        19 => decode_as::<CreateTopicsResponse>(data, version),
        22 => decode_as::<InitProducerIdResponse>(data, version),
        36 => decode_as::<SaslAuthenticateResponse>(data, version),
        _ => return None,
    })
}

/// `batch` with its CRC-32C and length recomputed after an edit, so the
/// edit reaches the decoder behind the checksum.
fn reseal(mut batch: Vec<u8>) -> Vec<u8> {
    const ATTRIBUTES_OFFSET: usize = 21;
    if batch.len() >= ATTRIBUTES_OFFSET {
        let length = i32::try_from(batch.len() - 12).unwrap_or(i32::MAX);
        batch[8..12].copy_from_slice(&length.to_be_bytes());
        let crc = crc32c(&batch[ATTRIBUTES_OFFSET..]);
        batch[17..21].copy_from_slice(&crc.to_be_bytes());
    }
    batch
}

#[test]
fn the_session_covers_every_api_and_valid_frames_round_trip() {
    let recording = recording();
    let mut keys: Vec<i16> = recording.exchanges.iter().map(|e| e.key).collect();
    keys.sort_unstable();
    keys.dedup();
    for key in [0, 1, 2, 3, 8, 9, 10, 11, 12, 13, 14, 17, 18, 19, 22, 36] {
        assert!(keys.contains(&key), "API {key} not exercised: {keys:?}");
    }
    for exchange in &recording.exchanges {
        let decoded = decode_response(exchange.key, exchange.version, &exchange.body);
        match decoded {
            Some(Ok(encoded)) => assert_eq!(
                encoded, exchange.body,
                "API {} v{} does not round-trip",
                exchange.key, exchange.version
            ),
            Some(Err(e)) => panic!("API {} v{}: {e}", exchange.key, exchange.version),
            None => {}
        }
    }
    assert!(recording.batches.len() >= 5, "{}", recording.batches.len());
    for batch in &recording.batches {
        assert!(decode_batch(batch, LIMITS).is_ok());
    }
}

#[test]
fn every_truncation_flip_and_field_edit_of_every_response_returns() {
    for exchange in &recording().exchanges {
        let body = &exchange.body;
        for cut in crate::fuzz_support::every_truncation(body) {
            if let Some(Ok(_)) = decode_response(exchange.key, exchange.version, cut) {
                // Only an empty tail of tagged fields may be cut off and
                // still decode; anything else is a defect.
                assert!(
                    body.len() - cut.len() <= 1,
                    "API {} v{}: a {}-byte prefix of {} decoded",
                    exchange.key,
                    exchange.version,
                    cut.len(),
                    body.len()
                );
            }
        }
        if body.len() <= 4096 {
            for flipped in crate::fuzz_support::every_bit_flip(body) {
                let _ = decode_response(exchange.key, exchange.version, &flipped);
            }
        }
        if body.len() <= 1024 {
            for edited in crate::fuzz_support::every_field_edit(body, false) {
                let _ = decode_response(exchange.key, exchange.version, &edited);
            }
        }
    }
}

#[test]
fn every_truncation_flip_and_field_edit_of_every_batch_returns() {
    for batch in &recording().batches {
        for cut in crate::fuzz_support::every_truncation(batch) {
            let _ = decode_batches(cut, LIMITS);
            let _ = decode_batch(cut, LIMITS);
        }
        for flipped in crate::fuzz_support::every_bit_flip(batch) {
            let _ = decode_batch(&reseal(flipped), LIMITS);
        }
        for edited in crate::fuzz_support::every_field_edit(batch, false) {
            let _ = decode_batches(&edited, LIMITS);
            let _ = decode_batch(&reseal(edited), LIMITS);
        }
    }
}

fn exchange_and_mutation() -> impl Strategy<Value = (i16, i16, Vec<u8>)> {
    let exchanges = recording().exchanges.clone();
    prop::sample::select(exchanges).prop_flat_map(|e| {
        crate::fuzz_support::mutated_binary(e.body.clone())
            .prop_map(move |body| (e.key, e.version, body))
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn structurally_mutated_responses_never_panic((key, version, body) in exchange_and_mutation()) {
        let _ = decode_response(key, version, &body);
    }

    #[test]
    fn structurally_mutated_batches_never_panic(
        batch in crate::fuzz_support::one_mutated_binary(recording().batches.clone()),
        resealed in any::<bool>(),
    ) {
        let batch = if resealed { reseal(batch) } else { batch };
        let _ = decode_batches(&batch, LIMITS);
        let _ = decode_batch(&batch, LIMITS);
    }
}

// ---- A hostile broker: the recorded answers replayed, one mutated -------

/// What the replaying broker does to the answer of one request. Positions
/// are fractions (in fifths) of the frame, so the same cases fit answers
/// of every length.
#[derive(Debug, Clone, Copy)]
enum Hostile {
    /// Send the first `n` fifths of the frame (size prefix included; 0
    /// sends nothing), then close.
    Truncate(usize),
    /// Send the first 3 bytes of the size prefix, then close.
    CutSize,
    /// Flip one bit at `n` fifths into the frame after the size prefix.
    Flip(usize),
    /// Never answer (keep the connection open).
    Silent,
    /// Answer with a correlation id the client never sent, and keep the
    /// connection open.
    WrongCorrelation,
}

/// One recorded exchange of the plain-text session: API key, version, the
/// request body after its header, and the answer after the correlation id.
type Answer = (i16, i16, Vec<u8>, Vec<u8>);

/// Recorded answers of a plain-text session.
fn plain_answers() -> &'static Vec<Answer> {
    static ANSWERS: OnceLock<Vec<Answer>> = OnceLock::new();
    ANSWERS.get_or_init(|| {
        let record = || -> Result<Vec<Answer>, String> {
            let broker = MockKafkaBrokerBuilder::default()
                .topic("f", 1)
                .start()
                .map_err(|e| e.to_string())?;
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())?;
            runtime
                .block_on(replay_workload(
                    broker.bootstrap(),
                    Duration::from_secs(5),
                    crate::http::RetryPolicy::no_retries(),
                    false,
                ))
                .map_err(|e| e.to_string())?;
            let mut answers: Vec<Answer> = Vec::new();
            for (request, response) in broker.exchanges() {
                let mut r = Reader::new(&request);
                let Ok(header) = decode_request_header(&mut r, first_flexible_version) else {
                    continue;
                };
                let body = r.take(r.remaining()).unwrap_or_default().to_vec();
                let tail = response.get(4..).unwrap_or_default().to_vec();
                answers.push((header.api_key, header.api_version, body, tail));
            }
            Ok(answers)
        };
        match record() {
            Ok(answers) => answers,
            Err(e) => panic!("recording the plain-text session failed: {e}"),
        }
    })
}

/// The client steps replayed against the hostile broker: connect, read
/// metadata, produce, fetch, list offsets, commit and read back offsets.
async fn replay_workload(
    bootstrap: String,
    request: Duration,
    retries: crate::http::RetryPolicy,
    keep_going: bool,
) -> Result<(), crate::NetError> {
    let client = KafkaClient::builder([bootstrap])
        .timeouts(
            super::KafkaTimeouts::new()
                .connect(request)
                .handshake(request)
                .request(request)
                .coordinator(request),
        )
        .retry_policy(retries)
        .connect()
        .await?;
    // With `keep_going`, a failed step is remembered and the next one runs
    // on the same client (so the test can see which connection it uses).
    let mut first_error: Option<crate::NetError> = None;
    let mut step = |result: Result<(), crate::NetError>| -> Result<(), crate::NetError> {
        match result {
            Ok(()) => Ok(()),
            Err(e) if keep_going => {
                first_error.get_or_insert(e);
                Ok(())
            }
            Err(e) => Err(e),
        }
    };
    step(client.partitions("f").await.map(|_| ()))?;
    let producer = client.producer(ProducerOptions::new().idempotent(false))?;
    step(
        producer
            .send("f", Record::new(b"value".to_vec()).key(b"k".to_vec()))
            .await
            .map(|_| ()),
    )?;
    let tp = TopicPartition::new("f", 0);
    step(
        client
            .fetch(
                &tp,
                0,
                &FetchOptions::new().max_wait(Duration::from_millis(10)),
            )
            .await
            .map(|_| ()),
    )?;
    step(
        client
            .list_offset(
                &tp,
                super::OffsetSpec::Latest,
                super::IsolationLevel::ReadUncommitted,
            )
            .await
            .map(|_| ()),
    )?;
    step(client.commit_offsets("g", &[(tp.clone(), 1)]).await)?;
    step(client.committed_offsets("g", &[tp]).await.map(|_| ()))?;
    client.close();
    first_error.map_or(Ok(()), Err)
}

/// Point every `127.0.0.1` broker address in an answer at `port`.
fn rewrite_port(tail: &[u8], port: u16) -> Vec<u8> {
    const HOST: &[u8] = b"127.0.0.1";
    let mut out = tail.to_vec();
    let mut at = 0;
    while let Some(found) = out
        .get(at..)
        .and_then(|rest| rest.windows(HOST.len()).position(|w| w == HOST))
    {
        let port_at = at + found + HOST.len();
        if let Some(slot) = out.get_mut(port_at..port_at + 4) {
            slot.copy_from_slice(&i32::from(port).to_be_bytes());
        }
        at = port_at;
    }
    out
}

/// Serve the recorded answers on `listener`; the answer to the request
/// numbered `target` (counted over all connections) gets `hostile`.
async fn hostile_broker(
    listener: tokio::net::TcpListener,
    target: usize,
    hostile: Hostile,
    counter: Arc<AtomicUsize>,
    log: Arc<std::sync::Mutex<Vec<usize>>>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    let mut connections = 0;
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        let connection = connections;
        connections += 1;
        let counter = Arc::clone(&counter);
        let log = Arc::clone(&log);
        tokio::spawn(async move {
            loop {
                let mut size = [0_u8; 4];
                if stream.read_exact(&mut size).await.is_err() {
                    return;
                }
                let len = usize::try_from(u32::from_be_bytes(size))
                    .unwrap_or(0)
                    .min(1 << 20);
                let mut frame = vec![0_u8; len];
                if stream.read_exact(&mut frame).await.is_err() {
                    return;
                }
                let mut r = Reader::new(&frame);
                let Ok(header) = decode_request_header(&mut r, first_flexible_version) else {
                    return;
                };
                // The answer to the same request, or else to the same API
                // and version (a produce request carries fresh timestamps).
                let body = r.take(r.remaining()).unwrap_or_default();
                let same_api =
                    |(k, v, _, _): &&Answer| *k == header.api_key && *v == header.api_version;
                let Some((_, _, _, tail)) = plain_answers()
                    .iter()
                    .filter(same_api)
                    .find(|(_, _, request, _)| request.as_slice() == body)
                    .or_else(|| plain_answers().iter().find(same_api))
                else {
                    return;
                };
                let mut body = header.correlation_id.to_be_bytes().to_vec();
                body.extend(rewrite_port(tail, port));
                let mut wire = u32::try_from(body.len())
                    .unwrap_or(0)
                    .to_be_bytes()
                    .to_vec();
                wire.extend(&body);
                log.lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(connection);
                if counter.fetch_add(1, Ordering::SeqCst) == target {
                    match hostile {
                        Hostile::Truncate(fifths) => {
                            let n = (wire.len() * fifths / 5).min(wire.len().saturating_sub(1));
                            let _ = stream.write_all(&wire[..n]).await;
                            return;
                        }
                        Hostile::CutSize => {
                            let _ = stream.write_all(&wire[..3]).await;
                            return;
                        }
                        Hostile::Flip(fifths) => {
                            let bits = (wire.len() - 4) * 8;
                            let bit = (bits * fifths / 5).min(bits.saturating_sub(1)) + fifths;
                            let bit = bit.min(bits.saturating_sub(1));
                            if let Some(byte) = wire.get_mut(4 + bit / 8) {
                                *byte ^= 1 << (bit % 8);
                            }
                        }
                        Hostile::Silent => {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            return;
                        }
                        Hostile::WrongCorrelation => {
                            let wrong = header.correlation_id.wrapping_add(1000);
                            wire[4..8].copy_from_slice(&wrong.to_be_bytes());
                        }
                    }
                }
                if stream.write_all(&wire).await.is_err() {
                    return;
                }
            }
        });
    }
}

/// One replayed session with `hostile` at request `target`: it must end
/// (any outcome) within the deadline without a panic. Returns the
/// session's outcome and the number of requests the broker received.
fn replay_once(
    target: usize,
    hostile: Hostile,
) -> Result<(Result<(), crate::NetError>, usize), String> {
    replay_with(
        target,
        hostile,
        crate::http::RetryPolicy::no_retries(),
        false,
    )
    .map(|(o, n, _)| (o, n))
}

/// The workload's outcome, the number of requests answered, and for every
/// request in order the number of the connection it arrived on.
type Replay = (Result<(), crate::NetError>, usize, Vec<usize>);

/// [`replay_once`] with a retry policy; also returns, for every request
/// in order, the number of the connection it arrived on.
fn replay_with(
    target: usize,
    hostile: Hostile,
    retries: crate::http::RetryPolicy,
    keep_going: bool,
) -> Result<Replay, String> {
    // Record before entering a runtime (recording runs its own).
    if plain_answers().is_empty() {
        return Err("nothing was recorded".to_string());
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async move {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        let counter = Arc::new(AtomicUsize::new(0));
        let log = Arc::new(std::sync::Mutex::new(Vec::new()));
        let server = tokio::spawn(hostile_broker(
            listener,
            target,
            hostile,
            Arc::clone(&counter),
            Arc::clone(&log),
        ));
        let client = tokio::spawn(replay_workload(
            addr.to_string(),
            Duration::from_millis(300),
            retries,
            keep_going,
        ));
        let joined = tokio::time::timeout(Duration::from_secs(10), client).await;
        server.abort();
        let requests = counter.load(Ordering::SeqCst);
        let log = log
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        match joined {
            Err(_) => Err(format!(
                "request {target}, {hostile:?}: no end within the deadline"
            )),
            Ok(Err(e)) => Err(format!(
                "request {target}, {hostile:?}: the client panicked: {e}"
            )),
            Ok(Ok(outcome)) => Ok((outcome, requests, log)),
        }
    })
}

/// The answer to every request of a session (connect, metadata, produce,
/// fetch, list offsets, find coordinator, commit, offset fetch) cut short
/// at several points, cut inside its size prefix, bit-flipped at several
/// points, or withheld: the session ends within its deadline, on a task
/// that is joined so a panic is caught; cuts and silence are errors.
#[test]
fn a_hostile_broker_at_every_step_never_panics_or_hangs() -> Result<(), String> {
    let (clean, requests) = replay_once(usize::MAX, Hostile::Silent)?;
    clean.map_err(|e| format!("clean replay: {e}"))?;
    assert!(requests >= 7, "only {requests} requests in the session");
    let mut cases = vec![Hostile::Silent, Hostile::CutSize];
    for fifths in 0..5 {
        cases.push(Hostile::Truncate(fifths));
        cases.push(Hostile::Flip(fifths));
    }
    for target in 0..requests {
        for hostile in &cases {
            let (outcome, _) = replay_once(target, *hostile)?;
            if !matches!(hostile, Hostile::Flip(_)) {
                assert!(
                    outcome.is_err(),
                    "request {target}, {hostile:?} gave success"
                );
            }
        }
    }
    Ok(())
}

/// An answer with a correlation id the client never sent leaves the
/// connection out of step: the call fails with a protocol error (such
/// errors are not retried), and the client never writes to that
/// connection again; the next calls open a new one.
#[test]
fn a_connection_with_a_wrong_correlation_id_is_not_reused() -> Result<(), String> {
    let (_, requests) = replay_once(usize::MAX, Hostile::Silent)?;
    let mut checked = 0;
    for target in 0..requests {
        let (outcome, _, log) = replay_with(
            target,
            Hostile::WrongCorrelation,
            crate::http::RetryPolicy::no_retries(),
            true,
        )?;
        assert!(
            outcome.is_err(),
            "request {target}: the wrong answer was accepted"
        );
        let Some(&broken) = log.get(target) else {
            return Err(format!("request {target} never arrived"));
        };
        let later = &log[target + 1..];
        assert!(
            !later.contains(&broken),
            "request {target}: connection {broken} was used again: {log:?}"
        );
        if !later.is_empty() {
            checked += 1;
        }
    }
    // Every request after the handshake is followed by more requests.
    assert!(
        checked + 3 >= requests,
        "only {checked} of {requests} checked"
    );
    Ok(())
}
