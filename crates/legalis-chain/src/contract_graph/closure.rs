//! What every node may do through what it runs, for all nodes at once.
//!
//! [`ContractGraph::reach`] walks the calls of one node. A report about every
//! function that can be called from outside would walk them once per
//! function: for functions that call each other that is the number of
//! functions squared. Here the nodes that can run each other form one group
//! (a strongly connected component of the calls). What a group does is found
//! once. The lists of what it writes to and calls are gathered from the
//! groups below that add to them. A group that only passes on what other
//! groups gather is not walked: its lists are those of the one group it
//! passes on, or of the first group that passes on the same ones.
//!
//! The lists of a function can be as long as the contract, so the lists of
//! all functions together can still be the number of functions squared, as
//! the documents that name them are.

use std::collections::BTreeMap;

use super::{ContractGraph, EdgeKind, GraphEdge, NodeKind};

/// What a node may do, itself or through what it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Reached<'a> {
    /// Something asks who the caller is.
    pub(crate) asks_caller: bool,
    /// Something emits an event.
    pub(crate) emits: bool,
    /// Something has a loop.
    pub(crate) loops: bool,
    /// The variables written to, in the order of the nodes.
    pub(crate) writes: Vec<usize>,
    /// The calls that leave the sources, in the order of the nodes.
    pub(crate) outside: Vec<usize>,
    /// The functions called whose source was not supplied, in the order of
    /// their names.
    pub(crate) unresolved: Vec<&'a str>,
}

/// Nodes that can run each other.
#[derive(Debug, Default)]
struct Group<'a> {
    /// Whether a node of the group, or of a group it can reach, asks who the
    /// caller is.
    asks_caller: bool,
    /// The same for an event.
    emits: bool,
    /// The same for a loop.
    loops: bool,
    /// The same for a write to a variable.
    writes_any: bool,
    /// The same for anything that the three lists below hold.
    lists_any: bool,
    /// The group whose walk gathers the lists of this one: itself, or, when
    /// it adds nothing to them, the one group that gathers all it reaches, or
    /// the first group that passes on the same groups.
    lists_of: usize,
    /// For a group that gathers its own lists: the groups below it whose
    /// walks gather the rest, each once.
    lists_below: Vec<usize>,
    /// The variables that the nodes of the group write to themselves.
    writes: Vec<usize>,
    /// The nodes of the group that are calls out of the sources.
    outside: Vec<usize>,
    /// What the nodes of the group call themselves without a source.
    unresolved: Vec<&'a str>,
}

/// What every node of a graph may do through what it runs.
#[derive(Debug)]
pub(crate) struct Closure<'a> {
    /// The group of every node.
    group: Vec<usize>,
    /// Every group comes after the groups that it can reach.
    groups: Vec<Group<'a>>,
    /// The walk that last came to each group; none has the number 0.
    last: Vec<usize>,
    /// The number of walks so far.
    walks: usize,
}

impl ContractGraph {
    /// What every node may do through what it runs, found in one pass over
    /// the graph.
    pub(crate) fn closure(&self) -> Closure<'_> {
        let count = self.nodes.len();
        let spans = spans(self);
        let (group, members) = groups(self, &spans);
        let mut groups: Vec<Group<'_>> = Vec::with_capacity(members.len());
        // The first group that adds nothing to what the groups of a list
        // gather.
        let mut passes: BTreeMap<Vec<usize>, usize> = BTreeMap::new();
        for (id, nodes) in members.iter().enumerate() {
            let mut own = Group::default();
            // The groups that its nodes call, without itself.
            let mut below = Vec::new();
            for &node in nodes {
                let of = &self.nodes[node];
                if let Some(facts) = &of.function {
                    own.asks_caller |= facts.asks_caller;
                    own.emits |= !facts.emits.is_empty();
                    own.loops |= facts.loops;
                    own.unresolved
                        .extend(facts.unresolved.iter().map(String::as_str));
                }
                if of.kind == NodeKind::External {
                    own.outside.push(node);
                }
                for edge in edges_of(self, &spans, node, count) {
                    match edge.kind {
                        EdgeKind::Writes => own.writes.push(edge.to),
                        EdgeKind::Calls if group[edge.to] != id => below.push(group[edge.to]),
                        EdgeKind::Calls | EdgeKind::Reads => {}
                    }
                }
            }
            for list in [&mut below, &mut own.writes, &mut own.outside] {
                list.sort_unstable();
                list.dedup();
            }
            own.unresolved.sort_unstable();
            own.unresolved.dedup();
            own.writes_any = !own.writes.is_empty();
            let adds = own.writes_any || !own.outside.is_empty() || !own.unresolved.is_empty();
            own.lists_any = adds;
            for below in &below {
                // A group that is called was closed before its caller.
                if let Some(below) = groups.get(*below) {
                    own.asks_caller |= below.asks_caller;
                    own.emits |= below.emits;
                    own.loops |= below.loops;
                    own.writes_any |= below.writes_any;
                    own.lists_any |= below.lists_any;
                    if below.lists_any {
                        own.lists_below.push(below.lists_of);
                    }
                }
            }
            own.lists_below.sort_unstable();
            own.lists_below.dedup();
            own.lists_of = match own.lists_below.as_slice() {
                _ if adds => id,
                &[] => id,
                &[only] => only,
                several => *passes.entry(several.to_vec()).or_insert(id),
            };
            if own.lists_of != id {
                own.lists_below.clear();
            }
            groups.push(own);
        }
        let last = vec![0; groups.len()];
        Closure {
            group,
            groups,
            last,
            walks: 0,
        }
    }
}

