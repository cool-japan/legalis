//! The cluster view shared by producers and consumers: broker connections,
//! cached metadata with refresh on stale-leader errors, group coordinator
//! lookup, offsets and topic administration.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::connection::{BrokerConnection, RequestFailure};
use super::error::{ErrorCode, KafkaError};
use super::options::{BrokerAddress, KafkaClientBuilder, Settings};
use super::protocol::Request;
use super::protocol::admin::{CreatableTopic, CreateTopicsRequest};
use super::protocol::fetch::{ListOffsetsPartition, ListOffsetsRequest, ListOffsetsTopic};
use super::protocol::group::{
    CommitPartition, FindCoordinatorRequest, OffsetCommitRequest, OffsetFetchRequest,
};
use super::protocol::metadata::{MetadataRequest, MetadataResponse};
use crate::error::{NetError, TimeoutScope};

/// The shortest pause between two attempts to reach a group coordinator.
const MIN_COORDINATOR_PAUSE: Duration = Duration::from_millis(10);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A topic and a partition.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TopicPartition {
    topic: String,
    partition: i32,
}

impl TopicPartition {
    /// `topic`, partition `partition`.
    pub fn new(topic: impl Into<String>, partition: i32) -> Self {
        Self {
            topic: topic.into(),
            partition,
        }
    }

    /// The topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The partition.
    pub fn partition(&self) -> i32 {
        self.partition
    }
}

impl fmt::Display for TopicPartition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}-{}", self.topic, self.partition)
    }
}

/// What the cluster says about one partition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PartitionInfo {
    /// The partition index.
    pub(crate) partition: i32,
    /// The node id of the leader, if there is one.
    pub(crate) leader: Option<i32>,
    /// The leader epoch.
    pub(crate) leader_epoch: i32,
    /// Node ids of the replicas.
    pub(crate) replicas: Vec<i32>,
    /// Node ids of the in-sync replicas.
    pub(crate) in_sync_replicas: Vec<i32>,
}

impl PartitionInfo {
    /// The partition index.
    pub fn partition(&self) -> i32 {
        self.partition
    }

    /// The node id of the leader, if there is one.
    pub fn leader(&self) -> Option<i32> {
        self.leader
    }

    /// The leader epoch.
    pub fn leader_epoch(&self) -> i32 {
        self.leader_epoch
    }

    /// Node ids of the replicas.
    pub fn replicas(&self) -> &[i32] {
        &self.replicas
    }

    /// Node ids of the in-sync replicas.
    pub fn in_sync_replicas(&self) -> &[i32] {
        &self.in_sync_replicas
    }
}

/// Which offset [`KafkaClient::list_offset`] looks up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OffsetSpec {
    /// The first offset still in the log.
    Earliest,
    /// The offset the next record will get (the high watermark, or the
    /// last stable offset under [`IsolationLevel::ReadCommitted`]).
    Latest,
    /// The first offset whose timestamp is at or after this many
    /// milliseconds since the Unix epoch (the latest offset if none).
    Timestamp(i64),
}

impl OffsetSpec {
    fn wire(self) -> i64 {
        match self {
            Self::Earliest => -2,
            Self::Latest => -1,
            Self::Timestamp(ms) => ms,
        }
    }
}

/// Which records a consumer may read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum IsolationLevel {
    /// Everything up to the high watermark, including records of open and
    /// aborted transactions.
    ReadUncommitted,
    /// Records up to the last stable offset, without records of aborted
    /// transactions (the default; identical to `ReadUncommitted` for
    /// topics that no transactional producer writes).
    #[default]
    ReadCommitted,
}

impl IsolationLevel {
    pub(crate) fn wire(self) -> i8 {
        match self {
            Self::ReadUncommitted => 0,
            Self::ReadCommitted => 1,
        }
    }
}

/// A topic to create.
///
/// ```
/// use legalis_net::kafka::NewTopic;
///
/// let dlq = NewTopic::new("events.dlq", 3).config("retention.ms", "604800000");
/// assert_eq!(dlq.name(), "events.dlq");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTopic {
    name: String,
    partitions: i32,
    replication_factor: i16,
    configs: Vec<(String, String)>,
}

