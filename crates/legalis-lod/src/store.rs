//! In-memory RDF triple store with optional persistence.
//!
//! This module provides an efficient in-memory storage for RDF triples
//! with support for SPARQL-like queries, index-based lookups, and file-based persistence.

use crate::rdf_io::PrefixMap;
use crate::{Namespaces, RdfFormat, RdfValue, Triple};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::Path;

/// In-memory RDF triple store with multiple indices for efficient querying.
#[derive(Debug, Clone)]
pub struct TripleStore {
    /// All triples in the store
    triples: Vec<Triple>,
    /// Index: subject -> triple indices
    subject_index: HashMap<String, Vec<usize>>,
    /// Index: predicate -> triple indices
    predicate_index: HashMap<String, Vec<usize>>,
    /// Index: object (URIs only) -> triple indices
    object_index: HashMap<String, Vec<usize>>,
    /// Index: (subject, predicate) -> triple indices
    sp_index: HashMap<(String, String), Vec<usize>>,
}

impl Default for TripleStore {
    fn default() -> Self {
        Self::new()
    }
}

impl TripleStore {
    /// Creates a new empty triple store.
    pub fn new() -> Self {
        Self {
            triples: Vec::new(),
            subject_index: HashMap::new(),
            predicate_index: HashMap::new(),
            object_index: HashMap::new(),
            sp_index: HashMap::new(),
        }
    }

    /// Creates a triple store from a vector of triples.
    pub fn from_triples(triples: Vec<Triple>) -> Self {
        let mut store = Self::new();
        for triple in triples {
            store.add(triple);
        }
        store
    }

    /// Adds a triple to the store.
    pub fn add(&mut self, triple: Triple) {
        let index = self.triples.len();

        // Update indices
        self.subject_index
            .entry(triple.subject.clone())
            .or_default()
            .push(index);

        self.predicate_index
            .entry(triple.predicate.clone())
            .or_default()
            .push(index);

        // Index object if it's a URI
        if let RdfValue::Uri(uri) = &triple.object {
            self.object_index
                .entry(uri.clone())
                .or_default()
                .push(index);
        }

        // Update composite index
        let sp_key = (triple.subject.clone(), triple.predicate.clone());
        self.sp_index.entry(sp_key).or_default().push(index);

        // Add the triple
        self.triples.push(triple);
    }

    /// Adds multiple triples to the store.
    pub fn add_all(&mut self, triples: Vec<Triple>) {
        for triple in triples {
            self.add(triple);
        }
    }

    /// Removes all triples matching the given pattern.
    pub fn remove(
        &mut self,
        subject: Option<&str>,
        predicate: Option<&str>,
        object: Option<&RdfValue>,
    ) -> usize {
        let to_remove: HashSet<usize> = self
            .triples
            .iter()
            .enumerate()
            .filter_map(|(i, triple)| {
                let subject_match = subject.is_none_or(|s| triple.subject == s);
                let predicate_match = predicate.is_none_or(|p| triple.predicate == p);
                let object_match = object.is_none_or(|o| *o == triple.object);

                if subject_match && predicate_match && object_match {
                    Some(i)
                } else {
                    None
                }
            })
            .collect();

        let removed_count = to_remove.len();

        // Remove triples (in reverse order to maintain indices)
        let mut indices: Vec<usize> = to_remove.into_iter().collect();
        indices.sort_unstable();
        for &i in indices.iter().rev() {
            self.triples.remove(i);
        }

        // Rebuild indices
        self.rebuild_indices();

        removed_count
    }

    /// Finds all triples with the given subject.
    pub fn find_by_subject(&self, subject: &str) -> Vec<&Triple> {
        self.subject_index
            .get(subject)
            .map(|indices| indices.iter().map(|&i| &self.triples[i]).collect())
            .unwrap_or_default()
    }

    /// Finds all triples with the given predicate.
    pub fn find_by_predicate(&self, predicate: &str) -> Vec<&Triple> {
        self.predicate_index
            .get(predicate)
            .map(|indices| indices.iter().map(|&i| &self.triples[i]).collect())
            .unwrap_or_default()
    }

    /// Finds all triples with the given object (URIs only).
    pub fn find_by_object(&self, object: &str) -> Vec<&Triple> {
        self.object_index
            .get(object)
            .map(|indices| indices.iter().map(|&i| &self.triples[i]).collect())
            .unwrap_or_default()
    }

    /// Finds all triples matching the given subject and predicate.
    pub fn find_by_sp(&self, subject: &str, predicate: &str) -> Vec<&Triple> {
        let key = (subject.to_string(), predicate.to_string());
        self.sp_index
            .get(&key)
            .map(|indices| indices.iter().map(|&i| &self.triples[i]).collect())
            .unwrap_or_default()
    }

