//! Neural-symbolic reasoning integration for combining neural networks with symbolic reasoning.
//!
//! This module provides interfaces for integrating neural models with RDF knowledge graphs
//! for enhanced legal reasoning capabilities.

use crate::{LodResult, RdfValue, Triple};
use std::collections::{HashMap, HashSet};

mod predict;

type Binding = HashMap<String, RdfValue>;

/// Neural-symbolic reasoner that combines embeddings with logical rules.
pub struct NeuralSymbolicReasoner {
    /// Rule templates learned from data
    rule_templates: Vec<RuleTemplate>,
    /// Confidence threshold for predictions
    confidence_threshold: f64,
}

/// A learned rule template (e.g., "X married-to Y => Y married-to X")
#[derive(Debug, Clone)]
pub struct RuleTemplate {
    pub head: TriplePattern,
    pub body: Vec<TriplePattern>,
    pub confidence: f64,
}

/// A pattern that can match triples
#[derive(Debug, Clone)]
pub struct TriplePattern {
    pub subject: PatternElement,
    pub predicate: PatternElement,
    pub object: PatternElement,
}

/// Elements of a pattern (variable or constant)
#[derive(Debug, Clone)]
pub enum PatternElement {
    Variable(String),
    Constant(String),
}

impl NeuralSymbolicReasoner {
    /// Creates a new neural-symbolic reasoner.
    pub fn new(confidence_threshold: f64) -> Self {
        Self {
            rule_templates: Vec::new(),
            confidence_threshold,
        }
    }

    /// Adds a learned rule template.
    pub fn add_rule(&mut self, rule: RuleTemplate) {
        if rule.confidence >= self.confidence_threshold {
            self.rule_templates.push(rule);
        }
    }

    /// Infers new triples from existing ones using learned rules.
    pub fn infer(&self, triples: &[Triple]) -> Vec<(Triple, f64)> {
        let mut inferred = Vec::new();

        for rule in &self.rule_templates {
            // Match body patterns against triples
            let bindings = self.match_patterns(&rule.body, triples);

            // For each binding, generate head triple
            for binding in bindings {
                if let Some(triple) = self.instantiate_pattern(&rule.head, &binding) {
                    inferred.push((triple, rule.confidence));
                }
            }
        }

        inferred
    }

    /// Returns the number of rules.
    pub fn num_rules(&self) -> usize {
        self.rule_templates.len()
    }

    /// Gets all rules with confidence above a threshold.
    pub fn get_rules_above(&self, threshold: f64) -> Vec<&RuleTemplate> {
        self.rule_templates
            .iter()
            .filter(|r| r.confidence >= threshold)
            .collect()
    }

    fn match_patterns(&self, patterns: &[TriplePattern], triples: &[Triple]) -> Vec<Binding> {
        let mut bindings = vec![Binding::new()];
        for pattern in patterns {
            bindings = bindings
                .iter()
                .flat_map(|binding| {
                    triples
                        .iter()
                        .filter_map(move |triple| match_pattern(pattern, triple, binding))
                })
                .collect();
        }
        bindings
    }

    fn instantiate_pattern(&self, pattern: &TriplePattern, binding: &Binding) -> Option<Triple> {
        // Literals are neither subjects nor predicates.
        let name = |element: &PatternElement| match element {
            PatternElement::Constant(constant) => Some(constant.clone()),
            PatternElement::Variable(var) => match binding.get(var)? {
                RdfValue::Uri(uri) => Some(uri.clone()),
                RdfValue::BlankNode(label) => Some(format!("_:{label}")),
                RdfValue::Literal(..) | RdfValue::TypedLiteral(..) => None,
            },
        };
        let object = match &pattern.object {
            PatternElement::Constant(constant) => RdfValue::Uri(constant.clone()),
            PatternElement::Variable(var) => binding.get(var)?.clone(),
        };
        Some(Triple {
            subject: name(&pattern.subject)?,
            predicate: name(&pattern.predicate)?,
            object,
        })
    }
}

