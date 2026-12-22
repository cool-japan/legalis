//! Produce (key 0), versions 9 to 12, and InitProducerId (key 22),
//! versions 2 to 4.

use super::{Message, Request, read_array, write_array};
use crate::kafka::wire::{DecodeError, Reader, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProducePartition {
    pub(crate) index: i32,
    pub(crate) records: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProduceTopic {
    pub(crate) name: String,
    pub(crate) partitions: Vec<ProducePartition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProduceRequest {
    pub(crate) transactional_id: Option<String>,
    pub(crate) acks: i16,
    pub(crate) timeout_ms: i32,
    pub(crate) topics: Vec<ProduceTopic>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecordError {
    pub(crate) batch_index: i32,
    pub(crate) message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProducePartitionResponse {
    pub(crate) index: i32,
    pub(crate) error_code: i16,
    pub(crate) base_offset: i64,
    pub(crate) log_append_time_ms: i64,
    pub(crate) log_start_offset: i64,
    pub(crate) record_errors: Vec<RecordError>,
    pub(crate) error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProduceTopicResponse {
    pub(crate) name: String,
    pub(crate) partitions: Vec<ProducePartitionResponse>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProduceResponse {
    pub(crate) topics: Vec<ProduceTopicResponse>,
    pub(crate) throttle_time_ms: i32,
}

impl Message for ProduceRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.compact_nullable_string(self.transactional_id.as_deref())?;
        w.i16(self.acks);
        w.i32(self.timeout_ms);
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.index);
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
        let transactional_id = r.compact_nullable_string()?;
        let acks = r.i16()?;
        let timeout_ms = r.i32()?;
        let topics = read_array(r, 3, |r| {
            let name = r.compact_string()?;
            let partitions = read_array(r, 6, |r| {
                let index = r.i32()?;
                let records = r.compact_nullable_bytes()?.map(<[u8]>::to_vec);
                r.tags(true)?;
                Ok(ProducePartition { index, records })
            })?;
            r.tags(true)?;
            Ok(ProduceTopic { name, partitions })
        })?;
        r.tags(true)?;
        Ok(Self {
            transactional_id,
            acks,
            timeout_ms,
            topics,
        })
    }
}

impl Request for ProduceRequest {
    const KEY: i16 = 0;
    const NAME: &'static str = "Produce";
    const MIN_VERSION: i16 = 9;
    const MAX_VERSION: i16 = 12;
    const FIRST_FLEXIBLE: i16 = 9;
    type Response = ProduceResponse;
}

impl Message for ProduceResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            write_array(w, &t.partitions, |w, p| {
                w.i32(p.index);
                w.i16(p.error_code);
                w.i64(p.base_offset);
                w.i64(p.log_append_time_ms);
                w.i64(p.log_start_offset);
                write_array(w, &p.record_errors, |w, e| {
                    w.i32(e.batch_index);
                    w.compact_nullable_string(e.message.as_deref())?;
                    w.tags(true);
                    Ok(())
                })?;
                w.compact_nullable_string(p.error_message.as_deref())?;
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.i32(self.throttle_time_ms);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let topics = read_array(r, 3, |r| {
            let name = r.compact_string()?;
            let partitions = read_array(r, 34, |r| {
                let index = r.i32()?;
                let error_code = r.i16()?;
                let base_offset = r.i64()?;
                let log_append_time_ms = r.i64()?;
                let log_start_offset = r.i64()?;
                let record_errors = read_array(r, 6, |r| {
                    let batch_index = r.i32()?;
                    let message = r.compact_nullable_string()?;
                    r.tags(true)?;
                    Ok(RecordError {
                        batch_index,
                        message,
                    })
                })?;
                let error_message = r.compact_nullable_string()?;
                // v10+: tag 0 is the current leader; skipped (the client
                // refreshes metadata instead).
                r.tags(true)?;
                Ok(ProducePartitionResponse {
                    index,
                    error_code,
                    base_offset,
                    log_append_time_ms,
                    log_start_offset,
                    record_errors,
                    error_message,
                })
            })?;
            r.tags(true)?;
            Ok(ProduceTopicResponse { name, partitions })
        })?;
        let throttle_time_ms = r.i32()?;
        r.tags(true)?;
        Ok(Self {
            topics,
            throttle_time_ms,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitProducerIdRequest {
    pub(crate) transactional_id: Option<String>,
    pub(crate) transaction_timeout_ms: i32,
    pub(crate) producer_id: i64,
    pub(crate) producer_epoch: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InitProducerIdResponse {
    pub(crate) throttle_time_ms: i32,
    pub(crate) error_code: i16,
    pub(crate) producer_id: i64,
    pub(crate) producer_epoch: i16,
}

impl Message for InitProducerIdRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.compact_nullable_string(self.transactional_id.as_deref())?;
        w.i32(self.transaction_timeout_ms);
        if version >= 3 {
            w.i64(self.producer_id);
            w.i16(self.producer_epoch);
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let transactional_id = r.compact_nullable_string()?;
        let transaction_timeout_ms = r.i32()?;
        let (producer_id, producer_epoch) = if version >= 3 {
            (r.i64()?, r.i16()?)
        } else {
            (-1, -1)
        };
        r.tags(true)?;
        Ok(Self {
            transactional_id,
            transaction_timeout_ms,
            producer_id,
            producer_epoch,
        })
    }
}

impl Request for InitProducerIdRequest {
    const KEY: i16 = 22;
    const NAME: &'static str = "InitProducerId";
    const MIN_VERSION: i16 = 2;
    const MAX_VERSION: i16 = 4;
    const FIRST_FLEXIBLE: i16 = 2;
    type Response = InitProducerIdResponse;
}

impl Message for InitProducerIdResponse {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        w.i32(self.throttle_time_ms);
        w.i16(self.error_code);
        w.i64(self.producer_id);
        w.i16(self.producer_epoch);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let throttle_time_ms = r.i32()?;
        let error_code = r.i16()?;
        let producer_id = r.i64()?;
        let producer_epoch = r.i16()?;
        r.tags(true)?;
        Ok(Self {
            throttle_time_ms,
            error_code,
            producer_id,
            producer_epoch,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::round_trip;
    use super::*;

    #[test]
    fn produce_and_init_round_trip() -> Result<(), String> {
        for version in 9..=12 {
            round_trip(
                &ProduceRequest {
                    transactional_id: None,
                    acks: -1,
                    timeout_ms: 30_000,
                    topics: vec![ProduceTopic {
                        name: "t".into(),
                        partitions: vec![ProducePartition {
                            index: 2,
                            records: Some(vec![1, 2, 3]),
                        }],
                    }],
                },
                version,
            )?;
            round_trip(
                &ProduceResponse {
                    topics: vec![ProduceTopicResponse {
                        name: "t".into(),
                        partitions: vec![ProducePartitionResponse {
                            index: 2,
                            error_code: 0,
                            base_offset: 10,
                            log_append_time_ms: -1,
                            log_start_offset: 0,
                            record_errors: vec![RecordError {
                                batch_index: 0,
                                message: Some("bad".into()),
                            }],
                            error_message: None,
                        }],
                    }],
                    throttle_time_ms: 0,
                },
                version,
            )?;
        }
        for version in 3..=4 {
            round_trip(
                &InitProducerIdRequest {
                    transactional_id: None,
                    transaction_timeout_ms: 60_000,
                    producer_id: -1,
                    producer_epoch: -1,
                },
                version,
            )?;
        }
        Ok(())
    }
}
