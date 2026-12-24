//! Evaluation traces: the verdict of every sub-condition of a condition in a
//! context.
//!
//! [`EvaluationTrace::of`] evaluates the whole tree without short-circuiting
//! (an explanation needs the verdict of every branch) with strong Kleene
//! logic: `And` is violated when a child is violated, satisfied when all are,
//! otherwise undetermined; `Or` dually; `Not` swaps satisfied and violated.
//! A leaf (anything but `And`/`Or`/`Not`) is decided by
//! [`Condition::evaluate`]; an evaluation error makes it undetermined and
//! carries the error text. The verdict of the root agrees with
//! `Condition::evaluate` wherever that returns a value.

use crate::{Condition, EvaluationContext};

/// The verdict on one condition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The condition holds.
    Satisfied,
    /// The condition does not hold.
    Violated,
    /// The facts do not decide it; the text says why.
    Undetermined(String),
}

/// A condition with its verdict and the verdicts of its operands.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationTrace {
    /// The condition.
    pub condition: Condition,
    /// Its verdict in the context.
    pub verdict: Verdict,
    /// Traces of the operands of `And` / `Or` / `Not`; empty for a leaf.
    pub children: Vec<EvaluationTrace>,
}

/// Same limit as `Condition::evaluate`.
const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

impl EvaluationTrace {
    /// Traces `condition` in `context`.
    pub fn of<C: EvaluationContext>(condition: &Condition, context: &C) -> Self {
        Self::build(condition, context, 0)
    }

    fn build<C: EvaluationContext>(condition: &Condition, context: &C, depth: usize) -> Self {
        if depth > MAX_DEPTH {
            return Self {
                condition: condition.clone(),
                verdict: Verdict::Undetermined(format!(
                    "nesting deeper than {MAX_DEPTH} levels is not evaluated"
                )),
                children: Vec::new(),
            };
        }
        match condition {
            Condition::And(left, right) => {
                let children = vec![
                    Self::build(left, context, depth + 1),
                    Self::build(right, context, depth + 1),
                ];
                let verdict = combine_and(&children);
                Self {
                    condition: condition.clone(),
                    verdict,
                    children,
                }
            }
            Condition::Or(left, right) => {
                let children = vec![
                    Self::build(left, context, depth + 1),
                    Self::build(right, context, depth + 1),
                ];
                let verdict = combine_or(&children);
                Self {
                    condition: condition.clone(),
                    verdict,
                    children,
                }
            }
            Condition::Not(inner) => {
                let child = Self::build(inner, context, depth + 1);
                let verdict = match &child.verdict {
                    Verdict::Satisfied => Verdict::Violated,
                    Verdict::Violated => Verdict::Satisfied,
                    Verdict::Undetermined(why) => Verdict::Undetermined(why.clone()),
                };
                Self {
                    condition: condition.clone(),
                    verdict,
                    children: vec![child],
                }
            }
            leaf => {
                // Depth counted from the root, as `Condition::evaluate`
                // counts it below a `Composite` or `Probabilistic`.
                let verdict = match leaf.evaluate_with_depth(context, depth) {
                    Ok(true) => Verdict::Satisfied,
                    Ok(false) => Verdict::Violated,
                    Err(e) => Verdict::Undetermined(e.to_string()),
                };
                Self {
                    condition: leaf.clone(),
                    verdict,
                    children: Vec::new(),
                }
            }
        }
    }

    /// Number of leaves in the trace.
    #[must_use]
    pub fn leaf_count(&self) -> usize {
        if self.children.is_empty() {
            1
        } else {
            self.children.iter().map(Self::leaf_count).sum()
        }
    }

    /// Number of leaves whose verdict is decided (not undetermined).
    #[must_use]
    pub fn decided_leaf_count(&self) -> usize {
        if self.children.is_empty() {
            usize::from(!matches!(self.verdict, Verdict::Undetermined(_)))
        } else {
            self.children.iter().map(Self::decided_leaf_count).sum()
        }
    }
}

impl Drop for EvaluationTrace {
    /// Drops the trace without recursion: every node holds a copy of its
    /// sub-condition, and the node at the depth limit holds the whole
    /// subtree below it, which may be far deeper than the limit (see
    /// [`Condition::drop_deep`]).
    fn drop(&mut self) {
        let mut pending: Vec<EvaluationTrace> = std::mem::take(&mut self.children);
        std::mem::replace(&mut self.condition, crate::nesting::placeholder()).drop_deep();
        while let Some(mut node) = pending.pop() {
            pending.append(&mut node.children);
            std::mem::replace(&mut node.condition, crate::nesting::placeholder()).drop_deep();
        }
    }
}

fn combine_and(children: &[EvaluationTrace]) -> Verdict {
    if children.iter().any(|c| c.verdict == Verdict::Violated) {
        return Verdict::Violated;
    }
    undetermined_or(children, Verdict::Satisfied)
}

fn combine_or(children: &[EvaluationTrace]) -> Verdict {
    if children.iter().any(|c| c.verdict == Verdict::Satisfied) {
        return Verdict::Satisfied;
    }
    undetermined_or(children, Verdict::Violated)
}

fn undetermined_or(children: &[EvaluationTrace], otherwise: Verdict) -> Verdict {
    let reasons: Vec<&str> = children
        .iter()
        .filter_map(|c| match &c.verdict {
            Verdict::Undetermined(why) => Some(why.as_str()),
            _ => None,
        })
        .collect();
    if reasons.is_empty() {
        otherwise
    } else {
        Verdict::Undetermined(reasons.join("; "))
    }
}
