//! Content-addressed RDF storage using cryptographic hashing.
//!
//! This module provides immutable, content-addressed storage for legal knowledge graphs,
//! enabling decentralized and verifiable data management.

use crate::ipld::{Cid, IpldStore};
use crate::{LodError, LodResult, Namespaces, Triple, ipld_block};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Content-addressed RDF store.
///
/// This store uses cryptographic hashes (CIDs) to address RDF resources,
/// making them immutable and verifiable.
#[derive(Debug)]
pub struct ContentAddressedStore {
    /// Underlying IPLD store
    ipld: IpldStore,
    /// Index mapping resource URIs to CIDs
    uri_index: HashMap<String, Cid>,
    /// Index mapping graph names to CIDs
    graph_index: HashMap<String, Cid>,
}

impl ContentAddressedStore {
    /// Creates a new content-addressed store.
    pub fn new() -> Self {
        Self {
            ipld: IpldStore::new(),
            uri_index: HashMap::new(),
            graph_index: HashMap::new(),
        }
    }

    /// Stores triples and returns the content identifier.
    pub fn put_triples(&mut self, triples: &[Triple]) -> LodResult<Cid> {
        self.ipld.put_graph(triples)
    }

    /// Stores a named graph and returns its CID.
    pub fn put_named_graph(
        &mut self,
        name: impl Into<String>,
        triples: &[Triple],
    ) -> LodResult<Cid> {
        let name = name.into();
        let graph_cid = self.ipld.put_graph(triples)?;

        // Create named graph
        let named_graph = crate::ipld::IpldData::NamedGraph {
            name: name.clone(),
            graph_cid,
            metadata: HashMap::new(),
        };

        let cid = self.ipld.put(named_graph)?;
        self.graph_index.insert(name, cid.clone());

        Ok(cid)
    }

    /// Retrieves triples by CID.
    pub fn get_triples(&self, cid: &Cid) -> LodResult<Vec<Triple>> {
        self.ipld.get_graph(cid)
    }

    /// Retrieves a named graph by name.
    pub fn get_named_graph(&self, name: &str) -> LodResult<Vec<Triple>> {
        let cid = self
            .graph_index
            .get(name)
            .ok_or_else(|| LodError::InvalidUri(format!("Graph not found: {}", name)))?;

        // Get the named graph node
        let node = self
            .ipld
            .get(cid)
            .ok_or_else(|| LodError::InvalidUri(format!("CID not found: {}", cid)))?;

        // Extract graph CID and retrieve triples
        match &node.data {
            crate::ipld::IpldData::NamedGraph { graph_cid, .. } => self.ipld.get_graph(graph_cid),
            _ => Err(LodError::InvalidUri("Not a named graph".to_string())),
        }
    }

    /// Associates a URI with a CID.
    pub fn index_uri(&mut self, uri: impl Into<String>, cid: Cid) {
        self.uri_index.insert(uri.into(), cid);
    }

    /// Retrieves a CID by URI.
    pub fn resolve_uri(&self, uri: &str) -> Option<&Cid> {
        self.uri_index.get(uri)
    }

    /// Lists all graph names.
    pub fn list_graphs(&self) -> Vec<String> {
        self.graph_index.keys().cloned().collect()
    }

    /// Returns the number of stored graphs.
    pub fn graph_count(&self) -> usize {
        self.graph_index.len()
    }

    /// Returns the total number of IPLD nodes.
    pub fn node_count(&self) -> usize {
        self.ipld.len()
    }

    /// Whether the store has the node of a CID and every node below it, and
    /// the data of all of them match their CIDs.
    pub fn verify(&self, cid: &Cid) -> bool {
        self.check(cid).is_ok()
    }

    /// [`Self::verify`], saying what is wrong.
    ///
    /// # Errors
    ///
    /// Names the first node that is missing or does not match, see
    /// [`IpldStore::check`].
    pub fn check(&self, cid: &Cid) -> LodResult<()> {
        self.ipld.check(cid)
    }
}

impl Default for ContentAddressedStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Content-addressed export format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaFormat {
    /// CAR (Content Addressable aRchive) format
    Car,
    /// IPLD DAG-JSON format
    DagJson,
    /// IPLD DAG-CBOR format
    DagCbor,
}

