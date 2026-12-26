//! Several intents that belong together.

use super::conditions::deadline;
use super::spec::{Limits, fee, noted, tests};
use super::{Template, refuse, text};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::{abi, bounded_text, compose, insert};
use crate::ident::{checked_name, comment, quoted};
use crate::types::{FailureHandling, IntentConditionType};
use crate::types_19::{
    ChainError, ExecutionOrder, GeneratedContract, IntentComposition, IntentCondition,
};

/// Most intents of a composition: all of them have to fit into a block.
const MAX_INTENTS: usize = 32;

/// The intents that each intent asks for: those that a precondition of type
/// `State` names with the value `completed`.
fn needs(composition: &IntentComposition) -> ChainResult<Vec<Vec<usize>>> {
    let states = |conditions: &[IntentCondition]| {
        conditions
            .iter()
            .filter(|c| c.condition_type == IntentConditionType::State)
            .cloned()
            .collect::<Vec<_>>()
    };
    composition
        .intents
        .iter()
        .enumerate()
        .map(|(at, intent)| {
            let mut found = Vec::new();
            for condition in states(&intent.preconditions) {
                let target = comment(&condition.target);
                if condition.operator.trim() != "=="
                    || !condition.value.trim().eq_ignore_ascii_case("completed")
                {
                    return Err(ChainError::unsupported(format!(
                        "the state condition on '{target}': a composition can only ask whether \
                         another of its intents is == completed"
                    )));
                }
                let other = composition
                    .intents
                    .iter()
                    .position(|i| i.id == condition.target);
                match other {
                    Some(other) if other == at => {
                        return refuse(format!("the intent {target} waits for itself"));
                    }
                    Some(other) if !found.contains(&other) => found.push(other),
                    Some(_) => {}
                    None => {
                        return refuse(format!(
                            "an intent waits for '{target}', which is not in the composition"
                        ));
                    }
                }
            }
            Ok(found)
        })
        .collect()
}

/// An order in which every intent comes after those it waits for (A. B.
/// Kahn, "Topological sorting of large networks", 1962), the first possible
/// one in the order of the configuration.
fn sorted(before: &[Vec<usize>]) -> Option<Vec<usize>> {
    let mut order = Vec::with_capacity(before.len());
    while order.len() < before.len() {
        let next = (0..before.len())
            .find(|i| !order.contains(i) && before[*i].iter().all(|b| order.contains(b)))?;
        order.push(next);
    }
    Some(order)
}

/// One branch per intent that has something to say: `lines` is indented for
/// it.
fn branches(vyper: bool, lines: impl Iterator<Item = (usize, String)>) -> String {
    lines
        .filter(|(_, lines)| !lines.is_empty())
        .map(|(index, lines)| {
            if vyper {
                format!("    if index == {index}:\n{lines}")
            } else {
                format!("        if (index == {index}) {{\n{lines}        }}\n")
            }
        })
        .collect()
}

