//! What the functions of a Solidity contract call, read and write.
//!
//! [`ContractGraph::of`] reads the syntax tree of a source. The graph has a
//! node for every function, modifier and state variable of the contract and
//! of what it inherits, and one for every kind of call that leaves it. An
//! overridden function is in the graph only when `super` or a qualified name
//! reaches it.
//!
//! Its limits: overloads with the same number of arguments are not told
//! apart. A function called through a variable is not followed, nor is a
//! storage pointer that a function returns. In assembly every state variable
//! that is named counts as read, and as written when the block has an
//! `sstore`. Bases whose source was not supplied are listed in
//! [`ContractGraph::missing`].
//!
//! ```
//! use legalis_chain::contract_graph::{ContractGraph, EdgeKind, NodeKind};
//! use legalis_chain::{GeneratedContract, TargetPlatform};
//!
//! let contract = GeneratedContract {
//!     name: "Counter".to_string(),
//!     source: "contract Counter { uint256 n; function up() external { n++; } }".to_string(),
//!     platform: TargetPlatform::Solidity,
//!     abi: None,
//!     deployment_script: None,
//! };
//! let graph = ContractGraph::of(&contract, &[])?;
//! let open: Vec<String> = graph
//!     .of_kind(NodeKind::Entry)
//!     .filter(|at| !graph.asks_caller(*at))
//!     .filter(|at| !graph.effects(*at, EdgeKind::Writes).is_empty())
//!     .map(|at| graph.title(at))
//!     .collect();
//! assert_eq!(open, ["up"]);
//! # Ok::<(), legalis_chain::ChainError>(())
//! ```

pub(crate) mod closure;
mod gltf;
mod render;
mod walk;

pub(crate) use walk::canonical;

use std::collections::BTreeMap;

use super::functions::ChainResult;
use super::types_19::GeneratedContract;

/// What a node stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum NodeKind {
    /// A function that can be called from outside and may change something.
    Entry,
    /// A function that can be called from outside and only reads.
    View,
    /// A function that only the contract itself can call.
    Internal,
    /// A modifier.
    Modifier,
    /// The constructor of the contract or of a base.
    Constructor,
    /// A state variable.
    Variable,
    /// A call that leaves the sources, named `Type.function`; `address.call`
    /// and the like for calls without an interface.
    External,
}

impl NodeKind {
    /// Every kind.
    pub const ALL: [Self; 7] = [
        Self::Entry,
        Self::View,
        Self::Internal,
        Self::Modifier,
        Self::Constructor,
        Self::Variable,
        Self::External,
    ];

    /// The name in the diagrams and in the JSON.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Entry => "entry",
            Self::View => "view",
            Self::Internal => "internal",
            Self::Modifier => "modifier",
            Self::Constructor => "constructor",
            Self::Variable => "variable",
            Self::External => "external",
        }
    }
}

/// How one node uses another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum EdgeKind {
    /// The first runs the second.
    Calls,
    /// The function reads the variable.
    Reads,
    /// The function writes to the variable.
    Writes,
}

impl EdgeKind {
    /// Every kind.
    pub const ALL: [Self; 3] = [Self::Calls, Self::Reads, Self::Writes];

    /// The name in the diagrams and in the JSON.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Calls => "calls",
            Self::Reads => "reads",
            Self::Writes => "writes",
        }
    }
}

/// What the source says about a function besides its edges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionFacts {
    /// Ether can be sent with a call.
    pub payable: bool,
    /// The events that the function emits itself.
    pub emits: Vec<String>,
    /// The modifiers in its head, as written.
    pub modifiers: Vec<String>,
    /// The function itself compares the caller, or looks the caller up in a
    /// condition.
    pub asks_caller: bool,
    /// The functions that it calls itself and that are part of the contract,
    /// but in none of the sources, such as those of a missing base.
    pub unresolved: Vec<String>,
    /// The function itself has a loop.
    pub loops: bool,
    /// The function has an assembly block.
    pub assembly: bool,
    /// The function mentions `tx.origin`.
    pub uses_origin: bool,
}

