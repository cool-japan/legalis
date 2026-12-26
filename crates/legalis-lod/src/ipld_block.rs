//! The bytes of IPLD nodes: DAG-JSON, DAG-CBOR, and archives of them (CAR).
//!
//! A content identifier names bytes, so there is exactly one encoding of a
//! node in each format:
//!
//! - [`dag_json`] follows the [DAG-JSON] specification: no white space, map
//!   keys in the order of their UTF-8 bytes, a link as `{"/":"<CID>"}`. These
//!   are the bytes that [`crate::ipld::IpldStore::put`] hashes.
//! - [`dag_cbor`] follows the [DAG-CBOR] specification: definite and shortest
//!   lengths, map keys by length and then by their bytes, a link as a byte
//!   string with tag 42.
//! - [`car`] writes an archive of the version 1 of the [CAR] specification.
//!
//! The members of a map are those of the JSON form of [`IpldData`]; only
//! links differ.
//!
//! [DAG-JSON]: https://ipld.io/specs/codecs/dag-json/spec/
//! [DAG-CBOR]: https://ipld.io/specs/codecs/dag-cbor/spec/
//! [CAR]: https://ipld.io/specs/transport/car/carv1/

use crate::ipld::{Cid, IpldData, IpldValue};
use crate::{LodError, LodResult};
use legalis_crypto::multiformats::{self, encode_varint};
use serde::{Deserialize, Serialize};
use std::fmt::Display;

fn failed(error: impl Display) -> LodError {
    LodError::SerializationError(error.to_string())
}

