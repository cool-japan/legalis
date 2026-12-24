//! Nesting of conditions: the one nesting limit of the crate, an iterative
//! depth measurement, and the walks over a condition tree that work for a
//! tree of any depth.
//!
//! A [`Condition`] is a tree: `And`, `Or`, `Not`, `Composite` and
//! `Probabilistic` contain further conditions. Parsers of other crates
//! build such trees from text that a third party supplies, and a folded
//! list (`conditions.into_iter().reduce(Condition::and)`) is as deep as it
//! is long, so nothing in this crate may assume a shallow tree.
//!
//! # The limit
//!
//! The **nesting depth** of a condition is the number of compound levels
//! above its deepest leaf: a leaf has nesting depth 0, `NOT (age >= 18)`
//! has 1 ([`Condition::nesting_depth`], which is [`Condition::depth`]
//! minus one). [`MAX_CONDITION_DEPTH`] (100) is the deepest nesting that
//! the crate processes with recursion:
//!
//! - the evaluators ([`Condition::evaluate`], [`Condition::evaluate_simple`]
//!   with the default context, [`Condition::evaluate_with_explanation`])
//!   answer [`crate::EvaluationError::MaxDepthExceeded`] /
//!   [`crate::ConditionError::MaxDepthExceeded`] when they *reach* a node
//!   deeper than the limit (lazily: `false AND <deep>` is still `false`,
//!   because the deep operand is never reached);
//!   [`Condition::partial_evaluate`] answers `Unknown` there;
//! - every exporter, compiler and analyzer that walks the tree recursively
//!   checks the nesting first and answers its own typed error for
//!   excessive depth;
//! - serde serialization and deserialization of a condition refuse a
//!   nesting deeper than the limit with a serde error.
//!
//! # Walks that work at any depth
//!
//! `Clone`, `PartialEq`, `Display` and `Debug` of [`Condition`],
//! [`Condition::depth`], [`Condition::count_conditions`],
//! [`Condition::normalize`], [`Condition::is_normalized`],
//! [`Condition::drop_deep`] and the measurements of this module use an
//! explicit work stack instead of the call stack: they give the complete
//! answer for a tree of any depth. `Debug` prints the derived format;
//! beyond the limit the alternate form (`{:#?}`) is printed in the compact
//! form (all of the content, on one line).
//!
//! # Dropping
//!
//! `Condition` keeps the compiler's drop glue (a `Drop` implementation
//! would forbid moving fields out of a condition by value, which 0.1.6
//! code does). The glue recurses once per level: measured on a thread
//! with a 512 KiB stack, a tree of 1,000 levels drops fine and one of
//! 10,000 levels overflows. Drop a tree that may be that deep (built by
//! folding a long list, or read from an untrusted source with the parser's
//! recursion limit disabled) with [`Condition::drop_deep`].
//!
//! ```
//! use legalis_core::{ComparisonOp, Condition, MAX_CONDITION_DEPTH};
//!
//! // 10,000 nested NOTs, built without recursion.
//! let mut c = Condition::age(ComparisonOp::GreaterOrEqual, 18);
//! for _ in 0..10_000 {
//!     c = c.not();
//! }
//! assert_eq!(c.nesting_depth(), 10_000);
//! assert!(c.exceeds_nesting(MAX_CONDITION_DEPTH));
//! assert!(c.check_nesting().is_err());
//! let copy = c.clone();
//! assert_eq!(copy, c);
//! assert!(c.to_string().starts_with("NOT NOT"));
//! copy.drop_deep();
//! c.drop_deep(); // without recursion
//! ```

use crate::{Condition, ConditionError};

pub(crate) mod debug;
pub(crate) mod evaluate;
mod iterative;
pub(crate) use iterative::placeholder;
#[cfg(feature = "serde")]
pub(crate) mod serde_guard;

pub use crate::types_5::MAX_CONDITION_DEPTH;

/// The direct operands of a condition, in order: two for `And` / `Or`, one
/// for `Not` / `Probabilistic`, the weighted conditions of a `Composite`,
/// none for a leaf.
pub(crate) fn children(c: &Condition) -> Children<'_> {
    match c {
        Condition::And(a, b) | Condition::Or(a, b) => Children::Two(Some(a), Some(b)),
        Condition::Not(a) => Children::One(Some(a)),
        Condition::Probabilistic { condition, .. } => Children::One(Some(condition)),
        Condition::Composite { conditions, .. } => Children::Many(conditions.iter()),
        _ => Children::One(None),
    }
}

/// Whether `c` is a compound condition: `And`, `Or`, `Not`, `Composite` or
/// `Probabilistic` (one that may contain further conditions).
pub(crate) fn has_operands(c: &Condition) -> bool {
    matches!(
        c,
        Condition::And(..)
            | Condition::Or(..)
            | Condition::Not(..)
            | Condition::Composite { .. }
            | Condition::Probabilistic { .. }
    )
}

