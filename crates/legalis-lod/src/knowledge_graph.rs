//! Knowledge graph construction and entity relationship extraction.
//!
//! This module provides:
//! - Statute knowledge graph construction
//! - Entity relationship extraction
//! - Temporal knowledge graph support
//! - Graph visualization export

use crate::iri::encode_segment;
use crate::{LodError, LodResult, RdfValue, Triple};
use chrono::NaiveDate;
use legalis_core::{Condition, Statute};
use std::collections::{BTreeSet, HashMap, HashSet};

/// Knowledge graph builder for statutes.
#[derive(Debug)]
pub struct KnowledgeGraphBuilder {
    base_uri: String,
    entities: HashMap<String, Entity>,
    relationships: Vec<Relationship>,
    /// Links [`RelationType`] has no variant for.
    exception_links: Vec<ExceptionLink>,
    temporal_snapshots: Vec<TemporalSnapshot>,
}

/// A link that belongs to an exception of a statute.
#[derive(Debug)]
struct ExceptionLink {
    subject: String,
    /// Local name in the `legalis:` namespace.
    predicate: &'static str,
    label: &'static str,
    object: String,
}

impl KnowledgeGraphBuilder {
    /// Creates a new knowledge graph builder.
    pub fn new(base_uri: impl Into<String>) -> Self {
        Self {
            base_uri: base_uri.into(),
            entities: HashMap::new(),
            relationships: Vec::new(),
            exception_links: Vec::new(),
            temporal_snapshots: Vec::new(),
        }
    }

    /// Adds a statute to the knowledge graph: its conditions, and its
    /// exceptions as nodes of type `legalis:Exception` linked by
    /// `legalis:hasException`.
    ///
    /// A condition nested deeper than [`legalis_core::MAX_CONDITION_DEPTH`]
    /// is entered as one node whose label says that its operands are left
    /// out; [`Self::try_add_statute`] refuses such a statute instead.
    pub fn add_statute(&mut self, statute: &Statute) {
        let statute_uri = format!("{}statute/{}", self.base_uri, encode_segment(&statute.id));

        // Create statute entity
        let mut entity = Entity::new(&statute_uri, EntityType::Statute);
        entity.add_label(&statute.title);
        if let Some(ref jurisdiction) = statute.jurisdiction {
            entity.add_property("jurisdiction", jurisdiction);
        }
        self.entities.insert(statute_uri.clone(), entity);

        for (i, condition) in statute.preconditions.iter().enumerate() {
            let uri = format!("{statute_uri}/condition/{i}");
            self.relationships.push(Relationship {
                subject: statute_uri.clone(),
                predicate: RelationType::HasCondition,
                object: uri.clone(),
            });
            self.add_condition(uri, condition);
        }

        for (i, exception) in statute.exceptions.iter().enumerate() {
            let uri = format!("{statute_uri}/exception/{i}");
            let mut entity = Entity::new(&uri, EntityType::Concept);
            entity.class = Some("https://legalis.dev/ontology#Exception");
            entity.add_label(&exception.description);
            entity.add_property("exceptionId", &exception.id);
            self.entities.insert(uri.clone(), entity);
            let condition_uri = format!("{uri}/condition");
            self.exception_links.push(ExceptionLink {
                subject: statute_uri.clone(),
                predicate: "hasException",
                label: "has exception",
                object: uri.clone(),
            });
            self.exception_links.push(ExceptionLink {
                subject: uri,
                predicate: "hasCondition",
                label: "applies if",
                object: condition_uri.clone(),
            });
            self.add_condition(condition_uri, &exception.condition);
        }

        // Create temporal snapshot if temporal validity exists
        if statute.temporal_validity.effective_date.is_some()
            || statute.temporal_validity.expiry_date.is_some()
        {
            self.add_temporal_snapshot(
                &statute_uri,
                statute.temporal_validity.effective_date,
                statute.temporal_validity.expiry_date,
            );
        }
    }

    /// Adds a statute, refusing one that cannot be represented in full.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when a condition is nested deeper
    /// than [`legalis_core::MAX_CONDITION_DEPTH`]; nothing is added then.
    pub fn try_add_statute(&mut self, statute: &Statute) -> LodResult<()> {
        let exceptions = statute.exceptions.iter().map(|e| &e.condition);
        for condition in statute.preconditions.iter().chain(exceptions) {
            condition
                .check_nesting()
                .map_err(|e| LodError::SerializationError(format!("{}: {e}", statute.id)))?;
        }
        self.add_statute(statute);
        Ok(())
    }

    /// Enters a condition and its operands.
    fn add_condition(&mut self, uri: String, condition: &Condition) {
        if let Err(e) = condition.check_nesting() {
            let mut entity = Entity::new(&uri, EntityType::Condition);
            entity.add_label(&format!("operands left out: {e}"));
            self.entities.insert(uri, entity);
            return;
        }
        let mut pending = vec![(uri, condition)];
        while let Some((uri, condition)) = pending.pop() {
            let mut entity = Entity::new(&uri, EntityType::Condition);
            entity.add_label(&format!("{condition:?}"));
            self.entities.insert(uri.clone(), entity);
            let operands: Vec<(RelationType, String, &Condition)> = match condition {
                Condition::And(left, right) | Condition::Or(left, right) => vec![
                    (RelationType::HasLeftOperand, format!("{uri}/left"), left),
                    (RelationType::HasRightOperand, format!("{uri}/right"), right),
                ],
                Condition::Not(inner)
                | Condition::Probabilistic {
                    condition: inner, ..
                } => vec![(RelationType::HasOperand, format!("{uri}/inner"), inner)],
                Condition::Composite { conditions, .. } => conditions
                    .iter()
                    .enumerate()
                    .map(|(i, (_, inner))| {
                        let uri = format!("{uri}/component/{i}");
                        (RelationType::HasOperand, uri, inner.as_ref())
                    })
                    .collect(),
                _ => Vec::new(),
            };
            for (predicate, operand_uri, operand) in operands {
                self.relationships.push(Relationship {
                    subject: uri.clone(),
                    predicate,
                    object: operand_uri.clone(),
                });
                pending.push((operand_uri, operand));
            }
        }
    }