/// The part of the IPLD data model that the nodes of this crate use.
enum Node<'a> {
    Null,
    Integer(u64),
    Text(&'a str),
    Link(multiformats::Cid),
    List(Vec<Node<'a>>),
    Map(Vec<(&'a str, Node<'a>)>),
}

impl<'a> Node<'a> {
    fn link(cid: &Cid) -> LodResult<Self> {
        cid.to_multiformats().map(Self::Link)
    }

    fn of_value(value: &'a IpldValue) -> LodResult<Self> {
        let tag = |name| ("value_type", Self::Text(name));
        Ok(Self::Map(match value {
            IpldValue::Uri { uri } => vec![tag("Uri"), ("uri", Self::Text(uri))],
            IpldValue::Literal { value, lang } => {
                let lang = lang.as_deref().map_or(Self::Null, Self::Text);
                vec![tag("Literal"), ("value", Self::Text(value)), ("lang", lang)]
            }
            IpldValue::TypedLiteral { value, datatype } => vec![
                tag("TypedLiteral"),
                ("value", Self::Text(value)),
                ("datatype", Self::Text(datatype)),
            ],
            IpldValue::Link { cid } => vec![tag("Link"), ("cid", Self::link(cid)?)],
        }))
    }

    fn of_data(data: &'a IpldData) -> LodResult<Self> {
        let tag = |name| ("type", Self::Text(name));
        Ok(Self::Map(match data {
            IpldData::Triple {
                subject,
                predicate,
                object,
            } => vec![
                tag("Triple"),
                ("subject", Self::Text(subject)),
                ("predicate", Self::Text(predicate)),
                ("object", Self::of_value(object)?),
            ],
            IpldData::Graph { triples } => {
                let links = triples.iter().map(Self::link).collect::<LodResult<_>>()?;
                vec![tag("Graph"), ("triples", Self::List(links))]
            }
            IpldData::NamedGraph {
                name,
                graph_cid,
                metadata,
            } => {
                let entries = metadata
                    .iter()
                    .map(|(key, value)| (key.as_str(), Self::Text(value)));
                vec![
                    tag("NamedGraph"),
                    ("name", Self::Text(name)),
                    ("graph_cid", Self::link(graph_cid)?),
                    ("metadata", Self::Map(entries.collect())),
                ]
            }
            IpldData::Statute {
                id,
                title,
                graph_cid,
            } => vec![
                tag("Statute"),
                ("id", Self::Text(id)),
                ("title", Self::Text(title)),
                ("graph_cid", Self::link(graph_cid)?),
            ],
        }))
    }

    fn write_json(self, out: &mut Vec<u8>) -> LodResult<()> {
        match self {
            Self::Null => out.extend_from_slice(b"null"),
            Self::Integer(number) => out.extend_from_slice(number.to_string().as_bytes()),
            Self::Text(text) => write_json_text(text, out)?,
            Self::Link(cid) => {
                out.extend_from_slice(b"{\"/\":");
                write_json_text(&cid.to_string(), out)?;
                out.push(b'}');
            }
            Self::List(items) => {
                out.push(b'[');
                for (index, item) in items.into_iter().enumerate() {
                    if index > 0 {
                        out.push(b',');
                    }
                    item.write_json(out)?;
                }
                out.push(b']');
            }
            Self::Map(mut entries) => {
                entries.sort_by_key(|(key, _)| key.as_bytes());
                out.push(b'{');
                for (index, (key, item)) in entries.into_iter().enumerate() {
                    if key == "/" {
                        return Err(failed("DAG-JSON reserves the map key \"/\" for links"));
                    }
                    if index > 0 {
                        out.push(b',');
                    }
                    write_json_text(key, out)?;
                    out.push(b':');
                    item.write_json(out)?;
                }
                out.push(b'}');
            }
        }
        Ok(())
    }

    fn write_cbor(self, out: &mut Vec<u8>) {
        match self {
            Self::Null => out.push(0xf6),
            Self::Integer(number) => write_cbor_head(0, number, out),
            Self::Text(text) => {
                write_cbor_head(3, text.len() as u64, out);
                out.extend_from_slice(text.as_bytes());
            }
            Self::Link(cid) => {
                let cid = cid.to_bytes();
                write_cbor_head(6, 42, out);
                write_cbor_head(2, cid.len() as u64 + 1, out);
                // The multibase prefix of binary data.
                out.push(0);
                out.extend_from_slice(&cid);
            }
            Self::List(items) => {
                write_cbor_head(4, items.len() as u64, out);
                for item in items {
                    item.write_cbor(out);
                }
            }
            Self::Map(mut entries) => {
                entries.sort_by_key(|(key, _)| (key.len(), key.as_bytes()));
                write_cbor_head(5, entries.len() as u64, out);
                for (key, item) in entries {
                    Self::Text(key).write_cbor(out);
                    item.write_cbor(out);
                }
            }
        }
    }
}

fn write_json_text(text: &str, out: &mut Vec<u8>) -> LodResult<()> {
    serde_json::to_writer(out, text).map_err(failed)
}

/// The major type and the argument in its shortest form (RFC 8949, 4.2.1).
fn write_cbor_head(major: u8, argument: u64, out: &mut Vec<u8>) {
    let major = major << 5;
    let bytes = argument.to_be_bytes();
    let (info, from) = match argument {
        0..=23 => return out.push(major | bytes[7]),
        24..=0xff => (24, 7),
        0x100..=0xffff => (25, 6),
        0x1_0000..=0xffff_ffff => (26, 4),
        _ => (27, 0),
    };
    out.push(major | info);
    out.extend_from_slice(&bytes[from..]);
}

/// The DAG-JSON encoding of a node.
///
/// # Errors
///
/// [`LodError::InvalidUri`] when a link is no content identifier, and
/// [`LodError::SerializationError`] for a metadata key `"/"`, which the
/// format reserves.
pub fn dag_json(data: &IpldData) -> LodResult<Vec<u8>> {
    let mut out = Vec::new();
    Node::of_data(data)?.write_json(&mut out)?;
    Ok(out)
}

/// The DAG-CBOR encoding of a node.
///
/// # Errors
///
/// [`LodError::InvalidUri`] when a link is no content identifier.
pub fn dag_cbor(data: &IpldData) -> LodResult<Vec<u8>> {
    let mut out = Vec::new();
    Node::of_data(data)?.write_cbor(&mut out);
    Ok(out)
}

/// The nodes that a node refers to, in the order of the data.
pub fn links(data: &IpldData) -> Vec<&Cid> {
    match data {
        IpldData::Triple {
            object: IpldValue::Link { cid },
            ..
        } => vec![cid],
        IpldData::Triple { .. } => Vec::new(),
        IpldData::Graph { triples } => triples.iter().collect(),
        IpldData::NamedGraph { graph_cid, .. } | IpldData::Statute { graph_cid, .. } => {
            vec![graph_cid]
        }
    }
}

/// A CARv1 archive with one root. The blocks are written as they are given;
/// [`crate::ipld::IpldStore::blocks`] gives those below a root.
///
/// # Errors
///
/// [`LodError::SerializationError`] when a block is too large to be written.
pub fn car(
    root: &multiformats::Cid,
    blocks: &[(multiformats::Cid, Vec<u8>)],
) -> LodResult<Vec<u8>> {
    let mut header = Vec::new();
    Node::Map(vec![
        ("roots", Node::List(vec![Node::Link(root.clone())])),
        ("version", Node::Integer(1)),
    ])
    .write_cbor(&mut header);
    let mut out = Vec::new();
    encode_varint(header.len() as u64, &mut out).map_err(failed)?;
    out.extend_from_slice(&header);
    for (cid, block) in blocks {
        let cid = cid.to_bytes();
        encode_varint((cid.len() + block.len()) as u64, &mut out).map_err(failed)?;
        out.extend_from_slice(&cid);
        out.extend_from_slice(block);
    }
    Ok(out)
}

/// The bytes that releases up to 0.1.6 hashed for the identifier of a node
/// that is no named graph: JSON with the members in the order of the type,
/// and links as objects.
pub(crate) fn legacy_block(cid: &Cid, data: &IpldData) -> Option<Vec<u8>> {
    serde_json::to_vec(data)
        .ok()
        .filter(|json| cid.matches(json))
}

/// The members of a JSON object of strings, in their order.
#[derive(Debug, Clone, Default)]
pub(crate) struct Entries(Vec<(String, String)>);

impl Serialize for Entries {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
    }
}

