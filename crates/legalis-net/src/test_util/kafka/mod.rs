//! A Kafka mock broker (feature `test-util` with `kafka`).
//!
//! [`MockKafkaBroker`] is a single-node broker on `127.0.0.1:0` that
//! speaks the binary protocol (the API versions [`crate::kafka`] uses):
//! metadata, topic creation, produce with CRC and idempotence checks
//! (duplicates of the last five batches of a producer are answered with
//! their original offset, as a broker does), fetch (holding the request for
//! `max_wait` when there is nothing to return), list offsets, the classic
//! consumer-group protocol (JoinGroup with the `MEMBER_ID_REQUIRED`
//! handshake, SyncGroup, Heartbeat, LeaveGroup, rebalances, session
//! expiry) and committed offsets. SASL PLAIN and SCRAM-SHA-256 / 512 (the
//! server side of RFC 5802) and TLS with a [`TestPki`] are optional.
//!
//! Failures are injected with [`MockKafkaBroker::fail_next`] (an error code
//! for the next requests of an API), [`MockKafkaBroker::time_out_after_append`]
//! and [`MockKafkaBroker::drop_after_append`] (a produce that reaches the
//! log but whose answer is lost) and [`MockKafkaBroker::disconnect_all`].
//!
//! ```
//! # fn main() -> Result<(), legalis_net::NetError> {
//! use legalis_net::test_util::kafka::MockKafkaBroker;
//!
//! let broker = MockKafkaBroker::builder().topic("events", 2).start()?;
//! assert!(broker.bootstrap().starts_with("127.0.0.1:"));
//! assert!(broker.records("events", 0)?.is_empty());
//! # Ok(())
//! # }
//! ```
//!
//! This is a test double: it keeps everything in memory, has one replica
//! and does not implement transactions, quotas or ACLs.

mod groups;
mod log;
mod scram;
mod session;

use std::collections::{BTreeMap, VecDeque};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use super::io::{ServerThread, accept_loop, bind_local};
use super::pki::TestPki;
use crate::error::NetError;
use crate::kafka::record::{DecodedBatch, decode_batches};
use crate::kafka::{ConsumerRecord, ErrorCode, SaslMechanism};
use groups::Coordinator;
use log::{LIMITS, PartitionLog};
use scram::MockUser;

/// The PBKDF2 iteration count the mock asks SCRAM clients for.
pub const DEFAULT_SCRAM_ITERATIONS: u32 = 4096;

/// A Kafka API, for failure injection and request counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum MockKafkaApi {
    /// Produce (key 0).
    Produce,
    /// Fetch (key 1).
    Fetch,
    /// ListOffsets (key 2).
    ListOffsets,
    /// Metadata (key 3).
    Metadata,
    /// OffsetCommit (key 8).
    OffsetCommit,
    /// OffsetFetch (key 9).
    OffsetFetch,
    /// FindCoordinator (key 10).
    FindCoordinator,
    /// JoinGroup (key 11).
    JoinGroup,
    /// Heartbeat (key 12).
    Heartbeat,
    /// LeaveGroup (key 13).
    LeaveGroup,
    /// SyncGroup (key 14).
    SyncGroup,
    /// SaslHandshake (key 17).
    SaslHandshake,
    /// ApiVersions (key 18).
    ApiVersions,
    /// CreateTopics (key 19).
    CreateTopics,
    /// InitProducerId (key 22).
    InitProducerId,
    /// SaslAuthenticate (key 36).
    SaslAuthenticate,
}

impl MockKafkaApi {
    /// The API key.
    pub fn key(self) -> i16 {
        match self {
            Self::Produce => 0,
            Self::Fetch => 1,
            Self::ListOffsets => 2,
            Self::Metadata => 3,
            Self::OffsetCommit => 8,
            Self::OffsetFetch => 9,
            Self::FindCoordinator => 10,
            Self::JoinGroup => 11,
            Self::Heartbeat => 12,
            Self::LeaveGroup => 13,
            Self::SyncGroup => 14,
            Self::SaslHandshake => 17,
            Self::ApiVersions => 18,
            Self::CreateTopics => 19,
            Self::InitProducerId => 22,
            Self::SaslAuthenticate => 36,
        }
    }
}

/// What happens to a produce request that reached the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LostAnswer {
    /// Answer `REQUEST_TIMED_OUT`.
    TimedOut,
    /// Close the connection without answering.
    Dropped,
}

#[derive(Debug)]
struct Topic {
    id: [u8; 16],
    partitions: Vec<PartitionLog>,
    /// (producer id, first offset) of aborted transactions, by partition.
    aborted: BTreeMap<i32, Vec<(i64, i64)>>,
}

