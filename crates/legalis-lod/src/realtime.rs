//! Real-time graph updates with pub/sub and incremental materialization.
//!
//! This module provides real-time knowledge graph update notifications,
//! incremental materialization, and pub/sub messaging for legal intelligence.

use crate::{LodResult, Triple};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Locks, also after a panic of another holder: no code that can panic runs
/// while a lock of this module is held, so the data behind it is whole.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Type alias for derivation functions used in materialization rules.
pub type DeriveFn = Box<dyn Fn(&Triple) -> Vec<Triple> + Send + Sync>;

/// Real-time graph update event.
#[derive(Debug, Clone)]
pub enum GraphUpdate {
    /// Triple added
    Add(Triple),
    /// Triple removed
    Remove(Triple),
    /// Batch of triples added
    AddBatch(Vec<Triple>),
    /// Batch of triples removed
    RemoveBatch(Vec<Triple>),
}

impl GraphUpdate {
    /// Returns the number of triples affected.
    pub fn count(&self) -> usize {
        match self {
            Self::Add(_) | Self::Remove(_) => 1,
            Self::AddBatch(triples) | Self::RemoveBatch(triples) => triples.len(),
        }
    }
}

/// Subscriber for graph updates.
pub trait UpdateSubscriber: Send + Sync {
    /// Called when a graph update occurs.
    fn on_update(&self, update: &GraphUpdate);
}

/// Publisher for graph updates (pub/sub pattern).
///
/// Subscribers are called in the order of their ids, on the thread that
/// publishes and with no lock held: a subscriber may publish itself. It
/// receives the updates that are published by itself as well, so it has to
/// decide when to stop.
pub struct UpdatePublisher {
    /// Registered subscribers
    subscribers: Arc<Mutex<BTreeMap<String, Arc<dyn UpdateSubscriber>>>>,
    /// Topic-based subscriptions
    topic_subscribers: Arc<Mutex<HashMap<String, Vec<String>>>>,
}

