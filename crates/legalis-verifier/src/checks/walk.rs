//! Walks over condition trees with an explicit stack.
//!
//! Every walk of this crate's checks over a [`Condition`] goes through
//! [`for_each_node`], so a deeply nested condition from untrusted input can
//! never overflow the call stack: the walk keeps its work list on the heap.

use legalis_core::Condition;

/// The direct sub-conditions of `condition`, in source order.
pub(crate) fn children(condition: &Condition) -> Vec<&Condition> {
    match condition {
        Condition::And(left, right) | Condition::Or(left, right) => vec![left, right],
        Condition::Not(inner) => vec![inner],
        Condition::Probabilistic { condition, .. } => vec![condition],
        Condition::Composite { conditions, .. } => conditions.iter().map(|(_, c)| &**c).collect(),
        _ => Vec::new(),
    }
}

/// Calls `visit` on every node of every root, parents before children,
/// without recursion.
pub(crate) fn for_each_node<'a, I, F>(roots: I, mut visit: F)
where
    I: IntoIterator<Item = &'a Condition>,
    F: FnMut(&'a Condition),
{
    let mut roots: Vec<&'a Condition> = roots.into_iter().collect();
    roots.reverse();
    let mut stack = roots;
    while let Some(node) = stack.pop() {
        visit(node);
        let mut kids = children(node);
        kids.reverse();
        stack.extend(kids);
    }
}

/// Calls `visit` on `root` and every node below it through `And`, `Or` and
/// `Not` only (not through `Composite` or `Probabilistic`), in pre-order
/// (left before right), without recursion. Stops when `visit` returns true
/// and returns whether it did.
pub(crate) fn find_through_connectives<'a, F>(root: &'a Condition, mut visit: F) -> bool
where
    F: FnMut(&'a Condition) -> bool,
{
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if visit(node) {
            return true;
        }
        match node {
            Condition::And(left, right) | Condition::Or(left, right) => {
                stack.push(right);
                stack.push(left);
            }
            Condition::Not(inner) => stack.push(inner),
            _ => {}
        }
    }
    false
}

/// Every condition of a statute that decides whether it applies: the
/// preconditions and the exception conditions.
pub(crate) fn statute_roots(statute: &legalis_core::Statute) -> Vec<&Condition> {
    statute
        .preconditions
        .iter()
        .chain(statute.exceptions.iter().map(|e| &e.condition))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::ComparisonOp;

    #[test]
    fn visits_every_node_in_pre_order() {
        let c = Condition::And(
            Box::new(Condition::age(ComparisonOp::GreaterOrEqual, 18)),
            Box::new(Condition::Not(Box::new(Condition::HasAttribute {
                key: "k".to_string(),
            }))),
        );
        let mut seen = Vec::new();
        for_each_node([&c], |n| seen.push(std::mem::discriminant(n)));
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0], std::mem::discriminant(&c));
    }

    #[test]
    fn walks_a_very_deep_tree_on_a_small_stack() {
        let handle = std::thread::Builder::new().stack_size(64 * 1024).spawn(|| {
            let mut c = Condition::HasAttribute {
                key: "k".to_string(),
            };
            for _ in 0..20_000 {
                c = Condition::Not(Box::new(c));
            }
            let mut count = 0usize;
            for_each_node([&c], |_| count += 1);
            c.drop_deep();
            count
        });
        let count = handle
            .map_err(|e| e.to_string())
            .and_then(|h| h.join().map_err(|_| "walk panicked".to_string()));
        assert_eq!(count, Ok(20_001));
    }
}
