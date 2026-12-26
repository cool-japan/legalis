//! Ontology metrics and quality assessment.
//!
//! This module provides comprehensive metrics for evaluating ontology quality:
//! - Structural metrics (size, depth, breadth)
//! - Richness metrics (property usage, axiom diversity)
//! - Cohesion and coupling metrics
//! - Documentation quality metrics

use crate::{RdfValue, Triple};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

/// The full IRI of a name, which may have a standard prefix.
fn full(name: &str) -> String {
    crate::rdf_io::standard_iri(name).unwrap_or_else(|| name.to_string())
}

/// The local name of a full IRI in one of some namespaces.
fn local<'a>(iri: &'a str, namespaces: &[&str]) -> Option<&'a str> {
    namespaces.iter().find_map(|ns| iri.strip_prefix(ns))
}

/// Whether a full IRI is part of the RDF, RDFS, OWL or XSD vocabulary.
fn is_vocabulary(iri: &str) -> bool {
    local(iri, &[RDF, RDFS, OWL, XSD]).is_some()
}

/// Structural metrics about an ontology.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuralMetrics {
    /// Total number of triples
    pub triple_count: usize,
    /// Number of classes
    pub class_count: usize,
    /// Number of properties (object + datatype)
    pub property_count: usize,
    /// Number of object properties
    pub object_property_count: usize,
    /// Number of datatype properties
    pub datatype_property_count: usize,
    /// Number of individuals
    pub individual_count: usize,
    /// Maximum depth of class hierarchy: the most steps from a class down to
    /// one below it. Classes that are subclasses of each other are on the same
    /// level.
    pub max_hierarchy_depth: usize,
    /// Average number of children of the classes that have any
    pub avg_children_per_class: f64,
    /// Number of root classes (no superclass)
    pub root_class_count: usize,
    /// Number of leaf classes (no subclasses)
    pub leaf_class_count: usize,
}

impl Default for StructuralMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl StructuralMetrics {
    /// Creates empty structural metrics.
    pub fn new() -> Self {
        Self {
            triple_count: 0,
            class_count: 0,
            property_count: 0,
            object_property_count: 0,
            datatype_property_count: 0,
            individual_count: 0,
            max_hierarchy_depth: 0,
            avg_children_per_class: 0.0,
            root_class_count: 0,
            leaf_class_count: 0,
        }
    }
}

/// Richness metrics measuring ontology expressiveness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RichnessMetrics {
    /// Ratio of properties to classes
    pub property_class_ratio: f64,
    /// Ratio of individuals to classes
    pub individual_class_ratio: f64,
    /// Average number of properties per class, those that name it as their
    /// `rdfs:domain`
    pub avg_properties_per_class: f64,
    /// Percentage of classes with documentation
    pub documented_class_percentage: f64,
    /// Percentage of properties with documentation
    pub documented_property_percentage: f64,
    /// Number of different axiom types used
    pub axiom_type_diversity: usize,
    /// Average number of restrictions per class: each `owl:Restriction` that
    /// it is a subclass of or equivalent to
    pub avg_restrictions_per_class: f64,
}

impl Default for RichnessMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl RichnessMetrics {
    /// Creates empty richness metrics.
    pub fn new() -> Self {
        Self {
            property_class_ratio: 0.0,
            individual_class_ratio: 0.0,
            avg_properties_per_class: 0.0,
            documented_class_percentage: 0.0,
            documented_property_percentage: 0.0,
            axiom_type_diversity: 0,
            avg_restrictions_per_class: 0.0,
        }
    }
}

/// Cohesion metrics measuring how well-connected the ontology is.
///
/// Subjects and the resources they refer to are connected, in both
/// directions; the terms of RDF, RDFS, OWL and XSD connect nothing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CohesionMetrics {
    /// Number of connected components
    pub connected_components: usize,
    /// Size of largest connected component
    pub largest_component_size: usize,
    /// Average path length between the classes that are connected. For more
    /// than 1000 classes it is the average for paths from 1000 of them.
    pub avg_path_length: f64,
    /// Graph density: the share of the possible directed links that exist
    pub density: f64,
}

impl Default for CohesionMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl CohesionMetrics {
    /// Creates empty cohesion metrics.
    pub fn new() -> Self {
        Self {
            connected_components: 0,
            largest_component_size: 0,
            avg_path_length: 0.0,
            density: 0.0,
        }
    }
}