fn source(composition: &IntentComposition, name: &str, vyper: bool) -> ChainResult<String> {
    checked_name("contract name", name)?;
    let intents = &composition.intents;
    let count = intents.len();
    if count == 0 || count > MAX_INTENTS {
        return refuse(format!(
            "a composition has 1 to {MAX_INTENTS} intents, not {count}"
        ));
    }
    for (at, intent) in intents.iter().enumerate() {
        if intents[..at].iter().any(|other| other.id == intent.id) {
            return refuse(format!("the intent {} is there twice", comment(&intent.id)));
        }
    }
    let failure = &composition.failure_handling;
    if composition.atomic && *failure != FailureHandling::RevertAll {
        return refuse(format!(
            "an atomic composition cannot go on after a failure ({failure:?})"
        ));
    }
    let needs = needs(composition)?;
    let ordered = composition.execution_order == ExecutionOrder::Sequential;
    if composition.execution_order == ExecutionOrder::Parallel
        && needs.iter().any(|list| !list.is_empty())
    {
        return refuse("intents that wait for each other cannot run in parallel");
    }
    let before: Vec<Vec<usize>> = needs
        .iter()
        .enumerate()
        .map(|(at, list)| {
            let previous = at.checked_sub(1).filter(|_| ordered);
            let mut list = list.clone();
            list.extend(previous.filter(|p| !list.contains(p)));
            list
        })
        .collect();
    let Some(order) = sorted(&before) else {
        return refuse("no order of the intents lets each come after those it waits for");
    };
    let limits = intents
        .iter()
        .map(|intent| Limits::of(intent, false))
        .collect::<ChainResult<Vec<_>>>()?;
    let mut notes = Vec::new();
    if composition.execution_order != ExecutionOrder::Parallel {
        let order: Vec<String> = order.iter().map(ToString::to_string).collect();
        notes.push(format!(
            "A possible order of the intents: {}",
            order.join(", ")
        ));
    }
    for (index, limits) in limits.iter().enumerate() {
        for note in &limits.notes {
            notes.push(format!("Intent {index}. {note}"));
        }
        for (limit, what) in [(&limits.gas, "MaxGasCost"), (&limits.output, "MinOutput")] {
            if let Some((value, false)) = limit {
                notes.push(format!(
                    "Intent {index}. Not strict, so not checked here: {what} {value}"
                ));
            }
        }
    }
    let strict = |limit: &Option<(num_bigint::BigUint, bool)>| {
        limit
            .as_ref()
            .filter(|(_, strict)| *strict)
            .map(|(value, _)| value.to_string())
    };
    let gas: Vec<Option<String>> = limits.iter().map(|l| strict(&l.gas)).collect();
    let output: Vec<Option<String>> = limits.iter().map(|l| strict(&l.output)).collect();
    let parts = [
        ("revert", *failure == FailureHandling::RevertAll),
        ("continue", *failure == FailureHandling::Continue),
        ("partial", *failure == FailureHandling::Partial),
        ("catches", *failure != FailureHandling::RevertAll),
        ("gas", gas.iter().any(Option::is_some)),
        ("output", output.iter().any(Option::is_some)),
    ];
    let template = Template {
        solidity: include_str!("composition.sol"),
        vyper: include_str!("composition.vy"),
    };
    let mask = |bits: &[usize]| -> String {
        bits.iter()
            .fold(0_u64, |mask, bit| mask | 1 << bit)
            .to_string()
    };
    let line = |text: String| {
        let end = if vyper { "" } else { ";" };
        let space = if vyper { 8 } else { 12 };
        format!("{}{text}{end}\n", " ".repeat(space))
    };
    let assigned = |name: &str, values: Vec<Option<String>>| {
        branches(
            vyper,
            values
                .into_iter()
                .map(|value| value.map_or_else(String::new, |v| line(format!("{name} = {v}"))))
                .enumerate(),
        )
    };
    let returned = |values: Vec<String>| {
        branches(
            vyper,
            values
                .into_iter()
                .map(|value| line(format!("return {value}")))
                .enumerate(),
        )
    };
    let masks = |lists: &[Vec<usize>]| -> Vec<Option<String>> {
        lists
            .iter()
            .map(|list| (!list.is_empty()).then(|| mask(list)))
            .collect()
    };
    let checked = |of: &dyn Fn(usize) -> Vec<IntentCondition>| -> ChainResult<String> {
        let lines = (0..count)
            .map(|index| tests(&of(index), vyper, if vyper { 8 } else { 12 }))
            .collect::<ChainResult<Vec<_>>>()?;
        Ok(branches(vyper, lines.into_iter().enumerate()))
    };
    let preconditions = checked(&|index| {
        let all = intents[index].preconditions.iter();
        all.filter(|c| c.condition_type != IntentConditionType::State)
            .cloned()
            .collect()
    })?;
    let postconditions = checked(&|index| intents[index].postconditions.clone())?;
    let named: Vec<usize> = (0..count)
        .filter(|index| !intents[*index].postconditions.is_empty())
        .collect();
    let limit = |what: &str, text: &str| {
        if vyper {
            bounded_text(what, text, 64)
        } else {
            Ok(quoted(text))
        }
    };
    let names = intents
        .iter()
        .map(|intent| Ok(format!("\"{}\"", limit("the id of an intent", &intent.id)?)))
        .collect::<ChainResult<_>>()?;
    let fees = intents
        .iter()
        .map(|intent| fee(intent).map(|fee| fee.to_string()))
        .collect::<ChainResult<_>>()?;
    let body = compose(
        &text(vyper, &template, include_str!("solver.sol"), &parts),
        &[("__SOLVER__", include_str!("solver.vy"))],
    );
    let truth = |value: bool| match (value, vyper) {
        (true, true) => "True",
        (false, true) => "False",
        (true, false) => "true",
        (false, false) => "false",
    };
    let returned_masks = branches(
        vyper,
        masks(&before)
            .into_iter()
            .map(|m| m.map_or_else(String::new, |m| line(format!("return {m}"))))
            .enumerate(),
    );
    // The compiler warns about parameters that nothing uses.
    let index = |lists: &[Vec<usize>]| {
        let used = lists.iter().any(|list| !list.is_empty());
        if used { " index" } else { "" }
    };
    Ok(insert(
        &body,
        &[
            ("__BEFORE_INDEX__", index(&before)),
            ("__NEEDS_INDEX__", index(&needs)),
            (
                "__ORDER__",
                match composition.execution_order {
                    ExecutionOrder::Sequential => "one after the other",
                    ExecutionOrder::Parallel => "any",
                    ExecutionOrder::DependencyBased => "each after those it waits for",
                },
            ),
            (
                "__FAILURE__",
                match failure {
                    FailureHandling::RevertAll => "When one fails, none is carried out.",
                    FailureHandling::Continue => {
                        "One that fails is given up, and the others go on."
                    }
                    FailureHandling::Partial => "One that fails can be tried again.",
                },
            ),
            ("__COUNT__", &count.to_string()),
            ("__ATOMIC__", truth(composition.atomic)),
            ("__HAS_POST__", &mask(&named)),
            ("__BEFORE__", &returned_masks),
            ("__NEEDS__", &assigned("needs", masks(&needs))),
            ("__PRECONDITIONS__", &preconditions),
            ("__POSTCONDITIONS__", &postconditions),
            (
                "__MAX_GAS__",
                &assigned(if vyper { "max_gas" } else { "maxGas" }, gas),
            ),
            (
                "__MIN_OUTPUT__",
                &assigned(if vyper { "min_output" } else { "minOutput" }, output),
            ),
            (
                "__DEADLINES__",
                &returned(intents.iter().map(deadline).collect()),
            ),
            ("__FEES__", &returned(fees)),
            ("__NAMES__", &returned(names)),
            (
                "__ID__",
                &limit("the id of the composition", &composition.id)?,
            ),
            ("__NOTES__", noted(vyper, &notes).as_str()),
            ("__NAME__", name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates a contract for several intents, in Solidity or Vyper. Each
    /// is carried out as in [`Self::generate_intent_spec_contract`], by a
    /// solver that the owner names in a step.
    ///
    /// An intent can wait for another one of the composition: with a
    /// precondition of type `State` whose `target` is the id of the other,
    /// whose operator is `==` and whose value is `completed`.
    ///
    /// The execution order says what else an intent waits for:
    ///
    /// * [`ExecutionOrder::Sequential`]: the intent before it.
    /// * [`ExecutionOrder::DependencyBased`]: nothing. The generator refuses
    ///   dependencies that form a circle.
    /// * [`ExecutionOrder::Parallel`]: nothing, and none may wait for another.
    ///   A chain runs one transaction after the other; parallel intents can
    ///   run in any order.
    ///
    /// The failure handling says how they are carried out:
    ///
    /// * [`FailureHandling::RevertAll`]: all in one transaction, or none.
    /// * [`FailureHandling::Continue`]: all in one transaction. One that fails
    ///   is given up, together with those that ask for its completion.
    /// * [`FailureHandling::Partial`]: in as many transactions as the owner
    ///   likes. One that fails stays open and can be tried again.
    ///
    /// Constraints that are not strict are comments here.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_intent_spec_contract`], and for no or more than 32
    /// intents, an id that is there twice, an intent that waits for itself or
    /// for one that is not there, a circle, parallel intents that wait for
    /// each other, and `atomic` together with another failure handling than
    /// `RevertAll`.
    pub fn generate_intent_composition(
        &self,
        composition: &IntentComposition,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("IntentComposition{}", to_pascal_case(&composition.id));
        let source = if self.intent_language("Intent compositions")? {
            self.generate_vyper_intent_composition(composition, &name)?
        } else {
            self.generate_solidity_intent_composition(composition, &name)?
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_intent_composition`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_intent_composition(
        &self,
        composition: &IntentComposition,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(composition, contract_name, false)
    }

    /// The Vyper source of [`Self::generate_intent_composition`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_intent_composition(
        &self,
        composition: &IntentComposition,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(composition, contract_name, true)
    }
}
