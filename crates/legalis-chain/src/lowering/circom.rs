//! Writes the checks of a [`Rule`](super::Rule) as Circom constraints.
//!
//! Every test becomes a signal that the constraints force to 0 or 1.
//! Numbers are range-checked to 64 bits, facts to one bit; comparisons use
//! the comparators of circomlib with a width that holds both sides.

use legalis_core::ComparisonOp;

use super::super::functions::ChainResult;
use super::super::types_19::ChainError;
use super::dialect::{decimal, field_digest};
use super::{Expr, Input, InputKind, Sum};

/// Bits that hold any sum of a rule (see [`super::number::MAX_COEFFICIENT`]).
const SUM_BITS: u32 = 126;

pub(crate) struct Circuit<'r> {
    inputs: &'r [Input],
    prefix: String,
    next: usize,
    code: String,
}

impl<'r> Circuit<'r> {
    pub(crate) fn new(inputs: &'r [Input], prefix: &str) -> Self {
        Self {
            inputs,
            prefix: prefix.to_string(),
            next: 0,
            code: String::new(),
        }
    }

    /// The statements written so far.
    pub(crate) fn into_code(self) -> String {
        self.code
    }

    fn name(&self, index: usize) -> ChainResult<&'r str> {
        self.inputs
            .get(index)
            .map(|input| input.name.as_str())
            .ok_or_else(|| ChainError::GenerationError("a check reads no input".to_string()))
    }

    fn line(&mut self, text: &str) {
        self.code.push_str("    ");
        self.code.push_str(text);
        self.code.push('\n');
    }

    fn fresh(&mut self) -> String {
        self.next += 1;
        format!("{}_{}", self.prefix, self.next)
    }

    /// Constrains the inputs to the values their kinds allow.
    pub(crate) fn range_checks(&mut self) {
        for input in self.inputs {
            let name = &input.name;
            match input.kind {
                InputKind::Number | InputKind::Time => {
                    self.line(&format!("component {name}_bits = Num2Bits(64);"));
                    self.line(&format!("{name}_bits.in <== {name};"));
                }
                InputKind::Fact => self.line(&format!("{name} * ({name} - 1) === 0;")),
                // Any field element; it is only compared for equality.
                InputKind::Text => {}
            }
        }
    }

    fn assign(&mut self, value: &str) -> String {
        let signal = self.fresh();
        self.line(&format!("signal {signal};"));
        self.line(&format!("{signal} <== {value};"));
        signal
    }

    fn component(&mut self, template: &str, left: &str, right: &str) -> String {
        let name = self.fresh();
        self.line(&format!("component {name} = {template};"));
        self.line(&format!("{name}.in[0] <== {left};"));
        self.line(&format!("{name}.in[1] <== {right};"));
        format!("{name}.out")
    }

    /// The product of signals that are 0 or 1.
    fn product(&mut self, parts: Vec<String>) -> String {
        let mut parts = parts.into_iter();
        let Some(first) = parts.next() else {
            return "1".to_string();
        };
        parts.fold(first, |product, part| {
            self.assign(&format!("{product} * {part}"))
        })
    }

    /// Writes the constraints of `expr` and returns a linear expression
    /// that is 1 when it holds and 0 when it does not.
    ///
    /// # Errors
    ///
    /// [`ChainError::UnsupportedCondition`] for a substring test.
    pub(crate) fn test(&mut self, expr: &Expr) -> ChainResult<String> {
        Ok(match expr {
            Expr::Const(value) => u8::from(*value).to_string(),
            Expr::Fact { input, wanted } => {
                let name = self.name(*input)?;
                if *wanted {
                    name.to_string()
                } else {
                    format!("(1 - {name})")
                }
            }
            Expr::Text {
                input,
                values,
                member,
            } => {
                let name = self.name(*input)?;
                let tests: Vec<String> = values
                    .iter()
                    .map(|value| {
                        let digest = decimal(&field_digest(value));
                        self.component("IsEqual()", name, &digest)
                    })
                    .collect();
                // The values differ, so at most one of the tests is 1.
                let any = tests.join(" + ");
                if *member {
                    format!("({any})")
                } else {
                    format!("(1 - ({any}))")
                }
            }
            Expr::Contains { .. } => {
                return Err(ChainError::condition(
                    "Pattern",
                    "Circom",
                    "a circuit has no substring test",
                ));
            }
            Expr::Compare {
                left,
                operator,
                right,
            } => {
                let narrow = |sum: &Sum| sum.as_input().is_some() || sum.as_constant().is_some();
                let bits = if narrow(left) && narrow(right) {
                    64
                } else {
                    SUM_BITS
                };
                let (left, right) = (self.sum(left)?, self.sum(right)?);
                match operator {
                    ComparisonOp::Equal => self.component("IsEqual()", &left, &right),
                    ComparisonOp::NotEqual => {
                        let equal = self.component("IsEqual()", &left, &right);
                        format!("(1 - {equal})")
                    }
                    ComparisonOp::LessThan => {
                        self.component(&format!("LessThan({bits})"), &left, &right)
                    }
                    ComparisonOp::LessOrEqual => {
                        self.component(&format!("LessEqThan({bits})"), &left, &right)
                    }
                    ComparisonOp::GreaterThan => {
                        self.component(&format!("GreaterThan({bits})"), &left, &right)
                    }
                    ComparisonOp::GreaterOrEqual => {
                        self.component(&format!("GreaterEqThan({bits})"), &left, &right)
                    }
                }
            }
            Expr::Score {
                terms,
                threshold,
                reached,
            } => {
                let mut parts = Vec::new();
                for (weight, test) in terms {
                    parts.push(format!("{weight} * {}", self.test(test)?));
                }
                let template = if *reached {
                    "GreaterEqThan(64)"
                } else {
                    "LessThan(64)"
                };
                self.component(template, &parts.join(" + "), &threshold.to_string())
            }
            Expr::All(parts) => {
                let parts = parts
                    .iter()
                    .map(|part| self.test(part))
                    .collect::<ChainResult<_>>()?;
                self.product(parts)
            }
            Expr::Any(parts) => {
                // Not all of them fail.
                let parts = parts
                    .iter()
                    .map(|part| Ok(format!("(1 - {})", self.test(part)?)))
                    .collect::<ChainResult<_>>()?;
                let none = self.product(parts);
                format!("(1 - {none})")
            }
        })
    }

    /// Writes the constraints of `expr` with the result in a signal `name`.
    ///
    /// # Errors
    ///
    /// As [`Circuit::test`].
    pub(crate) fn define(&mut self, name: &str, expr: &Expr) -> ChainResult<()> {
        let value = self.test(expr)?;
        self.line(&format!("signal {name};"));
        self.line(&format!("{name} <== {value};"));
        Ok(())
    }

    /// `eligible`: the product of the named signals.
    pub(crate) fn conclude(&mut self, output: &str, signals: Vec<String>) {
        let product = self.product(signals);
        self.line(&format!("{output} <== {product};"));
    }

    fn sum(&self, sum: &Sum) -> ChainResult<String> {
        let mut parts = Vec::new();
        for (coefficient, input) in &sum.terms {
            let name = self.name(*input)?;
            parts.push(if *coefficient == 1 {
                name.to_string()
            } else {
                format!("{coefficient} * {name}")
            });
        }
        if sum.constant != 0 || parts.is_empty() {
            parts.push(sum.constant.to_string());
        }
        Ok(parts.join(" + "))
    }
}