/// Complete quality assessment report for an ontology.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityAssessment {
    /// Structural metrics
    pub structural: StructuralMetrics,
    /// Richness metrics
    pub richness: RichnessMetrics,
    /// Cohesion metrics
    pub cohesion: CohesionMetrics,
    /// Overall quality score (0-100)
    pub overall_score: f64,
    /// Quality issues found
    pub issues: Vec<QualityIssue>,
    /// Recommendations
    pub recommendations: Vec<String>,
}

impl QualityAssessment {
    /// Creates a new quality assessment.
    pub fn new() -> Self {
        Self {
            structural: StructuralMetrics::new(),
            richness: RichnessMetrics::new(),
            cohesion: CohesionMetrics::new(),
            overall_score: 0.0,
            issues: Vec::new(),
            recommendations: Vec::new(),
        }
    }

    /// Generates a summary report.
    pub fn summary(&self) -> String {
        format!(
            "Ontology Quality Assessment\n\
             Overall Score: {:.1}/100\n\
             \n\
             Structural Metrics:\n\
             - Classes: {}\n\
             - Properties: {}\n\
             - Individuals: {}\n\
             - Max Hierarchy Depth: {}\n\
             \n\
             Richness Metrics:\n\
             - Property/Class Ratio: {:.2}\n\
             - Individual/Class Ratio: {:.2}\n\
             - Documented Classes: {:.1}%\n\
             \n\
             Issues Found: {}\n\
             Recommendations: {}",
            self.overall_score,
            self.structural.class_count,
            self.structural.property_count,
            self.structural.individual_count,
            self.structural.max_hierarchy_depth,
            self.richness.property_class_ratio,
            self.richness.individual_class_ratio,
            self.richness.documented_class_percentage,
            self.issues.len(),
            self.recommendations.len()
        )
    }
}

impl Default for QualityAssessment {
    fn default() -> Self {
        Self::new()
    }
}

/// Types of quality issues.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum QualityIssueType {
    /// Missing documentation
    MissingDocumentation,
    /// Orphan class (no connections)
    OrphanClass,
    /// Deep hierarchy (too many levels)
    DeepHierarchy,
    /// Wide class (too many children)
    WideClass,
    /// Empty class (no instances)
    EmptyClass,
    /// Unused property
    UnusedProperty,
    /// Circular dependency
    CircularDependency,
    /// Other issue
    Other,
}

/// Represents a quality issue in an ontology.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QualityIssue {
    /// Type of issue
    pub issue_type: QualityIssueType,
    /// Severity (1-10, 10 being most severe)
    pub severity: u8,
    /// Entity URI that has the issue
    pub entity_uri: String,
    /// Description of the issue
    pub description: String,
    /// Suggested fix
    pub suggested_fix: Option<String>,
}

impl QualityIssue {
    /// Creates a new quality issue.
    pub fn new(
        issue_type: QualityIssueType,
        severity: u8,
        entity_uri: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            issue_type,
            severity: severity.min(10),
            entity_uri: entity_uri.into(),
            description: description.into(),
            suggested_fix: None,
        }
    }

    /// Sets the suggested fix.
    #[allow(dead_code)]
    pub fn with_suggested_fix(mut self, fix: impl Into<String>) -> Self {
        self.suggested_fix = Some(fix.into());
        self
    }
}

/// Analyzer for computing ontology metrics and quality assessment.
pub struct OntologyAnalyzer {
    /// RDF triples to analyze
    triples: Vec<Triple>,
}

impl OntologyAnalyzer {
    /// Creates a new analyzer.
    pub fn new(triples: Vec<Triple>) -> Self {
        Self { triples }
    }

    /// Performs complete quality assessment.
    pub fn assess_quality(&self) -> QualityAssessment {
        let mut assessment = QualityAssessment::new();

        // Compute structural metrics
        let schema = self.schema();
        assessment.structural = self.compute_structural_metrics(&schema);

        // Compute richness metrics
        assessment.richness = self.compute_richness_metrics(&schema, &assessment.structural);

        // Compute cohesion metrics
        assessment.cohesion = self.compute_cohesion_metrics(&schema);

        // Find quality issues
        assessment.issues = self.find_quality_issues(&assessment.structural, &assessment.richness);

        // Generate recommendations
        assessment.recommendations = self.generate_recommendations(&assessment);

        // Compute overall score
        assessment.overall_score = self.compute_overall_score(&assessment);

        assessment
    }

