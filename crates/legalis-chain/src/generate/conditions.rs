//! The translation of a single condition, for callers that assemble a
//! contract themselves.
//!
//! Each function writes the check with the inputs of [`crate::lowering`];
//! [`ContractGenerator::extract_parameters`] lists them. A condition without
//! a translation is a [`crate::ChainError::UnsupportedCondition`].

use legalis_core::{ComparisonOp, Condition};

use super::Checks;
use super::rust_family::guard;
use super::stack_family::{clarity_statement, func_statement, teal_statement};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::lowering::circom::Circuit;
use crate::lowering::dialect::{Language, fit_names, operator_symbol};
use crate::lowering::{InputKind, inputs_of, lower_condition};

fn checks(condition: &Condition, language: Language, target: &str) -> ChainResult<Checks> {
    Ok(Checks::new(language, lower_condition(condition, target)?))
}

impl ContractGenerator {
    /// `require` statements that pass exactly when the condition holds.
    pub fn condition_to_solidity(&self, condition: &Condition) -> ChainResult<String> {
        super::solidity::requires(&checks(condition, Language::Solidity, "Solidity")?)
    }

    /// The condition as one Solidity boolean expression, in parentheses.
    pub fn condition_to_solidity_expr(&self, condition: &Condition) -> ChainResult<String> {
        let checks = checks(condition, Language::Solidity, "Solidity")?;
        Ok(format!("({})", checks.expression()?))
    }

