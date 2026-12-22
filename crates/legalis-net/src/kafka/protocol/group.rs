//! Consumer-group coordination: FindCoordinator (key 10, v3-4), JoinGroup
//! (11, v6-9), Heartbeat (12, v4), LeaveGroup (13, v4-5), SyncGroup (14,
//! v4-5), OffsetCommit (8, v8-9) and OffsetFetch (9, v6-7), and the
//! embedded consumer protocol (subscription and assignment, v0-v3).

use super::{Message, Request, read_array, read_i32_array, write_array, write_i32_array};
use crate::kafka::wire::{DecodeError, Reader, Writer};

// ---------------------------------------------------------------------------
// FindCoordinator.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FindCoordinatorRequest {
    /// 0 = group, 1 = transaction.
    pub(crate) key_type: i8,
    pub(crate) key: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FindCoordinatorResponse {
    pub(crate) error_code: i16,
    pub(crate) error_message: Option<String>,
    pub(crate) node_id: i32,
    pub(crate) host: String,
    pub(crate) port: i32,
}

impl Message for FindCoordinatorRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        if version >= 4 {
            w.i8(self.key_type);
            write_array(w, std::slice::from_ref(&self.key), |w, k| {
                w.compact_string(k)
            })?;
        } else {
            w.compact_string(&self.key)?;
            w.i8(self.key_type);
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let (key, key_type) = if version >= 4 {
            let key_type = r.i8()?;
            let keys = read_array(r, 1, Reader::compact_string)?;
            if keys.len() != 1 {
                return Err("only single-key FindCoordinator requests are supported".into());
            }
            (keys.into_iter().next().unwrap_or_default(), key_type)
        } else {
            let key = r.compact_string()?;
            (key, r.i8()?)
        };
        r.tags(true)?;
        Ok(Self { key_type, key })
    }
}

impl Request for FindCoordinatorRequest {
    const KEY: i16 = 10;
    const NAME: &'static str = "FindCoordinator";
    const MIN_VERSION: i16 = 3;
    const MAX_VERSION: i16 = 4;
    const FIRST_FLEXIBLE: i16 = 3;
    type Response = FindCoordinatorResponse;
}

/// FindCoordinator responses carry the request key in v4; the mock needs it
/// to encode, the client ignores it.
impl Message for FindCoordinatorResponse {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.i32(0);
        if version >= 4 {
            w.array_len(1, true)?;
            w.compact_string("")?;
            w.i32(self.node_id);
            w.compact_string(&self.host)?;
            w.i32(self.port);
            w.i16(self.error_code);
            w.compact_nullable_string(self.error_message.as_deref())?;
            w.tags(true);
        } else {
            w.i16(self.error_code);
            w.compact_nullable_string(self.error_message.as_deref())?;
            w.i32(self.node_id);
            w.compact_string(&self.host)?;
            w.i32(self.port);
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let response = if version >= 4 {
            let mut list = read_array(r, 14, |r| {
                let _key = r.compact_string()?;
                let node_id = r.i32()?;
                let host = r.compact_string()?;
                let port = r.i32()?;
                let error_code = r.i16()?;
                let error_message = r.compact_nullable_string()?;
                r.tags(true)?;
                Ok(Self {
                    error_code,
                    error_message,
                    node_id,
                    host,
                    port,
                })
            })?;
            if list.len() != 1 {
                return Err(format!("{} coordinators for one key", list.len()));
            }
            list.remove(0)
        } else {
            let error_code = r.i16()?;
            let error_message = r.compact_nullable_string()?;
            let node_id = r.i32()?;
            let host = r.compact_string()?;
            let port = r.i32()?;
            Self {
                error_code,
                error_message,
                node_id,
                host,
                port,
            }
        };
        r.tags(true)?;
        Ok(response)
    }
}

