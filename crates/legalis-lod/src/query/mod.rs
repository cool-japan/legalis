//! Evaluating SPARQL 1.1 queries over an in-memory dataset.
//!
//! [`Dataset::query`] parses a query and evaluates its algebra: basic graph
//! patterns, property paths, `OPTIONAL`, `UNION`, `MINUS`, `FILTER` with
//! `EXISTS`, `BIND`, `VALUES`, sub-queries, aggregates, solution modifiers,
//! named graphs, `FROM`, and the four query forms. The functions are those
//! of SPARQL 1.1 with these exceptions, which are refused with
//! [`QueryError::Unsupported`] and never answered wrongly:
//!
//! - `SERVICE` (nothing here opens a connection);
//! - `BNODE` with an argument;
//! - extension functions other than the XSD casts and, of GeoSPARQL,
//!   `geof:sfEquals`, `sfDisjoint`, `sfIntersects`, `sfTouches`,
//!   `sfWithin`, `sfContains`, `sfOverlaps`, `sfCrosses`, `geof:distance`
//!   in metres and `geof:metricArea` (see [`crate::geometry`]).
//!
//! `NOW`, `RAND`, `UUID` and `STRUUID` need a time or a seed in
//! [`QueryOptions`]; without one they are [`QueryError::NotConfigured`].
//!
//! `DESCRIBE` returns the concise bounded description of each resource: its
//! statements, and those of the blank nodes they lead to.
//!
//! The standard prefixes (`eli`, `dcterms`, `legalis`, `skos`, ...) are declared for every
//! query. The size of a query, the work and the memory it may take are
//! limited by [`QueryLimits`].

mod budget;
mod eval;
mod expr;
mod functions;
mod graph;
mod scan;
mod value;

pub use graph::Dataset;

use crate::rdf_io::{from_model_term, from_model_triple};
use crate::types::{LodError, LodResult, Namespaces, RdfValue, Triple};
use chrono::{DateTime, Utc};
use oxixml_sparql_syntax::SparqlParser;

/// Why a query has no answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum QueryError {
    /// The text is not a SPARQL 1.1 query.
    #[error("SPARQL syntax: {0}")]
    Syntax(String),
    /// The query, or the work it needs, is larger than allowed.
    #[error("query limit exceeded: {0}")]
    Limit(String),
    /// A feature this engine does not have.
    #[error("unsupported: {0}")]
    Unsupported(String),
    /// A value the query needs was not given in [`QueryOptions`].
    #[error("not configured: {0}")]
    NotConfigured(String),
    /// `FROM` or `FROM NAMED` names a graph the dataset does not have.
    #[error("no such graph: {0}")]
    UnknownGraph(String),
    /// A term of the data cannot be represented in the result.
    #[error("result: {0}")]
    Result(String),
}

impl From<QueryError> for LodError {
    fn from(error: QueryError) -> Self {
        match error {
            QueryError::Unsupported(what) => Self::unsupported(what),
            QueryError::NotConfigured(what) => Self::not_configured(what),
            other => Self::SerializationError(other.to_string()),
        }
    }
}

/// Bounds on the size of a query and on its evaluation.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct QueryLimits {
    /// Bytes of query text (64 KiB).
    pub max_length: usize,
    /// Solutions in any intermediate result (1 million).
    pub max_solutions: usize,
    /// Elementary steps: index entries read, solutions produced, and each
    /// KiB of text copied (100 million).
    pub max_steps: u64,
    /// Bytes of text that the query holds at one time besides the data: the
    /// terms it makes, and those one expression works on (128 MiB).
    pub max_text_bytes: usize,
    /// Bytes of the answer, in which every solution has its own copy of its
    /// terms (512 MiB).
    pub max_result_bytes: usize,
}

impl Default for QueryLimits {
    fn default() -> Self {
        Self {
            max_length: 64 * 1024,
            max_solutions: 1_000_000,
            max_steps: 100_000_000,
            max_text_bytes: 128 << 20,
            max_result_bytes: 512 << 20,
        }
    }
}

/// What a query may draw on besides the data.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct QueryOptions {
    /// Bounds on size and work.
    pub limits: QueryLimits,
    /// The value of `NOW()`.
    pub now: Option<DateTime<Utc>>,
    /// Seed of `RAND()`, `UUID()` and `STRUUID()`.
    pub seed: Option<u64>,
    /// Further prefixes, by name.
    pub prefixes: Vec<(String, String)>,
}

impl QueryOptions {
    /// Default limits, no time and no seed.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the limits.
    #[must_use]
    pub fn with_limits(mut self, limits: QueryLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Sets the value of `NOW()`.
    #[must_use]
    pub fn with_now(mut self, now: DateTime<Utc>) -> Self {
        self.now = Some(now);
        self
    }

    /// Sets the seed of the random functions.
    #[must_use]
    pub fn with_seed(mut self, seed: u64) -> Self {
        self.seed = Some(seed);
        self
    }

    /// Declares a prefix.
    #[must_use]
    pub fn with_prefix(mut self, name: impl Into<String>, iri: impl Into<String>) -> Self {
        self.prefixes.push((name.into(), iri.into()));
        self
    }
}

/// The answer to a `SELECT` query.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Solutions {
    /// The variables, without `?`, in the order of the query.
    pub variables: Vec<String>,
    /// One value per variable and solution; `None` where it is unbound.
    pub rows: Vec<Vec<Option<RdfValue>>>,
}

