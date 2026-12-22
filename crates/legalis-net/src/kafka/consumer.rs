//! Fetching records, and the consumer of explicitly assigned partitions
//! with committed offsets.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::time::Duration;

use super::client::{IsolationLevel, KafkaClient, OffsetSpec, TopicPartition, check_group};
use super::error::{ErrorCode, KafkaError};
use super::options::BrokerAddress;
use super::protocol::fetch::{FetchPartition, FetchPartitionResponse, FetchRequest, FetchTopic};
use super::record::{ConsumerRecord, DecodeLimits, decode_batches};
use crate::error::NetError;

/// Fetch settings.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::kafka::FetchOptions;
///
/// let options = FetchOptions::new().max_wait(Duration::from_millis(100));
/// assert_eq!(options.max_wait_value(), Duration::from_millis(100));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct FetchOptions {
    max_wait: Duration,
    min_bytes: i32,
    max_bytes: i32,
    partition_max_bytes: i32,
    isolation: IsolationLevel,
    max_decompressed_bytes: usize,
    max_records_per_batch: usize,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl FetchOptions {
    /// Wait up to 500 ms for at least one byte; at most 50 MiB per
    /// response and 1 MiB per partition (a larger first batch is still
    /// returned whole, as the broker does since Kafka 0.10.1);
    /// [`IsolationLevel::ReadCommitted`]; a batch may decompress to at most
    /// 64 MiB and hold at most 1,000,000 records.
    pub fn new() -> Self {
        Self {
            max_wait: Duration::from_millis(500),
            min_bytes: 1,
            max_bytes: 50 * 1024 * 1024,
            partition_max_bytes: 1024 * 1024,
            isolation: IsolationLevel::ReadCommitted,
            max_decompressed_bytes: 64 * 1024 * 1024,
            max_records_per_batch: 1_000_000,
        }
    }

    /// How long the broker may wait for `min_bytes` (default 500 ms).
    pub fn max_wait(mut self, wait: Duration) -> Self {
        self.max_wait = wait.min(Duration::from_secs(300));
        self
    }

    /// Bytes the broker waits for before answering (default 1).
    pub fn min_bytes(mut self, bytes: i32) -> Self {
        self.min_bytes = bytes.max(0);
        self
    }

    /// Upper bound on a response (default 50 MiB); also bounded by the
    /// client's `max_response_bytes`.
    pub fn max_bytes(mut self, bytes: i32) -> Self {
        self.max_bytes = bytes.max(1024);
        self
    }

    /// Upper bound per partition (default 1 MiB).
    pub fn partition_max_bytes(mut self, bytes: i32) -> Self {
        self.partition_max_bytes = bytes.max(1024);
        self
    }

    /// The isolation level (default read committed).
    pub fn isolation(mut self, isolation: IsolationLevel) -> Self {
        self.isolation = isolation;
        self
    }

    /// Upper bound on what one compressed batch may expand to (default
    /// 64 MiB); a larger batch is reported as corrupt.
    pub fn max_decompressed_bytes(mut self, bytes: usize) -> Self {
        self.max_decompressed_bytes = bytes.max(1024);
        self
    }

    /// The broker wait.
    pub fn max_wait_value(&self) -> Duration {
        self.max_wait
    }

    /// The isolation level.
    pub fn isolation_value(&self) -> IsolationLevel {
        self.isolation
    }

    fn limits(&self) -> DecodeLimits {
        DecodeLimits {
            max_batch_bytes: self.max_decompressed_bytes,
            max_records: self.max_records_per_batch,
        }
    }
}

/// The records fetched from one partition and its offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedPartition {
    partition: TopicPartition,
    records: Vec<ConsumerRecord>,
    high_watermark: i64,
    last_stable_offset: i64,
    log_start_offset: i64,
    next_offset: i64,
}

impl FetchedPartition {
    /// The partition.
    pub fn topic_partition(&self) -> &TopicPartition {
        &self.partition
    }

    /// The records, in offset order (control records and records of
    /// aborted transactions removed).
    pub fn records(&self) -> &[ConsumerRecord] {
        &self.records
    }