// ---------------------------------------------------------------------------
// JoinGroup.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinGroupRequest {
    pub(crate) group_id: String,
    pub(crate) session_timeout_ms: i32,
    pub(crate) rebalance_timeout_ms: i32,
    pub(crate) member_id: String,
    pub(crate) protocol_type: String,
    /// (protocol name, metadata).
    pub(crate) protocols: Vec<(String, Vec<u8>)>,
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinGroupMember {
    pub(crate) member_id: String,
    pub(crate) group_instance_id: Option<String>,
    pub(crate) metadata: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JoinGroupResponse {
    pub(crate) error_code: i16,
    pub(crate) generation_id: i32,
    pub(crate) protocol_type: Option<String>,
    pub(crate) protocol_name: Option<String>,
    pub(crate) leader: String,
    pub(crate) skip_assignment: bool,
    pub(crate) member_id: String,
    pub(crate) members: Vec<JoinGroupMember>,
}

impl Message for JoinGroupRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        w.i32(self.session_timeout_ms);
        w.i32(self.rebalance_timeout_ms);
        w.compact_string(&self.member_id)?;
        w.compact_nullable_string(None)?; // group_instance_id: dynamic member
        w.compact_string(&self.protocol_type)?;
        write_array(w, &self.protocols, |w, (name, metadata)| {
            w.compact_string(name)?;
            w.compact_bytes(metadata)?;
            w.tags(true);
            Ok(())
        })?;
        if version >= 8 {
            w.compact_nullable_string(self.reason.as_deref())?;
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let session_timeout_ms = r.i32()?;
        let rebalance_timeout_ms = r.i32()?;
        let member_id = r.compact_string()?;
        let _instance = r.compact_nullable_string()?;
        let protocol_type = r.compact_string()?;
        let protocols = read_array(r, 3, |r| {
            let name = r.compact_string()?;
            let metadata = r.compact_bytes()?.to_vec();
            r.tags(true)?;
            Ok((name, metadata))
        })?;
        let reason = if version >= 8 {
            r.compact_nullable_string()?
        } else {
            None
        };
        r.tags(true)?;
        Ok(Self {
            group_id,
            session_timeout_ms,
            rebalance_timeout_ms,
            member_id,
            protocol_type,
            protocols,
            reason,
        })
    }
}

impl Request for JoinGroupRequest {
    const KEY: i16 = 11;
    const NAME: &'static str = "JoinGroup";
    const MIN_VERSION: i16 = 6;
    const MAX_VERSION: i16 = 9;
    const FIRST_FLEXIBLE: i16 = 6;
    type Response = JoinGroupResponse;
}