    /// Every link as `(subject, object)`.
    fn edges(&self) -> impl Iterator<Item = (&str, &str)> {
        let relationships = self.relationships.iter().map(|r| (&r.subject, &r.object));
        let exceptions = self.exception_links.iter().map(|l| (&l.subject, &l.object));
        relationships
            .chain(exceptions)
            .map(|(subject, object)| (subject.as_str(), object.as_str()))
    }

    /// The entities ordered by IRI.
    fn sorted_entities(&self) -> Vec<(&String, &Entity)> {
        let mut entities: Vec<_> = self.entities.iter().collect();
        entities.sort_by_key(|(uri, _)| *uri);
        entities
    }

    /// Adds a temporal snapshot to the knowledge graph.
    pub fn add_temporal_snapshot(
        &mut self,
        entity_uri: &str,
        start: Option<NaiveDate>,
        end: Option<NaiveDate>,
    ) {
        self.temporal_snapshots.push(TemporalSnapshot {
            entity_uri: entity_uri.to_string(),
            valid_from: start,
            valid_until: end,
        });
    }

    /// Adds a custom relationship between entities.
    pub fn add_relationship(&mut self, subject: &str, predicate: RelationType, object: &str) {
        self.relationships.push(Relationship {
            subject: subject.to_string(),
            predicate,
            object: object.to_string(),
        });
    }

    /// The relationships entered so far, for [`ReasoningEngine::infer`].
    #[must_use]
    pub fn relationships(&self) -> &[Relationship] {
        &self.relationships
    }

    /// Builds the knowledge graph as RDF triples, entities ordered by IRI.
    pub fn build(&self) -> Vec<Triple> {
        let mut triples = Vec::new();

        // Entity triples
        for (_, entity) in self.sorted_entities() {
            triples.extend(entity.to_triples());
        }

        // Relationship triples
        for rel in &self.relationships {
            triples.extend(rel.to_triples());
        }
        for link in &self.exception_links {
            triples.push(Triple {
                subject: link.subject.clone(),
                predicate: format!("legalis:{}", link.predicate),
                object: RdfValue::Uri(link.object.clone()),
            });
        }

        // Temporal triples
        for snapshot in &self.temporal_snapshots {
            triples.extend(snapshot.to_triples());
        }

        triples
    }

    /// Gets all entities of a specific type.
    pub fn get_entities_by_type(&self, entity_type: EntityType) -> Vec<&Entity> {
        self.entities
            .values()
            .filter(|e| e.entity_type == entity_type)
            .collect()
    }

    /// Finds related entities.
    pub fn find_related_entities(&self, entity_uri: &str) -> Vec<&Entity> {
        let mut related = BTreeSet::new();
        for (subject, object) in self.edges() {
            if subject == entity_uri {
                related.insert(object);
            } else if object == entity_uri {
                related.insert(subject);
            }
        }
        related
            .into_iter()
            .filter_map(|uri| self.entities.get(uri))
            .collect()
    }

    /// Exports graph visualization data in DOT format.
    pub fn export_dot(&self) -> String {
        let mut dot = String::from("digraph KnowledgeGraph {\n");
        dot.push_str("  rankdir=LR;\n");
        dot.push_str("  node [shape=box];\n\n");

        // The IRI, quoted, is the node name: it is unique and needs no
        // rewriting.
        let node = |uri: &str| format!("\"{}\"", escape_dot_label(uri));
        for (uri, entity) in self.sorted_entities() {
            let label = escape_dot_label(entity.label.as_deref().unwrap_or(uri));
            dot.push_str(&format!("  {} [label=\"{label}\"];\n", node(uri)));
        }

        dot.push('\n');

        // Edges
        let relationships = self
            .relationships
            .iter()
            .map(|r| (&r.subject, r.predicate.label(), &r.object));
        let exceptions = self
            .exception_links
            .iter()
            .map(|l| (&l.subject, l.label, &l.object));
        for (subject, label, object) in relationships.chain(exceptions) {
            dot.push_str(&format!(
                "  {} -> {} [label=\"{label}\"];\n",
                node(subject),
                node(object)
            ));
        }

        dot.push_str("}\n");
        dot
    }

    /// Finds the shortest path between two entities using BFS.
    pub fn find_shortest_path(&self, start: &str, end: &str) -> Option<Vec<String>> {
        if start == end {
            return Some(vec![start.to_string()]);
        }

        let mut queue = std::collections::VecDeque::new();
        let mut visited = HashSet::new();
        let mut parent: HashMap<String, String> = HashMap::new();

        queue.push_back(start.to_string());
        visited.insert(start.to_string());

        while let Some(current) = queue.pop_front() {
            if current == end {
                // Reconstruct path
                let mut path = vec![end.to_string()];
                let mut node = end;
                while let Some(prev) = parent.get(node) {
                    path.push(prev.clone());
                    node = prev;
                }
                path.reverse();
                return Some(path);
            }

            // Find neighbors
            for (subject, object) in self.edges() {
                if subject == current && visited.insert(object.to_string()) {
                    parent.insert(object.to_string(), current.clone());
                    queue.push_back(object.to_string());
                }
            }
        }

        None
    }