    /// Finds all triples matching the pattern (None means wildcard).
    pub fn find(
        &self,
        subject: Option<&str>,
        predicate: Option<&str>,
        object: Option<&RdfValue>,
    ) -> Vec<&Triple> {
        // Use the most selective index
        let candidates: Vec<&Triple> = match (subject, predicate, object) {
            (Some(s), Some(p), _) => self.find_by_sp(s, p),
            (Some(s), None, _) => self.find_by_subject(s),
            (None, Some(p), _) => self.find_by_predicate(p),
            (None, None, Some(RdfValue::Uri(uri))) => self.find_by_object(uri),
            (None, None, _) => self.triples.iter().collect(),
        };

        // Filter by remaining criteria
        candidates
            .into_iter()
            .filter(|triple| {
                let subject_match = subject.is_none_or(|s| triple.subject == s);
                let predicate_match = predicate.is_none_or(|p| triple.predicate == p);
                let object_match = object.is_none_or(|o| *o == triple.object);

                subject_match && predicate_match && object_match
            })
            .collect()
    }

    /// Returns all unique subjects in the store.
    pub fn subjects(&self) -> Vec<&str> {
        self.subject_index.keys().map(|s| s.as_str()).collect()
    }

    /// Returns all unique predicates in the store.
    pub fn predicates(&self) -> Vec<&str> {
        self.predicate_index.keys().map(|p| p.as_str()).collect()
    }

    /// Returns all triples in the store.
    pub fn all_triples(&self) -> &[Triple] {
        &self.triples
    }

    /// Returns the number of triples in the store.
    pub fn len(&self) -> usize {
        self.triples.len()
    }

    /// Checks if the store is empty.
    pub fn is_empty(&self) -> bool {
        self.triples.is_empty()
    }

    /// Clears all triples from the store.
    pub fn clear(&mut self) {
        self.triples.clear();
        self.subject_index.clear();
        self.predicate_index.clear();
        self.object_index.clear();
        self.sp_index.clear();
    }

    /// Rebuilds all indices (used after bulk operations).
    fn rebuild_indices(&mut self) {
        self.subject_index.clear();
        self.predicate_index.clear();
        self.object_index.clear();
        self.sp_index.clear();

        for (i, triple) in self.triples.iter().enumerate() {
            self.subject_index
                .entry(triple.subject.clone())
                .or_default()
                .push(i);

            self.predicate_index
                .entry(triple.predicate.clone())
                .or_default()
                .push(i);

            if let RdfValue::Uri(uri) = &triple.object {
                self.object_index.entry(uri.clone()).or_default().push(i);
            }

            let sp_key = (triple.subject.clone(), triple.predicate.clone());
            self.sp_index.entry(sp_key).or_default().push(i);
        }
    }

    /// Gets statistics about the store.
    pub fn stats(&self) -> StoreStatistics {
        StoreStatistics {
            triple_count: self.triples.len(),
            subject_count: self.subject_index.len(),
            predicate_count: self.predicate_index.len(),
            object_count: self.object_index.len(),
        }
    }

    /// Merges another store into this one.
    pub fn merge(&mut self, other: TripleStore) {
        for triple in other.triples {
            self.add(triple);
        }
    }

    /// Partitions the store by subject prefix.
    pub fn partition_by_subject_prefix(&self, prefix: &str) -> (TripleStore, TripleStore) {
        let mut matching = TripleStore::new();
        let mut non_matching = TripleStore::new();

        for triple in &self.triples {
            if triple.subject.starts_with(prefix) {
                matching.add(triple.clone());
            } else {
                non_matching.add(triple.clone());
            }
        }

        (matching, non_matching)
    }

    /// Partitions the store by predicate.
    pub fn partition_by_predicate(&self, predicate: &str) -> (TripleStore, TripleStore) {
        let mut matching = TripleStore::new();
        let mut non_matching = TripleStore::new();

        for triple in &self.triples {
            if triple.predicate == predicate {
                matching.add(triple.clone());
            } else {
                non_matching.add(triple.clone());
            }
        }

        (matching, non_matching)
    }

    /// Partitions the store into at most N roughly equal parts; an empty
    /// store has none.
    pub fn partition_by_size(&self, num_partitions: usize) -> Vec<TripleStore> {
        if num_partitions == 0 {
            return vec![];
        }

        let partition_size = self.triples.len().div_ceil(num_partitions).max(1);
        let mut partitions = Vec::new();

        for chunk in self.triples.chunks(partition_size) {
            let mut store = TripleStore::new();
            for triple in chunk {
                store.add(triple.clone());
            }
            partitions.push(store);
        }

        partitions
    }

    /// Partitions the store by named graph (using subject as graph identifier).
    pub fn partition_by_graph<F>(&self, graph_fn: F) -> HashMap<String, TripleStore>
    where
        F: Fn(&Triple) -> String,
    {
        let mut graphs: HashMap<String, TripleStore> = HashMap::new();

        for triple in &self.triples {
            let graph_name = graph_fn(triple);
            graphs.entry(graph_name).or_default().add(triple.clone());
        }

        graphs
    }

