//! Time-aware SPARQL queries for temporal legal knowledge graphs.
//!
//! This module provides query builders and utilities for querying temporal
//! RDF data, including:
//! - Queries at specific points in time
//! - Queries over time ranges
//! - Historical queries
//! - Change detection queries

use crate::iri::{iri_ref, prefix_declaration};
use crate::temporal_rdf::{TEMPORAL_NS, TIME_NS, TimePeriod};
use chrono::{DateTime, Utc};

const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";

fn instant(time: DateTime<Utc>) -> String {
    format!("\"{}\"^^xsd:dateTime", time.to_rfc3339())
}

/// The patterns that bind `?subject ?predicate ?object` of an assertion.
fn statement(assertion: &str, number: &str) -> String {
    format!(
        "  ?{assertion} temporal:assertedTriple ?triple{number} .
  ?triple{number} rdf:subject ?subject .
  ?triple{number} rdf:predicate ?predicate .
  ?triple{number} rdf:object ?object ."
    )
}

/// The patterns that hold when an assertion is valid at `time`: from its
/// start up to its end, or at the one instant when the two are the same.
fn valid(assertion: &str, from: &str, to: &str, time: DateTime<Utc>) -> String {
    let time = instant(time);
    format!(
        "  OPTIONAL {{ ?{assertion} temporal:validFrom ?{from} }}
  OPTIONAL {{ ?{assertion} temporal:validTo ?{to} }}
  FILTER (!bound(?{from}) || ?{from} <= {time})
  FILTER (!bound(?{to}) || ?{to} > {time} || (?{from} = {time} && ?{to} = {time}))
"
    )
}

/// Time-aware SPARQL query builder
#[derive(Debug, Clone)]
pub struct TimeAwareQuery {
    prefixes: Vec<(String, String)>,
    select: Vec<String>,
    where_clauses: Vec<String>,
    filter: Option<String>,
    order_by: Option<String>,
    limit: Option<usize>,
}

impl Default for TimeAwareQuery {
    fn default() -> Self {
        Self::new()
    }
}

impl TimeAwareQuery {
    /// Creates a new time-aware query builder
    pub fn new() -> Self {
        let mut query = Self {
            prefixes: Vec::new(),
            select: Vec::new(),
            where_clauses: Vec::new(),
            filter: None,
            order_by: None,
            limit: None,
        };

        // Add standard prefixes
        query.add_prefix("temporal", TEMPORAL_NS);
        query.add_prefix("time", TIME_NS);
        query.add_prefix("xsd", "http://www.w3.org/2001/XMLSchema#");

        query
    }

    /// Adds a prefix
    pub fn add_prefix(&mut self, prefix: &str, uri: &str) {
        self.prefixes.push((prefix.to_string(), uri.to_string()));
    }

    /// Adds a SELECT variable
    pub fn select(&mut self, var: &str) -> &mut Self {
        self.select.push(var.to_string());
        self
    }

    /// Adds a WHERE clause
    pub fn where_clause(&mut self, clause: &str) -> &mut Self {
        self.where_clauses.push(clause.to_string());
        self
    }

    /// Sets ORDER BY
    pub fn order_by(&mut self, order: &str) -> &mut Self {
        self.order_by = Some(order.to_string());
        self
    }

    /// Sets LIMIT
    pub fn limit(&mut self, limit: usize) -> &mut Self {
        self.limit = Some(limit);
        self
    }