    /// Finds all paths from start to end with a maximum depth.
    pub fn find_all_paths(&self, start: &str, end: &str, max_depth: usize) -> Vec<Vec<String>> {
        let mut all_paths = Vec::new();
        let mut current_path = vec![start.to_string()];
        let mut visited = HashSet::new();
        visited.insert(start.to_string());

        self.find_paths_recursive(
            start,
            end,
            max_depth,
            &mut current_path,
            &mut visited,
            &mut all_paths,
        );

        all_paths
    }

    #[allow(clippy::too_many_arguments)]
    fn find_paths_recursive(
        &self,
        current: &str,
        end: &str,
        remaining_depth: usize,
        path: &mut Vec<String>,
        visited: &mut HashSet<String>,
        all_paths: &mut Vec<Vec<String>>,
    ) {
        if current == end {
            all_paths.push(path.clone());
            return;
        }

        if remaining_depth == 0 {
            return;
        }

        for (subject, object) in self.edges() {
            if subject == current && !visited.contains(object) {
                visited.insert(object.to_string());
                path.push(object.to_string());

                self.find_paths_recursive(
                    object,
                    end,
                    remaining_depth - 1,
                    path,
                    visited,
                    all_paths,
                );

                path.pop();
                visited.remove(object);
            }
        }
    }

    /// Calculates the degree centrality for all entities.
    /// Returns a map of entity URI -> (in-degree, out-degree).
    pub fn calculate_degree_centrality(&self) -> HashMap<String, (usize, usize)> {
        let mut centrality: HashMap<String, (usize, usize)> = HashMap::new();

        // Initialize all entities with (0, 0)
        for entity_uri in self.entities.keys() {
            centrality.insert(entity_uri.clone(), (0, 0));
        }

        // Count in-degree and out-degree
        for (subject, object) in self.edges() {
            centrality.entry(subject.to_string()).or_insert((0, 0)).1 += 1; // out-degree

            centrality.entry(object.to_string()).or_insert((0, 0)).0 += 1; // in-degree
        }

        centrality
    }

    /// Finds connected components in the graph (treating it as undirected).
    pub fn find_connected_components(&self) -> Vec<HashSet<String>> {
        let mut neighbours: HashMap<&str, Vec<&str>> = HashMap::new();
        for (subject, object) in self.edges() {
            neighbours.entry(subject).or_default().push(object);
            neighbours.entry(object).or_default().push(subject);
        }
        let mut components = Vec::new();
        let mut visited = HashSet::new();
        for (start, _) in self.sorted_entities() {
            let mut component = HashSet::new();
            let mut pending = vec![start.as_str()];
            while let Some(uri) = pending.pop() {
                if visited.insert(uri) {
                    component.insert(uri.to_string());
                    pending.extend(neighbours.get(uri).into_iter().flatten());
                }
            }
            if !component.is_empty() {
                components.push(component);
            }
        }
        components
    }

    /// Finds entities with the highest degree centrality.
    pub fn find_most_connected_entities(&self, limit: usize) -> Vec<(String, usize)> {
        let centrality = self.calculate_degree_centrality();
        let mut ranked: Vec<_> = centrality
            .into_iter()
            .map(|(uri, (in_deg, out_deg))| (uri, in_deg + out_deg))
            .collect();

        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit);
        ranked
    }

    /// Finds entities that are highly referenced (high in-degree).
    pub fn find_most_referenced_entities(&self, limit: usize) -> Vec<(String, usize)> {
        let centrality = self.calculate_degree_centrality();
        let mut ranked: Vec<_> = centrality
            .into_iter()
            .map(|(uri, (in_deg, _))| (uri, in_deg))
            .filter(|(_, deg)| *deg > 0)
            .collect();

        ranked.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        ranked.truncate(limit);
        ranked
    }
}

/// Entity in the knowledge graph.
#[derive(Debug, Clone)]
pub struct Entity {
    uri: String,
    entity_type: EntityType,
    /// A class more precise than `entity_type` has a variant for.
    class: Option<&'static str>,
    label: Option<String>,
    properties: HashMap<String, String>,
}

impl Entity {
    /// Creates a new entity.
    pub fn new(uri: &str, entity_type: EntityType) -> Self {
        Self {
            uri: uri.to_string(),
            entity_type,
            class: None,
            label: None,
            properties: HashMap::new(),
        }
    }

    /// Adds a label to the entity.
    pub fn add_label(&mut self, label: &str) {
        self.label = Some(label.to_string());
    }

    /// Adds a property to the entity.
    pub fn add_property(&mut self, key: &str, value: &str) {
        self.properties.insert(key.to_string(), value.to_string());
    }

    /// Converts the entity to RDF triples.
    pub fn to_triples(&self) -> Vec<Triple> {
        let mut triples = Vec::new();

        // Type
        triples.push(Triple {
            subject: self.uri.clone(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri(
                self.class
                    .map_or_else(|| self.entity_type.uri(), str::to_string),
            ),
        });

        // Label
        if let Some(ref label) = self.label {
            triples.push(Triple {
                subject: self.uri.clone(),
                predicate: "rdfs:label".to_string(),
                object: RdfValue::string(label),
            });
        }

        // Properties
        let mut properties: Vec<_> = self.properties.iter().collect();
        properties.sort();
        for (key, value) in properties {
            triples.push(Triple {
                subject: self.uri.clone(),
                predicate: format!("legalis:{}", encode_segment(key)),
                object: RdfValue::string(value),
            });
        }

        triples
    }
}

/// Entity types in the knowledge graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityType {
    /// Statute
    Statute,
    /// Condition
    Condition,
    /// Effect
    Effect,
    /// Agent (person or organization)
    Agent,
    /// Event
    Event,
    /// Concept
    Concept,
}