/// A function, a variable, or a call that leaves the contract.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GraphNode {
    /// What it stands for.
    pub kind: NodeKind,
    /// Its name.
    pub name: String,
    /// The contract or library that declares it.
    pub owner: Option<String>,
    /// The line of its declaration in the source that declares it.
    pub line: Option<usize>,
    /// Its declaration without the body, on one line.
    pub declaration: String,
    /// For functions and modifiers.
    pub function: Option<FunctionFacts>,
}

/// One use of a node by another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct GraphEdge {
    /// Index of the node that uses the other.
    pub from: usize,
    /// Index of the node that is used.
    pub to: usize,
    /// How.
    pub kind: EdgeKind,
}

/// The functions and state variables of a contract, and how they are
/// connected (see the [module](self)).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ContractGraph {
    /// The name of the contract.
    pub contract: String,
    /// The nodes. An edge refers to their positions.
    pub nodes: Vec<GraphNode>,
    /// The edges, each once, in the order of `from`; the methods rely on it.
    pub edges: Vec<GraphEdge>,
    /// The bases whose source was not supplied.
    pub missing: Vec<String>,
}

impl ContractGraph {
    /// The graph of the contract that `contract` is about. Its bases and
    /// libraries are looked up in its own source and in `dependencies`.
    ///
    /// # Errors
    ///
    /// An error for sources that are not Solidity or cannot be read, and for
    /// a source without a contract named like `contract`, unless it has
    /// exactly one.
    pub fn of(
        contract: &GeneratedContract,
        dependencies: &[GeneratedContract],
    ) -> ChainResult<Self> {
        walk::graph(contract, dependencies)
    }