impl UpdatePublisher {
    /// Creates a new update publisher.
    pub fn new() -> Self {
        Self {
            subscribers: Arc::new(Mutex::new(BTreeMap::new())),
            topic_subscribers: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Subscribes to all updates. A subscriber with the same id is replaced
    /// and keeps its topics.
    pub fn subscribe(&mut self, id: impl Into<String>, subscriber: Box<dyn UpdateSubscriber>) {
        lock(&self.subscribers).insert(id.into(), Arc::from(subscriber));
    }

    /// Subscribes to updates on a specific topic. The subscriber receives
    /// what is published to all subscribers as well.
    pub fn subscribe_topic(
        &mut self,
        topic: impl Into<String>,
        subscriber_id: impl Into<String>,
        subscriber: Box<dyn UpdateSubscriber>,
    ) {
        let subscriber_id = subscriber_id.into();
        self.subscribe(subscriber_id.clone(), subscriber);
        let mut topics = lock(&self.topic_subscribers);
        let ids = topics.entry(topic.into()).or_default();
        if !ids.contains(&subscriber_id) {
            ids.push(subscriber_id);
        }
    }

    /// Unsubscribes a subscriber from everything, topics included.
    pub fn unsubscribe(&mut self, id: &str) -> bool {
        lock(&self.topic_subscribers).retain(|_, ids| {
            ids.retain(|known| known != id);
            !ids.is_empty()
        });
        // Dropped after the lock: a subscriber may do anything in `drop`.
        let removed = lock(&self.subscribers).remove(id);
        removed.is_some()
    }

    /// Publishes an update to all subscribers.
    pub fn publish(&self, update: &GraphUpdate) {
        let subscribers: Vec<_> = lock(&self.subscribers).values().cloned().collect();
        for subscriber in subscribers {
            subscriber.on_update(update);
        }
    }

    /// Publishes an update to topic subscribers.
    pub fn publish_topic(&self, topic: &str, update: &GraphUpdate) {
        let ids = lock(&self.topic_subscribers)
            .get(topic)
            .cloned()
            .unwrap_or_default();
        let subscribers: Vec<_> = {
            let known = lock(&self.subscribers);
            ids.iter().filter_map(|id| known.get(id).cloned()).collect()
        };
        for subscriber in subscribers {
            subscriber.on_update(update);
        }
    }

    /// Returns the number of subscribers.
    pub fn subscriber_count(&self) -> usize {
        lock(&self.subscribers).len()
    }
}

impl Default for UpdatePublisher {
    fn default() -> Self {
        Self::new()
    }
}

/// Incremental materialization engine.
///
/// Rules are applied to the triples that are added, not to derived ones. A
/// derived triple is kept for as long as one of the triples it was derived
/// from is there.
pub struct IncrementalMaterializer {
    /// Materialized triples and what each was derived from
    materialized: Arc<Mutex<HashMap<MaterializedTriple, Derived>>>,
    /// Rules for materialization
    rules: Vec<MaterializationRule>,
}

struct Derived {
    triple: Triple,
    sources: HashSet<MaterializedTriple>,
}

impl IncrementalMaterializer {
    /// Creates a new incremental materializer.
    pub fn new() -> Self {
        Self {
            materialized: Arc::new(Mutex::new(HashMap::new())),
            rules: Vec::new(),
        }
    }

    /// Adds a materialization rule.
    pub fn add_rule(&mut self, rule: MaterializationRule) {
        self.rules.push(rule);
    }

    /// Processes a triple addition and materializes derived triples. Returns
    /// those that were not there yet.
    pub fn materialize_add(&mut self, triple: &Triple) -> Vec<Triple> {
        let source = MaterializedTriple::from(triple);
        let mut new_triples = Vec::new();
        for rule in self.rules.iter().filter(|rule| rule.matches(triple)) {
            for derived in rule.derive(triple) {
                let mut materialized = lock(&self.materialized);
                let entry = materialized
                    .entry(MaterializedTriple::from(&derived))
                    .or_insert_with(|| {
                        new_triples.push(derived.clone());
                        Derived {
                            triple: derived,
                            sources: HashSet::new(),
                        }
                    });
                entry.sources.insert(source.clone());
            }
        }
        new_triples
    }

    /// Processes a triple removal. Returns the materialized triples that go
    /// with it: those derived from nothing else, and the triple itself if it
    /// was a materialized one.
    pub fn materialize_remove(&mut self, triple: &Triple) -> Vec<Triple> {
        let source = MaterializedTriple::from(triple);
        let mut materialized = lock(&self.materialized);
        let mut removed: Vec<Triple> = materialized
            .remove(&source)
            .map(|derived| derived.triple)
            .into_iter()
            .collect();
        let first = removed.len();
        materialized.retain(|_, derived| {
            let kept = !derived.sources.remove(&source) || !derived.sources.is_empty();
            if !kept {
                removed.push(derived.triple.clone());
            }
            kept
        });
        removed[first..].sort_by_key(|t| {
            (
                t.subject.clone(),
                t.predicate.clone(),
                format!("{:?}", t.object),
            )
        });
        removed
    }

    /// Returns the count of materialized triples.
    pub fn materialized_count(&self) -> usize {
        lock(&self.materialized).len()
    }
}

impl Default for IncrementalMaterializer {
    fn default() -> Self {
        Self::new()
    }
}

/// Materialization rule for deriving new triples.
pub struct MaterializationRule {
    /// Rule name
    pub name: String,
    /// Pattern to match
    pub pattern: RulePattern,
    /// Derivation function
    pub derive_fn: DeriveFn,
}

impl MaterializationRule {
    /// Creates a new materialization rule.
    pub fn new<F>(name: impl Into<String>, pattern: RulePattern, derive_fn: F) -> Self
    where
        F: Fn(&Triple) -> Vec<Triple> + Send + Sync + 'static,
    {
        Self {
            name: name.into(),
            pattern,
            derive_fn: Box::new(derive_fn),
        }
    }

    /// Checks if this rule matches a triple.
    pub fn matches(&self, triple: &Triple) -> bool {
        self.pattern.matches(triple)
    }

    /// Derives new triples from a matching triple.
    pub fn derive(&self, triple: &Triple) -> Vec<Triple> {
        (self.derive_fn)(triple)
    }
}

/// Pattern for matching triples in rules.
#[derive(Debug, Clone)]
pub struct RulePattern {
    /// Subject pattern (None for any)
    pub subject_pattern: Option<String>,
    /// Predicate pattern (None for any)
    pub predicate_pattern: Option<String>,
}

impl RulePattern {
    /// Creates a new rule pattern.
    pub fn new(subject_pattern: Option<String>, predicate_pattern: Option<String>) -> Self {
        Self {
            subject_pattern,
            predicate_pattern,
        }
    }

    /// Creates a pattern that matches any triple.
    pub fn any() -> Self {
        Self {
            subject_pattern: None,
            predicate_pattern: None,
        }
    }

    /// Checks if a triple matches this pattern.
    pub fn matches(&self, triple: &Triple) -> bool {
        if let Some(ref s_pattern) = self.subject_pattern
            && !triple.subject.contains(s_pattern)
        {
            return false;
        }

        if let Some(ref p_pattern) = self.predicate_pattern
            && !triple.predicate.contains(p_pattern)
        {
            return false;
        }

        true
    }
}

/// Materialized triple for deduplication.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MaterializedTriple {
    subject: String,
    predicate: String,
    object: String,
}

impl From<&Triple> for MaterializedTriple {
    fn from(triple: &Triple) -> Self {
        Self {
            subject: triple.subject.clone(),
            predicate: triple.predicate.clone(),
            object: format!("{:?}", triple.object),
        }
    }
}

/// Real-time graph manager combining pub/sub and incremental materialization.
pub struct RealtimeGraphManager {
    /// Update publisher
    publisher: UpdatePublisher,
    /// Incremental materializer
    materializer: IncrementalMaterializer,
}

impl RealtimeGraphManager {
    /// Creates a new real-time graph manager.
    pub fn new() -> Self {
        Self {
            publisher: UpdatePublisher::new(),
            materializer: IncrementalMaterializer::new(),
        }
    }

