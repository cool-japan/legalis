//! Automatic relation extraction for legal knowledge graphs.
//!
//! This module provides functionality for automatically extracting semantic relations
//! from legal text and converting them into RDF triples.

use crate::sentences::sentences;
use crate::{LodError, LodResult, RdfValue, Triple};
use regex::{Captures, Regex, RegexBuilder};
use std::collections::HashMap;

mod defaults;

/// Represents a candidate relation extracted from text.
#[derive(Debug, Clone, PartialEq)]
pub struct ExtractedRelation {
    /// Subject entity (e.g., "Article 5")
    pub subject: String,
    /// Relation type (e.g., "references", "amends", "repeals")
    pub relation: RelationType,
    /// Object entity (e.g., "Section 2 of Act X")
    pub object: String,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Source text span that supports this relation
    pub evidence: Option<String>,
}

/// Types of legal relations that can be extracted.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum RelationType {
    /// References another legal document
    References,
    /// Amends another provision
    Amends,
    /// Repeals another provision
    Repeals,
    /// Defines a term or concept
    Defines,
    /// Depends on another provision
    DependsOn,
    /// Conflicts with another provision
    ConflictsWith,
    /// Implements another provision
    Implements,
    /// Derives from another provision
    DerivedFrom,
    /// Custom relation type
    Custom(String),
}

impl RelationType {
    /// Converts the relation type to a URI predicate.
    pub fn to_predicate(&self) -> String {
        match self {
            RelationType::References => "legalis:references".to_string(),
            RelationType::Amends => "legalis:amends".to_string(),
            RelationType::Repeals => "legalis:repeals".to_string(),
            RelationType::Defines => "legalis:defines".to_string(),
            RelationType::DependsOn => "legalis:dependsOn".to_string(),
            RelationType::ConflictsWith => "legalis:conflictsWith".to_string(),
            RelationType::Implements => "legalis:implements".to_string(),
            RelationType::DerivedFrom => "prov:wasDerivedFrom".to_string(),
            RelationType::Custom(s) => crate::iri::legalis_iri(&s.replace(' ', "")),
        }
    }

    /// Parses a relation type from a string pattern.
    pub fn from_pattern(pattern: &str) -> Option<Self> {
        let pattern_lower = pattern.to_lowercase();
        if pattern_lower.contains("reference") || pattern_lower.contains("refer to") {
            Some(RelationType::References)
        } else if pattern_lower.contains("amend") {
            Some(RelationType::Amends)
        } else if pattern_lower.contains("repeal") {
            Some(RelationType::Repeals)
        } else if pattern_lower.contains("define") {
            Some(RelationType::Defines)
        } else if pattern_lower.contains("depend") || pattern_lower.contains("subject to") {
            Some(RelationType::DependsOn)
        } else if pattern_lower.contains("conflict") {
            Some(RelationType::ConflictsWith)
        } else if pattern_lower.contains("implement") {
            Some(RelationType::Implements)
        } else if pattern_lower.contains("derive") {
            Some(RelationType::DerivedFrom)
        } else {
            None
        }
    }
}

fn compile(pattern: &ExtractionPattern) -> LodResult<Regex> {
    let invalid = |what: &dyn std::fmt::Display| {
        LodError::SerializationError(format!("extraction pattern {:?}: {what}", pattern.id))
    };
    if !(0.0..=1.0).contains(&pattern.confidence) {
        return Err(invalid(&"the weight is not from 0 to 1"));
    }
    RegexBuilder::new(&pattern.pattern)
        .size_limit(1 << 22)
        .build()
        .map_err(|e| invalid(&e))
}

/// The ends of a match of a pattern of the caller.
fn custom_ends(captures: &Captures<'_>, provision: &str) -> Vec<(String, String)> {
    let group = |number: usize| captures.get(number).map(|m| m.as_str());
    let named = |name: &str| captures.name(name).map(|m| m.as_str());
    let (subject, object) = match (named("subject"), named("object"), captures.len()) {
        (subject, Some(object), _) => (subject, Some(object)),
        (_, None, 1) => (None, group(0)),
        (_, None, 2) => (None, group(1)),
        (_, None, _) => (group(1), group(2)),
    };
    object
        .map(|object| (subject.unwrap_or(provision).to_string(), object.to_string()))
        .into_iter()
        .collect()
}