    /// Partitions large datasets by subject to enable parallel processing.
    pub fn partition_for_parallel_processing(&self) -> Vec<TripleStore> {
        const OPTIMAL_PARTITION_SIZE: usize = 10000;

        if self.triples.len() <= OPTIMAL_PARTITION_SIZE {
            return vec![self.clone()];
        }

        let num_partitions = self.triples.len().div_ceil(OPTIMAL_PARTITION_SIZE);
        self.partition_by_size(num_partitions)
    }

    /// Saves the triple store to a file in N-Triples format, with every
    /// prefixed name in full.
    ///
    /// # Errors
    ///
    /// An error of the kind [`std::io::ErrorKind::InvalidData`] when a term
    /// cannot be written as RDF (a relative reference, for instance); the
    /// file is not touched then. Errors of the file system otherwise.
    pub fn save_to_file<P: AsRef<Path>>(&self, path: P) -> std::io::Result<()> {
        let mut text = String::new();
        for triple in &self.triples {
            text.push_str(&ntriples_line(triple).map_err(invalid_data)?);
        }
        let mut writer = BufWriter::new(File::create(path)?);
        writer.write_all(text.as_bytes())?;
        writer.flush()
    }

    /// Loads a triple store from a file in N-Triples format. IRIs of the
    /// standard vocabularies come back as prefixed names (`rdf:type`), the
    /// form the exporters of this crate use. Language tags come back in lower
    /// case, as RDF allows: `en-GB` is `en-gb` then.
    ///
    /// Files of 0.1.6, which held the prefixed names themselves and blank
    /// nodes in angle brackets, are read as well. That version also wrote the
    /// text of an IRI as it was given. What is no IRI for that reason comes
    /// back with the characters that an IRI cannot have (a space, `"`, `{`,
    /// `}`, `|`, `^`, a backtick, `[`, `]`, a control character, a `%`, `\` or
    /// `#` that starts nothing) percent-encoded as
    /// [`encode_segment`](crate::iri::encode_segment) does it:
    /// `<https://e.org/a b>` is `https://e.org/a%20b`, the IRI that this
    /// version makes for the same identifier. This holds for the part behind
    /// the host. A `<`, `>` or line break in an IRI cannot be told from the
    /// end of the IRI or the line, and such a file is refused.
    ///
    /// # Errors
    ///
    /// An error of the kind [`std::io::ErrorKind::InvalidData`] that names
    /// the place of a line that is not N-Triples; no line is passed over.
    /// Errors of the file system otherwise.
    pub fn load_from_file<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        let mut content = String::new();
        BufReader::new(File::open(path)?).read_to_string(&mut content)?;
        let prefixes = PrefixMap::new(&Namespaces::default()).map_err(invalid_data)?;
        let triples = crate::rdf_io::parse(RdfFormat::NTriples, &repaired_v016(&content), None)
            .map_err(invalid_data)?;
        let mut store = Self::new();
        for triple in &triples {
            store.add(prefixes.compact_triple(triple));
        }
        Ok(store)
    }

    /// Saves the triple store to a JSON file (more compact than N-Triples).
    pub fn save_to_json<P: AsRef<Path>>(&self, path: P) -> std::io::Result<()> {
        let file = File::create(path)?;
        let writer = BufWriter::new(file);

        // Serialize as JSON using serde_json
        let serializable: Vec<SerializableTriple> = self
            .triples
            .iter()
            .map(SerializableTriple::from_triple)
            .collect();

        serde_json::to_writer_pretty(writer, &serializable).map_err(std::io::Error::other)?;

        Ok(())
    }

    /// Loads a triple store from a JSON file.
    pub fn load_from_json<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let reader = BufReader::new(file);

        let serializable: Vec<SerializableTriple> =
            serde_json::from_reader(reader).map_err(std::io::Error::other)?;

        let mut store = Self::new();
        for st in serializable {
            store.add(st.to_triple());
        }

        Ok(store)
    }
}

/// Statistics about a triple store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStatistics {
    /// Number of triples
    pub triple_count: usize,
    /// Number of unique subjects
    pub subject_count: usize,
    /// Number of unique predicates
    pub predicate_count: usize,
    /// Number of unique object URIs
    pub object_count: usize,
}

/// Serializable representation of a triple for JSON persistence.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SerializableTriple {
    subject: String,
    predicate: String,
    object: SerializableRdfValue,
}

/// Serializable representation of an RDF value.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
enum SerializableRdfValue {
    Uri(String),
    Literal { value: String, lang: Option<String> },
    TypedLiteral { value: String, datatype: String },
    BlankNode(String),
}