impl NewTopic {
    /// A topic with `partitions` partitions and the broker's default
    /// replication factor.
    pub fn new(name: impl Into<String>, partitions: i32) -> Self {
        Self {
            name: name.into(),
            partitions,
            replication_factor: -1,
            configs: Vec::new(),
        }
    }

    /// The replication factor (default: the broker's
    /// `default.replication.factor`).
    pub fn replication_factor(mut self, factor: i16) -> Self {
        self.replication_factor = factor;
        self
    }

    /// A topic configuration entry (`cleanup.policy`, `retention.ms`, ...).
    pub fn config(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.configs.push((name.into(), value.into()));
        self
    }

    /// The topic name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// Whether [`KafkaClient::create_topic`] created the topic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TopicCreation {
    /// The broker created the topic.
    Created,
    /// The topic already existed (the broker answered
    /// `TOPIC_ALREADY_EXISTS`); its settings were not changed.
    AlreadyExists,
}

/// Validate a topic name as the broker does (1-249 characters of
/// `[a-zA-Z0-9._-]`, not `.` or `..`), so that a bad name is refused before
/// anything is sent.
pub(crate) fn check_topic(topic: &str) -> Result<(), KafkaError> {
    let valid = !topic.is_empty()
        && topic.len() <= 249
        && topic != "."
        && topic != ".."
        && topic
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if valid {
        Ok(())
    } else {
        Err(KafkaError::invalid(format!(
            "{topic:?} is not a valid topic name (1-249 of [a-zA-Z0-9._-])"
        )))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct PartitionState {
    pub(crate) leader: i32,
    pub(crate) leader_epoch: i32,
    pub(crate) replicas: Vec<i32>,
    pub(crate) isr: Vec<i32>,
}

#[derive(Debug, Clone)]
pub(crate) struct TopicState {
    pub(crate) error: ErrorCode,
    pub(crate) partitions: BTreeMap<i32, PartitionState>,
    pub(crate) fetched_at: Instant,
}

#[derive(Debug, Default)]
struct Cluster {
    brokers: HashMap<i32, BrokerAddress>,
    topics: HashMap<String, TopicState>,
    coordinators: HashMap<String, BrokerAddress>,
}

pub(crate) struct ClientInner {
    pub(crate) settings: Settings,
    cluster: Mutex<Cluster>,
    pool: Mutex<HashMap<BrokerAddress, Vec<BrokerConnection>>>,
    closed: AtomicBool,
}

/// A Kafka client: the connections to a cluster and its metadata. Clones
/// share them. Producers ([`KafkaClient::producer`]) and consumers
/// ([`KafkaClient::consumer`], [`KafkaClient::group_consumer`]) are made
/// from it.
///
/// See the [module documentation](super) for an example.
#[derive(Clone)]
pub struct KafkaClient {
    pub(crate) inner: Arc<ClientInner>,
}

impl fmt::Debug for KafkaClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaClient")
            .field("bootstrap", &self.inner.settings.bootstrap)
            .field("tls", &self.inner.settings.tls.is_some())
            .finish_non_exhaustive()
    }
}

