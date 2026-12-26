//! What the graph of a contract shows about who can do what with it.

use std::collections::BTreeMap;

use crate::contract_graph::closure::Reached;
use crate::contract_graph::{ContractGraph, EdgeKind, NodeKind};
use crate::generate::vulnerability_report::plain;

/// Who can call a function, as far as the source shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Access {
    /// Nothing asks who calls.
    Anyone,
    /// The function, or something it runs, asks.
    Checked,
    /// It has modifiers, or calls functions, whose source was not supplied.
    Unknown(Vec<String>),
}

/// A function that can be called from outside and may change something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) line: usize,
    pub(super) declaration: String,
    pub(super) access: Access,
    /// The variables it may write to, itself or through others.
    pub(super) writes: Vec<usize>,
    /// The calls that leave the contract.
    pub(super) calls_out: Vec<String>,
    pub(super) payable: bool,
    pub(super) emits: bool,
    pub(super) loops: bool,
    /// It has a modifier that is named like a guard against re-entry.
    pub(super) locked: bool,
}

/// The facts that the documents are written from.
pub(super) struct Facts {
    pub(super) graph: ContractGraph,
    pub(super) entries: Vec<Entry>,
    /// Variables of the type `address`, or mappings to `bool`, that a
    /// question about the caller reads.
    pub(super) roles: Vec<usize>,
    /// The title of every node of the graph, as text for Markdown.
    titles: Vec<String>,
    /// For every node of the graph, whether it is one of `roles`.
    is_role: Vec<bool>,
}

impl Facts {
    /// The facts of a graph. The calls are walked once for all functions,
    /// not once for each: a contract can have thousands that call each other.
    pub(super) fn of(graph: ContractGraph) -> Self {
        let titles = graph.all_titles();
        let entries = {
            let mut closure = graph.closure();
            // Functions that can run each other may do the same.
            let mut known: BTreeMap<Option<usize>, Reached<'_>> = BTreeMap::new();
            graph
                .of_kind(NodeKind::Entry)
                .map(|at| {
                    let group = closure.group(at);
                    let reached = known.entry(group).or_insert_with(|| closure.reached(at));
                    entry(&graph, &titles, at, reached)
                })
                .collect()
        };
        // The variables that a function reads which itself asks who calls.
        let mut asked = vec![false; graph.nodes.len()];
        for edge in graph.edges.iter().filter(|e| e.kind == EdgeKind::Reads) {
            let asks = graph
                .nodes
                .get(edge.from)
                .and_then(|node| node.function.as_ref())
                .is_some_and(|facts| facts.asks_caller);
            if asks && let Some(asked) = asked.get_mut(edge.to) {
                *asked = true;
            }
        }
        let mut is_role = vec![false; graph.nodes.len()];
        let roles: Vec<usize> = graph
            .of_kind(NodeKind::Variable)
            .filter(|at| {
                let words = &graph.nodes[*at].declaration;
                let head = words.split('=').next().unwrap_or(words);
                let named = words.starts_with("address ") && !head.contains(" constant ");
                (named || words.replace(' ', "").contains("=>bool)")) && asked[*at]
            })
            .collect();
        for at in &roles {
            is_role[*at] = true;
        }
        let titles = titles.iter().map(|title| plain(title)).collect();
        Self {
            graph,
            entries,
            roles,
            titles,
            is_role,
        }
    }

    /// The titles of nodes, for Markdown.
    pub(super) fn titles(&self, nodes: &[usize]) -> String {
        let all: Vec<&str> = nodes
            .iter()
            .filter_map(|at| self.titles.get(*at).map(String::as_str))
            .collect();
        if all.is_empty() {
            "none".to_string()
        } else {
            all.join(", ")
        }
    }

    /// Whether a function may write to a role, itself or through others.
    pub(super) fn writes_role(&self, e: &Entry) -> bool {
        e.writes
            .iter()
            .any(|at| self.is_role.get(*at).is_some_and(|role| *role))
    }

