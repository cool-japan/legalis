//! Continuous query evaluation for real-time legal intelligence.
//!
//! This module provides continuous evaluation of queries over changing RDF data,
//! maintaining up-to-date results as the knowledge graph evolves. A query is
//! a pattern for single triples; [`crate::streaming_sparql`] evaluates SPARQL.
//!
//! Subjects and predicates are compared as text: `rdf:type` and its full IRI
//! are different here.

use crate::{LodResult, RdfValue, Triple};
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// A panic of a callback or another thread does not make the lists unusable:
/// each change of them is a single step.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Type alias for callback functions used in continuous queries.
pub type UpdateCallback = Box<dyn Fn(&[QueryResult]) + Send + Sync>;

/// Continuous query that maintains results over changing data.
pub struct ContinuousQuery {
    /// Query ID
    pub id: String,
    /// Query pattern
    pub pattern: QueryPattern,
    /// The one term that the object has to be
    object: Option<RdfValue>,
    /// The triples that match now
    results: Arc<Mutex<Vec<Triple>>>,
    /// Callback for result updates
    callbacks: Arc<Mutex<Vec<Arc<UpdateCallback>>>>,
}

impl ContinuousQuery {
    /// Creates a new continuous query.
    pub fn new(id: impl Into<String>, pattern: QueryPattern) -> Self {
        Self {
            id: id.into(),
            pattern,
            object: None,
            results: Arc::new(Mutex::new(Vec::new())),
            callbacks: Arc::new(Mutex::new(Vec::new())),
        }
    }

    /// Restricts the query to triples with exactly this object: the same
    /// kind of term with the same datatype or language. The text in
    /// [`QueryPattern::object`] says nothing about these.
    #[must_use]
    pub fn with_object(mut self, object: RdfValue) -> Self {
        self.object = Some(object);
        self
    }

    /// Registers a callback for result updates.
    pub fn on_update<F>(&mut self, callback: F)
    where
        F: Fn(&[QueryResult]) + Send + Sync + 'static,
    {
        let mut callbacks = lock(&self.callbacks);
        callbacks.push(Arc::new(Box::new(callback)));
    }

    fn matches(&self, triple: &Triple) -> bool {
        let object = self.object.as_ref();
        object.is_none_or(|object| *object == triple.object) && self.pattern.matches(triple)
    }

    /// Takes up the triples that match and are not there yet, and calls the
    /// callbacks once if there are any.
    fn add_all<'a>(&mut self, triples: impl IntoIterator<Item = &'a Triple>) {
        let mut results = lock(&self.results);
        let before = results.len();
        for triple in triples {
            if self.matches(triple) && !results.contains(triple) {
                results.push(triple.clone());
            }
        }
        let changed = results.len() > before;
        drop(results);
        if changed {
            self.notify_callbacks();
        }
    }

    /// Processes a triple addition.
    pub fn add_triple(&mut self, triple: &Triple) -> LodResult<()> {
        self.add_all([triple]);
        Ok(())
    }

    /// Processes a triple removal.
    pub fn remove_triple(&mut self, triple: &Triple) -> LodResult<()> {
        let mut results = lock(&self.results);
        if let Some(pos) = results.iter().position(|known| known == triple) {
            results.remove(pos);
            drop(results);
            self.notify_callbacks();
        }
        Ok(())
    }

    /// Returns the current results, one for each matching triple.
    pub fn get_results(&self) -> Vec<QueryResult> {
        let results = lock(&self.results);
        results
            .iter()
            .map(|triple| self.pattern.extract_bindings(triple))
            .collect()
    }

    /// The triples that match now, with their objects as terms.
    pub fn matching_triples(&self) -> Vec<Triple> {
        lock(&self.results).clone()
    }

    /// Notifies all registered callbacks. No lock is held while they run.
    fn notify_callbacks(&self) {
        let results = self.get_results();
        let callbacks = lock(&self.callbacks).clone();

        for callback in callbacks {
            callback(&results);
        }
    }

    /// Returns the number of current results.
    pub fn result_count(&self) -> usize {
        lock(&self.results).len()
    }
}