    /// Take the records.
    pub fn into_records(self) -> Vec<ConsumerRecord> {
        self.records
    }

    /// The partition's high watermark.
    pub fn high_watermark(&self) -> i64 {
        self.high_watermark
    }

    /// The last stable offset (-1 if the broker did not report one).
    pub fn last_stable_offset(&self) -> i64 {
        self.last_stable_offset
    }

    /// The first offset still in the log.
    pub fn log_start_offset(&self) -> i64 {
        self.log_start_offset
    }

    /// The offset to fetch next: after the last batch returned (which may
    /// be past the last record when control batches or aborted records
    /// were skipped), or the requested offset when nothing was returned.
    pub fn next_offset(&self) -> i64 {
        self.next_offset
    }
}

/// Turn one partition of a fetch response into records.
pub(crate) fn decode_partition(
    tp: &TopicPartition,
    fetch_offset: i64,
    response: &FetchPartitionResponse,
    options: &FetchOptions,
) -> Result<FetchedPartition, NetError> {
    let code = ErrorCode::from_code(response.error_code);
    if !code.is_ok() {
        return Err(
            KafkaError::broker(code, format!("fetch {tp} at offset {fetch_offset}")).into(),
        );
    }
    let data = response.records.as_deref().unwrap_or_default();
    let (batches, needed) = decode_batches(data, options.limits()).map_err(|e| {
        if e.unsupported {
            KafkaError::unsupported(format!("{} in {tp} at offset {}", e.reason, e.offset))
        } else {
            KafkaError::CorruptBatch {
                topic: tp.topic().to_string(),
                partition: tp.partition(),
                offset: e.offset,
                reason: e.reason,
            }
        }
    })?;
    if let Some(needed) = needed {
        return Err(KafkaError::RecordTooLarge {
            size: needed,
            limit: usize::try_from(options.partition_max_bytes).unwrap_or(0),
        }
        .into());
    }
    let mut aborted: Vec<(i64, i64)> = response
        .aborted_transactions
        .iter()
        .flatten()
        .map(|a| (a.first_offset, a.producer_id))
        .collect();
    aborted.sort_unstable();
    let mut pending_aborts = aborted.into_iter().peekable();
    let mut aborting: BTreeSet<i64> = BTreeSet::new();
    let read_committed = options.isolation == IsolationLevel::ReadCommitted;
    let mut records = Vec::new();
    let mut next_offset = fetch_offset;
    for batch in batches {
        if batch.last_offset < fetch_offset {
            continue;
        }
        next_offset = next_offset.max(batch.last_offset.saturating_add(1));
        if read_committed {
            while let Some(&(first, producer)) = pending_aborts.peek() {
                if first > batch.last_offset {
                    break;
                }
                aborting.insert(producer);
                pending_aborts.next();
            }
        }
        if batch.is_control {
            if batch.control_commit().is_some() {
                aborting.remove(&batch.producer_id);
            }
            continue;
        }
        if read_committed && batch.is_transactional && aborting.contains(&batch.producer_id) {
            continue;
        }
        for record in batch.records {
            if record.offset < fetch_offset {
                continue;
            }
            records.push(ConsumerRecord {
                topic: tp.topic().to_string(),
                partition: tp.partition(),
                offset: record.offset,
                timestamp_ms: record.timestamp_ms,
                timestamp_type: batch.timestamp_type,
                key: record.key,
                value: record.value,
                headers: record.headers,
            });
        }
    }
    Ok(FetchedPartition {
        partition: tp.clone(),
        records,
        high_watermark: response.high_watermark,
        last_stable_offset: response.last_stable_offset,
        log_start_offset: response.log_start_offset,
        next_offset,
    })
}

