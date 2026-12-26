//! SPARQL-star query support for querying RDF-star data.
//!
//! SPARQL-star extends SPARQL to support querying quoted triples (RDF-star).
//! This allows querying metadata about statements.
//!
//! Example SPARQL-star query:
//! ```sparql
//! SELECT ?author ?confidence WHERE {
//!   << :Paris :capitalOf :France >> :saidBy ?author ;
//!                                   :confidence ?confidence .
//! }
//! ```

use crate::iri::checked_variable;
use crate::rdf_io::{PrefixMap, standard_iri};
use crate::rdfstar::{QuotedTriple, RdfStarNode, RdfStarTriple};
use crate::{LodResult, Namespaces, RdfValue};
use std::collections::HashMap;

/// SPARQL-star query builder.
pub struct SparqlStarQuery {
    prefixes: Vec<(String, String)>,
    patterns: Vec<TriplePattern>,
    variables: Vec<String>,
    filters: Vec<String>,
    order_by: Option<Vec<String>>,
    limit: Option<usize>,
    offset: Option<usize>,
}

/// A triple pattern that can include variables and quoted triples.
#[derive(Debug, Clone)]
pub struct TriplePattern {
    pub subject: PatternNode,
    pub predicate: PatternNode,
    pub object: PatternNode,
}

/// A node in a triple pattern can be a variable, value, or quoted triple.
#[derive(Debug, Clone)]
pub enum PatternNode {
    /// Variable (e.g., ?x, ?author)
    Variable(String),
    /// Concrete value
    Value(RdfValue),
    /// URI
    Uri(String),
    /// Quoted triple pattern
    Quoted(Box<TriplePattern>),
}

impl SparqlStarQuery {
    /// Creates a new SPARQL-star query builder.
    pub fn new() -> Self {
        Self {
            prefixes: Vec::new(),
            patterns: Vec::new(),
            variables: Vec::new(),
            filters: Vec::new(),
            order_by: None,
            limit: None,
            offset: None,
        }
    }

    /// Adds a prefix declaration.
    pub fn prefix(mut self, prefix: impl Into<String>, uri: impl Into<String>) -> Self {
        self.prefixes.push((prefix.into(), uri.into()));
        self
    }

    /// Adds a variable to SELECT.
    pub fn select(mut self, var: impl Into<String>) -> Self {
        self.variables.push(var.into());
        self
    }

    /// Adds a triple pattern to the WHERE clause.
    pub fn triple_pattern(
        mut self,
        subject: PatternNode,
        predicate: PatternNode,
        object: PatternNode,
    ) -> Self {
        self.patterns.push(TriplePattern {
            subject,
            predicate,
            object,
        });
        self
    }

    /// Adds a filter condition.
    pub fn filter(mut self, condition: impl Into<String>) -> Self {
        self.filters.push(condition.into());
        self
    }

    /// Sets ORDER BY clause.
    pub fn order_by(mut self, vars: Vec<String>) -> Self {
        self.order_by = Some(vars);
        self
    }