/// The text of an object without its kind, datatype or language.
fn object_text(object: &RdfValue) -> Cow<'_, str> {
    match object {
        RdfValue::Uri(text) | RdfValue::Literal(text, _) | RdfValue::TypedLiteral(text, _) => {
            Cow::Borrowed(text)
        }
        RdfValue::BlankNode(label) => {
            Cow::Owned(format!("_:{}", label.strip_prefix("_:").unwrap_or(label)))
        }
    }
}

/// Query pattern for matching triples.
#[derive(Debug, Clone)]
pub struct QueryPattern {
    /// Subject pattern (None for variable)
    pub subject: Option<String>,
    /// Predicate pattern (None for variable)
    pub predicate: Option<String>,
    /// Object pattern (None for variable): the whole text of an IRI or a
    /// literal, whatever its datatype or language, or `_:label` for a blank
    /// node. [`ContinuousQuery::with_object`] takes a term instead.
    pub object: Option<String>,
}

impl QueryPattern {
    /// Creates a new query pattern.
    pub fn new(subject: Option<String>, predicate: Option<String>, object: Option<String>) -> Self {
        Self {
            subject,
            predicate,
            object,
        }
    }

    /// Creates a pattern that matches any triple.
    pub fn any() -> Self {
        Self {
            subject: None,
            predicate: None,
            object: None,
        }
    }

    /// Checks if a triple matches this pattern.
    pub fn matches(&self, triple: &Triple) -> bool {
        if let Some(ref s) = self.subject
            && &triple.subject != s
        {
            return false;
        }

        if let Some(ref p) = self.predicate
            && &triple.predicate != p
        {
            return false;
        }

        if let Some(ref o) = self.object
            && object_text(&triple.object) != o.as_str()
        {
            return false;
        }

        true
    }

    /// Extracts variable bindings from a matching triple. An object is bound
    /// to its text, without its datatype or language.
    pub fn extract_bindings(&self, triple: &Triple) -> QueryResult {
        let mut bindings = HashMap::new();

        if self.subject.is_none() {
            bindings.insert("subject".to_string(), triple.subject.clone());
        }

        if self.predicate.is_none() {
            bindings.insert("predicate".to_string(), triple.predicate.clone());
        }

        if self.object.is_none() {
            bindings.insert(
                "object".to_string(),
                object_text(&triple.object).into_owned(),
            );
        }

        QueryResult { bindings }
    }
}

/// Query result with variable bindings.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    /// Variable bindings
    pub bindings: HashMap<String, String>,
}

/// Continuous query manager for multiple queries.
pub struct ContinuousQueryManager {
    /// Active queries
    queries: HashMap<String, ContinuousQuery>,
    /// Triple index for efficient lookups
    triple_index: TripleIndex,
}

impl ContinuousQueryManager {
    /// Creates a new query manager.
    pub fn new() -> Self {
        Self {
            queries: HashMap::new(),
            triple_index: TripleIndex::new(),
        }
    }

    /// Registers a continuous query. It gets the triples that are there
    /// already; its callbacks are called once if any of them match.
    pub fn register_query(&mut self, mut query: ContinuousQuery) {
        let object = query.object.as_ref().map(object_text);
        let object = object.or_else(|| query.pattern.object.as_deref().map(Cow::Borrowed));
        let known = self
            .triple_index
            .candidates(&query.pattern, object.as_deref());
        query.add_all(known);
        self.queries.insert(query.id.clone(), query);
    }

    /// Unregisters a query.
    pub fn unregister_query(&mut self, id: &str) -> bool {
        self.queries.remove(id).is_some()
    }

    /// Processes a triple addition.
    pub fn add_triple(&mut self, triple: Triple) -> LodResult<()> {
        self.triple_index.add(triple.clone());

        for query in self.queries.values_mut() {
            query.add_triple(&triple)?;
        }
        Ok(())
    }