impl SerializableTriple {
    fn from_triple(triple: &Triple) -> Self {
        Self {
            subject: triple.subject.clone(),
            predicate: triple.predicate.clone(),
            object: SerializableRdfValue::from_rdf_value(&triple.object),
        }
    }

    #[allow(clippy::wrong_self_convention)]
    fn to_triple(self) -> Triple {
        Triple {
            subject: self.subject,
            predicate: self.predicate,
            object: self.object.into_rdf_value(),
        }
    }
}

impl SerializableRdfValue {
    fn from_rdf_value(value: &RdfValue) -> Self {
        match value {
            RdfValue::Uri(uri) => Self::Uri(uri.clone()),
            RdfValue::Literal(value, lang) => Self::Literal {
                value: value.clone(),
                lang: lang.clone(),
            },
            RdfValue::TypedLiteral(value, datatype) => Self::TypedLiteral {
                value: value.clone(),
                datatype: datatype.clone(),
            },
            RdfValue::BlankNode(id) => Self::BlankNode(id.clone()),
        }
    }

    fn into_rdf_value(self) -> RdfValue {
        match self {
            Self::Uri(uri) => RdfValue::Uri(uri),
            Self::Literal { value, lang } => RdfValue::Literal(value, lang),
            Self::TypedLiteral { value, datatype } => RdfValue::TypedLiteral(value, datatype),
            Self::BlankNode(id) => RdfValue::BlankNode(id),
        }
    }
}

fn invalid_data(error: crate::LodError) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, error)
}

/// Turns what 0.1.6 wrote between angle brackets into N-Triples: `<_:label>`
/// becomes the blank node `_:label`, and an IRI that is none is encoded
/// ([`encoded_iri`]). Strings, line numbers and everything that is N-Triples
/// already stay as they are, and so do brackets that do not match.
fn repaired_v016(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.split_inclusive('\n') {
        let mut rest = line;
        while let Some(at) = rest.find(['"', '<']) {
            let (before, term) = rest.split_at(at);
            out.push_str(before);
            let body = &term[1..];
            let length = if term.starts_with('"') {
                let mut escaped = false;
                body.find(|c| {
                    let ends = c == '"' && !escaped;
                    escaped = c == '\\' && !escaped;
                    ends
                })
            } else {
                body.find(['<', '>'])
                    .filter(|&end| body[end..].starts_with('>'))
            };
            let Some(length) = length else {
                // Not closed: the parser says what is wrong with the line.
                rest = term;
                break;
            };
            let (content, after) = (&body[..length], &body[length + 1..]);
            if term.starts_with('"') {
                out.push_str(&term[..length + 2]);
            } else if content.starts_with("_:") {
                out.push_str(content);
            } else {
                out.push('<');
                out.push_str(&encoded_iri(content));
                out.push('>');
            }
            rest = after;
        }
        out.push_str(rest);
    }
    out
}

/// `iri`, or if that is no IRI, the same with the characters behind its
/// authority that an IRI cannot have percent-encoded, as
/// [`encode_segment`](crate::iri::encode_segment) does it for an identifier.
/// Escapes, `%41` as well as the `\u0041` of N-Triples, are kept.
fn encoded_iri(iri: &str) -> Cow<'_, str> {
    if crate::iri::checked_iri(iri).is_ok() {
        return Cow::Borrowed(iri);
    }
    let start = iri.find("://").map_or(0, |at| {
        let authority = &iri[at + 3..];
        at + 3 + authority.find(['/', '?', '#']).unwrap_or(authority.len())
    });
    let mut out = iri[..start].to_string();
    let mut rest = &iri[start..];
    let mut in_fragment = false;
    while let Some(c) = rest.chars().next() {
        let escape = [("%", 2), (r"\u", 4), (r"\U", 8)]
            .into_iter()
            .find(|(prefix, digits)| {
                let hex = rest.strip_prefix(prefix).and_then(|hex| hex.get(..*digits));
                hex.is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            })
            .map(|(prefix, digits)| prefix.len() + digits);
        let (piece, after) = rest.split_at(escape.unwrap_or(c.len_utf8()));
        let stays = match c {
            '#' => !std::mem::replace(&mut in_fragment, true),
            '/' | '?' | '.' => true,
            _ => escape.is_some(),
        };
        if stays {
            out.push_str(piece);
        } else {
            out.push_str(&crate::iri::encode_segment(piece));
        }
        rest = after;
    }
    Cow::Owned(out)
}

/// One line of N-Triples. A relative reference is refused: a file has no
/// base to resolve it against.
fn ntriples_line(triple: &Triple) -> crate::LodResult<String> {
    let prefixes = PrefixMap::new(&Namespaces::default())?;
    if !triple.subject.starts_with("_:") {
        prefixes.expand_absolute(&triple.subject)?;
    }
    prefixes.expand_absolute(&triple.predicate)?;
    if let RdfValue::Uri(iri) | RdfValue::TypedLiteral(_, iri) = &triple.object {
        prefixes.expand_absolute(iri)?;
    }
    Ok(format!("{} .\n", prefixes.to_model(triple)?))
}