impl KafkaClient {
    /// A builder for a client that bootstraps from these `host:port`
    /// addresses (the port defaults to 9092).
    pub fn builder<I, S>(bootstrap: I) -> KafkaClientBuilder
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        KafkaClientBuilder::new(bootstrap.into_iter().map(Into::into).collect())
    }

    /// Connect with default settings: plain TCP, no SASL.
    ///
    /// # Errors
    ///
    /// As [`KafkaClientBuilder::connect`].
    pub async fn connect<I, S>(bootstrap: I) -> Result<Self, NetError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::builder(bootstrap).connect().await
    }

    pub(crate) fn from_settings(settings: Settings) -> Self {
        Self {
            inner: Arc::new(ClientInner {
                settings,
                cluster: Mutex::new(Cluster::default()),
                pool: Mutex::new(HashMap::new()),
                closed: AtomicBool::new(false),
            }),
        }
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.inner.settings
    }

    pub(crate) fn now(&self) -> Instant {
        self.inner.settings.clock.now()
    }

    /// Close every idle connection; later operations fail with
    /// [`KafkaError::Closed`].
    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::SeqCst);
        lock(&self.inner.pool).clear();
    }

    /// Whether [`Self::close`] was called.
    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    pub(crate) fn check_open(&self) -> Result<(), NetError> {
        if self.is_closed() {
            Err(KafkaError::Closed.into())
        } else {
            Ok(())
        }
    }

    // ----- connections -------------------------------------------------

    async fn checkout(&self, address: &BrokerAddress) -> Result<BrokerConnection, NetError> {
        self.check_open()?;
        let now = self.now();
        let idle = {
            let mut pool = lock(&self.inner.pool);
            let list = pool.entry(address.clone()).or_default();
            list.retain(|c| c.reusable(now));
            list.pop()
        };
        match idle {
            Some(conn) => Ok(conn),
            None => BrokerConnection::open(&self.inner.settings, address).await,
        }
    }

    fn checkin(&self, address: &BrokerAddress, conn: BrokerConnection) {
        if self.is_closed() || !conn.reusable(self.now()) {
            return;
        }
        let mut pool = lock(&self.inner.pool);
        let list = pool.entry(address.clone()).or_default();
        if list.len() < self.inner.settings.max_connections_per_broker {
            list.push(conn);
        }
    }

    /// Send one request to `address` (no retry).
    pub(crate) async fn send_to<R: Request>(
        &self,
        address: &BrokerAddress,
        request: &R,
        timeout: Duration,
    ) -> Result<R::Response, RequestFailure> {
        let mut conn = self
            .checkout(address)
            .await
            .map_err(|error| RequestFailure {
                error,
                written: false,
            })?;
        let result = conn.send(request, timeout).await;
        self.checkin(address, conn);
        result
    }

    pub(crate) fn request_timeout(&self) -> Duration {
        self.inner.settings.timeouts.request_timeout()
    }

    // ----- retries -----------------------------------------------------

    /// The number of attempts the retry policy allows.
    pub(crate) fn max_attempts(&self) -> u32 {
        self.inner.settings.retry.max_attempts_value()
    }

    /// Whether another attempt may start: within the attempt count and the
    /// policy's total time.
    pub(crate) fn may_retry(&self, attempt: u32, started: Instant) -> bool {
        attempt < self.max_attempts()
            && self
                .inner
                .settings
                .retry
                .max_elapsed_value()
                .is_none_or(|limit| self.now().saturating_duration_since(started) < limit)
    }

    /// Sleep before retry number `attempt` (1-based).
    pub(crate) async fn pause(&self, attempt: u32) {
        let settings = &self.inner.settings;
        let delay = settings
            .retry
            .backoff_delay(attempt, settings.random.as_ref());
        settings.clock.sleep(delay).await;
    }

    // ----- metadata ----------------------------------------------------

    fn known_addresses(&self) -> Vec<BrokerAddress> {
        let mut addresses: Vec<BrokerAddress> = {
            let cluster = lock(&self.inner.cluster);
            let mut ids: Vec<_> = cluster.brokers.iter().collect();
            ids.sort_by_key(|(id, _)| **id);
            ids.into_iter().map(|(_, a)| a.clone()).collect()
        };
        for b in &self.inner.settings.bootstrap {
            if !addresses.contains(b) {
                addresses.push(b.clone());
            }
        }
        addresses
    }

    /// Send a request to any reachable broker (known brokers first, then the
    /// bootstrap list). Only for requests that are safe to repeat.
    pub(crate) async fn send_any<R: Request>(&self, request: &R) -> Result<R::Response, NetError> {
        let mut last = None;
        for address in self.known_addresses() {
            match self
                .send_to(&address, request, self.request_timeout())
                .await
            {
                Ok(response) => return Ok(response),
                Err(failure) => {
                    // A refused SASL login or an unsupported API will not
                    // succeed elsewhere either.
                    if failure.error.as_kafka().is_some() {
                        return Err(failure.error);
                    }
                    last = Some(failure.error);
                }
            }
        }
        Err(last.unwrap_or_else(|| NetError::not_configured("Kafka bootstrap servers")))
    }

    /// Fetch metadata for `topics` (all topics for `None`) and update the
    /// cache.
    pub(crate) async fn refresh(&self, topics: Option<&[String]>) -> Result<(), NetError> {
        let request = MetadataRequest {
            topics: topics.map(<[String]>::to_vec),
            allow_auto_topic_creation: self.inner.settings.allow_auto_topic_creation,
        };
        let response = self.send_any(&request).await?;
        self.apply_metadata(response);
        Ok(())
    }

    fn apply_metadata(&self, response: MetadataResponse) {
        let now = self.now();
        let mut cluster = lock(&self.inner.cluster);
        for broker in response.brokers {
            if let Ok(port) = u16::try_from(broker.port) {
                cluster.brokers.insert(
                    broker.node_id,
                    BrokerAddress {
                        host: broker.host,
                        port,
                    },
                );
            }
        }
        for topic in response.topics {
            let Some(name) = topic.name else { continue };
            let partitions = topic
                .partitions
                .into_iter()
                .map(|p| {
                    (
                        p.partition_index,
                        PartitionState {
                            leader: p.leader_id,
                            leader_epoch: p.leader_epoch,
                            replicas: p.replica_nodes,
                            isr: p.isr_nodes,
                        },
                    )
                })
                .collect();
            cluster.topics.insert(
                name,
                TopicState {
                    error: ErrorCode::from_code(topic.error_code),
                    partitions,
                    fetched_at: now,
                },
            );
        }
    }

    /// Forget the cached metadata of `topic`, so the next use refreshes it.
    pub(crate) fn invalidate(&self, topic: &str) {
        lock(&self.inner.cluster).topics.remove(topic);
    }

    /// The metadata of `topic`, from the cache or fetched; retried while
    /// the broker reports a transient topic error (a leader election, a
    /// topic being created).
    pub(crate) async fn topic_state(&self, topic: &str) -> Result<TopicState, NetError> {
        check_topic(topic)?;
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let cached = {
                let cluster = lock(&self.inner.cluster);
                cluster.topics.get(topic).cloned()
            };
            let fresh = cached.as_ref().is_some_and(|t| {
                t.error.is_ok()
                    && self.now().saturating_duration_since(t.fetched_at)
                        < self.inner.settings.metadata_max_age
            });
            let state = match cached {
                Some(state) if fresh => state,
                _ => {
                    self.refresh(Some(&[topic.to_string()])).await?;
                    let cluster = lock(&self.inner.cluster);
                    cluster.topics.get(topic).cloned().ok_or_else(|| {
                        KafkaError::UnknownPartition {
                            topic: topic.to_string(),
                            partition: -1,
                        }
                    })?
                }
            };
            if state.error.is_ok() && !state.partitions.is_empty() {
                return Ok(state);
            }
            if !(state.error.is_retriable() || state.error.is_ok()) {
                return Err(KafkaError::broker(state.error, format!("metadata of {topic}")).into());
            }
            self.invalidate(topic);
            if !self.may_retry(attempt, started) {
                return Err(if state.error == ErrorCode::UNKNOWN_TOPIC_OR_PARTITION {
                    KafkaError::UnknownPartition {
                        topic: topic.to_string(),
                        partition: -1,
                    }
                } else {
                    KafkaError::broker(state.error, format!("metadata of {topic}"))
                }
                .into());
            }
            self.pause(attempt).await;
        }
    }

    /// The leader of `tp`: its address and the leader epoch.
    pub(crate) async fn leader(
        &self,
        tp: &TopicPartition,
    ) -> Result<(BrokerAddress, i32), NetError> {
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let state = self.topic_state(&tp.topic).await?;
            let Some(partition) = state.partitions.get(&tp.partition) else {
                return Err(KafkaError::UnknownPartition {
                    topic: tp.topic.clone(),
                    partition: tp.partition,
                }
                .into());
            };
            let address = {
                let cluster = lock(&self.inner.cluster);
                cluster.brokers.get(&partition.leader).cloned()
            };
            match address {
                Some(address) if partition.leader >= 0 => {
                    return Ok((address, partition.leader_epoch));
                }
                _ => {
                    self.invalidate(&tp.topic);
                    if !self.may_retry(attempt, started) {
                        return Err(KafkaError::broker(
                            ErrorCode::LEADER_NOT_AVAILABLE,
                            format!("leader of {tp}"),
                        )
                        .into());
                    }
                    self.pause(attempt).await;
                }
            }
        }
    }

    /// The partitions of `topic`, from cached metadata (refreshed when
    /// stale or missing).
    ///
    /// # Errors
    ///
    /// [`KafkaError::UnknownPartition`] (partition -1) for a topic the
    /// cluster does not have, [`KafkaError::InvalidRequest`] for an invalid
    /// name, transport errors.
    pub async fn partitions(&self, topic: &str) -> Result<Vec<PartitionInfo>, NetError> {
        let state = self.topic_state(topic).await?;
        Ok(state
            .partitions
            .iter()
            .map(|(&partition, p)| PartitionInfo {
                partition,
                leader: (p.leader >= 0).then_some(p.leader),
                leader_epoch: p.leader_epoch,
                replicas: p.replicas.clone(),
                in_sync_replicas: p.isr.clone(),
            })
            .collect())
    }

    /// Fetch fresh metadata for these topics now.
    pub async fn refresh_metadata(&self, topics: &[&str]) -> Result<(), NetError> {
        for topic in topics {
            check_topic(topic)?;
        }
        let topics: Vec<String> = topics.iter().map(|t| (*t).to_string()).collect();
        self.refresh(Some(&topics)).await
    }

    // ----- administration ----------------------------------------------

    /// Create a topic.
    ///
    /// # Errors
    ///
    /// [`KafkaError::Broker`] with the broker's code (`INVALID_PARTITIONS`,
    /// `POLICY_VIOLATION`, `TOPIC_AUTHORIZATION_FAILED`, ...); an existing
    /// topic is not an error but [`TopicCreation::AlreadyExists`].
    pub async fn create_topic(&self, topic: &NewTopic) -> Result<TopicCreation, NetError> {
        check_topic(&topic.name)?;
        if topic.partitions < 1 && topic.partitions != -1 {
            return Err(KafkaError::invalid("a topic needs at least one partition").into());
        }
        let timeout = self.request_timeout();
        let request = CreateTopicsRequest {
            topics: vec![CreatableTopic {
                name: topic.name.clone(),
                num_partitions: topic.partitions,
                replication_factor: topic.replication_factor,
                configs: topic
                    .configs
                    .iter()
                    .map(|(k, v)| (k.clone(), Some(v.clone())))
                    .collect(),
            }],
            timeout_ms: i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX),
            validate_only: false,
        };
        let response = self.send_any(&request).await?;
        let result = response
            .topics
            .into_iter()
            .find(|t| t.name == topic.name)
            .ok_or_else(|| {
                NetError::protocol("the CreateTopics response does not mention the topic")
            })?;
        let code = ErrorCode::from_code(result.error_code);
        self.invalidate(&topic.name);
        match code {
            ErrorCode::NONE => Ok(TopicCreation::Created),
            ErrorCode::TOPIC_ALREADY_EXISTS => Ok(TopicCreation::AlreadyExists),
            _ => Err(KafkaError::Broker {
                code,
                context: format!("create topic {}", topic.name),
                message: result.error_message,
            }
            .into()),
        }
    }

    // ----- offsets -----------------------------------------------------

    /// Look up an offset of `tp`.
    ///
    /// # Errors
    ///
    /// [`KafkaError::Broker`] with the broker's code, after retries of
    /// retriable codes.
    pub async fn list_offset(
        &self,
        tp: &TopicPartition,
        spec: OffsetSpec,
        isolation: IsolationLevel,
    ) -> Result<i64, NetError> {
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let (address, epoch) = self.leader(tp).await?;
            let request = ListOffsetsRequest {
                isolation_level: isolation.wire(),
                topics: vec![ListOffsetsTopic {
                    name: tp.topic.clone(),
                    partitions: vec![ListOffsetsPartition {
                        partition: tp.partition,
                        current_leader_epoch: epoch,
                        timestamp: spec.wire(),
                    }],
                }],
            };
            let outcome = match self
                .send_to(&address, &request, self.request_timeout())
                .await
            {
                Ok(response) => {
                    let partition = response
                        .topics
                        .iter()
                        .filter(|t| t.name == tp.topic)
                        .flat_map(|t| t.partitions.iter())
                        .find(|p| p.partition == tp.partition)
                        .ok_or_else(|| {
                            NetError::protocol(
                                "the ListOffsets response does not mention the partition",
                            )
                        })?;
                    let code = ErrorCode::from_code(partition.error_code);
                    if code.is_ok() {
                        return Ok(partition.offset);
                    }
                    if code.invalidates_metadata() {
                        self.invalidate(&tp.topic);
                    }
                    if !code.is_retriable() {
                        return Err(
                            KafkaError::broker(code, format!("list offsets of {tp}")).into()
                        );
                    }
                    KafkaError::broker(code, format!("list offsets of {tp}")).into()
                }
                Err(failure) => {
                    self.invalidate(&tp.topic);
                    failure.error
                }
            };
            if !self.may_retry(attempt, started) {
                return Err(outcome);
            }
            self.pause(attempt).await;
        }
    }

    /// The coordinator of `group`, waiting for it until the coordinator
    /// deadline counted from `started`.
    async fn coordinator_since(
        &self,
        group: &str,
        started: Instant,
    ) -> Result<BrokerAddress, NetError> {
        if let Some(address) = lock(&self.inner.cluster).coordinators.get(group).cloned() {
            return Ok(address);
        }
        let mut attempt = 0_u32;
        loop {
            attempt = attempt.saturating_add(1);
            let response = self
                .send_any(&FindCoordinatorRequest {
                    key_type: 0,
                    key: group.to_string(),
                })
                .await?;
            let code = ErrorCode::from_code(response.error_code);
            if code.is_ok() {
                let port = u16::try_from(response.port)
                    .map_err(|_| NetError::protocol("a coordinator port out of range"))?;
                let address = BrokerAddress {
                    host: response.host,
                    port,
                };
                lock(&self.inner.cluster)
                    .coordinators
                    .insert(group.to_string(), address.clone());
                return Ok(address);
            }
            if code.coordinator_moved() {
                // A starting broker: wait for the coordinator until the
                // deadline, whatever the attempt count.
                self.pause_for_coordinator(group, attempt, started).await?;
                continue;
            }
            if !code.is_retriable() || !self.may_retry(attempt, started) {
                return Err(KafkaError::Broker {
                    code,
                    context: format!("find the coordinator of group {group}"),
                    message: response.error_message,
                }
                .into());
            }
            self.pause(attempt).await;
        }
    }

    /// Sleep before the next coordinator attempt, or the typed timeout
    /// when the coordinator deadline (counted from `started`) has passed.
    /// The pause is the policy's backoff, at least
    /// [`MIN_COORDINATOR_PAUSE`] (so that a zero backoff on a manual clock
    /// still advances time) and never past the deadline.
    async fn pause_for_coordinator(
        &self,
        group: &str,
        attempt: u32,
        started: Instant,
    ) -> Result<(), NetError> {
        let limit = self.inner.settings.timeouts.coordinator_timeout();
        let elapsed = self.now().saturating_duration_since(started);
        let left = limit.saturating_sub(elapsed);
        if left.is_zero() {
            return Err(NetError::Timeout {
                target: format!("the coordinator of Kafka group {group}"),
                scope: TimeoutScope::Operation,
                after: limit,
            });
        }
        let settings = &self.inner.settings;
        let delay = settings
            .retry
            .backoff_delay(attempt, settings.random.as_ref())
            .max(MIN_COORDINATOR_PAUSE)
            .min(left);
        settings.clock.sleep(delay).await;
        Ok(())
    }

    pub(crate) fn forget_coordinator(&self, group: &str) {
        lock(&self.inner.cluster).coordinators.remove(group);
    }

    /// Send a group request to the coordinator, finding it again (and
    /// retrying) when it moved. `code_of` extracts the top-level error code
    /// of the response. `COORDINATOR_LOAD_IN_PROGRESS`,
    /// `COORDINATOR_NOT_AVAILABLE` and `NOT_COORDINATOR` are retried until
    /// the coordinator deadline; lost connections within the retry policy.
    pub(crate) async fn send_to_coordinator<R: Request>(
        &self,
        group: &str,
        request: &R,
        timeout: Duration,
        code_of: impl Fn(&R::Response) -> ErrorCode,
    ) -> Result<R::Response, NetError> {
        let started = self.now();
        let mut attempt = 0_u32;
        let mut failures = 0_u32;
        loop {
            attempt = attempt.saturating_add(1);
            let address = self.coordinator_since(group, started).await?;
            let error = match self.send_to(&address, request, timeout).await {
                Ok(response) => {
                    let code = code_of(&response);
                    if !code.coordinator_moved() {
                        return Ok(response);
                    }
                    self.forget_coordinator(group);
                    self.pause_for_coordinator(group, attempt, started).await?;
                    continue;
                }
                Err(failure) => {
                    self.forget_coordinator(group);
                    failure.error
                }
            };
            failures = failures.saturating_add(1);
            if !self.may_retry(failures, started) {
                return Err(error);
            }
            self.pause(failures).await;
        }
    }

    /// The committed offsets of `group` for `partitions`: `None` for a
    /// partition without a committed offset.
    ///
    /// # Errors
    ///
    /// [`KafkaError::Broker`] (`GROUP_AUTHORIZATION_FAILED`,
    /// `INVALID_GROUP_ID`, ...);
    /// [`NetError::Timeout`] (scope `Operation`) when no group coordinator
    /// is ready within [`super::KafkaTimeouts::coordinator`].
    pub async fn committed_offsets(
        &self,
        group: &str,
        partitions: &[TopicPartition],
    ) -> Result<HashMap<TopicPartition, Option<i64>>, NetError> {
        check_group(group)?;
        let mut by_topic: BTreeMap<String, Vec<i32>> = BTreeMap::new();
        for tp in partitions {
            check_topic(&tp.topic)?;
            by_topic
                .entry(tp.topic.clone())
                .or_default()
                .push(tp.partition);
        }
        let request = OffsetFetchRequest {
            group_id: group.to_string(),
            topics: Some(by_topic.into_iter().collect()),
            require_stable: true,
        };
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let response = self
                .send_to_coordinator(group, &request, self.request_timeout(), |r| {
                    ErrorCode::from_code(r.error_code)
                })
                .await?;
            let mut retry_code = None;
            let top = ErrorCode::from_code(response.error_code);
            if !top.is_ok() {
                if !top.is_retriable() {
                    return Err(
                        KafkaError::broker(top, format!("fetch offsets of group {group}")).into(),
                    );
                }
                retry_code = Some(top);
            }
            let mut out = HashMap::new();
            for (topic, offsets) in &response.topics {
                for p in offsets {
                    let code = ErrorCode::from_code(p.error_code);
                    if !code.is_ok() {
                        if code.is_retriable() {
                            retry_code = Some(code);
                            continue;
                        }
                        return Err(KafkaError::broker(
                            code,
                            format!(
                                "fetch the offset of {topic}-{} for group {group}",
                                p.partition
                            ),
                        )
                        .into());
                    }
                    out.insert(
                        TopicPartition::new(topic.clone(), p.partition),
                        (p.offset >= 0).then_some(p.offset),
                    );
                }
            }
            match retry_code {
                None => {
                    for tp in partitions {
                        out.entry(tp.clone()).or_insert(None);
                    }
                    return Ok(out);
                }
                Some(code) => {
                    if !self.may_retry(attempt, started) {
                        return Err(KafkaError::broker(
                            code,
                            format!("fetch offsets of group {group}"),
                        )
                        .into());
                    }
                    self.pause(attempt).await;
                }
            }
        }
    }

    /// Commit `offsets` for `group` as a client that is not a member of
    /// the group (generation -1, no member id), which the broker accepts
    /// while the group has no active members. The committed offset is the
    /// offset of the next record to read (the last processed offset + 1).
    ///
    /// # Errors
    ///
    /// [`KafkaError::Broker`] per partition (`UNKNOWN_MEMBER_ID` or
    /// `ILLEGAL_GENERATION` when the group has active members, ...);
    /// [`NetError::Timeout`] (scope `Operation`) when no group coordinator
    /// is ready within [`super::KafkaTimeouts::coordinator`].
    pub async fn commit_offsets(
        &self,
        group: &str,
        offsets: &[(TopicPartition, i64)],
    ) -> Result<(), NetError> {
        self.commit_as(group, -1, "", offsets).await
    }

    pub(crate) async fn commit_as(
        &self,
        group: &str,
        generation: i32,
        member_id: &str,
        offsets: &[(TopicPartition, i64)],
    ) -> Result<(), NetError> {
        check_group(group)?;
        if offsets.is_empty() {
            return Ok(());
        }
        let mut by_topic: BTreeMap<String, Vec<CommitPartition>> = BTreeMap::new();
        for (tp, offset) in offsets {
            check_topic(&tp.topic)?;
            if *offset < 0 {
                return Err(KafkaError::invalid(format!("a negative offset for {tp}")).into());
            }
            by_topic
                .entry(tp.topic.clone())
                .or_default()
                .push(CommitPartition {
                    partition: tp.partition,
                    offset: *offset,
                    leader_epoch: -1,
                    metadata: None,
                });
        }
        let request = OffsetCommitRequest {
            group_id: group.to_string(),
            generation_id: generation,
            member_id: member_id.to_string(),
            topics: by_topic.into_iter().collect(),
        };
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let response = self
                .send_to_coordinator(group, &request, self.request_timeout(), |r| {
                    r.topics
                        .iter()
                        .flat_map(|(_, p)| p.iter())
                        .map(|(_, c)| ErrorCode::from_code(*c))
                        .find(|c| c.coordinator_moved())
                        .unwrap_or(ErrorCode::NONE)
                })
                .await?;
            let mut retry = None;
            for (topic, partitions) in &response.topics {
                for (partition, code) in partitions {
                    let code = ErrorCode::from_code(*code);
                    if code.is_ok() {
                        continue;
                    }
                    if matches!(
                        code,
                        ErrorCode::REBALANCE_IN_PROGRESS
                            | ErrorCode::ILLEGAL_GENERATION
                            | ErrorCode::UNKNOWN_MEMBER_ID
                    ) && generation >= 0
                    {
                        return Err(KafkaError::Rebalance {
                            group: group.to_string(),
                            code,
                        }
                        .into());
                    }
                    if code.is_retriable() {
                        retry = Some(code);
                        continue;
                    }
                    return Err(KafkaError::broker(
                        code,
                        format!("commit the offset of {topic}-{partition} for group {group}"),
                    )
                    .into());
                }
            }
            match retry {
                None => return Ok(()),
                Some(code) => {
                    if !self.may_retry(attempt, started) {
                        return Err(KafkaError::broker(
                            code,
                            format!("commit offsets of group {group}"),
                        )
                        .into());
                    }
                    self.pause(attempt).await;
                }
            }
        }
    }
}

