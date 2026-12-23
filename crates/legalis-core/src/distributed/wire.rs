//! Wire format of the messages the distributed module sends through a
//! [`crate::transport::Transport`] (version 1).
//!
//! Every message is `"LGD"`, a version byte (1), a kind byte and a JSON
//! body (RFC 8259). Statutes inside a body are JSON-LD format-version-2
//! documents ([`crate::formats::JsonLdConverter`]), which carry every field
//! and are read strictly. Effects of entailment answers travel inside a
//! minimal statute document (id, empty title, the effect), the only JSON-LD
//! form an effect has.
//!
//! Decoding is bounded: the transport bounds the payload, `serde_json`
//! bounds nesting (128 levels), and this module bounds the number of vector
//! clock entries ([`MAX_CLOCK_ENTRIES`]), digest entries
//! ([`MAX_DIGEST_ENTRIES`]), attributes ([`MAX_ATTRIBUTES`]), results
//! ([`MAX_RESULTS`]) and the length of every name ([`MAX_NAME_LEN`]).
//! Nothing panics on any input (property-tested over mutated valid
//! messages).

use std::collections::HashMap;

use serde_json::{Map, Value, json};

use super::{NodeId, VectorClock, VersionedStatute};
use crate::{EntailmentResult, Statute};

/// Magic bytes of the distributed protocol.
pub const MAGIC: &[u8; 3] = b"LGD";
/// The wire version written and read.
pub const WIRE_VERSION: u8 = 1;
/// Most vector-clock entries in one message.
pub const MAX_CLOCK_ENTRIES: usize = 4096;
/// Most entries of a gossip digest.
pub const MAX_DIGEST_ENTRIES: usize = 100_000;
/// Most attributes of a shard query.
pub const MAX_ATTRIBUTES: usize = 10_000;
/// Most results of one shard answer.
pub const MAX_RESULTS: usize = 100_000;
/// Longest node name, statute id or attribute key accepted, in bytes.
pub const MAX_NAME_LEN: usize = 1024;

const KIND_STATUTE: u8 = 1;
const KIND_DIGEST: u8 = 2;
const KIND_DIGEST_REPLY: u8 = 3;
const KIND_SHARD_STORE: u8 = 4;
const KIND_SHARD_QUERY: u8 = 5;
const KIND_SHARD_ANSWER: u8 = 6;

/// One entry of a gossip digest: a statute id and the version held.
pub type DigestEntry = (String, VectorClock);

/// A message of the distributed protocol.
#[derive(Debug, Clone)]
pub enum WireMessage {
    /// A versioned statute (replication).
    Statute(Box<VersionedStatute>),
    /// A gossip digest that asks the receiver to answer with what the
    /// sender lacks and, if the receiver lacks something, a digest reply.
    Digest(Vec<DigestEntry>),
    /// A gossip digest sent in answer to a digest (never answered with
    /// another digest).
    DigestReply(Vec<DigestEntry>),
    /// Stores a statute on a shard server under a sequence number.
    ShardStore {
        /// Request id.
        request: u64,
        /// Global insertion sequence number.
        sequence: u64,
        /// The statute.
        statute: Box<Statute>,
    },
    /// An entailment query to a shard server.
    ShardQuery {
        /// Request id.
        request: u64,
        /// Entity attributes.
        attributes: HashMap<String, String>,
        /// Maximum evaluation depth.
        max_depth: usize,
    },
    /// A shard server's answer to a store or query request.
    ShardAnswer {
        /// The request answered.
        request: u64,
        /// The results (empty for a store) or the server's error.
        outcome: Result<Vec<(u64, EntailmentResult)>, String>,
    },
}

/// Why a message could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("malformed distributed message: {0}")]
pub struct WireError(pub String);

fn bad(reason: impl Into<String>) -> WireError {
    WireError(reason.into())
}

