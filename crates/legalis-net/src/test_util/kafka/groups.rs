//! The mock broker's group coordinator: the classic consumer-group
//! protocol (JoinGroup / SyncGroup / Heartbeat / LeaveGroup) and committed
//! offsets.

use std::collections::BTreeMap;
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::kafka::ErrorCode;
use crate::kafka::protocol::group::{
    JoinGroupMember, JoinGroupRequest, JoinGroupResponse, SyncGroupRequest, SyncGroupResponse,
};

/// The longest a JoinGroup or SyncGroup waits in the mock.
const MAX_WAIT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Empty,
    PreparingRebalance,
    CompletingRebalance,
    Stable,
}

#[derive(Debug, Clone)]
struct Member {
    protocols: Vec<(String, Vec<u8>)>,
    session_timeout: Duration,
    last_seen: Instant,
    /// Joined in the current rebalance round.
    joined: bool,
}

#[derive(Debug)]
struct Group {
    state: State,
    generation: i32,
    protocol_type: String,
    protocol: Option<String>,
    leader: String,
    members: BTreeMap<String, Member>,
    /// Members that asked for an id and have not joined with it yet.
    pending: Vec<String>,
    assignments: BTreeMap<String, Vec<u8>>,
    rebalance_deadline: Option<Instant>,
    /// Join responses of the round that completed, by member.
    join_results: BTreeMap<String, JoinGroupResponse>,
    round: u64,
}

impl Group {
    fn new() -> Self {
        Self {
            state: State::Empty,
            generation: 0,
            protocol_type: String::new(),
            protocol: None,
            leader: String::new(),
            members: BTreeMap::new(),
            pending: Vec::new(),
            assignments: BTreeMap::new(),
            rebalance_deadline: None,
            join_results: BTreeMap::new(),
            round: 0,
        }
    }

    fn prepare_rebalance(&mut self, rebalance_timeout: Duration) {
        if self.state != State::PreparingRebalance {
            self.state = State::PreparingRebalance;
            self.round += 1;
            self.assignments.clear();
            self.join_results.clear();
            for member in self.members.values_mut() {
                member.joined = false;
            }
            self.rebalance_deadline = Some(Instant::now() + rebalance_timeout.min(MAX_WAIT));
        }
    }

    /// Remove members whose session expired.
    fn expire(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .members
            .iter()
            .filter(|(_, m)| now.saturating_duration_since(m.last_seen) > m.session_timeout)
            .map(|(id, _)| id.clone())
            .collect();
        if expired.is_empty() {
            return;
        }
        for id in expired {
            self.members.remove(&id);
        }
        if self.members.is_empty() {
            self.reset();
        } else if self.state != State::PreparingRebalance {
            self.prepare_rebalance(Duration::from_secs(5));
        }
    }

    fn reset(&mut self) {
        self.state = State::Empty;
        self.protocol = None;
        self.leader.clear();
        self.assignments.clear();
        self.join_results.clear();
        self.rebalance_deadline = None;
    }

    /// Complete the round when every member rejoined, or the deadline
    /// passed (dropping members that did not).
    fn try_complete(&mut self, now: Instant) {
        if self.state != State::PreparingRebalance {
            return;
        }
        let all = self.members.values().all(|m| m.joined);
        let late = self.rebalance_deadline.is_some_and(|d| now >= d);
        if !all && !late {
            return;
        }
        self.members.retain(|_, m| m.joined);
        if self.members.is_empty() {
            self.reset();
            return;
        }
        // The protocol every member supports, in the first member's order.
        let protocol = self.members.values().next().and_then(|first| {
            first
                .protocols
                .iter()
                .map(|(name, _)| name.clone())
                .find(|name| {
                    self.members
                        .values()
                        .all(|m| m.protocols.iter().any(|(n, _)| n == name))
                })
        });
        self.generation += 1;
        self.protocol = protocol.clone();
        if !self.members.contains_key(&self.leader) {
            self.leader = self.members.keys().next().cloned().unwrap_or_default();
        }
        self.state = State::CompletingRebalance;
        self.rebalance_deadline = None;
        let members: Vec<JoinGroupMember> = self
            .members
            .iter()
            .map(|(id, m)| JoinGroupMember {
                member_id: id.clone(),
                group_instance_id: None,
                metadata: m
                    .protocols
                    .iter()
                    .find(|(n, _)| Some(n) == protocol.as_ref())
                    .map(|(_, meta)| meta.clone())
                    .unwrap_or_default(),
            })
            .collect();
        for id in self.members.keys() {
            let leader = *id == self.leader;
            self.join_results.insert(
                id.clone(),
                JoinGroupResponse {
                    error_code: 0,
                    generation_id: self.generation,
                    protocol_type: Some(self.protocol_type.clone()),
                    protocol_name: protocol.clone(),
                    leader: self.leader.clone(),
                    skip_assignment: false,
                    member_id: id.clone(),
                    members: if leader { members.clone() } else { Vec::new() },
                },
            );
        }
    }
}