/// The binding extended by what matching `pattern` against `triple` binds.
fn match_pattern(pattern: &TriplePattern, triple: &Triple, binding: &Binding) -> Option<Binding> {
    let resource = |name: &str| match name.strip_prefix("_:") {
        Some(label) => RdfValue::BlankNode(label.to_string()),
        None => RdfValue::Uri(name.to_string()),
    };
    let mut binding = binding.clone();
    let parts = [
        (&pattern.subject, resource(&triple.subject)),
        (&pattern.predicate, resource(&triple.predicate)),
        (&pattern.object, triple.object.clone()),
    ];
    for (element, value) in parts {
        match element {
            PatternElement::Constant(constant) => {
                let text = match &value {
                    RdfValue::Uri(text)
                    | RdfValue::Literal(text, _)
                    | RdfValue::TypedLiteral(text, _) => text.clone(),
                    RdfValue::BlankNode(label) => format!("_:{label}"),
                };
                if *constant != text {
                    return None;
                }
            }
            PatternElement::Variable(var) => {
                if *binding.entry(var.clone()).or_insert_with(|| value.clone()) != value {
                    return None;
                }
            }
        }
    }
    Some(binding)
}

/// Neural link predictor for predicting missing links in knowledge graphs.
///
/// [`Self::predict`] trains TransE embeddings (Bordes et al., 2013) on the
/// links of the graph and ranks links that are not in it. For a relation, the
/// subjects considered are those that share a predicate with a subject of the
/// relation, and the objects those the relation already points to.
///
/// The confidence of a prediction is a logistic function of its score, fitted
/// to tell the triples trained on from corrupted ones (Platt scaling). Being
/// fitted on the training data it is optimistic: it ranks candidates and is
/// not a measured probability.
pub struct NeuralLinkPredictor {
    /// Predicted and added links with confidence scores
    predictions: Vec<(Triple, f64)>,
    /// Those that [`Self::add_prediction`] added
    added: Vec<(Triple, f64)>,
    seed: u64,
}

impl NeuralLinkPredictor {
    /// Creates a new link predictor.
    pub fn new() -> Self {
        Self {
            predictions: Vec::new(),
            added: Vec::new(),
            seed: 0,
        }
    }

    /// Sets the seed of the training. It is 0 when not set.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = seed;
        self
    }

    /// Predicts missing links: those with a confidence above 0.5, at most
    /// three objects for a subject and relation and 1000 in all, the most
    /// confident first, together with those added by hand.
    ///
    /// A graph with too many candidates to score gives none of its own;
    /// [`Self::try_predict`] reports it.
    pub fn predict(&mut self, triples: &[Triple]) -> &[(Triple, f64)] {
        if self.try_predict(triples).is_err() {
            self.predictions = self.added.clone();
        }
        &self.predictions
    }

    /// As [`Self::predict`].
    ///
    /// # Errors
    ///
    /// [`crate::LodError::is_unsupported`] when the graph has more than a
    /// million candidates, and [`crate::LodError::SerializationError`] when
    /// the training gives no finite scores. The predictions are not changed
    /// then.
    pub fn try_predict(&mut self, triples: &[Triple]) -> LodResult<&[(Triple, f64)]> {
        let mut predictions = predict::links(triples, self.seed)?;
        for (triple, confidence) in &self.added {
            predictions.retain(|(t, _)| t != triple);
            predictions.push((triple.clone(), *confidence));
        }
        predictions.sort_by(|a, b| b.1.total_cmp(&a.1));
        self.predictions = predictions;
        Ok(&self.predictions)
    }

    /// Adds a predicted link.
    pub fn add_prediction(&mut self, triple: Triple, confidence: f64) {
        self.added.push((triple.clone(), confidence));
        self.predictions.push((triple, confidence));
    }

    /// Gets predictions above a confidence threshold.
    pub fn get_predictions_above(&self, threshold: f64) -> Vec<&(Triple, f64)> {
        self.predictions
            .iter()
            .filter(|(_, conf)| *conf >= threshold)
            .collect()
    }

    /// Returns the number of predictions.
    pub fn num_predictions(&self) -> usize {
        self.predictions.len()
    }
}

impl Default for NeuralLinkPredictor {
    fn default() -> Self {
        Self::new()
    }
}

/// Knowledge graph completion using neural-symbolic methods.
pub struct KnowledgeGraphCompletion {
    reasoner: NeuralSymbolicReasoner,
    predictor: NeuralLinkPredictor,
}

impl KnowledgeGraphCompletion {
    /// Creates a new knowledge graph completion system.
    pub fn new(confidence_threshold: f64) -> Self {
        Self {
            reasoner: NeuralSymbolicReasoner::new(confidence_threshold),
            predictor: NeuralLinkPredictor::new(),
        }
    }