    /// The kinds of the subjects and the class hierarchy.
    fn schema(&self) -> Schema {
        let mut schema = Schema::default();
        let mut links = Vec::new();
        for triple in &self.triples {
            let subject = full(&triple.subject);
            let Some(object) = resource(&triple.object) else {
                continue;
            };
            let predicate = full(&triple.predicate);
            match local(&predicate, &[RDF, RDFS, OWL]) {
                Some("type") => match local(&object, &[RDFS, OWL, RDF]) {
                    Some("Class") => {
                        schema.classes.insert(subject);
                    }
                    Some("ObjectProperty") => {
                        schema.object_properties.insert(subject);
                    }
                    Some("DatatypeProperty") => {
                        schema.datatype_properties.insert(subject);
                    }
                    Some("Restriction") => {
                        schema.restrictions.insert(subject);
                    }
                    Some("NamedIndividual") => {
                        schema.individuals.insert(subject);
                    }
                    // Annotation properties, ontologies, axioms and the like
                    Some(_) => {}
                    None => {
                        schema.individuals.insert(subject);
                    }
                },
                Some("domain") => {
                    schema.domains.insert((object, subject));
                }
                Some(relation @ ("subClassOf" | "equivalentClass")) => {
                    links.push((subject, object, relation == "subClassOf"));
                }
                _ => {}
            }
        }
        for (class, other, below) in links {
            if schema.restrictions.contains(&other) {
                schema.restricted.insert((class, other));
            } else if below && class != other && !is_vocabulary(&other) && !other.starts_with("_:")
            {
                schema.children.entry(other).or_default().insert(class);
            }
        }
        schema
    }

    /// Computes structural metrics.
    fn compute_structural_metrics(&self, schema: &Schema) -> StructuralMetrics {
        let mut metrics = StructuralMetrics::new();
        metrics.triple_count = self.triples.len();
        metrics.class_count = schema.classes.len();
        metrics.object_property_count = schema.object_properties.len();
        metrics.datatype_property_count = schema.datatype_properties.len();
        metrics.property_count = metrics.object_property_count + metrics.datatype_property_count;
        metrics.individual_count = schema.individuals.len();

        let below: HashSet<&String> = schema.children.values().flatten().collect();
        metrics.root_class_count = schema.classes.iter().filter(|c| !below.contains(c)).count();
        metrics.leaf_class_count = schema
            .classes
            .iter()
            .filter(|c| !schema.children.contains_key(*c))
            .count();
        metrics.max_hierarchy_depth = hierarchy_depth(&schema.children);
        if !schema.children.is_empty() {
            let total: usize = schema.children.values().map(HashSet::len).sum();
            metrics.avg_children_per_class = total as f64 / schema.children.len() as f64;
        }
        metrics
    }

    /// Computes richness metrics.
    fn compute_richness_metrics(
        &self,
        schema: &Schema,
        structural: &StructuralMetrics,
    ) -> RichnessMetrics {
        let mut metrics = RichnessMetrics::new();
        let documented: HashSet<String> = self
            .triples
            .iter()
            .filter(|t| {
                matches!(
                    local(&full(&t.predicate), &[RDFS]),
                    Some("label" | "comment")
                )
            })
            .map(|t| full(&t.subject))
            .collect();

        if structural.class_count > 0 {
            let per_class = |count: usize| count as f64 / structural.class_count as f64;
            let of_classes = |pairs: &HashSet<(String, String)>| {
                let known = pairs.iter().filter(|(c, _)| schema.classes.contains(c));
                per_class(known.count())
            };
            metrics.property_class_ratio = per_class(structural.property_count);
            metrics.individual_class_ratio = per_class(structural.individual_count);
            metrics.avg_properties_per_class = of_classes(&schema.domains);
            metrics.avg_restrictions_per_class = of_classes(&schema.restricted);
            metrics.documented_class_percentage =
                per_class(schema.classes.intersection(&documented).count()) * 100.0;
        }
        if structural.property_count > 0 {
            let documented_in =
                |properties: &HashSet<String>| properties.intersection(&documented).count();
            metrics.documented_property_percentage = (documented_in(&schema.object_properties)
                + documented_in(&schema.datatype_properties))
                as f64
                / structural.property_count as f64
                * 100.0;
        }

        let axiom_types: HashSet<_> = self.triples.iter().map(|t| full(&t.predicate)).collect();
        metrics.axiom_type_diversity = axiom_types.len();
        metrics
    }

