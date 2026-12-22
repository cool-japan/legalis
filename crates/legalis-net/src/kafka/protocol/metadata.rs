//! Metadata (key 3), versions 9 to 12.

use super::{Message, Request, read_array, read_i32_array, write_array, write_i32_array};
use crate::kafka::wire::{DecodeError, Reader, Writer};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataRequest {
    /// `None` asks for every topic.
    pub(crate) topics: Option<Vec<String>>,
    pub(crate) allow_auto_topic_creation: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataBroker {
    pub(crate) node_id: i32,
    pub(crate) host: String,
    pub(crate) port: i32,
    pub(crate) rack: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataPartition {
    pub(crate) error_code: i16,
    pub(crate) partition_index: i32,
    pub(crate) leader_id: i32,
    pub(crate) leader_epoch: i32,
    pub(crate) replica_nodes: Vec<i32>,
    pub(crate) isr_nodes: Vec<i32>,
    pub(crate) offline_replicas: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataTopic {
    pub(crate) error_code: i16,
    pub(crate) name: Option<String>,
    pub(crate) topic_id: [u8; 16],
    pub(crate) is_internal: bool,
    pub(crate) partitions: Vec<MetadataPartition>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MetadataResponse {
    pub(crate) throttle_time_ms: i32,
    pub(crate) brokers: Vec<MetadataBroker>,
    pub(crate) cluster_id: Option<String>,
    pub(crate) controller_id: i32,
    pub(crate) topics: Vec<MetadataTopic>,
}

impl Message for MetadataRequest {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        match &self.topics {
            None => w.uvarint(0),
            Some(topics) => {
                write_array(w, topics, |w, name| {
                    if version >= 10 {
                        w.uuid(&[0; 16]);
                    }
                    w.compact_string(name)?;
                    w.tags(true);
                    Ok(())
                })?;
            }
        }
        w.bool(self.allow_auto_topic_creation);
        if version <= 10 {
            w.bool(false); // include_cluster_authorized_operations
        }
        w.bool(false); // include_topic_authorized_operations
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let raw = r.uvarint()?;
        let topics = if raw == 0 {
            None
        } else {
            let n = (raw - 1) as usize;
            if n > r.remaining() {
                return Err("metadata topic count overruns the request".into());
            }
            let mut topics = Vec::with_capacity(n);
            for _ in 0..n {
                if version >= 10 {
                    r.uuid()?;
                }
                let name = if version >= 12 {
                    r.compact_nullable_string()?.unwrap_or_default()
                } else {
                    r.compact_string()?
                };
                r.tags(true)?;
                topics.push(name);
            }
            Some(topics)
        };
        let allow_auto_topic_creation = r.bool()?;
        if version <= 10 {
            r.bool()?;
        }
        r.bool()?;
        r.tags(true)?;
        Ok(Self {
            topics,
            allow_auto_topic_creation,
        })
    }
}

impl Request for MetadataRequest {
    const KEY: i16 = 3;
    const NAME: &'static str = "Metadata";
    const MIN_VERSION: i16 = 9;
    const MAX_VERSION: i16 = 12;
    const FIRST_FLEXIBLE: i16 = 9;
    type Response = MetadataResponse;
}

impl Message for MetadataResponse {
    fn encode(&self, w: &mut Writer, version: i16) -> Result<(), String> {
        w.i32(self.throttle_time_ms);
        write_array(w, &self.brokers, |w, b| {
            w.i32(b.node_id);
            w.compact_string(&b.host)?;
            w.i32(b.port);
            w.compact_nullable_string(b.rack.as_deref())?;
            w.tags(true);
            Ok(())
        })?;
        w.compact_nullable_string(self.cluster_id.as_deref())?;
        w.i32(self.controller_id);
        write_array(w, &self.topics, |w, t| {
            w.i16(t.error_code);
            if version >= 12 {
                w.compact_nullable_string(t.name.as_deref())?;
            } else {
                w.compact_string(t.name.as_deref().unwrap_or_default())?;
            }
            if version >= 10 {
                w.uuid(&t.topic_id);
            }
            w.bool(t.is_internal);
            write_array(w, &t.partitions, |w, p| {
                w.i16(p.error_code);
                w.i32(p.partition_index);
                w.i32(p.leader_id);
                w.i32(p.leader_epoch);
                write_i32_array(w, &p.replica_nodes)?;
                write_i32_array(w, &p.isr_nodes)?;
                write_i32_array(w, &p.offline_replicas)?;
                w.tags(true);
                Ok(())
            })?;
            w.i32(i32::MIN); // topic_authorized_operations: not requested
            w.tags(true);
            Ok(())
        })?;
        if version <= 10 {
            w.i32(i32::MIN);
        }
        w.tags(true);
        Ok(())
    }

    fn decode(r: &mut Reader<'_>, version: i16) -> Result<Self, DecodeError> {
        let throttle_time_ms = r.i32()?;
        let brokers = read_array(r, 10, |r| {
            let node_id = r.i32()?;
            let host = r.compact_string()?;
            let port = r.i32()?;
            let rack = r.compact_nullable_string()?;
            r.tags(true)?;
            Ok(MetadataBroker {
                node_id,
                host,
                port,
                rack,
            })
        })?;
        let cluster_id = r.compact_nullable_string()?;
        let controller_id = r.i32()?;
        let topics = read_array(r, 10, |r| {
            let error_code = r.i16()?;
            let name = if version >= 12 {
                r.compact_nullable_string()?
            } else {
                Some(r.compact_string()?)
            };
            let topic_id = if version >= 10 { r.uuid()? } else { [0; 16] };
            let is_internal = r.bool()?;
            let partitions = read_array(r, 18, |r| {
                let error_code = r.i16()?;
                let partition_index = r.i32()?;
                let leader_id = r.i32()?;
                let leader_epoch = r.i32()?;
                let replica_nodes = read_i32_array(r)?;
                let isr_nodes = read_i32_array(r)?;
                let offline_replicas = read_i32_array(r)?;
                r.tags(true)?;
                Ok(MetadataPartition {
                    error_code,
                    partition_index,
                    leader_id,
                    leader_epoch,
                    replica_nodes,
                    isr_nodes,
                    offline_replicas,
                })
            })?;
            let _authorized_operations = r.i32()?;
            r.tags(true)?;
            Ok(MetadataTopic {
                error_code,
                name,
                topic_id,
                is_internal,
                partitions,
            })
        })?;
        if version <= 10 {
            let _cluster_authorized_operations = r.i32()?;
        }
        r.tags(true)?;
        Ok(Self {
            throttle_time_ms,
            brokers,
            cluster_id,
            controller_id,
            topics,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::round_trip;
    use super::*;

    #[test]
    fn metadata_round_trips_at_every_version() -> Result<(), String> {
        let response = MetadataResponse {
            throttle_time_ms: 0,
            brokers: vec![MetadataBroker {
                node_id: 1,
                host: "127.0.0.1".into(),
                port: 9092,
                rack: None,
            }],
            cluster_id: Some("c".into()),
            controller_id: 1,
            topics: vec![MetadataTopic {
                error_code: 0,
                name: Some("events".into()),
                topic_id: [0; 16],
                is_internal: false,
                partitions: vec![MetadataPartition {
                    error_code: 0,
                    partition_index: 0,
                    leader_id: 1,
                    leader_epoch: 3,
                    replica_nodes: vec![1],
                    isr_nodes: vec![1],
                    offline_replicas: vec![],
                }],
            }],
        };
        for version in 9..=12 {
            round_trip(&response, version)?;
            round_trip(
                &MetadataRequest {
                    topics: Some(vec!["events".into()]),
                    allow_auto_topic_creation: false,
                },
                version,
            )?;
            round_trip(
                &MetadataRequest {
                    topics: None,
                    allow_auto_topic_creation: true,
                },
                version,
            )?;
        }
        Ok(())
    }
}
