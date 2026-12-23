//! One connection of the mock broker: framing, SASL and request dispatch.

use std::io::{self, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::log::Appended;
use super::scram::{ScramServer, check_plain};
use super::{LostAnswer, Shared, Topic, lock};
use crate::kafka::protocol::admin::{CreateTopicsRequest, CreateTopicsResponse, CreatedTopic};
use crate::kafka::protocol::fetch::{
    AbortedTransaction, FetchPartitionResponse, FetchRequest, FetchResponse, FetchTopicResponse,
    ListOffsetsPartitionResponse, ListOffsetsRequest, ListOffsetsResponse,
    ListOffsetsTopicResponse,
};
use crate::kafka::protocol::group::{
    ErrorOnlyResponse, FetchedOffset, FindCoordinatorRequest, FindCoordinatorResponse,
    HeartbeatRequest, JoinGroupRequest, LeaveGroupRequest, LeaveGroupResponse, OffsetCommitRequest,
    OffsetCommitResponse, OffsetFetchRequest, OffsetFetchResponse, SyncGroupRequest,
};
use crate::kafka::protocol::metadata::{
    MetadataBroker, MetadataPartition, MetadataRequest, MetadataResponse, MetadataTopic,
};
use crate::kafka::protocol::produce::{
    InitProducerIdRequest, InitProducerIdResponse, ProducePartitionResponse, ProduceRequest,
    ProduceResponse, ProduceTopicResponse,
};
use crate::kafka::protocol::{
    ApiVersionRange, ApiVersionsRequest, ApiVersionsResponse, Message, SaslAuthenticateRequest,
    SaslAuthenticateResponse, SaslHandshakeRequest, SaslHandshakeResponse, decode_request_header,
    first_flexible_version, header_flexible,
};
use crate::kafka::wire::{Reader, Writer};
use crate::kafka::{ErrorCode, SaslMechanism};
use crate::test_util::io::{Conn, POLL};

/// The largest request frame the mock accepts.
const MAX_FRAME: usize = 100 * 1024 * 1024;
/// The longest the mock holds a fetch.
const MAX_FETCH_WAIT: Duration = Duration::from_secs(5);
/// The broker's node id.
const NODE_ID: i32 = 1;

/// The versions the mock speaks: (key, min, max).
const VERSIONS: &[(i16, i16, i16)] = &[
    (0, 9, 12),
    (1, 12, 12),
    (2, 6, 9),
    (3, 9, 12),
    (8, 8, 9),
    (9, 6, 7),
    (10, 3, 4),
    (11, 6, 9),
    (12, 4, 4),
    (13, 4, 5),
    (14, 4, 5),
    (17, 1, 1),
    (18, 0, 3),
    (19, 5, 7),
    (22, 2, 4),
    (36, 2, 2),
];

enum Auth {
    /// No SASL configured, or done.
    Open,
    /// Waiting for SaslHandshake.
    Handshake,
    /// Mechanism chosen, waiting for the first SaslAuthenticate.
    Start(SaslMechanism),
    /// SCRAM after server-first.
    Scram(SaslMechanism, Box<ScramServer>),
}

/// What to do after a request.
enum Reply {
    Send(Vec<u8>),
    SendThenClose(Vec<u8>),
    Close,
}

/// Serve one connection until it closes or the broker stops.
pub(super) fn serve(tcp: TcpStream, shared: &Shared, shutdown: &AtomicBool) {
    let Ok(mut conn) = Conn::new(tcp) else {
        return;
    };
    if let Some(config) = &shared.tls {
        conn = match conn.into_tls(std::sync::Arc::clone(config)) {
            Ok(conn) => conn,
            Err(_) => return,
        };
        if conn.complete_handshake(shutdown).is_err() {
            return;
        }
    }
    let epoch = shared.kill_epoch.load(Ordering::SeqCst);
    let mut auth = if shared.users.is_empty() {
        Auth::Open
    } else {
        Auth::Handshake
    };
    loop {
        let frame = match read_frame(&mut conn, shared, shutdown, epoch) {
            Ok(Some(frame)) => frame,
            Ok(None) => return conn.finish(),
            Err(_) => return conn.reset(),
        };
        let reply = handle(&frame, shared, &mut auth, shutdown);
        if shared.kill_epoch.load(Ordering::SeqCst) != epoch {
            return conn.reset();
        }
        #[cfg(test)]
        if let Reply::Send(bytes) | Reply::SendThenClose(bytes) = &reply {
            lock(&shared.exchanges)
                .push((frame.clone(), bytes.get(4..).unwrap_or_default().to_vec()));
        }
        match reply {
            Reply::Send(bytes) => {
                if conn.write_all(&bytes).and_then(|()| conn.flush()).is_err() {
                    return;
                }
            }
            Reply::SendThenClose(bytes) => {
                let _ = conn.write_all(&bytes).and_then(|()| conn.flush());
                return conn.finish();
            }
            Reply::Close => return conn.reset(),
        }
    }
}

/// Read one size-prefixed frame; `Ok(None)` at a clean end of stream.
fn read_frame(
    conn: &mut Conn,
    shared: &Shared,
    shutdown: &AtomicBool,
    epoch: u64,
) -> io::Result<Option<Vec<u8>>> {
    // Wait for the first byte without an idle limit (clients keep pooled
    // connections open), checking for shutdown and disconnect requests.
    let mut size = [0_u8; 4];
    loop {
        if shutdown.load(Ordering::SeqCst) || shared.kill_epoch.load(Ordering::SeqCst) != epoch {
            return Err(io::Error::new(io::ErrorKind::Interrupted, "stopped"));
        }
        match conn.read(&mut size[..1]) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    let rest = conn.read_exact_patient(3, shutdown)?;
    size[1..].copy_from_slice(&rest);
    let len = usize::try_from(i32::from_be_bytes(size))
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "a negative size"))?;
    if !(8..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "a bad frame size",
        ));
    }
    conn.read_exact_patient(len, shutdown).map(Some)
}

