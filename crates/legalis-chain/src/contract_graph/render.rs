//! The graph as a diagram, as JSON and as a list.

use serde_json::{Value, json};

use super::{ContractGraph, EdgeKind, NodeKind};

/// Names joined for a list in HTML, or `none`.
fn joined(names: &[String], nodes: impl Iterator<Item = usize>) -> String {
    let all: Vec<&str> = nodes
        .filter_map(|at| names.get(at).map(String::as_str))
        .collect();
    if all.is_empty() {
        "none".to_string()
    } else {
        all.join(", ")
    }
}

/// The place of a kind of edge in [`EdgeKind::ALL`].
fn slot(kind: EdgeKind) -> usize {
    match kind {
        EdgeKind::Calls => 0,
        EdgeKind::Reads => 1,
        EdgeKind::Writes => 2,
    }
}

/// Text between the quotes of a label of mermaid.
fn label(text: &str) -> String {
    crate::ident::comment(text)
        .chars()
        .map(|c| match c {
            '"' | '#' | '`' | '<' | '>' => ' ',
            c => c,
        })
        .collect()
}

/// Text inside an HTML element.
fn html(text: &str) -> String {
    crate::ident::comment(text)
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

impl ContractGraph {
    /// The graph in the language of mermaid. Dashed arrows are reads, thick
    /// ones writes.
    #[must_use]
    pub fn mermaid(&self) -> String {
        self.mermaid_of(|_| true)
    }

    /// The part of the diagram with the nodes that `wanted` accepts.
    pub(crate) fn mermaid_of(&self, wanted: impl Fn(usize) -> bool) -> String {
        let mut out = String::from("graph LR\n");
        let titles = self.all_titles();
        let shown = self.nodes.iter().zip(&titles).enumerate();
        for (at, (node, title)) in shown.filter(|(at, _)| wanted(*at)) {
            let name = label(title);
            let (open, close) = match node.kind {
                NodeKind::Entry | NodeKind::View => ("([", "])"),
                NodeKind::Internal | NodeKind::Constructor => ("[", "]"),
                NodeKind::Modifier => ("{{", "}}"),
                NodeKind::Variable => ("[(", ")]"),
                NodeKind::External => ("[[", "]]"),
            };
            let class = node.kind.label();
            out.push_str(&format!("    n{at}{open}\"{name}\"{close}:::{class}\n"));
        }
        for edge in self.edges.iter().filter(|e| wanted(e.from) && wanted(e.to)) {
            let arrow = match edge.kind {
                EdgeKind::Calls => "-->",
                EdgeKind::Reads => "-.->",
                EdgeKind::Writes => "==>",
            };
            out.push_str(&format!("    n{} {arrow} n{}\n", edge.from, edge.to));
        }
        for kind in NodeKind::ALL {
            out.push_str(&format!(
                "    classDef {} fill:{},stroke:#333,color:#000\n",
                kind.label(),
                color(kind)
            ));
        }
        out
    }

    /// The graph as JSON: `contract`, `nodes`, `edges` with positions in
    /// `nodes`, and `missing`.
    #[must_use]
    pub fn json(&self) -> Value {
        let nodes: Vec<Value> = self
            .nodes
            .iter()
            .map(|node| {
                let mut out = json!({
                    "kind": node.kind.label(),
                    "name": node.name,
                    "owner": node.owner,
                    "line": node.line,
                    "declaration": node.declaration,
                });
                if let Some(facts) = &node.function {
                    out["payable"] = json!(facts.payable);
                    out["modifiers"] = json!(facts.modifiers);
                    out["emits"] = json!(facts.emits);
                    out["asksCaller"] = json!(facts.asks_caller);
                }
                out
            })
            .collect();
        let edges: Vec<Value> = self
            .edges
            .iter()
            .map(|e| json!({"from": e.from, "to": e.to, "kind": e.kind.label()}))
            .collect();
        json!({
            "contract": self.contract,
            "nodes": nodes,
            "edges": edges,
            "missing": self.missing,
        })
    }

    /// One part per function and variable that a reader of Markdown can open.
    pub(crate) fn details(&self) -> String {
        let names: Vec<String> = self.all_titles().iter().map(|title| html(title)).collect();
        // Who uses each node, per kind of use and in the order of the edges:
        // what `users_of` finds, for all nodes in one pass.
        let mut users: Vec<[Vec<usize>; 3]> = vec![Default::default(); self.nodes.len()];
        for edge in &self.edges {
            if let Some(of) = users.get_mut(edge.to) {
                of[slot(edge.kind)].push(edge.from);
            }
        }
        let users_of = |at: usize, kind: EdgeKind| {
            let of = users
                .get(at)
                .map_or(&[][..], |of| of[slot(kind)].as_slice());
            joined(&names, of.iter().copied())
        };
        let mut out = String::new();
        for (at, node) in self.nodes.iter().enumerate() {
            let place = node
                .line
                .map_or_else(String::new, |line| format!(", line {line}"));
            out.push_str(&format!(
                "<details><summary>{} ({}{place})</summary>\n\n<pre>{}</pre>\n\n",
                names[at],
                node.kind.label(),
                html(&node.declaration)
            ));
            if let Some(facts) = &node.function {
                out.push_str(&format!(
                    "- calls: {}\n- reads: {}\n- writes: {}\n- emits: {}\n",
                    joined(&names, self.used_by(at, EdgeKind::Calls)),
                    joined(&names, self.used_by(at, EdgeKind::Reads)),
                    joined(&names, self.used_by(at, EdgeKind::Writes)),
                    if facts.emits.is_empty() {
                        "none".to_string()
                    } else {
                        facts.emits.join(", ")
                    }
                ));
            }
            if node.kind == NodeKind::Variable {
                out.push_str(&format!(
                    "- read by: {}\n- written by: {}\n",
                    users_of(at, EdgeKind::Reads),
                    users_of(at, EdgeKind::Writes)
                ));
            } else {
                out.push_str(&format!("- called by: {}\n", users_of(at, EdgeKind::Calls)));
            }
            out.push_str("\n</details>\n\n");
        }
        out
    }
}

/// The colour of a kind of node, in the diagram and in the model.
pub(super) fn color(kind: NodeKind) -> &'static str {
    match kind {
        NodeKind::Entry => "#f4a261",
        NodeKind::View => "#8ecae6",
        NodeKind::Internal => "#dddddd",
        NodeKind::Modifier => "#cdb4db",
        NodeKind::Constructor => "#b7e4c7",
        NodeKind::Variable => "#ffe066",
        NodeKind::External => "#e5989b",
    }
}