    /// Processes a triple removal.
    pub fn remove_triple(&mut self, triple: &Triple) -> LodResult<()> {
        self.triple_index.remove(triple);

        for query in self.queries.values_mut() {
            query.remove_triple(triple)?;
        }
        Ok(())
    }

    /// Returns a query by ID.
    pub fn get_query(&self, id: &str) -> Option<&ContinuousQuery> {
        self.queries.get(id)
    }

    /// Returns all registered query IDs.
    pub fn list_queries(&self) -> Vec<String> {
        self.queries.keys().cloned().collect()
    }

    /// Returns the number of registered queries.
    pub fn query_count(&self) -> usize {
        self.queries.len()
    }

    /// Estimates which share of the triples a pattern matches: the product of
    /// the shares that have its subject, its predicate and the text of its
    /// object, as if these were independent of each other. The shares are
    /// counted, so the estimate is exact for a pattern with one term.
    pub fn analyze(&self, pattern: &QueryPattern) -> QueryStats {
        let total = self.triple_count().max(1) as f64;
        let lists = self
            .triple_index
            .lists(pattern, pattern.object.as_deref())
            .into_iter()
            .flatten();
        QueryStats {
            selectivity: lists.map(|list| list.len() as f64 / total).product(),
        }
    }

    /// Returns the number of indexed triples.
    pub fn triple_count(&self) -> usize {
        self.triple_index.count()
    }
}

impl Default for ContinuousQueryManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Triples by one of their terms, in the order they were added.
type TermIndex = BTreeMap<String, Vec<Arc<Triple>>>;

/// Index for efficient triple lookups.
#[derive(Default)]
struct TripleIndex {
    by_subject: TermIndex,
    by_predicate: TermIndex,
    /// By [`object_text`]
    by_object: TermIndex,
    all_triples: HashSet<TripleKey>,
}

impl TripleIndex {
    fn new() -> Self {
        Self::default()
    }

    fn places<'a>(&mut self, triple: &'a Triple) -> [(&mut TermIndex, Cow<'a, str>); 3] {
        [
            (&mut self.by_subject, Cow::Borrowed(&*triple.subject)),
            (&mut self.by_predicate, Cow::Borrowed(&*triple.predicate)),
            (&mut self.by_object, object_text(&triple.object)),
        ]
    }

    fn add(&mut self, triple: Triple) {
        if self.all_triples.insert(TripleKey::from(&triple)) {
            let triple = Arc::new(triple);
            for (index, term) in self.places(&triple) {
                let list = index.entry(term.into_owned()).or_default();
                list.push(Arc::clone(&triple));
            }
        }
    }

    fn remove(&mut self, triple: &Triple) {
        if self.all_triples.remove(&TripleKey::from(triple)) {
            for (index, term) in self.places(triple) {
                if let Some(list) = index.get_mut(&*term) {
                    list.retain(|known| **known != *triple);
                    if list.is_empty() {
                        index.remove(&*term);
                    }
                }
            }
        }
    }

    /// The triples with each term that a pattern names.
    fn lists(&self, pattern: &QueryPattern, object: Option<&str>) -> [Option<&[Arc<Triple>]>; 3] {
        [
            find(&self.by_subject, pattern.subject.as_deref()),
            find(&self.by_predicate, pattern.predicate.as_deref()),
            find(&self.by_object, object),
        ]
    }

    /// Triples among which all that match a pattern are: the shortest list.
    fn candidates(&self, pattern: &QueryPattern, object: Option<&str>) -> Vec<&Triple> {
        let lists = self.lists(pattern, object).into_iter().flatten();
        match lists.min_by_key(|list| list.len()) {
            Some(list) => list.iter().map(|triple| &**triple).collect(),
            None => {
                let all = self.by_subject.values().flatten();
                all.map(|triple| &**triple).collect()
            }
        }
    }

    fn count(&self) -> usize {
        self.all_triples.len()
    }
}

/// The triples with a term; `None` when no term is asked for.
fn find<'a>(index: &'a TermIndex, term: Option<&str>) -> Option<&'a [Arc<Triple>]> {
    term.map(|term| index.get(term).map_or(&[][..], Vec::as_slice))
}