fn response(api_key: i16, version: i16, correlation_id: i32, body: Vec<u8>) -> Vec<u8> {
    let first = first_flexible_version(api_key).unwrap_or(i16::MAX);
    let (_, flexible) = header_flexible(api_key, version, first);
    let mut w = Writer::with_capacity(body.len() + 9);
    let len = body.len() + 4 + usize::from(flexible);
    w.i32(i32::try_from(len).unwrap_or(i32::MAX));
    w.i32(correlation_id);
    w.tags(flexible);
    w.raw(&body);
    w.into_inner()
}

fn encode<M: Message>(message: &M, version: i16) -> Option<Vec<u8>> {
    let mut w = Writer::new();
    message.encode(&mut w, version).ok()?;
    Some(w.into_inner())
}

fn decode<M: Message>(r: &mut Reader<'_>, version: i16) -> Option<M> {
    let message = M::decode(r, version).ok()?;
    r.finish("request").ok()?;
    Some(message)
}

fn handle(frame: &[u8], shared: &Shared, auth: &mut Auth, shutdown: &AtomicBool) -> Reply {
    let mut r = Reader::new(frame);
    let Ok(header) = decode_request_header(&mut r, first_flexible_version) else {
        return Reply::Close;
    };
    let key = header.api_key;
    let version = header.api_version;
    lock(&shared.requests).push((key, version));
    let supported = VERSIONS
        .iter()
        .any(|(k, min, max)| *k == key && (*min..=*max).contains(&version))
        && !shared.disabled.contains(&key);
    if key == 18 && !supported {
        // An unsupported ApiVersions version: answer v0 with error 35, as
        // brokers do, so that the client can pick another.
        let body = ApiVersionsResponse {
            error_code: ErrorCode::UNSUPPORTED_VERSION.code(),
            api_keys: advertised(shared),
            throttle_time_ms: 0,
        };
        let mut w = Writer::new();
        w.i16(body.error_code);
        let _ = w.array_len(body.api_keys.len(), false);
        for k in &body.api_keys {
            w.i16(k.api_key);
            w.i16(k.min_version);
            w.i16(k.max_version);
        }
        return Reply::Send(response(18, 0, header.correlation_id, w.into_inner()));
    }
    if !supported {
        return Reply::Close;
    }
    let client_id = header.client_id.unwrap_or_default();
    let body = match (&*auth, key) {
        (_, 18) => decode::<ApiVersionsRequest>(&mut r, version).and_then(|_| {
            encode(
                &ApiVersionsResponse {
                    error_code: 0,
                    api_keys: advertised(shared),
                    throttle_time_ms: 0,
                },
                version,
            )
        }),
        (Auth::Handshake, 17) => {
            let Some(request) = decode::<SaslHandshakeRequest>(&mut r, version) else {
                return Reply::Close;
            };
            let names: Vec<String> = shared
                .mechanisms
                .iter()
                .map(|m| m.name().to_string())
                .collect();
            let chosen = shared
                .mechanisms
                .iter()
                .copied()
                .find(|m| m.name() == request.mechanism);
            let error_code = match chosen {
                Some(m) => {
                    *auth = Auth::Start(m);
                    0
                }
                None => ErrorCode::UNSUPPORTED_SASL_MECHANISM.code(),
            };
            encode(
                &SaslHandshakeResponse {
                    error_code,
                    mechanisms: names,
                },
                version,
            )
        }
        (Auth::Start(_) | Auth::Scram(..), 36) => {
            let Some(request) = decode::<SaslAuthenticateRequest>(&mut r, version) else {
                return Reply::Close;
            };
            return sasl_step(shared, auth, &request, version, header.correlation_id);
        }
        (Auth::Open, _) => dispatch(shared, key, version, &mut r, &client_id, shutdown),
        // Anything else before authentication completes closes the
        // connection, as a broker does.
        _ => return Reply::Close,
    };
    let Some(body) = body else {
        return Reply::Close;
    };
    if key == 0
        && let Some(lost) = lock(&shared.lost_answers).pop_front()
    {
        // The append happened in `dispatch`; now lose the answer.
        return match lost {
            LostAnswer::Dropped => Reply::Close,
            LostAnswer::TimedOut => {
                let mut r = Reader::new(&body);
                let Ok(mut produced) = ProduceResponse::decode(&mut r, version) else {
                    return Reply::Close;
                };
                for t in &mut produced.topics {
                    for p in &mut t.partitions {
                        p.error_code = ErrorCode::REQUEST_TIMED_OUT.code();
                        p.base_offset = -1;
                    }
                }
                match encode(&produced, version) {
                    Some(body) => Reply::Send(response(key, version, header.correlation_id, body)),
                    None => Reply::Close,
                }
            }
        };
    }
    Reply::Send(response(key, version, header.correlation_id, body))
}