impl<'a> Closure<'a> {
    /// The group of `node`: nodes of one group may do the same.
    pub(crate) fn group(&self, node: usize) -> Option<usize> {
        self.group.get(node).copied()
    }

    fn of(&self, node: usize) -> Option<&Group<'a>> {
        self.groups.get(self.group(node)?)
    }

    /// Whether `node`, or something it runs, writes to a variable.
    pub(crate) fn writes(&self, node: usize) -> bool {
        self.of(node).is_some_and(|group| group.writes_any)
    }

    /// Whether `node`, or something it runs, emits an event.
    pub(crate) fn emits(&self, node: usize) -> bool {
        self.of(node).is_some_and(|group| group.emits)
    }

    /// What `node` may do. The lists are gathered by a walk; when many nodes
    /// are asked about, ask once per [`Self::group`].
    pub(crate) fn reached(&mut self, node: usize) -> Reached<'a> {
        let Some(own) = self.of(node) else {
            return Reached::default();
        };
        let mut out = Reached {
            asks_caller: own.asks_caller,
            emits: own.emits,
            loops: own.loops,
            ..Reached::default()
        };
        if !own.lists_any {
            return out;
        }
        let mut work = vec![own.lists_of];
        self.walks += 1;
        let walk = self.walks;
        while let Some(at) = work.pop() {
            let (Some(group), Some(last)) = (self.groups.get(at), self.last.get_mut(at)) else {
                continue;
            };
            if std::mem::replace(last, walk) == walk {
                continue;
            }
            out.writes.extend(&group.writes);
            out.outside.extend(&group.outside);
            out.unresolved.extend(&group.unresolved);
            work.extend(&group.lists_below);
        }
        for list in [&mut out.writes, &mut out.outside] {
            list.sort_unstable();
            list.dedup();
        }
        out.unresolved.sort_unstable();
        out.unresolved.dedup();
        out
    }
}

/// Where the edges of every node begin; one more entry for their end. The
/// edges are in the order of `from`.
fn spans(graph: &ContractGraph) -> Vec<usize> {
    let mut out = Vec::with_capacity(graph.nodes.len() + 1);
    let mut at = 0;
    for node in 0..=graph.nodes.len() {
        while graph.edges.get(at).is_some_and(|edge| edge.from < node) {
            at += 1;
        }
        out.push(at);
    }
    out
}

/// The edges from `node` to one of the `count` nodes.
fn edges_of<'g>(
    graph: &'g ContractGraph,
    spans: &[usize],
    node: usize,
    count: usize,
) -> impl Iterator<Item = &'g GraphEdge> {
    graph.edges[spans[node]..spans[node + 1]]
        .iter()
        .filter(move |edge| edge.from == node && edge.to < count)
}

/// A node that the search has not come to.
const NEW: usize = usize::MAX;