impl Topic {
    fn new(seq: u64, partitions: i32) -> Self {
        let mut id = [0_u8; 16];
        id[..8].copy_from_slice(&seq.to_be_bytes());
        id[8..].copy_from_slice(&0x6c65_6761_6c69_7321_u64.to_be_bytes());
        Self {
            id,
            partitions: (0..partitions.max(1))
                .map(|_| PartitionLog::default())
                .collect(),
            aborted: BTreeMap::new(),
        }
    }
}

struct Shared {
    port: u16,
    tls: Option<Arc<rustls::ServerConfig>>,
    users: Vec<MockUser>,
    mechanisms: Vec<SaslMechanism>,
    scram_iterations: u32,
    session_lifetime_ms: i64,
    auto_create: bool,
    disabled: Vec<i16>,
    topics: Mutex<BTreeMap<String, Topic>>,
    appended: Condvar,
    topic_seq: AtomicU64,
    coordinator: Coordinator,
    next_producer_id: AtomicI64,
    injected: Mutex<Vec<(i16, ErrorCode, usize)>>,
    lost_answers: Mutex<VecDeque<LostAnswer>>,
    requests: Mutex<Vec<(i16, i16)>>,
    /// Every answered request frame and its response frame (the parser
    /// property tests of this crate mutate them).
    #[cfg(test)]
    exchanges: Mutex<Vec<(Vec<u8>, Vec<u8>)>>,
    last_acks: Mutex<Option<i16>>,
    authenticated: Mutex<Vec<(String, String)>>,
    connections: AtomicUsize,
    kill_epoch: AtomicU64,
    nonce_seq: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Shared {
    fn take_injection(&self, api: i16) -> Option<ErrorCode> {
        let mut injected = lock(&self.injected);
        let index = injected
            .iter()
            .position(|(key, _, n)| *key == api && *n > 0)?;
        let entry = &mut injected[index];
        entry.2 -= 1;
        let code = entry.1;
        if entry.2 == 0 {
            injected.remove(index);
        }
        Some(code)
    }
}

/// Builder of a [`MockKafkaBroker`].
#[derive(Default)]
pub struct MockKafkaBrokerBuilder {
    topics: Vec<(String, i32)>,
    tls: Option<Arc<rustls::ServerConfig>>,
    tls_error: Option<NetError>,
    users: Vec<MockUser>,
    mechanisms: Option<Vec<SaslMechanism>>,
    scram_iterations: Option<u32>,
    session_lifetime_ms: i64,
    auto_create: bool,
    disabled: Vec<i16>,
}

impl std::fmt::Debug for MockKafkaBrokerBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockKafkaBrokerBuilder")
            .field("topics", &self.topics)
            .field("tls", &self.tls.is_some())
            .field("users", &self.users.len())
            .finish_non_exhaustive()
    }
}

impl MockKafkaBrokerBuilder {
    /// Create a topic with this many partitions at start.
    pub fn topic(mut self, name: &str, partitions: i32) -> Self {
        self.topics.push((name.to_string(), partitions));
        self
    }

    /// Serve TLS with the server certificate of `pki` (from the first
    /// byte, as a Kafka `SSL` listener does).
    pub fn tls(mut self, pki: &TestPki) -> Self {
        match pki.server_config(&[]) {
            Ok(config) => self.tls = Some(config),
            Err(e) => self.tls_error = Some(e),
        }
        self
    }

    /// Require SASL and accept this user (call again for more users). All
    /// of PLAIN, SCRAM-SHA-256 and SCRAM-SHA-512 are enabled unless
    /// [`Self::sasl_mechanisms`] says otherwise.
    pub fn sasl_user(mut self, name: &str, password: &str) -> Self {
        self.users.push(MockUser {
            name: name.to_string(),
            password: zeroize::Zeroizing::new(password.to_string()),
        });
        self
    }

    /// The SASL mechanisms offered.
    pub fn sasl_mechanisms(mut self, mechanisms: &[SaslMechanism]) -> Self {
        self.mechanisms = Some(mechanisms.to_vec());
        self
    }

    /// The SCRAM iteration count (default [`DEFAULT_SCRAM_ITERATIONS`]).
    pub fn scram_iterations(mut self, iterations: u32) -> Self {
        self.scram_iterations = Some(iterations);
        self
    }

    /// The `session_lifetime_ms` of a successful SaslAuthenticate answer
    /// (default 0: the session never expires). Any value is sent as
    /// given, so a test can play a server that announces an absurd one.
    pub fn sasl_session_lifetime_ms(mut self, lifetime_ms: i64) -> Self {
        self.session_lifetime_ms = lifetime_ms;
        self
    }

    /// Create unknown topics (with one partition) when a client asks for
    /// them in a metadata request that allows it.
    pub fn auto_create_topics(mut self, enabled: bool) -> Self {
        self.auto_create = enabled;
        self
    }

    /// Leave an API out of the `ApiVersions` answer (and refuse it).
    pub fn without_api(mut self, api: MockKafkaApi) -> Self {
        self.disabled.push(api.key());
        self
    }