    /// Sets LIMIT clause.
    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }

    /// Sets OFFSET clause.
    pub fn offset(mut self, offset: usize) -> Self {
        self.offset = Some(offset);
        self
    }

    /// Builds the SPARQL-star query string. Every term of the patterns is
    /// checked and written so that it stays one term; the text given to
    /// [`Self::filter`], [`Self::select`] and [`Self::order_by`] is SPARQL
    /// and is taken over as it is.
    ///
    /// # Errors
    ///
    /// [`crate::LodError::InvalidUri`] for a prefix, variable or term that
    /// is not valid.
    pub fn build(&self) -> LodResult<String> {
        let mut namespaces = Namespaces::default();
        for (prefix, uri) in &self.prefixes {
            namespaces.add(prefix.clone(), uri.clone());
        }
        let prefixes = PrefixMap::new(&namespaces)?;
        let mut query = String::new();

        // Prefixes
        for (prefix, uri) in &self.prefixes {
            query.push_str(&format!("PREFIX {}: <{}>\n", prefix, uri));
        }
        if !self.prefixes.is_empty() {
            query.push('\n');
        }

        // SELECT
        query.push_str("SELECT ");
        if self.variables.is_empty() {
            query.push('*');
        } else {
            query.push_str(&self.variables.join(" "));
        }
        query.push_str("\nWHERE {\n");

        // Triple patterns
        for pattern in &self.patterns {
            query.push_str("  ");
            query.push_str(&Self::serialize_pattern(pattern, &prefixes)?);
            query.push_str(" .\n");
        }

        // Filters
        for filter in &self.filters {
            query.push_str(&format!("  FILTER ({})\n", filter));
        }

        query.push_str("}\n");

        // ORDER BY
        if let Some(ref order_vars) = self.order_by {
            query.push_str(&format!("ORDER BY {}\n", order_vars.join(" ")));
        }

        // LIMIT
        if let Some(limit) = self.limit {
            query.push_str(&format!("LIMIT {}\n", limit));
        }

        // OFFSET
        if let Some(offset) = self.offset {
            query.push_str(&format!("OFFSET {}\n", offset));
        }

        Ok(query)
    }

    fn serialize_pattern(pattern: &TriplePattern, prefixes: &PrefixMap) -> LodResult<String> {
        Ok(format!(
            "{} {} {}",
            Self::serialize_node(&pattern.subject, prefixes)?,
            Self::serialize_node(&pattern.predicate, prefixes)?,
            Self::serialize_node(&pattern.object, prefixes)?
        ))
    }

    fn serialize_node(node: &PatternNode, prefixes: &PrefixMap) -> LodResult<String> {
        match node {
            PatternNode::Variable(v) => checked_variable(v),
            PatternNode::Uri(uri) => Ok(prefixes.expand(uri)?.to_string()),
            PatternNode::Value(value) => Ok(prefixes.term(value)?.to_string()),
            PatternNode::Quoted(pattern) => Ok(format!(
                "<< {} >>",
                Self::serialize_pattern(pattern, prefixes)?
            )),
        }
    }
}

impl Default for SparqlStarQuery {
    fn default() -> Self {
        Self::new()
    }
}

/// Pre-built SPARQL-star query templates for common legal queries.
pub struct SparqlStarTemplates;

impl SparqlStarTemplates {
    /// Queries for all assertions made by a specific author.
    pub fn find_assertions_by_author(author_uri: &str) -> SparqlStarQuery {
        SparqlStarQuery::new()
            .prefix("prov", "http://www.w3.org/ns/prov#")
            .select("?s")
            .select("?p")
            .select("?o")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("http://www.w3.org/ns/prov#wasAttributedTo".to_string()),
                PatternNode::Uri(author_uri.to_string()),
            )
    }

    /// Queries for statements with confidence above a threshold.
    pub fn find_high_confidence_statements(min_confidence: f64) -> SparqlStarQuery {
        SparqlStarQuery::new()
            .prefix("legalis", "https://legalis.dev/ontology#")
            .select("?s")
            .select("?p")
            .select("?o")
            .select("?conf")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("https://legalis.dev/ontology#confidence".to_string()),
                PatternNode::Variable("conf".to_string()),
            )
            .filter(format!("?conf >= {}", min_confidence))
    }

    /// Queries for judicial interpretations of a specific statute.
    pub fn find_interpretations_of_statute(statute_uri: &str) -> SparqlStarQuery {
        SparqlStarQuery::new()
            .prefix("legalis", "https://legalis.dev/ontology#")
            .prefix("prov", "http://www.w3.org/ns/prov#")
            .select("?court")
            .select("?case")
            .select("?date")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Uri(statute_uri.to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("https://legalis.dev/ontology#interpretedIn".to_string()),
                PatternNode::Variable("case".to_string()),
            )
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Uri(statute_uri.to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("http://www.w3.org/ns/prov#wasAttributedTo".to_string()),
                PatternNode::Variable("court".to_string()),
            )
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Uri(statute_uri.to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("http://www.w3.org/ns/prov#generatedAtTime".to_string()),
                PatternNode::Variable("date".to_string()),
            )
    }

    /// Queries for conflicting statements (statements with both support and opposition).
    pub fn find_disputed_statements() -> SparqlStarQuery {
        SparqlStarQuery::new()
            .prefix("legalis", "https://legalis.dev/ontology#")
            .select("?s")
            .select("?p")
            .select("?o")
            .select("?supporter")
            .select("?opponent")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("https://legalis.dev/ontology#supportedBy".to_string()),
                PatternNode::Variable("supporter".to_string()),
            )
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("https://legalis.dev/ontology#opposedBy".to_string()),
                PatternNode::Variable("opponent".to_string()),
            )
    }

    /// Queries for provenance chain (who derived from whom).
    pub fn find_provenance_chain(statement_uri: &str) -> SparqlStarQuery {
        SparqlStarQuery::new()
            .prefix("prov", "http://www.w3.org/ns/prov#")
            .select("?derived")
            .select("?original")
            .triple_pattern(
                PatternNode::Uri(statement_uri.to_string()),
                PatternNode::Uri("http://www.w3.org/ns/prov#wasDerivedFrom".to_string()),
                PatternNode::Variable("original".to_string()),
            )
    }
}

