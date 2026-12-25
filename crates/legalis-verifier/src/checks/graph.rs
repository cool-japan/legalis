//! The reference graph between statutes and its cycles.
//!
//! A statute refers to another through a `Condition::Custom` whose
//! description is `statute:<id>` (the convention of this crate), in a
//! precondition or in an exception, at any depth. Cycles are the strongly
//! connected components of that graph, found with an iterative version of
//! Tarjan's algorithm: no recursion over the graph or over the condition
//! trees, so neither a long chain of statutes nor a deeply nested condition
//! can overflow the stack.
//!
//! Statutes are graph nodes by position, not by id: two statutes with the
//! same id are two nodes, and a reference to that id points at both.

use super::walk::{for_each_node, statute_roots};
use legalis_core::{Condition, Statute};
use std::collections::{BTreeSet, HashMap};

/// The prefix of a `Condition::Custom` description that names another
/// statute.
pub const STATUTE_REFERENCE_PREFIX: &str = "statute:";

/// The ids a statute refers to (sorted, without duplicates).
#[must_use]
pub fn statute_references(statute: &Statute) -> Vec<String> {
    let mut refs = BTreeSet::new();
    for_each_node(statute_roots(statute), |node| {
        if let Condition::Custom { description } = node
            && let Some(target) = description.strip_prefix(STATUTE_REFERENCE_PREFIX)
        {
            let target = target.trim();
            if !target.is_empty() {
                refs.insert(target.to_string());
            }
        }
    });
    refs.into_iter().collect()
}

/// A cycle of references between statutes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReferenceCycle {
    /// One closed path through the cycle, as statute ids: each refers to the
    /// next, and the last refers to the first. A statute that refers to
    /// itself is a path of length one.
    pub path: Vec<String>,
    /// Every statute of the strongly connected component (in input order).
    /// Longer than `path` when several cycles share statutes.
    pub members: Vec<String>,
}

impl ReferenceCycle {
    /// The cycle as text: `A -> B -> A`.
    #[must_use]
    pub fn describe(&self) -> String {
        let mut text = self.path.join(" -> ");
        if let Some(first) = self.path.first() {
            text.push_str(" -> ");
            text.push_str(first);
        }
        if self.members.len() > self.path.len() {
            text.push_str(&format!(
                " (strongly connected: {})",
                self.members.join(", ")
            ));
        }
        text
    }
}

/// Adjacency lists by statute position.
fn adjacency(statutes: &[Statute]) -> Vec<Vec<usize>> {
    let mut by_id: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in statutes.iter().enumerate() {
        by_id.entry(s.id.as_str()).or_default().push(i);
    }
    statutes
        .iter()
        .map(|s| {
            let mut targets: Vec<usize> = statute_references(s)
                .iter()
                .filter_map(|id| by_id.get(id.as_str()))
                .flatten()
                .copied()
                .collect();
            targets.sort_unstable();
            targets.dedup();
            targets
        })
        .collect()
}

/// Strongly connected components (iterative Tarjan), each sorted by position.
fn strongly_connected(adj: &[Vec<usize>]) -> Vec<Vec<usize>> {
    const UNVISITED: usize = usize::MAX;
    let n = adj.len();
    let mut index = vec![UNVISITED; n];
    let mut low = vec![0usize; n];
    let mut on_stack = vec![false; n];
    let mut stack: Vec<usize> = Vec::new();
    let mut components = Vec::new();
    let mut next_index = 0usize;
    // (node, position of the next edge to explore)
    let mut work: Vec<(usize, usize)> = Vec::new();
    for root in 0..n {
        if index[root] != UNVISITED {
            continue;
        }
        work.push((root, 0));
        while let Some(&mut (v, ref mut edge)) = work.last_mut() {
            if *edge == 0 && index[v] == UNVISITED {
                index[v] = next_index;
                low[v] = next_index;
                next_index += 1;
                stack.push(v);
                on_stack[v] = true;
            }
            if let Some(&w) = adj[v].get(*edge) {
                *edge += 1;
                if index[w] == UNVISITED {
                    work.push((w, 0));
                } else if on_stack[w] {
                    low[v] = low[v].min(index[w]);
                }
                continue;
            }
            work.pop();
            if let Some(&(parent, _)) = work.last() {
                low[parent] = low[parent].min(low[v]);
            }
            if low[v] == index[v] {
                let mut component = Vec::new();
                while let Some(w) = stack.pop() {
                    on_stack[w] = false;
                    component.push(w);
                    if w == v {
                        break;
                    }
                }
                component.sort_unstable();
                components.push(component);
            }
        }
    }
    components
}

