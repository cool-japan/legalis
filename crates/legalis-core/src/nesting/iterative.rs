//! `Clone`, `PartialEq` and [`Condition::drop_deep`] without recursion.
//!
//! The derived implementations call themselves once per level, so a tree
//! some thousand levels deep overflowed the stack (a derived drop of 10,000
//! nested `Not` aborts a thread with a 512 KiB stack). These walk the tree
//! with an explicit work stack and have the meaning of the derived ones:
//! `clone` gives an equal tree, `eq` compares variant by variant and field
//! by field (`f64` fields with `==`, so a NaN is unequal to itself), and
//! dropping frees every node.

use super::{children, has_operands};
use crate::Condition;

/// A leaf that owns no allocation: the stand-in for an operand that has
/// been taken out or is still to be filled in.
pub(crate) fn placeholder() -> Condition {
    Condition::HasAttribute { key: String::new() }
}

/// `node` with its operands replaced by placeholders.
fn shallow_clone(node: &Condition) -> Condition {
    use Condition as C;
    match node {
        C::Age { operator, value } => C::Age {
            operator: *operator,
            value: *value,
        },
        C::Income { operator, value } => C::Income {
            operator: *operator,
            value: *value,
        },
        C::HasAttribute { key } => C::HasAttribute { key: key.clone() },
        C::AttributeEquals { key, value } => C::AttributeEquals {
            key: key.clone(),
            value: value.clone(),
        },
        C::DateRange { start, end } => C::DateRange {
            start: *start,
            end: *end,
        },
        C::Geographic {
            region_type,
            region_id,
        } => C::Geographic {
            region_type: *region_type,
            region_id: region_id.clone(),
        },
        C::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => C::EntityRelationship {
            relationship_type: *relationship_type,
            target_entity_id: target_entity_id.clone(),
        },
        C::ResidencyDuration { operator, months } => C::ResidencyDuration {
            operator: *operator,
            months: *months,
        },
        C::Duration {
            operator,
            value,
            unit,
        } => C::Duration {
            operator: *operator,
            value: *value,
            unit: *unit,
        },
        C::Percentage {
            operator,
            value,
            context,
        } => C::Percentage {
            operator: *operator,
            value: *value,
            context: context.clone(),
        },
        C::SetMembership {
            attribute,
            values,
            negated,
        } => C::SetMembership {
            attribute: attribute.clone(),
            values: values.clone(),
            negated: *negated,
        },
        C::Pattern {
            attribute,
            pattern,
            negated,
        } => C::Pattern {
            attribute: attribute.clone(),
            pattern: pattern.clone(),
            negated: *negated,
        },
        C::Calculation {
            formula,
            operator,
            value,
        } => C::Calculation {
            formula: formula.clone(),
            operator: *operator,
            value: *value,
        },
        C::Composite {
            conditions,
            threshold,
        } => C::Composite {
            conditions: conditions
                .iter()
                .map(|(w, _)| (*w, Box::new(placeholder())))
                .collect(),
            threshold: *threshold,
        },
        C::Threshold {
            attributes,
            operator,
            value,
        } => C::Threshold {
            attributes: attributes.clone(),
            operator: *operator,
            value: *value,
        },
        C::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => C::Fuzzy {
            attribute: attribute.clone(),
            membership_points: membership_points.clone(),
            min_membership: *min_membership,
        },
        C::Probabilistic {
            probability,
            threshold,
            ..
        } => C::Probabilistic {
            condition: Box::new(placeholder()),
            probability: *probability,
            threshold: *threshold,
        },
        C::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => C::Temporal {
            base_value: *base_value,
            reference_time: *reference_time,
            rate: *rate,
            operator: *operator,
            target_value: *target_value,
        },
        C::And(..) => C::And(Box::new(placeholder()), Box::new(placeholder())),
        C::Or(..) => C::Or(Box::new(placeholder()), Box::new(placeholder())),
        C::Not(..) => C::Not(Box::new(placeholder())),
        C::Custom { description } => C::Custom {
            description: description.clone(),
        },
    }
}