fn advertised(shared: &Shared) -> Vec<ApiVersionRange> {
    VERSIONS
        .iter()
        .filter(|(k, _, _)| !shared.disabled.contains(k))
        .map(|&(api_key, min_version, max_version)| ApiVersionRange {
            api_key,
            min_version,
            max_version,
        })
        .collect()
}

fn sasl_step(
    shared: &Shared,
    auth: &mut Auth,
    request: &SaslAuthenticateRequest,
    version: i16,
    correlation_id: i32,
) -> Reply {
    let failure = |message: String| {
        let body = encode(
            &SaslAuthenticateResponse {
                error_code: ErrorCode::SASL_AUTHENTICATION_FAILED.code(),
                error_message: Some(message),
                auth_bytes: Vec::new(),
                session_lifetime_ms: 0,
            },
            version,
        );
        match body {
            Some(body) => Reply::SendThenClose(response(36, version, correlation_id, body)),
            None => Reply::Close,
        }
    };
    let success = |bytes: Vec<u8>| {
        encode(
            &SaslAuthenticateResponse {
                error_code: 0,
                error_message: None,
                auth_bytes: bytes,
                session_lifetime_ms: shared.session_lifetime_ms,
            },
            version,
        )
        .map_or(Reply::Close, |body| {
            Reply::Send(response(36, version, correlation_id, body))
        })
    };
    match std::mem::replace(auth, Auth::Handshake) {
        Auth::Start(SaslMechanism::Plain) => {
            match check_plain(&shared.users, &request.auth_bytes) {
                Ok(user) => {
                    lock(&shared.authenticated).push(("PLAIN".to_string(), user));
                    *auth = Auth::Open;
                    success(Vec::new())
                }
                Err(message) => failure(message),
            }
        }
        Auth::Start(mechanism) => {
            let n = shared.nonce_seq.fetch_add(1, Ordering::SeqCst);
            let nonce = format!("mock{n:016x}{:x}", Instant::now().elapsed().as_nanos());
            match ScramServer::start(
                mechanism,
                &shared.users,
                shared.scram_iterations,
                &nonce,
                &request.auth_bytes,
            ) {
                Ok((server, first)) => {
                    *auth = Auth::Scram(mechanism, Box::new(server));
                    success(first)
                }
                Err(message) => failure(message),
            }
        }
        Auth::Scram(mechanism, server) => match server.finish(&request.auth_bytes) {
            Ok((last, user)) => {
                lock(&shared.authenticated).push((mechanism.name().to_string(), user));
                *auth = Auth::Open;
                success(last)
            }
            Err(message) => failure(message),
        },
        Auth::Open | Auth::Handshake => Reply::Close,
    }
}

