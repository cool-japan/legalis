//! The producer: partition choice, record batches, acknowledgements, the
//! idempotent producer, and retries that never create duplicates silently.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::UNIX_EPOCH;

use super::checksum::partition_for_key;
use super::client::{KafkaClient, TopicPartition, check_topic};
use super::compression::Compression;
use super::error::{ErrorCode, KafkaError};
use super::protocol::produce::{
    InitProducerIdRequest, ProducePartition, ProduceRequest, ProduceTopic,
};
use super::record::{ProducerStamp, Record, encode_batch, estimated_record_size};
use crate::error::NetError;

/// Default upper bound on one encoded record batch (the broker's default
/// `message.max.bytes` is 1 MiB plus a little).
pub const DEFAULT_MAX_BATCH_BYTES: usize = 1024 * 1024;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// How many replicas must have a batch before the broker acknowledges it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Acks {
    /// Every in-sync replica (`acks=all`, the default; required by the
    /// idempotent producer).
    #[default]
    All,
    /// The leader only (`acks=1`): a batch acknowledged by a leader that
    /// fails before replicating it is lost.
    Leader,
}

impl Acks {
    fn wire(self) -> i16 {
        match self {
            Self::All => -1,
            Self::Leader => 1,
        }
    }
}

/// Producer settings.
///
/// ```
/// use legalis_net::kafka::{Acks, Compression, ProducerOptions};
///
/// let options = ProducerOptions::new().compression(Compression::Zstd);
/// assert_eq!(options.acks_value(), Acks::All);
/// assert!(options.is_idempotent());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ProducerOptions {
    acks: Acks,
    idempotent: bool,
    compression: Compression,
    max_batch_bytes: usize,
}

impl Default for ProducerOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl ProducerOptions {
    /// `acks=all`, idempotent, no compression, batches of at most
    /// [`DEFAULT_MAX_BATCH_BYTES`].
    pub fn new() -> Self {
        Self {
            acks: Acks::All,
            idempotent: true,
            compression: Compression::None,
            max_batch_bytes: DEFAULT_MAX_BATCH_BYTES,
        }
    }

    /// The acknowledgement level. [`Acks::Leader`] needs
    /// [`Self::idempotent`]`(false)`.
    pub fn acks(mut self, acks: Acks) -> Self {
        self.acks = acks;
        self
    }

    /// Whether the producer is idempotent (default true): it obtains a
    /// producer id and numbers its batches, so the broker discards a batch
    /// that a retry sends twice. Requires the `IDEMPOTENT_WRITE` permission
    /// on secured clusters (granted by default since Kafka 3.0).
    pub fn idempotent(mut self, idempotent: bool) -> Self {
        self.idempotent = idempotent;
        self
    }

    /// Compress batches with this codec (default none).
    pub fn compression(mut self, compression: Compression) -> Self {
        self.compression = compression;
        self
    }

    /// Upper bound on one encoded batch; larger sends are split, and a
    /// single record that does not fit is refused with
    /// [`KafkaError::RecordTooLarge`].
    pub fn max_batch_bytes(mut self, bytes: usize) -> Self {
        self.max_batch_bytes = bytes.max(1024);
        self
    }

    /// The acknowledgement level.
    pub fn acks_value(&self) -> Acks {
        self.acks
    }

    /// Whether the producer is idempotent.
    pub fn is_idempotent(&self) -> bool {
        self.idempotent
    }

    /// The codec.
    pub fn compression_value(&self) -> Compression {
        self.compression
    }
}

/// Where a produced record was written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordMetadata {
    topic: String,
    partition: i32,
    offset: Option<i64>,
    timestamp_ms: i64,
}

impl RecordMetadata {
    /// The topic.
    pub fn topic(&self) -> &str {
        &self.topic
    }

    /// The partition.
    pub fn partition(&self) -> i32 {
        self.partition
    }

    /// The record's offset. `None` only when an idempotent retry found the
    /// batch already written by an earlier attempt whose offsets the
    /// broker no longer remembers (`DUPLICATE_SEQUENCE_NUMBER`): the
    /// record is in the log exactly once, at an offset this client cannot
    /// tell.
    pub fn offset(&self) -> Option<i64> {
        self.offset
    }