    /// Queries triples valid at a specific time. An assertion without a
    /// valid time holds always, as [`crate::temporal_rdf::TemporalTriple::is_valid_at`]
    /// has it.
    pub fn valid_at(time: DateTime<Utc>) -> String {
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

SELECT ?subject ?predicate ?object
WHERE {{
  ?assertion a temporal:TemporalAssertion .
{}
{}}}
"#,
            statement("assertion", ""),
            valid("assertion", "validFrom", "validTo", time),
        )
    }

    /// Queries changes that occurred during a time period: what was recorded
    /// in it (`"addition"`) and what was withdrawn (`"deletion"`). A period
    /// without an end includes everything after its start.
    pub fn changes_during(period: &TimePeriod) -> String {
        let mut range = format!("?changeTime >= {}", instant(period.start));
        if let Some(end) = period.end {
            range.push_str(&format!(" && ?changeTime < {}", instant(end)));
        }
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

SELECT ?subject ?predicate ?object ?changeTime ?changeType
WHERE {{
  ?assertion a temporal:TemporalAssertion .
{}
  {{
    ?assertion temporal:transactionFrom ?changeTime .
    BIND ("addition" AS ?changeType)
  }}
  UNION
  {{
    ?assertion temporal:transactionTo ?changeTime .
    BIND ("deletion" AS ?changeType)
  }}
  FILTER ({range})
}}
ORDER BY ?changeTime
"#,
            statement("assertion", ""),
        )
    }

    /// Queries the history of a specific subject
    pub fn history_of(subject_uri: &str) -> String {
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>

SELECT ?predicate ?object ?validFrom ?validTo ?transactionFrom
WHERE {{
  ?assertion a temporal:TemporalAssertion .
  ?assertion temporal:assertedTriple ?triple .
  ?triple rdf:subject {} .
  ?triple rdf:predicate ?predicate .
  ?triple rdf:object ?object .
  OPTIONAL {{ ?assertion temporal:validFrom ?validFrom }}
  OPTIONAL {{ ?assertion temporal:validTo ?validTo }}
  OPTIONAL {{ ?assertion temporal:transactionFrom ?transactionFrom }}
}}
ORDER BY DESC(?validFrom)
"#,
            iri_ref(subject_uri)
        )
    }

    /// Queries facts that were true at one time but not at another
    pub fn changed_between(time1: DateTime<Utc>, time2: DateTime<Utc>) -> String {
        let side = |here, there, change: &str| {
            format!(
                r#"  {{
    ?assertion1 a temporal:TemporalAssertion .
{}
{}
    FILTER NOT EXISTS {{
      ?assertion2 a temporal:TemporalAssertion .
{}
{}    }}
    BIND ("{change}" AS ?changeType)
  }}
"#,
                statement("assertion1", "1"),
                valid("assertion1", "vf1", "vt1", here),
                statement("assertion2", "2"),
                valid("assertion2", "vf2", "vt2", there),
            )
        };
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>
PREFIX xsd: <http://www.w3.org/2001/XMLSchema#>