/// The group of every node, and the nodes of every group. A group comes
/// after all groups that its nodes can reach. This is Tarjan's algorithm
/// without recursion: a chain of calls can be as long as the source.
fn groups(graph: &ContractGraph, spans: &[usize]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let count = graph.nodes.len();
    // When the search came to a node, and the earliest node without a group
    // that it can get back to.
    let mut found = vec![NEW; count];
    let mut low = vec![NEW; count];
    let mut group = vec![NEW; count];
    let mut members: Vec<Vec<usize>> = Vec::new();
    // The nodes that the search came to and that have no group yet.
    let mut open: Vec<usize> = Vec::new();
    // The calls that the search is in: a node, and its next edge.
    let mut path: Vec<(usize, usize)> = Vec::new();
    let mut next = 0;
    for root in 0..count {
        if found[root] != NEW {
            continue;
        }
        found[root] = next;
        low[root] = next;
        next += 1;
        open.push(root);
        path.push((root, spans[root]));
        while let Some(&(node, start)) = path.last() {
            let end = spans[node + 1];
            let mut at = start;
            let mut deeper = None;
            while at < end {
                let edge = graph.edges[at];
                at += 1;
                if edge.kind != EdgeKind::Calls || edge.from != node || edge.to >= count {
                    continue;
                }
                if found[edge.to] == NEW {
                    deeper = Some(edge.to);
                    break;
                }
                if group[edge.to] == NEW {
                    low[node] = low[node].min(found[edge.to]);
                }
            }
            if let Some(top) = path.last_mut() {
                top.1 = at;
            }
            if let Some(to) = deeper {
                found[to] = next;
                low[to] = next;
                next += 1;
                open.push(to);
                path.push((to, spans[to]));
                continue;
            }
            path.pop();
            if let Some(&(caller, _)) = path.last() {
                low[caller] = low[caller].min(low[node]);
            }
            if low[node] == found[node] {
                let id = members.len();
                let mut nodes = Vec::new();
                while let Some(member) = open.pop() {
                    group[member] = id;
                    nodes.push(member);
                    if member == node {
                        break;
                    }
                }
                members.push(nodes);
            }
        }
    }
    (group, members)
}

#[cfg(test)]
mod tests {
    use super::super::{FunctionFacts, GraphNode};
    use super::*;

    fn node(kind: NodeKind, name: &str, function: Option<FunctionFacts>) -> GraphNode {
        GraphNode {
            kind,
            name: name.to_string(),
            owner: None,
            line: None,
            declaration: String::new(),
            function,
        }
    }

    /// Four nodes that call each other as the 16 bits of `calls` say, and two
    /// variables. Every node does something that the others do not.
    fn graph(calls: u32) -> ContractGraph {
        let nodes = vec![
            node(
                NodeKind::Entry,
                "asks",
                Some(FunctionFacts {
                    asks_caller: true,
                    ..FunctionFacts::default()
                }),
            ),
            node(
                NodeKind::Internal,
                "emits",
                Some(FunctionFacts {
                    emits: vec!["Done".to_string()],
                    unresolved: vec!["b".to_string(), "a".to_string()],
                    ..FunctionFacts::default()
                }),
            ),
            node(
                NodeKind::Internal,
                "loops",
                Some(FunctionFacts {
                    loops: true,
                    unresolved: vec!["a".to_string()],
                    ..FunctionFacts::default()
                }),
            ),
            node(NodeKind::External, "Other.call", None),
            node(NodeKind::Variable, "first", None),
            node(NodeKind::Variable, "second", None),
        ];
        let mut edges = Vec::new();
        for from in 0..4 {
            for to in 0..4 {
                if calls & (1 << (4 * from + to)) != 0 {
                    edges.push(GraphEdge {
                        from,
                        to,
                        kind: EdgeKind::Calls,
                    });
                }
            }
            let writes: &[usize] = match from {
                1 => &[4],
                2 => &[4, 5],
                _ => &[],
            };
            for to in writes {
                edges.push(GraphEdge {
                    from,
                    to: *to,
                    kind: EdgeKind::Writes,
                });
            }
        }
        ContractGraph {
            contract: "C".to_string(),
            nodes,
            edges,
            missing: Vec::new(),
        }
    }