    /// Computes cohesion metrics.
    fn compute_cohesion_metrics(&self, schema: &Schema) -> CohesionMetrics {
        let mut metrics = CohesionMetrics::new();
        let mut graph = Graph::default();
        let mut links = HashSet::new();
        for triple in &self.triples {
            let subject = graph.node(&full(&triple.subject));
            if let Some(object) = resource(&triple.object).filter(|o| !is_vocabulary(o)) {
                let object = graph.node(&object);
                if subject != object && links.insert((subject, object)) {
                    graph.neighbours[subject].push(object);
                    graph.neighbours[object].push(subject);
                }
            }
        }

        let nodes = graph.neighbours.len();
        let mut visited = vec![false; nodes];
        for start in 0..nodes {
            if !visited[start] {
                let distances = graph.distances(start);
                for (node, _) in &distances {
                    visited[*node] = true;
                }
                metrics.connected_components += 1;
                metrics.largest_component_size =
                    metrics.largest_component_size.max(distances.len());
            }
        }
        if nodes > 1 {
            metrics.density = links.len() as f64 / (nodes as f64 * (nodes - 1) as f64);
        }

        let mut classes: Vec<usize> = schema
            .classes
            .iter()
            .filter_map(|class| graph.numbers.get(class).copied())
            .collect();
        classes.sort_unstable();
        let is_class: HashSet<usize> = classes.iter().copied().collect();
        let (mut length, mut paths) = (0usize, 0usize);
        let step = classes.len().div_ceil(MAX_PATH_SOURCES).max(1);
        for &class in classes.iter().step_by(step) {
            for (node, distance) in graph.distances(class) {
                if node != class && is_class.contains(&node) {
                    length += distance;
                    paths += 1;
                }
            }
        }
        if paths > 0 {
            metrics.avg_path_length = length as f64 / paths as f64;
        }
        metrics
    }

    /// Finds quality issues.
    fn find_quality_issues(
        &self,
        structural: &StructuralMetrics,
        richness: &RichnessMetrics,
    ) -> Vec<QualityIssue> {
        let mut issues = Vec::new();

        // Check for deep hierarchy
        if structural.max_hierarchy_depth > 7 {
            issues.push(QualityIssue::new(
                QualityIssueType::DeepHierarchy,
                7,
                "ontology",
                format!(
                    "Hierarchy depth ({}) exceeds recommended maximum (7)",
                    structural.max_hierarchy_depth
                ),
            ));
        }

        // Check for poor documentation
        if richness.documented_class_percentage < 50.0 {
            issues.push(QualityIssue::new(
                QualityIssueType::MissingDocumentation,
                8,
                "classes",
                format!(
                    "Only {:.1}% of classes are documented",
                    richness.documented_class_percentage
                ),
            ));
        }

        issues
    }

    /// Generates recommendations.
    fn generate_recommendations(&self, assessment: &QualityAssessment) -> Vec<String> {
        let mut recommendations = Vec::new();

        if assessment.richness.documented_class_percentage < 80.0 {
            recommendations
                .push("Add rdfs:label and rdfs:comment to undocumented classes".to_string());
        }

        if assessment.structural.max_hierarchy_depth > 7 {
            recommendations.push("Consider flattening the class hierarchy".to_string());
        }

        if assessment.richness.property_class_ratio < 1.0 {
            recommendations.push(
                "Consider adding more properties to increase ontology expressiveness".to_string(),
            );
        }

        recommendations
    }

    /// Computes overall quality score.
    fn compute_overall_score(&self, assessment: &QualityAssessment) -> f64 {
        let mut score = 100.0;

        // Deduct for issues
        for issue in &assessment.issues {
            score -= issue.severity as f64;
        }

        // Deduct for poor documentation
        let doc_score = (assessment.richness.documented_class_percentage
            + assessment.richness.documented_property_percentage)
            / 2.0;
        score = score.min(doc_score + 20.0);

        score.max(0.0)
    }
}

/// Most classes from which paths are measured.
const MAX_PATH_SOURCES: usize = 1000;

/// What the triples say about classes and properties, by full IRI.
#[derive(Default)]
struct Schema {
    classes: HashSet<String>,
    object_properties: HashSet<String>,
    datatype_properties: HashSet<String>,
    individuals: HashSet<String>,
    restrictions: HashSet<String>,
    /// Pairs of a class and a property with this domain.
    domains: HashSet<(String, String)>,
    /// Pairs of a class and a restriction that applies to it.
    restricted: HashSet<(String, String)>,
    /// The direct subclasses of the classes that have any.
    children: HashMap<String, HashSet<String>>,
}