/// Pattern-based relation extractor.
///
/// Regular expressions are matched against every sentence of a text. The
/// patterns it starts with know provisions ("Article 5", "Section 2(1) of the
/// Companies Act 2006"), acts named by a title, and "this Act"; they read
/// active and passive voice, and leave out what is negated. They do no
/// grammatical analysis: a subject that is none of these, or a sentence
/// that names more than one possible subject, gives no relation.
pub struct PatternBasedExtractor {
    /// Minimum confidence threshold for accepting relations
    confidence_threshold: f64,
    /// Base URI for generated entities
    base_uri: String,
    /// Extraction patterns, the built-in ones first
    patterns: Vec<ExtractionPattern>,
    /// How many of the patterns are built in
    builtin: usize,
}

/// The subject of a relation that a sentence states without naming one.
pub const CURRENT_PROVISION: &str = "current-provision";

/// A pattern for extracting relations from text.
#[derive(Debug, Clone)]
pub struct ExtractionPattern {
    /// Pattern identifier
    pub id: String,
    /// Regular expression pattern (syntax of the `regex` crate), matched
    /// within one sentence. The groups named `subject` and `object` are the
    /// ends of the relation. Without such names, two groups are subject and
    /// object, one group is the object, and none makes the whole match the
    /// object; a missing subject is [`CURRENT_PROVISION`].
    pub pattern: String,
    /// Relation type this pattern extracts
    pub relation_type: RelationType,
    /// The weight of a match, from 0 to 1. It is what relations of this
    /// pattern report as their confidence; it is not computed from the text.
    pub confidence: f64,
}

impl Default for PatternBasedExtractor {
    fn default() -> Self {
        Self::new()
    }
}

impl PatternBasedExtractor {
    /// Creates a new pattern-based extractor with default patterns.
    pub fn new() -> Self {
        let mut extractor = Self {
            confidence_threshold: 0.5,
            base_uri: "https://example.org/legalis/".to_string(),
            patterns: defaults::patterns(),
            builtin: 0,
        };
        extractor.builtin = extractor.patterns.len();
        extractor
    }