    /// What `node` may do, by a walk from it alone.
    fn walked(graph: &ContractGraph, node: usize) -> Reached<'_> {
        let reach = graph.reach(node);
        Reached {
            asks_caller: graph.asks_caller(node),
            emits: graph.any_of(&reach, |facts| !facts.emits.is_empty()),
            loops: graph.any_of(&reach, |facts| facts.loops),
            writes: graph.effects(node, EdgeKind::Writes),
            outside: reach
                .iter()
                .copied()
                .filter(|at| graph.nodes[*at].kind == NodeKind::External)
                .collect(),
            unresolved: graph.unresolved(node),
        }
    }

    /// Every way in which four nodes can call each other and themselves.
    #[test]
    fn every_graph_of_four_nodes_agrees_with_a_walk_from_each_node() {
        for calls in 0..=u32::from(u16::MAX) {
            let graph = graph(calls);
            let mut closure = graph.closure();
            for at in 0..graph.nodes.len() {
                let walked = walked(&graph, at);
                assert_eq!(
                    closure.reached(at),
                    walked,
                    "calls {calls:#018b}, node {at}"
                );
                assert_eq!(
                    closure.writes(at),
                    !walked.writes.is_empty(),
                    "calls {calls:#018b}, node {at}"
                );
                assert_eq!(
                    closure.emits(at),
                    walked.emits,
                    "calls {calls:#018b}, node {at}"
                );
            }
        }
    }

    #[test]
    fn nodes_that_can_run_each_other_share_a_group_and_no_others_do() {
        for calls in 0..=u32::from(u16::MAX) {
            let graph = graph(calls);
            let closure = graph.closure();
            for a in 0..4 {
                for b in 0..4 {
                    let both = graph.reach(a).contains(&b) && graph.reach(b).contains(&a);
                    assert_eq!(
                        closure.group(a) == closure.group(b),
                        both,
                        "calls {calls:#018b}, nodes {a} and {b}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_node_that_is_not_in_the_graph_does_nothing() {
        let graph = graph(0b0010);
        let mut closure = graph.closure();
        assert_eq!(closure.group(6), None);
        assert_eq!(closure.reached(6), Reached::default());
        assert!(!closure.writes(6) && !closure.emits(6));
    }

    /// The edges of a graph that a caller built can name nodes it does not
    /// have; they are left out, as a walk leaves them out.
    #[test]
    fn edges_to_nodes_that_are_missing_are_left_out() {
        let mut graph = graph(0b0100);
        graph.edges.push(GraphEdge {
            from: 3,
            to: 40,
            kind: EdgeKind::Calls,
        });
        graph.edges.push(GraphEdge {
            from: 9,
            to: 0,
            kind: EdgeKind::Calls,
        });
        let mut closure = graph.closure();
        assert!(closure.reached(0).loops);
        for at in 0..graph.nodes.len() {
            assert_eq!(closure.reached(at), walked(&graph, at), "node {at}");
        }
    }

    /// A chain as long as a source can make it, and a ring of the same
    /// length. The last function has a loop and writes to a variable. Every
    /// function is asked about: a walk along the chain for each would be
    /// twenty thousand million steps.
    #[test]
    fn long_chains_and_rings_need_no_stack_and_one_walk() {
        let count = 200_000;
        for ring in [false, true] {
            let mut nodes: Vec<GraphNode> = (0..count)
                .map(|at| {
                    let facts = FunctionFacts {
                        loops: at + 1 == count,
                        ..FunctionFacts::default()
                    };
                    node(NodeKind::Internal, "f", Some(facts))
                })
                .collect();
            nodes.push(node(NodeKind::Variable, "v", None));
            let mut edges: Vec<GraphEdge> = (0..count - 1)
                .map(|from| GraphEdge {
                    from,
                    to: from + 1,
                    kind: EdgeKind::Calls,
                })
                .collect();
            if ring {
                edges.push(GraphEdge {
                    from: count - 1,
                    to: 0,
                    kind: EdgeKind::Calls,
                });
            }
            edges.push(GraphEdge {
                from: count - 1,
                to: count,
                kind: EdgeKind::Writes,
            });
            let graph = ContractGraph {
                contract: "C".to_string(),
                nodes,
                edges,
                missing: Vec::new(),
            };
            let mut closure = graph.closure();
            assert_eq!(closure.group(0) == closure.group(count - 1), ring);
            for at in 0..count {
                let reached = closure.reached(at);
                assert!(reached.loops && reached.writes == [count], "node {at}");
            }
            assert_eq!(closure.reached(count), Reached::default());
        }
    }

    /// Six functions that call those after them as the 15 bits of `calls`
    /// say. The first three only call; each of the last three writes to a
    /// variable of its own, and the last calls out of the sources.
    fn forward(calls: u32) -> ContractGraph {
        let facts = [
            FunctionFacts {
                asks_caller: true,
                ..FunctionFacts::default()
            },
            FunctionFacts {
                emits: vec!["Done".to_string()],
                ..FunctionFacts::default()
            },
            FunctionFacts {
                loops: true,
                ..FunctionFacts::default()
            },
            FunctionFacts::default(),
            FunctionFacts {
                unresolved: vec!["a".to_string()],
                ..FunctionFacts::default()
            },
            FunctionFacts::default(),
        ];
        let mut nodes: Vec<GraphNode> = facts
            .into_iter()
            .map(|facts| node(NodeKind::Internal, "f", Some(facts)))
            .collect();
        nodes.push(node(NodeKind::External, "Other.call", None));
        for name in ["first", "second", "third"] {
            nodes.push(node(NodeKind::Variable, name, None));
        }
        let mut edges = Vec::new();
        let mut bit = 0;
        for from in 0..6 {
            for to in from + 1..6 {
                if calls & (1 << bit) != 0 {
                    edges.push(GraphEdge {
                        from,
                        to,
                        kind: EdgeKind::Calls,
                    });
                }
                bit += 1;
            }
            let more: &[(usize, EdgeKind)] = match from {
                3 => &[(7, EdgeKind::Writes)],
                4 => &[(8, EdgeKind::Writes)],
                5 => &[(6, EdgeKind::Calls), (9, EdgeKind::Writes)],
                _ => &[],
            };
            for (to, kind) in more {
                edges.push(GraphEdge {
                    from,
                    to: *to,
                    kind: *kind,
                });
            }
        }
        ContractGraph {
            contract: "C".to_string(),
            nodes,
            edges,
            missing: Vec::new(),
        }
    }

    /// Every way in which three functions that only call can lead to three
    /// that write: the lists of one are those of another only when they pass
    /// on the same.
    #[test]
    fn every_way_through_functions_that_only_call_agrees_with_a_walk() {
        for calls in 0..1 << 15 {
            let graph = forward(calls);
            let mut closure = graph.closure();
            // Asked in both orders: a walk leaves its marks for the next.
            for at in (0..graph.nodes.len()).chain((0..graph.nodes.len()).rev()) {
                assert_eq!(
                    closure.reached(at),
                    walked(&graph, at),
                    "calls {calls:#017b}, node {at}"
                );
            }
        }
    }

    /// Two functions call the same two, which call the same two, and so on;
    /// the last two write. A walk from each function is short, because the
    /// steps between only pass on what the last two do.
    #[test]
    fn a_ladder_of_calls_is_gathered_from_its_ends() {
        let steps = 50_000;
        let mut nodes: Vec<GraphNode> = (0..2 * steps)
            .map(|_| node(NodeKind::Internal, "f", Some(FunctionFacts::default())))
            .collect();
        nodes.push(node(NodeKind::Variable, "left", None));
        nodes.push(node(NodeKind::Variable, "right", None));
        let mut edges = Vec::new();
        for from in 0..2 * steps {
            let below = 2 * (from / 2 + 1);
            if below < 2 * steps {
                for to in [below, below + 1] {
                    edges.push(GraphEdge {
                        from,
                        to,
                        kind: EdgeKind::Calls,
                    });
                }
            } else {
                edges.push(GraphEdge {
                    from,
                    to: 2 * steps + from % 2,
                    kind: EdgeKind::Writes,
                });
            }
        }
        let graph = ContractGraph {
            contract: "C".to_string(),
            nodes,
            edges,
            missing: Vec::new(),
        };
        let mut closure = graph.closure();
        for at in 0..2 * steps - 2 {
            assert_eq!(
                closure.reached(at).writes,
                [2 * steps, 2 * steps + 1],
                "node {at}"
            );
        }
        assert_eq!(closure.reached(2 * steps - 1).writes, [2 * steps + 1]);
    }
}
