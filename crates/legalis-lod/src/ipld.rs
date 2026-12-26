//! IPLD (InterPlanetary Linked Data) support for legal knowledge graphs.
//!
//! This module provides content-addressed RDF storage using IPLD data structures,
//! enabling decentralized legal data storage and retrieval.

use crate::ipld_block::{Entries, LegacyNamedGraph};
use crate::{LodError, LodResult, RdfValue, Triple, ipld_block};
use legalis_crypto::multiformats::{self, Multicodec, Multihash};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

/// The hash and the codec of a content identifier (CID).
///
/// [`Cid::from_bytes`] and [`Cid::parse`] make real ones, and
/// [`Cid::to_multiformats`] gives the CID as other IPFS software knows it.
/// [`Cid::new`] takes any text.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Cid {
    /// Base58-encoded multihash. Identifiers that releases up to 0.1.6 made
    /// have a hexadecimal SHA-256 digest here.
    pub hash: String,
    /// Codec identifier (e.g., "dag-cbor", "dag-json")
    pub codec: String,
}

impl Cid {
    /// Creates a new CID from hash and codec.
    pub fn new(hash: impl Into<String>, codec: impl Into<String>) -> Self {
        Self {
            hash: hash.into(),
            codec: codec.into(),
        }
    }

    /// Generates a CID from content using SHA-256.
    pub fn from_bytes(content: &[u8], codec: impl Into<String>) -> Self {
        let digest = legalis_crypto::hash::sha256(content);
        // The multihash of a SHA-256 digest: code 0x12, length 32.
        let mut multihash = vec![0x12, 0x20];
        multihash.extend_from_slice(digest.as_bytes());
        Self::new(
            legalis_crypto::encoding::base58btc_encode(&multihash),
            codec,
        )
    }

    /// Parses the text of a CID, such as `bagu…` or `Qm…`.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when it is none, or its codec has no name.
    pub fn parse(text: &str) -> LodResult<Self> {
        let invalid = |e: &dyn fmt::Display| LodError::InvalidUri(format!("CID {text:?}: {e}"));
        let cid = multiformats::Cid::parse(text).map_err(|e| invalid(&e))?;
        let codec = Multicodec::from_code(cid.codec()).map_err(|e| invalid(&e))?;
        let hash = legalis_crypto::encoding::base58btc_encode(&cid.hash().to_bytes());
        Ok(Self::new(hash, codec.name()))
    }

    /// The CID, version 1. Its `Display` form is the text to give to others.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the hash is no multihash or the codec is
    /// not known.
    pub fn to_multiformats(&self) -> LodResult<multiformats::Cid> {
        let invalid = |e: &dyn fmt::Display| LodError::InvalidUri(format!("CID {self}: {e}"));
        let codec = Multicodec::from_name(&self.codec).map_err(|e| invalid(&e))?;
        let hash = if self.hash.len() == 64 {
            let mut multihash = vec![0x12, 0x20];
            let digest = legalis_crypto::encoding::hex_decode(&self.hash);
            multihash.extend(digest.map_err(|e| invalid(&e))?);
            multihash
        } else {
            legalis_crypto::encoding::base58btc_decode(&self.hash).map_err(|e| invalid(&e))?
        };
        let hash = Multihash::from_bytes(&hash).map_err(|e| invalid(&e))?;
        multiformats::Cid::v1_with_code(codec.code(), hash).map_err(|e| invalid(&e))
    }

    /// This identifier as releases up to 0.1.6 wrote it, with a hexadecimal
    /// digest, or the other way round. `None` when it is no SHA-256 digest.
    fn other_spelling(&self) -> Option<Self> {
        let cid = self.to_multiformats().ok()?;
        let digest = cid.hash().digest();
        if self.hash.len() == 64 {
            let hash = legalis_crypto::encoding::base58btc_encode(&cid.hash().to_bytes());
            Some(Self::new(hash, self.codec.clone()))
        } else if cid.hash().code() == 0x12 {
            let hash = legalis_crypto::encoding::hex_encode(digest);
            Some(Self::new(hash, self.codec.clone()))
        } else {
            None
        }
    }

    /// The keys under which maps of this crate may hold this identifier: its
    /// own text, and that of its other spelling.
    pub(crate) fn keys(&self) -> impl Iterator<Item = String> {
        let other = self.other_spelling().map(|cid| cid.to_string());
        std::iter::once(self.to_string()).chain(other)
    }