    /// Sets the confidence threshold.
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.confidence_threshold = threshold;
        self
    }

    /// Sets the base URI for entities.
    pub fn with_base_uri(mut self, base_uri: impl Into<String>) -> Self {
        self.base_uri = base_uri.into();
        self
    }

    /// Adds a custom extraction pattern. One that is not a valid regular
    /// expression matches nothing; [`Self::try_add_pattern`] refuses it.
    pub fn add_pattern(&mut self, pattern: ExtractionPattern) {
        self.patterns.push(pattern);
    }

    /// Adds a custom extraction pattern.
    ///
    /// # Errors
    ///
    /// [`LodError::SerializationError`] when the pattern is not a regular
    /// expression or its weight is not from 0 to 1.
    pub fn try_add_pattern(&mut self, pattern: ExtractionPattern) -> LodResult<()> {
        compile(&pattern)?;
        self.patterns.push(pattern);
        Ok(())
    }

    /// Extracts relations from legal text. A sentence that names no subject
    /// speaks of [`CURRENT_PROVISION`].
    pub fn extract(&self, text: &str) -> Vec<ExtractedRelation> {
        self.extract_in(text, CURRENT_PROVISION)
    }

    /// Extracts relations from the text of the provision `provision`, which
    /// is the subject of what names none. Patterns that are not valid are
    /// passed over.
    pub fn extract_in(&self, text: &str, provision: &str) -> Vec<ExtractedRelation> {
        let compiled: Vec<_> = self
            .patterns
            .iter()
            .enumerate()
            .filter_map(|(number, p)| Some((number < self.builtin, compile(p).ok()?, p)))
            .collect();
        self.matches(text, provision, &compiled)
    }

    /// As [`Self::extract_in`], but every pattern has to be valid.
    ///
    /// # Errors
    ///
    /// As [`Self::try_add_pattern`].
    pub fn try_extract(&self, text: &str, provision: &str) -> LodResult<Vec<ExtractedRelation>> {
        let compiled = self
            .patterns
            .iter()
            .enumerate()
            .map(|(number, p)| Ok((number < self.builtin, compile(p)?, p)))
            .collect::<LodResult<Vec<_>>>()?;
        Ok(self.matches(text, provision, &compiled))
    }

    fn matches(
        &self,
        text: &str,
        provision: &str,
        patterns: &[(bool, Regex, &ExtractionPattern)],
    ) -> Vec<ExtractedRelation> {
        let entity = defaults::Entities::new();
        let mut relations: Vec<ExtractedRelation> = Vec::new();
        for sentence in sentences(text) {
            let mut of_sentence: Vec<ExtractedRelation> = Vec::new();
            for (builtin, regex, pattern) in patterns {
                if pattern.confidence < self.confidence_threshold {
                    continue;
                }
                for captures in regex.captures_iter(sentence) {
                    let ends = if *builtin {
                        defaults::ends(
                            sentence,
                            &captures,
                            &pattern.relation_type,
                            &of_sentence,
                            provision,
                            entity.as_ref(),
                        )
                    } else {
                        custom_ends(&captures, provision)
                    };
                    for (subject, object) in ends {
                        let relation = ExtractedRelation {
                            subject,
                            relation: pattern.relation_type.clone(),
                            object,
                            confidence: pattern.confidence,
                            evidence: Some(sentence.to_string()),
                        };
                        let known = of_sentence.iter().any(|r| {
                            r.subject == relation.subject
                                && r.relation == relation.relation
                                && r.object == relation.object
                        });
                        if !known {
                            of_sentence.push(relation);
                        }
                    }
                }
            }
            relations.extend(of_sentence);
        }
        relations
    }

    /// Converts extracted relations to RDF triples.
    pub fn to_triples(&self, relations: &[ExtractedRelation]) -> Vec<Triple> {
        let mut triples = Vec::new();

        for relation in relations {
            let subject = format!("{}{}", self.base_uri, self.normalize_uri(&relation.subject));
            let object = format!("{}{}", self.base_uri, self.normalize_uri(&relation.object));

            // Main relation triple
            triples.push(Triple {
                subject: subject.clone(),
                predicate: relation.relation.to_predicate(),
                object: RdfValue::Uri(object.clone()),
            });

            // Add confidence as a property
            triples.push(Triple {
                subject: subject.clone(),
                predicate: "legalis:confidence".to_string(),
                object: RdfValue::TypedLiteral(
                    relation.confidence.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            // Add evidence if available
            if let Some(ref evidence) = relation.evidence {
                triples.push(Triple {
                    subject: subject.clone(),
                    predicate: "legalis:evidence".to_string(),
                    object: RdfValue::string(evidence),
                });
            }
        }

        triples
    }

    fn normalize_uri(&self, text: &str) -> String {
        crate::iri::encode_segment(
            &text
                .replace(' ', "_")
                .replace(['"', '\''], "")
                .to_lowercase(),
        )
    }
}

/// Relation graph for analyzing extracted relations.
pub struct RelationGraph {
    /// Relations indexed by subject
    by_subject: HashMap<String, Vec<ExtractedRelation>>,
    /// Relations indexed by object
    by_object: HashMap<String, Vec<ExtractedRelation>>,
    /// All relations
    relations: Vec<ExtractedRelation>,
}

impl RelationGraph {
    /// Creates a new relation graph from extracted relations.
    pub fn new(relations: Vec<ExtractedRelation>) -> Self {
        let mut by_subject: HashMap<String, Vec<ExtractedRelation>> = HashMap::new();
        let mut by_object: HashMap<String, Vec<ExtractedRelation>> = HashMap::new();

        for relation in &relations {
            by_subject
                .entry(relation.subject.clone())
                .or_default()
                .push(relation.clone());
            by_object
                .entry(relation.object.clone())
                .or_default()
                .push(relation.clone());
        }

        Self {
            by_subject,
            by_object,
            relations,
        }
    }

    /// Gets all relations where the given entity is the subject.
    pub fn get_outgoing(&self, entity: &str) -> Vec<&ExtractedRelation> {
        self.by_subject
            .get(entity)
            .map(|rels| rels.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all relations where the given entity is the object.
    pub fn get_incoming(&self, entity: &str) -> Vec<&ExtractedRelation> {
        self.by_object
            .get(entity)
            .map(|rels| rels.iter().collect())
            .unwrap_or_default()
    }

    /// Gets all relations of a specific type.
    pub fn get_by_type(&self, relation_type: &RelationType) -> Vec<&ExtractedRelation> {
        self.relations
            .iter()
            .filter(|r| &r.relation == relation_type)
            .collect()
    }

    /// Finds transitive relations (e.g., A references B, B references C).
    pub fn find_transitive(&self, relation_type: &RelationType) -> Vec<(String, String)> {
        let mut transitive = Vec::new();

        for relation in &self.relations {
            if &relation.relation == relation_type {
                // Find relations from the object
                if let Some(next_rels) = self.by_subject.get(&relation.object) {
                    for next_rel in next_rels {
                        if &next_rel.relation == relation_type {
                            transitive.push((relation.subject.clone(), next_rel.object.clone()));
                        }
                    }
                }
            }
        }

        transitive
    }

    /// Gets statistics about the relation graph.
    pub fn stats(&self) -> RelationStats {
        let mut by_type: HashMap<RelationType, usize> = HashMap::new();
        for relation in &self.relations {
            *by_type.entry(relation.relation.clone()).or_insert(0) += 1;
        }

        RelationStats {
            total_relations: self.relations.len(),
            unique_subjects: self.by_subject.len(),
            unique_objects: self.by_object.len(),
            relations_by_type: by_type,
            avg_confidence: self.relations.iter().map(|r| r.confidence).sum::<f64>()
                / self.relations.len() as f64,
        }
    }
}

/// Statistics about extracted relations.
#[derive(Debug, Clone)]
pub struct RelationStats {
    /// Total number of relations
    pub total_relations: usize,
    /// Number of unique subjects
    pub unique_subjects: usize,
    /// Number of unique objects
    pub unique_objects: usize,
    /// Count of relations by type
    pub relations_by_type: HashMap<RelationType, usize>,
    /// Average confidence score
    pub avg_confidence: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_relation_type_to_predicate() {
        assert_eq!(
            RelationType::References.to_predicate(),
            "legalis:references"
        );
        assert_eq!(RelationType::Amends.to_predicate(), "legalis:amends");
        assert_eq!(RelationType::Repeals.to_predicate(), "legalis:repeals");
    }

    #[test]
    fn test_relation_type_from_pattern() {
        assert_eq!(
            RelationType::from_pattern("this reference to"),
            Some(RelationType::References)
        );
        assert_eq!(
            RelationType::from_pattern("amends the provision"),
            Some(RelationType::Amends)
        );
        assert_eq!(
            RelationType::from_pattern("repeals section"),
            Some(RelationType::Repeals)
        );
    }

    #[test]
    fn test_pattern_extractor_creation() {
        let extractor = PatternBasedExtractor::new();
        assert!(!extractor.patterns.is_empty());
        for pattern in &extractor.patterns {
            assert!(compile(pattern).is_ok(), "{}", pattern.id);
        }
        assert_eq!(extractor.confidence_threshold, 0.5);
    }

    #[test]
    fn test_extract_references() {
        let extractor = PatternBasedExtractor::new();
        let text = "This provision refers to Article 5 of the Constitution.";
        let relations = extractor.extract(text);

        assert!(!relations.is_empty());
        assert!(
            relations
                .iter()
                .any(|r| r.relation == RelationType::References)
        );
    }

    #[test]
    fn test_extract_amendments() {
        let extractor = PatternBasedExtractor::new();
        let text = "This Act amends Section 10 of the previous law.";
        let relations = extractor.extract(text);

        assert!(!relations.is_empty());
        assert!(relations.iter().any(|r| r.relation == RelationType::Amends));
    }

    #[test]
    fn test_extract_repeals() {
        let extractor = PatternBasedExtractor::new();
        let text = "Section 3 repeals Article 7 of the old statute.";
        let relations = extractor.extract(text);

        assert!(!relations.is_empty());
        assert!(
            relations
                .iter()
                .any(|r| r.relation == RelationType::Repeals)
        );
    }

    #[test]
    fn test_extract_definitions() {
        let extractor = PatternBasedExtractor::new();
        let text = r#"The term "plaintiff" means a person who brings a case."#;
        let relations = extractor.extract(text);

        assert!(!relations.is_empty());
        assert!(
            relations
                .iter()
                .any(|r| r.relation == RelationType::Defines)
        );
    }

    #[test]
    fn test_confidence_threshold() {
        let extractor = PatternBasedExtractor::new().with_threshold(0.9);
        let text = "This refers to Article 5.";
        let relations = extractor.extract(text);

        // Low confidence relations should be filtered
        assert!(relations.iter().all(|r| r.confidence >= 0.9));
    }

    #[test]
    fn test_to_triples() {
        let extractor = PatternBasedExtractor::new();
        let relations = vec![ExtractedRelation {
            subject: "Article 1".to_string(),
            relation: RelationType::References,
            object: "Article 2".to_string(),
            confidence: 0.9,
            evidence: Some("Article 1 refers to Article 2".to_string()),
        }];

        let triples = extractor.to_triples(&relations);
        assert!(!triples.is_empty());
        assert!(triples.iter().any(|t| t.predicate == "legalis:references"));
        assert!(triples.iter().any(|t| t.predicate == "legalis:confidence"));
        assert!(triples.iter().any(|t| t.predicate == "legalis:evidence"));
    }

    #[test]
    fn test_relation_graph() {
        let relations = vec![
            ExtractedRelation {
                subject: "A".to_string(),
                relation: RelationType::References,
                object: "B".to_string(),
                confidence: 0.9,
                evidence: None,
            },
            ExtractedRelation {
                subject: "B".to_string(),
                relation: RelationType::References,
                object: "C".to_string(),
                confidence: 0.8,
                evidence: None,
            },
        ];

        let graph = RelationGraph::new(relations);
        assert_eq!(graph.get_outgoing("A").len(), 1);
        assert_eq!(graph.get_incoming("B").len(), 1);
    }

    #[test]
    fn test_transitive_relations() {
        let relations = vec![
            ExtractedRelation {
                subject: "A".to_string(),
                relation: RelationType::References,
                object: "B".to_string(),
                confidence: 0.9,
                evidence: None,
            },
            ExtractedRelation {
                subject: "B".to_string(),
                relation: RelationType::References,
                object: "C".to_string(),
                confidence: 0.8,
                evidence: None,
            },
        ];

        let graph = RelationGraph::new(relations);
        let transitive = graph.find_transitive(&RelationType::References);

        assert_eq!(transitive.len(), 1);
        assert_eq!(transitive[0], ("A".to_string(), "C".to_string()));
    }

    #[test]
    fn test_relation_stats() {
        let relations = vec![
            ExtractedRelation {
                subject: "A".to_string(),
                relation: RelationType::References,
                object: "B".to_string(),
                confidence: 0.9,
                evidence: None,
            },
            ExtractedRelation {
                subject: "C".to_string(),
                relation: RelationType::Amends,
                object: "D".to_string(),
                confidence: 0.8,
                evidence: None,
            },
        ];

        let graph = RelationGraph::new(relations);
        let stats = graph.stats();

        assert_eq!(stats.total_relations, 2);
        assert_eq!(stats.unique_subjects, 2);
        assert_eq!(stats.unique_objects, 2);
        assert!((stats.avg_confidence - 0.85).abs() < 0.001);
    }

    #[test]
    fn test_get_by_type() {
        let relations = vec![
            ExtractedRelation {
                subject: "A".to_string(),
                relation: RelationType::References,
                object: "B".to_string(),
                confidence: 0.9,
                evidence: None,
            },
            ExtractedRelation {
                subject: "C".to_string(),
                relation: RelationType::Amends,
                object: "D".to_string(),
                confidence: 0.8,
                evidence: None,
            },
        ];

        let graph = RelationGraph::new(relations);
        let refs = graph.get_by_type(&RelationType::References);

        assert_eq!(refs.len(), 1);
        assert_eq!(refs[0].subject, "A");
    }

    #[test]
    fn test_custom_relation_type() {
        let custom = RelationType::Custom("supersedes".to_string());
        assert_eq!(custom.to_predicate(), "legalis:supersedes");
    }

    fn found(text: &str) -> Vec<(String, RelationType, String)> {
        PatternBasedExtractor::new()
            .extract(text)
            .into_iter()
            .map(|r| (r.subject, r.relation, r.object))
            .collect()
    }

    fn relation(s: &str, r: RelationType, o: &str) -> (String, RelationType, String) {
        (s.to_string(), r, o.to_string())
    }

    #[test]
    fn voices_lists_and_negations_are_read() {
        use RelationType::*;
        assert_eq!(
            found("Article 5 amends Section 2 and repeals Section 3."),
            [
                relation("Article 5", Amends, "Section 2"),
                relation("Article 5", Repeals, "Section 3")
            ]
        );
        assert_eq!(
            found("Section 4(2) of the Companies Act 2006 is hereby repealed by Art. 7."),
            [relation(
                "Art. 7",
                Repeals,
                "Section 4(2) of the Companies Act 2006"
            )]
        );
        assert_eq!(
            found("This Act amends sections 2, and Section 9 refers to Article 1."),
            [
                relation("This Act", Amends, "sections 2"),
                relation("Section 9", References, "Article 1")
            ]
        );
        assert_eq!(
            found("This Act repeals Section 1, Section 2 and Section 3."),
            [
                relation("This Act", Repeals, "Section 1"),
                relation("This Act", Repeals, "Section 2"),
                relation("This Act", Repeals, "Section 3")
            ]
        );
        assert_eq!(
            found("Subject to Article 3, a person may apply."),
            [relation(CURRENT_PROVISION, DependsOn, "Article 3")]
        );
        for negated in [
            "Nothing in this Act amends Section 2.",
            "Section 2 is not amended by Article 5.",
            "This Act does not repeal Section 2.",
            "The Minister repeals Section 2.",
        ] {
            assert_eq!(found(negated), Vec::new(), "{negated}");
        }
    }

    #[test]
    fn the_provision_and_patterns_of_the_caller_are_used() {
        let mut extractor = PatternBasedExtractor::new();
        let relations = extractor.extract_in("Hereby repeals Section 2.", "Article 9");
        assert_eq!(relations[0].subject, "Article 9");
        let pattern = |pattern: &str| ExtractionPattern {
            id: "own".to_string(),
            pattern: pattern.to_string(),
            relation_type: RelationType::Custom("supersedes".to_string()),
            confidence: 0.9,
        };
        assert!(extractor.try_add_pattern(pattern("(")).is_err());
        extractor
            .try_add_pattern(pattern(r"(Rule \d+) supersedes (Rule \d+)"))
            .expect("valid");
        let relations = extractor
            .try_extract("Rule 2 supersedes Rule 1.", "x")
            .expect("valid patterns");
        assert_eq!(relations[0].subject, "Rule 2");
        assert_eq!(relations[0].object, "Rule 1");
        extractor.add_pattern(pattern("("));
        assert!(extractor.try_extract("x", "x").is_err());
        assert_eq!(extractor.extract("Rule 2 supersedes Rule 1.").len(), 1);
    }

    #[test]
    fn test_normalize_uri() {
        let extractor = PatternBasedExtractor::new();
        assert_eq!(extractor.normalize_uri("Article 5"), "article_5");
        assert_eq!(extractor.normalize_uri("\"term\""), "term");
    }
}