/// The name of a resource, that of a blank node with `_:`.
fn resource(value: &RdfValue) -> Option<String> {
    match value {
        RdfValue::Uri(iri) => Some(full(iri)),
        RdfValue::BlankNode(label) => Some(format!("_:{label}")),
        RdfValue::Literal(..) | RdfValue::TypedLiteral(..) => None,
    }
}

/// A graph whose nodes are numbered.
#[derive(Default)]
struct Graph {
    numbers: HashMap<String, usize>,
    neighbours: Vec<Vec<usize>>,
}

impl Graph {
    fn node(&mut self, name: &str) -> usize {
        if let Some(&number) = self.numbers.get(name) {
            return number;
        }
        let number = self.neighbours.len();
        self.numbers.insert(name.to_string(), number);
        self.neighbours.push(Vec::new());
        number
    }

    /// The nodes that can be reached and their distances, nearest first.
    fn distances(&self, start: usize) -> Vec<(usize, usize)> {
        let mut visited = HashSet::from([start]);
        let mut found = Vec::new();
        let mut pending = VecDeque::from([(start, 0)]);
        while let Some((node, distance)) = pending.pop_front() {
            found.push((node, distance));
            for &next in &self.neighbours[node] {
                if visited.insert(next) {
                    pending.push_back((next, distance + 1));
                }
            }
        }
        found
    }
}