/// Triple key for hashing.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct TripleKey {
    subject: String,
    predicate: String,
    object: String,
}

impl From<&Triple> for TripleKey {
    fn from(triple: &Triple) -> Self {
        Self {
            subject: triple.subject.clone(),
            predicate: triple.predicate.clone(),
            object: format!("{:?}", triple.object),
        }
    }
}

/// Query optimizer for continuous queries.
pub struct QueryOptimizer;

impl QueryOptimizer {
    /// How selective a pattern is depends on the data, which this function
    /// does not have: 1 for the pattern of any triple, or else not a number.
    #[deprecated(
        since = "0.1.7",
        note = "use `ContinuousQueryManager::analyze`, which counts the triples it has"
    )]
    pub fn analyze(pattern: &QueryPattern) -> QueryStats {
        let any =
            pattern.subject.is_none() && pattern.predicate.is_none() && pattern.object.is_none();
        let selectivity = if any { 1.0 } else { f64::NAN };
        QueryStats { selectivity }
    }

    /// Suggests an index strategy for a pattern: its subject, or else its
    /// predicate, whatever the data are.
    pub fn suggest_index(pattern: &QueryPattern) -> IndexStrategy {
        if pattern.subject.is_some() {
            IndexStrategy::Subject
        } else if pattern.predicate.is_some() {
            IndexStrategy::Predicate
        } else {
            IndexStrategy::Full
        }
    }
}

/// Query statistics.
#[derive(Debug, Clone)]
pub struct QueryStats {
    /// Estimated selectivity (0.0 to 1.0): the share of the triples that match
    pub selectivity: f64,
}

