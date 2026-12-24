//! `Debug` of [`Condition`] in the derived format, for a tree of any depth.
//!
//! The text is the one `#[derive(Debug)]` gave (0.1.6 computed content
//! identifiers from it, see `decentralized_registry::cid` and
//! `blockchain_verification`, so it must not change). Within
//! [`MAX_CONDITION_DEPTH`] it is written with the formatter's
//! `debug_struct` / `debug_tuple` builders, like the derived
//! implementation, in both the compact and the alternate (`{:#?}`) form.
//! For a deeper tree the compact form is written with an explicit work
//! stack; the alternate form of such a tree is the compact form (the same
//! content on one line).

use super::MAX_CONDITION_DEPTH;
use crate::Condition;
use std::fmt;

impl fmt::Debug for Condition {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.exceeds_nesting(MAX_CONDITION_DEPTH) {
            derived(self, f)
        } else if f.alternate() {
            write!(f, "{:?}", Compact(self))
        } else {
            compact(self, f)
        }
    }
}

/// A condition written by [`derived`] (its depth already checked).
struct Derived<'a>(&'a Condition);

impl fmt::Debug for Derived<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        derived(self.0, f)
    }
}

/// The weighted operands of a `Composite`, written by [`derived`].
struct DerivedWeighted<'a>(&'a [(f64, Box<Condition>)]);

impl fmt::Debug for DerivedWeighted<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.0.iter().map(|(w, c)| (w, Derived(c))))
            .finish()
    }
}

/// A condition written by [`compact`].
struct Compact<'a>(&'a Condition);

impl fmt::Debug for Compact<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        compact(self.0, f)
    }
}

/// The derived format with the formatter's builders (recursive: only for
/// a tree within the limit, or a leaf).
fn derived(c: &Condition, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use Condition as C;
    match c {
        C::Age { operator, value } => f
            .debug_struct("Age")
            .field("operator", operator)
            .field("value", value)
            .finish(),
        C::Income { operator, value } => f
            .debug_struct("Income")
            .field("operator", operator)
            .field("value", value)
            .finish(),
        C::HasAttribute { key } => f.debug_struct("HasAttribute").field("key", key).finish(),
        C::AttributeEquals { key, value } => f
            .debug_struct("AttributeEquals")
            .field("key", key)
            .field("value", value)
            .finish(),
        C::DateRange { start, end } => f
            .debug_struct("DateRange")
            .field("start", start)
            .field("end", end)
            .finish(),
        C::Geographic {
            region_type,
            region_id,
        } => f
            .debug_struct("Geographic")
            .field("region_type", region_type)
            .field("region_id", region_id)
            .finish(),
        C::EntityRelationship {
            relationship_type,
            target_entity_id,
        } => f
            .debug_struct("EntityRelationship")
            .field("relationship_type", relationship_type)
            .field("target_entity_id", target_entity_id)
            .finish(),
        C::ResidencyDuration { operator, months } => f
            .debug_struct("ResidencyDuration")
            .field("operator", operator)
            .field("months", months)
            .finish(),
        C::Duration {
            operator,
            value,
            unit,
        } => f
            .debug_struct("Duration")
            .field("operator", operator)
            .field("value", value)
            .field("unit", unit)
            .finish(),
        C::Percentage {
            operator,
            value,
            context,
        } => f
            .debug_struct("Percentage")
            .field("operator", operator)
            .field("value", value)
            .field("context", context)
            .finish(),
        C::SetMembership {
            attribute,
            values,
            negated,
        } => f
            .debug_struct("SetMembership")
            .field("attribute", attribute)
            .field("values", values)
            .field("negated", negated)
            .finish(),
        C::Pattern {
            attribute,
            pattern,
            negated,
        } => f
            .debug_struct("Pattern")
            .field("attribute", attribute)
            .field("pattern", pattern)
            .field("negated", negated)
            .finish(),
        C::Calculation {
            formula,
            operator,
            value,
        } => f
            .debug_struct("Calculation")
            .field("formula", formula)
            .field("operator", operator)
            .field("value", value)
            .finish(),
        C::Composite {
            conditions,
            threshold,
        } => f
            .debug_struct("Composite")
            .field("conditions", &DerivedWeighted(conditions))
            .field("threshold", threshold)
            .finish(),
        C::Threshold {
            attributes,
            operator,
            value,
        } => f
            .debug_struct("Threshold")
            .field("attributes", attributes)
            .field("operator", operator)
            .field("value", value)
            .finish(),
        C::Fuzzy {
            attribute,
            membership_points,
            min_membership,
        } => f
            .debug_struct("Fuzzy")
            .field("attribute", attribute)
            .field("membership_points", membership_points)
            .field("min_membership", min_membership)
            .finish(),
        C::Probabilistic {
            condition,
            probability,
            threshold,
        } => f
            .debug_struct("Probabilistic")
            .field("condition", &Derived(condition))
            .field("probability", probability)
            .field("threshold", threshold)
            .finish(),
        C::Temporal {
            base_value,
            reference_time,
            rate,
            operator,
            target_value,
        } => f
            .debug_struct("Temporal")
            .field("base_value", base_value)
            .field("reference_time", reference_time)
            .field("rate", rate)
            .field("operator", operator)
            .field("target_value", target_value)
            .finish(),
        C::And(a, b) => f
            .debug_tuple("And")
            .field(&Derived(a))
            .field(&Derived(b))
            .finish(),
        C::Or(a, b) => f
            .debug_tuple("Or")
            .field(&Derived(a))
            .field(&Derived(b))
            .finish(),
        C::Not(a) => f.debug_tuple("Not").field(&Derived(a)).finish(),
        C::Custom { description } => f
            .debug_struct("Custom")
            .field("description", description)
            .finish(),
    }
}