fn join_error(code: ErrorCode, member_id: &str) -> JoinGroupResponse {
    JoinGroupResponse {
        error_code: code.code(),
        generation_id: -1,
        protocol_type: None,
        protocol_name: None,
        leader: String::new(),
        skip_assignment: false,
        member_id: member_id.to_string(),
        members: Vec::new(),
    }
}

fn sync_error(code: ErrorCode) -> SyncGroupResponse {
    SyncGroupResponse {
        error_code: code.code(),
        protocol_type: None,
        protocol_name: None,
        assignment: Vec::new(),
    }
}

/// Every group of the mock broker, and committed offsets.
#[derive(Debug, Default)]
pub(super) struct Coordinator {
    groups: Mutex<BTreeMap<String, Group>>,
    changed: Condvar,
    offsets: Mutex<BTreeMap<(String, String, i32), i64>>,
    next_member: Mutex<u64>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Coordinator {
    fn group<'a>(
        groups: &'a mut MutexGuard<'_, BTreeMap<String, Group>>,
        id: &str,
    ) -> &'a mut Group {
        groups.entry(id.to_string()).or_insert_with(Group::new)
    }

    pub(super) fn join(&self, request: &JoinGroupRequest, client_id: &str) -> JoinGroupResponse {
        if request.group_id.is_empty() {
            return join_error(ErrorCode::INVALID_GROUP_ID, &request.member_id);
        }
        let session = Duration::from_millis(u64::try_from(request.session_timeout_ms).unwrap_or(0));
        if session < Duration::from_millis(100) || session > Duration::from_secs(1800) {
            return join_error(ErrorCode::INVALID_SESSION_TIMEOUT, &request.member_id);
        }
        let rebalance =
            Duration::from_millis(u64::try_from(request.rebalance_timeout_ms).unwrap_or(0));
        let mut groups = lock(&self.groups);
        let now = Instant::now();
        let group = Self::group(&mut groups, &request.group_id);
        group.expire(now);
        if request.member_id.is_empty() {
            let mut next = lock(&self.next_member);
            *next += 1;
            let id = format!("{client_id}-{:08}", *next);
            group.pending.push(id.clone());
            return join_error(ErrorCode::MEMBER_ID_REQUIRED, &id);
        }
        let known = group.members.contains_key(&request.member_id);
        let pending = group.pending.iter().position(|p| *p == request.member_id);
        if !known && pending.is_none() {
            return join_error(ErrorCode::UNKNOWN_MEMBER_ID, &request.member_id);
        }
        if group.state != State::Empty && group.protocol_type != request.protocol_type {
            return join_error(ErrorCode::INCONSISTENT_GROUP_PROTOCOL, &request.member_id);
        }
        if group.state != State::Empty
            && !request.protocols.iter().any(|(name, _)| {
                group
                    .members
                    .values()
                    .all(|m| m.protocols.iter().any(|(n, _)| n == name))
            })
        {
            return join_error(ErrorCode::INCONSISTENT_GROUP_PROTOCOL, &request.member_id);
        }
        if let Some(index) = pending {
            group.pending.remove(index);
        }
        group.protocol_type = request.protocol_type.clone();
        group.prepare_rebalance(rebalance);
        group.members.insert(
            request.member_id.clone(),
            Member {
                protocols: request.protocols.clone(),
                session_timeout: session,
                last_seen: now,
                joined: true,
            },
        );
        let round = group.round;
        group.try_complete(now);
        self.changed.notify_all();
        let deadline = now + MAX_WAIT;
        loop {
            let group = Self::group(&mut groups, &request.group_id);
            if group.round != round {
                return join_error(ErrorCode::REBALANCE_IN_PROGRESS, &request.member_id);
            }
            if let Some(result) = group.join_results.get(&request.member_id) {
                return result.clone();
            }
            if group.state != State::PreparingRebalance {
                // The round completed without this member.
                return join_error(ErrorCode::UNKNOWN_MEMBER_ID, &request.member_id);
            }
            let now = Instant::now();
            group.try_complete(now);
            if group.state != State::PreparingRebalance {
                self.changed.notify_all();
                continue;
            }
            if now >= deadline {
                return join_error(ErrorCode::REBALANCE_IN_PROGRESS, &request.member_id);
            }
            let (guard, _) = self
                .changed
                .wait_timeout(groups, Duration::from_millis(20))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            groups = guard;
        }
    }

    pub(super) fn sync(&self, request: &SyncGroupRequest) -> SyncGroupResponse {
        let mut groups = lock(&self.groups);
        let deadline = Instant::now() + MAX_WAIT;
        let group = Self::group(&mut groups, &request.group_id);
        if !group.members.contains_key(&request.member_id) {
            return sync_error(ErrorCode::UNKNOWN_MEMBER_ID);
        }
        if request.generation_id != group.generation {
            return sync_error(ErrorCode::ILLEGAL_GENERATION);
        }
        if group.state == State::PreparingRebalance {
            return sync_error(ErrorCode::REBALANCE_IN_PROGRESS);
        }
        if request.member_id == group.leader && group.state == State::CompletingRebalance {
            group.assignments = request.assignments.iter().cloned().collect();
            group.state = State::Stable;
            self.changed.notify_all();
        }
        let generation = request.generation_id;
        loop {
            let group = Self::group(&mut groups, &request.group_id);
            if group.generation != generation || group.state == State::PreparingRebalance {
                return sync_error(ErrorCode::REBALANCE_IN_PROGRESS);
            }
            if let Some(member) = group.members.get_mut(&request.member_id) {
                member.last_seen = Instant::now();
            }
            if group.state == State::Stable {
                return SyncGroupResponse {
                    error_code: 0,
                    protocol_type: Some(group.protocol_type.clone()),
                    protocol_name: group.protocol.clone(),
                    assignment: group
                        .assignments
                        .get(&request.member_id)
                        .cloned()
                        .unwrap_or_default(),
                };
            }
            if Instant::now() >= deadline {
                return sync_error(ErrorCode::REBALANCE_IN_PROGRESS);
            }
            let (guard, _) = self
                .changed
                .wait_timeout(groups, Duration::from_millis(20))
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            groups = guard;
        }
    }

    pub(super) fn heartbeat(&self, group_id: &str, generation: i32, member_id: &str) -> ErrorCode {
        let mut groups = lock(&self.groups);
        let now = Instant::now();
        let group = Self::group(&mut groups, group_id);
        group.expire(now);
        group.try_complete(now);
        let Some(member) = group.members.get_mut(member_id) else {
            return ErrorCode::UNKNOWN_MEMBER_ID;
        };
        member.last_seen = now;
        if generation != group.generation {
            return ErrorCode::ILLEGAL_GENERATION;
        }
        if group.state == State::PreparingRebalance {
            return ErrorCode::REBALANCE_IN_PROGRESS;
        }
        ErrorCode::NONE
    }

    pub(super) fn leave(&self, group_id: &str, member_id: &str) -> ErrorCode {
        let mut groups = lock(&self.groups);
        let group = Self::group(&mut groups, group_id);
        if group.members.remove(member_id).is_none() {
            return ErrorCode::UNKNOWN_MEMBER_ID;
        }
        if group.members.is_empty() {
            group.reset();
        } else {
            group.prepare_rebalance(Duration::from_secs(5));
            group.try_complete(Instant::now());
        }
        self.changed.notify_all();
        ErrorCode::NONE
    }

    /// Check a commit's generation and member.
    pub(super) fn may_commit(&self, group_id: &str, generation: i32, member_id: &str) -> ErrorCode {
        let mut groups = lock(&self.groups);
        let now = Instant::now();
        let group = Self::group(&mut groups, group_id);
        group.expire(now);
        if generation < 0 && member_id.is_empty() {
            // A commit by a non-member: only while the group is empty.
            return if group.members.is_empty() {
                ErrorCode::NONE
            } else {
                ErrorCode::UNKNOWN_MEMBER_ID
            };
        }
        let Some(member) = group.members.get_mut(member_id) else {
            return ErrorCode::UNKNOWN_MEMBER_ID;
        };
        member.last_seen = now;
        if generation != group.generation {
            return ErrorCode::ILLEGAL_GENERATION;
        }
        if group.state == State::PreparingRebalance {
            return ErrorCode::REBALANCE_IN_PROGRESS;
        }
        ErrorCode::NONE
    }

    pub(super) fn commit(&self, group: &str, topic: &str, partition: i32, offset: i64) {
        lock(&self.offsets).insert((group.to_string(), topic.to_string(), partition), offset);
    }

    pub(super) fn committed(&self, group: &str, topic: &str, partition: i32) -> Option<i64> {
        lock(&self.offsets)
            .get(&(group.to_string(), topic.to_string(), partition))
            .copied()
    }

    /// The current members and generation of a group.
    pub(super) fn describe(&self, group_id: &str) -> (i32, Vec<String>) {
        let groups = lock(&self.groups);
        groups.get(group_id).map_or((0, Vec::new()), |g| {
            (g.generation, g.members.keys().cloned().collect())
        })
    }
}