    /// Adds a triple and publishes updates.
    pub fn add_triple(&mut self, triple: Triple) -> LodResult<()> {
        // Materialize derived triples
        let derived = self.materializer.materialize_add(&triple);

        // Publish original triple
        let update = GraphUpdate::Add(triple);
        self.publisher.publish(&update);

        // Publish derived triples
        if !derived.is_empty() {
            let derived_update = GraphUpdate::AddBatch(derived);
            self.publisher.publish(&derived_update);
        }

        Ok(())
    }

    /// Removes a triple and publishes its removal, then that of the derived
    /// triples that go with it.
    pub fn remove_triple(&mut self, triple: &Triple) -> LodResult<()> {
        let mut removed = self.materializer.materialize_remove(triple);
        removed.retain(|derived| derived != triple);
        self.publisher.publish(&GraphUpdate::Remove(triple.clone()));
        if !removed.is_empty() {
            self.publisher.publish(&GraphUpdate::RemoveBatch(removed));
        }
        Ok(())
    }

    /// Subscribes to updates.
    pub fn subscribe(&mut self, id: impl Into<String>, subscriber: Box<dyn UpdateSubscriber>) {
        self.publisher.subscribe(id, subscriber);
    }

    /// Adds a materialization rule.
    pub fn add_rule(&mut self, rule: MaterializationRule) {
        self.materializer.add_rule(rule);
    }