SELECT DISTINCT ?subject ?predicate ?object ?changeType
WHERE {{
{}  UNION
{}}}
"#,
            side(time1, time2, "removed"),
            side(time2, time1, "added"),
        )
    }

    /// Queries pairs of assertions about one subject and predicate whose
    /// valid times overlap. An assertion without an end is still valid.
    /// Every pair is returned once.
    pub fn overlapping_validities(subject_uri: &str) -> String {
        let subject = iri_ref(subject_uri);
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>

SELECT ?assertion1 ?assertion2 ?vf1 ?vt1 ?vf2 ?vt2
WHERE {{
  ?assertion1 a temporal:TemporalAssertion .
  ?assertion1 temporal:assertedTriple ?triple1 .
  ?triple1 rdf:subject {subject} .
  ?triple1 rdf:predicate ?predicate .
  ?assertion1 temporal:validFrom ?vf1 .
  OPTIONAL {{ ?assertion1 temporal:validTo ?vt1 }}

  ?assertion2 a temporal:TemporalAssertion .
  ?assertion2 temporal:assertedTriple ?triple2 .
  ?triple2 rdf:subject {subject} .
  ?triple2 rdf:predicate ?predicate .
  ?assertion2 temporal:validFrom ?vf2 .
  OPTIONAL {{ ?assertion2 temporal:validTo ?vt2 }}

  FILTER (?assertion1 != ?assertion2)
  FILTER (str(?assertion1) < str(?assertion2))
  FILTER ((!bound(?vt2) || ?vf1 < ?vt2) && (!bound(?vt1) || ?vf2 < ?vt1))
}}
"#
        )
    }

    /// Queries the current (most recent) state: what is valid without an end
    pub fn current_state() -> String {
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>

SELECT ?subject ?predicate ?object ?validFrom
WHERE {{
  ?assertion a temporal:TemporalAssertion .
{}
  ?assertion temporal:validFrom ?validFrom .
  FILTER NOT EXISTS {{ ?assertion temporal:validTo ?validTo }}
}}
ORDER BY DESC(?validFrom)
"#,
            statement("assertion", ""),
        )
    }

    /// Queries for the versions of the statute with the IRI `statute_id`
    /// over time: the resources that realize it, with the valid times of the
    /// assertions about them
    pub fn statute_versions(statute_id: &str) -> String {
        format!(
            r#"PREFIX temporal: <{TEMPORAL_NS}>
PREFIX rdf: <{RDF_NS}>
PREFIX eli: <http://data.europa.eu/eli/ontology#>
PREFIX dcterms: <http://purl.org/dc/terms/>

SELECT DISTINCT ?version ?validFrom ?validTo ?title
WHERE {{
  ?version eli:realizes {} .
  ?version dcterms:title ?title .
  ?assertion temporal:assertedTriple ?triple .
  ?triple rdf:subject ?version .
  ?assertion a temporal:TemporalAssertion .
  ?assertion temporal:validFrom ?validFrom .
  OPTIONAL {{ ?assertion temporal:validTo ?validTo }}
}}
ORDER BY ?validFrom
"#,
            iri_ref(statute_id)
        )
    }

    /// Builds the SPARQL query string
    pub fn build(&self) -> String {
        let mut query = String::new();

        // Prefixes
        for (prefix, uri) in &self.prefixes {
            query.push_str(&prefix_declaration(prefix, uri));
        }
        query.push('\n');

        // SELECT
        query.push_str("SELECT ");
        if self.select.is_empty() {
            query.push('*');
        } else {
            query.push_str(&self.select.join(" "));
        }
        query.push_str("\nWHERE {\n");

        // WHERE clauses
        for clause in &self.where_clauses {
            query.push_str("  ");
            query.push_str(clause);
            if !clause.trim().ends_with('.') && !clause.trim().ends_with('}') {
                query.push_str(" .");
            }
            query.push('\n');
        }

        // FILTER
        if let Some(ref filter) = self.filter {
            query.push_str("  FILTER (");
            query.push_str(filter);
            query.push_str(")\n");
        }

        query.push_str("}\n");

        // ORDER BY
        if let Some(ref order_by) = self.order_by {
            query.push_str("ORDER BY ");
            query.push_str(order_by);
            query.push('\n');
        }

        // LIMIT
        if let Some(limit) = self.limit {
            query.push_str(&format!("LIMIT {}\n", limit));
        }

        query
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_valid_at_query() {
        let time = Utc::now();
        let query = TimeAwareQuery::valid_at(time);

        assert!(query.contains("PREFIX temporal:"));
        assert!(query.contains("temporal:TemporalAssertion"));
        assert!(query.contains("temporal:validFrom"));
        assert!(query.contains("temporal:validTo"));
    }

    #[test]
    fn test_changes_during_query() {
        let start = Utc::now();
        let end = start + chrono::Duration::hours(1);
        let period = TimePeriod::new(start, Some(end));

        let query = TimeAwareQuery::changes_during(&period);

        assert!(query.contains("temporal:transactionFrom"));
        assert!(query.contains("FILTER"));
        assert!(query.contains("ORDER BY"));
    }

    #[test]
    fn test_history_of_query() {
        let query = TimeAwareQuery::history_of("https://example.org/statute/123");

        assert!(query.contains("temporal:TemporalAssertion"));
        assert!(query.contains("ORDER BY DESC"));
        assert!(query.contains("https://example.org/statute/123"));
    }

    #[test]
    fn test_changed_between_query() {
        let time1 = Utc::now();
        let time2 = time1 + chrono::Duration::days(1);

        let query = TimeAwareQuery::changed_between(time1, time2);

        assert!(query.contains("UNION"));
        assert!(query.contains("?changeType"));
        assert!(query.contains("\"removed\""));
        assert!(query.contains("\"added\""));
    }

    #[test]
    fn test_overlapping_validities_query() {
        let query = TimeAwareQuery::overlapping_validities("https://example.org/law/1");

        assert!(query.contains("?assertion1"));
        assert!(query.contains("?assertion2"));
        assert!(query.contains("FILTER (?assertion1 != ?assertion2)"));
    }

    #[test]
    fn test_current_state_query() {
        let query = TimeAwareQuery::current_state();

        assert!(query.contains("FILTER NOT EXISTS"));
        assert!(query.contains("temporal:validTo"));
        assert!(query.contains("ORDER BY DESC"));
    }

    #[test]
    fn test_statute_versions_query() {
        let query = TimeAwareQuery::statute_versions("https://example.org/statute/123");

        assert!(query.contains("eli:realizes"));
        assert!(query.contains("dcterms:title"));
        assert!(query.contains("ORDER BY ?validFrom"));
    }

    #[test]
    fn test_query_builder() {
        let mut query = TimeAwareQuery::new();
        query
            .select("?s")
            .select("?p")
            .select("?o")
            .where_clause("?s ?p ?o")
            .order_by("?s")
            .limit(10);

        let sparql = query.build();

        assert!(sparql.contains("SELECT ?s ?p ?o"));
        assert!(sparql.contains("WHERE"));
        assert!(sparql.contains("ORDER BY ?s"));
        assert!(sparql.contains("LIMIT 10"));
    }
}