    /// Whether this is the identifier of `content`.
    pub fn matches(&self, content: &[u8]) -> bool {
        self.to_multiformats()
            .is_ok_and(|cid| cid.verify(content).is_ok())
    }
}

impl fmt::Display for Cid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.codec, self.hash)
    }
}

/// IPLD node representing a legal resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpldNode {
    /// Content identifier for this node
    pub cid: Cid,
    /// Node data
    pub data: IpldData,
}

/// IPLD data types for legal resources.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum IpldData {
    /// RDF triple stored as IPLD
    Triple {
        subject: String,
        predicate: String,
        object: IpldValue,
    },
    /// Collection of triples (graph)
    Graph { triples: Vec<Cid> },
    /// Named graph with metadata
    NamedGraph {
        name: String,
        graph_cid: Cid,
        metadata: HashMap<String, String>,
    },
    /// Legal statute representation
    Statute {
        id: String,
        title: String,
        graph_cid: Cid,
    },
}

/// IPLD value representation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "value_type")]
pub enum IpldValue {
    /// URI reference, or a blank node as `_:label`, which is no URI
    Uri { uri: String },
    /// String literal
    Literal { value: String, lang: Option<String> },
    /// Typed literal
    TypedLiteral { value: String, datatype: String },
    /// Link to another IPLD node
    Link { cid: Cid },
}

impl From<&RdfValue> for IpldValue {
    fn from(value: &RdfValue) -> Self {
        match value {
            RdfValue::Uri(uri) => IpldValue::Uri { uri: uri.clone() },
            RdfValue::Literal(s, lang) => IpldValue::Literal {
                value: s.clone(),
                lang: lang.clone(),
            },
            RdfValue::TypedLiteral(s, dtype) => IpldValue::TypedLiteral {
                value: s.clone(),
                datatype: dtype.clone(),
            },
            RdfValue::BlankNode(id) => IpldValue::Uri {
                uri: format!("_:{}", id.strip_prefix("_:").unwrap_or(id)),
            },
        }
    }
}

/// IPLD store for content-addressed RDF storage.
#[derive(Debug)]
pub struct IpldStore {
    /// Storage for IPLD nodes indexed by CID
    nodes: HashMap<String, IpldNode>,
    /// The named graphs among them that a release up to 0.1.6 made, with
    /// their metadata in the order it hashed.
    legacy: HashMap<String, LegacyNamedGraph>,
}