fn dispatch(
    shared: &Shared,
    key: i16,
    version: i16,
    r: &mut Reader<'_>,
    client_id: &str,
    shutdown: &AtomicBool,
) -> Option<Vec<u8>> {
    let injected = shared.take_injection(key);
    match key {
        0 => {
            let request: ProduceRequest = decode(r, version)?;
            encode(&produce(shared, &request, injected), version)
        }
        1 => {
            let request: FetchRequest = decode(r, version)?;
            encode(&fetch(shared, &request, injected, shutdown), version)
        }
        2 => {
            let request: ListOffsetsRequest = decode(r, version)?;
            encode(&list_offsets(shared, &request, injected), version)
        }
        3 => {
            let request: MetadataRequest = decode(r, version)?;
            encode(&metadata(shared, &request, injected), version)
        }
        8 => {
            let request: OffsetCommitRequest = decode(r, version)?;
            let code = injected.unwrap_or_else(|| {
                shared.coordinator.may_commit(
                    &request.group_id,
                    request.generation_id,
                    &request.member_id,
                )
            });
            let topics = request
                .topics
                .iter()
                .map(|(topic, partitions)| {
                    let results = partitions
                        .iter()
                        .map(|p| {
                            if code.is_ok() {
                                shared.coordinator.commit(
                                    &request.group_id,
                                    topic,
                                    p.partition,
                                    p.offset,
                                );
                            }
                            (p.partition, code.code())
                        })
                        .collect();
                    (topic.clone(), results)
                })
                .collect();
            encode(&OffsetCommitResponse { topics }, version)
        }
        9 => {
            let request: OffsetFetchRequest = decode(r, version)?;
            let topics = request
                .topics
                .unwrap_or_default()
                .into_iter()
                .map(|(topic, partitions)| {
                    let offsets = partitions
                        .into_iter()
                        .map(|partition| FetchedOffset {
                            partition,
                            offset: shared
                                .coordinator
                                .committed(&request.group_id, &topic, partition)
                                .unwrap_or(-1),
                            leader_epoch: -1,
                            metadata: Some(String::new()),
                            error_code: 0,
                        })
                        .collect();
                    (topic, offsets)
                })
                .collect();
            encode(
                &OffsetFetchResponse {
                    topics,
                    error_code: injected.map_or(0, ErrorCode::code),
                },
                version,
            )
        }
        10 => {
            let _request: FindCoordinatorRequest = decode(r, version)?;
            encode(
                &FindCoordinatorResponse {
                    error_code: injected.map_or(0, ErrorCode::code),
                    error_message: None,
                    node_id: NODE_ID,
                    host: "127.0.0.1".to_string(),
                    port: i32::from(shared.port),
                },
                version,
            )
        }
        11 => {
            let request: JoinGroupRequest = decode(r, version)?;
            let mut response = shared.coordinator.join(&request, client_id);
            if let Some(code) = injected {
                response.error_code = code.code();
            }
            encode(&response, version)
        }
        12 => {
            let request: HeartbeatRequest = decode(r, version)?;
            let code = injected.unwrap_or_else(|| {
                shared.coordinator.heartbeat(
                    &request.group_id,
                    request.generation_id,
                    &request.member_id,
                )
            });
            encode(
                &ErrorOnlyResponse {
                    error_code: code.code(),
                },
                version,
            )
        }
        13 => {
            let request: LeaveGroupRequest = decode(r, version)?;
            let member = shared
                .coordinator
                .leave(&request.group_id, &request.member_id);
            encode(
                &LeaveGroupResponse {
                    error_code: injected.map_or(0, ErrorCode::code),
                    members: vec![(request.member_id.clone(), member.code())],
                },
                version,
            )
        }
        14 => {
            let request: SyncGroupRequest = decode(r, version)?;
            let mut response = shared.coordinator.sync(&request);
            if let Some(code) = injected {
                response.error_code = code.code();
            }
            encode(&response, version)
        }
        19 => {
            let request: CreateTopicsRequest = decode(r, version)?;
            encode(&create_topics(shared, &request, injected), version)
        }
        22 => {
            let _request: InitProducerIdRequest = decode(r, version)?;
            encode(
                &InitProducerIdResponse {
                    throttle_time_ms: 0,
                    error_code: injected.map_or(0, ErrorCode::code),
                    producer_id: shared.next_producer_id.fetch_add(1, Ordering::SeqCst),
                    producer_epoch: 0,
                },
                version,
            )
        }
        _ => None,
    }
}