impl WireMessage {
    /// Encodes the message.
    ///
    /// # Errors
    ///
    /// [`WireError`] for a statute without a JSON-LD form (NaN or infinite
    /// numbers, nesting beyond the JSON-LD writer's limit) or a value over
    /// one of this module's bounds.
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        let (kind, body) = match self {
            Self::Statute(v) => (KIND_STATUTE, versioned_to_value(v)?),
            Self::Digest(entries) => (KIND_DIGEST, digest_to_value(entries)?),
            Self::DigestReply(entries) => (KIND_DIGEST_REPLY, digest_to_value(entries)?),
            Self::ShardStore {
                request,
                sequence,
                statute,
            } => (
                KIND_SHARD_STORE,
                json!({
                    "request": request,
                    "sequence": sequence,
                    "statute": statute_value(statute)?,
                }),
            ),
            Self::ShardQuery {
                request,
                attributes,
                max_depth,
            } => {
                if attributes.len() > MAX_ATTRIBUTES {
                    return Err(bad("too many attributes"));
                }
                (
                    KIND_SHARD_QUERY,
                    json!({
                        "request": request,
                        "attributes": attributes,
                        "maxDepth": max_depth,
                    }),
                )
            }
            Self::ShardAnswer { request, outcome } => {
                let body = match outcome {
                    Ok(results) => {
                        if results.len() > MAX_RESULTS {
                            return Err(bad("too many results"));
                        }
                        let items = results
                            .iter()
                            .map(|(seq, r)| result_to_value(*seq, r))
                            .collect::<Result<Vec<_>, _>>()?;
                        json!({"request": request, "results": items})
                    }
                    Err(reason) => json!({"request": request, "error": reason}),
                };
                (KIND_SHARD_ANSWER, body)
            }
        };
        let mut out = Vec::with_capacity(64);
        out.extend_from_slice(MAGIC);
        out.push(WIRE_VERSION);
        out.push(kind);
        serde_json::to_writer(&mut out, &body).map_err(|e| bad(e.to_string()))?;
        Ok(out)
    }

    /// Decodes a message.
    ///
    /// # Errors
    ///
    /// [`WireError`] for anything that is not a well-formed version-1
    /// message within the bounds of this module.
    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        let header = MAGIC.len() + 2;
        if bytes.len() < header || &bytes[..MAGIC.len()] != MAGIC {
            return Err(bad("not a distributed-protocol message"));
        }
        if bytes[MAGIC.len()] != WIRE_VERSION {
            return Err(bad(format!(
                "unsupported wire version {}",
                bytes[MAGIC.len()]
            )));
        }
        let kind = bytes[MAGIC.len() + 1];
        let body: Value =
            serde_json::from_slice(&bytes[header..]).map_err(|e| bad(e.to_string()))?;
        let obj = body
            .as_object()
            .ok_or_else(|| bad("body is not an object"))?;
        match kind {
            KIND_STATUTE => Ok(Self::Statute(Box::new(versioned_from_value(obj)?))),
            KIND_DIGEST => Ok(Self::Digest(digest_from_value(obj)?)),
            KIND_DIGEST_REPLY => Ok(Self::DigestReply(digest_from_value(obj)?)),
            KIND_SHARD_STORE => {
                only_keys(obj, &["request", "sequence", "statute"])?;
                Ok(Self::ShardStore {
                    request: u64_field(obj, "request")?,
                    sequence: u64_field(obj, "sequence")?,
                    statute: Box::new(statute_from(field(obj, "statute")?)?),
                })
            }
            KIND_SHARD_QUERY => {
                only_keys(obj, &["request", "attributes", "maxDepth"])?;
                let attrs = field(obj, "attributes")?
                    .as_object()
                    .ok_or_else(|| bad("attributes is not an object"))?;
                if attrs.len() > MAX_ATTRIBUTES {
                    return Err(bad("too many attributes"));
                }
                let mut attributes = HashMap::with_capacity(attrs.len());
                for (k, v) in attrs {
                    let v = v
                        .as_str()
                        .ok_or_else(|| bad("attribute value is not text"))?;
                    attributes.insert(name(k)?.to_string(), v.to_string());
                }
                let max_depth = usize::try_from(u64_field(obj, "maxDepth")?)
                    .map_err(|_| bad("maxDepth out of range"))?;
                Ok(Self::ShardQuery {
                    request: u64_field(obj, "request")?,
                    attributes,
                    max_depth,
                })
            }
            KIND_SHARD_ANSWER => {
                let request = u64_field(obj, "request")?;
                let outcome = if let Some(error) = obj.get("error") {
                    only_keys(obj, &["request", "error"])?;
                    Err(error
                        .as_str()
                        .ok_or_else(|| bad("error is not text"))?
                        .to_string())
                } else {
                    only_keys(obj, &["request", "results"])?;
                    let items = field(obj, "results")?
                        .as_array()
                        .ok_or_else(|| bad("results is not an array"))?;
                    if items.len() > MAX_RESULTS {
                        return Err(bad("too many results"));
                    }
                    Ok(items
                        .iter()
                        .map(result_from_value)
                        .collect::<Result<Vec<_>, _>>()?)
                };
                Ok(Self::ShardAnswer { request, outcome })
            }
            other => Err(bad(format!("unknown message kind {other}"))),
        }
    }
}

fn field<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a Value, WireError> {
    obj.get(key).ok_or_else(|| bad(format!("missing {key}")))
}

fn only_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), WireError> {
    match obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(bad(format!("unknown member {:?}", truncate(k)))),
        None => Ok(()),
    }
}

fn truncate(s: &str) -> String {
    s.chars().take(64).collect()
}

fn u64_field(obj: &Map<String, Value>, key: &str) -> Result<u64, WireError> {
    field(obj, key)?
        .as_u64()
        .ok_or_else(|| bad(format!("{key} is not an unsigned integer")))
}

fn name(s: &str) -> Result<&str, WireError> {
    if s.len() > MAX_NAME_LEN {
        return Err(bad("name too long"));
    }
    Ok(s)
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Result<&'a str, WireError> {
    name(
        field(obj, key)?
            .as_str()
            .ok_or_else(|| bad(format!("{key} is not text")))?,
    )
}

fn statute_value(statute: &Statute) -> Result<Value, WireError> {
    crate::formats::json_ld::statute_to_value(statute).map_err(|e| bad(e.to_string()))
}