    /// The record's timestamp: the broker's append time for topics with
    /// `message.timestamp.type=LogAppendTime`, otherwise the create time.
    pub fn timestamp_ms(&self) -> i64 {
        self.timestamp_ms
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Identity {
    producer_id: i64,
    epoch: i16,
}

#[derive(Debug, Default)]
struct Sequence {
    identity: Option<Identity>,
    next: i32,
    /// A batch stamped with `next` may have reached the broker, and its
    /// outcome was never learned (the send was cancelled after writing,
    /// or failed ambiguously). Set before the first write and cleared
    /// only on a definite outcome; it lives in the slot, so it survives a
    /// dropped future. The next batch must not reuse the sequence number:
    /// the broker would take it for a duplicate of the lost batch,
    /// discard it and answer with the old batch's offsets.
    in_doubt: bool,
}

#[derive(Debug, Default)]
struct Shared {
    identity: tokio::sync::Mutex<Option<Identity>>,
    partitions: Mutex<HashMap<TopicPartition, Arc<tokio::sync::Mutex<Sequence>>>>,
}

/// A producer. Clones share the idempotent identity and sequence numbers.
///
/// Sends to one partition are serialized (one batch in flight per
/// partition), which keeps records in order and makes idempotent retries
/// exact; sends to different partitions run concurrently.
///
/// # Cancellation
///
/// A send may be cancelled (its future dropped, for example by
/// `tokio::time::timeout`) at any point. Its records may or may not have
/// been written, exactly as for [`KafkaError::OutcomeUnknown`]. The
/// producer remembers that the partition's sequence number is in doubt,
/// and the next send to that partition obtains a new producer id first,
/// so a later record is never mistaken by the broker for a duplicate of
/// the cancelled batch.
#[derive(Clone)]
pub struct KafkaProducer {
    client: KafkaClient,
    options: ProducerOptions,
    shared: Arc<Shared>,
    round_robin: Arc<AtomicU64>,
}

impl fmt::Debug for KafkaProducer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaProducer")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl KafkaClient {
    /// A producer with these options.
    ///
    /// # Errors
    ///
    /// [`KafkaError::InvalidRequest`] for idempotence without
    /// [`Acks::All`].
    pub fn producer(&self, options: ProducerOptions) -> Result<KafkaProducer, NetError> {
        if options.idempotent && options.acks != Acks::All {
            return Err(KafkaError::invalid("an idempotent producer needs acks=all").into());
        }
        let start = self.settings().random.next_u64().unwrap_or(0);
        Ok(KafkaProducer {
            client: self.clone(),
            options,
            shared: Arc::new(Shared::default()),
            round_robin: Arc::new(AtomicU64::new(start)),
        })
    }
}

/// What happened to one attempt.
enum Attempt {
    Done(Vec<RecordMetadata>),
    /// Certainly not appended; may be retried freely.
    Retry(NetError),
    /// May have been appended.
    Ambiguous(NetError),
    Fatal(NetError),
}

impl KafkaProducer {
    /// The options.
    pub fn options(&self) -> &ProducerOptions {
        &self.options
    }

    /// Send one record to `topic` and wait for its acknowledgement.
    ///
    /// # Errors
    ///
    /// [`KafkaError::OutcomeUnknown`] when the record may or may not have
    /// been written; [`KafkaError::RecordTooLarge`],
    /// [`KafkaError::InvalidRequest`] and [`KafkaError::UnknownPartition`]
    /// before anything is sent; [`KafkaError::Broker`] for a refusal
    /// (`MESSAGE_TOO_LARGE`, `TOPIC_AUTHORIZATION_FAILED`, ...), after
    /// retries of retriable codes.
    pub async fn send(&self, topic: &str, record: Record) -> Result<RecordMetadata, NetError> {
        let mut results = self.send_all(topic, vec![record]).await?;
        match results.pop() {
            Some(Ok(meta)) => Ok(meta),
            Some(Err(error)) => Err(Arc::try_unwrap(error).unwrap_or_else(|shared| {
                NetError::protocol(format!("Kafka produce failed: {shared}"))
            })),
            None => Err(NetError::protocol("no result for the record")),
        }
    }