impl<'de> Deserialize<'de> for Entries {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Members;
        impl<'de> serde::de::Visitor<'de> for Members {
            type Value = Entries;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object of strings")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Entries, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Entries(entries))
            }
        }
        deserializer.deserialize_map(Members)
    }
}

/// The order of the metadata of a 0.1.6 node with more entries than this is
/// not found by trial.
const MAX_LEGACY_METADATA: usize = 6;

/// A named graph of a release up to 0.1.6, which hashed the metadata in the
/// arbitrary order of a hash map. Its JSON is what that release hashed.
#[derive(Debug, Serialize)]
pub(crate) struct LegacyNamedGraph {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
    graph_cid: Cid,
    metadata: Entries,
}

impl LegacyNamedGraph {
    pub(crate) fn block(&self) -> Option<Vec<u8>> {
        serde_json::to_vec(self).ok()
    }

    /// The named graph with its metadata in the order that gives the
    /// identifier: the order of `document`, when the node was read from one,
    /// or else any other for up to six entries.
    pub(crate) fn matching(cid: &Cid, data: &IpldData, document: Entries) -> Option<Self> {
        let IpldData::NamedGraph {
            name,
            graph_cid,
            metadata,
        } = data
        else {
            return None;
        };
        let mut graph = Self {
            kind: "NamedGraph",
            name: name.clone(),
            graph_cid: graph_cid.clone(),
            metadata: document,
        };
        let matches = |graph: &Self| graph.block().is_some_and(|block| cid.matches(&block));
        let entries = &graph.metadata.0;
        // A member that is there twice is once in the data.
        let same = entries.len() == metadata.len()
            && entries.iter().all(|(k, v)| metadata.get(k) == Some(v));
        if same && matches(&graph) {
            return Some(graph);
        }
        if metadata.len() > MAX_LEGACY_METADATA {
            return None;
        }
        let entries = metadata.iter().map(|(k, v)| (k.clone(), v.clone()));
        graph.metadata = Entries(entries.collect());
        // Heap's algorithm, without recursion.
        let mut counters = vec![0; metadata.len()];
        let mut found = matches(&graph);
        let mut at = 1;
        while !found && at < metadata.len() {
            if counters[at] < at {
                let other = if at % 2 == 0 { 0 } else { counters[at] };
                graph.metadata.0.swap(other, at);
                found = matches(&graph);
                counters[at] += 1;
                at = 1;
            } else {
                counters[at] = 0;
                at += 1;
            }
        }
        found.then_some(graph)
    }
}

#[cfg(test)]
mod tests;