    /// The Solidity comparison operator.
    pub fn comparison_to_solidity(&self, op: ComparisonOp) -> &'static str {
        operator_symbol(op)
    }

    /// The parameters of the generated `checkEligibility` with their
    /// Solidity types, sorted by name. The current time is not a parameter:
    /// the contract reads the clock of its chain.
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::UnsupportedCondition`] that names a condition
    /// without a translation.
    pub fn extract_parameters(
        &self,
        conditions: &[Condition],
    ) -> ChainResult<Vec<(String, String)>> {
        for condition in conditions {
            lower_condition(condition, "Solidity")?;
        }
        let mut parameters = solidity_parameters(conditions);
        parameters.sort();
        Ok(parameters)
    }

    /// Statements that return `false` unless the condition holds.
    pub fn condition_to_rust(&self, condition: &Condition) -> ChainResult<String> {
        guard(&checks(condition, Language::Rust, "Rust")?, "false")
    }

    /// The comparison operator of the languages with C syntax.
    pub fn comparison_to_rust(&self, op: ComparisonOp) -> &'static str {
        operator_symbol(op)
    }

    /// `assert` statements that pass exactly when the condition holds.
    pub fn condition_to_vyper(&self, condition: &Condition) -> ChainResult<String> {
        super::vyper::asserts(&checks(condition, Language::Vyper, "Vyper")?)
    }

    /// The condition as one Vyper boolean expression, in parentheses.
    pub fn condition_to_vyper_expr(&self, condition: &Condition) -> ChainResult<String> {
        let checks = checks(condition, Language::Vyper, "Vyper")?;
        Ok(format!("({})", checks.expression()?))
    }

    /// `assert!` statements that pass exactly when the condition holds.
    pub fn condition_to_move(&self, condition: &Condition) -> ChainResult<String> {
        super::move_family::move_asserts(&checks(condition, Language::Move, "Move")?)
    }

    /// `assert` statements that pass exactly when the condition holds.
    pub fn condition_to_cairo(&self, condition: &Condition) -> ChainResult<String> {
        super::move_family::cairo_asserts(&checks(condition, Language::Cairo, "Cairo")?)
    }

    /// Statements that return an error unless the condition holds.
    pub fn condition_to_cosmwasm(&self, condition: &Condition) -> ChainResult<String> {
        super::rust_family::cosmwasm_guard(&checks(condition, Language::Rust, "CosmWasm")?)
    }

    /// `throw_unless` statements that pass exactly when the condition holds.
    pub fn condition_to_ton(&self, condition: &Condition) -> ChainResult<String> {
        checks(condition, Language::FunC, "TON")?.func()
    }

    /// Instructions that fail unless the condition holds. Application
    /// argument 0 is the age and 1 the income; the other inputs of the
    /// condition follow in order.
    pub fn condition_to_teal(&self, condition: &Condition) -> ChainResult<String> {
        let rule = lower_condition(condition, "TEAL")?.with_age_and_income();
        teal_statement(&Checks::new(Language::Teal, rule))
    }

    /// `require` statements that pass exactly when the condition holds.
    pub fn condition_to_sway(&self, condition: &Condition) -> ChainResult<String> {
        super::rust_family::sway_requires(&checks(condition, Language::Sway, "Sway")?)
    }

    /// The condition in words, on one line, safe in a comment.
    pub fn condition_to_sway_comment(&self, condition: &Condition) -> String {
        describe(condition)
    }

    /// `asserts!` forms that pass exactly when the condition holds.
    pub fn condition_to_clarity(&self, condition: &Condition) -> ChainResult<String> {
        clarity_statement(&checks(condition, Language::Clarity, "Clarity")?)
    }

    /// The condition in words, on one line, safe in a comment.
    pub fn condition_to_clarity_comment(&self, condition: &Condition) -> String {
        describe(condition)
    }

    /// `assert` statements that pass exactly when the condition holds.
    pub fn condition_to_noir(&self, condition: &Condition) -> ChainResult<String> {
        checks(condition, Language::Noir, "Noir")?
            .statements(|test, _| format!("    assert({test});\n"))
    }

    /// The condition in words, on one line, safe in a comment.
    pub fn condition_to_noir_comment(&self, condition: &Condition) -> String {
        describe(condition)
    }

    /// `assert` statements that pass exactly when the condition holds.
    pub fn condition_to_leo(&self, condition: &Condition) -> ChainResult<String> {
        let rule = fit_names(lower_condition(condition, "Leo")?)?;
        super::circuits::leo_asserts(&Checks::new(Language::Leo, rule))
    }

    /// The condition in words, on one line, safe in a comment.
    pub fn condition_to_leo_comment(&self, condition: &Condition) -> String {
        describe(condition)
    }

    /// Constraints that make the signal `condition_<idx>` 1 when the
    /// condition holds and 0 when it does not, provided the inputs are range
    /// checked as [`ContractGenerator::generate_circom`] does.
    pub fn condition_to_circom(&self, condition: &Condition, idx: usize) -> ChainResult<String> {
        let rule = lower_condition(condition, "Circom")?;
        let mut circuit = Circuit::new(&rule.inputs, &format!("c{idx}"));
        circuit.define(&format!("condition_{idx}"), &rule.expr())?;
        Ok(circuit.into_code())
    }

    /// The condition in words, on one line, safe in a comment.
    pub fn condition_to_circom_comment(&self, condition: &Condition) -> String {
        describe(condition)
    }
}

impl Checks {
    fn func(&self) -> ChainResult<String> {
        func_statement(self)
    }
}

fn solidity_parameters(conditions: &[Condition]) -> Vec<(String, String)> {
    inputs_of(conditions)
        .into_iter()
        .filter(|input| input.kind != InputKind::Time)
        .map(|input| {
            let kind = Language::Solidity.type_of(input.kind).to_string();
            (input.name, kind)
        })
        .collect()
}

fn describe(condition: &Condition) -> String {
    match condition {
        Condition::Age { operator, value } => {
            format!("Age {} {value}", operator_symbol(*operator))
        }
        Condition::Income { operator, value } => {
            format!("Income {} {value}", operator_symbol(*operator))
        }
        // `Display` of a condition is iterative or depth-limited by
        // `check_nesting` in the generators; here an overly deep one is named
        // without its content.
        deep if deep.check_nesting().is_err() => "condition nested too deeply".to_string(),
        Condition::And(left, right) => format!("{} AND {}", describe(left), describe(right)),
        other => comment(&other.to_string()),
    }
}
