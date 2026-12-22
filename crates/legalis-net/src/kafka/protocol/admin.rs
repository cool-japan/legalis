//! CreateTopics (key 19), versions 5 to 7.

use super::{Message, Request, read_array, write_array};
use crate::kafka::wire::{DecodeError, Reader, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreatableTopic {
    pub(crate) name: String,
    pub(crate) num_partitions: i32,
    pub(crate) replication_factor: i16,
    pub(crate) configs: Vec<(String, Option<String>)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreateTopicsRequest {
    pub(crate) topics: Vec<CreatableTopic>,
    pub(crate) timeout_ms: i32,
    pub(crate) validate_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreatedTopic {
    pub(crate) name: String,
    pub(crate) error_code: i16,
    pub(crate) error_message: Option<String>,
    pub(crate) num_partitions: i32,
    pub(crate) replication_factor: i16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CreateTopicsResponse {
    pub(crate) topics: Vec<CreatedTopic>,
}

impl Message for CreateTopicsRequest {
    fn encode(&self, w: &mut Writer, _version: i16) -> Result<(), String> {
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            w.i32(t.num_partitions);
            w.i16(t.replication_factor);
            w.array_len(0, true)?; // manual assignments
            write_array(w, &t.configs, |w, (name, value)| {
                w.compact_string(name)?;
                w.compact_nullable_string(value.as_deref())?;
                w.tags(true);
                Ok(())
            })?;
            w.tags(true);
            Ok(())
        })?;
        w.i32(self.timeout_ms);
        w.bool(self.validate_only);
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, _version: i16) -> Result<Self, DecodeError> {
        let topics = read_array(r, 10, |r| {
            let name = r.compact_string()?;
            let num_partitions = r.i32()?;
            let replication_factor = r.i16()?;
            let _assignments = read_array(r, 6, |r| {
                r.i32()?;
                super::read_i32_array(r)?;
                r.tags(true)
            })?;
            let configs = read_array(r, 3, |r| {
                let name = r.compact_string()?;
                let value = r.compact_nullable_string()?;
                r.tags(true)?;
                Ok((name, value))
            })?;
            r.tags(true)?;
            Ok(CreatableTopic {
                name,
                num_partitions,
                replication_factor,
                configs,
            })
        })?;
        let timeout_ms = r.i32()?;
        let validate_only = r.bool()?;
        r.tags(true)?;
        Ok(Self {
            topics,
            timeout_ms,
            validate_only,
        })
    }
}

impl Request for CreateTopicsRequest {
    const KEY: i16 = 19;
    const NAME: &'static str = "CreateTopics";
    const MIN_VERSION: i16 = 5;
    const MAX_VERSION: i16 = 7;
    const FIRST_FLEXIBLE: i16 = 5;
    type Response = CreateTopicsResponse;
}

impl Message for CreateTopicsResponse {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.i32(0);
        write_array(w, &self.topics, |w, t| {
            w.compact_string(&t.name)?;
            if version >= 7 {
                w.uuid(&[0; 16]);
            }
            w.i16(t.error_code);
            w.compact_nullable_string(t.error_message.as_deref())?;
            w.i32(t.num_partitions);
            w.i16(t.replication_factor);
            w.uvarint(0); // configs: null
            w.tags(true);
            Ok(())
        })?;
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let _throttle = r.i32()?;
        let topics = read_array(r, 10, |r| {
            let name = r.compact_string()?;
            if version >= 7 {
                r.uuid()?;
            }
            let error_code = r.i16()?;
            let error_message = r.compact_nullable_string()?;
            let num_partitions = r.i32()?;
            let replication_factor = r.i16()?;
            let _configs = read_array(r, 6, |r| {
                r.compact_string()?;
                r.compact_nullable_string()?;
                r.bool()?;
                r.i8()?;
                r.bool()?;
                r.tags(true)
            })?;
            r.tags(true)?;
            Ok(CreatedTopic {
                name,
                error_code,
                error_message,
                num_partitions,
                replication_factor,
            })
        })?;
        r.tags(true)?;
        Ok(Self { topics })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::round_trip;
    use super::*;

    #[test]
    fn create_topics_round_trips() -> Result<(), String> {
        for version in 5..=7 {
            round_trip(
                &CreateTopicsRequest {
                    topics: vec![CreatableTopic {
                        name: "dlq".into(),
                        num_partitions: 3,
                        replication_factor: -1,
                        configs: vec![("cleanup.policy".into(), Some("compact".into()))],
                    }],
                    timeout_ms: 5000,
                    validate_only: false,
                },
                version,
            )?;
            round_trip(
                &CreateTopicsResponse {
                    topics: vec![CreatedTopic {
                        name: "dlq".into(),
                        error_code: 36,
                        error_message: Some("exists".into()),
                        num_partitions: -1,
                        replication_factor: -1,
                    }],
                },
                version,
            )?;
        }
        Ok(())
    }
}