impl KafkaClient {
    /// Fetch from several partitions led by `address` in one request.
    pub(crate) async fn fetch_from(
        &self,
        address: &BrokerAddress,
        partitions: &[(TopicPartition, i64, i32)],
        options: &FetchOptions,
    ) -> Result<Vec<(TopicPartition, Result<FetchedPartition, NetError>)>, NetError> {
        let mut topics: BTreeMap<&str, Vec<FetchPartition>> = BTreeMap::new();
        for (tp, offset, epoch) in partitions {
            topics.entry(tp.topic()).or_default().push(FetchPartition {
                partition: tp.partition(),
                current_leader_epoch: *epoch,
                fetch_offset: *offset,
                partition_max_bytes: options.partition_max_bytes,
            });
        }
        let max_bytes = options
            .max_bytes
            .min(i32::try_from(self.settings().max_response_bytes).unwrap_or(i32::MAX));
        let request = FetchRequest {
            max_wait_ms: i32::try_from(options.max_wait.as_millis()).unwrap_or(i32::MAX),
            min_bytes: options.min_bytes,
            max_bytes,
            isolation_level: options.isolation.wire(),
            topics: topics
                .into_iter()
                .map(|(topic, partitions)| FetchTopic {
                    topic: topic.to_string(),
                    partitions,
                })
                .collect(),
        };
        let response = self
            .send_to(address, &request, self.request_timeout() + options.max_wait)
            .await?;
        let top = ErrorCode::from_code(response.error_code);
        if !top.is_ok() {
            return Err(KafkaError::broker(top, "fetch").into());
        }
        let mut out = Vec::with_capacity(partitions.len());
        for (tp, offset, _) in partitions {
            let partition = response
                .topics
                .iter()
                .filter(|t| t.topic == tp.topic())
                .flat_map(|t| t.partitions.iter())
                .find(|p| p.partition == tp.partition());
            let result = match partition {
                Some(p) => decode_partition(tp, *offset, p, options),
                None => Err(NetError::protocol(format!(
                    "the Fetch response does not mention {tp}"
                ))),
            };
            out.push((tp.clone(), result));
        }
        Ok(out)
    }

    /// Fetch records of `tp` starting at `offset`.
    ///
    /// # Errors
    ///
    /// [`KafkaError::Broker`] with `OFFSET_OUT_OF_RANGE` when `offset` is
    /// outside the log; [`KafkaError::CorruptBatch`] for a batch that fails
    /// its CRC-32C or cannot be decompressed; [`KafkaError::Unsupported`]
    /// for message format v0 / v1; [`KafkaError::RecordTooLarge`] when the
    /// first batch does not fit the response limits.
    pub async fn fetch(
        &self,
        tp: &TopicPartition,
        offset: i64,
        options: &FetchOptions,
    ) -> Result<FetchedPartition, NetError> {
        self.check_open()?;
        let started = self.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let (address, epoch) = self.leader(tp).await?;
            let error = match self
                .fetch_from(&address, &[(tp.clone(), offset, epoch)], options)
                .await
            {
                Ok(mut results) => match results.pop() {
                    Some((_, Ok(fetched))) => return Ok(fetched),
                    Some((_, Err(error))) => error,
                    None => NetError::protocol("an empty fetch result"),
                },
                Err(error) => error,
            };
            let code = error.as_kafka().and_then(KafkaError::error_code);
            let retriable = match code {
                Some(code) => code.is_retriable(),
                None => error.as_kafka().is_none(),
            };
            if code.is_none_or(ErrorCode::invalidates_metadata) {
                self.invalidate(tp.topic());
            }
            if !retriable || !self.may_retry(attempt, started) {
                return Err(error);
            }
            self.pause(attempt).await;
        }
    }
}

/// Where a consumer starts reading a partition that has no position yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum StartOffset {
    /// The earliest offset still in the log.
    Earliest,
    /// The end of the log: only records produced from now on.
    Latest,
    /// The group's committed offset, or `Earliest` when there is none
    /// (the default; equivalent to `Earliest` without a group).
    #[default]
    CommittedOrEarliest,
    /// The group's committed offset, or `Latest` when there is none.
    CommittedOrLatest,
}

/// Consumer settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct ConsumerOptions {
    group_id: Option<String>,
    start: StartOffset,
    reset_on_out_of_range: bool,
    fetch: FetchOptions,
}

impl ConsumerOptions {
    /// No group, start at the earliest offset, fail on an out-of-range
    /// position, default fetch options.
    pub fn new() -> Self {
        Self::default()
    }