impl EntityType {
    /// Returns the URI for this entity type.
    pub fn uri(&self) -> String {
        let type_name = match self {
            Self::Statute => "Statute",
            Self::Condition => "Condition",
            Self::Effect => "Effect",
            Self::Agent => "Agent",
            Self::Event => "Event",
            Self::Concept => "Concept",
        };
        format!("https://legalis.dev/ontology#{}", type_name)
    }
}

/// Relationship between entities.
#[derive(Debug, Clone)]
pub struct Relationship {
    subject: String,
    predicate: RelationType,
    object: String,
}

impl Relationship {
    /// Creates a relationship.
    pub fn new(
        subject: impl Into<String>,
        predicate: RelationType,
        object: impl Into<String>,
    ) -> Self {
        Self {
            subject: subject.into(),
            predicate,
            object: object.into(),
        }
    }

    /// The entity that the relationship starts from.
    #[must_use]
    pub fn subject(&self) -> &str {
        &self.subject
    }

    /// The type of the relationship.
    #[must_use]
    pub fn predicate(&self) -> RelationType {
        self.predicate
    }

    /// The entity that the relationship leads to.
    #[must_use]
    pub fn object(&self) -> &str {
        &self.object
    }

    /// Converts the relationship to RDF triples.
    pub fn to_triples(&self) -> Vec<Triple> {
        vec![Triple {
            subject: self.subject.clone(),
            predicate: self.predicate.uri(),
            object: RdfValue::Uri(self.object.clone()),
        }]
    }
}

/// Relationship types in the knowledge graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RelationType {
    /// Has condition
    HasCondition,
    /// Has effect
    HasEffect,
    /// References
    References,
    /// Amends
    Amends,
    /// Replaces
    Replaces,
    /// Supersedes
    Supersedes,
    /// Implements
    Implements,
    /// Has left operand
    HasLeftOperand,
    /// Has right operand
    HasRightOperand,
    /// Has operand
    HasOperand,
}

impl RelationType {
    /// Returns the URI for this relation type.
    pub fn uri(&self) -> String {
        let relation_name = match self {
            Self::HasCondition => "hasPrecondition",
            Self::HasEffect => "hasEffect",
            Self::References => "references",
            Self::Amends => "amends",
            Self::Replaces => "replaces",
            Self::Supersedes => "supersedes",
            Self::Implements => "implements",
            Self::HasLeftOperand => "leftOperand",
            Self::HasRightOperand => "rightOperand",
            Self::HasOperand => "operand",
        };
        format!("legalis:{}", relation_name)
    }

    /// Returns a human-readable label.
    pub fn label(&self) -> &'static str {
        match self {
            Self::HasCondition => "has condition",
            Self::HasEffect => "has effect",
            Self::References => "references",
            Self::Amends => "amends",
            Self::Replaces => "replaces",
            Self::Supersedes => "supersedes",
            Self::Implements => "implements",
            Self::HasLeftOperand => "left",
            Self::HasRightOperand => "right",
            Self::HasOperand => "operand",
        }
    }
}

/// Temporal snapshot for time-varying entities.
#[derive(Debug, Clone)]
pub struct TemporalSnapshot {
    entity_uri: String,
    valid_from: Option<NaiveDate>,
    valid_until: Option<NaiveDate>,
}

