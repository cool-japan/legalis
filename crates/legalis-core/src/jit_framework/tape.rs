//! A condition compiled to a flat instruction tape.
//!
//! [`CompiledCondition::compile`] turns a [`Condition`] tree into a vector of
//! [`Instruction`]s run by a one-accumulator machine. `And` / `Or` become a
//! jump over the right operand (the same short-circuiting as
//! [`Condition::evaluate`]), `Not` flips the accumulator, `Age` and `Income`
//! compare inline, and every other leaf is evaluated by
//! [`Condition::evaluate`] on a copy kept in the compiled form. Results and
//! errors are those of `Condition::evaluate` for every context, which the
//! tests check on random conditions and contexts.
//!
//! This is bytecode run by safe Rust, not machine code: a native back end
//! plugs in through [`super::JitBackend`].

use super::JitError;
use crate::{ComparisonOp, Condition, EvaluationContext, EvaluationError};

/// One instruction of a compiled condition.
#[derive(Debug, Clone, PartialEq)]
pub enum Instruction {
    /// Accumulator = `age <op> value`; an unknown age is an error.
    Age(ComparisonOp, u32),
    /// Accumulator = `income <op> value`; an unknown income is an error.
    Income(ComparisonOp, u64),
    /// Accumulator = [`Condition::evaluate`] of the leaf with this index.
    Leaf(usize),
    /// If the accumulator is false, continue at this instruction (the end of
    /// an `And`).
    JumpIfFalse(usize),
    /// If the accumulator is true, continue at this instruction (the end of
    /// an `Or`).
    JumpIfTrue(usize),
    /// Accumulator = not accumulator.
    Not,
}

/// The nesting limit of [`Condition::evaluate`].
const MAX_DEPTH: usize = crate::MAX_CONDITION_DEPTH;

/// A condition compiled to an instruction tape (see the [module
/// documentation](self)).
#[derive(Debug, Clone, PartialEq)]
pub struct CompiledCondition {
    ops: Vec<Instruction>,
    leaves: Vec<Condition>,
}

impl CompiledCondition {
    /// Compiles `condition`.
    ///
    /// # Errors
    ///
    /// [`JitError::TooDeep`] when the nesting is deeper than
    /// [`Condition::evaluate`] accepts; such a condition keeps being
    /// interpreted, which reports the depth error.
    pub fn compile(condition: &Condition) -> Result<Self, JitError> {
        let mut compiled = Self {
            ops: Vec::new(),
            leaves: Vec::new(),
        };
        compiled.emit(condition, 0)?;
        Ok(compiled)
    }

    fn emit(&mut self, condition: &Condition, depth: usize) -> Result<(), JitError> {
        if depth > MAX_DEPTH {
            return Err(JitError::TooDeep {
                max_depth: MAX_DEPTH,
            });
        }
        match condition {
            Condition::And(left, right) => {
                self.emit(left, depth + 1)?;
                let jump = self.ops.len();
                self.ops.push(Instruction::JumpIfFalse(0));
                self.emit(right, depth + 1)?;
                self.patch(jump, Instruction::JumpIfFalse);
            }
            Condition::Or(left, right) => {
                self.emit(left, depth + 1)?;
                let jump = self.ops.len();
                self.ops.push(Instruction::JumpIfTrue(0));
                self.emit(right, depth + 1)?;
                self.patch(jump, Instruction::JumpIfTrue);
            }
            Condition::Not(inner) => {
                self.emit(inner, depth + 1)?;
                self.ops.push(Instruction::Not);
            }
            Condition::Age { operator, value } => {
                self.ops.push(Instruction::Age(*operator, *value));
            }
            Condition::Income { operator, value } => {
                self.ops.push(Instruction::Income(*operator, *value));
            }
            leaf => {
                // A `Composite` or `Probabilistic` is kept whole and
                // evaluated by `Condition::evaluate`; like the rest of the
                // tape it must stay within the limit counted from the root
                // (and is then never copied deeper than the limit).
                if leaf.exceeds_nesting(MAX_DEPTH - depth) {
                    return Err(JitError::TooDeep {
                        max_depth: MAX_DEPTH,
                    });
                }
                self.ops.push(Instruction::Leaf(self.leaves.len()));
                self.leaves.push(leaf.clone());
            }
        }
        Ok(())
    }

    /// Points the jump at `at` to the end of the tape so far.
    fn patch(&mut self, at: usize, make: fn(usize) -> Instruction) {
        let end = self.ops.len();
        if let Some(slot) = self.ops.get_mut(at) {
            *slot = make(end);
        }
    }

    /// The instructions.
    #[must_use]
    pub fn instructions(&self) -> &[Instruction] {
        &self.ops
    }

    /// Number of instructions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.ops.len()
    }

    /// Whether the tape is empty (never the case for a compiled condition).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    /// Runs the tape. The result, or the error, is what
    /// [`Condition::evaluate`] gives for the original condition.
    ///
    /// # Errors
    ///
    /// The errors of `Condition::evaluate`.
    pub fn evaluate<C: EvaluationContext>(&self, context: &C) -> Result<bool, EvaluationError> {
        let mut accumulator = false;
        let mut pc = 0usize;
        while let Some(op) = self.ops.get(pc) {
            pc += 1;
            match op {
                Instruction::Age(operator, value) => {
                    let age =
                        context
                            .get_age()
                            .ok_or_else(|| EvaluationError::MissingAttribute {
                                key: "age".to_string(),
                            })?;
                    accumulator = operator.compare_u32(age, *value);
                }
                Instruction::Income(operator, value) => {
                    let income =
                        context
                            .get_income()
                            .ok_or_else(|| EvaluationError::MissingAttribute {
                                key: "income".to_string(),
                            })?;
                    accumulator = operator.compare_u64(income, *value);
                }
                Instruction::Leaf(index) => {
                    let leaf = self
                        .leaves
                        .get(*index)
                        .ok_or_else(|| EvaluationError::Custom {
                            message: format!("compiled condition refers to missing leaf {index}"),
                        })?;
                    accumulator = leaf.evaluate(context)?;
                }
                Instruction::JumpIfFalse(target) => {
                    if !accumulator {
                        pc = *target;
                    }
                }
                Instruction::JumpIfTrue(target) => {
                    if accumulator {
                        pc = *target;
                    }
                }
                Instruction::Not => accumulator = !accumulator,
            }
        }
        Ok(accumulator)
    }
}