/// Calls `f` on every operand slot of `node`, in order.
fn for_each_slot(node: &mut Condition, mut f: impl FnMut(&mut Condition)) {
    match node {
        Condition::And(a, b) | Condition::Or(a, b) => {
            f(a);
            f(b);
        }
        Condition::Not(a) => f(a),
        Condition::Probabilistic { condition, .. } => f(condition),
        Condition::Composite { conditions, .. } => {
            for (_, c) in conditions.iter_mut() {
                f(c);
            }
        }
        _ => {}
    }
}

/// Whether the two nodes are equal apart from their operands: the same
/// variant with equal fields (for a `Composite`: as many operands, equal
/// weights in order, an equal threshold).
fn shallow_eq(a: &Condition, b: &Condition) -> bool {
    use Condition as C;
    match (a, b) {
        (
            C::Age {
                operator: o1,
                value: v1,
            },
            C::Age {
                operator: o2,
                value: v2,
            },
        ) => o1 == o2 && v1 == v2,
        (
            C::Income {
                operator: o1,
                value: v1,
            },
            C::Income {
                operator: o2,
                value: v2,
            },
        ) => o1 == o2 && v1 == v2,
        (C::HasAttribute { key: k1 }, C::HasAttribute { key: k2 }) => k1 == k2,
        (C::AttributeEquals { key: k1, value: v1 }, C::AttributeEquals { key: k2, value: v2 }) => {
            k1 == k2 && v1 == v2
        }
        (C::DateRange { start: s1, end: e1 }, C::DateRange { start: s2, end: e2 }) => {
            s1 == s2 && e1 == e2
        }
        (
            C::Geographic {
                region_type: t1,
                region_id: i1,
            },
            C::Geographic {
                region_type: t2,
                region_id: i2,
            },
        ) => t1 == t2 && i1 == i2,
        (
            C::EntityRelationship {
                relationship_type: t1,
                target_entity_id: i1,
            },
            C::EntityRelationship {
                relationship_type: t2,
                target_entity_id: i2,
            },
        ) => t1 == t2 && i1 == i2,
        (
            C::ResidencyDuration {
                operator: o1,
                months: m1,
            },
            C::ResidencyDuration {
                operator: o2,
                months: m2,
            },
        ) => o1 == o2 && m1 == m2,
        (
            C::Duration {
                operator: o1,
                value: v1,
                unit: u1,
            },
            C::Duration {
                operator: o2,
                value: v2,
                unit: u2,
            },
        ) => o1 == o2 && v1 == v2 && u1 == u2,
        (
            C::Percentage {
                operator: o1,
                value: v1,
                context: c1,
            },
            C::Percentage {
                operator: o2,
                value: v2,
                context: c2,
            },
        ) => o1 == o2 && v1 == v2 && c1 == c2,
        (
            C::SetMembership {
                attribute: a1,
                values: v1,
                negated: n1,
            },
            C::SetMembership {
                attribute: a2,
                values: v2,
                negated: n2,
            },
        ) => a1 == a2 && v1 == v2 && n1 == n2,
        (
            C::Pattern {
                attribute: a1,
                pattern: p1,
                negated: n1,
            },
            C::Pattern {
                attribute: a2,
                pattern: p2,
                negated: n2,
            },
        ) => a1 == a2 && p1 == p2 && n1 == n2,
        (
            C::Calculation {
                formula: f1,
                operator: o1,
                value: v1,
            },
            C::Calculation {
                formula: f2,
                operator: o2,
                value: v2,
            },
        ) => f1 == f2 && o1 == o2 && v1 == v2,
        (
            C::Composite {
                conditions: c1,
                threshold: t1,
            },
            C::Composite {
                conditions: c2,
                threshold: t2,
            },
        ) => {
            c1.len() == c2.len() && c1.iter().zip(c2).all(|((w1, _), (w2, _))| w1 == w2) && t1 == t2
        }
        (
            C::Threshold {
                attributes: a1,
                operator: o1,
                value: v1,
            },
            C::Threshold {
                attributes: a2,
                operator: o2,
                value: v2,
            },
        ) => a1 == a2 && o1 == o2 && v1 == v2,
        (
            C::Fuzzy {
                attribute: a1,
                membership_points: p1,
                min_membership: m1,
            },
            C::Fuzzy {
                attribute: a2,
                membership_points: p2,
                min_membership: m2,
            },
        ) => a1 == a2 && p1 == p2 && m1 == m2,
        (
            C::Probabilistic {
                probability: p1,
                threshold: t1,
                ..
            },
            C::Probabilistic {
                probability: p2,
                threshold: t2,
                ..
            },
        ) => p1 == p2 && t1 == t2,
        (
            C::Temporal {
                base_value: b1,
                reference_time: r1,
                rate: q1,
                operator: o1,
                target_value: v1,
            },
            C::Temporal {
                base_value: b2,
                reference_time: r2,
                rate: q2,
                operator: o2,
                target_value: v2,
            },
        ) => b1 == b2 && r1 == r2 && q1 == q2 && o1 == o2 && v1 == v2,
        (C::And(..), C::And(..)) | (C::Or(..), C::Or(..)) | (C::Not(..), C::Not(..)) => true,
        (C::Custom { description: d1 }, C::Custom { description: d2 }) => d1 == d2,
        _ => false,
    }
}