fn metadata(
    shared: &Shared,
    request: &MetadataRequest,
    injected: Option<ErrorCode>,
) -> MetadataResponse {
    let mut topics = lock(&shared.topics);
    let names: Vec<String> = match &request.topics {
        Some(names) => names.clone(),
        None => topics.keys().cloned().collect(),
    };
    let mut out = Vec::new();
    for name in names {
        if !topics.contains_key(&name) && request.allow_auto_topic_creation && shared.auto_create {
            let seq = shared.topic_seq.fetch_add(1, Ordering::SeqCst);
            topics.insert(name.clone(), Topic::new(seq, 1));
        }
        let topic = match topics.get(&name) {
            Some(topic) => MetadataTopic {
                error_code: injected.map_or(0, ErrorCode::code),
                name: Some(name.clone()),
                topic_id: topic.id,
                is_internal: false,
                partitions: (0..topic.partitions.len())
                    .map(|i| MetadataPartition {
                        error_code: 0,
                        partition_index: i32::try_from(i).unwrap_or(i32::MAX),
                        leader_id: NODE_ID,
                        leader_epoch: 0,
                        replica_nodes: vec![NODE_ID],
                        isr_nodes: vec![NODE_ID],
                        offline_replicas: Vec::new(),
                    })
                    .collect(),
            },
            None => MetadataTopic {
                error_code: ErrorCode::UNKNOWN_TOPIC_OR_PARTITION.code(),
                name: Some(name.clone()),
                topic_id: [0; 16],
                is_internal: false,
                partitions: Vec::new(),
            },
        };
        out.push(topic);
    }
    MetadataResponse {
        throttle_time_ms: 0,
        brokers: vec![MetadataBroker {
            node_id: NODE_ID,
            host: "127.0.0.1".to_string(),
            port: i32::from(shared.port),
            rack: None,
        }],
        cluster_id: Some("legalis-mock-cluster".to_string()),
        controller_id: NODE_ID,
        topics: out,
    }
}