    /// The positions of the nodes that `node` uses in the given way.
    pub fn used_by(&self, node: usize, kind: EdgeKind) -> impl Iterator<Item = usize> + '_ {
        let first = self.edges.partition_point(|e| e.from < node);
        self.edges[first..]
            .iter()
            .take_while(move |e| e.from == node)
            .filter(move |e| e.kind == kind)
            .map(|e| e.to)
    }

    /// The positions of the nodes that use `node` in the given way.
    pub fn users_of(&self, node: usize, kind: EdgeKind) -> impl Iterator<Item = usize> + '_ {
        self.edges
            .iter()
            .filter(move |e| e.to == node && e.kind == kind)
            .map(|e| e.from)
    }

    /// `node` and everything it may run, directly or not.
    #[must_use]
    pub fn reach(&self, node: usize) -> Vec<usize> {
        let mut seen = vec![false; self.nodes.len()];
        let mut out = Vec::new();
        let mut work = vec![node];
        while let Some(at) = work.pop() {
            if seen.get(at).is_none_or(|seen| *seen) {
                continue;
            }
            seen[at] = true;
            out.push(at);
            work.extend(self.used_by(at, EdgeKind::Calls));
        }
        out.sort_unstable();
        out
    }

    /// The variables that `node` may read or write, itself or through what it
    /// runs.
    #[must_use]
    pub fn effects(&self, node: usize, kind: EdgeKind) -> Vec<usize> {
        self.effects_of(&self.reach(node), kind)
    }

    /// The variables that some of `nodes` read or write themselves.
    pub(crate) fn effects_of(&self, nodes: &[usize], kind: EdgeKind) -> Vec<usize> {
        let mut out: Vec<usize> = nodes
            .iter()
            .flat_map(|at| self.used_by(*at, kind))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Whether `node`, or something it runs, asks who the caller is. A
    /// modifier or function of a base that was not supplied is not known to do
    /// so: see [`Self::unknown_modifiers`] and [`Self::unresolved`].
    #[must_use]
    pub fn asks_caller(&self, node: usize) -> bool {
        self.any_of(&self.reach(node), |facts| facts.asks_caller)
    }

    /// Whether the facts of one of `nodes` are such.
    pub(crate) fn any_of(&self, nodes: &[usize], such: impl Fn(&FunctionFacts) -> bool) -> bool {
        nodes
            .iter()
            .any(|at| self.nodes[*at].function.as_ref().is_some_and(&such))
    }

    /// The modifiers of `node` that are declared in no supplied source.
    #[must_use]
    pub fn unknown_modifiers(&self, node: usize) -> Vec<&str> {
        let Some(facts) = self.nodes.get(node).and_then(|n| n.function.as_ref()) else {
            return Vec::new();
        };
        let known: Vec<&str> = self
            .used_by(node, EdgeKind::Calls)
            .filter(|at| self.nodes[*at].kind == NodeKind::Modifier)
            .map(|at| self.nodes[at].name.as_str())
            .collect();
        facts
            .modifiers
            .iter()
            .map(String::as_str)
            .filter(|name| !known.contains(name))
            .collect()
    }

    /// The functions that `node`, or something it runs, calls and whose
    /// source was not supplied. They may ask who the caller is.
    #[must_use]
    pub fn unresolved(&self, node: usize) -> Vec<&str> {
        self.unresolved_of(&self.reach(node))
    }

    /// The functions that `nodes` call and whose source was not supplied.
    pub(crate) fn unresolved_of(&self, nodes: &[usize]) -> Vec<&str> {
        let mut out: Vec<&str> = nodes
            .iter()
            .filter_map(|at| self.nodes.get(*at)?.function.as_ref())
            .flat_map(|facts| facts.unresolved.iter().map(String::as_str))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The positions of the nodes of a kind.
    pub fn of_kind(&self, kind: NodeKind) -> impl Iterator<Item = usize> + '_ {
        (0..self.nodes.len()).filter(move |at| self.nodes[*at].kind == kind)
    }

    /// The name of a node, with its owner when another node has the same.
    /// It looks at every node for one name: for the names of many nodes ask
    /// [`Self::all_titles`].
    #[must_use]
    pub fn title(&self, node: usize) -> String {
        let of = &self.nodes[node];
        let same = |n: &GraphNode| n.name == of.name && n.kind != NodeKind::External;
        let twice = self.nodes.iter().filter(|n| same(n)).count() > 1;
        self.titled(of, twice)
    }

    /// The names of all nodes, as [`Self::title`] gives them, in the order
    /// of the nodes. It looks at every node once.
    #[must_use]
    pub fn all_titles(&self) -> Vec<String> {
        let mut times: BTreeMap<&str, usize> = BTreeMap::new();
        for node in &self.nodes {
            if node.kind != NodeKind::External {
                *times.entry(node.name.as_str()).or_default() += 1;
            }
        }
        self.nodes
            .iter()
            .map(|of| {
                let twice = times.get(of.name.as_str()).is_some_and(|times| *times > 1);
                self.titled(of, twice)
            })
            .collect()
    }

    /// The name of `of`, with its owner when the name is there `twice` or
    /// when another contract declares it.
    fn titled(&self, of: &GraphNode, twice: bool) -> String {
        match &of.owner {
            Some(owner) if twice || *owner != self.contract => format!("{owner}.{}", of.name),
            _ => of.name.clone(),
        }
    }

    /// Steps from a function that can be called from outside, per node;
    /// `None` for variables, external calls and what nothing calls.
    fn levels(&self) -> BTreeMap<usize, usize> {
        let outside = [NodeKind::Entry, NodeKind::View, NodeKind::Constructor];
        let mut out: BTreeMap<usize, usize> = outside
            .iter()
            .flat_map(|kind| self.of_kind(*kind))
            .map(|at| (at, 0))
            .collect();
        let mut row: Vec<usize> = out.keys().copied().collect();
        let mut level = 0;
        while !row.is_empty() {
            level += 1;
            let next: Vec<usize> = row
                .iter()
                .flat_map(|at| self.used_by(*at, EdgeKind::Calls))
                .filter(|to| self.nodes[*to].kind != NodeKind::External)
                .collect();
            row.clear();
            for to in next {
                if let std::collections::btree_map::Entry::Vacant(free) = out.entry(to) {
                    free.insert(level);
                    row.push(to);
                }
            }
        }
        out
    }
}

#[cfg(test)]
pub(crate) mod tests;