impl CaFormat {
    /// Returns the file extension for this format.
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Car => "car",
            Self::DagJson => "json",
            Self::DagCbor => "cbor",
        }
    }

    /// Returns the MIME type for this format.
    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Car => "application/vnd.ipld.car",
            Self::DagJson => "application/vnd.ipld.dag-json",
            Self::DagCbor => "application/vnd.ipld.dag-cbor",
        }
    }
}

/// Exporter for content-addressed RDF.
///
/// ```
/// use legalis_lod::content_addressed::{CaExporter, CaFormat, ContentAddressedStore};
/// use legalis_lod::{RdfValue, Triple};
///
/// let mut store = ContentAddressedStore::new();
/// let cid = store.put_triples(&[Triple {
///     subject: "https://example.org/statute/1".to_string(),
///     predicate: "http://purl.org/dc/terms/title".to_string(),
///     object: RdfValue::string("Civil Code"),
/// }])?;
/// // The graph and its triples, to be given to `ipfs dag import`.
/// let archive = CaExporter::new(CaFormat::Car).export_bytes(&store, &cid)?;
/// assert!(archive.len() > 100);
/// # Ok::<(), legalis_lod::LodError>(())
/// ```
pub struct CaExporter {
    /// Format for export
    format: CaFormat,
}

impl CaExporter {
    /// Creates a new content-addressed exporter.
    pub fn new(format: CaFormat) -> Self {
        Self { format }
    }

    /// Has no effect: a block has the names that were stored, or it would
    /// have another identifier.
    #[deprecated(
        since = "0.1.7",
        note = "blocks do not depend on namespaces; expand the names before storing the triples"
    )]
    pub fn with_namespaces(self, _namespaces: Namespaces) -> Self {
        self
    }

    /// Exports a node as text, which only DAG-JSON is. See
    /// [`Self::export_bytes`].
    ///
    /// # Errors
    ///
    /// Those of [`Self::export_bytes`], and an error for which
    /// [`LodError::is_unsupported`] is true for the binary formats.
    pub fn export(&self, store: &ContentAddressedStore, cid: &Cid) -> LodResult<String> {
        match self.format {
            CaFormat::DagJson => String::from_utf8(self.export_bytes(store, cid)?)
                .map_err(|e| LodError::SerializationError(e.to_string())),
            CaFormat::Car | CaFormat::DagCbor => Err(LodError::unsupported(format!(
                "{:?} is a binary format and no text; use `export_bytes`",
                self.format
            ))),
        }
    }

    /// Exports a node:
    ///
    /// - [`CaFormat::DagJson`]: the block with this identifier, as `ipfs dag
    ///   get` shows it. A graph has links to its triples, not the triples.
    /// - [`CaFormat::DagCbor`]: the same node, with the same links, as a
    ///   DAG-CBOR block. These bytes have an identifier of their own:
    ///   `Cid::from_bytes(&bytes, "dag-cbor")`.
    /// - [`CaFormat::Car`]: a CARv1 archive with the node as its root and the
    ///   blocks of all nodes below it.
    ///
    /// Nodes that a release up to 0.1.6 stored keep their identifiers, so
    /// their blocks are the JSON text of that release. It names other nodes in
    /// a form that is no link to other IPLD software; store the triples again
    /// to get links.
    ///
    /// # Errors
    ///
    /// Those of [`IpldStore::block`] and, for an archive, of
    /// [`IpldStore::check`]: nothing is exported from data that do not match
    /// their identifiers.
    pub fn export_bytes(&self, store: &ContentAddressedStore, cid: &Cid) -> LodResult<Vec<u8>> {
        match self.format {
            CaFormat::DagJson => store.ipld.block(cid),
            CaFormat::DagCbor => {
                store.ipld.block(cid)?;
                let node = store
                    .ipld
                    .get(cid)
                    .ok_or_else(|| LodError::InvalidUri(format!("CID not found: {cid}")))?;
                ipld_block::dag_cbor(&node.data)
            }
            CaFormat::Car => ipld_block::car(&cid.to_multiformats()?, &store.ipld.blocks(cid)?),
        }
    }
}

/// Snapshot of a content-addressed store at a point in time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Snapshot {
    /// Timestamp of the snapshot
    pub timestamp: chrono::DateTime<chrono::Utc>,
    /// Root CID of the snapshot
    pub root_cid: Cid,
    /// Description
    pub description: Option<String>,
    /// Metadata
    pub metadata: HashMap<String, String>,
}