/// A node as [`IpldStore::export_json`] writes it.
#[derive(Serialize)]
struct ExportedNode<'a> {
    cid: &'a Cid,
    data: ExportedData<'a>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum ExportedData<'a> {
    Current(&'a IpldData),
    Legacy(&'a LegacyNamedGraph),
}

/// The order of the metadata of an exported node, which [`IpldData`] loses.
#[derive(Deserialize)]
struct NodeOrder {
    data: DataOrder,
}

#[derive(Deserialize)]
struct DataOrder {
    #[serde(default)]
    metadata: Entries,
}

impl IpldStore {
    /// Creates a new IPLD store.
    pub fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            legacy: HashMap::new(),
        }
    }

    /// Stores an IPLD node and returns its CID, that of the node as a
    /// DAG-JSON block ([`ipld_block::dag_json`]).
    ///
    /// # Errors
    ///
    /// Those of [`ipld_block::dag_json`]: a link that is no CID, or a
    /// metadata key `"/"`.
    pub fn put(&mut self, data: IpldData) -> LodResult<Cid> {
        let cid = Cid::from_bytes(&ipld_block::dag_json(&data)?, "dag-json");

        let node = IpldNode {
            cid: cid.clone(),
            data,
        };

        self.nodes.insert(cid.to_string(), node);
        Ok(cid)
    }

    /// Retrieves an IPLD node by CID. Nodes of releases up to 0.1.6 are found
    /// under either spelling of their digest.
    pub fn get(&self, cid: &Cid) -> Option<&IpldNode> {
        cid.keys().find_map(|key| self.nodes.get(&key))
    }

    /// Whether the store has the data of a CID and they still match it. The
    /// nodes it refers to are not looked at: see [`Self::check`].
    pub fn verify(&self, cid: &Cid) -> bool {
        self.block(cid).is_ok()
    }

    /// The bytes of the block with this CID. They hash to the CID; for a node
    /// of a release up to 0.1.6 they are the JSON text that release hashed.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the store does not have the node, and
    /// [`LodError::SerializationError`] when its data do not match the CID or
    /// the CID is not one of DAG-JSON.
    pub fn block(&self, cid: &Cid) -> LodResult<Vec<u8>> {
        let node = self
            .get(cid)
            .ok_or_else(|| LodError::InvalidUri(format!("CID not found: {cid}")))?;
        if cid.codec != "dag-json" {
            return Err(LodError::SerializationError(format!(
                "the CID {cid} is of another format than the nodes of this store"
            )));
        }
        let legacy = self.legacy.get(&node.cid.to_string());
        if let Some(block) = legacy.and_then(LegacyNamedGraph::block) {
            return Ok(block);
        }
        ipld_block::dag_json(&node.data)
            .ok()
            .filter(|block| cid.matches(block))
            .or_else(|| match &node.data {
                IpldData::NamedGraph { .. } => None,
                data => ipld_block::legacy_block(cid, data),
            })
            .ok_or_else(|| {
                LodError::SerializationError(format!("the stored data do not match the CID {cid}"))
            })
    }

    /// Visits the block of `root` and those of all nodes below it, each
    /// once, a node before those it refers to.
    fn visit(&self, root: &Cid, mut each: impl FnMut(multiformats::Cid, Vec<u8>)) -> LodResult<()> {
        let mut seen = HashSet::new();
        let mut open = vec![root];
        while let Some(cid) = open.pop() {
            let id = cid.to_multiformats()?;
            if !seen.insert(id.to_bytes()) {
                continue;
            }
            each(id, self.block(cid)?);
            if let Some(node) = self.get(cid) {
                open.extend(ipld_block::links(&node.data).into_iter().rev());
            }
        }
        Ok(())
    }

    /// Checks that the store has the node and every node below it, and that
    /// all of them match their CIDs.
    ///
    /// # Errors
    ///
    /// Those of [`Self::block`], for the first node that is missing or
    /// changed.
    pub fn check(&self, root: &Cid) -> LodResult<()> {
        self.visit(root, |_, _| {})
    }

    /// The blocks of a node and of every node below it, each once, a node
    /// before those it refers to.
    ///
    /// # Errors
    ///
    /// Those of [`Self::check`].
    pub fn blocks(&self, root: &Cid) -> LodResult<Vec<(multiformats::Cid, Vec<u8>)>> {
        let mut blocks = Vec::new();
        self.visit(root, |cid, block| blocks.push((cid, block)))?;
        Ok(blocks)
    }

    /// Stores a triple as an IPLD node.
    pub fn put_triple(&mut self, triple: &Triple) -> LodResult<Cid> {
        let data = IpldData::Triple {
            subject: triple.subject.clone(),
            predicate: triple.predicate.clone(),
            object: IpldValue::from(&triple.object),
        };
        self.put(data)
    }

    /// Stores a collection of triples as a graph.
    pub fn put_graph(&mut self, triples: &[Triple]) -> LodResult<Cid> {
        let mut triple_cids = Vec::new();

        for triple in triples {
            let cid = self.put_triple(triple)?;
            triple_cids.push(cid);
        }

        let data = IpldData::Graph {
            triples: triple_cids,
        };
        self.put(data)
    }

    /// Retrieves all triples from a graph CID. A link as the object of a
    /// triple comes back as the URI `ipld://<CID>`.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when the store does not have the graph or one
    /// of its triples, or the CID is one of something else.
    pub fn get_graph(&self, cid: &Cid) -> LodResult<Vec<Triple>> {
        let node = |cid: &Cid| {
            self.get(cid)
                .ok_or_else(|| LodError::InvalidUri(format!("CID not found: {cid}")))
        };
        let IpldData::Graph { triples } = &node(cid)?.data else {
            return Err(LodError::InvalidUri("Not a graph CID".to_string()));
        };
        triples
            .iter()
            .map(|cid| match &node(cid)?.data {
                IpldData::Triple {
                    subject,
                    predicate,
                    object,
                } => Ok(Triple {
                    subject: subject.clone(),
                    predicate: predicate.clone(),
                    object: ipld_value_to_rdf(object)?,
                }),
                _ => Err(LodError::InvalidUri(format!(
                    "the graph refers to {cid}, which is no triple"
                ))),
            })
            .collect()
    }

    /// Returns the number of nodes in the store.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns true if the store is empty.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Lists all CIDs in the store.
    pub fn list_cids(&self) -> Vec<Cid> {
        self.nodes.values().map(|node| node.cid.clone()).collect()
    }

    /// Exports the entire store as JSON.
    pub fn export_json(&self) -> LodResult<String> {
        let nodes: BTreeMap<&String, ExportedNode<'_>> = self
            .nodes
            .iter()
            .map(|(key, node)| {
                let legacy = self.legacy.get(key).map(ExportedData::Legacy);
                let data = legacy.unwrap_or(ExportedData::Current(&node.data));
                let cid = &node.cid;
                (key, ExportedNode { cid, data })
            })
            .collect();
        serde_json::to_string_pretty(&nodes)
            .map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Imports a store from JSON, that of [`Self::export_json`] or of a
    /// release up to 0.1.6. Every node has to match its CID. Whether the
    /// nodes it refers to are there as well is not asked: see
    /// [`Self::check`].
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the text is not such JSON, or
    /// names the first node that does not match;
    /// [`Self::import_json_partly`] takes the others.
    pub fn import_json(json: &str) -> LodResult<Self> {
        let (store, refused) = Self::import_json_partly(json)?;
        match refused.into_iter().next() {
            None => Ok(store),
            Some((_, error)) => Err(error),
        }
    }

    /// Imports the nodes that match their CIDs, and says which do not.
    ///
    /// Refusing a node need not mean that somebody changed it. Release 0.1.6
    /// hashed the metadata of a named graph in an arbitrary order. An export
    /// of the store that made the graph has that order; when 0.1.6 imported
    /// it and exported it again, the order was lost. It is found by trial for
    /// up to six entries. A graph with more is refused, but the graph it
    /// names is imported and can be given a new name.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the text is not the JSON of a
    /// store.
    pub fn import_json_partly(json: &str) -> LodResult<(Self, BTreeMap<String, LodError>)> {
        let invalid = |e: serde_json::Error| LodError::SerializationError(e.to_string());
        let nodes: HashMap<String, IpldNode> = serde_json::from_str(json).map_err(invalid)?;
        let mut orders: HashMap<String, NodeOrder> = serde_json::from_str(json).map_err(invalid)?;
        let mut store = Self::new();
        let mut refused = BTreeMap::new();
        for (key, node) in nodes {
            let order = orders.remove(&key).map(|order| order.data.metadata);
            if let Err(error) = store.import_node(&key, node, order.unwrap_or_default()) {
                refused.insert(key, error);
            }
        }
        Ok((store, refused))
    }

    fn import_node(&mut self, key: &str, node: IpldNode, order: Entries) -> LodResult<()> {
        let cid = node.cid.clone();
        let own = cid.to_string();
        if own != key {
            return Err(LodError::SerializationError(format!(
                "the node {cid} is stored as {key:?}"
            )));
        }
        let current = ipld_block::dag_json(&node.data).is_ok_and(|block| cid.matches(&block));
        if !current && let IpldData::NamedGraph { .. } = &node.data {
            let graph = LegacyNamedGraph::matching(&cid, &node.data, order);
            self.legacy.extend(graph.map(|graph| (own.clone(), graph)));
        }
        self.nodes.insert(own.clone(), node);
        self.block(&cid).map(|_| ()).inspect_err(|_| {
            self.nodes.remove(&own);
            self.legacy.remove(&own);
        })
    }

    /// Imports nodes as they are, for tests of what finds changed ones.
    #[cfg(test)]
    pub(crate) fn import_unchecked(json: &str) -> Self {
        let nodes = serde_json::from_str(json).expect("nodes");
        let legacy = HashMap::new();
        Self { nodes, legacy }
    }
}

impl Default for IpldStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts an IPLD value back to RDF value. Stores of releases up to 0.1.6
/// have blank nodes as literals `_:label`, which cannot be told from text.
fn ipld_value_to_rdf(value: &IpldValue) -> LodResult<RdfValue> {
    Ok(match value {
        IpldValue::Uri { uri } => match uri.strip_prefix("_:") {
            Some(label) => RdfValue::BlankNode(label.to_string()),
            None => RdfValue::Uri(uri.clone()),
        },
        IpldValue::Literal { value, lang } => RdfValue::Literal(value.clone(), lang.clone()),
        IpldValue::TypedLiteral { value, datatype } => {
            RdfValue::TypedLiteral(value.clone(), datatype.clone())
        }
        IpldValue::Link { cid } => RdfValue::Uri(format!("ipld://{}", cid.to_multiformats()?)),
    })
}

/// IPLD path for traversing linked data structures.
#[derive(Debug, Clone)]
pub struct IpldPath {
    /// Path segments
    segments: Vec<String>,
}

impl IpldPath {
    /// Creates a new IPLD path from a string.
    pub fn new(path: &str) -> Self {
        let segments = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        Self { segments }
    }

    /// Traverses the path in the IPLD store.
    pub fn traverse(&self, store: &IpldStore, start_cid: &Cid) -> LodResult<Option<IpldNode>> {
        let mut current_cid = start_cid.clone();

        for segment in &self.segments {
            let node = store
                .get(&current_cid)
                .ok_or_else(|| LodError::InvalidUri(format!("CID not found: {}", current_cid)))?;

            // Navigate based on segment
            match &node.data {
                IpldData::Triple {
                    object: IpldValue::Link { cid },
                    ..
                } => {
                    current_cid = cid.clone();
                }
                IpldData::NamedGraph { graph_cid, .. } if segment == "graph" => {
                    current_cid = graph_cid.clone();
                }
                _ => return Ok(None),
            }
        }

        Ok(store.get(&current_cid).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cid_creation() {
        let cid = Cid::new("QmTest123", "dag-json");
        assert_eq!(cid.hash, "QmTest123");
        assert_eq!(cid.codec, "dag-json");
    }

    #[test]
    fn test_cid_from_bytes() {
        let content = b"hello world";
        let cid = Cid::from_bytes(content, "dag-json");
        assert_eq!(cid.codec, "dag-json");
        assert!(!cid.hash.is_empty());

        // Same content should produce same CID
        let cid2 = Cid::from_bytes(content, "dag-json");
        assert_eq!(cid.hash, cid2.hash);
    }

    #[test]
    fn a_cid_is_the_one_others_compute() {
        // CIDv1, raw, SHA-256 of "hello world"; computed with another program.
        let cid = Cid::from_bytes(b"hello world", "raw");
        let text = cid.to_multiformats().unwrap().to_string();
        assert_eq!(
            text,
            "bafkreifzjut3te2nhyekklss27nh3k72ysco7y32koao5eei66wof36n5e"
        );
        assert_eq!(Cid::parse(&text).unwrap(), cid);
        assert!(cid.matches(b"hello world") && !cid.matches(b"hello"));
        let old = Cid::new(legalis_crypto::hash::sha256(b"hello world").to_hex(), "raw");
        assert!(old.matches(b"hello world"));
        assert!(Cid::new("QmTest123", "raw").to_multiformats().is_err());
        assert!(!Cid::new("QmTest123", "raw").matches(b""));
    }

    #[test]
    fn a_store_of_an_older_release_is_read() {
        // As 0.1.6 wrote it: members in the order of the type, a hexadecimal
        // digest.
        let data = r#"{"type":"Triple","subject":"ex:s","predicate":"ex:p","object":{"value_type":"Uri","uri":"ex:o"}}"#;
        let hash = legalis_crypto::hash::sha256(data.as_bytes()).to_hex();
        let json = format!(
            r#"{{"dag-json/{hash}":{{"cid":{{"hash":"{hash}","codec":"dag-json"}},"data":{data}}}}}"#
        );
        let store = IpldStore::import_json(&json).unwrap();
        let old = Cid::new(hash, "dag-json");
        let new = Cid::from_bytes(data.as_bytes(), "dag-json");
        assert_ne!(old, new);
        for cid in [old, new] {
            assert!(store.get(&cid).is_some() && store.verify(&cid));
        }
    }

    proptest::proptest! {
        #[test]
        fn no_text_makes_a_cid_panic(at in 0usize..59, new in proptest::char::any(), text in ".{0,80}") {
            let good = Cid::from_bytes(b"x", "raw").to_multiformats().unwrap().to_string();
            let changed: String = good.chars().enumerate().map(|(i, c)| if i == at { new } else { c }).collect();
            for text in [changed, text] {
                if let Ok(cid) = Cid::parse(&text) {
                    let again = cid.to_multiformats().unwrap().to_string();
                    proptest::prop_assert_eq!(Cid::parse(&again).unwrap(), cid);
                }
                let any = Cid::new(text.clone(), "dag-json");
                proptest::prop_assert!(any.keys().next().is_some());
                proptest::prop_assert!(!any.matches(text.as_bytes()));
            }
        }
    }

    #[test]
    fn changed_data_do_not_match_their_cid() {
        let mut store = IpldStore::new();
        let triple = Triple {
            subject: "ex:s".to_string(),
            predicate: "ex:p".to_string(),
            object: RdfValue::string("original"),
        };
        let cid = store.put_triple(&triple).unwrap();
        assert!(store.verify(&cid));
        let changed = store.export_json().unwrap().replace("original", "changed");
        let changed = IpldStore::import_unchecked(&changed);
        assert!(changed.get(&cid).is_some() && !changed.verify(&cid));
    }

    #[test]
    fn test_ipld_store_basic() {
        let mut store = IpldStore::new();
        assert!(store.is_empty());

        let data = IpldData::Triple {
            subject: "s".to_string(),
            predicate: "p".to_string(),
            object: IpldValue::Literal {
                value: "o".to_string(),
                lang: None,
            },
        };

        let cid = store.put(data).unwrap();
        assert_eq!(store.len(), 1);
        assert!(store.get(&cid).is_some());
    }

    #[test]
    fn test_put_triple() {
        let mut store = IpldStore::new();

        let triple = Triple {
            subject: "ex:subject".to_string(),
            predicate: "ex:predicate".to_string(),
            object: RdfValue::string("object"),
        };

        let cid = store.put_triple(&triple).unwrap();
        assert!(store.get(&cid).is_some());
    }

    #[test]
    fn test_put_get_graph() {
        let mut store = IpldStore::new();

        let triples = vec![
            Triple {
                subject: "ex:s1".to_string(),
                predicate: "ex:p1".to_string(),
                object: RdfValue::string("o1"),
            },
            Triple {
                subject: "ex:s2".to_string(),
                predicate: "ex:p2".to_string(),
                object: RdfValue::integer(42),
            },
        ];

        let graph_cid = store.put_graph(&triples).unwrap();
        let retrieved = store.get_graph(&graph_cid).unwrap();

        assert_eq!(retrieved.len(), 2);
        assert_eq!(retrieved[0].subject, "ex:s1");
        assert_eq!(retrieved[1].subject, "ex:s2");
    }

    #[test]
    fn test_ipld_value_conversion() {
        let uri_value = RdfValue::Uri("http://example.org".to_string());
        let ipld = IpldValue::from(&uri_value);

        match ipld {
            IpldValue::Uri { uri } => assert_eq!(uri, "http://example.org"),
            _ => panic!("Wrong conversion"),
        }
    }

    #[test]
    fn test_export_import_json() {
        let mut store = IpldStore::new();

        let triple = Triple {
            subject: "ex:subject".to_string(),
            predicate: "ex:predicate".to_string(),
            object: RdfValue::string("object"),
        };

        store.put_triple(&triple).unwrap();

        let json = store.export_json().unwrap();
        let imported = IpldStore::import_json(&json).unwrap();

        assert_eq!(store.len(), imported.len());
    }

    #[test]
    fn test_list_cids() {
        let mut store = IpldStore::new();

        let triple1 = Triple {
            subject: "ex:s1".to_string(),
            predicate: "ex:p1".to_string(),
            object: RdfValue::string("o1"),
        };

        let triple2 = Triple {
            subject: "ex:s2".to_string(),
            predicate: "ex:p2".to_string(),
            object: RdfValue::string("o2"),
        };

        store.put_triple(&triple1).unwrap();
        store.put_triple(&triple2).unwrap();

        let cids = store.list_cids();
        assert_eq!(cids.len(), 2);
    }

    #[test]
    fn test_ipld_path() {
        let path = IpldPath::new("/graph/triples");
        assert_eq!(path.segments.len(), 2);
        assert_eq!(path.segments[0], "graph");
        assert_eq!(path.segments[1], "triples");
    }

    #[test]
    fn test_named_graph() {
        let mut store = IpldStore::new();

        let triples = vec![Triple {
            subject: "ex:s".to_string(),
            predicate: "ex:p".to_string(),
            object: RdfValue::string("o"),
        }];

        let graph_cid = store.put_graph(&triples).unwrap();

        let mut metadata = HashMap::new();
        metadata.insert("title".to_string(), "Test Graph".to_string());

        let named_graph = IpldData::NamedGraph {
            name: "test-graph".to_string(),
            graph_cid,
            metadata,
        };

        let cid = store.put(named_graph).unwrap();
        let node = store.get(&cid).unwrap();

        match &node.data {
            IpldData::NamedGraph { name, .. } => assert_eq!(name, "test-graph"),
            _ => panic!("Wrong node type"),
        }
    }
}