/// Pairs every operand of `src` with the matching operand slot of `dst`, a
/// shallow clone of `src`.
fn push_pairs<'s, 'd>(
    src: &'s Condition,
    dst: &'d mut Condition,
    out: &mut Vec<(&'s Condition, &'d mut Condition)>,
) {
    use Condition as C;
    match (src, dst) {
        (C::And(sa, sb), C::And(da, db)) | (C::Or(sa, sb), C::Or(da, db)) => {
            out.push((sa, da));
            out.push((sb, db));
        }
        (C::Not(s), C::Not(d)) => out.push((s, d)),
        (C::Probabilistic { condition: s, .. }, C::Probabilistic { condition: d, .. }) => {
            out.push((s, d));
        }
        (C::Composite { conditions: s, .. }, C::Composite { conditions: d, .. }) => {
            for ((_, s), (_, d)) in s.iter().zip(d.iter_mut()) {
                out.push((s, d));
            }
        }
        _ => {}
    }
}

impl Clone for Condition {
    fn clone(&self) -> Self {
        // Top down: every node is first copied without its operands, then
        // each operand slot of the copy is filled from the original.
        let mut root = shallow_clone(self);
        let mut todo: Vec<(&Condition, &mut Condition)> = Vec::new();
        push_pairs(self, &mut root, &mut todo);
        while let Some((src, dst)) = todo.pop() {
            *dst = shallow_clone(src);
            push_pairs(src, dst, &mut todo);
        }
        root
    }
}

impl PartialEq for Condition {
    fn eq(&self, other: &Self) -> bool {
        let mut pairs: Vec<(&Condition, &Condition)> = vec![(self, other)];
        while let Some((a, b)) = pairs.pop() {
            if !shallow_eq(a, b) {
                return false;
            }
            pairs.extend(children(a).zip(children(b)));
        }
        true
    }
}

impl Condition {
    /// Drops the condition without recursion, however deep it is.
    ///
    /// `Condition` has no `Drop` implementation of its own (one would
    /// forbid moving fields out of a condition by value, as `match c {
    /// Condition::HasAttribute { key } => key, .. }` does), so dropping a
    /// condition drops its operands recursively, one stack frame per level:
    /// fine within [`crate::MAX_CONDITION_DEPTH`] and far beyond it on an
    /// ordinary stack, but a tree of tens of thousands of levels (built by
    /// folding a long list, or read from an untrusted document) can
    /// overflow the stack of a small thread. This method moves every
    /// compound operand onto a work list first, so no drop goes deeper
    /// than two levels.
    ///
    /// ```
    /// use legalis_core::Condition;
    ///
    /// let mut deep = Condition::has_attribute("resident");
    /// for _ in 0..100_000 {
    ///     deep = Condition::Not(Box::new(deep));
    /// }
    /// deep.drop_deep();
    /// ```
    pub fn drop_deep(mut self) {
        let mut pending: Vec<Condition> = Vec::new();
        detach(&mut self, &mut pending);
        drop(self);
        while let Some(mut node) = pending.pop() {
            detach(&mut node, &mut pending);
        }
    }
}

/// Moves the compound operands of `node` onto `out`, leaving placeholders.
fn detach(node: &mut Condition, out: &mut Vec<Condition>) {
    for_each_slot(node, |slot| {
        if has_operands(slot) {
            out.push(std::mem::replace(slot, placeholder()));
        }
    });
}