impl Message for JoinGroupResponse {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.i32(0);
        w.i16(self.error_code);
        w.i32(self.generation_id);
        if version >= 7 {
            w.compact_nullable_string(self.protocol_type.as_deref())?;
            w.compact_nullable_string(self.protocol_name.as_deref())?;
        } else {
            w.compact_string(self.protocol_name.as_deref().unwrap_or_default())?;
        }
        w.compact_string(&self.leader)?;
        if version >= 9 {
            w.bool(self.skip_assignment);
        }
        w.compact_string(&self.member_id)?;
        write_array(w, &self.members, |w, m| {
            w.compact_string(&m.member_id)?;
            w.compact_nullable_string(m.group_instance_id.as_deref())?;
            w.compact_bytes(&m.metadata)?;
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let error_code = r.i16()?;
        let generation_id = r.i32()?;
        let (protocol_type, protocol_name) = if version >= 7 {
            (r.compact_nullable_string()?, r.compact_nullable_string()?)
        } else {
            (None, Some(r.compact_string()?))
        };
        let leader = r.compact_string()?;
        let skip_assignment = if version >= 9 { r.bool()? } else { false };
        let member_id = r.compact_string()?;
        let members = read_array(r, 4, |r| {
            let member_id = r.compact_string()?;
            let group_instance_id = r.compact_nullable_string()?;
            let metadata = r.compact_bytes()?.to_vec();
            r.tags(true)?;
            Ok(JoinGroupMember {
                member_id,
                group_instance_id,
                metadata,
            })
        })?;
        r.tags(true)?;
        Ok(Self {
            error_code,
            generation_id,
            protocol_type,
            protocol_name,
            leader,
            skip_assignment,
            member_id,
            members,
        })
    }
}

// ---------------------------------------------------------------------------
// SyncGroup.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncGroupRequest {
    pub(crate) group_id: String,
    pub(crate) generation_id: i32,
    pub(crate) member_id: String,
    pub(crate) protocol_type: Option<String>,
    pub(crate) protocol_name: Option<String>,
    /// (member id, assignment).
    pub(crate) assignments: Vec<(String, Vec<u8>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncGroupResponse {
    pub(crate) error_code: i16,
    pub(crate) protocol_type: Option<String>,
    pub(crate) protocol_name: Option<String>,
    pub(crate) assignment: Vec<u8>,
}

impl Message for SyncGroupRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        w.i32(self.generation_id);
        w.compact_string(&self.member_id)?;
        w.compact_nullable_string(None)?;
        if version >= 5 {
            w.compact_nullable_string(self.protocol_type.as_deref())?;
            w.compact_nullable_string(self.protocol_name.as_deref())?;
        }
        write_array(w, &self.assignments, |w, (member, assignment)| {
            w.compact_string(member)?;
            w.compact_bytes(assignment)?;
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let generation_id = r.i32()?;
        let member_id = r.compact_string()?;
        let _instance = r.compact_nullable_string()?;
        let (protocol_type, protocol_name) = if version >= 5 {
            (r.compact_nullable_string()?, r.compact_nullable_string()?)
        } else {
            (None, None)
        };
        let assignments = read_array(r, 3, |r| {
            let member = r.compact_string()?;
            let assignment = r.compact_bytes()?.to_vec();
            r.tags(true)?;
            Ok((member, assignment))
        })?;
        r.tags(true)?;
        Ok(Self {
            group_id,
            generation_id,
            member_id,
            protocol_type,
            protocol_name,
            assignments,
        })
    }
}

impl Request for SyncGroupRequest {
    const KEY: i16 = 14;
    const NAME: &'static str = "SyncGroup";
    const MIN_VERSION: i16 = 4;
    const MAX_VERSION: i16 = 5;
    const FIRST_FLEXIBLE: i16 = 4;
    type Response = SyncGroupResponse;
}

impl Message for SyncGroupResponse {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.i32(0);
        w.i16(self.error_code);
        if version >= 5 {
            w.compact_nullable_string(self.protocol_type.as_deref())?;
            w.compact_nullable_string(self.protocol_name.as_deref())?;
        }
        w.compact_bytes(&self.assignment)?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let error_code = r.i16()?;
        let (protocol_type, protocol_name) = if version >= 5 {
            (r.compact_nullable_string()?, r.compact_nullable_string()?)
        } else {
            (None, None)
        };
        let assignment = r.compact_bytes()?.to_vec();
        r.tags(true)?;
        Ok(Self {
            error_code,
            protocol_type,
            protocol_name,
            assignment,
        })
    }
}

// ---------------------------------------------------------------------------
// Heartbeat.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HeartbeatRequest {
    pub(crate) group_id: String,
    pub(crate) generation_id: i32,
    pub(crate) member_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ErrorOnlyResponse {
    pub(crate) error_code: i16,
}

impl Message for HeartbeatRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        w.i32(self.generation_id);
        w.compact_string(&self.member_id)?;
        w.compact_nullable_string(None)?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let generation_id = r.i32()?;
        let member_id = r.compact_string()?;
        let _instance = r.compact_nullable_string()?;
        r.tags(true)?;
        Ok(Self {
            group_id,
            generation_id,
            member_id,
        })
    }
}

impl Request for HeartbeatRequest {
    const KEY: i16 = 12;
    const NAME: &'static str = "Heartbeat";
    const MIN_VERSION: i16 = 4;
    const MAX_VERSION: i16 = 4;
    const FIRST_FLEXIBLE: i16 = 4;
    type Response = ErrorOnlyResponse;
}

impl Message for ErrorOnlyResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(0);
        w.i16(self.error_code);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let error_code = r.i16()?;
        r.tags(true)?;
        Ok(Self { error_code })
    }
}

// ---------------------------------------------------------------------------
// LeaveGroup.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeaveGroupRequest {
    pub(crate) group_id: String,
    pub(crate) member_id: String,
    pub(crate) reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeaveGroupResponse {
    pub(crate) error_code: i16,
    /// (member id, error code).
    pub(crate) members: Vec<(String, i16)>,
}