    /// The group whose committed offsets are read and written. The
    /// consumer commits as a non-member, which the broker accepts only
    /// while the group has no active members (for shared consumption use
    /// [`super::GroupConsumer`]).
    pub fn group_id(mut self, group: impl Into<String>) -> Self {
        self.group_id = Some(group.into());
        self
    }

    /// Where reading starts.
    pub fn start(mut self, start: StartOffset) -> Self {
        self.start = start;
        self
    }

    /// When the position is no longer in the log (`OFFSET_OUT_OF_RANGE`,
    /// e.g. after retention removed it), move to the earliest offset
    /// (`true`) or report the error (`false`, the default).
    pub fn reset_on_out_of_range(mut self, reset: bool) -> Self {
        self.reset_on_out_of_range = reset;
        self
    }

    /// Fetch settings.
    pub fn fetch(mut self, fetch: FetchOptions) -> Self {
        self.fetch = fetch;
        self
    }
}

/// A partition to fetch: where, and its leader epoch.
type FetchTarget = (TopicPartition, i64, i32);

/// Positions of assigned partitions, and the fetch loop shared by both
/// consumers.
#[derive(Debug, Default)]
pub(crate) struct Positions {
    pub(crate) offsets: BTreeMap<TopicPartition, i64>,
    /// Consecutive polls that met a retriable failure, and when the first
    /// of them started: judged against the client's retry policy.
    failures: u32,
    failing_since: Option<std::time::Instant>,
}

impl Positions {
    /// Resolve the starting offsets of `partitions` that have none.
    pub(crate) async fn resolve(
        &mut self,
        client: &KafkaClient,
        group: Option<&str>,
        start: StartOffset,
        partitions: &[TopicPartition],
        isolation: IsolationLevel,
    ) -> Result<(), NetError> {
        let missing: Vec<TopicPartition> = partitions
            .iter()
            .filter(|tp| !self.offsets.contains_key(tp))
            .cloned()
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let committed = match (group, start) {
            (Some(group), StartOffset::CommittedOrEarliest | StartOffset::CommittedOrLatest) => {
                client.committed_offsets(group, &missing).await?
            }
            _ => HashMap::new(),
        };
        for tp in missing {
            let offset = match committed.get(&tp).copied().flatten() {
                Some(offset) => offset,
                None => {
                    let spec = match start {
                        StartOffset::Latest | StartOffset::CommittedOrLatest => OffsetSpec::Latest,
                        _ => OffsetSpec::Earliest,
                    };
                    client.list_offset(&tp, spec, isolation).await?
                }
            };
            self.offsets.insert(tp, offset);
        }
        Ok(())
    }