    /// Completes a knowledge graph by inferring missing triples.
    ///
    /// Symbolic completions are those of the rules, and the reverse of every
    /// link of a symmetric predicate (`owl:sameAs`, `skos:related`,
    /// `skos:exactMatch`, `skos:closeMatch`, or one the graph declares an
    /// `owl:SymmetricProperty`), which follows with certainty. Neural ones are
    /// those of [`NeuralLinkPredictor::predict`].
    pub fn complete(&mut self, triples: &[Triple]) -> Vec<(Triple, f64, CompletionMethod)> {
        let mut completions = Vec::new();

        // Symbolic reasoning
        for (triple, conf) in self.reasoner.infer(triples) {
            completions.push((triple, conf, CompletionMethod::SymbolicReasoning));
        }

        for triple in symmetric_reverses(triples) {
            completions.push((triple, 1.0, CompletionMethod::SymbolicReasoning));
        }

        // Neural prediction
        for (triple, conf) in self.predictor.predict(triples).iter() {
            completions.push((triple.clone(), *conf, CompletionMethod::NeuralPrediction));
        }

        completions
    }

    /// Adds a reasoning rule.
    pub fn add_rule(&mut self, rule: RuleTemplate) {
        self.reasoner.add_rule(rule);
    }

    /// Adds a neural prediction.
    pub fn add_prediction(&mut self, triple: Triple, confidence: f64) {
        self.predictor.add_prediction(triple, confidence);
    }
}

/// Method used for knowledge graph completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompletionMethod {
    /// Completed using symbolic reasoning rules
    SymbolicReasoning,
    /// Completed using neural link prediction
    NeuralPrediction,
}