/// The most steps down from a class. Nothing here is recursive, and every
/// link is followed a fixed number of times, however the classes are linked.
fn hierarchy_depth(children: &HashMap<String, HashSet<String>>) -> usize {
    let (mut down, mut up) = (Graph::default(), Graph::default());
    for (parent, classes) in children {
        for child in classes {
            let (above, below) = (down.node(parent), down.node(child));
            down.neighbours[above].push(below);
            // The same names in the same order have the same numbers.
            up.node(parent);
            up.node(child);
            up.neighbours[below].push(above);
        }
    }

    // Kosaraju: the classes in the order in which a search leaves them ...
    let nodes = down.neighbours.len();
    let mut entered = vec![false; nodes];
    let mut left = Vec::with_capacity(nodes);
    for start in 0..nodes {
        if std::mem::replace(&mut entered[start], true) {
            continue;
        }
        let mut path = vec![(start, 0)];
        while let Some((node, next)) = path.last_mut() {
            if let Some(&child) = down.neighbours[*node].get(*next) {
                *next += 1;
                if !std::mem::replace(&mut entered[child], true) {
                    path.push((child, 0));
                }
            } else {
                left.push(*node);
                path.pop();
            }
        }
    }
    // ... and in reverse, the groups of classes below each other, those above
    // before those below. The level of a group follows from the groups above.
    let mut group = vec![None; nodes];
    let mut levels: Vec<usize> = Vec::new();
    for &start in left.iter().rev() {
        if group[start].is_some() {
            continue;
        }
        let own = levels.len();
        group[start] = Some(own);
        let mut level = 0;
        let mut pending = vec![start];
        while let Some(node) = pending.pop() {
            for &above in &up.neighbours[node] {
                match group[above] {
                    None => {
                        group[above] = Some(own);
                        pending.push(above);
                    }
                    Some(other) if other != own => level = level.max(levels[other] + 1),
                    Some(_) => {}
                }
            }
        }
        levels.push(level);
    }
    levels.into_iter().max().unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_triples() -> Vec<Triple> {
        vec![
            Triple {
                subject: "http://example.org/Person".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("owl:Class".to_string()),
            },
            Triple {
                subject: "http://example.org/Company".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("owl:Class".to_string()),
            },
            Triple {
                subject: "http://example.org/hasName".to_string(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri("owl:DatatypeProperty".to_string()),
            },
        ]
    }

    #[test]
    fn test_structural_metrics() {
        let analyzer = OntologyAnalyzer::new(sample_triples());
        let metrics = analyzer.compute_structural_metrics(&analyzer.schema());

        assert_eq!(metrics.triple_count, 3);
        assert_eq!(metrics.class_count, 2);
        assert_eq!(metrics.datatype_property_count, 1);
    }

    fn assess(triples: &[(&str, &str, &str)]) -> QualityAssessment {
        let triples = triples.iter().map(|(s, p, o)| Triple {
            subject: (*s).to_string(),
            predicate: (*p).to_string(),
            object: match o.strip_prefix("_:") {
                Some(label) => RdfValue::BlankNode(label.to_string()),
                None => RdfValue::Uri((*o).to_string()),
            },
        });
        OntologyAnalyzer::new(triples.collect()).assess_quality()
    }

    #[test]
    fn the_metrics_of_a_small_ontology() {
        let q = assess(&[
            ("ex:A", "rdf:type", "owl:Class"),
            // Full IRIs and prefixed names are the same.
            (
                "ex:B",
                "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
                "http://www.w3.org/2002/07/owl#Class",
            ),
            ("ex:C", "rdf:type", "rdfs:Class"),
            ("ex:A", "rdfs:subClassOf", "owl:Thing"),
            ("ex:B", "rdfs:subClassOf", "ex:A"),
            ("ex:B", "rdfs:subClassOf", "_:r"),
            ("ex:C", "rdfs:subClassOf", "ex:B"),
            ("_:r", "rdf:type", "owl:Restriction"),
            ("_:r", "owl:onProperty", "ex:p"),
            ("ex:p", "rdf:type", "owl:ObjectProperty"),
            ("ex:p", "rdfs:domain", "ex:A"),
            ("ex:p", "rdfs:domain", "ex:B"),
            ("ex:note", "rdf:type", "owl:AnnotationProperty"),
            ("ex:i", "rdf:type", "ex:MyClass"),
        ]);
        let s = &q.structural;
        assert_eq!(
            (s.class_count, s.property_count, s.individual_count),
            (3, 1, 1)
        );
        assert_eq!(
            (
                s.root_class_count,
                s.leaf_class_count,
                s.max_hierarchy_depth
            ),
            (1, 1, 2)
        );
        assert_eq!(s.avg_children_per_class, 1.0);
        assert_eq!(q.richness.avg_properties_per_class, 2.0 / 3.0);
        assert_eq!(q.richness.avg_restrictions_per_class, 1.0 / 3.0);
        // {A, B, C, r, p}, {note}, {i, MyClass}
        assert_eq!(
            (
                q.cohesion.connected_components,
                q.cohesion.largest_component_size
            ),
            (3, 5)
        );
        // A-B 1, B-C 1, A-C 2
        assert_eq!(q.cohesion.avg_path_length, 4.0 / 3.0);
        assert_eq!(q.cohesion.density, 7.0 / 56.0);
    }

    #[test]
    fn depth_ends_in_any_hierarchy() {
        let depth = |links: Vec<(String, String)>| {
            let mut children: HashMap<String, HashSet<String>> = HashMap::new();
            for (child, parent) in links {
                children.entry(parent).or_default().insert(child);
            }
            hierarchy_depth(&children)
        };
        let link = |child: String, parent: String| (child, parent);
        // A root above a cycle of three, with one class below.
        let cycle = ["a r", "b a", "c b", "a c", "d c"]
            .iter()
            .filter_map(|pair| pair.split_once(' '))
            .map(|(child, parent)| link(child.to_string(), parent.to_string()))
            .collect();
        assert_eq!(depth(cycle), 2);
        // 2^60 paths through stacked diamonds.
        let diamonds = (0..60).flat_map(|i| {
            [("l", i), ("r", i)].into_iter().flat_map(move |(side, i)| {
                [
                    link(format!("{side}{i}"), format!("n{i}")),
                    link(format!("n{}", i + 1), format!("{side}{i}")),
                ]
            })
        });
        assert_eq!(depth(diamonds.collect()), 120);
        // Too deep for recursion.
        let chain = (0..100_000).map(|i| link(format!("{}", i + 1), format!("{i}")));
        assert_eq!(depth(chain.collect()), 100_000);
        assert_eq!(depth(Vec::new()), 0);
    }

    #[test]
    fn test_quality_assessment() {
        let analyzer = OntologyAnalyzer::new(sample_triples());
        let assessment = analyzer.assess_quality();

        assert_eq!(assessment.structural.class_count, 2);
        assert!(assessment.overall_score >= 0.0 && assessment.overall_score <= 100.0);
    }

    #[test]
    fn test_quality_issue() {
        let issue = QualityIssue::new(
            QualityIssueType::MissingDocumentation,
            5,
            "http://example.org/MyClass",
            "Class lacks documentation",
        );

        assert_eq!(issue.severity, 5);
        assert_eq!(issue.entity_uri, "http://example.org/MyClass");
    }

    #[test]
    fn test_assessment_summary() {
        let analyzer = OntologyAnalyzer::new(sample_triples());
        let assessment = analyzer.assess_quality();
        let summary = assessment.summary();

        assert!(summary.contains("Overall Score"));
        assert!(summary.contains("Classes"));
    }
}