/// The compact derived text of a condition, with every node more than
/// `max_nesting` levels below it written as [`BEYOND_THE_LIMIT`] (see
/// [`truncated_debug`]).
pub(crate) struct Truncated<'a> {
    pub(crate) root: &'a Condition,
    pub(crate) max_nesting: usize,
}

impl fmt::Debug for Truncated<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        compact_to(self.root, Some(self.max_nesting), f)
    }
}

/// What [`truncated_debug`] writes for a node it leaves out. No derived
/// text contains it: the derived format writes text only in quotes, and
/// never writes `<` outside them.
pub(crate) const BEYOND_THE_LIMIT: &str = "<nested beyond the limit>";

/// The compact derived text of `root` with every node more than
/// `max_nesting` levels below `root` written as [`BEYOND_THE_LIMIT`].
///
/// Two conditions with the same truncated text at the same evaluation
/// depth are evaluated alike: a node the evaluator reaches beyond its limit
/// is an error whatever it is.
pub(crate) fn truncated_debug(root: &Condition, max_nesting: usize) -> String {
    format!("{:?}", Truncated { root, max_nesting })
}

/// One piece of the compact text still to be written.
enum Piece<'a> {
    /// A node, and how many levels below the root it is.
    Node(&'a Condition, usize),
    Text(&'static str),
    Number(f64),
}

/// The compact derived format with an explicit work stack: compound nodes
/// are written piece by piece, leaves by [`derived`].
fn compact(root: &Condition, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    compact_to(root, None, f)
}

/// [`compact`], with the nodes more than `cut` levels below the root (when
/// given) written as [`BEYOND_THE_LIMIT`].
fn compact_to(root: &Condition, cut: Option<usize>, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    use Condition as C;
    let mut todo = vec![Piece::Node(root, 0)];
    while let Some(piece) = todo.pop() {
        match piece {
            Piece::Text(s) => f.write_str(s)?,
            Piece::Number(x) => fmt::Debug::fmt(&x, f)?,
            Piece::Node(_, level) if cut.is_some_and(|max| level > max) => {
                f.write_str(BEYOND_THE_LIMIT)?;
            }
            Piece::Node(node, level) => {
                let below = level.saturating_add(1);
                match node {
                    C::And(a, b) | C::Or(a, b) => {
                        f.write_str(if matches!(node, C::And(..)) {
                            "And("
                        } else {
                            "Or("
                        })?;
                        todo.extend([
                            Piece::Text(")"),
                            Piece::Node(b, below),
                            Piece::Text(", "),
                            Piece::Node(a, below),
                        ]);
                    }
                    C::Not(a) => {
                        f.write_str("Not(")?;
                        todo.extend([Piece::Text(")"), Piece::Node(a, below)]);
                    }
                    C::Probabilistic {
                        condition,
                        probability,
                        threshold,
                    } => {
                        f.write_str("Probabilistic { condition: ")?;
                        todo.extend([
                            Piece::Text(" }"),
                            Piece::Number(*threshold),
                            Piece::Text(", threshold: "),
                            Piece::Number(*probability),
                            Piece::Text(", probability: "),
                            Piece::Node(condition, below),
                        ]);
                    }
                    C::Composite {
                        conditions,
                        threshold,
                    } => {
                        f.write_str("Composite { conditions: [")?;
                        todo.extend([
                            Piece::Text(" }"),
                            Piece::Number(*threshold),
                            Piece::Text("], threshold: "),
                        ]);
                        for (i, (w, c)) in conditions.iter().enumerate().rev() {
                            todo.extend([
                                Piece::Text(")"),
                                Piece::Node(c, below),
                                Piece::Text(", "),
                                Piece::Number(*w),
                                Piece::Text("("),
                            ]);
                            if i > 0 {
                                todo.push(Piece::Text(", "));
                            }
                        }
                    }
                    leaf => derived(leaf, f)?,
                }
            }
        }
    }
    Ok(())
}