    /// One fetch round over every position, grouped by leader.
    pub(crate) async fn poll(
        &mut self,
        client: &KafkaClient,
        options: &FetchOptions,
        reset_on_out_of_range: bool,
    ) -> Result<Vec<ConsumerRecord>, NetError> {
        client.check_open()?;
        let mut by_leader: BTreeMap<(String, u16), Vec<FetchTarget>> = BTreeMap::new();
        let mut addresses = HashMap::new();
        for (tp, offset) in &self.offsets {
            let (address, epoch) = client.leader(tp).await?;
            let key = (address.host.clone(), address.port);
            addresses.insert(key.clone(), address);
            by_leader
                .entry(key)
                .or_default()
                .push((tp.clone(), *offset, epoch));
        }
        let mut records = Vec::new();
        let mut first = true;
        let mut failure: Option<NetError> = None;
        for (key, partitions) in by_leader {
            let Some(address) = addresses.get(&key) else {
                continue;
            };
            // Only the first leader may hold the request open; the others
            // answer with what they have.
            let mut opts = options.clone();
            if !first || !records.is_empty() {
                opts.max_wait = Duration::ZERO;
            }
            first = false;
            let results = match client.fetch_from(address, &partitions, &opts).await {
                Ok(results) => results,
                Err(error) => {
                    for (tp, _, _) in &partitions {
                        client.invalidate(tp.topic());
                    }
                    if error.as_kafka().is_some() {
                        return Err(error);
                    }
                    // A lost connection: the next poll tries again, as
                    // long as the retry policy allows.
                    tracing::debug!(error = %error, "Kafka fetch failed; retrying on the next poll");
                    failure = Some(error);
                    continue;
                }
            };
            for (tp, result) in results {
                match result {
                    Ok(fetched) => {
                        self.offsets.insert(tp, fetched.next_offset);
                        records.extend(fetched.records);
                    }
                    Err(error) => {
                        let code = error.as_kafka().and_then(KafkaError::error_code);
                        if code == Some(ErrorCode::OFFSET_OUT_OF_RANGE) && reset_on_out_of_range {
                            let earliest = client
                                .list_offset(&tp, OffsetSpec::Earliest, options.isolation)
                                .await?;
                            self.offsets.insert(tp, earliest);
                        } else if code.is_some_and(|c| c.is_retriable()) {
                            client.invalidate(tp.topic());
                            failure = Some(error);
                        } else {
                            return Err(error);
                        }
                    }
                }
            }
        }
        let Some(error) = failure else {
            self.failures = 0;
            self.failing_since = None;
            return Ok(records);
        };
        self.failures = self.failures.saturating_add(1);
        let since = *self.failing_since.get_or_insert_with(|| client.now());
        if !records.is_empty() {
            // Return what was read; a persisting failure surfaces on a
            // later poll (positions of the failed partitions are kept).
            return Ok(records);
        }
        if !client.may_retry(self.failures, since) {
            self.failures = 0;
            self.failing_since = None;
            return Err(error);
        }
        client.pause(self.failures).await;
        Ok(records)
    }
}

/// A consumer of explicitly assigned partitions, with optional committed
/// offsets in a consumer group.
///
/// Records are delivered at least once when the application commits only
/// what it has processed: [`Self::commit`] stores the current positions
/// (the offset after the last record returned), [`Self::commit_offsets`]
/// stores chosen ones.
pub struct KafkaConsumer {
    client: KafkaClient,
    options: ConsumerOptions,
    positions: Positions,
}

impl fmt::Debug for KafkaConsumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KafkaConsumer")
            .field("group", &self.options.group_id)
            .field("positions", &self.positions.offsets)
            .finish_non_exhaustive()
    }
}

impl KafkaClient {
    /// A consumer of explicitly assigned partitions.
    ///
    /// # Errors
    ///
    /// [`KafkaError::InvalidRequest`] for an invalid group id.
    pub fn consumer(&self, options: ConsumerOptions) -> Result<KafkaConsumer, NetError> {
        if let Some(group) = &options.group_id {
            check_group(group)?;
        }
        Ok(KafkaConsumer {
            client: self.clone(),
            options,
            positions: Positions::default(),
        })
    }
}

impl KafkaConsumer {
    /// Read these partitions (in addition to those already assigned),
    /// starting as [`ConsumerOptions::start`] says.
    ///
    /// # Errors
    ///
    /// [`KafkaError::UnknownPartition`], or errors looking up committed or
    /// earliest / latest offsets.
    pub async fn assign(&mut self, partitions: &[TopicPartition]) -> Result<(), NetError> {
        for tp in partitions {
            let known = self.client.partitions(tp.topic()).await?;
            if !known.iter().any(|p| p.partition == tp.partition()) {
                return Err(KafkaError::UnknownPartition {
                    topic: tp.topic().to_string(),
                    partition: tp.partition(),
                }
                .into());
            }
        }
        self.positions
            .resolve(
                &self.client,
                self.options.group_id.as_deref(),
                self.options.start,
                partitions,
                self.options.fetch.isolation,
            )
            .await
    }

    /// Stop reading these partitions.
    pub fn unassign(&mut self, partitions: &[TopicPartition]) {
        for tp in partitions {
            self.positions.offsets.remove(tp);
        }
    }

    /// The assigned partitions.
    pub fn assignment(&self) -> Vec<TopicPartition> {
        self.positions.offsets.keys().cloned().collect()
    }

    /// The offset of the next record to be returned for `tp`.
    pub fn position(&self, tp: &TopicPartition) -> Option<i64> {
        self.positions.offsets.get(tp).copied()
    }