impl Solutions {
    /// The values of one variable, unbound ones left out. Empty when the
    /// query has no such variable.
    pub fn column<'a>(&'a self, variable: &str) -> impl Iterator<Item = &'a RdfValue> {
        let at = self.variables.iter().position(|name| name == variable);
        self.rows
            .iter()
            .filter_map(move |row| at.and_then(|i| row.get(i)).and_then(Option::as_ref))
    }
}

/// The answer to a query.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum QueryResults {
    /// Of `SELECT`.
    Solutions(Solutions),
    /// Of `ASK`.
    Boolean(bool),
    /// Of `CONSTRUCT` and `DESCRIBE`, without repetitions, with full IRIs.
    Graph(Vec<Triple>),
}

impl QueryResults {
    /// The number of solutions or statements; `None` for `ASK`.
    #[must_use]
    pub fn count(&self) -> Option<usize> {
        match self {
            Self::Solutions(solutions) => Some(solutions.rows.len()),
            Self::Boolean(_) => None,
            Self::Graph(triples) => Some(triples.len()),
        }
    }
}

/// Parses a query within the length and nesting limits.
pub(crate) fn parse(
    text: &str,
    options: &QueryOptions,
) -> Result<oxixml_sparql_syntax::Query, QueryError> {
    scan::check(text, options.limits.max_length)?;
    let mut parser = SparqlParser::new();
    let standard = Namespaces::standard_prefixes();
    let standard = standard
        .iter()
        .map(|(name, iri)| (name.to_string(), iri.to_string()));
    for (name, iri) in standard.chain(options.prefixes.iter().cloned()) {
        parser = parser
            .with_prefix(name.as_str(), iri.as_str())
            .map_err(|e| QueryError::Syntax(format!("prefix {name:?}: {e}")))?;
    }
    parser
        .parse_query(text)
        .map_err(|e| QueryError::Syntax(e.to_string()))
}

/// Relative IRI references are resolved against the address a request is sent
/// to, which is not known here; any base shows whether the syntax is right.
const SOME_BASE: &str = "http://localhost/";

fn syntax_parser() -> Result<SparqlParser, QueryError> {
    SparqlParser::new()
        .with_base_iri(SOME_BASE)
        .map_err(|e| QueryError::Syntax(e.to_string()))
}

/// Checks that `text` is a SPARQL 1.1 query. Only the prefixes it declares
/// itself are known; relative IRI references are accepted.
///
/// # Errors
///
/// [`QueryError::Syntax`] or [`QueryError::Limit`].
pub fn check_query_syntax(text: &str) -> Result<(), QueryError> {
    scan::check(text, QueryLimits::default().max_length)?;
    syntax_parser()?
        .parse_query(text)
        .map(drop)
        .map_err(|e| QueryError::Syntax(e.to_string()))
}

/// Checks that `text` is a SPARQL 1.1 update. Only the prefixes it declares
/// itself are known; relative IRI references are accepted.
///
/// # Errors
///
/// [`QueryError::Syntax`] or [`QueryError::Limit`].
pub fn check_update_syntax(text: &str) -> Result<(), QueryError> {
    scan::check(text, QueryLimits::default().max_length)?;
    syntax_parser()?
        .parse_update(text)
        .map(drop)
        .map_err(|e| QueryError::Syntax(e.to_string()))
}

impl Dataset {
    /// A dataset with one (default) graph.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when a term is not valid RDF.
    pub fn from_triples(triples: &[Triple], namespaces: &Namespaces) -> LodResult<Self> {
        let prefixes = crate::rdf_io::PrefixMap::new(namespaces)?;
        let mut dataset = Self::default();
        for triple in triples {
            dataset.insert(None, &prefixes.to_model(triple)?)?;
        }
        Ok(dataset)
    }

    /// A dataset of a default graph and named graphs.
    ///
    /// # Errors
    ///
    /// [`LodError::InvalidUri`] when a term is not valid RDF.
    pub fn from_quads(quads: &[crate::rdf_io::Quad], namespaces: &Namespaces) -> LodResult<Self> {
        let prefixes = crate::rdf_io::PrefixMap::new(namespaces)?;
        let mut dataset = Self::default();
        for quad in quads {
            let graph = quad
                .graph
                .as_deref()
                .map(|name| prefixes.subject(name))
                .transpose()?;
            dataset.insert(graph, &prefixes.to_model(&quad.triple)?)?;
        }
        Ok(dataset)
    }

    /// Answers a query with the default options.
    ///
    /// # Errors
    ///
    /// Every variant of [`QueryError`].
    pub fn query(&self, text: &str) -> Result<QueryResults, QueryError> {
        self.query_with(text, &QueryOptions::default())
    }

    /// Answers a query.
    ///
    /// # Errors
    ///
    /// Every variant of [`QueryError`].
    pub fn query_with(
        &self,
        text: &str,
        options: &QueryOptions,
    ) -> Result<QueryResults, QueryError> {
        self.run(&parse(text, options)?, options)
    }

    /// Answers a query that has been parsed.
    pub(crate) fn run(
        &self,
        query: &oxixml_sparql_syntax::Query,
        options: &QueryOptions,
    ) -> Result<QueryResults, QueryError> {
        eval::run(self, query, options)
    }
}

fn result_error(error: LodError) -> QueryError {
    QueryError::Result(error.to_string())
}

fn to_value(term: &oxixml_model::Term) -> Result<RdfValue, QueryError> {
    from_model_term(term).map_err(result_error)
}

fn to_triple(triple: &oxixml_model::Triple) -> Result<Triple, QueryError> {
    from_model_triple(triple).map_err(result_error)
}

#[cfg(test)]
mod tests;
