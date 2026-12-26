//! Evaluation of expressions.

use super::eval::{Evaluation, NoValue, Row};
use super::graph::{Graph, UNBOUND};
use super::value::{Number, equal};
use oxixml_model::{Literal, Term, vocab::xsd};
use oxixml_sparql_syntax::algebra::Expression;

pub(super) type Value = Result<Term, NoValue>;

pub(super) fn boolean(value: bool) -> Term {
    Literal::new_typed_literal(if value { "true" } else { "false" }, xsd::BOOLEAN).into()
}

/// The effective boolean value.
pub(super) fn effective(term: &Term) -> Result<bool, NoValue> {
    let Term::Literal(literal) = term else {
        return Err(NoValue::Error);
    };
    if literal.datatype() == xsd::BOOLEAN {
        // An ill-formed boolean is false (SPARQL 1.1, 17.2.2).
        return Ok(matches!(literal.value(), "true" | "1"));
    }
    if literal.datatype() == xsd::STRING {
        return Ok(!literal.value().is_empty());
    }
    Number::of(literal)
        .map(Number::is_true)
        .ok_or(NoValue::Error)
}

impl Evaluation<'_> {
    pub(super) fn truth(
        &self,
        expression: &Expression,
        row: &Row,
        graph: &Graph,
    ) -> Result<bool, NoValue> {
        effective(&self.expression(expression, row, graph)?)
    }

    pub(super) fn expression(&self, expression: &Expression, row: &Row, graph: &Graph) -> Value {
        match expression {
            Expression::NamedNode(node) => {
                self.budget.make(node.as_str().len())?;
                Ok(node.clone().into())
            }
            Expression::Literal(literal) => {
                self.budget.make(literal.value().len())?;
                Ok(literal.clone().into())
            }
            Expression::Variable(variable) => {
                let slot = self.slot(variable.as_str())?;
                self.value(row[slot])?.ok_or(NoValue::Error)
            }
            Expression::Bound(variable) => {
                let slot = self.slot(variable.as_str())?;
                Ok(boolean(row[slot] != UNBOUND))
            }
            // An error on one side does not matter when the other decides.
            Expression::Or(a, b) => self.either(a, b, true, row, graph),
            Expression::And(a, b) => self.either(a, b, false, row, graph),
            Expression::In(item, list) => self.member(item, list, row, graph),
            Expression::Exists(pattern) => {
                Ok(boolean(!self.pattern(pattern, graph, row)?.is_empty()))
            }
            Expression::If(condition, yes, no) => {
                let branch = if self.truth(condition, row, graph)? {
                    yes
                } else {
                    no
                };
                self.expression(branch, row, graph)
            }
            Expression::Coalesce(list) => {
                for item in list {
                    match self.expression(item, row, graph) {
                        Err(NoValue::Error) => {}
                        decided => return decided,
                    }
                }
                Err(NoValue::Error)
            }
            Expression::FunctionCall(name, arguments) => {
                let mut values = Vec::with_capacity(arguments.len());
                for argument in arguments {
                    values.push(self.expression(argument, row, graph)?);
                }
                self.call(name.as_str(), &values)
            }
        }
    }

    /// `a || b` when `decisive` is true, `a && b` when it is false.
    fn either(
        &self,
        a: &Expression,
        b: &Expression,
        decisive: bool,
        row: &Row,
        graph: &Graph,
    ) -> Value {
        let first = match self.truth(a, row, graph) {
            Ok(value) if value == decisive => return Ok(boolean(decisive)),
            Err(NoValue::Fatal(e)) => return Err(NoValue::Fatal(e)),
            other => other,
        };
        let second = self.truth(b, row, graph)?;
        if second == decisive {
            return Ok(boolean(decisive));
        }
        first.map(|_| boolean(!decisive))
    }

    fn member(&self, item: &Expression, list: &[Expression], row: &Row, graph: &Graph) -> Value {
        let item = self.expression(item, row, graph)?;
        let mut error = false;
        for other in list {
            let other = match self.expression(other, row, graph) {
                Ok(term) => term,
                Err(NoValue::Error) => {
                    error = true;
                    continue;
                }
                Err(fatal) => return Err(fatal),
            };
            match equal(&item, &other) {
                Some(true) => return Ok(boolean(true)),
                Some(false) => {}
                None => error = true,
            }
        }
        if error {
            Err(NoValue::Error)
        } else {
            Ok(boolean(false))
        }
    }
}