impl TemporalSnapshot {
    /// Converts the temporal snapshot to RDF triples.
    pub fn to_triples(&self) -> Vec<Triple> {
        let mut triples = Vec::new();
        let snapshot_uri = format!("{}/temporal-snapshot", self.entity_uri);

        triples.push(Triple {
            subject: snapshot_uri.clone(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("https://legalis.dev/ontology#TemporalSnapshot".to_string()),
        });

        triples.push(Triple {
            subject: snapshot_uri.clone(),
            predicate: "legalis:snapshotOf".to_string(),
            object: RdfValue::Uri(self.entity_uri.clone()),
        });

        if let Some(from) = self.valid_from {
            triples.push(Triple {
                subject: snapshot_uri.clone(),
                predicate: "legalis:validFrom".to_string(),
                object: RdfValue::date(from),
            });
        }

        if let Some(until) = self.valid_until {
            triples.push(Triple {
                subject: snapshot_uri,
                predicate: "legalis:validUntil".to_string(),
                object: RdfValue::date(until),
            });
        }

        triples
    }
}

/// Escapes text for a quoted string in DOT format. A backslash is doubled
/// first: at the end of the text it would escape the closing quote.
fn escape_dot_label(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

/// Graph reasoning engine for inferring new relationships.
#[derive(Debug)]
pub struct ReasoningEngine {
    rules: Vec<InferenceRule>,
}

impl ReasoningEngine {
    /// Creates a new reasoning engine with default rules.
    pub fn new() -> Self {
        Self {
            rules: Self::default_rules(),
        }
    }

    /// Returns default inference rules.
    fn default_rules() -> Vec<InferenceRule> {
        vec![
            // Transitive closure for References
            InferenceRule {
                name: "transitive_references".to_string(),
                description: "If A references B and B references C, then A references C"
                    .to_string(),
                pattern: InferencePattern::Transitive(RelationType::References),
            },
            // Transitive closure for Supersedes
            InferenceRule {
                name: "transitive_supersedes".to_string(),
                description: "If A supersedes B and B supersedes C, then A supersedes C"
                    .to_string(),
                pattern: InferencePattern::Transitive(RelationType::Supersedes),
            },
            // Implication: Replaces implies Supersedes
            InferenceRule {
                name: "replaces_implies_supersedes".to_string(),
                description: "If A replaces B, then A supersedes B".to_string(),
                pattern: InferencePattern::Implication {
                    antecedent: RelationType::Replaces,
                    consequent: RelationType::Supersedes,
                },
            },
        ]
    }

    /// Adds a custom inference rule.
    pub fn add_rule(&mut self, rule: InferenceRule) {
        self.rules.push(rule);
    }

    /// Applies all inference rules until nothing new follows, also from what
    /// was inferred before. Neither the given relationships nor a transitive
    /// one from an entity to itself are among the results.
    ///
    /// Inference stops after [`MAX_INFERRED_RELATIONSHIPS`]; use
    /// [`Self::try_infer`] to be told.
    pub fn infer(&self, relationships: &[Relationship]) -> Vec<Relationship> {
        self.closure(relationships, MAX_INFERRED_RELATIONSHIPS).0
    }

    /// As [`Self::infer`], but refuses to return a part of the results.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when more than
    /// [`MAX_INFERRED_RELATIONSHIPS`] follow.
    pub fn try_infer(&self, relationships: &[Relationship]) -> LodResult<Vec<Relationship>> {
        match self.closure(relationships, MAX_INFERRED_RELATIONSHIPS) {
            (inferred, true) => Ok(inferred),
            (_, false) => Err(LodError::SerializationError(format!(
                "more than {MAX_INFERRED_RELATIONSHIPS} relationships follow"
            ))),
        }
    }

    /// At most `limit` relationships that follow, and whether these are all.
    fn closure(&self, relationships: &[Relationship], limit: usize) -> (Vec<Relationship>, bool) {
        type Fact = (usize, RelationType, usize);
        // Entities by number, in the order of their first use.
        let mut names: Vec<&str> = Vec::new();
        let mut numbers: HashMap<&str, usize> = HashMap::new();
        let mut number = |name| {
            *numbers.entry(name).or_insert_with(|| {
                names.push(name);
                names.len() - 1
            })
        };
        let mut known: HashSet<Fact> = HashSet::new();
        let mut facts: Vec<Fact> = Vec::new();
        for r in relationships {
            let fact = (number(&r.subject), r.predicate, number(&r.object));
            if known.insert(fact) {
                facts.push(fact);
            }
        }
        let given = facts.len();

        let mut from: HashMap<(RelationType, usize), Vec<usize>> = HashMap::new();
        let mut to: HashMap<(RelationType, usize), Vec<usize>> = HashMap::new();
        let mut complete = true;
        let mut next = 0;
        // Every fact is joined with those before it, so each pair meets once.
        'facts: while let Some(&(subject, predicate, object)) = facts.get(next) {
            next += 1;
            from.entry((predicate, subject)).or_default().push(object);
            to.entry((predicate, object)).or_default().push(subject);
            for rule in &self.rules {
                let mut add = |fact: Fact| {
                    if !known.contains(&fact) {
                        if facts.len() - given >= limit {
                            return false;
                        }
                        known.insert(fact);
                        facts.push(fact);
                    }
                    true
                };
                let went_on = match rule.pattern {
                    InferencePattern::Transitive(relation) if relation == predicate => {
                        let ahead = from.get(&(relation, object)).into_iter().flatten();
                        let behind = to.get(&(relation, subject)).into_iter().flatten();
                        ahead
                            .map(|&end| (subject, relation, end))
                            .chain(behind.map(|&start| (start, relation, object)))
                            .filter(|(start, _, end)| start != end)
                            .all(&mut add)
                    }
                    InferencePattern::Implication {
                        antecedent,
                        consequent,
                    } if antecedent == predicate => add((subject, consequent, object)),
                    InferencePattern::Symmetric(relation) if relation == predicate => {
                        add((object, relation, subject))
                    }
                    _ => true,
                };
                if !went_on {
                    complete = false;
                    break 'facts;
                }
            }
        }
        let inferred = facts[given..]
            .iter()
            .map(|&(subject, predicate, object)| {
                Relationship::new(names[subject], predicate, names[object])
            })
            .collect();
        (inferred, complete)
    }
}

/// The most relationships that [`ReasoningEngine::infer`] returns.
pub const MAX_INFERRED_RELATIONSHIPS: usize = 1_000_000;

impl Default for ReasoningEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Inference rule for graph reasoning.
#[derive(Debug, Clone)]
pub struct InferenceRule {
    /// Name of the rule
    pub name: String,
    /// Description of the rule
    pub description: String,
    /// Pattern to match
    pub pattern: InferencePattern,
}

/// Inference pattern types.
#[derive(Debug, Clone)]
pub enum InferencePattern {
    /// Transitive closure: if A->B and B->C, then A->C
    Transitive(RelationType),
    /// Implication: if A antecedent B, then A consequent B
    Implication {
        antecedent: RelationType,
        consequent: RelationType,
    },
    /// Symmetric: if A->B, then B->A
    Symmetric(RelationType),
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{ComparisonOp, Effect, EffectType};

    fn sample_statute() -> Statute {
        Statute::new(
            "test-statute",
            "Test Statute",
            Effect::new(EffectType::Grant, "Grant test rights"),
        )
        .with_precondition(Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        })
    }

    #[test]
    fn test_knowledge_graph_builder() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        let statute = sample_statute();
        builder.add_statute(&statute);