    /// Send `records` to `topic`, grouped into one batch per partition,
    /// and return one result per record in input order. Records of the
    /// same partition succeed or fail together; different partitions are
    /// independent, so some records may be written while others fail.
    ///
    /// # Errors
    ///
    /// The outer error is raised before anything is sent (invalid topic,
    /// metadata unavailable, an explicit partition that does not exist);
    /// per-record errors are as for [`Self::send`].
    pub async fn send_all(
        &self,
        topic: &str,
        records: Vec<Record>,
    ) -> Result<Vec<Result<RecordMetadata, Arc<NetError>>>, NetError> {
        self.client.check_open()?;
        check_topic(topic)?;
        if records.is_empty() {
            return Ok(Vec::new());
        }
        for record in &records {
            for header in record.headers() {
                if header.key().len() > i32::MAX as usize {
                    return Err(KafkaError::invalid("a header key is too long").into());
                }
            }
        }
        let state = self.client.topic_state(topic).await?;
        let count = state.partitions.len();
        let now_ms = self
            .client
            .settings()
            .clock
            .wall_time()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
            .unwrap_or(0);
        let batch_partition =
            self.round_robin.fetch_add(1, Ordering::Relaxed) as usize % count.max(1);
        let mut by_partition: BTreeMap<i32, Vec<usize>> = BTreeMap::new();
        for (i, record) in records.iter().enumerate() {
            let partition = match (record.explicit_partition(), record.key_bytes()) {
                (Some(p), _) => {
                    if !state.partitions.contains_key(&p) {
                        return Err(KafkaError::UnknownPartition {
                            topic: topic.to_string(),
                            partition: p,
                        }
                        .into());
                    }
                    p
                }
                (None, Some(key)) => partition_for_key(key, count) as i32,
                (None, None) => batch_partition as i32,
            };
            by_partition.entry(partition).or_default().push(i);
        }
        let mut results: Vec<Option<Result<RecordMetadata, Arc<NetError>>>> =
            (0..records.len()).map(|_| None).collect();
        for (partition, indexes) in by_partition {
            let tp = TopicPartition::new(topic, partition);
            let chunk: Vec<(&Record, i64)> = indexes
                .iter()
                .map(|&i| (&records[i], records[i].timestamp().unwrap_or(now_ms)))
                .collect();
            match self.send_partition(&tp, &chunk).await {
                Ok(metas) => {
                    for (i, meta) in indexes.iter().zip(metas) {
                        results[*i] = Some(Ok(meta));
                    }
                }
                Err(error) => {
                    let error = Arc::new(error);
                    for i in &indexes {
                        results[*i] = Some(Err(Arc::clone(&error)));
                    }
                }
            }
        }
        Ok(results
            .into_iter()
            .map(|r| r.unwrap_or_else(|| Err(Arc::new(NetError::protocol("record not sent")))))
            .collect())
    }

    /// The producer id, obtained once (and again after a reset).
    async fn identity(&self) -> Result<Identity, NetError> {
        let mut guard = self.shared.identity.lock().await;
        if let Some(identity) = *guard {
            return Ok(identity);
        }
        let started = self.client.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let response = self
                .client
                .send_any(&InitProducerIdRequest {
                    transactional_id: None,
                    transaction_timeout_ms: i32::MAX,
                    producer_id: -1,
                    producer_epoch: -1,
                })
                .await?;
            let code = ErrorCode::from_code(response.error_code);
            if code.is_ok() {
                let identity = Identity {
                    producer_id: response.producer_id,
                    epoch: response.producer_epoch,
                };
                *guard = Some(identity);
                return Ok(identity);
            }
            if !code.is_retriable() && !code.coordinator_moved()
                || !self.client.may_retry(attempt, started)
            {
                return Err(KafkaError::broker(code, "obtain an idempotent producer id").into());
            }
            self.client.pause(attempt).await;
        }
    }

    /// Forget the producer id after the broker lost or fenced it, or after
    /// an outcome left the sequence numbers uncertain; the next send
    /// obtains a new one and every partition starts again at sequence 0.
    async fn reset_identity(&self, failed: Identity) {
        let mut guard = self.shared.identity.lock().await;
        if *guard == Some(failed) {
            *guard = None;
        }
    }