/// Matches triple patterns against RDF-star triples in memory. It evaluates
/// neither the filters nor the other clauses of a [`SparqlStarQuery`].
///
/// Terms are compared as RDF does: a standard prefix stands for its
/// namespace (`prov:value` and the full IRI are the same), a literal of the
/// datatype `xsd:string` is a plain one, and language tags have no case.
pub struct SparqlStarExecutor {
    triples: Vec<RdfStarTriple>,
}

impl SparqlStarExecutor {
    /// Creates a new executor with a set of RDF-star triples.
    pub fn new(triples: Vec<RdfStarTriple>) -> Self {
        Self { triples }
    }

    /// Matches one pattern. Returns variable bindings for each match.
    pub fn execute_pattern(&self, pattern: &TriplePattern) -> Vec<HashMap<String, RdfStarNode>> {
        self.execute_patterns(std::slice::from_ref(pattern))
    }

    /// Matches several patterns together: a variable has one value in all of
    /// them. Without a pattern there is one solution, with no bindings.
    pub fn execute_patterns(
        &self,
        patterns: &[TriplePattern],
    ) -> Vec<HashMap<String, RdfStarNode>> {
        let mut solutions = vec![HashMap::new()];
        for pattern in patterns {
            solutions = solutions
                .iter()
                .flat_map(|known| {
                    self.triples.iter().filter_map(|triple| {
                        let mut bindings = known.clone();
                        matches_pattern(
                            pattern,
                            [
                                &triple.subject,
                                &RdfStarNode::uri(&triple.predicate),
                                &triple.object,
                            ],
                            &mut bindings,
                        )
                        .then_some(bindings)
                    })
                })
                .collect();
        }
        solutions
    }
}

/// Compares the nodes of a triple with those of a pattern and binds its
/// variables. After `false`, the bindings are not to be used.
fn matches_pattern(
    pattern: &TriplePattern,
    [subject, predicate, object]: [&RdfStarNode; 3],
    bindings: &mut HashMap<String, RdfStarNode>,
) -> bool {
    matches_node(&pattern.subject, subject, bindings)
        && matches_node(&pattern.predicate, predicate, bindings)
        && matches_node(&pattern.object, object, bindings)
}

fn matches_node(
    pattern: &PatternNode,
    node: &RdfStarNode,
    bindings: &mut HashMap<String, RdfStarNode>,
) -> bool {
    match (pattern, node) {
        (PatternNode::Variable(name), _) => match bindings.get(name) {
            Some(known) => same_node(known, node),
            None => {
                bindings.insert(name.clone(), node.clone());
                true
            }
        },
        (PatternNode::Uri(uri), RdfStarNode::Value(value)) => {
            normal(&RdfValue::Uri(uri.clone())) == normal(value)
        }
        (PatternNode::Value(expected), RdfStarNode::Value(value)) => {
            normal(expected) == normal(value)
        }
        // The triples that a `QuotedTriple` can hold are not nested further,
        // so the recursion ends after one step.
        (PatternNode::Quoted(pattern), RdfStarNode::Quoted(quoted)) => {
            matches_pattern(pattern, nodes(quoted).each_ref(), bindings)
        }
        (PatternNode::Uri(_) | PatternNode::Value(_), RdfStarNode::Quoted(_))
        | (PatternNode::Quoted(_), RdfStarNode::Value(_)) => false,
    }
}

fn nodes(quoted: &QuotedTriple) -> [RdfStarNode; 3] {
    let subject = match quoted.subject.strip_prefix("_:") {
        Some(label) => RdfValue::BlankNode(label.to_string()),
        None => RdfValue::Uri(quoted.subject.clone()),
    };
    [
        RdfStarNode::Value(subject),
        RdfStarNode::uri(&quoted.predicate),
        RdfStarNode::Value(quoted.object.clone()),
    ]
}