/// The shortest closed path from `start` back to itself inside `members`.
fn closed_path(adj: &[Vec<usize>], start: usize, members: &[usize]) -> Vec<usize> {
    let inside = |v: usize| members.binary_search(&v).is_ok();
    let mut parent: HashMap<usize, usize> = HashMap::new();
    let mut queue = std::collections::VecDeque::from([start]);
    while let Some(v) = queue.pop_front() {
        for &w in &adj[v] {
            if !inside(w) {
                continue;
            }
            if w == start {
                let mut path = vec![v];
                let mut cur = v;
                while cur != start {
                    match parent.get(&cur) {
                        Some(&p) => {
                            path.push(p);
                            cur = p;
                        }
                        None => break,
                    }
                }
                path.reverse();
                return path;
            }
            if w != start && !parent.contains_key(&w) {
                parent.insert(w, v);
                queue.push_back(w);
            }
        }
    }
    vec![start]
}

/// Every cycle of references, one per strongly connected component, in the
/// order of the component's first statute.
#[must_use]
pub fn find_reference_cycles(statutes: &[Statute]) -> Vec<ReferenceCycle> {
    let adj = adjacency(statutes);
    let mut cycles: Vec<(usize, ReferenceCycle)> = strongly_connected(&adj)
        .into_iter()
        .filter(|c| c.len() > 1 || c.first().is_some_and(|&v| adj[v].contains(&v)))
        .filter_map(|members| {
            let start = *members.first()?;
            let path = closed_path(&adj, start, &members);
            Some((
                start,
                ReferenceCycle {
                    path: path.iter().map(|&i| statutes[i].id.clone()).collect(),
                    members: members.iter().map(|&i| statutes[i].id.clone()).collect(),
                },
            ))
        })
        .collect();
    cycles.sort_by_key(|(start, _)| *start);
    cycles.into_iter().map(|(_, c)| c).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn s(id: &str, refs: &[&str]) -> Statute {
        let mut st = Statute::new(id, id, Effect::new(EffectType::Grant, id));
        for r in refs {
            st = st.with_precondition(Condition::Custom {
                description: format!("statute:{r}"),
            });
        }
        st
    }

    #[test]
    fn second_root_into_a_cycle_is_one_cycle() {
        let cycles = find_reference_cycles(&[s("A", &["B"]), s("B", &["A"]), s("C", &["A"])]);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].path, vec!["A", "B"]);
        assert_eq!(cycles[0].describe(), "A -> B -> A");
    }

    #[test]
    fn self_reference_is_a_cycle() {
        let cycles = find_reference_cycles(&[s("A", &["A"]), s("B", &[])]);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].path, vec!["A"]);
    }

    #[test]
    fn acyclic_graph_has_no_cycles() {
        assert!(find_reference_cycles(&[s("A", &["B"]), s("B", &["C"]), s("C", &[])]).is_empty());
    }

    #[test]
    fn references_inside_nested_conditions_and_exceptions_count() {
        let mut a = s("A", &[]).with_precondition(Condition::Not(Box::new(Condition::Or(
            Box::new(Condition::HasAttribute {
                key: "x".to_string(),
            }),
            Box::new(Condition::Custom {
                description: "statute: B".to_string(),
            }),
        ))));
        a.exceptions.push(legalis_core::StatuteException::new(
            "e",
            "exception",
            Condition::Custom {
                description: "statute:C".to_string(),
            },
        ));
        assert_eq!(statute_references(&a), vec!["B", "C"]);
    }

    #[test]
    fn duplicate_ids_are_separate_nodes() {
        // Two statutes named A: only the second refers to B, which refers
        // back to A. The cycle exists although the first A has no reference.
        let cycles = find_reference_cycles(&[s("A", &[]), s("A", &["B"]), s("B", &["A"])]);
        assert_eq!(cycles.len(), 1);
        assert_eq!(cycles[0].members, vec!["A", "B"]);
    }

    #[test]
    fn two_disjoint_cycles_are_both_reported() {
        let cycles = find_reference_cycles(&[
            s("A", &["B"]),
            s("B", &["A"]),
            s("C", &["D"]),
            s("D", &["C"]),
        ]);
        assert_eq!(cycles.len(), 2);
    }

    #[test]
    fn long_chain_does_not_overflow_the_stack() {
        let handle = std::thread::Builder::new()
            .stack_size(128 * 1024)
            .spawn(|| {
                let n = 20_000;
                let statutes: Vec<Statute> = (0..n)
                    .map(|i| s(&format!("s{i}"), &[&format!("s{}", (i + 1) % n)]))
                    .collect();
                find_reference_cycles(&statutes).len()
            });
        let found = handle
            .map_err(|e| e.to_string())
            .and_then(|h| h.join().map_err(|_| "panicked".to_string()));
        assert_eq!(found, Ok(1));
    }
}