impl Snapshot {
    /// Creates a new snapshot.
    pub fn new(root_cid: Cid) -> Self {
        Self {
            timestamp: chrono::Utc::now(),
            root_cid,
            description: None,
            metadata: HashMap::new(),
        }
    }

    /// Adds a description.
    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    /// Adds metadata.
    pub fn add_metadata(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.metadata.insert(key.into(), value.into());
    }
}

/// Manages snapshots of content-addressed stores.
#[derive(Debug, Default)]
pub struct SnapshotManager {
    snapshots: Vec<Snapshot>,
}

impl SnapshotManager {
    /// Creates a new snapshot manager.
    pub fn new() -> Self {
        Self {
            snapshots: Vec::new(),
        }
    }

    /// Adds a snapshot.
    pub fn add_snapshot(&mut self, snapshot: Snapshot) {
        self.snapshots.push(snapshot);
    }

    /// Lists all snapshots.
    pub fn list_snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    /// Gets the latest snapshot.
    pub fn latest_snapshot(&self) -> Option<&Snapshot> {
        self.snapshots.last()
    }

    /// Exports snapshots to JSON.
    pub fn export_json(&self) -> LodResult<String> {
        serde_json::to_string_pretty(&self.snapshots)
            .map_err(|e| LodError::SerializationError(e.to_string()))
    }

    /// Imports snapshots from JSON.
    pub fn import_json(json: &str) -> LodResult<Self> {
        let snapshots: Vec<Snapshot> =
            serde_json::from_str(json).map_err(|e| LodError::SerializationError(e.to_string()))?;
        Ok(Self { snapshots })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::RdfValue;

    fn sample_triples() -> Vec<Triple> {
        vec![
            Triple {
                subject: "ex:subject1".to_string(),
                predicate: "ex:predicate1".to_string(),
                object: RdfValue::string("object1"),
            },
            Triple {
                subject: "ex:subject2".to_string(),
                predicate: "ex:predicate2".to_string(),
                object: RdfValue::integer(42),
            },
        ]
    }

    #[test]
    fn test_content_addressed_store() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        let cid = store.put_triples(&triples).unwrap();
        let retrieved = store.get_triples(&cid).unwrap();

        assert_eq!(retrieved.len(), 2);
        assert_eq!(retrieved[0].subject, "ex:subject1");
    }

    #[test]
    fn test_named_graph() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        let cid = store.put_named_graph("test-graph", &triples).unwrap();
        assert!(store.verify(&cid));

