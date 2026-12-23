//! A consumer-group member (the classic group protocol with the `range`
//! assignor): join, assignment, heartbeats in the background, committed
//! offsets, leaving.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use super::client::{KafkaClient, TopicPartition, check_group, check_topic};
use super::consumer::{FetchOptions, Positions, StartOffset};
use super::error::{ErrorCode, KafkaError};
use super::protocol::group::{
    Assignment, HeartbeatRequest, JoinGroupRequest, LeaveGroupRequest, Subscription,
    SyncGroupRequest,
};
use super::record::ConsumerRecord;
use crate::error::NetError;

/// The protocol type of consumer groups.
const PROTOCOL_TYPE: &str = "consumer";
/// The assignor this client implements.
const RANGE: &str = "range";

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Consumer-group settings.
///
/// ```
/// use std::time::Duration;
/// use legalis_net::kafka::GroupOptions;
///
/// let options = GroupOptions::new("statute-indexer").session_timeout(Duration::from_secs(30));
/// assert_eq!(options.group_id(), "statute-indexer");
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GroupOptions {
    group_id: String,
    session_timeout: Duration,
    rebalance_timeout: Duration,
    heartbeat_interval: Duration,
    start: StartOffset,
    reset_on_out_of_range: bool,
    fetch: FetchOptions,
}

impl GroupOptions {
    /// Session timeout 45 s, rebalance timeout (and longest pause between
    /// polls) 300 s, heartbeat every 3 s, committed offsets or the
    /// earliest offset, default fetch options.
    pub fn new(group_id: impl Into<String>) -> Self {
        Self {
            group_id: group_id.into(),
            session_timeout: Duration::from_secs(45),
            rebalance_timeout: Duration::from_secs(300),
            heartbeat_interval: Duration::from_secs(3),
            start: StartOffset::CommittedOrEarliest,
            reset_on_out_of_range: false,
            fetch: FetchOptions::new(),
        }
    }

    /// How long the coordinator keeps the member without heartbeats
    /// (must lie within the broker's `group.min/max.session.timeout.ms`).
    pub fn session_timeout(mut self, timeout: Duration) -> Self {
        self.session_timeout = timeout;
        self
    }

    /// How long a rebalance may take, and the longest pause between two
    /// [`GroupConsumer::poll`] calls: when it is exceeded the member
    /// leaves the group, so its partitions go to a member that makes
    /// progress.
    pub fn rebalance_timeout(mut self, timeout: Duration) -> Self {
        self.rebalance_timeout = timeout;
        self
    }

    /// How often heartbeats are sent (should be at most a third of the
    /// session timeout).
    pub fn heartbeat_interval(mut self, interval: Duration) -> Self {
        self.heartbeat_interval = interval.max(Duration::from_millis(10));
        self
    }

    /// Where a newly assigned partition without a committed offset starts.
    pub fn start(mut self, start: StartOffset) -> Self {
        self.start = start;
        self
    }

    /// Move to the earliest offset when a position is no longer in the log
    /// (default: report the error).
    pub fn reset_on_out_of_range(mut self, reset: bool) -> Self {
        self.reset_on_out_of_range = reset;
        self
    }

    /// Fetch settings.
    pub fn fetch(mut self, fetch: FetchOptions) -> Self {
        self.fetch = fetch;
        self
    }

    /// The group id.
    pub fn group_id(&self) -> &str {
        &self.group_id
    }
}

#[derive(Debug, Default)]
struct Member {
    member_id: String,
    /// -1 while not in a generation.
    generation: i32,
    rebalance_needed: bool,
    /// Set by the heartbeat task when the member left because poll was not
    /// called in time.
    left: Option<String>,
    last_poll: Option<Instant>,
}