    /// Move the position of an assigned partition (for example back to a
    /// record whose processing failed).
    ///
    /// # Errors
    ///
    /// [`KafkaError::NotAssigned`], or [`KafkaError::InvalidRequest`] for a
    /// negative offset.
    pub fn seek(&mut self, tp: &TopicPartition, offset: i64) -> Result<(), NetError> {
        if offset < 0 {
            return Err(KafkaError::invalid("a negative offset").into());
        }
        match self.positions.offsets.get_mut(tp) {
            Some(position) => {
                *position = offset;
                Ok(())
            }
            None => Err(KafkaError::NotAssigned {
                topic: tp.topic().to_string(),
                partition: tp.partition(),
            }
            .into()),
        }
    }

    /// Fetch the next records of every assigned partition (waiting up to
    /// the fetch `max_wait` when there are none) and advance the
    /// positions past them.
    ///
    /// # Errors
    ///
    /// As [`KafkaClient::fetch`]; an out-of-range position is reset or
    /// reported as [`ConsumerOptions::reset_on_out_of_range`] says. A lost
    /// connection or a retriable error code (`NOT_LEADER_OR_FOLLOWER`, ...)
    /// makes the poll pause and return what it has (possibly nothing); when
    /// such failures persist across polls beyond the client's retry policy,
    /// the last one is returned. Positions are kept, so a later poll
    /// resumes where reading stopped.
    pub async fn poll(&mut self) -> Result<Vec<ConsumerRecord>, NetError> {
        if self.positions.offsets.is_empty() {
            return Err(KafkaError::invalid("no partitions are assigned").into());
        }
        self.positions
            .poll(
                &self.client,
                &self.options.fetch,
                self.options.reset_on_out_of_range,
            )
            .await
    }

    /// Commit the current positions of every assigned partition.
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a group id; as
    /// [`KafkaClient::commit_offsets`].
    pub async fn commit(&self) -> Result<(), NetError> {
        let offsets: Vec<(TopicPartition, i64)> = self
            .positions
            .offsets
            .iter()
            .map(|(tp, o)| (tp.clone(), *o))
            .collect();
        self.commit_offsets(&offsets).await
    }