    /// Bind `127.0.0.1:0` and start serving.
    ///
    /// # Errors
    ///
    /// [`NetError::Io`] if binding fails; TLS configuration errors.
    pub fn start(self) -> Result<MockKafkaBroker, NetError> {
        if let Some(e) = self.tls_error {
            return Err(e);
        }
        let (listener, addr) = bind_local()?;
        let mut topics = BTreeMap::new();
        let topic_seq = AtomicU64::new(1);
        for (name, partitions) in self.topics {
            topics.insert(
                name,
                Topic::new(topic_seq.fetch_add(1, Ordering::SeqCst), partitions),
            );
        }
        let shared = Arc::new(Shared {
            port: addr.port(),
            tls: self.tls,
            users: self.users,
            mechanisms: self.mechanisms.unwrap_or_else(|| {
                vec![
                    SaslMechanism::Plain,
                    SaslMechanism::ScramSha256,
                    SaslMechanism::ScramSha512,
                ]
            }),
            scram_iterations: self.scram_iterations.unwrap_or(DEFAULT_SCRAM_ITERATIONS),
            session_lifetime_ms: self.session_lifetime_ms,
            auto_create: self.auto_create,
            disabled: self.disabled,
            topics: Mutex::new(topics),
            appended: Condvar::new(),
            topic_seq,
            coordinator: Coordinator::default(),
            next_producer_id: AtomicI64::new(1000),
            injected: Mutex::new(Vec::new()),
            lost_answers: Mutex::new(VecDeque::new()),
            requests: Mutex::new(Vec::new()),
            #[cfg(test)]
            exchanges: Mutex::new(Vec::new()),
            last_acks: Mutex::new(None),
            authenticated: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
            kill_epoch: AtomicU64::new(0),
            nonce_seq: AtomicU64::new(0),
        });
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread = {
            let shared = Arc::clone(&shared);
            let flag = Arc::clone(&shutdown);
            ServerThread::spawn("legalis-net-mock-kafka", Arc::clone(&shutdown), move || {
                let conn_flag = Arc::clone(&flag);
                accept_loop(&listener, &flag, move |tcp| {
                    shared.connections.fetch_add(1, Ordering::SeqCst);
                    session::serve(tcp, &shared, &conn_flag);
                });
            })?
        };
        Ok(MockKafkaBroker {
            addr,
            shared,
            _thread: thread,
        })
    }
}

/// A running mock broker; stops when dropped.
pub struct MockKafkaBroker {
    addr: SocketAddr,
    shared: Arc<Shared>,
    _thread: ServerThread,
}

