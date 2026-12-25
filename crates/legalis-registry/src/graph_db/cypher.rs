//! Cypher text for [`GraphQuery`] and [`QueryFilter`].
//!
//! Two renderings share one generator:
//!
//! - **Parameterised** ([`GraphQuery::try_to_statement`]): every value
//!   (start ids, property values, property keys that cannot be written as an
//!   identifier) travels as a `$` parameter of a
//!   [`legalis_net::neo4j::Statement`]; nothing taken from data is spliced
//!   into the text except labels and relationship types, which Cypher cannot
//!   parameterise and which are written as backtick-quoted identifiers.
//! - **Self-contained text** ([`GraphQuery::to_cypher`],
//!   [`QueryFilter::to_cypher`]): values are written as escaped string
//!   literals and names as backtick-quoted identifiers, both through
//!   `legalis_core::knowledge_graph::cypher` (the one quoting helper of the
//!   workspace), so no value can end a literal or add a clause.
//!
//! Shape of the query (the 0.1.6 text ignored the edge types, wrote
//! `end:'Label'`, which is not Cypher, and applied `type(r)` / `r.key` to the
//! list that a variable-length pattern binds):
//!
//! ```text
//! MATCH (start)-[r:`A`|`B`*1..3]->(end)
//! WHERE start.id IN $start_ids AND end:`Statute` AND all(rel IN r WHERE type(rel) = $p0)
//! RETURN start, r, end
//! ```
//!
//! With a maximum depth the pattern is variable-length and `r` is a list of
//! relationships, so edge filters hold for every relationship of the path
//! (`all(rel IN r WHERE ...)`); without one, `r` is a single relationship.

use legalis_core::knowledge_graph::cypher::{identifier, string_literal};
use legalis_net::neo4j::Statement;
use serde_json::{Map, Value};

use super::{GraphError, GraphQuery, QueryFilter};

/// Where values go: into the text as literals, or into parameters.
enum Sink {
    Literal,
    /// The parameters, and the number of `$pN` values handed out.
    Params(Map<String, Value>, usize),
}

impl Sink {
    /// The Cypher expression for the string `value`.
    fn value(&mut self, value: &str) -> String {
        match self {
            Sink::Literal => string_literal(value),
            Sink::Params(params, next) => {
                let name = format!("p{next}");
                *next += 1;
                params.insert(name.clone(), Value::String(value.to_string()));
                format!("${name}")
            }
        }
    }

    /// The Cypher expression for a list of strings.
    fn list(&mut self, name: &str, values: &[String]) -> String {
        match self {
            Sink::Literal => {
                let items: Vec<String> = values.iter().map(|v| string_literal(v)).collect();
                format!("[{}]", items.join(", "))
            }
            Sink::Params(params, _) => {
                params.insert(
                    name.to_string(),
                    Value::Array(values.iter().cloned().map(Value::String).collect()),
                );
                format!("${name}")
            }
        }
    }
}

/// `owner.key`, with the key as a quoted identifier; a key that Cypher
/// cannot name (empty, or with NUL) is read by subscript, `owner[<value>]`.
fn property(owner: &str, key: &str, sink: &mut Sink) -> String {
    match identifier("property key", key) {
        Ok(quoted) => format!("{owner}.{quoted}"),
        Err(_) => format!("{owner}[{}]", sink.value(key)),
    }
}

/// A label or relationship type. The names of [`super::GraphNodeType`] and
/// [`super::GraphEdgeType`] are fixed, non-empty ASCII words, so quoting
/// cannot fail; the fallback keeps the function total.
fn name(what: &'static str, text: &str) -> String {
    identifier(what, text).unwrap_or_else(|_| format!("`{}`", text.replace('`', "``")))
}

/// One filter, for a single relationship `r` (`variable == false`) or the
/// relationship list of a variable-length pattern.
fn filter(filter: &QueryFilter, variable: bool, sink: &mut Sink) -> String {
    match filter {
        QueryFilter::NodePropertyEquals { key, value } => {
            let lhs = property("end", key, sink);
            format!("{lhs} = {}", sink.value(value))
        }
        QueryFilter::EdgePropertyEquals { key, value } => {
            if variable {
                let lhs = property("rel", key, sink);
                format!("all(rel IN r WHERE {lhs} = {})", sink.value(value))
            } else {
                let lhs = property("r", key, sink);
                format!("{lhs} = {}", sink.value(value))
            }
        }
        QueryFilter::NodeTypeIs(node_type) => {
            format!("end:{}", name("node label", node_type.name()))
        }
        QueryFilter::EdgeTypeIs(edge_type) => {
            let value = sink.value(edge_type.name());
            if variable {
                format!("all(rel IN r WHERE type(rel) = {value})")
            } else {
                format!("type(r) = {value}")
            }
        }
    }
}

fn render(query: &GraphQuery, sink: &mut Sink) -> String {
    let mut text = String::from("MATCH (start)-[r");
    if !query.edge_types.is_empty() {
        let types: Vec<String> = query
            .edge_types
            .iter()
            .map(|t| name("relationship type", t.name()))
            .collect();
        text.push(':');
        text.push_str(&types.join("|"));
    }
    let variable = query.max_depth.is_some();
    let mut conditions = Vec::new();
    match query.max_depth {
        // A depth of zero allows no relationship at all: the pattern keeps
        // one hop and the condition `false` makes the result empty.
        Some(0) => {
            text.push_str("*1..1");
            conditions.push("false".to_string());
        }
        Some(depth) => text.push_str(&format!("*1..{depth}")),
        None => {}
    }
    text.push_str("]->(end)");
    if !query.start_nodes.is_empty() {
        let ids = sink.list("start_ids", &query.start_nodes);
        conditions.push(format!("start.id IN {ids}"));
    }
    for f in &query.filters {
        conditions.push(filter(f, variable, sink));
    }
    if !conditions.is_empty() {
        text.push_str(" WHERE ");
        text.push_str(&conditions.join(" AND "));
    }
    text.push_str(" RETURN start, r, end");
    text
}

impl GraphQuery {
    /// The Cypher text of this query, values written as escaped literals
    /// (see the module documentation for the shape). Prefer
    /// [`Self::try_to_statement`], which keeps every value in a parameter.
    pub fn to_cypher(&self) -> String {
        render(self, &mut Sink::Literal)
    }

    /// The query as a parameterised [`Statement`] for
    /// [`super::Neo4jBackend::run`]: start ids in `$start_ids`, other values
    /// in `$p0`, `$p1`, ...
    ///
    /// # Errors
    ///
    /// [`GraphError::InvalidQuery`] for a maximum depth of zero (no
    /// relationship can match).
    pub fn try_to_statement(&self) -> Result<Statement, GraphError> {
        if self.max_depth == Some(0) {
            return Err(GraphError::InvalidQuery(
                "a maximum depth of 0 matches no relationship".to_string(),
            ));
        }
        let mut sink = Sink::Params(Map::new(), 0);
        let text = render(self, &mut sink);
        let mut statement = Statement::new(text);
        if let Sink::Params(params, _) = sink {
            for (key, value) in params {
                statement = statement.param(&key, value);
            }
        }
        Ok(statement)
    }
}

impl QueryFilter {
    /// The filter as a Cypher condition over `end` and a single relationship
    /// `r`, values written as escaped literals and names as quoted
    /// identifiers (`end.`status` = 'active'`, ``end:`Statute` ``,
    /// `type(r) = 'AMENDS'`).
    pub fn to_cypher(&self) -> String {
        filter(self, false, &mut Sink::Literal)
    }
}