fn create_topics(
    shared: &Shared,
    request: &CreateTopicsRequest,
    injected: Option<ErrorCode>,
) -> CreateTopicsResponse {
    let mut topics = lock(&shared.topics);
    let results = request
        .topics
        .iter()
        .map(|t| {
            let (code, message) = if let Some(code) = injected {
                (code, None)
            } else if topics.contains_key(&t.name) {
                (
                    ErrorCode::TOPIC_ALREADY_EXISTS,
                    Some(format!("Topic '{}' already exists.", t.name)),
                )
            } else if t.num_partitions == 0 || t.num_partitions < -1 {
                (ErrorCode::INVALID_PARTITIONS, None)
            } else {
                if !request.validate_only {
                    let seq = shared.topic_seq.fetch_add(1, Ordering::SeqCst);
                    topics.insert(t.name.clone(), Topic::new(seq, t.num_partitions.max(1)));
                }
                (ErrorCode::NONE, None)
            };
            CreatedTopic {
                name: t.name.clone(),
                error_code: code.code(),
                error_message: message,
                num_partitions: t.num_partitions.max(1),
                replication_factor: 1,
            }
        })
        .collect();
    CreateTopicsResponse { topics: results }
}

fn produce(
    shared: &Shared,
    request: &ProduceRequest,
    injected: Option<ErrorCode>,
) -> ProduceResponse {
    *lock(&shared.last_acks) = Some(request.acks);
    let mut topics = lock(&shared.topics);
    let responses = request
        .topics
        .iter()
        .map(|t| ProduceTopicResponse {
            name: t.name.clone(),
            partitions: t
                .partitions
                .iter()
                .map(|p| {
                    let mut out = ProducePartitionResponse {
                        index: p.index,
                        error_code: 0,
                        base_offset: -1,
                        log_append_time_ms: -1,
                        log_start_offset: 0,
                        record_errors: Vec::new(),
                        error_message: None,
                    };
                    if let Some(code) = injected {
                        out.error_code = code.code();
                        return out;
                    }
                    if request.transactional_id.is_some() {
                        out.error_code = ErrorCode::INVALID_TXN_STATE.code();
                        return out;
                    }
                    let log = topics
                        .get_mut(&t.name)
                        .and_then(|topic| topic.partitions.get_mut(usize::try_from(p.index).ok()?));
                    let Some(log) = log else {
                        out.error_code = ErrorCode::UNKNOWN_TOPIC_OR_PARTITION.code();
                        return out;
                    };
                    match log.append(p.records.as_deref().unwrap_or_default()) {
                        Ok(Appended::New(offset) | Appended::Duplicate(offset)) => {
                            out.base_offset = offset;
                        }
                        Err((code, message)) => {
                            out.error_code = code.code();
                            out.error_message = Some(message);
                        }
                    }
                    out
                })
                .collect(),
        })
        .collect();
    drop(topics);
    shared.appended.notify_all();
    ProduceResponse {
        topics: responses,
        throttle_time_ms: 0,
    }
}

fn fetch(
    shared: &Shared,
    request: &FetchRequest,
    injected: Option<ErrorCode>,
    shutdown: &AtomicBool,
) -> FetchResponse {
    let wait =
        Duration::from_millis(u64::try_from(request.max_wait_ms).unwrap_or(0)).min(MAX_FETCH_WAIT);
    let deadline = Instant::now() + wait;
    let mut topics = lock(&shared.topics);
    loop {
        let response = fetch_now(&topics, request, injected);
        let bytes: usize = response
            .topics
            .iter()
            .flat_map(|t| t.partitions.iter())
            .map(|p| p.records.as_ref().map_or(0, Vec::len))
            .sum();
        let has_error = response
            .topics
            .iter()
            .flat_map(|t| t.partitions.iter())
            .any(|p| p.error_code != 0);
        let now = Instant::now();
        if has_error
            || bytes >= usize::try_from(request.min_bytes.max(1)).unwrap_or(1)
            || now >= deadline
            || shutdown.load(Ordering::SeqCst)
        {
            return response;
        }
        let slice = deadline.saturating_duration_since(now).min(POLL * 10);
        topics = shared
            .appended
            .wait_timeout(topics, slice)
            .map(|(guard, _)| guard)
            .unwrap_or_else(|e| e.into_inner().0);
    }
}