/// Query builder for the triple store.
#[derive(Debug)]
pub struct QueryBuilder<'a> {
    store: &'a TripleStore,
    subject: Option<String>,
    predicate: Option<String>,
    object: Option<RdfValue>,
}

impl<'a> QueryBuilder<'a> {
    /// Creates a new query builder.
    pub fn new(store: &'a TripleStore) -> Self {
        Self {
            store,
            subject: None,
            predicate: None,
            object: None,
        }
    }

    /// Sets the subject filter.
    pub fn subject(mut self, subject: impl Into<String>) -> Self {
        self.subject = Some(subject.into());
        self
    }

    /// Sets the predicate filter.
    pub fn predicate(mut self, predicate: impl Into<String>) -> Self {
        self.predicate = Some(predicate.into());
        self
    }

    /// Sets the object filter.
    pub fn object(mut self, object: RdfValue) -> Self {
        self.object = Some(object);
        self
    }

    /// Executes the query and returns matching triples.
    pub fn execute(self) -> Vec<&'a Triple> {
        self.store.find(
            self.subject.as_deref(),
            self.predicate.as_deref(),
            self.object.as_ref(),
        )
    }

    /// Returns the count of matching triples.
    pub fn count(self) -> usize {
        self.execute().len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_triples() -> Vec<Triple> {
        vec![
            Triple {
                subject: "statute:1".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("eli:LegalResource".to_string()),
            },
            Triple {
                subject: "statute:1".to_string(),
                predicate: "eli:title".to_string(),
                object: RdfValue::string("Test Statute"),
            },
            Triple {
                subject: "statute:2".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("eli:LegalResource".to_string()),
            },
        ]
    }

    #[test]
    fn test_create_store() {
        let store = TripleStore::new();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn test_add_triple() {
        let mut store = TripleStore::new();
        let triples = sample_triples();

        store.add(triples[0].clone());
        assert_eq!(store.len(), 1);
        assert!(!store.is_empty());
    }

    #[test]
    fn test_add_all() {
        let mut store = TripleStore::new();
        let triples = sample_triples();

        store.add_all(triples.clone());
        assert_eq!(store.len(), 3);
    }

    #[test]
    fn test_from_triples() {
        let triples = sample_triples();
        let store = TripleStore::from_triples(triples);

        assert_eq!(store.len(), 3);
    }

    #[test]
    fn test_find_by_subject() {
        let store = TripleStore::from_triples(sample_triples());

        let results = store.find_by_subject("statute:1");
        assert_eq!(results.len(), 2);

        let results = store.find_by_subject("statute:2");
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_find_by_predicate() {
        let store = TripleStore::from_triples(sample_triples());

        let results = store.find_by_predicate("rdf:type");
        assert_eq!(results.len(), 2);

        let results = store.find_by_predicate("eli:title");
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_find_by_object() {
        let store = TripleStore::from_triples(sample_triples());

        let results = store.find_by_object("eli:LegalResource");
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_find_by_sp() {
        let store = TripleStore::from_triples(sample_triples());

        let results = store.find_by_sp("statute:1", "rdf:type");
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_find_pattern() {
        let store = TripleStore::from_triples(sample_triples());

        // Find all triples
        let results = store.find(None, None, None);
        assert_eq!(results.len(), 3);

        // Find by subject only
        let results = store.find(Some("statute:1"), None, None);
        assert_eq!(results.len(), 2);

        // Find by predicate only
        let results = store.find(None, Some("rdf:type"), None);
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn test_remove() {
        let mut store = TripleStore::from_triples(sample_triples());

        let removed = store.remove(Some("statute:1"), None, None);
        assert_eq!(removed, 2);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn every_kind_of_object_can_be_removed() {
        for object in [
            RdfValue::Uri("urn:x".to_string()),
            RdfValue::string("x"),
            RdfValue::lang_string("x", "en"),
            RdfValue::integer(1),
            RdfValue::BlankNode("x".to_string()),
        ] {
            let mut store = TripleStore::new();
            store.add(Triple {
                subject: "urn:s".to_string(),
                predicate: "urn:p".to_string(),
                object: object.clone(),
            });
            assert_eq!(store.remove(None, None, Some(&object)), 1, "{object:?}");
        }
    }

    #[test]
    fn test_subjects() {
        let store = TripleStore::from_triples(sample_triples());

        let subjects = store.subjects();
        assert_eq!(subjects.len(), 2);
        assert!(subjects.contains(&"statute:1"));
        assert!(subjects.contains(&"statute:2"));
    }

    #[test]
    fn test_predicates() {
        let store = TripleStore::from_triples(sample_triples());

        let predicates = store.predicates();
        assert_eq!(predicates.len(), 2);
        assert!(predicates.contains(&"rdf:type"));
        assert!(predicates.contains(&"eli:title"));
    }

    #[test]
    fn test_stats() {
        let store = TripleStore::from_triples(sample_triples());

        let stats = store.stats();
        assert_eq!(stats.triple_count, 3);
        assert_eq!(stats.subject_count, 2);
        assert_eq!(stats.predicate_count, 2);
    }

    #[test]
    fn test_clear() {
        let mut store = TripleStore::from_triples(sample_triples());

        store.clear();
        assert!(store.is_empty());
        assert_eq!(store.len(), 0);
    }

    #[test]
    fn test_merge() {
        let mut store1 = TripleStore::from_triples(vec![sample_triples()[0].clone()]);
        let store2 = TripleStore::from_triples(vec![sample_triples()[1].clone()]);

        store1.merge(store2);
        assert_eq!(store1.len(), 2);
    }

    #[test]
    fn test_query_builder() {
        let store = TripleStore::from_triples(sample_triples());

        let results = QueryBuilder::new(&store).subject("statute:1").execute();
        assert_eq!(results.len(), 2);

        let count = QueryBuilder::new(&store).predicate("rdf:type").count();
        assert_eq!(count, 2);
    }

    #[test]
    fn test_query_builder_chaining() {
        let store = TripleStore::from_triples(sample_triples());

        let results = QueryBuilder::new(&store)
            .subject("statute:1")
            .predicate("rdf:type")
            .execute();
        assert_eq!(results.len(), 1);
    }

    #[test]
    fn test_partition_by_subject_prefix() {
        let store = TripleStore::from_triples(sample_triples());

        let (matching, non_matching) = store.partition_by_subject_prefix("statute:1");
        assert_eq!(matching.len(), 2);
        assert_eq!(non_matching.len(), 1);
    }

    #[test]
    fn test_partition_by_predicate() {
        let store = TripleStore::from_triples(sample_triples());

        let (matching, non_matching) = store.partition_by_predicate("rdf:type");
        assert_eq!(matching.len(), 2);
        assert_eq!(non_matching.len(), 1);
    }

    #[test]
    fn test_partition_by_size() {
        let store = TripleStore::from_triples(sample_triples());

        let partitions = store.partition_by_size(2);
        assert_eq!(partitions.len(), 2);

        let total_triples: usize = partitions.iter().map(|p| p.len()).sum();
        assert_eq!(total_triples, 3);
    }

    #[test]
    fn test_partition_by_graph() {
        let store = TripleStore::from_triples(sample_triples());

        let graphs = store.partition_by_graph(|triple| {
            // Group by subject
            triple.subject.clone()
        });

        assert_eq!(graphs.len(), 2); // statute:1 and statute:2
        assert!(graphs.contains_key("statute:1"));
        assert!(graphs.contains_key("statute:2"));
    }

    #[test]
    fn test_partition_for_parallel_processing() {
        let store = TripleStore::from_triples(sample_triples());

        let partitions = store.partition_for_parallel_processing();
        // With only 3 triples, should return a single partition
        assert_eq!(partitions.len(), 1);
    }

    fn unique_temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("legalis-lod-{}-{}", uuid::Uuid::new_v4(), name))
    }

    #[test]
    fn test_save_and_load_ntriples() {
        let store = TripleStore::from_triples(sample_triples());
        let temp_file = unique_temp_path("test_store.nt");

        // Save
        store.save_to_file(&temp_file).expect("save");

        // Load
        let loaded_store = TripleStore::load_from_file(&temp_file).expect("load");

        assert_eq!(loaded_store.len(), store.len());
        assert_eq!(loaded_store.subjects().len(), store.subjects().len());

        // Cleanup
        std::fs::remove_file(&temp_file).ok();
    }

    #[test]
    fn test_save_and_load_json() {
        let store = TripleStore::from_triples(sample_triples());
        let temp_file = unique_temp_path("test_store.json");

        // Save
        store.save_to_json(&temp_file).expect("save json");

        // Load
        let loaded_store = TripleStore::load_from_json(&temp_file).expect("load json");

        assert_eq!(loaded_store.len(), store.len());
        assert_eq!(loaded_store.subjects().len(), store.subjects().len());

        // Cleanup
        std::fs::remove_file(&temp_file).ok();
    }

    #[test]
    fn test_persistence_with_special_characters() {
        let mut store = TripleStore::new();
        store.add(Triple {
            subject: "test:subject".to_string(),
            predicate: "test:predicate".to_string(),
            object: RdfValue::Literal("Line 1\nLine 2\t\"quoted\"".to_string(), None),
        });

        let temp_file = unique_temp_path("test_special_chars.nt");
        store.save_to_file(&temp_file).expect("save");
        let loaded = TripleStore::load_from_file(&temp_file).expect("load");

        assert_eq!(loaded.all_triples(), store.all_triples());
        std::fs::remove_file(&temp_file).ok();
    }

    #[test]
    fn a_file_is_read_whole_or_not_at_all() {
        let file = unique_temp_path("damaged.nt");
        std::fs::write(&file, "<a:b> <a:c> \"x\" .\n<a:b> <a:c> \"unclosed .\n").expect("write");
        let error = TripleStore::load_from_file(&file).expect_err("a damaged line");
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("line 2"), "{error}");
        // Written by 0.1.6.
        let old = "<http://example.org/a> <rdf:type> <eli:LegalResource> .\n<a:b> <a:c> \"1\"^^<xsd:integer> .\n";
        std::fs::write(&file, old).expect("write");
        let store = TripleStore::load_from_file(&file).expect("the old form");
        assert_eq!(store.find_by_predicate("rdf:type").len(), 1);
        assert_eq!(store.all_triples()[1].object, RdfValue::integer(1));
        // Saved again, the names are real IRIs and still found.
        store.save_to_file(&file).expect("save");
        let text = std::fs::read_to_string(&file).expect("read");
        assert!(text.contains("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>"));
        let again = TripleStore::load_from_file(&file).expect("load");
        assert_eq!(again.all_triples(), store.all_triples());
        let mut relative = TripleStore::new();
        relative.add(Triple {
            subject: "a> <b".to_string(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::integer(1),
        });
        assert!(relative.save_to_file(&file).is_err());
        assert_eq!(std::fs::read_to_string(&file).expect("read"), text);
        std::fs::remove_file(&file).ok();
    }

    fn load_text(text: &str) -> std::io::Result<Vec<Triple>> {
        let file = unique_temp_path("text.nt");
        std::fs::write(&file, text)?;
        let store = TripleStore::load_from_file(&file);
        std::fs::remove_file(&file).ok();
        store.map(|store| store.triples)
    }

    /// Saved by the code of release 0.1.6 (`store.rs` of the tag v0.1.6,
    /// compiled in a project of its own).
    #[test]
    fn a_file_of_release_0_1_6_keeps_its_blank_nodes() {
        let blank = |label: &str| RdfValue::BlankNode(label.to_string());
        let text = include_str!("../tests/data/store-v016.nt");
        let triples = load_text(text).expect("load");
        let expected = [
            (
                "_:b0",
                "rdf:type",
                RdfValue::Uri("eli:LegalResource".to_string()),
            ),
            ("https://example.org/a", "ex:creator", blank("b0")),
            ("https://example.org/a", "ex:part", blank("b1")),
            (
                "_:b1",
                "dcterms:title",
                RdfValue::string("see <_:b0> \\ \"x\"\n<_:b1>\t."),
            ),
            ("_:b1", "dcterms:title", RdfValue::lang_string("民法", "ja")),
            ("_:b1", "ex:n", RdfValue::integer(5)),
        ]
        .map(|(subject, predicate, object)| Triple {
            subject: subject.to_string(),
            predicate: predicate.to_string(),
            object,
        });
        assert_eq!(triples, expected);
        assert!(load_text("<_:a> <a:b> <a:c> .\n<_:a <a:b> <a:c> .\n").is_err());
    }

    /// Saved by release 0.1.6 from crates.io, which wrote IRIs as they were.
    #[test]
    fn a_file_of_release_0_1_6_with_a_space_in_an_iri_is_read() {
        let text = include_str!("../tests/data/store-space-v016.nt");
        assert!(text.contains("<https://e.org/a b>"));
        let store = TripleStore::from_triples(load_text(text).expect("load"));
        assert_eq!(store.len(), 3);
        let found = store.find_by_subject("https://e.org/a%20b");
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].predicate, "eli:n");
        assert_eq!(found[0].object, RdfValue::integer(3));
        // What is written now is the same IRI in RDF.
        let file = unique_temp_path("space.nt");
        store.save_to_file(&file).expect("save");
        let again = TripleStore::load_from_file(&file).expect("load");
        std::fs::remove_file(&file).ok();
        assert_eq!(again.all_triples(), store.all_triples());
    }

    /// The IRIs that 0.1.6 wrote for an identifier become those that this
    /// version writes for it.
    #[test]
    fn characters_that_iris_do_not_have_are_encoded() {
        let subject = |iri: &str| {
            let line = format!("<{iri}> <a:p> \"<not an iri>\" .\n");
            load_text(&line).map(|triples| {
                assert_eq!(triples[0].object, RdfValue::string("<not an iri>"));
                triples[0].subject.clone()
            })
        };
        let mut ids: Vec<String> = (1_u8..0x80)
            .map(char::from)
            // These end the line, the IRI or the path segment.
            .filter(|c| !matches!(c, '\n' | '<' | '>' | '/' | '?' | '#'))
            .map(|c| format!("a{c} b"))
            .collect();
        ids.extend(["100% tax", "§ 5 民法\u{85}", "\"q\" {x|y}^`", "\\u12 \\"].map(String::from));
        for id in ids {
            assert_eq!(
                subject(&format!("https://e.org/{id}")).unwrap_or_else(|e| panic!("{id:?}: {e}")),
                format!("https://e.org/{}", crate::iri::encode_segment(&id)),
                "{id:?}"
            );
        }
        for (iri, read) in [
            (
                "https://e.org/x?a b#c d#e",
                "https://e.org/x?a%20b#c%20d%23e",
            ),
            ("https://[::1]/a b", "https://[::1]/a%20b"),
            // Percent escapes that are there are kept, and so is what
            // N-Triples itself escapes.
            ("https://e.org/a%20b c", "https://e.org/a%20b%20c"),
            ("https://e.org/\\u00e9 \\U000000e9", "https://e.org/é%20é"),
            // An IRI that is one is not touched.
            ("https://e.org/a%20b", "https://e.org/a%20b"),
            ("https://e.org/\u{200E}x", "https://e.org/\u{200E}x"),
        ] {
            assert_eq!(subject(iri).expect(iri), read, "{iri}");
        }
        for iri in ["a b", "https://e .org/", "a:b> c", "a:b< c", "a:b\nc"] {
            assert!(subject(iri).is_err(), "{iri:?}");
        }
        let text = "<a:s> <a:p> <a:o 1> .\n<a:s> <a:p> \"x\"^^<a:t 1> . # <a b\n<a:s <a:p> .\n";
        let error = load_text(text).expect_err("a damaged line");
        assert!(error.to_string().contains("line 3"), "{error}");
        let good: String = text.lines().take(2).map(|l| format!("{l}\n")).collect();
        let triples = load_text(&good).expect("load");
        assert_eq!(triples[0].object, RdfValue::Uri("a:o%201".to_string()));
        assert_eq!(
            triples[1].object,
            RdfValue::TypedLiteral("x".to_string(), "a:t%201".to_string())
        );
    }

    /// Cases of the grammar of N-Triples (W3C Recommendation of 2014),
    /// written for this test.
    #[test]
    fn the_grammar_of_n_triples_is_kept() {
        let object = |object: &str| load_text(&format!("<a:s> <a:p> {object} . # end\n"));
        for (text, value) in [
            ("\"\"", RdfValue::string("")),
            (
                r#""\t\b\n\r\f\"\'\\""#,
                RdfValue::string("\t\u{8}\n\r\u{c}\"'\\"),
            ),
            (r#""\u6C11\U00020BB7""#, RdfValue::string("民𠮷")),
            (r#""x"@en-GB"#, RdfValue::lang_string("x", "en-gb")),
            ("<a:\\u00e9>", RdfValue::Uri("a:é".to_string())),
            ("_:a.b-1", RdfValue::BlankNode("a.b-1".to_string())),
            // No IRI of the grammar, but 0.1.6 wrote such lines.
            ("<a:b c>", RdfValue::Uri("a:b%20c".to_string())),
        ] {
            let triples = object(text).unwrap_or_else(|e| panic!("{text}: {e}"));
            assert_eq!(triples[0].object, value, "{text}");
        }
        for text in [
            r#""x\z""#,
            r#""\u12""#,
            r#""\uD800""#,
            r#""x"@1"#,
            "\"two\nlines\"",
            "'single'",
            "1",
            "true",
            "a:prefixed",
            "<relative>",
            "<a:o>, <a:o2>",
        ] {
            assert!(object(text).is_err(), "{text}");
        }
        assert!(load_text("<a:s> <a:p> <a:o>").is_err(), "no full stop");
        assert!(load_text("\"s\" <a:p> <a:o> .").is_err());
        assert!(load_text("<a:s> _:p <a:o> .").is_err());
        assert_eq!(load_text("\n# only a comment\n").expect("load"), []);
    }

    #[test]
    fn test_persistence_with_language_tags() {
        let mut store = TripleStore::new();
        store.add(Triple {
            subject: "test:subject".to_string(),
            predicate: "rdfs:label".to_string(),
            object: RdfValue::Literal("Hello".to_string(), Some("en".to_string())),
        });

        let temp_file = unique_temp_path("test_lang.json");
        store.save_to_json(&temp_file).expect("save json");
        let loaded = TripleStore::load_from_json(&temp_file).expect("load json");

        assert_eq!(loaded.len(), 1);
        std::fs::remove_file(&temp_file).ok();
    }

    #[test]
    fn test_empty_store_persistence() {
        let store = TripleStore::new();
        let temp_file = unique_temp_path("test_empty.nt");

        store.save_to_file(&temp_file).expect("save");
        let loaded = TripleStore::load_from_file(&temp_file).expect("load");

        assert!(loaded.is_empty());
        std::fs::remove_file(&temp_file).ok();
    }
}