/// Index strategy recommendation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexStrategy {
    Subject,
    Predicate,
    Full,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_triple() -> Triple {
        Triple {
            subject: "ex:s1".to_string(),
            predicate: "ex:p1".to_string(),
            object: RdfValue::string("o1"),
        }
    }

    #[test]
    fn test_query_pattern_matches() {
        let pattern = QueryPattern::new(Some("ex:s1".to_string()), None, None);

        let triple = sample_triple();
        assert!(pattern.matches(&triple));

        let mut triple2 = sample_triple();
        triple2.subject = "ex:s2".to_string();
        assert!(!pattern.matches(&triple2));
    }

    #[test]
    fn test_query_pattern_any() {
        let pattern = QueryPattern::any();
        let triple = sample_triple();
        assert!(pattern.matches(&triple));
    }

    #[test]
    fn test_extract_bindings() {
        let pattern = QueryPattern::new(None, Some("ex:p1".to_string()), None);
        let triple = sample_triple();
        let result = pattern.extract_bindings(&triple);

        assert!(result.bindings.contains_key("subject"));
        assert!(result.bindings.contains_key("object"));
        assert!(!result.bindings.contains_key("predicate"));
    }

    #[test]
    fn test_continuous_query() {
        let pattern = QueryPattern::any();
        let mut query = ContinuousQuery::new("test-query", pattern);

        let triple = sample_triple();
        query.add_triple(&triple).unwrap();

        assert_eq!(query.result_count(), 1);
    }

    #[test]
    fn test_query_remove_triple() {
        let pattern = QueryPattern::any();
        let mut query = ContinuousQuery::new("test-query", pattern);

        let triple = sample_triple();
        query.add_triple(&triple).unwrap();
        assert_eq!(query.result_count(), 1);

        query.remove_triple(&triple).unwrap();
        assert_eq!(query.result_count(), 0);
    }

    #[test]
    fn test_query_callback() {
        let pattern = QueryPattern::any();
        let mut query = ContinuousQuery::new("test-query", pattern);

        let called = Arc::new(Mutex::new(false));
        let called_clone = called.clone();

        query.on_update(move |_results| {
            *called_clone.lock().expect("mutex poisoned") = true;
        });

        let triple = sample_triple();
        query.add_triple(&triple).unwrap();

        assert!(*called.lock().expect("mutex poisoned"));
    }

    #[test]
    fn test_query_manager() {
        let mut manager = ContinuousQueryManager::new();

        let pattern = QueryPattern::any();
        let query = ContinuousQuery::new("q1", pattern);
        manager.register_query(query);

        assert_eq!(manager.query_count(), 1);

        let triple = sample_triple();
        manager.add_triple(triple).unwrap();

        assert_eq!(manager.triple_count(), 1);
    }

    #[test]
    fn test_manager_unregister() {
        let mut manager = ContinuousQueryManager::new();

        let pattern = QueryPattern::any();
        let query = ContinuousQuery::new("q1", pattern);
        manager.register_query(query);

        assert!(manager.unregister_query("q1"));
        assert_eq!(manager.query_count(), 0);
    }

    #[test]
    fn test_triple_index() {
        let mut index = TripleIndex::new();

        let triple = sample_triple();
        index.add(triple.clone());
        assert_eq!(index.count(), 1);

        index.remove(&triple);
        assert_eq!(index.count(), 0);
    }

    #[test]
    fn test_query_optimizer() {
        let pattern = QueryPattern::new(Some("ex:s1".to_string()), Some("ex:p1".to_string()), None);

        #[allow(deprecated)]
        let analyze = QueryOptimizer::analyze;
        assert!(analyze(&pattern).selectivity.is_nan());
        assert_eq!(analyze(&QueryPattern::any()).selectivity, 1.0);

        let strategy = QueryOptimizer::suggest_index(&pattern);
        assert_eq!(strategy, IndexStrategy::Subject);
    }

    #[test]
    fn test_optimizer_strategies() {
        let subject_pattern = QueryPattern::new(Some("ex:s1".to_string()), None, None);
        assert_eq!(
            QueryOptimizer::suggest_index(&subject_pattern),
            IndexStrategy::Subject
        );

        let predicate_pattern = QueryPattern::new(None, Some("ex:p1".to_string()), None);
        assert_eq!(
            QueryOptimizer::suggest_index(&predicate_pattern),
            IndexStrategy::Predicate
        );

        let any_pattern = QueryPattern::any();
        assert_eq!(
            QueryOptimizer::suggest_index(&any_pattern),
            IndexStrategy::Full
        );
    }

    #[test]
    fn test_manager_list_queries() {
        let mut manager = ContinuousQueryManager::new();

        let q1 = ContinuousQuery::new("q1", QueryPattern::any());
        let q2 = ContinuousQuery::new("q2", QueryPattern::any());

        manager.register_query(q1);
        manager.register_query(q2);

        let ids = manager.list_queries();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"q1".to_string()));
        assert!(ids.contains(&"q2".to_string()));
    }

    #[test]
    fn test_duplicate_triple_add() {
        let mut query = ContinuousQuery::new("test", QueryPattern::any());

        let triple = sample_triple();
        query.add_triple(&triple).unwrap();
        query.add_triple(&triple).unwrap(); // Add same triple again

        // Should not create duplicate results
        assert_eq!(query.result_count(), 1);
    }

    fn manager() -> ContinuousQueryManager {
        let mut manager = ContinuousQueryManager::new();
        for (subject, predicate, object) in [
            ("ex:a", "ex:p", RdfValue::integer(1)),
            ("ex:a", "ex:p", RdfValue::string("1")),
            ("ex:a", "ex:q", RdfValue::integer(10)),
            ("ex:b", "ex:p", RdfValue::BlankNode("1".to_string())),
        ] {
            let triple = Triple {
                subject: subject.to_string(),
                predicate: predicate.to_string(),
                object,
            };
            manager.add_triple(triple.clone()).unwrap();
            manager.add_triple(triple).unwrap();
        }
        manager
    }

    fn pattern(terms: [&str; 3]) -> QueryPattern {
        let [s, p, o] = terms.map(|term| (term != "?").then(|| term.to_string()));
        QueryPattern::new(s, p, o)
    }

    #[test]
    fn selectivity_follows_from_the_data() {
        let mut manager = manager();
        for (terms, share) in [
            (["?", "?", "?"], 1.0),
            (["ex:a", "?", "?"], 0.75),
            (["?", "ex:q", "?"], 0.25),
            (["?", "?", "1"], 0.5),
            (["?", "?", "_:1"], 0.25),
            (["ex:a", "ex:p", "1"], 0.75 * 0.75 * 0.5),
            (["ex:none", "?", "?"], 0.0),
        ] {
            assert_eq!(manager.analyze(&pattern(terms)).selectivity, share);
        }
        let removed = Triple {
            subject: "ex:a".to_string(),
            predicate: "ex:q".to_string(),
            object: RdfValue::integer(10),
        };
        manager.remove_triple(&removed).unwrap();
        let share = manager.analyze(&pattern(["ex:a", "?", "?"])).selectivity;
        assert_eq!(share, 2.0 / 3.0);
        assert!(!manager.triple_index.by_predicate.contains_key("ex:q"));
        let empty = ContinuousQueryManager::new();
        assert_eq!(empty.analyze(&QueryPattern::any()).selectivity, 1.0);
        let share = empty.analyze(&pattern(["ex:a", "?", "?"])).selectivity;
        assert_eq!(share, 0.0);
    }

    #[test]
    fn a_registered_query_starts_with_what_is_there() {
        let mut manager = manager();
        let calls = Arc::new(Mutex::new(Vec::new()));
        for (id, query, count) in [
            ("any", ContinuousQuery::new("any", QueryPattern::any()), 4),
            (
                "text",
                ContinuousQuery::new("text", pattern(["?", "?", "1"])),
                2,
            ),
            (
                "both",
                ContinuousQuery::new("both", pattern(["ex:a", "ex:p", "?"])),
                2,
            ),
            (
                "term",
                ContinuousQuery::new("term", QueryPattern::any()).with_object(RdfValue::integer(1)),
                1,
            ),
            (
                "none",
                ContinuousQuery::new("none", pattern(["ex:none", "?", "?"])),
                0,
            ),
        ] {
            let mut query = query;
            let seen = calls.clone();
            query.on_update(move |results| lock(&seen).push(results.len()));
            manager.register_query(query);
            assert_eq!(manager.get_query(id).unwrap().result_count(), count, "{id}");
        }
        assert_eq!(*lock(&calls), [4, 2, 2, 1], "each once, and not for none");
    }

    #[test]
    fn literals_with_the_same_text_are_two_results() {
        let mut manager = manager();
        manager.register_query(ContinuousQuery::new("q", pattern(["ex:a", "ex:p", "?"])));
        let texts = |manager: &ContinuousQueryManager| -> Vec<String> {
            let results = manager.get_query("q").unwrap().get_results();
            results
                .iter()
                .map(|r| r.bindings["object"].clone())
                .collect()
        };
        assert_eq!(texts(&manager), ["1", "1"]);
        let triple = manager.get_query("q").unwrap().matching_triples().remove(1);
        assert_eq!(triple.object, RdfValue::string("1"));
        manager.remove_triple(&triple).unwrap();
        assert_eq!(texts(&manager), ["1"]);
        let left = manager.get_query("q").unwrap().matching_triples();
        assert_eq!(left[0].object, RdfValue::integer(1));
    }

    #[test]
    fn callbacks_run_without_a_lock() {
        let mut query = ContinuousQuery::new("q", QueryPattern::any());
        let (results, callbacks) = (query.results.clone(), query.callbacks.clone());
        let free = Arc::new(Mutex::new(Vec::new()));
        let seen = free.clone();
        query.on_update(move |_| {
            let both = results.try_lock().is_ok() && callbacks.try_lock().is_ok();
            seen.lock().unwrap().push(both);
        });
        let triple = Triple {
            subject: "ex:s".to_string(),
            predicate: "ex:p".to_string(),
            object: RdfValue::string("o"),
        };
        query.add_triple(&triple).unwrap();
        query.remove_triple(&triple).unwrap();
        assert_eq!(*free.lock().unwrap(), [true, true]);
    }
}