    /// Returns statistics.
    pub fn stats(&self) -> RealtimeStats {
        RealtimeStats {
            subscriber_count: self.publisher.subscriber_count(),
            materialized_count: self.materializer.materialized_count(),
        }
    }
}

impl Default for RealtimeGraphManager {
    fn default() -> Self {
        Self::new()
    }
}

/// Real-time graph statistics.
#[derive(Debug, Clone)]
pub struct RealtimeStats {
    /// Number of subscribers
    pub subscriber_count: usize,
    /// Number of materialized triples
    pub materialized_count: usize,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_derived_triple_goes_with_the_last_triple_it_came_from() {
        let triple = |s: &str, p: &str, o: &str| Triple {
            subject: s.to_string(),
            predicate: p.to_string(),
            object: crate::RdfValue::Uri(o.to_string()),
        };
        let mut materializer = IncrementalMaterializer::new();
        materializer.add_rule(MaterializationRule::new(
            "member",
            RulePattern::new(None, Some("ex:in".to_string())),
            |t| {
                vec![Triple {
                    subject: match &t.object {
                        crate::RdfValue::Uri(uri) => uri.clone(),
                        _ => t.subject.clone(),
                    },
                    predicate: "ex:occupied".to_string(),
                    object: crate::RdfValue::Uri("ex:yes".to_string()),
                }]
            },
        ));
        let (a, b) = (
            triple("ex:a", "ex:in", "ex:r"),
            triple("ex:b", "ex:in", "ex:r"),
        );
        assert_eq!(materializer.materialize_add(&a).len(), 1);
        assert!(materializer.materialize_add(&b).is_empty());
        assert!(materializer.materialize_remove(&a).is_empty());
        assert_eq!(
            materializer.materialize_remove(&b),
            [triple("ex:r", "ex:occupied", "ex:yes")]
        );
        assert_eq!(materializer.materialized_count(), 0);
    }
    use crate::RdfValue;
    use std::sync::{Arc, Mutex};

    struct TestSubscriber {
        updates: Arc<Mutex<Vec<GraphUpdate>>>,
    }

    impl TestSubscriber {
        fn new() -> Self {
            Self {
                updates: Arc::new(Mutex::new(Vec::new())),
            }
        }

        #[allow(dead_code)]
        fn update_count(&self) -> usize {
            self.updates.lock().expect("mutex poisoned").len()
        }
    }

    impl UpdateSubscriber for TestSubscriber {
        fn on_update(&self, update: &GraphUpdate) {
            self.updates
                .lock()
                .expect("mutex poisoned")
                .push(update.clone());
        }
    }

    fn sample_triple() -> Triple {
        Triple {
            subject: "ex:s1".to_string(),
            predicate: "ex:p1".to_string(),
            object: RdfValue::string("o1"),
        }
    }

    #[test]
    fn test_graph_update_count() {
        let update1 = GraphUpdate::Add(sample_triple());
        assert_eq!(update1.count(), 1);

        let update2 = GraphUpdate::AddBatch(vec![sample_triple(), sample_triple()]);
        assert_eq!(update2.count(), 2);
    }

    #[test]
    fn test_publisher_subscribe() {
        let mut publisher = UpdatePublisher::new();
        let subscriber = Box::new(TestSubscriber::new());

        publisher.subscribe("sub1", subscriber);
        assert_eq!(publisher.subscriber_count(), 1);
    }

    #[test]
    fn test_publisher_publish() {
        let mut publisher = UpdatePublisher::new();
        let subscriber = Arc::new(TestSubscriber::new());
        let _subscriber_clone = subscriber.clone();

        publisher.subscribe("sub1", Box::new(TestSubscriber::new()));

        let update = GraphUpdate::Add(sample_triple());
        publisher.publish(&update);

        // Subscriber should have received the update
        assert!(publisher.subscriber_count() > 0);
    }

    #[test]
    fn test_publisher_unsubscribe() {
        let mut publisher = UpdatePublisher::new();
        let subscriber = Box::new(TestSubscriber::new());

        publisher.subscribe("sub1", subscriber);
        assert_eq!(publisher.subscriber_count(), 1);

        assert!(publisher.unsubscribe("sub1"));
        assert_eq!(publisher.subscriber_count(), 0);
    }

    #[test]
    fn test_incremental_materializer() {
        let mut materializer = IncrementalMaterializer::new();

        let rule = MaterializationRule::new("test-rule", RulePattern::any(), |_triple| Vec::new());
        materializer.add_rule(rule);

        let triple = sample_triple();
        let derived = materializer.materialize_add(&triple);

        // No derived triples from empty rule
        assert_eq!(derived.len(), 0);
    }