/// A member of a consumer group. Partitions of the subscribed topics are
/// shared among the members by the `range` assignor; each partition is read
/// by one member at a time.
///
/// Delivery is at least once: after every rebalance a member starts each
/// assigned partition at the group's committed offset, so records returned
/// but not committed before a rebalance are returned again (to this member
/// or another). Commit what has been processed with [`Self::commit`] or
/// [`Self::commit_offsets`].
///
/// Heartbeats run on a background task while the consumer exists. Call
/// [`Self::close`] to leave the group at once; dropping the consumer stops
/// the heartbeats and the coordinator removes the member after the session
/// timeout.
pub struct GroupConsumer {
    client: KafkaClient,
    options: GroupOptions,
    topics: Vec<String>,
    member: Arc<Mutex<Member>>,
    positions: Positions,
    heartbeat: Option<tokio::task::JoinHandle<()>>,
}

impl fmt::Debug for GroupConsumer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let member = lock(&self.member);
        f.debug_struct("GroupConsumer")
            .field("group", &self.options.group_id)
            .field("member_id", &member.member_id)
            .field("generation", &member.generation)
            .field(
                "assignment",
                &self.positions.offsets.keys().collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl Drop for GroupConsumer {
    fn drop(&mut self) {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
        }
    }
}

impl KafkaClient {
    /// Join `options.group_id` subscribed to `topics` and wait for the
    /// first assignment.
    ///
    /// # Errors
    ///
    /// [`KafkaError::InvalidRequest`] for an invalid group or topic name;
    /// [`KafkaError::Broker`] when the coordinator refuses the member
    /// (`INVALID_SESSION_TIMEOUT`, `GROUP_AUTHORIZATION_FAILED`,
    /// `INCONSISTENT_GROUP_PROTOCOL`, ...);
    /// [`NetError::Timeout`] (scope `Operation`) when no group coordinator
    /// is ready within [`super::KafkaTimeouts::coordinator`].
    pub async fn group_consumer(
        &self,
        options: GroupOptions,
        topics: &[&str],
    ) -> Result<GroupConsumer, NetError> {
        check_group(&options.group_id)?;
        if topics.is_empty() {
            return Err(KafkaError::invalid("a group consumer needs at least one topic").into());
        }
        for topic in topics {
            check_topic(topic)?;
        }
        let mut consumer = GroupConsumer {
            client: self.clone(),
            options,
            topics: topics.iter().map(|t| (*t).to_string()).collect(),
            member: Arc::new(Mutex::new(Member {
                generation: -1,
                ..Member::default()
            })),
            positions: Positions::default(),
            heartbeat: None,
        };
        consumer.join().await?;
        consumer.start_heartbeat();
        Ok(consumer)
    }
}

/// The `range` assignor (as in the Java client): for each topic, the
/// members subscribed to it in member-id order get consecutive ranges of
/// partitions, the first `partitions % members` one partition more.
pub(crate) fn range_assign(
    subscriptions: &BTreeMap<String, Vec<String>>,
    partition_counts: &BTreeMap<String, i32>,
) -> BTreeMap<String, Vec<(String, Vec<i32>)>> {
    let mut out: BTreeMap<String, Vec<(String, Vec<i32>)>> = subscriptions
        .keys()
        .map(|m| (m.clone(), Vec::new()))
        .collect();
    let topics: BTreeSet<&String> = subscriptions.values().flatten().collect();
    for topic in topics {
        let Some(&count) = partition_counts.get(topic) else {
            continue;
        };
        let members: Vec<&String> = subscriptions
            .iter()
            .filter(|(_, topics)| topics.contains(topic))
            .map(|(m, _)| m)
            .collect();
        if members.is_empty() || count <= 0 {
            continue;
        }
        let n = members.len() as i32;
        let per = count / n;
        let extra = count % n;
        for (i, member) in members.iter().enumerate() {
            let i = i as i32;
            let start = per * i + i.min(extra);
            let len = per + i32::from(i < extra);
            if len == 0 {
                continue;
            }
            if let Some(list) = out.get_mut(*member) {
                list.push((topic.clone(), (start..start + len).collect()));
            }
        }
    }
    out
}

impl GroupConsumer {
    /// The group id.
    pub fn group_id(&self) -> &str {
        &self.options.group_id
    }

    /// The member id the coordinator assigned.
    pub fn member_id(&self) -> String {
        lock(&self.member).member_id.clone()
    }