/// Validate a group id (non-empty, at most 255 printable characters).
pub(crate) fn check_group(group: &str) -> Result<(), KafkaError> {
    if group.is_empty() || group.len() > 255 || group.chars().any(char::is_control) {
        return Err(KafkaError::invalid(
            "a consumer group id of 1-255 printable characters",
        ));
    }
    Ok(())
}

impl KafkaClientBuilder {
    /// Validate the settings and connect to a bootstrap broker (to check
    /// that the cluster is reachable, speaks the required API versions and
    /// accepts the credentials).
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without bootstrap servers;
    /// [`NetError::InvalidUrl`] for a malformed address;
    /// [`KafkaError::AuthRequiresTls`], [`KafkaError::AuthenticationFailed`],
    /// [`KafkaError::MechanismNotOffered`], [`KafkaError::Unsupported`];
    /// transport errors and timeouts when no bootstrap broker answers.
    pub async fn connect(self) -> Result<KafkaClient, NetError> {
        let client = self.build()?;
        client.refresh(Some(&[])).await?;
        Ok(client)
    }

    /// Validate the settings without connecting; the first operation
    /// connects.
    ///
    /// # Errors
    ///
    /// As [`Self::connect`], except the network errors.
    pub fn build(self) -> Result<KafkaClient, NetError> {
        Ok(KafkaClient::from_settings(self.settings()?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topic_and_group_names_are_checked() {
        assert!(check_topic("events.statutes_v1-2").is_ok());
        for bad in ["", ".", "..", "a b", "a/b", &"x".repeat(250)] {
            assert!(check_topic(bad).is_err(), "{bad}");
        }
        assert!(check_group("g").is_ok());
        assert!(check_group("").is_err());
        assert!(check_group("a\nb").is_err());
    }
}