        let retrieved = store.get_named_graph("test-graph").unwrap();
        assert_eq!(retrieved.len(), 2);
    }

    #[test]
    fn test_uri_indexing() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        let cid = store.put_triples(&triples).unwrap();
        store.index_uri("http://example.org/graph1", cid.clone());

        let resolved = store.resolve_uri("http://example.org/graph1").unwrap();
        assert_eq!(resolved, &cid);
    }

    #[test]
    fn test_list_graphs() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        store.put_named_graph("graph1", &triples).unwrap();
        store.put_named_graph("graph2", &triples).unwrap();

        let graphs = store.list_graphs();
        assert_eq!(graphs.len(), 2);
        assert!(graphs.contains(&"graph1".to_string()));
        assert!(graphs.contains(&"graph2".to_string()));
    }

    #[test]
    fn test_verify() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        let cid = store.put_triples(&triples).unwrap();
        assert!(store.verify(&cid));

        let fake_cid = Cid::new("fake-hash", "dag-json");
        assert!(!store.verify(&fake_cid));
    }

    #[test]
    fn test_ca_format() {
        assert_eq!(CaFormat::Car.extension(), "car");
        assert_eq!(CaFormat::DagJson.extension(), "json");
        assert_eq!(CaFormat::DagCbor.extension(), "cbor");

        assert_eq!(CaFormat::Car.mime_type(), "application/vnd.ipld.car");
    }

    /// The store after every occurrence of a text in its nodes was changed,
    /// with the identifiers left as they were.
    fn changed(store: &ContentAddressedStore, from: &str, to: &str) -> ContentAddressedStore {
        let json = store.ipld.export_json().unwrap();
        assert!(json.contains(from));
        ContentAddressedStore {
            ipld: IpldStore::import_unchecked(&json.replace(from, to)),
            ..ContentAddressedStore::new()
        }
    }

    #[test]
    fn a_change_below_the_root_is_found() {
        let mut store = ContentAddressedStore::new();
        let cid = store.put_named_graph("g", &sample_triples()).unwrap();
        assert!(store.verify(&cid));
        let forged = changed(&store, "object1", "forged");
        // The named graph itself and its graph are as they were.
        assert!(forged.ipld.verify(&cid));
        assert!(!forged.verify(&cid));
        let error = forged.check(&cid).unwrap_err().to_string();
        assert!(error.contains("do not match"), "{error}");
        assert!(
            CaExporter::new(CaFormat::Car)
                .export_bytes(&forged, &cid)
                .is_err()
        );

        // A triple is missing.
        let mut nodes: HashMap<String, serde_json::Value> =
            serde_json::from_str(&store.ipld.export_json().unwrap()).unwrap();
        nodes.retain(|_, node| node["data"]["subject"] != "ex:subject2");
        assert_eq!(nodes.len(), store.node_count() - 1);
        let partial = ContentAddressedStore {
            ipld: IpldStore::import_json(&serde_json::to_string(&nodes).unwrap()).unwrap(),
            ..ContentAddressedStore::new()
        };
        assert!(!partial.verify(&cid));
        let error = partial.check(&cid).unwrap_err().to_string();
        assert!(error.contains("not found"), "{error}");
    }

    #[test]
    fn changed_data_are_not_exported() {
        let mut store = ContentAddressedStore::new();
        let cid = store.put_named_graph("name", &[]).unwrap();
        let forged = changed(&store, "\"name\": \"name\"", "\"name\": \"forged\"");
        for format in [CaFormat::Car, CaFormat::DagJson, CaFormat::DagCbor] {
            let exporter = CaExporter::new(format);
            assert!(exporter.export_bytes(&store, &cid).is_ok());
            assert!(exporter.export_bytes(&forged, &cid).is_err(), "{format:?}");
            let unknown = Cid::from_bytes(b"unknown", "dag-json");
            assert!(exporter.export_bytes(&store, &unknown).is_err());
        }
    }

    #[test]
    fn only_dag_json_is_text() {
        let mut store = ContentAddressedStore::new();
        let cid = store.put_triples(&sample_triples()).unwrap();
        let json = CaExporter::new(CaFormat::DagJson);
        let text = json.export(&store, &cid).unwrap();
        assert_eq!(text.as_bytes(), json.export_bytes(&store, &cid).unwrap());
        assert!(cid.matches(text.as_bytes()));
        for format in [CaFormat::Car, CaFormat::DagCbor] {
            let error = CaExporter::new(format).export(&store, &cid).unwrap_err();
            assert!(error.is_unsupported(), "{error}");
        }
    }

    #[test]
    fn test_snapshot() {
        let cid = Cid::new("test-hash", "dag-json");
        let snapshot = Snapshot::new(cid).with_description("Test snapshot");

        assert!(snapshot.description.is_some());
        assert_eq!(snapshot.description.unwrap(), "Test snapshot");
    }

    #[test]
    fn test_snapshot_manager() {
        let mut manager = SnapshotManager::new();

        let cid1 = Cid::new("hash1", "dag-json");
        let snapshot1 = Snapshot::new(cid1);
        manager.add_snapshot(snapshot1);

        let cid2 = Cid::new("hash2", "dag-json");
        let snapshot2 = Snapshot::new(cid2);
        manager.add_snapshot(snapshot2);

        assert_eq!(manager.list_snapshots().len(), 2);
        assert!(manager.latest_snapshot().is_some());
    }

    #[test]
    fn test_snapshot_export_import() {
        let mut manager = SnapshotManager::new();

        let cid = Cid::new("test-hash", "dag-json");
        let snapshot = Snapshot::new(cid).with_description("Test");
        manager.add_snapshot(snapshot);

        let json = manager.export_json().unwrap();
        let imported = SnapshotManager::import_json(&json).unwrap();

        assert_eq!(imported.list_snapshots().len(), 1);
    }

    #[test]
    fn test_graph_count() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        assert_eq!(store.graph_count(), 0);

        store.put_named_graph("graph1", &triples).unwrap();
        assert_eq!(store.graph_count(), 1);

        store.put_named_graph("graph2", &triples).unwrap();
        assert_eq!(store.graph_count(), 2);
    }

    #[test]
    fn test_node_count() {
        let mut store = ContentAddressedStore::new();
        let triples = sample_triples();

        let initial_count = store.node_count();
        store.put_triples(&triples).unwrap();

        assert!(store.node_count() > initial_count);
    }
}