    /// The current generation (-1 while rejoining).
    pub fn generation(&self) -> i32 {
        lock(&self.member).generation
    }

    /// The partitions currently assigned to this member.
    pub fn assignment(&self) -> Vec<TopicPartition> {
        self.positions.offsets.keys().cloned().collect()
    }

    /// The offset of the next record to be returned for `tp`.
    pub fn position(&self, tp: &TopicPartition) -> Option<i64> {
        self.positions.offsets.get(tp).copied()
    }

    /// Move the position of an assigned partition.
    ///
    /// # Errors
    ///
    /// [`KafkaError::NotAssigned`] or [`KafkaError::InvalidRequest`].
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

    fn start_heartbeat(&mut self) {
        let client = self.client.clone();
        let member = Arc::clone(&self.member);
        let group = self.options.group_id.clone();
        let interval = self.options.heartbeat_interval;
        let max_poll = self.options.rebalance_timeout;
        let task = tokio::spawn(async move {
            loop {
                client.settings().clock.sleep(interval).await;
                if client.is_closed() {
                    return;
                }
                let (member_id, generation, stale) = {
                    let m = lock(&member);
                    let stale = m
                        .last_poll
                        .is_some_and(|t| client.now().saturating_duration_since(t) > max_poll);
                    (m.member_id.clone(), m.generation, stale)
                };
                if generation < 0 || member_id.is_empty() {
                    continue;
                }
                if stale {
                    let _ = client
                        .send_to_coordinator(
                            &group,
                            &LeaveGroupRequest {
                                group_id: group.clone(),
                                member_id: member_id.clone(),
                                reason: Some("poll interval exceeded".to_string()),
                            },
                            client.request_timeout(),
                            |r| ErrorCode::from_code(r.error_code),
                        )
                        .await;
                    let mut m = lock(&member);
                    m.left = Some(format!(
                        "poll() was not called within the rebalance timeout of {max_poll:?}"
                    ));
                    m.generation = -1;
                    m.member_id.clear();
                    m.rebalance_needed = true;
                    continue;
                }
                let result = client
                    .send_to_coordinator(
                        &group,
                        &HeartbeatRequest {
                            group_id: group.clone(),
                            generation_id: generation,
                            member_id: member_id.clone(),
                        },
                        client.request_timeout(),
                        |r| ErrorCode::from_code(r.error_code),
                    )
                    .await;
                let code = match result {
                    Ok(response) => ErrorCode::from_code(response.error_code),
                    Err(error) => {
                        tracing::debug!(error = %error, group = %group, "Kafka heartbeat failed");
                        continue;
                    }
                };
                if code.is_ok() {
                    continue;
                }
                let mut m = lock(&member);
                if m.generation != generation {
                    continue;
                }
                match code {
                    ErrorCode::REBALANCE_IN_PROGRESS | ErrorCode::ILLEGAL_GENERATION => {
                        m.rebalance_needed = true;
                    }
                    ErrorCode::UNKNOWN_MEMBER_ID => {
                        m.member_id.clear();
                        m.generation = -1;
                        m.rebalance_needed = true;
                    }
                    other => {
                        tracing::warn!(code = %other, group = %group, "Kafka heartbeat refused");
                    }
                }
            }
        });
        self.heartbeat = Some(task);
    }