fn fetch_now(
    topics: &std::collections::BTreeMap<String, Topic>,
    request: &FetchRequest,
    injected: Option<ErrorCode>,
) -> FetchResponse {
    let mut budget = usize::try_from(request.max_bytes).unwrap_or(0);
    let read_committed = request.isolation_level == 1;
    let responses = request
        .topics
        .iter()
        .map(|t| FetchTopicResponse {
            topic: t.topic.clone(),
            partitions: t
                .partitions
                .iter()
                .map(|p| {
                    let mut out = FetchPartitionResponse {
                        partition: p.partition,
                        error_code: 0,
                        high_watermark: -1,
                        last_stable_offset: -1,
                        log_start_offset: -1,
                        aborted_transactions: None,
                        preferred_read_replica: -1,
                        records: None,
                    };
                    if let Some(code) = injected {
                        out.error_code = code.code();
                        return out;
                    }
                    let topic = topics.get(&t.topic);
                    let log = topic
                        .and_then(|topic| topic.partitions.get(usize::try_from(p.partition).ok()?));
                    let (Some(topic), Some(log)) = (topic, log) else {
                        out.error_code = ErrorCode::UNKNOWN_TOPIC_OR_PARTITION.code();
                        return out;
                    };
                    out.high_watermark = log.next_offset;
                    out.last_stable_offset = log.next_offset;
                    out.log_start_offset = 0;
                    if p.fetch_offset < 0 || p.fetch_offset > log.next_offset {
                        out.error_code = ErrorCode::OFFSET_OUT_OF_RANGE.code();
                        return out;
                    }
                    let limit = usize::try_from(p.partition_max_bytes)
                        .unwrap_or(0)
                        .min(budget.max(1));
                    let data = log.read(p.fetch_offset, limit);
                    budget = budget.saturating_sub(data.len());
                    if read_committed {
                        out.aborted_transactions = Some(
                            topic
                                .aborted
                                .get(&p.partition)
                                .map(|list| {
                                    list.iter()
                                        .map(|&(producer_id, first_offset)| AbortedTransaction {
                                            producer_id,
                                            first_offset,
                                        })
                                        .collect()
                                })
                                .unwrap_or_default(),
                        );
                    }
                    out.records = Some(data);
                    out
                })
                .collect(),
        })
        .collect();
    FetchResponse {
        throttle_time_ms: 0,
        error_code: 0,
        session_id: 0,
        topics: responses,
    }
}

fn list_offsets(
    shared: &Shared,
    request: &ListOffsetsRequest,
    injected: Option<ErrorCode>,
) -> ListOffsetsResponse {
    let topics = lock(&shared.topics);
    let responses = request
        .topics
        .iter()
        .map(|t| ListOffsetsTopicResponse {
            name: t.name.clone(),
            partitions: t
                .partitions
                .iter()
                .map(|p| {
                    let mut out = ListOffsetsPartitionResponse {
                        partition: p.partition,
                        error_code: 0,
                        timestamp: -1,
                        offset: -1,
                        leader_epoch: 0,
                    };
                    if let Some(code) = injected {
                        out.error_code = code.code();
                        return out;
                    }
                    let log = topics
                        .get(&t.name)
                        .and_then(|topic| topic.partitions.get(usize::try_from(p.partition).ok()?));
                    let Some(log) = log else {
                        out.error_code = ErrorCode::UNKNOWN_TOPIC_OR_PARTITION.code();
                        return out;
                    };
                    match p.timestamp {
                        -2 => out.offset = 0,
                        -1 => out.offset = log.next_offset,
                        ts => {
                            if let Some((offset, found)) = log.offset_for_time(ts) {
                                out.offset = offset;
                                out.timestamp = found;
                            }
                        }
                    }
                    out
                })
                .collect(),
        })
        .collect();
    ListOffsetsResponse {
        throttle_time_ms: 0,
        topics: responses,
    }
}
