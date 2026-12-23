//! Cypher (Neo4j) export with quoting.
//!
//! Every value that comes from the graph is written as an escaped string
//! literal (`'...'` with `\\`, `\'`, `\n`, `\r`, `\t`, `\b`, `\f` and
//! `\uXXXX` for the other control characters) and every label, relationship
//! type and property key as a backtick-quoted identifier (a backtick inside
//! is doubled), so that no label, title, property or relationship name can
//! end a literal or inject a clause. Nodes are written in id order and
//! properties in key order, so the output is deterministic.

use super::KnowledgeGraph;
use std::fmt::Write as _;

/// Why a graph cannot be exported.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CypherError {
    /// A label, relationship type or property key is empty or contains NUL;
    /// Cypher cannot name it.
    #[error("{what} {name:?} cannot be written as a Cypher identifier")]
    InvalidIdentifier {
        /// What the identifier names.
        what: &'static str,
        /// The offending text.
        name: String,
    },
    /// A property key collides with a key the export writes itself.
    #[error("property {key:?} of {owner} collides with the exported key of the same name")]
    ReservedProperty {
        /// The node id or edge description.
        owner: String,
        /// The key.
        key: String,
    },
    /// An edge names a node that is not in the graph.
    #[error("edge {from:?} -> {to:?} names a node that is not in the graph")]
    DanglingEdge {
        /// Source id.
        from: String,
        /// Target id.
        to: String,
    },
}

/// A Cypher string literal for `text`.
#[must_use]
pub fn string_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if c.is_control() => {
                // `\uXXXX` takes UTF-16 units; control characters are in the BMP.
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

/// A backtick-quoted identifier.
///
/// # Errors
///
/// [`CypherError::InvalidIdentifier`] for an empty name or one with NUL.
pub fn identifier(what: &'static str, name: &str) -> Result<String, CypherError> {
    if name.is_empty() || name.contains('\0') {
        return Err(CypherError::InvalidIdentifier {
            what,
            name: name.to_string(),
        });
    }
    Ok(format!("`{}`", name.replace('`', "``")))
}

/// A Cypher float expression for `value` (non-finite values as the division
/// that yields them, which is valid wherever a literal is).
#[must_use]
pub fn float_literal(value: f64) -> String {
    if value.is_nan() {
        "(0.0/0.0)".to_string()
    } else if value == f64::INFINITY {
        "(1.0/0.0)".to_string()
    } else if value == f64::NEG_INFINITY {
        "(-1.0/0.0)".to_string()
    } else {
        format!("{value:?}")
    }
}

impl KnowledgeGraph {
    /// Exports the graph as Cypher `CREATE` statements with every value
    /// quoted (see the [module documentation](self)). Node properties named
    /// `id` or `label` are reserved (the export writes those two itself), as
    /// is `weight` on edges.
    ///
    /// # Errors
    ///
    /// [`CypherError`].
    pub fn try_to_cypher(&self) -> Result<String, CypherError> {
        let mut output = String::new();
        let mut ids: Vec<&String> = self.nodes.keys().collect();
        ids.sort();
        for (index, id) in ids.iter().enumerate() {
            let Some(node) = self.nodes.get(*id) else {
                continue;
            };
            let label = identifier("node label", &node.node_type)?;
            let _ = write!(
                output,
                "CREATE (n{index}:{label} {{id: {}, label: {}",
                string_literal(&node.id),
                string_literal(&node.label)
            );
            let mut keys: Vec<&String> = node.properties.keys().collect();
            keys.sort();
            for key in keys {
                if key == "id" || key == "label" {
                    return Err(CypherError::ReservedProperty {
                        owner: format!("node {}", node.id),
                        key: key.clone(),
                    });
                }
                if let Some(value) = node.properties.get(key) {
                    let _ = write!(
                        output,
                        ", {}: {}",
                        identifier("property key", key)?,
                        string_literal(value)
                    );
                }
            }
            output.push_str("});\n");
        }
        for edge in &self.edges {
            if !self.nodes.contains_key(&edge.from) || !self.nodes.contains_key(&edge.to) {
                return Err(CypherError::DanglingEdge {
                    from: edge.from.clone(),
                    to: edge.to.clone(),
                });
            }
            let relation = identifier("relationship type", &edge.relation.to_string())?;
            let _ = write!(
                output,
                "MATCH (a {{id: {}}}), (b {{id: {}}}) CREATE (a)-[:{relation} {{weight: {}",
                string_literal(&edge.from),
                string_literal(&edge.to),
                float_literal(edge.weight)
            );
            let mut keys: Vec<&String> = edge.properties.keys().collect();
            keys.sort();
            for key in keys {
                if key == "weight" {
                    return Err(CypherError::ReservedProperty {
                        owner: format!("edge {} -> {}", edge.from, edge.to),
                        key: key.clone(),
                    });
                }
                if let Some(value) = edge.properties.get(key) {
                    let _ = write!(
                        output,
                        ", {}: {}",
                        identifier("property key", key)?,
                        string_literal(value)
                    );
                }
            }
            output.push_str("}]->(b);\n");
        }
        Ok(output)
    }

    /// Exports the graph as Cypher.
    ///
    /// Returns an empty string when the graph cannot be exported; use
    /// [`Self::try_to_cypher`] to learn why.
    #[deprecated(
        since = "0.1.7",
        note = "an unexportable graph gives an empty string; use `try_to_cypher`"
    )]
    pub fn to_cypher(&self) -> String {
        self.try_to_cypher().unwrap_or_default()
    }
}
