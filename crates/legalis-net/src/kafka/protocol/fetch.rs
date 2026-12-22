//! Fetch (key 1), version 12, and ListOffsets (key 2), versions 6 to 9.
//!
//! Fetch v12 is the last version that names topics (v13 and later use topic
//! ids) and is supported by every broker from Kafka 2.7 through 4.x.

use super::{Message, Request, read_array, write_array};
use crate::kafka::wire::{DecodeError, Reader, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchPartition {
    pub(crate) partition: i32,
    pub(crate) current_leader_epoch: i32,
    pub(crate) fetch_offset: i64,
    pub(crate) partition_max_bytes: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchTopic {
    pub(crate) topic: String,
    pub(crate) partitions: Vec<FetchPartition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchRequest {
    pub(crate) max_wait_ms: i32,
    pub(crate) min_bytes: i32,
    pub(crate) max_bytes: i32,
    pub(crate) isolation_level: i8,
    pub(crate) topics: Vec<FetchTopic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AbortedTransaction {
    pub(crate) producer_id: i64,
    pub(crate) first_offset: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchPartitionResponse {
    pub(crate) partition: i32,
    pub(crate) error_code: i16,
    pub(crate) high_watermark: i64,
    pub(crate) last_stable_offset: i64,
    pub(crate) log_start_offset: i64,
    pub(crate) aborted_transactions: Option<Vec<AbortedTransaction>>,
    pub(crate) preferred_read_replica: i32,
    pub(crate) records: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchTopicResponse {
    pub(crate) topic: String,
    pub(crate) partitions: Vec<FetchPartitionResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FetchResponse {
    pub(crate) throttle_time_ms: i32,
    pub(crate) error_code: i16,
    pub(crate) session_id: i32,
    pub(crate) topics: Vec<FetchTopicResponse>,
}

impl Message for FetchRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(-1); // replica_id: a consumer
        w.i32(self.max_wait_ms);
        w.i32(self.min_bytes);
        w.i32(self.max_bytes);
        w.i8(self.isolation_level);
        w.i32(0); // session_id: no incremental fetch session
        w.i32(-1); // session_epoch: full fetch, no session
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.topic)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.partition);
                w.i32(p.current_leader_epoch);
                w.i64(p.fetch_offset);
                w.i32(-1); // last_fetched_epoch
                w.i64(-1); // log_start_offset (followers only)
                w.i32(p.partition_max_bytes);
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.array_len(0, true)?; // forgotten_topics_data
        w.compact_string("")?; // rack_id
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let _replica_id = r.i32()?;
        let max_wait_ms = r.i32()?;
        let min_bytes = r.i32()?;
        let max_bytes = r.i32()?;
        let isolation_level = r.i8()?;
        let _session_id = r.i32()?;
        let _session_epoch = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let topic = r.compact_string()?;
            let partitions = read_array(r, 32, |r| {
                let partition = r.i32()?;
                let current_leader_epoch = r.i32()?;
                let fetch_offset = r.i64()?;
                let _last_fetched_epoch = r.i32()?;
                let _log_start_offset = r.i64()?;
                let partition_max_bytes = r.i32()?;
                r.tags(true)?;
                Ok(FetchPartition {
                    partition,
                    current_leader_epoch,
                    fetch_offset,
                    partition_max_bytes,
                })
            })?;
            r.tags(true)?;
            Ok(FetchTopic { topic, partitions })
        })?;
        let _forgotten = read_array(r, 3, |r| {
            r.compact_string()?;
            super::read_i32_array(r)?;
            r.tags(true)
        })?;
        let _rack = r.compact_string()?;
        r.tags(true)?;
        Ok(Self {
            max_wait_ms,
            min_bytes,
            max_bytes,
            isolation_level,
            topics,
        })
    }
}

impl Request for FetchRequest {
    const KEY: i16 = 1;
    const NAME: &'static str = "Fetch";
    const MIN_VERSION: i16 = 12;
    const MAX_VERSION: i16 = 12;
    const FIRST_FLEXIBLE: i16 = 12;
    type Response = FetchResponse;
}

impl Message for FetchResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(self.throttle_time_ms);
        w.i16(self.error_code);
        w.i32(self.session_id);
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.topic)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.partition);
                w.i16(p.error_code);
                w.i64(p.high_watermark);
                w.i64(p.last_stable_offset);
                w.i64(p.log_start_offset);
                match &p.aborted_transactions {
                    None => w.uvarint(0),
                    Some(list) => write_array(w, list, |w, a| {
                        w.i64(a.producer_id);
                        w.i64(a.first_offset);
                        w.tags(true);
                        Ok(())
                    })?,
                }
                w.i32(p.preferred_read_replica);
                w.compact_nullable_bytes(p.records.as_deref())?;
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
        let throttle_time_ms = r.i32()?;
        let error_code = r.i16()?;
        let session_id = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let topic = r.compact_string()?;
            let partitions = read_array(r, 38, |r| {
                let partition = r.i32()?;
                let error_code = r.i16()?;
                let high_watermark = r.i64()?;
                let last_stable_offset = r.i64()?;
                let log_start_offset = r.i64()?;
                let raw = r.uvarint()?;
                let aborted_transactions = if raw == 0 {
                    None
                } else {
                    let n = (raw - 1) as usize;
                    if n.saturating_mul(17) > r.remaining() {
                        return Err("aborted transactions overrun the response".into());
                    }
                    let mut list = Vec::with_capacity(n);
                    for _ in 0..n {
                        let producer_id = r.i64()?;
                        let first_offset = r.i64()?;
                        r.tags(true)?;
                        list.push(AbortedTransaction {
                            producer_id,
                            first_offset,
                        });
                    }
                    Some(list)
                };
                let preferred_read_replica = r.i32()?;
                let records = r.compact_nullable_bytes()?.map(<[u8]>::to_vec);
                r.tags(true)?;
                Ok(FetchPartitionResponse {
                    partition,
                    error_code,
                    high_watermark,
                    last_stable_offset,
                    log_start_offset,
                    aborted_transactions,
                    preferred_read_replica,
                    records,
                })
            })?;
            r.tags(true)?;
            Ok(FetchTopicResponse { topic, partitions })
        })?;
        r.tags(true)?;
        Ok(Self {
            throttle_time_ms,
            error_code,
            session_id,
            topics,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsPartition {
    pub(crate) partition: i32,
    pub(crate) current_leader_epoch: i32,
    pub(crate) timestamp: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsTopic {
    pub(crate) name: String,
    pub(crate) partitions: Vec<ListOffsetsPartition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsRequest {
    pub(crate) isolation_level: i8,
    pub(crate) topics: Vec<ListOffsetsTopic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsPartitionResponse {
    pub(crate) partition: i32,
    pub(crate) error_code: i16,
    pub(crate) timestamp: i64,
    pub(crate) offset: i64,
    pub(crate) leader_epoch: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsTopicResponse {
    pub(crate) name: String,
    pub(crate) partitions: Vec<ListOffsetsPartitionResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ListOffsetsResponse {
    pub(crate) throttle_time_ms: i32,
    pub(crate) topics: Vec<ListOffsetsTopicResponse>,
}

impl Message for ListOffsetsRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(-1);
        w.i8(self.isolation_level);
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.partition);
                w.i32(p.current_leader_epoch);
                w.i64(p.timestamp);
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
        let _replica_id = r.i32()?;
        let isolation_level = r.i8()?;
        let topics = read_array(r, 3, |r| {
            let name = r.compact_string()?;
            let partitions = read_array(r, 17, |r| {
                let partition = r.i32()?;
                let current_leader_epoch = r.i32()?;
                let timestamp = r.i64()?;
                r.tags(true)?;
                Ok(ListOffsetsPartition {
                    partition,
                    current_leader_epoch,
                    timestamp,
                })
            })?;
            r.tags(true)?;
            Ok(ListOffsetsTopic { name, partitions })
        })?;
        r.tags(true)?;
        Ok(Self {
            isolation_level,
            topics,
        })
    }
}

impl Request for ListOffsetsRequest {
    const KEY: i16 = 2;
    const NAME: &'static str = "ListOffsets";
    const MIN_VERSION: i16 = 6;
    const MAX_VERSION: i16 = 9;
    const FIRST_FLEXIBLE: i16 = 6;
    type Response = ListOffsetsResponse;
}

impl Message for ListOffsetsResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(self.throttle_time_ms);
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.partition);
                w.i16(p.error_code);
                w.i64(p.timestamp);
                w.i64(p.offset);
                w.i32(p.leader_epoch);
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
        let throttle_time_ms = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let name = r.compact_string()?;
            let partitions = read_array(r, 27, |r| {
                let partition = r.i32()?;
                let error_code = r.i16()?;
                let timestamp = r.i64()?;
                let offset = r.i64()?;
                let leader_epoch = r.i32()?;
                r.tags(true)?;
                Ok(ListOffsetsPartitionResponse {
                    partition,
                    error_code,
                    timestamp,
                    offset,
                    leader_epoch,
                })
            })?;
            r.tags(true)?;
            Ok(ListOffsetsTopicResponse { name, partitions })
        })?;
        r.tags(true)?;
        Ok(Self {
            throttle_time_ms,
            topics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::round_trip;
    use super::*;

    #[test]
    fn fetch_and_list_offsets_round_trip() -> Result<(), String> {
        round_trip(
            &FetchRequest {
                max_wait_ms: 500,
                min_bytes: 1,
                max_bytes: 1 << 20,
                isolation_level: 1,
                topics: vec![FetchTopic {
                    topic: "t".into(),
                    partitions: vec![FetchPartition {
                        partition: 0,
                        current_leader_epoch: -1,
                        fetch_offset: 5,
                        partition_max_bytes: 1024,
                    }],
                }],
            },
            12,
        )?;
        round_trip(
            &FetchResponse {
                throttle_time_ms: 0,
                error_code: 0,
                session_id: 0,
                topics: vec![FetchTopicResponse {
                    topic: "t".into(),
                    partitions: vec![FetchPartitionResponse {
                        partition: 0,
                        error_code: 0,
                        high_watermark: 10,
                        last_stable_offset: 10,
                        log_start_offset: 0,
                        aborted_transactions: Some(vec![AbortedTransaction {
                            producer_id: 3,
                            first_offset: 4,
                        }]),
                        preferred_read_replica: -1,
                        records: Some(vec![9; 3]),
                    }],
                }],
            },
            12,
        )?;
        for version in 6..=9 {
            round_trip(
                &ListOffsetsResponse {
                    throttle_time_ms: 0,
                    topics: vec![ListOffsetsTopicResponse {
                        name: "t".into(),
                        partitions: vec![ListOffsetsPartitionResponse {
                            partition: 1,
                            error_code: 0,
                            timestamp: -1,
                            offset: 42,
                            leader_epoch: 0,
                        }],
                    }],
                },
                version,
            )?;
        }
        Ok(())
    }
}