/// The iterator of [`children`].
pub(crate) enum Children<'a> {
    One(Option<&'a Condition>),
    Two(Option<&'a Condition>, Option<&'a Condition>),
    Many(std::slice::Iter<'a, (f64, Box<Condition>)>),
}

impl<'a> Iterator for Children<'a> {
    type Item = &'a Condition;
    fn next(&mut self) -> Option<&'a Condition> {
        match self {
            Self::One(a) => a.take(),
            Self::Two(a, b) => a.take().or_else(|| b.take()),
            Self::Many(it) => it.next().map(|(_, c)| c.as_ref()),
        }
    }
}

impl DoubleEndedIterator for Children<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(a) => a.take(),
            Self::Two(a, b) => b.take().or_else(|| a.take()),
            Self::Many(it) => it.next_back().map(|(_, c)| c.as_ref()),
        }
    }
}

/// The nesting depth of `root` and its number of nodes, measured with an
/// explicit stack.
fn measure(root: &Condition) -> (usize, usize) {
    let mut deepest = 0;
    let mut nodes = 0usize;
    let mut stack: Vec<(&Condition, usize)> = vec![(root, 0)];
    while let Some((node, level)) = stack.pop() {
        nodes = nodes.saturating_add(1);
        deepest = deepest.max(level);
        for child in children(node) {
            stack.push((child, level + 1));
        }
    }
    (deepest, nodes)
}

impl Condition {
    /// The number of compound levels above the deepest leaf: 0 for a leaf,
    /// 1 for `NOT leaf`, `depth() - 1` in general (see the
    /// [module documentation](crate::nesting)). Measured without
    /// recursion, so it is exact for a tree of any depth.
    ///
    /// ```
    /// use legalis_core::{ComparisonOp, Condition};
    /// let leaf = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    /// assert_eq!(leaf.nesting_depth(), 0);
    /// assert_eq!(leaf.clone().not().and(leaf).nesting_depth(), 2);
    /// ```
    #[must_use]
    pub fn nesting_depth(&self) -> usize {
        measure(self).0
    }

    /// Whether the nesting depth of this condition is greater than
    /// `max_depth`. Measured without recursion; it stops at the first node
    /// deeper than `max_depth`, so a caller can run it before any
    /// recursive walk of a tree of unknown depth.
    ///
    /// ```
    /// use legalis_core::{ComparisonOp, Condition, MAX_CONDITION_DEPTH};
    /// let mut c = Condition::age(ComparisonOp::GreaterOrEqual, 18);
    /// for _ in 0..MAX_CONDITION_DEPTH {
    ///     c = c.not();
    /// }
    /// assert!(!c.exceeds_nesting(MAX_CONDITION_DEPTH));
    /// assert!(c.not().exceeds_nesting(MAX_CONDITION_DEPTH));
    /// ```
    #[must_use]
    pub fn exceeds_nesting(&self, max_depth: usize) -> bool {
        let mut stack: Vec<(&Condition, usize)> = vec![(self, 0)];
        while let Some((node, level)) = stack.pop() {
            if level > max_depth {
                return true;
            }
            for child in children(node) {
                stack.push((child, level + 1));
            }
        }
        false
    }

    /// `Ok(())` when the nesting depth is at most [`MAX_CONDITION_DEPTH`].
    ///
    /// # Errors
    ///
    /// [`ConditionError::MaxDepthExceeded`] naming the limit.
    ///
    /// ```
    /// use legalis_core::{ComparisonOp, Condition};
    /// assert!(Condition::age(ComparisonOp::GreaterOrEqual, 18).check_nesting().is_ok());
    /// ```
    pub fn check_nesting(&self) -> Result<(), ConditionError> {
        if self.exceeds_nesting(MAX_CONDITION_DEPTH) {
            Err(ConditionError::MaxDepthExceeded {
                max_depth: MAX_CONDITION_DEPTH,
            })
        } else {
            Ok(())
        }
    }

    /// The number of nodes of the tree, measured without recursion
    /// (the implementation of [`Condition::count_conditions`]).
    pub(crate) fn node_count(&self) -> usize {
        measure(self).1
    }
}

/// Whether any condition of `conditions` is nested deeper than
/// [`MAX_CONDITION_DEPTH`].
pub(crate) fn any_too_deep<'a>(conditions: impl IntoIterator<Item = &'a Condition>) -> bool {
    conditions
        .into_iter()
        .any(|c| c.exceeds_nesting(MAX_CONDITION_DEPTH))
}

#[cfg(test)]
mod deep_tests;
#[cfg(test)]
mod tests;
