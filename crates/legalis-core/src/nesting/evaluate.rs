//! The evaluation of compound conditions with an explicit work stack: the
//! one meaning of `And`, `Or`, `Not`, `Composite` and `Probabilistic`
//! shared by [`Condition::evaluate`] and [`Condition::evaluate_simple`],
//! which differ only in how they evaluate leaves and in their error type.
//!
//! - `And` / `Or` evaluate the left operand first and short-circuit: the
//!   right operand is evaluated (and can fail) only when the left one does
//!   not decide.
//! - `Not` negates; an error stays an error.
//! - `Composite` first validates its parameters
//!   (`simple_eval::validate_composite`), then evaluates every weighted
//!   condition in order (no short circuit, so an error of any of them is
//!   the answer), sums the weights of those that hold and compares the sum
//!   with the threshold (`simple_eval::composite_holds`).
//! - `Probabilistic` first validates its parameters
//!   (`simple_eval::validate_probabilistic`), then evaluates its condition
//!   and compares (`simple_eval::probabilistic_holds`).
//! - A node more than `max_depth` levels below the root of the evaluation
//!   (the root at `start_depth`) is an error when it is reached; a node
//!   that is never reached (the right operand of a short-circuited `And`)
//!   is never measured.

use crate::Condition;
use crate::simple_eval::{
    composite_holds, probabilistic_holds, validate_composite, validate_probabilistic,
};

/// Why a compound evaluation stopped, apart from an error of a leaf.
pub(crate) enum Problem {
    /// A node deeper than the limit was reached.
    TooDeep { max_depth: usize },
    /// A `Composite` or `Probabilistic` condition has parameters outside
    /// their domain.
    Invalid(String),
}

/// The work still to do.
enum Frame<'a> {
    /// Evaluate a condition at a depth.
    Eval(&'a Condition, usize),
    /// The left operand of an `And` is the current value.
    AndRest(&'a Condition, usize),
    /// The left operand of an `Or` is the current value.
    OrRest(&'a Condition, usize),
    /// Negate the current value.
    Negate,
    /// The current value is that of a weighted condition of weight
    /// `weight`; `rest` are the ones still to evaluate.
    Composite {
        rest: std::slice::Iter<'a, (f64, Box<Condition>)>,
        weight: f64,
        score: f64,
        threshold: f64,
        depth: usize,
    },
    /// The current value is that of a `Probabilistic` condition's
    /// condition.
    Probabilistic { probability: f64, threshold: f64 },
}

/// Evaluates `root` (see the [module documentation](self)).
///
/// # Errors
///
/// The first error of `leaf`, or `problem` applied to a [`Problem`].
pub(crate) fn evaluate<'a, E>(
    root: &'a Condition,
    start_depth: usize,
    max_depth: usize,
    leaf: &mut dyn FnMut(&'a Condition) -> Result<bool, E>,
    problem: &dyn Fn(Problem) -> E,
) -> Result<bool, E> {
    let mut value = false;
    let mut todo = vec![Frame::Eval(root, start_depth)];
    while let Some(frame) = todo.pop() {
        match frame {
            Frame::Eval(c, depth) => {
                if depth > max_depth {
                    return Err(problem(Problem::TooDeep { max_depth }));
                }
                let next = depth.saturating_add(1);
                match c {
                    Condition::And(l, r) => {
                        todo.push(Frame::AndRest(r, next));
                        todo.push(Frame::Eval(l, next));
                    }
                    Condition::Or(l, r) => {
                        todo.push(Frame::OrRest(r, next));
                        todo.push(Frame::Eval(l, next));
                    }
                    Condition::Not(inner) => {
                        todo.push(Frame::Negate);
                        todo.push(Frame::Eval(inner, next));
                    }
                    Condition::Composite {
                        conditions,
                        threshold,
                    } => {
                        validate_composite(conditions, *threshold)
                            .map_err(|m| problem(Problem::Invalid(m)))?;
                        let mut rest = conditions.iter();
                        let Some((weight, first)) = rest.next() else {
                            return Err(problem(Problem::Invalid(
                                "a Composite condition without weighted conditions states nothing"
                                    .to_string(),
                            )));
                        };
                        todo.push(Frame::Composite {
                            rest,
                            weight: *weight,
                            score: 0.0,
                            threshold: *threshold,
                            depth: next,
                        });
                        todo.push(Frame::Eval(first, next));
                    }
                    Condition::Probabilistic {
                        condition,
                        probability,
                        threshold,
                    } => {
                        validate_probabilistic(*probability, *threshold)
                            .map_err(|m| problem(Problem::Invalid(m)))?;
                        todo.push(Frame::Probabilistic {
                            probability: *probability,
                            threshold: *threshold,
                        });
                        todo.push(Frame::Eval(condition, next));
                    }
                    other => value = leaf(other)?,
                }
            }
            Frame::AndRest(r, depth) => {
                if value {
                    todo.push(Frame::Eval(r, depth));
                }
            }
            Frame::OrRest(r, depth) => {
                if !value {
                    todo.push(Frame::Eval(r, depth));
                }
            }
            Frame::Negate => value = !value,
            Frame::Composite {
                mut rest,
                weight,
                mut score,
                threshold,
                depth,
            } => {
                if value {
                    score += weight;
                }
                match rest.next() {
                    Some((w, c)) => {
                        todo.push(Frame::Composite {
                            rest,
                            weight: *w,
                            score,
                            threshold,
                            depth,
                        });
                        todo.push(Frame::Eval(c, depth));
                    }
                    None => value = composite_holds(score, threshold),
                }
            }
            Frame::Probabilistic {
                probability,
                threshold,
            } => value = probabilistic_holds(value, probability, threshold),
        }
    }
    Ok(value)
}