impl std::fmt::Debug for MockKafkaBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MockKafkaBroker")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl MockKafkaBroker {
    /// A builder.
    pub fn builder() -> MockKafkaBrokerBuilder {
        MockKafkaBrokerBuilder::default()
    }

    /// The listening address.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `127.0.0.1:<port>`, for the client's bootstrap list.
    pub fn bootstrap(&self) -> String {
        format!("127.0.0.1:{}", self.addr.port())
    }

    /// Create a topic (no-op for an existing one).
    pub fn create_topic(&self, name: &str, partitions: i32) {
        let mut topics = lock(&self.shared.topics);
        if !topics.contains_key(name) {
            let seq = self.shared.topic_seq.fetch_add(1, Ordering::SeqCst);
            topics.insert(name.to_string(), Topic::new(seq, partitions));
        }
    }

    fn with_partition<T>(
        &self,
        topic: &str,
        partition: i32,
        f: impl FnOnce(&mut Topic, usize) -> Result<T, NetError>,
    ) -> Result<T, NetError> {
        let mut topics = lock(&self.shared.topics);
        let t = topics
            .get_mut(topic)
            .ok_or_else(|| NetError::protocol(format!("the mock has no topic {topic:?}")))?;
        let index = usize::try_from(partition)
            .ok()
            .filter(|i| *i < t.partitions.len())
            .ok_or_else(|| NetError::protocol(format!("{topic} has no partition {partition}")))?;
        f(t, index)
    }

    /// The batches of a partition as stored (base offsets assigned).
    ///
    /// # Errors
    ///
    /// For an unknown topic or partition.
    pub fn raw_batches(&self, topic: &str, partition: i32) -> Result<Vec<Vec<u8>>, NetError> {
        self.with_partition(topic, partition, |t, i| {
            Ok(t.partitions[i]
                .batches
                .iter()
                .map(|b| b.bytes.clone())
                .collect())
        })
    }

    fn decoded(&self, topic: &str, partition: i32) -> Result<Vec<DecodedBatch>, NetError> {
        let raw = self.raw_batches(topic, partition)?.concat();
        let (batches, _) = decode_batches(&raw, LIMITS)
            .map_err(|e| NetError::protocol(format!("a stored batch: {}", e.reason)))?;
        Ok(batches)
    }

    /// The records of a partition, in offset order (control batches
    /// excluded).
    ///
    /// # Errors
    ///
    /// For an unknown topic or partition.
    pub fn records(&self, topic: &str, partition: i32) -> Result<Vec<ConsumerRecord>, NetError> {
        let mut out = Vec::new();
        for batch in self.decoded(topic, partition)? {
            if batch.is_control {
                continue;
            }
            for r in batch.records {
                out.push(ConsumerRecord {
                    topic: topic.to_string(),
                    partition,
                    offset: r.offset,
                    timestamp_ms: r.timestamp_ms,
                    timestamp_type: batch.timestamp_type,
                    key: r.key,
                    value: r.value,
                    headers: r.headers,
                });
            }
        }
        Ok(out)
    }

    /// Append an encoded batch as if a producer had sent it (CRC and
    /// sequence checks apply); returns its base offset.
    ///
    /// # Errors
    ///
    /// For an unknown partition or a batch the broker would refuse.
    pub fn append_batch(&self, topic: &str, partition: i32, batch: &[u8]) -> Result<i64, NetError> {
        let offset = self.with_partition(topic, partition, |t, i| {
            match t.partitions[i].append(batch) {
                Ok(log::Appended::New(offset) | log::Appended::Duplicate(offset)) => Ok(offset),
                Err((code, reason)) => Err(NetError::protocol(format!("{code}: {reason}"))),
            }
        })?;
        self.shared.appended.notify_all();
        Ok(offset)
    }

    /// Report the transaction of `producer_id` starting at `first_offset`
    /// as aborted in fetch responses (pair with an abort marker appended by
    /// [`Self::append_batch`]).
    ///
    /// # Errors
    ///
    /// For an unknown topic or partition.
    pub fn mark_aborted(
        &self,
        topic: &str,
        partition: i32,
        producer_id: i64,
        first_offset: i64,
    ) -> Result<(), NetError> {
        self.with_partition(topic, partition, |t, _| {
            t.aborted
                .entry(partition)
                .or_default()
                .push((producer_id, first_offset));
            Ok(())
        })
    }

    /// Every request frame answered so far and its response frame (both
    /// without the size prefix).
    #[cfg(test)]
    pub(crate) fn exchanges(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        lock(&self.shared.exchanges).clone()
    }

    /// Answer the next `times` requests of `api` with `code` (for Produce,
    /// Fetch and ListOffsets in every partition, otherwise at the top
    /// level). Nothing is appended by a failed Produce.
    pub fn fail_next(&self, api: MockKafkaApi, code: ErrorCode, times: usize) {
        lock(&self.shared.injected).push((api.key(), code, times));
    }

    /// Append the next `times` produce requests, then answer
    /// `REQUEST_TIMED_OUT` (the outcome a client cannot tell apart from a
    /// failure).
    pub fn time_out_after_append(&self, times: usize) {
        let mut lost = lock(&self.shared.lost_answers);
        lost.extend(std::iter::repeat_n(LostAnswer::TimedOut, times));
    }

    /// Append the next `times` produce requests, then close the
    /// connection without answering.
    pub fn drop_after_append(&self, times: usize) {
        let mut lost = lock(&self.shared.lost_answers);
        lost.extend(std::iter::repeat_n(LostAnswer::Dropped, times));
    }

    /// Close every open connection.
    pub fn disconnect_all(&self) {
        self.shared.kill_epoch.fetch_add(1, Ordering::SeqCst);
    }

    /// The committed offset of a group for a partition.
    pub fn committed(&self, group: &str, topic: &str, partition: i32) -> Option<i64> {
        self.shared.coordinator.committed(group, topic, partition)
    }

    /// The generation and member ids of a group.
    pub fn group_members(&self, group: &str) -> (i32, Vec<String>) {
        self.shared.coordinator.describe(group)
    }

    /// How many requests of `api` were received.
    pub fn request_count(&self, api: MockKafkaApi) -> usize {
        lock(&self.shared.requests)
            .iter()
            .filter(|(key, _)| *key == api.key())
            .count()
    }

    /// The version of the last request of `api`.
    pub fn last_version(&self, api: MockKafkaApi) -> Option<i16> {
        lock(&self.shared.requests)
            .iter()
            .rev()
            .find(|(key, _)| *key == api.key())
            .map(|(_, v)| *v)
    }

    /// The `acks` of the last produce request.
    pub fn last_produce_acks(&self) -> Option<i16> {
        *lock(&self.shared.last_acks)
    }

    /// (mechanism, user) of every successful SASL authentication.
    pub fn authentications(&self) -> Vec<(String, String)> {
        lock(&self.shared.authenticated).clone()
    }

    /// Connections accepted so far.
    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }
}