        let triples = builder.build();
        assert!(!triples.is_empty());
        assert!(triples.iter().any(|t| t.predicate == "rdf:type"));
        assert!(triples.iter().any(|t| t.predicate == "rdfs:label"));
    }

    #[test]
    fn test_entity_creation() {
        let mut entity = Entity::new("http://example.org/test", EntityType::Statute);
        entity.add_label("Test Statute");
        entity.add_property("jurisdiction", "US");

        let triples = entity.to_triples();
        assert!(!triples.is_empty());
        assert!(triples.iter().any(|t| t.predicate == "rdfs:label"));
    }

    #[test]
    fn test_relationship_triples() {
        let rel = Relationship {
            subject: "http://example.org/statute/1".to_string(),
            predicate: RelationType::HasCondition,
            object: "http://example.org/condition/1".to_string(),
        };

        let triples = rel.to_triples();
        assert_eq!(triples.len(), 1);
        assert!(triples[0].predicate.contains("hasPrecondition"));
    }

    #[test]
    fn test_temporal_snapshot() {
        let snapshot = TemporalSnapshot {
            entity_uri: "http://example.org/statute/1".to_string(),
            valid_from: Some(NaiveDate::from_ymd_opt(2020, 1, 1).unwrap()),
            valid_until: Some(NaiveDate::from_ymd_opt(2025, 12, 31).unwrap()),
        };

        let triples = snapshot.to_triples();
        assert!(!triples.is_empty());
        assert!(triples.iter().any(|t| t.predicate.contains("validFrom")));
        assert!(triples.iter().any(|t| t.predicate.contains("validUntil")));
    }

    #[test]
    fn test_entity_type_uri() {
        assert!(EntityType::Statute.uri().contains("Statute"));
        assert!(EntityType::Condition.uri().contains("Condition"));
    }

    #[test]
    fn test_relation_type_uri() {
        assert!(RelationType::HasCondition.uri().contains("hasPrecondition"));
        assert!(RelationType::Amends.uri().contains("amends"));
    }

    #[test]
    fn test_get_entities_by_type() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        let statute = sample_statute();
        builder.add_statute(&statute);

        let statutes = builder.get_entities_by_type(EntityType::Statute);
        assert!(!statutes.is_empty());

        let conditions = builder.get_entities_by_type(EntityType::Condition);
        assert!(!conditions.is_empty());
    }

    #[test]
    fn test_find_related_entities() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        let statute = sample_statute();
        builder.add_statute(&statute);

        let statute_uri = format!("{}statute/{}", "http://example.org/", statute.id);
        let related = builder.find_related_entities(&statute_uri);
        assert!(!related.is_empty());
    }

    #[test]
    fn test_export_dot() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        let statute = sample_statute();
        builder.add_statute(&statute);

        let dot = builder.export_dot();
        assert!(dot.contains("digraph KnowledgeGraph"));
        assert!(dot.contains("->"));
    }

    #[test]
    fn test_nested_conditions() {
        let statute = Statute::new(
            "complex-law",
            "Complex Law",
            Effect::new(EffectType::Grant, "Test"),
        )
        .with_precondition(Condition::And(
            Box::new(Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            }),
            Box::new(Condition::Income {
                operator: ComparisonOp::LessThan,
                value: 50000,
            }),
        ));

        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_statute(&statute);

        let triples = builder.build();
        assert!(triples.iter().any(|t| t.predicate.contains("leftOperand")));
        assert!(triples.iter().any(|t| t.predicate.contains("rightOperand")));
    }

    #[test]
    fn test_escape_dot_label() {
        assert_eq!(escape_dot_label("test \"quote\""), "test \\\"quote\\\"");
        assert_eq!(escape_dot_label("line\nbreak"), "line\\nbreak");
        assert_eq!(escape_dot_label("a\\"), "a\\\\");
        assert_eq!(escape_dot_label("\\\" x\r"), "\\\\\\\" x\\r");
    }

    #[test]
    fn test_custom_relationship() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_relationship(
            "http://example.org/statute/1",
            RelationType::Amends,
            "http://example.org/statute/2",
        );

        let triples = builder.build();
        assert!(triples.iter().any(|t| t.predicate.contains("amends")));
    }

    #[test]
    fn test_reasoning_engine_transitive() {
        let relationships = vec![
            Relationship {
                subject: "A".to_string(),
                predicate: RelationType::References,
                object: "B".to_string(),
            },
            Relationship {
                subject: "B".to_string(),
                predicate: RelationType::References,
                object: "C".to_string(),
            },
        ];

        let engine = ReasoningEngine::new();
        let inferred = engine.infer(&relationships);

        // Should infer A -> C
        assert!(inferred.iter().any(|r| r.subject == "A" && r.object == "C"));
    }

    #[test]
    fn test_reasoning_engine_implication() {
        let relationships = vec![Relationship {
            subject: "A".to_string(),
            predicate: RelationType::Replaces,
            object: "B".to_string(),
        }];

        let engine = ReasoningEngine::new();
        let inferred = engine.infer(&relationships);

        // Should infer A supersedes B
        assert!(inferred.iter().any(|r| r.subject == "A"
            && r.predicate == RelationType::Supersedes
            && r.object == "B"));
    }

    #[test]
    fn test_reasoning_engine_symmetric() {
        let relationships = [Relationship::new("A", RelationType::References, "B")];
        let mut engine = ReasoningEngine::new();
        // That A cites B does not mean that B cites A.
        assert!(engine.infer(&relationships).is_empty());

        engine.add_rule(InferenceRule {
            name: "symmetric".to_string(),
            description: "If A references B, then B references A".to_string(),
            pattern: InferencePattern::Symmetric(RelationType::References),
        });
        let inferred = engine.infer(&relationships);
        assert_eq!(inferred.len(), 1);
        assert_eq!((inferred[0].subject(), inferred[0].object()), ("B", "A"));
    }

    #[test]
    fn inference_goes_on_until_nothing_follows() {
        use RelationType::{References, Replaces, Supersedes};
        let inferred = |relationships: &[Relationship]| {
            let mut inferred: Vec<_> = ReasoningEngine::new()
                .try_infer(relationships)
                .unwrap()
                .iter()
                .map(|r| {
                    (
                        r.subject().to_string(),
                        r.predicate().label(),
                        r.object().to_string(),
                    )
                })
                .collect();
            inferred.sort();
            inferred
        };
        // A chain of 20 has a relationship for each of the 190 pairs.
        let chain: Vec<_> = (0..19)
            .map(|i| Relationship::new(i.to_string(), References, (i + 1).to_string()))
            .collect();
        assert_eq!(inferred(&chain).len(), 190 - 19);
        // Replacing implies superseding, which is transitive.
        let mixed = [
            Relationship::new("A", Replaces, "B"),
            Relationship::new("B", Supersedes, "C"),
        ];
        let of = |s: &str, o: &str| (s.to_string(), Supersedes.label(), o.to_string());
        assert_eq!(inferred(&mixed), [of("A", "B"), of("A", "C")]);
        // A cycle ends and says nothing of an entity itself.
        let cycle =
            [("A", "B"), ("B", "C"), ("C", "A")].map(|(s, o)| Relationship::new(s, References, o));
        assert_eq!(inferred(&cycle).len(), 3);
    }

    #[test]
    fn inference_is_bounded() {
        let chain: Vec<_> = (0..19)
            .map(|i| {
                Relationship::new(i.to_string(), RelationType::References, (i + 1).to_string())
            })
            .collect();
        let engine = ReasoningEngine::new();
        let (some, complete) = engine.closure(&chain, 100);
        assert!(some.len() == 100 && !complete);
        let (all, complete) = engine.closure(&chain, 171);
        assert!(all.len() == 171 && complete);
    }

    #[test]
    fn test_reasoning_engine_custom_rule() {
        let mut engine = ReasoningEngine::new();
        engine.add_rule(InferenceRule {
            name: "test_rule".to_string(),
            description: "Test rule".to_string(),
            pattern: InferencePattern::Implication {
                antecedent: RelationType::Implements,
                consequent: RelationType::References,
            },
        });

        let relationships = vec![Relationship {
            subject: "A".to_string(),
            predicate: RelationType::Implements,
            object: "B".to_string(),
        }];

        let inferred = engine.infer(&relationships);

        // Should infer A references B
        assert!(inferred.iter().any(|r| r.subject == "A"
            && r.predicate == RelationType::References
            && r.object == "B"));
    }

    #[test]
    fn test_reasoning_engine_no_duplicates() {
        let link = |s: &str, o: &str| Relationship::new(s, RelationType::References, o);
        let relationships = [
            link("A", "B"),
            link("A", "B"),
            link("B", "C"),
            link("B", "C"),
        ];
        let inferred = ReasoningEngine::new().infer(&relationships);
        assert_eq!(inferred.len(), 1);
        assert_eq!((inferred[0].subject(), inferred[0].object()), ("A", "C"));
    }

    // Graph Algorithm Tests
    #[test]
    fn test_shortest_path() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("B", RelationType::References, "C");
        builder.add_relationship("A", RelationType::References, "D");
        builder.add_relationship("D", RelationType::References, "C");

        let path = builder.find_shortest_path("A", "C");
        assert!(path.is_some());
        let path = path.unwrap();
        assert_eq!(path.len(), 3); // A -> B -> C
        assert_eq!(path[0], "A");
        assert_eq!(path[2], "C");
    }

    #[test]
    fn test_shortest_path_same_node() {
        let builder = KnowledgeGraphBuilder::new("http://example.org/");
        let path = builder.find_shortest_path("A", "A");
        assert_eq!(path, Some(vec!["A".to_string()]));
    }

    #[test]
    fn test_shortest_path_no_path() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("C", RelationType::References, "D");

        let path = builder.find_shortest_path("A", "D");
        assert!(path.is_none());
    }

    #[test]
    fn test_find_all_paths() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("B", RelationType::References, "C");
        builder.add_relationship("A", RelationType::References, "D");
        builder.add_relationship("D", RelationType::References, "C");

        let paths = builder.find_all_paths("A", "C", 5);
        assert_eq!(paths.len(), 2); // A->B->C and A->D->C
    }

    #[test]
    fn test_find_all_paths_max_depth() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");
        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("B", RelationType::References, "C");

        let paths = builder.find_all_paths("A", "C", 1); // Max depth 1, can't reach C
        assert_eq!(paths.len(), 0);

        let paths = builder.find_all_paths("A", "C", 2); // Max depth 2, can reach C
        assert_eq!(paths.len(), 1);
    }

    #[test]
    fn test_calculate_degree_centrality() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");

        // Create entities first
        let mut entity_a = Entity::new("A", EntityType::Statute);
        entity_a.add_label("Statute A");
        let mut entity_b = Entity::new("B", EntityType::Statute);
        entity_b.add_label("Statute B");
        let mut entity_c = Entity::new("C", EntityType::Statute);
        entity_c.add_label("Statute C");

        builder.entities.insert("A".to_string(), entity_a);
        builder.entities.insert("B".to_string(), entity_b);
        builder.entities.insert("C".to_string(), entity_c);

        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("B", RelationType::References, "C");
        builder.add_relationship("A", RelationType::References, "C");

        let centrality = builder.calculate_degree_centrality();

        // A: in=0, out=2
        assert_eq!(centrality.get("A"), Some(&(0, 2)));
        // B: in=1, out=1
        assert_eq!(centrality.get("B"), Some(&(1, 1)));
        // C: in=2, out=0
        assert_eq!(centrality.get("C"), Some(&(2, 0)));
    }

    #[test]
    fn test_find_connected_components() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");

        // Create entities
        for id in &["A", "B", "C", "D", "E", "F"] {
            let mut entity = Entity::new(id, EntityType::Statute);
            entity.add_label(&format!("Statute {}", id));
            builder.entities.insert(id.to_string(), entity);
        }

        // Component 1: A-B-C
        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("B", RelationType::References, "C");

        // Component 2: D-E
        builder.add_relationship("D", RelationType::References, "E");

        // Component 3: F (isolated)

        let components = builder.find_connected_components();
        assert_eq!(components.len(), 3);

        // Check component sizes
        let mut sizes: Vec<usize> = components.iter().map(|c| c.len()).collect();
        sizes.sort();
        assert_eq!(sizes, vec![1, 2, 3]);
    }

    #[test]
    fn test_find_most_connected_entities() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");

        for id in &["A", "B", "C", "D"] {
            let mut entity = Entity::new(id, EntityType::Statute);
            entity.add_label(&format!("Statute {}", id));
            builder.entities.insert(id.to_string(), entity);
        }

        builder.add_relationship("A", RelationType::References, "B");
        builder.add_relationship("A", RelationType::References, "C");
        builder.add_relationship("A", RelationType::References, "D");
        builder.add_relationship("B", RelationType::References, "C");

        let most_connected = builder.find_most_connected_entities(2);
        assert_eq!(most_connected.len(), 2);
        // A should be first (3 out-edges)
        assert_eq!(most_connected[0].0, "A");
        assert_eq!(most_connected[0].1, 3);
    }

    #[test]
    fn test_find_most_referenced_entities() {
        let mut builder = KnowledgeGraphBuilder::new("http://example.org/");

        for id in &["A", "B", "C"] {
            let mut entity = Entity::new(id, EntityType::Statute);
            entity.add_label(&format!("Statute {}", id));
            builder.entities.insert(id.to_string(), entity);
        }

        builder.add_relationship("A", RelationType::References, "C");
        builder.add_relationship("B", RelationType::References, "C");

        let most_referenced = builder.find_most_referenced_entities(1);
        assert_eq!(most_referenced.len(), 1);
        // C should be most referenced (2 in-edges)
        assert_eq!(most_referenced[0].0, "C");
        assert_eq!(most_referenced[0].1, 2);
    }

    #[test]
    fn exceptions_and_every_operand_are_in_the_graph() {
        let leaf = |key: &str| Box::new(Condition::has_attribute(key));
        let mut statute = sample_statute();
        statute.id = "a/b c".to_string();
        statute.exceptions = vec![legalis_core::StatuteException::new(
            "minor",
            "not for minors",
            Condition::Not(Box::new(Condition::Composite {
                conditions: vec![(0.5, leaf("x")), (0.5, leaf("y"))],
                threshold: 0.5,
            })),
        )];
        let mut builder = KnowledgeGraphBuilder::new("https://example.org/");
        builder.try_add_statute(&statute).unwrap();
        let triples = builder.build();
        let has = |s: &str, p: &str, o: RdfValue| {
            let triple = Triple {
                subject: s.to_string(),
                predicate: p.to_string(),
                object: o,
            };
            assert!(triples.contains(&triple), "{triple:?}");
        };
        let law = "https://example.org/statute/a%2Fb%20c";
        let exception = format!("{law}/exception/0");
        let condition = format!("{exception}/condition");
        has(
            law,
            "legalis:hasException",
            RdfValue::Uri(exception.clone()),
        );
        let class = "https://legalis.dev/ontology#Exception";
        has(&exception, "rdf:type", RdfValue::Uri(class.to_string()));
        has(&exception, "legalis:exceptionId", RdfValue::string("minor"));
        has(&exception, "rdfs:label", RdfValue::string("not for minors"));
        has(
            &exception,
            "legalis:hasCondition",
            RdfValue::Uri(condition.clone()),
        );
        let component = format!("{condition}/inner/component/1");
        let path = builder.find_shortest_path(law, &component);
        assert_eq!(path.map(|p| p.len()), Some(5));
        assert_eq!(builder.find_connected_components().len(), 1);
        assert!(builder.export_dot().contains("has exception"));
        assert!(
            crate::rdf_io::write(
                crate::RdfFormat::Turtle,
                &triples,
                &crate::Namespaces::default()
            )
            .is_ok()
        );
    }

    #[test]
    fn a_condition_nested_too_deeply_is_reported() {
        let deep = (0..50_000).fold(Condition::has_attribute("a"), |c, _| {
            Condition::Not(Box::new(c))
        });
        let mut statute = sample_statute();
        statute.preconditions = vec![deep];
        let mut builder = KnowledgeGraphBuilder::new("https://example.org/");
        assert!(builder.try_add_statute(&statute).is_err());
        assert!(builder.build().is_empty());
        builder.add_statute(&statute);
        let said = builder.build().iter().any(
            |t| matches!(&t.object, RdfValue::Literal(l, _) if l.starts_with("operands left out")),
        );
        assert!(said);
        statute.preconditions.remove(0).drop_deep();
    }

    #[test]
    fn dot_nodes_with_similar_iris_stay_apart() {
        let mut builder = KnowledgeGraphBuilder::new("https://example.org/");
        for id in ["a-b", "a.b", "a\"]; x"] {
            let mut statute = sample_statute();
            statute.id = id.to_string();
            statute.preconditions.clear();
            builder.add_statute(&statute);
        }
        let dot = builder.export_dot();
        assert!(dot.contains("\"https://example.org/statute/a-b\" ["));
        assert!(dot.contains("\"https://example.org/statute/a.b\" ["));
        assert!(dot.contains("\"https://example.org/statute/a%22%5D;%20x\" ["));
    }
}