    /// The variables other than roles that some function may write to, in
    /// the order of the nodes.
    pub(super) fn written(&self) -> Vec<usize> {
        let mut written = vec![false; self.graph.nodes.len()];
        for at in self.entries.iter().flat_map(|e| &e.writes) {
            if let Some(written) = written.get_mut(*at) {
                *written = true;
            }
        }
        self.graph
            .of_kind(NodeKind::Variable)
            .filter(|at| written[*at] && !self.is_role[*at])
            .collect()
    }

    /// The names of the functions that `such` accepts, for Markdown.
    pub(super) fn functions(&self, such: impl Fn(&Entry) -> bool) -> Vec<&Entry> {
        self.entries.iter().filter(|e| such(e)).collect()
    }

    /// A table of the functions that can be called from outside.
    pub(super) fn table(&self) -> String {
        if self.entries.is_empty() {
            return "No function that can be called from outside changes anything.\n".to_string();
        }
        let mut out = String::from(
            "| Function | Line | Who can call it | Writes | Calls outside | Takes ether |\n\
             |----------|------|-----------------|--------|---------------|-------------|\n",
        );
        for e in &self.entries {
            out.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} |\n",
                plain(&e.name),
                e.line,
                e.access.words(),
                self.titles(&e.writes),
                list(e.calls_out.iter().cloned()),
                if e.payable { "yes" } else { "no" }
            ));
        }
        out
    }

    /// Bases without a source, as a paragraph; empty when there is none.
    pub(super) fn missing(&self) -> String {
        if self.graph.missing.is_empty() {
            return String::new();
        }
        format!(
            "Not looked at, because the source was not supplied: {}. What they add is missing \
             here.\n\n",
            list(self.graph.missing.iter().cloned())
        )
    }
}

impl Access {
    pub(super) fn words(&self) -> String {
        match self {
            Self::Anyone => "**anyone**".to_string(),
            Self::Checked => "the caller is checked".to_string(),
            Self::Unknown(names) => {
                format!(
                    "unknown, the source is missing of {}",
                    list(names.iter().cloned())
                )
            }
        }
    }
}

/// Names joined for Markdown, or `none`.
pub(super) fn list(all: impl Iterator<Item = String>) -> String {
    let all: Vec<String> = all.map(|name| plain(&name)).collect();
    if all.is_empty() {
        "none".to_string()
    } else {
        all.join(", ")
    }
}

/// The names of functions, for Markdown.
pub(super) fn names(all: &[&Entry]) -> String {
    list(all.iter().map(|e| e.name.clone()))
}

/// The function at `at`, which may do what `reached` holds.
fn entry(graph: &ContractGraph, titles: &[String], at: usize, reached: &Reached<'_>) -> Entry {
    let node = &graph.nodes[at];
    let unknown: Vec<String> = graph
        .unknown_modifiers(at)
        .into_iter()
        .map(ToString::to_string)
        .collect();
    let guard = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("nonreentrant") || name == "lock" || name == "locked"
    };
    let modifiers = node.function.iter().flat_map(|facts| &facts.modifiers);
    let locked = modifiers.clone().any(|name| guard(name));
    let mut others: Vec<String> = unknown.into_iter().filter(|name| !guard(name)).collect();
    others.extend(reached.unresolved.iter().map(ToString::to_string));
    Entry {
        name: titles[at].clone(),
        line: node.line.unwrap_or_default(),
        declaration: node.declaration.clone(),
        access: if reached.asks_caller {
            Access::Checked
        } else if others.is_empty() {
            Access::Anyone
        } else {
            Access::Unknown(others)
        },
        writes: reached.writes.clone(),
        calls_out: reached
            .outside
            .iter()
            .map(|at| graph.nodes[*at].name.clone())
            .collect(),
        payable: node.function.as_ref().is_some_and(|facts| facts.payable),
        emits: reached.emits,
        loops: reached.loops,
        locked,
    }
}