/// The reverses of the links of symmetric predicates that the graph lacks.
fn symmetric_reverses(triples: &[Triple]) -> Vec<Triple> {
    let full = |name: &str| crate::rdf_io::standard_iri(name).unwrap_or_else(|| name.to_string());
    let (kind, symmetric_class) = (full("rdf:type"), full("owl:SymmetricProperty"));
    let mut symmetric: HashSet<String> = [
        "owl:sameAs",
        "skos:related",
        "skos:exactMatch",
        "skos:closeMatch",
    ]
    .iter()
    .map(|p| full(p))
    .collect();
    symmetric.extend(triples.iter().filter_map(|t| {
        let declares = full(&t.predicate) == kind
            && matches!(&t.object, RdfValue::Uri(o) if full(o) == symmetric_class);
        declares.then(|| full(&t.subject))
    }));
    let mut known: HashSet<(&str, &str, String)> = triples
        .iter()
        .filter_map(|t| match &t.object {
            RdfValue::Uri(o) => Some((t.subject.as_str(), t.predicate.as_str(), o.clone())),
            _ => None,
        })
        .collect();
    let mut reverses = Vec::new();
    for triple in triples {
        if let RdfValue::Uri(object) = &triple.object
            && symmetric.contains(&full(&triple.predicate))
            && known.insert((object, &triple.predicate, triple.subject.clone()))
        {
            reverses.push(Triple {
                subject: object.clone(),
                predicate: triple.predicate.clone(),
                object: RdfValue::Uri(triple.subject.clone()),
            });
        }
    }
    reverses
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_triple(s: &str, p: &str, o: &str) -> Triple {
        Triple {
            subject: s.to_string(),
            predicate: p.to_string(),
            object: RdfValue::Uri(o.to_string()),
        }
    }

    #[test]
    fn test_neural_symbolic_reasoner_new() {
        let reasoner = NeuralSymbolicReasoner::new(0.8);
        assert_eq!(reasoner.confidence_threshold, 0.8);
        assert_eq!(reasoner.num_rules(), 0);
    }

    #[test]
    fn test_add_rule() {
        let mut reasoner = NeuralSymbolicReasoner::new(0.8);
        let rule = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            },
            body: vec![],
            confidence: 0.9,
        };

        reasoner.add_rule(rule);
        assert_eq!(reasoner.num_rules(), 1);
    }

    #[test]
    fn test_add_rule_below_threshold() {
        let mut reasoner = NeuralSymbolicReasoner::new(0.8);
        let rule = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            },
            body: vec![],
            confidence: 0.5,
        };

        reasoner.add_rule(rule);
        assert_eq!(reasoner.num_rules(), 0);
    }

    #[test]
    fn test_neural_link_predictor() {
        let mut predictor = NeuralLinkPredictor::new();
        assert_eq!(predictor.num_predictions(), 0);

        predictor.add_prediction(sample_triple("A", "knows", "B"), 0.9);
        assert_eq!(predictor.num_predictions(), 1);
    }

    #[test]
    fn test_get_predictions_above() {
        let mut predictor = NeuralLinkPredictor::new();
        predictor.add_prediction(sample_triple("A", "knows", "B"), 0.9);
        predictor.add_prediction(sample_triple("C", "knows", "D"), 0.5);

        let high_conf = predictor.get_predictions_above(0.7);
        assert_eq!(high_conf.len(), 1);
    }

    #[test]
    fn test_knowledge_graph_completion() {
        let mut completion = KnowledgeGraphCompletion::new(0.8);

        let rule = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            },
            body: vec![],
            confidence: 0.9,
        };

        completion.add_rule(rule);
        completion.add_prediction(sample_triple("A", "likes", "B"), 0.85);

        let triples = vec![sample_triple("Alice", "knows", "Bob")];
        let completions = completion.complete(&triples);

        assert!(!completions.is_empty());
    }

    #[test]
    fn test_get_rules_above() {
        let mut reasoner = NeuralSymbolicReasoner::new(0.5);

        let rule1 = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            },
            body: vec![],
            confidence: 0.9,
        };

        let rule2 = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:likes".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            },
            body: vec![],
            confidence: 0.6,
        };

        reasoner.add_rule(rule1);
        reasoner.add_rule(rule2);

        let high_conf_rules = reasoner.get_rules_above(0.8);
        assert_eq!(high_conf_rules.len(), 1);
    }

    #[test]
    fn test_simple_inference() {
        let mut reasoner = NeuralSymbolicReasoner::new(0.5);

        // Rule: if X knows Y, then Y knows X (symmetric relation)
        let rule = RuleTemplate {
            head: TriplePattern {
                subject: PatternElement::Variable("Y".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("X".to_string()),
            },
            body: vec![TriplePattern {
                subject: PatternElement::Variable("X".to_string()),
                predicate: PatternElement::Constant("ex:knows".to_string()),
                object: PatternElement::Variable("Y".to_string()),
            }],
            confidence: 0.95,
        };

        reasoner.add_rule(rule);

        let triples = vec![sample_triple("Alice", "ex:knows", "Bob")];
        let inferred = reasoner.infer(&triples);

        assert!(!inferred.is_empty());
    }

    #[test]
    fn symmetric_links_are_reversed_and_literals_stay_literals() {
        let mut completion = KnowledgeGraphCompletion::new(0.5);
        let variable = |name: &str| PatternElement::Variable(name.to_string());
        completion.add_rule(RuleTemplate {
            head: TriplePattern {
                subject: variable("x"),
                predicate: PatternElement::Constant("ex:name".to_string()),
                object: variable("n"),
            },
            body: vec![TriplePattern {
                subject: variable("x"),
                predicate: PatternElement::Constant("rdfs:label".to_string()),
                object: variable("n"),
            }],
            confidence: 0.9,
        });
        let triples = vec![
            sample_triple("ex:a", "owl:sameAs", "ex:b"),
            Triple {
                subject: "ex:a".to_string(),
                predicate: "rdfs:label".to_string(),
                object: RdfValue::string("A"),
            },
        ];
        let completions = completion.complete(&triples);
        let symbolic: Vec<_> = completions
            .iter()
            .filter(|c| c.2 == CompletionMethod::SymbolicReasoning)
            .map(|c| c.0.clone())
            .collect();
        assert!(symbolic.contains(&sample_triple("ex:b", "owl:sameAs", "ex:a")));
        assert!(symbolic.iter().any(|t| t.object == RdfValue::string("A")));
    }

    #[test]
    fn a_second_prediction_keeps_only_what_was_added() {
        let mut predictor = NeuralLinkPredictor::new();
        predictor.add_prediction(sample_triple("A", "knows", "B"), 0.9);
        let chain: Vec<_> = (0..6)
            .map(|i| sample_triple(&format!("n{i}"), "next", &format!("n{}", i + 1)))
            .collect();
        let first = predictor.predict(&chain).to_vec();
        assert_eq!(predictor.predict(&chain), first);
        assert_eq!(predictor.predict(&[]).len(), 1);
    }

    #[test]
    fn test_pattern_element() {
        let var = PatternElement::Variable("X".to_string());
        let const_elem = PatternElement::Constant("ex:knows".to_string());

        assert!(matches!(var, PatternElement::Variable(_)));
        assert!(matches!(const_elem, PatternElement::Constant(_)));
    }

    #[test]
    fn test_completion_method() {
        let method1 = CompletionMethod::SymbolicReasoning;
        let method2 = CompletionMethod::NeuralPrediction;

        assert_eq!(method1, CompletionMethod::SymbolicReasoning);
        assert_ne!(method1, method2);
    }
}