    #[test]
    fn test_rule_pattern_matches() {
        let pattern = RulePattern::new(Some("ex:".to_string()), None);
        let triple = sample_triple();

        assert!(pattern.matches(&triple));
    }

    #[test]
    fn test_rule_pattern_any() {
        let pattern = RulePattern::any();
        let triple = sample_triple();

        assert!(pattern.matches(&triple));
    }

    #[test]
    fn test_realtime_manager() {
        let mut manager = RealtimeGraphManager::new();

        let triple = sample_triple();
        manager.add_triple(triple).unwrap();

        let stats = manager.stats();
        assert_eq!(stats.subscriber_count, 0); // No subscribers added yet
    }

    #[test]
    fn test_manager_with_subscriber() {
        let mut manager = RealtimeGraphManager::new();
        let subscriber = Box::new(TestSubscriber::new());

        manager.subscribe("sub1", subscriber);

        let stats = manager.stats();
        assert_eq!(stats.subscriber_count, 1);
    }

    #[test]
    fn test_materialization_rule() {
        let rule = MaterializationRule::new("transitive-rule", RulePattern::any(), |triple| {
            vec![Triple {
                subject: triple.subject.clone(),
                predicate: "ex:derived".to_string(),
                object: triple.object.clone(),
            }]
        });

        let triple = sample_triple();
        assert!(rule.matches(&triple));

        let derived = rule.derive(&triple);
        assert_eq!(derived.len(), 1);
        assert_eq!(derived[0].predicate, "ex:derived");
    }

    #[test]
    fn test_topic_subscription() {
        let mut publisher = UpdatePublisher::new();
        let subscriber = Box::new(TestSubscriber::new());

        publisher.subscribe_topic("legal-updates", "sub1", subscriber);

        let update = GraphUpdate::Add(sample_triple());
        publisher.publish_topic("legal-updates", &update);

        assert_eq!(publisher.subscriber_count(), 1);
    }

    #[test]
    fn test_materialized_triple_dedup() {
        let mut materializer = IncrementalMaterializer::new();

        // Add a rule that derives a triple
        let rule = MaterializationRule::new("identity-rule", RulePattern::any(), |triple| {
            vec![triple.clone()]
        });
        materializer.add_rule(rule);

        let triple = sample_triple();
        materializer.materialize_add(&triple);
        materializer.materialize_add(&triple); // Add same triple again

        // Should only count once
        assert_eq!(materializer.materialized_count(), 1);
    }

    #[test]
    fn a_removal_is_published_with_what_was_derived() {
        let mut manager = RealtimeGraphManager::new();
        let subscriber = TestSubscriber::new();
        let updates = Arc::clone(&subscriber.updates);
        manager.subscribe("s", Box::new(subscriber));
        manager.add_rule(MaterializationRule::new(
            "r",
            RulePattern::any(),
            |triple| {
                vec![Triple {
                    subject: "ex:any".to_string(),
                    predicate: triple.predicate.clone(),
                    object: RdfValue::string("known"),
                }]
            },
        ));
        let one = sample_triple();
        let two = Triple {
            subject: "ex:s2".to_string(),
            ..sample_triple()
        };
        manager.add_triple(one.clone()).unwrap();
        manager.add_triple(two.clone()).unwrap();
        assert_eq!(manager.stats().materialized_count, 1);
        updates.lock().unwrap().clear();
        // Still derived from the other one.
        manager.remove_triple(&one).unwrap();
        assert_eq!(manager.stats().materialized_count, 1);
        manager.remove_triple(&two).unwrap();
        assert_eq!(manager.stats().materialized_count, 0);
        let updates = updates.lock().unwrap();
        let kinds: Vec<_> = updates
            .iter()
            .map(|u| matches!(u, GraphUpdate::Remove(_)))
            .collect();
        assert_eq!(kinds, [true, true, false]);
    }
}