    fn sequence_slot(&self, tp: &TopicPartition) -> Arc<tokio::sync::Mutex<Sequence>> {
        let mut partitions = lock(&self.shared.partitions);
        Arc::clone(partitions.entry(tp.clone()).or_default())
    }

    async fn send_partition(
        &self,
        tp: &TopicPartition,
        records: &[(&Record, i64)],
    ) -> Result<Vec<RecordMetadata>, NetError> {
        let limit = self.options.max_batch_bytes;
        // Split into batches that fit the limit.
        let mut batches: Vec<&[(&Record, i64)]> = Vec::new();
        let mut start = 0;
        let mut size = 0;
        for (i, (record, _)) in records.iter().enumerate() {
            let estimate = estimated_record_size(record);
            if estimate > limit {
                return Err(KafkaError::RecordTooLarge {
                    size: estimate,
                    limit,
                }
                .into());
            }
            if size + estimate > limit && i > start {
                batches.push(&records[start..i]);
                start = i;
                size = 0;
            }
            size += estimate;
        }
        batches.push(&records[start..]);
        let slot = self.sequence_slot(tp);
        let mut sequence = slot.lock().await;
        let mut out = Vec::with_capacity(records.len());
        for batch in batches {
            out.extend(self.send_batch(tp, batch, &mut sequence).await?);
        }
        Ok(out)
    }

    async fn send_batch(
        &self,
        tp: &TopicPartition,
        records: &[(&Record, i64)],
        sequence: &mut Sequence,
    ) -> Result<Vec<RecordMetadata>, NetError> {
        let count = i32::try_from(records.len())
            .map_err(|_| KafkaError::invalid("too many records in one batch"))?;
        if sequence.in_doubt {
            // Continue under a new producer id, starting at sequence 0. The
            // identity and the flag are cleared only after the reset, so a
            // cancellation during it leaves both for the next send.
            if let Some(identity) = sequence.identity {
                self.reset_identity(identity).await;
            }
            sequence.identity = None;
            sequence.in_doubt = false;
        }
        let stamp = if self.options.idempotent {
            let identity = self.identity().await?;
            if sequence.identity != Some(identity) {
                sequence.identity = Some(identity);
                sequence.next = 0;
            }
            ProducerStamp {
                producer_id: identity.producer_id,
                producer_epoch: identity.epoch,
                base_sequence: sequence.next,
            }
        } else {
            ProducerStamp::NONE
        };
        let bytes =
            encode_batch(records, self.options.compression, stamp).map_err(KafkaError::invalid)?;
        if bytes.len() > self.options.max_batch_bytes {
            return Err(KafkaError::RecordTooLarge {
                size: bytes.len(),
                limit: self.options.max_batch_bytes,
            }
            .into());
        }
        let started = self.client.now();
        let mut attempt = 0;
        let mut maybe_written = false;
        // Until the outcome is known, the sequence number is in doubt (a
        // cancelled future leaves this set: see `Sequence::in_doubt`).
        sequence.in_doubt = self.options.idempotent;
        loop {
            attempt += 1;
            let outcome = self.attempt(tp, records, &bytes).await;
            let error = match outcome {
                Attempt::Done(metas) => {
                    if self.options.idempotent {
                        sequence.next = sequence.next.wrapping_add(count);
                    }
                    sequence.in_doubt = false;
                    return Ok(metas);
                }
                Attempt::Fatal(error) => {
                    let lost_identity = error
                        .as_kafka()
                        .and_then(KafkaError::error_code)
                        .is_some_and(|c| {
                            matches!(
                                c,
                                ErrorCode::OUT_OF_ORDER_SEQUENCE_NUMBER
                                    | ErrorCode::UNKNOWN_PRODUCER_ID
                                    | ErrorCode::INVALID_PRODUCER_EPOCH
                                    | ErrorCode::PRODUCER_FENCED
                            )
                        });
                    // After an earlier ambiguous attempt the broker may hold
                    // this sequence: never reuse it.
                    if (lost_identity || maybe_written)
                        && let Some(identity) = sequence.identity
                    {
                        self.reset_identity(identity).await;
                        sequence.identity = None;
                    }
                    sequence.in_doubt = false;
                    if maybe_written {
                        return Err(self.unknown(tp, &error));
                    }
                    return Err(error);
                }
                Attempt::Retry(error) => error,
                Attempt::Ambiguous(error) => {
                    maybe_written = true;
                    if !self.options.idempotent {
                        return Err(self.unknown(tp, &error));
                    }
                    error
                }
            };
            if !self.client.may_retry(attempt, started) {
                if maybe_written {
                    if let Some(identity) = sequence.identity {
                        // Whether the broker has this sequence is unknown:
                        // continue with a new producer id.
                        self.reset_identity(identity).await;
                        sequence.identity = None;
                    }
                    sequence.in_doubt = false;
                    return Err(self.unknown(tp, &error));
                }
                sequence.in_doubt = false;
                return Err(error);
            }
            self.client.pause(attempt).await;
        }
    }