    /// Join (or rejoin) the group and take the new assignment.
    async fn join(&mut self) -> Result<(), NetError> {
        let group = self.options.group_id.clone();
        let subscription = Subscription {
            topics: self.topics.clone(),
            owned: Vec::new(),
        }
        .encode()
        .map_err(KafkaError::invalid)?;
        let session_ms =
            i32::try_from(self.options.session_timeout.as_millis()).unwrap_or(i32::MAX);
        let rebalance_ms =
            i32::try_from(self.options.rebalance_timeout.as_millis()).unwrap_or(i32::MAX);
        let join_timeout = self.options.rebalance_timeout + self.client.request_timeout();
        let started = self.client.now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let member_id = {
                let mut m = lock(&self.member);
                m.generation = -1;
                m.rebalance_needed = false;
                m.left = None;
                m.member_id.clone()
            };
            let response = self
                .client
                .send_to_coordinator(
                    &group,
                    &JoinGroupRequest {
                        group_id: group.clone(),
                        session_timeout_ms: session_ms,
                        rebalance_timeout_ms: rebalance_ms,
                        member_id: member_id.clone(),
                        protocol_type: PROTOCOL_TYPE.to_string(),
                        protocols: vec![(RANGE.to_string(), subscription.clone())],
                        reason: None,
                    },
                    join_timeout,
                    |r| ErrorCode::from_code(r.error_code),
                )
                .await?;
            let code = ErrorCode::from_code(response.error_code);
            match code {
                ErrorCode::NONE => {}
                ErrorCode::MEMBER_ID_REQUIRED => {
                    lock(&self.member).member_id = response.member_id;
                    continue;
                }
                ErrorCode::UNKNOWN_MEMBER_ID => {
                    lock(&self.member).member_id.clear();
                    if self.client.may_retry(attempt, started) {
                        continue;
                    }
                    return Err(KafkaError::broker(code, format!("join group {group}")).into());
                }
                ErrorCode::REBALANCE_IN_PROGRESS | ErrorCode::ILLEGAL_GENERATION => {
                    if self.client.may_retry(attempt, started) {
                        self.client.pause(attempt).await;
                        continue;
                    }
                    return Err(KafkaError::broker(code, format!("join group {group}")).into());
                }
                other if other.is_retriable() && self.client.may_retry(attempt, started) => {
                    self.client.pause(attempt).await;
                    continue;
                }
                other => {
                    return Err(KafkaError::broker(other, format!("join group {group}")).into());
                }
            }
            if response
                .protocol_name
                .as_deref()
                .is_some_and(|p| p != RANGE)
            {
                return Err(KafkaError::unsupported(format!(
                    "the group chose assignor {:?}; this client implements only \"range\"",
                    response.protocol_name
                ))
                .into());
            }
            let me = response.member_id.clone();
            lock(&self.member).member_id = me.clone();
            let assignments = if response.leader == me && !response.skip_assignment {
                self.assign_as_leader(&response.members).await?
            } else {
                Vec::new()
            };
            let sync = self
                .client
                .send_to_coordinator(
                    &group,
                    &SyncGroupRequest {
                        group_id: group.clone(),
                        generation_id: response.generation_id,
                        member_id: me.clone(),
                        protocol_type: Some(PROTOCOL_TYPE.to_string()),
                        protocol_name: Some(RANGE.to_string()),
                        assignments,
                    },
                    join_timeout,
                    |r| ErrorCode::from_code(r.error_code),
                )
                .await?;
            let sync_code = ErrorCode::from_code(sync.error_code);
            if matches!(
                sync_code,
                ErrorCode::REBALANCE_IN_PROGRESS
                    | ErrorCode::ILLEGAL_GENERATION
                    | ErrorCode::UNKNOWN_MEMBER_ID
            ) {
                if sync_code == ErrorCode::UNKNOWN_MEMBER_ID {
                    lock(&self.member).member_id.clear();
                }
                if self.client.may_retry(attempt, started) {
                    continue;
                }
                return Err(KafkaError::broker(sync_code, format!("sync group {group}")).into());
            }
            if !sync_code.is_ok() {
                return Err(KafkaError::broker(sync_code, format!("sync group {group}")).into());
            }
            let assignment = Assignment::decode(&sync.assignment).map_err(|e| {
                NetError::protocol(format!("a malformed assignment for group {group}: {e}"))
            })?;
            let partitions: Vec<TopicPartition> = assignment
                .partitions
                .iter()
                .flat_map(|(t, ps)| ps.iter().map(move |p| TopicPartition::new(t.clone(), *p)))
                .collect();
            // At-least-once: every assigned partition restarts at the
            // committed offset.
            self.positions.offsets.clear();
            {
                let mut m = lock(&self.member);
                m.generation = response.generation_id;
                m.last_poll = Some(self.client.now());
            }
            self.positions
                .resolve(
                    &self.client,
                    Some(&group),
                    self.options.start,
                    &partitions,
                    self.options.fetch.isolation_value(),
                )
                .await?;
            return Ok(());
        }
    }

    async fn assign_as_leader(
        &self,
        members: &[super::protocol::group::JoinGroupMember],
    ) -> Result<Vec<(String, Vec<u8>)>, NetError> {
        let mut subscriptions = BTreeMap::new();
        for member in members {
            let subscription = Subscription::decode(&member.metadata).map_err(|e| {
                NetError::protocol(format!(
                    "member {} sent a malformed subscription: {e}",
                    member.member_id
                ))
            })?;
            subscriptions.insert(member.member_id.clone(), subscription.topics);
        }
        let mut counts = BTreeMap::new();
        let topics: BTreeSet<&String> = subscriptions.values().flatten().collect();
        for topic in topics {
            match self.client.partitions(topic).await {
                Ok(partitions) => {
                    counts.insert(topic.clone(), partitions.len() as i32);
                }
                Err(error)
                    if matches!(error.as_kafka(), Some(KafkaError::UnknownPartition { .. })) => {}
                Err(error) => return Err(error),
            }
        }
        range_assign(&subscriptions, &counts)
            .into_iter()
            .map(|(member, partitions)| {
                Assignment { partitions }
                    .encode()
                    .map(|bytes| (member, bytes))
                    .map_err(|e| KafkaError::invalid(e).into())
            })
            .collect()
    }

    /// Fetch the next records of the assigned partitions, rejoining first
    /// when the group is rebalancing.
    ///
    /// # Errors
    ///
    /// Join and fetch errors (persistent fetch failures are reported as
    /// [`super::KafkaConsumer::poll`] describes); [`KafkaError::Rebalance`]
    /// is never returned here (the poll rejoins instead).
    pub async fn poll(&mut self) -> Result<Vec<ConsumerRecord>, NetError> {
        self.client.check_open()?;
        let (rejoin, left) = {
            let mut m = lock(&self.member);
            m.last_poll = Some(self.client.now());
            (m.rebalance_needed || m.generation < 0, m.left.take())
        };
        if let Some(reason) = left {
            tracing::warn!(group = %self.options.group_id, %reason, "rejoining the Kafka group");
        }
        if rejoin {
            self.join().await?;
        }
        if self.positions.offsets.is_empty() {
            // No partitions for this member: wait like an empty fetch.
            self.client
                .settings()
                .clock
                .sleep(self.options.fetch.max_wait_value())
                .await;
            return Ok(Vec::new());
        }
        let records = self
            .positions
            .poll(
                &self.client,
                &self.options.fetch,
                self.options.reset_on_out_of_range,
            )
            .await?;
        // Records fetched after the generation ended belong to partitions
        // that may now be someone else's: drop them, they are delivered
        // again after the rejoin.
        if lock(&self.member).rebalance_needed {
            return Ok(Vec::new());
        }
        Ok(records)
    }

    /// Commit the current positions.
    ///
    /// # Errors
    ///
    /// [`KafkaError::Rebalance`] when the generation ended (the next poll
    /// rejoins; the records since the last commit will be delivered
    /// again); other broker errors;
    /// [`NetError::Timeout`] (scope `Operation`) when no group coordinator
    /// is ready within [`super::KafkaTimeouts::coordinator`].
    pub async fn commit(&self) -> Result<(), NetError> {
        let offsets: Vec<(TopicPartition, i64)> = self
            .positions
            .offsets
            .iter()
            .map(|(tp, o)| (tp.clone(), *o))
            .collect();
        self.commit_offsets(&offsets).await
    }

    /// Commit chosen offsets (each the offset of the next record to read)
    /// of assigned partitions.
    ///
    /// # Errors
    ///
    /// [`KafkaError::NotAssigned`] for a partition not assigned to this
    /// member; as [`Self::commit`].
    pub async fn commit_offsets(&self, offsets: &[(TopicPartition, i64)]) -> Result<(), NetError> {
        for (tp, _) in offsets {
            if !self.positions.offsets.contains_key(tp) {
                return Err(KafkaError::NotAssigned {
                    topic: tp.topic().to_string(),
                    partition: tp.partition(),
                }
                .into());
            }
        }
        let (member_id, generation) = {
            let m = lock(&self.member);
            (m.member_id.clone(), m.generation)
        };
        if generation < 0 {
            return Err(KafkaError::Rebalance {
                group: self.options.group_id.clone(),
                code: ErrorCode::REBALANCE_IN_PROGRESS,
            }
            .into());
        }
        let result = self
            .client
            .commit_as(&self.options.group_id, generation, &member_id, offsets)
            .await;
        if let Err(error) = &result
            && matches!(error.as_kafka(), Some(KafkaError::Rebalance { .. }))
        {
            lock(&self.member).rebalance_needed = true;
        }
        result
    }

    /// Leave the group now (its partitions move to the remaining members
    /// at once) and stop the heartbeats. Uncommitted positions are not
    /// committed.
    ///
    /// # Errors
    ///
    /// Transport errors and broker refusals of `LeaveGroup`; the member is
    /// left locally either way.
    pub async fn close(mut self) -> Result<(), NetError> {
        if let Some(task) = self.heartbeat.take() {
            task.abort();
        }
        let member_id = {
            let mut m = lock(&self.member);
            m.generation = -1;
            std::mem::take(&mut m.member_id)
        };
        if member_id.is_empty() {
            return Ok(());
        }
        let group = self.options.group_id.clone();
        let response = self
            .client
            .send_to_coordinator(
                &group,
                &LeaveGroupRequest {
                    group_id: group.clone(),
                    member_id,
                    reason: Some("consumer closed".to_string()),
                },
                self.client.request_timeout(),
                |r| ErrorCode::from_code(r.error_code),
            )
            .await?;
        let code = ErrorCode::from_code(response.error_code);
        let member_code = response
            .members
            .iter()
            .map(|(_, c)| ErrorCode::from_code(*c))
            .find(|c| !c.is_ok())
            .unwrap_or(ErrorCode::NONE);
        if !code.is_ok() || !(member_code.is_ok() || member_code == ErrorCode::UNKNOWN_MEMBER_ID) {
            let code = if code.is_ok() { member_code } else { code };
            return Err(KafkaError::broker(code, format!("leave group {group}")).into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn subs(list: &[(&str, &[&str])]) -> BTreeMap<String, Vec<String>> {
        list.iter()
            .map(|(m, t)| (m.to_string(), t.iter().map(|s| s.to_string()).collect()))
            .collect()
    }

    /// The examples of the Java `RangeAssignor` documentation: two
    /// consumers, two topics of three partitions.
    #[test]
    fn range_assignor_matches_the_java_documentation() {
        let s = subs(&[("C0", &["t0", "t1"]), ("C1", &["t0", "t1"])]);
        let counts: BTreeMap<String, i32> = [("t0".into(), 3), ("t1".into(), 3)].into();
        let a = range_assign(&s, &counts);
        assert_eq!(
            a["C0"],
            vec![
                ("t0".to_string(), vec![0, 1]),
                ("t1".to_string(), vec![0, 1])
            ]
        );
        assert_eq!(
            a["C1"],
            vec![("t0".to_string(), vec![2]), ("t1".to_string(), vec![2])]
        );
    }

    #[test]
    fn range_assignor_handles_more_members_than_partitions() {
        let s = subs(&[
            ("a", &["t"]),
            ("b", &["t"]),
            ("c", &["t"]),
            ("d", &["other"]),
        ]);
        let counts: BTreeMap<String, i32> = [("t".into(), 2)].into();
        let a = range_assign(&s, &counts);
        assert_eq!(a["a"], vec![("t".to_string(), vec![0])]);
        assert_eq!(a["b"], vec![("t".to_string(), vec![1])]);
        assert!(a["c"].is_empty());
        assert!(a["d"].is_empty());
    }
}