fn statute_from(value: &Value) -> Result<Statute, WireError> {
    crate::formats::json_ld::statute_from_value(value).map_err(|e| bad(e.to_string()))
}

fn clock_to_value(clock: &VectorClock) -> Result<Value, WireError> {
    if clock.clocks.len() > MAX_CLOCK_ENTRIES {
        return Err(bad("vector clock too large"));
    }
    let mut entries: Vec<(&NodeId, &u64)> = clock.clocks.iter().collect();
    entries.sort();
    Ok(Value::Array(
        entries
            .into_iter()
            .map(|(node, counter)| json!([node.as_str(), counter]))
            .collect(),
    ))
}

fn clock_from_value(value: &Value) -> Result<VectorClock, WireError> {
    let items = value
        .as_array()
        .ok_or_else(|| bad("clock is not an array"))?;
    if items.len() > MAX_CLOCK_ENTRIES {
        return Err(bad("vector clock too large"));
    }
    let mut clock = VectorClock::new();
    for item in items {
        let pair = item
            .as_array()
            .filter(|p| p.len() == 2)
            .ok_or_else(|| bad("clock entry is not a pair"))?;
        let node = pair[0]
            .as_str()
            .ok_or_else(|| bad("clock node is not text"))?;
        let counter = pair[1]
            .as_u64()
            .ok_or_else(|| bad("clock counter is not an unsigned integer"))?;
        if clock
            .clocks
            .insert(NodeId::new(name(node)?), counter)
            .is_some()
        {
            return Err(bad("clock names a node twice"));
        }
    }
    Ok(clock)
}

fn versioned_to_value(v: &VersionedStatute) -> Result<Value, WireError> {
    Ok(json!({
        "statute": statute_value(&v.statute)?,
        "clock": clock_to_value(&v.version)?,
        "modifiedBy": v.modified_by.as_str(),
        "timestamp": v.timestamp,
    }))
}

fn versioned_from_value(obj: &Map<String, Value>) -> Result<VersionedStatute, WireError> {
    only_keys(obj, &["statute", "clock", "modifiedBy", "timestamp"])?;
    Ok(VersionedStatute {
        statute: statute_from(field(obj, "statute")?)?,
        version: clock_from_value(field(obj, "clock")?)?,
        modified_by: NodeId::new(str_field(obj, "modifiedBy")?),
        timestamp: u64_field(obj, "timestamp")?,
    })
}

fn digest_to_value(entries: &[DigestEntry]) -> Result<Value, WireError> {
    if entries.len() > MAX_DIGEST_ENTRIES {
        return Err(bad("digest too large"));
    }
    let items = entries
        .iter()
        .map(|(id, clock)| Ok(json!([name(id)?, clock_to_value(clock)?])))
        .collect::<Result<Vec<_>, WireError>>()?;
    Ok(json!({ "entries": items }))
}

fn digest_from_value(obj: &Map<String, Value>) -> Result<Vec<DigestEntry>, WireError> {
    only_keys(obj, &["entries"])?;
    let items = field(obj, "entries")?
        .as_array()
        .ok_or_else(|| bad("entries is not an array"))?;
    if items.len() > MAX_DIGEST_ENTRIES {
        return Err(bad("digest too large"));
    }
    items
        .iter()
        .map(|item| {
            let pair = item
                .as_array()
                .filter(|p| p.len() == 2)
                .ok_or_else(|| bad("digest entry is not a pair"))?;
            let id = pair[0]
                .as_str()
                .ok_or_else(|| bad("statute id is not text"))?;
            Ok((name(id)?.to_string(), clock_from_value(&pair[1])?))
        })
        .collect()
}

fn result_to_value(sequence: u64, r: &EntailmentResult) -> Result<Value, WireError> {
    // The effect travels inside a minimal statute document.
    let carrier = Statute::new(r.statute_id.clone(), String::new(), r.effect.clone());
    Ok(json!({
        "sequence": sequence,
        "carrier": statute_value(&carrier)?,
        "satisfied": r.conditions_satisfied,
        "errors": r.errors,
    }))
}

fn result_from_value(value: &Value) -> Result<(u64, EntailmentResult), WireError> {
    let obj = value
        .as_object()
        .ok_or_else(|| bad("result is not an object"))?;
    only_keys(obj, &["sequence", "carrier", "satisfied", "errors"])?;
    let carrier = statute_from(field(obj, "carrier")?)?;
    let errors = field(obj, "errors")?
        .as_array()
        .ok_or_else(|| bad("errors is not an array"))?
        .iter()
        .map(|e| {
            e.as_str()
                .map(str::to_string)
                .ok_or_else(|| bad("error is not text"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let satisfied = field(obj, "satisfied")?
        .as_bool()
        .ok_or_else(|| bad("satisfied is not a boolean"))?;
    Ok((
        u64_field(obj, "sequence")?,
        EntailmentResult {
            statute_id: carrier.id,
            effect: carrier.effect,
            conditions_satisfied: satisfied,
            errors,
        },
    ))
}