    fn unknown(&self, tp: &TopicPartition, error: &NetError) -> NetError {
        KafkaError::OutcomeUnknown {
            topic: tp.topic().to_string(),
            partition: tp.partition(),
            reason: error.to_string(),
        }
        .into()
    }

    async fn attempt(
        &self,
        tp: &TopicPartition,
        records: &[(&Record, i64)],
        bytes: &[u8],
    ) -> Attempt {
        let (address, _) = match self.client.leader(tp).await {
            Ok(leader) => leader,
            Err(error) => return Attempt::Fatal(error),
        };
        let timeout = self.client.request_timeout();
        let request = ProduceRequest {
            transactional_id: None,
            acks: self.options.acks.wire(),
            timeout_ms: i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX),
            topics: vec![ProduceTopic {
                name: tp.topic().to_string(),
                partitions: vec![ProducePartition {
                    index: tp.partition(),
                    records: Some(bytes.to_vec()),
                }],
            }],
        };
        // The broker answers within its own timeout; allow for the network.
        let response = match self
            .client
            .send_to(&address, &request, timeout + timeout / 2)
            .await
        {
            Ok(response) => response,
            Err(failure) => {
                self.client.invalidate(tp.topic());
                return if failure.written {
                    Attempt::Ambiguous(failure.error)
                } else if failure.error.as_kafka().is_some() {
                    Attempt::Fatal(failure.error)
                } else {
                    Attempt::Retry(failure.error)
                };
            }
        };
        let Some(partition) = response
            .topics
            .iter()
            .filter(|t| t.name == tp.topic())
            .flat_map(|t| t.partitions.iter())
            .find(|p| p.index == tp.partition())
        else {
            return Attempt::Ambiguous(NetError::protocol(
                "the Produce response does not mention the partition",
            ));
        };
        let code = ErrorCode::from_code(partition.error_code);
        let context = format!("produce to {tp}");
        if code.is_ok() || code == ErrorCode::DUPLICATE_SEQUENCE_NUMBER {
            let known = code.is_ok() && partition.base_offset >= 0;
            return Attempt::Done(
                records
                    .iter()
                    .enumerate()
                    .map(|(i, (_, ts))| RecordMetadata {
                        topic: tp.topic().to_string(),
                        partition: tp.partition(),
                        offset: known.then(|| partition.base_offset + i as i64),
                        timestamp_ms: if partition.log_append_time_ms >= 0 {
                            partition.log_append_time_ms
                        } else {
                            *ts
                        },
                    })
                    .collect(),
            );
        }
        if code.invalidates_metadata() {
            self.client.invalidate(tp.topic());
        }
        let mut message = partition.error_message.clone();
        if let Some(first) = partition.record_errors.first() {
            let detail = format!(
                "record {} refused: {}",
                first.batch_index,
                first.message.as_deref().unwrap_or("no message")
            );
            message = Some(match message {
                Some(m) => format!("{m}; {detail}"),
                None => detail,
            });
        }
        let error: NetError = KafkaError::Broker {
            code,
            context,
            message,
        }
        .into();
        if code.produce_not_appended() {
            Attempt::Retry(error)
        } else if code.is_retriable() {
            Attempt::Ambiguous(error)
        } else {
            Attempt::Fatal(error)
        }
    }
}