fn same_node(a: &RdfStarNode, b: &RdfStarNode) -> bool {
    match (a, b) {
        (RdfStarNode::Value(a), RdfStarNode::Value(b)) => normal(a) == normal(b),
        (RdfStarNode::Quoted(a), RdfStarNode::Quoted(b)) => {
            nodes(a).iter().zip(&nodes(b)).all(|(a, b)| same_node(a, b))
        }
        _ => false,
    }
}

/// One form for all spellings of a term.
fn normal(value: &RdfValue) -> RdfValue {
    let full = |iri: &str| standard_iri(iri).unwrap_or_else(|| iri.to_string());
    match value {
        RdfValue::Uri(iri) => match iri.strip_prefix("_:") {
            Some(label) => RdfValue::BlankNode(label.to_string()),
            None => RdfValue::Uri(full(iri)),
        },
        RdfValue::BlankNode(label) => {
            RdfValue::BlankNode(label.strip_prefix("_:").unwrap_or(label).to_string())
        }
        RdfValue::Literal(text, language) => RdfValue::Literal(
            text.clone(),
            language.as_deref().map(str::to_ascii_lowercase),
        ),
        RdfValue::TypedLiteral(text, datatype) => match full(datatype) {
            datatype if datatype == oxixml_model::vocab::xsd::STRING.as_str() => {
                RdfValue::string(text)
            }
            datatype => RdfValue::TypedLiteral(text.clone(), datatype),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::iri::escape_string;

    #[test]
    fn test_simple_query_build() {
        let query = SparqlStarQuery::new()
            .prefix("ex", "http://example.org/")
            .select("?x")
            .select("?y")
            .triple_pattern(
                PatternNode::Variable("x".to_string()),
                PatternNode::Uri("http://example.org/knows".to_string()),
                PatternNode::Variable("y".to_string()),
            )
            .build()
            .unwrap();

        assert!(query.contains("PREFIX ex:"));
        assert!(query.contains("SELECT ?x ?y"));
        assert!(query.contains("?x <http://example.org/knows> ?y"));
    }

    #[test]
    fn test_quoted_triple_query() {
        let query = SparqlStarQuery::new()
            .select("?author")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Uri("http://example.org/Paris".to_string()),
                    predicate: PatternNode::Uri("http://example.org/capitalOf".to_string()),
                    object: PatternNode::Uri("http://example.org/France".to_string()),
                })),
                PatternNode::Uri("http://example.org/saidBy".to_string()),
                PatternNode::Variable("author".to_string()),
            )
            .build()
            .unwrap();

        assert!(query.contains("<<"));
        assert!(query.contains(">>"));
        assert!(query.contains("?author"));
    }

    #[test]
    fn test_filter_query() {
        let query = SparqlStarQuery::new()
            .select("?x")
            .select("?age")
            .triple_pattern(
                PatternNode::Variable("x".to_string()),
                PatternNode::Uri("http://example.org/age".to_string()),
                PatternNode::Variable("age".to_string()),
            )
            .filter("?age > 18")
            .build()
            .unwrap();

        assert!(query.contains("FILTER (?age > 18)"));
    }

    #[test]
    fn test_limit_offset() {
        let query = SparqlStarQuery::new()
            .select("?x")
            .triple_pattern(
                PatternNode::Variable("x".to_string()),
                PatternNode::Variable("p".to_string()),
                PatternNode::Variable("o".to_string()),
            )
            .limit(10)
            .offset(20)
            .build()
            .unwrap();

        assert!(query.contains("LIMIT 10"));
        assert!(query.contains("OFFSET 20"));
    }

    #[test]
    fn test_order_by() {
        let query = SparqlStarQuery::new()
            .select("?x")
            .select("?y")
            .triple_pattern(
                PatternNode::Variable("x".to_string()),
                PatternNode::Variable("p".to_string()),
                PatternNode::Variable("y".to_string()),
            )
            .order_by(vec!["?x".to_string(), "DESC(?y)".to_string()])
            .build()
            .unwrap();

        assert!(query.contains("ORDER BY ?x DESC(?y)"));
    }

    #[test]
    fn test_template_find_assertions_by_author() {
        let query = SparqlStarTemplates::find_assertions_by_author("http://example.org/Author1")
            .build()
            .unwrap();

        assert!(query.contains("PREFIX prov:"));
        assert!(query.contains("<<"));
        assert!(query.contains("wasAttributedTo"));
    }

    #[test]
    fn test_template_high_confidence() {
        let query = SparqlStarTemplates::find_high_confidence_statements(0.8)
            .build()
            .unwrap();

        assert!(query.contains("confidence"));
        assert!(query.contains("FILTER (?conf >= 0.8)"));
    }

    #[test]
    fn test_template_interpretations() {
        let query =
            SparqlStarTemplates::find_interpretations_of_statute("http://example.org/Statute1")
                .build()
                .unwrap();

        assert!(query.contains("interpretedIn"));
        assert!(query.contains("?court"));
        assert!(query.contains("?case"));
    }

    #[test]
    fn test_template_disputed_statements() {
        let query = SparqlStarTemplates::find_disputed_statements()
            .build()
            .unwrap();

        assert!(query.contains("supportedBy"));
        assert!(query.contains("opposedBy"));
    }

    #[test]
    fn test_executor_simple_match() {
        let triple = RdfStarTriple {
            subject: RdfStarNode::uri("http://example.org/Alice"),
            predicate: "http://example.org/knows".to_string(),
            object: RdfStarNode::uri("http://example.org/Bob"),
        };

        let executor = SparqlStarExecutor::new(vec![triple]);

        let pattern = TriplePattern {
            subject: PatternNode::Variable("x".to_string()),
            predicate: PatternNode::Uri("http://example.org/knows".to_string()),
            object: PatternNode::Variable("y".to_string()),
        };

        let results = executor.execute_pattern(&pattern);
        assert_eq!(results.len(), 1);
        assert!(results[0].contains_key("x"));
        assert!(results[0].contains_key("y"));
    }

    #[test]
    fn test_executor_no_match() {
        let triple = RdfStarTriple {
            subject: RdfStarNode::uri("http://example.org/Alice"),
            predicate: "http://example.org/knows".to_string(),
            object: RdfStarNode::uri("http://example.org/Bob"),
        };

        let executor = SparqlStarExecutor::new(vec![triple]);

        let pattern = TriplePattern {
            subject: PatternNode::Variable("x".to_string()),
            predicate: PatternNode::Uri("http://example.org/likes".to_string()),
            object: PatternNode::Variable("y".to_string()),
        };

        let results = executor.execute_pattern(&pattern);
        assert_eq!(results.len(), 0);
    }

    fn uri(iri: &str) -> PatternNode {
        PatternNode::Uri(iri.to_string())
    }

    fn var(name: &str) -> PatternNode {
        PatternNode::Variable(name.to_string())
    }

    fn pattern(subject: PatternNode, predicate: PatternNode, object: PatternNode) -> TriplePattern {
        TriplePattern {
            subject,
            predicate,
            object,
        }
    }

    fn quoted(subject: PatternNode, predicate: PatternNode, object: PatternNode) -> PatternNode {
        PatternNode::Quoted(Box::new(pattern(subject, predicate, object)))
    }

    fn triple(subject: &str, predicate: &str, object: RdfValue) -> crate::Triple {
        crate::Triple {
            subject: subject.to_string(),
            predicate: predicate.to_string(),
            object,
        }
    }

    /// Two statements with two annotations each.
    fn annotated() -> SparqlStarExecutor {
        let paris = triple("urn:paris", "urn:in", RdfValue::Uri("urn:france".into()));
        let blank = triple("_:x", "urn:in", RdfValue::lang_string("France", "EN"));
        let mut triples = Vec::new();
        for (statement, source, confidence) in [(paris, "urn:john", 0.9), (blank, "urn:mary", 0.5)]
        {
            triples.extend(
                crate::rdfstar::ReificationBuilder::new(statement)
                    .with_source(source)
                    .with_confidence(confidence)
                    .build(),
            );
        }
        assert_eq!(triples.len(), 4);
        SparqlStarExecutor::new(triples)
    }

    #[test]
    fn a_quoted_pattern_is_matched_term_by_term() {
        let executor = annotated();
        let count = |subject| {
            executor
                .execute_pattern(&pattern(subject, var("a"), var("v")))
                .len()
        };
        for (subject, expected) in [
            (quoted(var("s"), var("p"), var("o")), 4),
            (quoted(uri("urn:paris"), var("p"), var("o")), 2),
            (quoted(uri("urn:rome"), var("p"), var("o")), 0),
            (quoted(var("s"), uri("urn:near"), var("o")), 0),
            (quoted(var("s"), var("p"), uri("urn:france")), 2),
            (quoted(var("s"), var("p"), uri("urn:italy")), 0),
            (quoted(uri("_:x"), var("p"), var("o")), 2),
            (
                quoted(
                    PatternNode::Value(RdfValue::BlankNode("x".to_string())),
                    var("p"),
                    PatternNode::Value(RdfValue::lang_string("France", "en")),
                ),
                2,
            ),
            // One variable, two values.
            (quoted(var("s"), var("p"), var("s")), 0),
            (quoted(var("v"), var("p"), var("o")), 0),
            (
                quoted(quoted(var("x"), var("y"), var("z")), var("p"), var("o")),
                0,
            ),
            (uri("urn:paris"), 0),
        ] {
            assert_eq!(count(subject.clone()), expected, "{subject:?}");
        }
    }

    #[test]
    fn a_predicate_is_a_term_like_the_others() {
        let executor = annotated();
        let count = |predicate| {
            let pattern = pattern(var("s"), predicate, var("o"));
            executor.execute_pattern(&pattern).len()
        };
        let full = "http://www.w3.org/ns/prov#wasAttributedTo";
        assert_eq!(count(uri(full)), 2);
        assert_eq!(count(uri("prov:wasAttributedTo")), 2);
        assert_eq!(
            count(PatternNode::Value(RdfValue::Uri(full.to_string()))),
            2
        );
        assert_eq!(count(PatternNode::Value(RdfValue::string(full))), 0);
        assert_eq!(count(quoted(var("a"), var("b"), var("c"))), 0);
        assert_eq!(count(var("s")), 0);
    }

    #[test]
    fn patterns_share_their_variables() {
        let executor = annotated();
        let statement = || quoted(var("s"), var("p"), var("o"));
        let author = uri("http://www.w3.org/ns/prov#wasAttributedTo");
        let confidence = uri("https://legalis.dev/ontology#confidence");
        let found = executor.execute_patterns(&[
            pattern(statement(), author.clone(), var("who")),
            pattern(statement(), confidence, var("confidence")),
        ]);
        let mut rows: Vec<_> = found
            .iter()
            .map(|row| match (&row["who"], &row["confidence"]) {
                (RdfStarNode::Value(who), RdfStarNode::Value(value)) => format!("{who} {value}"),
                other => panic!("{other:?}"),
            })
            .collect();
        rows.sort();
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].starts_with("urn:john 0.9") && rows[1].starts_with("urn:mary 0.5"));
        assert_eq!(executor.execute_patterns(&[]).len(), 1);
    }

    #[test]
    fn test_escape_sparql_string() {
        assert_eq!(escape_string("hello\nworld"), "hello\\nworld");
        assert_eq!(escape_string("say \"hi\""), "say \\\"hi\\\"");
    }

    #[test]
    fn test_pattern_node_creation() {
        let var = PatternNode::Variable("x".to_string());
        assert!(matches!(var, PatternNode::Variable(_)));

        let uri = PatternNode::Uri("http://example.org/test".to_string());
        assert!(matches!(uri, PatternNode::Uri(_)));

        let val = PatternNode::Value(RdfValue::Literal("test".to_string(), None));
        assert!(matches!(val, PatternNode::Value(_)));
    }

    #[test]
    fn test_complex_quoted_pattern() {
        let query = SparqlStarQuery::new()
            .prefix("ex", "http://example.org/")
            .select("?author")
            .select("?confidence")
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("http://example.org/saidBy".to_string()),
                PatternNode::Variable("author".to_string()),
            )
            .triple_pattern(
                PatternNode::Quoted(Box::new(TriplePattern {
                    subject: PatternNode::Variable("s".to_string()),
                    predicate: PatternNode::Variable("p".to_string()),
                    object: PatternNode::Variable("o".to_string()),
                })),
                PatternNode::Uri("http://example.org/confidence".to_string()),
                PatternNode::Variable("confidence".to_string()),
            )
            .filter("?confidence > 0.5")
            .build()
            .unwrap();

        assert!(query.contains("PREFIX ex:"));
        assert!(query.contains("?author"));
        assert!(query.contains("?confidence"));
        assert!(query.contains("FILTER (?confidence > 0.5)"));
    }
}