impl Message for LeaveGroupRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        w.array_len(1, true)?;
        w.compact_string(&self.member_id)?;
        w.compact_nullable_string(None)?;
        if version >= 5 {
            w.compact_nullable_string(self.reason.as_deref())?;
        }
        w.tags(true);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let mut members = read_array(r, 3, |r| {
            let member_id = r.compact_string()?;
            let _instance = r.compact_nullable_string()?;
            let reason = if version >= 5 {
                r.compact_nullable_string()?
            } else {
                None
            };
            r.tags(true)?;
            Ok((member_id, reason))
        })?;
        r.tags(true)?;
        if members.len() != 1 {
            return Err("only single-member LeaveGroup requests are supported".into());
        }
        let (member_id, reason) = members.remove(0);
        Ok(Self {
            group_id,
            member_id,
            reason,
        })
    }
}

impl Request for LeaveGroupRequest {
    const KEY: i16 = 13;
    const NAME: &'static str = "LeaveGroup";
    const MIN_VERSION: i16 = 4;
    const MAX_VERSION: i16 = 5;
    const FIRST_FLEXIBLE: i16 = 4;
    type Response = LeaveGroupResponse;
}

impl Message for LeaveGroupResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(0);
        w.i16(self.error_code);
        write_array(w, &self.members, |w, (member, code)| {
            w.compact_string(member)?;
            w.compact_nullable_string(None)?;
            w.i16(*code);
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let error_code = r.i16()?;
        let members = read_array(r, 5, |r| {
            let member = r.compact_string()?;
            let _instance = r.compact_nullable_string()?;
            let code = r.i16()?;
            r.tags(true)?;
            Ok((member, code))
        })?;
        r.tags(true)?;
        Ok(Self {
            error_code,
            members,
        })
    }
}

// ---------------------------------------------------------------------------
// OffsetCommit / OffsetFetch.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommitPartition {
    pub(crate) partition: i32,
    pub(crate) offset: i64,
    pub(crate) leader_epoch: i32,
    pub(crate) metadata: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OffsetCommitRequest {
    pub(crate) group_id: String,
    pub(crate) generation_id: i32,
    pub(crate) member_id: String,
    /// (topic, partitions).
    pub(crate) topics: Vec<(String, Vec<CommitPartition>)>,
}

/// (topic, [(partition, error code)]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OffsetCommitResponse {
    pub(crate) topics: Vec<(String, Vec<(i32, i16)>)>,
}