    /// Commit chosen offsets (each the offset of the next record to read).
    ///
    /// # Errors
    ///
    /// [`NetError::NotConfigured`] without a group id; as
    /// [`KafkaClient::commit_offsets`].
    pub async fn commit_offsets(&self, offsets: &[(TopicPartition, i64)]) -> Result<(), NetError> {
        let Some(group) = &self.options.group_id else {
            return Err(NetError::not_configured("Kafka consumer group id"));
        };
        self.client.commit_offsets(group, offsets).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kafka::checksum::crc32c;
    use crate::kafka::compression::Compression;
    use crate::kafka::protocol::fetch::AbortedTransaction;
    use crate::kafka::record::{ProducerStamp, Record, encode_batch, set_base_offset};

    /// Encode a batch at `base`, optionally transactional or a control
    /// marker (commit or abort), with the CRC recomputed.
    fn batch(
        base: i64,
        records: &[Record],
        producer_id: i64,
        transactional: bool,
        control: Option<bool>,
    ) -> Result<Vec<u8>, String> {
        let stamped: Vec<(&Record, i64)> = records.iter().map(|r| (r, 1_000)).collect();
        let stamp = ProducerStamp {
            producer_id,
            producer_epoch: 0,
            base_sequence: 0,
        };
        let mut bytes = encode_batch(&stamped, Compression::None, stamp)?;
        set_base_offset(&mut bytes, base);
        let mut attributes = i16::from_be_bytes([bytes[21], bytes[22]]);
        if transactional {
            attributes |= 0x10;
        }
        if control.is_some() {
            attributes |= 0x20;
        }
        bytes[21..23].copy_from_slice(&attributes.to_be_bytes());
        let crc = crc32c(&bytes[21..]);
        bytes[17..21].copy_from_slice(&crc.to_be_bytes());
        Ok(bytes)
    }

    fn marker(commit: bool) -> Record {
        // Control record key: version 0, type 0 (abort) or 1 (commit);
        // value: version 0, coordinator epoch.
        Record::new(vec![0, 0, 0, 0, 0, 0]).key(vec![0, 0, 0, u8::from(commit)])
    }

    fn values(fetched: &FetchedPartition) -> Vec<&[u8]> {
        fetched
            .records()
            .iter()
            .filter_map(ConsumerRecord::value)
            .collect()
    }

    #[test]
    fn read_committed_drops_aborted_transactions_and_markers() -> Result<(), String> {
        let tp = TopicPartition::new("t", 0);
        let mut data = Vec::new();
        // Offsets 0-1: producer 7, aborted. 2: its abort marker.
        data.extend(batch(
            0,
            &[Record::new(b"a0".to_vec()), Record::new(b"a1".to_vec())],
            7,
            true,
            None,
        )?);
        data.extend(batch(2, &[marker(false)], 7, true, Some(false))?);
        // 3: a plain record. 4: producer 8, committed. 5: its commit marker.
        data.extend(batch(
            3,
            &[Record::new(b"plain".to_vec())],
            -1,
            false,
            None,
        )?);
        data.extend(batch(4, &[Record::new(b"c4".to_vec())], 8, true, None)?);
        data.extend(batch(5, &[marker(true)], 8, true, Some(true))?);
        let response = FetchPartitionResponse {
            partition: 0,
            error_code: 0,
            high_watermark: 6,
            last_stable_offset: 6,
            log_start_offset: 0,
            aborted_transactions: Some(vec![AbortedTransaction {
                producer_id: 7,
                first_offset: 0,
            }]),
            preferred_read_replica: -1,
            records: Some(data.clone()),
        };
        let committed =
            decode_partition(&tp, 0, &response, &FetchOptions::new()).map_err(|e| e.to_string())?;
        assert_eq!(values(&committed), vec![&b"plain"[..], b"c4"]);
        assert_eq!(committed.next_offset(), 6);

        let uncommitted = decode_partition(
            &tp,
            1,
            &response,
            &FetchOptions::new().isolation(IsolationLevel::ReadUncommitted),
        )
        .map_err(|e| e.to_string())?;
        // Records before the fetch offset are skipped; markers never
        // surface.
        assert_eq!(values(&uncommitted), vec![&b"a1"[..], b"plain", b"c4"]);

        // A truncated last batch is dropped, not reported as corrupt.
        let mut truncated = response.clone();
        let mut cut = data;
        cut.truncate(cut.len() - 3);
        truncated.records = Some(cut);
        let partial = decode_partition(&tp, 0, &truncated, &FetchOptions::new())
            .map_err(|e| e.to_string())?;
        assert_eq!(values(&partial), vec![&b"plain"[..], b"c4"]);
        assert_eq!(partial.next_offset(), 5);
        Ok(())
    }

    #[test]
    fn corrupt_and_old_format_batches_are_typed_errors() -> Result<(), String> {
        let tp = TopicPartition::new("t", 0);
        let mut bytes = batch(0, &[Record::new(b"x".to_vec())], -1, false, None)?;
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        let mut response = FetchPartitionResponse {
            partition: 0,
            error_code: 0,
            high_watermark: 1,
            last_stable_offset: 1,
            log_start_offset: 0,
            aborted_transactions: None,
            preferred_read_replica: -1,
            records: Some(bytes.clone()),
        };
        let err = decode_partition(&tp, 0, &response, &FetchOptions::new())
            .err()
            .ok_or("a corrupt batch was accepted")?;
        assert!(
            matches!(err.as_kafka(), Some(KafkaError::CorruptBatch { .. })),
            "{err:?}"
        );
        bytes[last] ^= 1;
        bytes[16] = 1; // magic 1
        response.records = Some(bytes);
        let err = decode_partition(&tp, 0, &response, &FetchOptions::new())
            .err()
            .ok_or("a magic-1 batch was accepted")?;
        assert!(
            matches!(err.as_kafka(), Some(KafkaError::Unsupported { .. })),
            "{err:?}"
        );
        Ok(())
    }
}