impl Message for OffsetCommitRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        w.i32(self.generation_id);
        w.compact_string(&self.member_id)?;
        w.compact_nullable_string(None)?;
        write_array(w, &self.topics, |w, (topic, partitions)| {
            w.compact_string(topic)?;
            write_array(w, partitions, |w, p| {
                w.i32(p.partition);
                w.i64(p.offset);
                w.i32(p.leader_epoch);
                w.compact_nullable_string(p.metadata.as_deref())?;
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let generation_id = r.i32()?;
        let member_id = r.compact_string()?;
        let _instance = r.compact_nullable_string()?;
        let topics = read_array(r, 3, |r| {
            let topic = r.compact_string()?;
            let partitions = read_array(r, 18, |r| {
                let partition = r.i32()?;
                let offset = r.i64()?;
                let leader_epoch = r.i32()?;
                let metadata = r.compact_nullable_string()?;
                r.tags(true)?;
                Ok(CommitPartition {
                    partition,
                    offset,
                    leader_epoch,
                    metadata,
                })
            })?;
            r.tags(true)?;
            Ok((topic, partitions))
        })?;
        r.tags(true)?;
        Ok(Self {
            group_id,
            generation_id,
            member_id,
            topics,
        })
    }
}

impl Request for OffsetCommitRequest {
    const KEY: i16 = 8;
    const NAME: &'static str = "OffsetCommit";
    const MIN_VERSION: i16 = 8;
    const MAX_VERSION: i16 = 9;
    const FIRST_FLEXIBLE: i16 = 8;
    type Response = OffsetCommitResponse;
}

impl Message for OffsetCommitResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(0);
        write_array(w, &self.topics, |w, (topic, partitions)| {
            w.compact_string(topic)?;
            write_array(w, partitions, |w, (partition, code)| {
                w.i32(*partition);
                w.i16(*code);
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let topic = r.compact_string()?;
            let partitions = read_array(r, 7, |r| {
                let partition = r.i32()?;
                let code = r.i16()?;
                r.tags(true)?;
                Ok((partition, code))
            })?;
            r.tags(true)?;
            Ok((topic, partitions))
        })?;
        r.tags(true)?;
        Ok(Self { topics })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OffsetFetchRequest {
    pub(crate) group_id: String,
    /// (topic, partitions); `None` asks for every committed offset.
    pub(crate) topics: Option<Vec<(String, Vec<i32>)>>,
    pub(crate) require_stable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchedOffset {
    pub(crate) partition: i32,
    pub(crate) offset: i64,
    pub(crate) leader_epoch: i32,
    pub(crate) metadata: Option<String>,
    pub(crate) error_code: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OffsetFetchResponse {
    pub(crate) topics: Vec<(String, Vec<FetchedOffset>)>,
    pub(crate) error_code: i16,
}

impl Message for OffsetFetchRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.compact_string(&self.group_id)?;
        match &self.topics {
            None => w.uvarint(0),
            Some(topics) => write_array(w, topics, |w, (topic, partitions)| {
                w.compact_string(topic)?;
                write_i32_array(w, partitions)?;
                w.tags(true);
                Ok(())
            })?,
        }
        if version >= 7 {
            w.bool(self.require_stable);
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let group_id = r.compact_string()?;
        let raw = r.uvarint()?;
        let topics = if raw == 0 {
            None
        } else {
            let n = (raw - 1) as usize;
            if n > r.remaining() {
                return Err("offset fetch topics overrun the request".into());
            }
            let mut topics = Vec::with_capacity(n);
            for _ in 0..n {
                let topic = r.compact_string()?;
                let partitions = read_i32_array(r)?;
                r.tags(true)?;
                topics.push((topic, partitions));
            }
            Some(topics)
        };
        let require_stable = if version >= 7 { r.bool()? } else { false };
        r.tags(true)?;
        Ok(Self {
            group_id,
            topics,
            require_stable,
        })
    }
}

impl Request for OffsetFetchRequest {
    const KEY: i16 = 9;
    const NAME: &'static str = "OffsetFetch";
    const MIN_VERSION: i16 = 6;
    const MAX_VERSION: i16 = 7;
    const FIRST_FLEXIBLE: i16 = 6;
    type Response = OffsetFetchResponse;
}

impl Message for OffsetFetchResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(0);
        write_array(w, &self.topics, |w, (topic, partitions)| {
            w.compact_string(topic)?;
            write_array(w, partitions, |w, p| {
                w.i32(p.partition);
                w.i64(p.offset);
                w.i32(p.leader_epoch);
                w.compact_nullable_string(p.metadata.as_deref())?;
                w.i16(p.error_code);
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.i16(self.error_code);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let topic = r.compact_string()?;
            let partitions = read_array(r, 20, |r| {
                let partition = r.i32()?;
                let offset = r.i64()?;
                let leader_epoch = r.i32()?;
                let metadata = r.compact_nullable_string()?;
                let error_code = r.i16()?;
                r.tags(true)?;
                Ok(FetchedOffset {
                    partition,
                    offset,
                    leader_epoch,
                    metadata,
                    error_code,
                })
            })?;
            r.tags(true)?;
            Ok((topic, partitions))
        })?;
        let error_code = r.i16()?;
        r.tags(true)?;
        Ok(Self { topics, error_code })
    }
}

// ---------------------------------------------------------------------------
// The consumer protocol embedded in JoinGroup / SyncGroup (classic
// encoding: int16 strings, int32 arrays).
// ---------------------------------------------------------------------------

/// Version of the subscription and assignment this client writes.
pub(crate) const CONSUMER_PROTOCOL_VERSION: i16 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Subscription {
    pub(crate) topics: Vec<String>,
    /// (topic, partitions) owned before the rebalance (v1+).
    pub(crate) owned: Vec<(String, Vec<i32>)>,
}

fn write_topic_partitions(w: &mut Writer, list: &[(String, Vec<i32>)]) -> Result<(), String> {
    w.array_len(list.len(), false)?;
    for (topic, partitions) in list {
        w.string(topic)?;
        w.array_len(partitions.len(), false)?;
        for p in partitions {
            w.i32(*p);
        }
    }
    Ok(())
}

fn read_topic_partitions(r: &mut Reader<'_>) -> Result<Vec<(String, Vec<i32>)>, DecodeError> {
    let n = r.array_len(false, 6)?;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        let topic = r.string()?;
        let count = r.array_len(false, 4)?;
        let partitions = (0..count).map(|_| r.i32()).collect::<Result<_, _>>()?;
        out.push((topic, partitions));
    }
    Ok(out)
}

impl Subscription {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let mut w = Writer::new();
        w.i16(CONSUMER_PROTOCOL_VERSION);
        w.array_len(self.topics.len(), false)?;
        for t in &self.topics {
            w.string(t)?;
        }
        w.nullable_bytes(None)?; // user data
        write_topic_partitions(&mut w, &self.owned)?;
        Ok(w.into_inner())
    }

    /// Decode any version 0-3 (newer versions are read as far as known;
    /// the protocol only appends fields).
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut r = Reader::new(bytes);
        let version = r.i16()?;
        if version < 0 {
            return Err(format!("consumer subscription version {version}"));
        }
        let n = r.array_len(false, 2)?;
        let topics = (0..n).map(|_| r.string()).collect::<Result<_, _>>()?;
        let _user_data = r.nullable_bytes()?;
        let owned = if version >= 1 {
            read_topic_partitions(&mut r)?
        } else {
            Vec::new()
        };
        Ok(Self { topics, owned })
    }
}

/// (topic, partitions) assigned to one member.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(crate) struct Assignment {
    pub(crate) partitions: Vec<(String, Vec<i32>)>,
}

impl Assignment {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, String> {
        let mut w = Writer::new();
        w.i16(CONSUMER_PROTOCOL_VERSION);
        write_topic_partitions(&mut w, &self.partitions)?;
        w.nullable_bytes(None)?;
        Ok(w.into_inner())
    }

    /// Decode any version; an empty buffer is an empty assignment.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.is_empty() {
            return Ok(Self::default());
        }
        let mut r = Reader::new(bytes);
        let version = r.i16()?;
        if version < 0 {
            return Err(format!("consumer assignment version {version}"));
        }
        let partitions = read_topic_partitions(&mut r)?;
        Ok(Self { partitions })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::round_trip;
    use super::*;

    #[test]
    fn group_messages_round_trip() -> Result<(), String> {
        for version in 3..=4 {
            round_trip(
                &FindCoordinatorRequest {
                    key_type: 0,
                    key: "g".into(),
                },
                version,
            )?;
            round_trip(
                &FindCoordinatorResponse {
                    error_code: 0,
                    error_message: None,
                    node_id: 1,
                    host: "h".into(),
                    port: 9092,
                },
                version,
            )?;
        }
        for version in 7..=9 {
            round_trip(
                &JoinGroupResponse {
                    error_code: 0,
                    generation_id: 3,
                    protocol_type: Some("consumer".into()),
                    protocol_name: Some("range".into()),
                    leader: "m1".into(),
                    skip_assignment: false,
                    member_id: "m1".into(),
                    members: vec![JoinGroupMember {
                        member_id: "m1".into(),
                        group_instance_id: None,
                        metadata: vec![0, 1],
                    }],
                },
                version,
            )?;
        }
        round_trip(
            &OffsetFetchResponse {
                topics: vec![(
                    "t".into(),
                    vec![FetchedOffset {
                        partition: 0,
                        offset: 5,
                        leader_epoch: -1,
                        metadata: None,
                        error_code: 0,
                    }],
                )],
                error_code: 0,
            },
            7,
        )?;
        round_trip(
            &LeaveGroupRequest {
                group_id: "g".into(),
                member_id: "m".into(),
                reason: Some("closing".into()),
            },
            5,
        )
    }

    /// The consumer protocol bytes for subscription v1 to topic "t" with no
    /// owned partitions, as the Java `ConsumerProtocol` writes them.
    #[test]
    fn consumer_protocol_bytes() -> Result<(), String> {
        let sub = Subscription {
            topics: vec!["t".into()],
            owned: vec![],
        };
        let bytes = sub.encode()?;
        assert_eq!(
            bytes,
            vec![
                0, 1, 0, 0, 0, 1, 0, 1, b't', 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0
            ]
        );
        assert_eq!(Subscription::decode(&bytes)?, sub);
        let a = Assignment {
            partitions: vec![("t".into(), vec![0, 2])],
        };
        assert_eq!(Assignment::decode(&a.encode()?)?, a);
        Ok(())
    }
}
