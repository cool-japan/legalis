//! Symbolic tests for Halmos and Kontrol.

use super::subject::{Record, Subject};
use super::{foundry, parts};
use crate::functions::ChainResult;

/// Who runs the tests. Both take tests for Foundry with symbolic parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tool {
    Halmos,
    /// Its proofs start with `test`, `check` or `prove`, and fail like Halmos
    /// on an assertion of Foundry.
    Kontrol,
}

pub(super) fn render(subject: &Subject, tool: Tool) -> ChainResult<String> {
    subject.require_property(subject.rule.as_ref())?;
    let name = &subject.name;
    let (prefix, suffix, run) = match tool {
        Tool::Halmos => (
            "check_",
            "SymbolicTest",
            format!(
                "halmos --function check_ --contract {name}SymbolicTest\n\
             // Where Foundry links tests dynamically, set dynamic_test_linking = false in\n\
             // foundry.toml: Halmos does not know its cheat code deployCode."
            ),
        ),
        Tool::Kontrol => (
            "prove_",
            "KontrolTest",
            format!("kontrol build && kontrol prove --match-test {name}KontrolTest.prove_"),
        ),
    };
    let mut out = foundry::head(subject, "Symbolic tests", &run);
    out.push_str(parts::token(subject));
    let mut body = foundry::deployment(subject)?;
    body.push_str("}\n\n");
    for call in subject.guarded() {
        let parameters: Vec<String> = ["address caller".to_string(), call.parameters()]
            .into_iter()
            .filter(|p| !p.is_empty())
            .collect();
        body.push_str(&format!(
            "/// Nobody but the owner can call {}\n\
             function {prefix}onlyOwner_{}({}) public {{\n{}}}\n\n",
            call.signature,
            call.label,
            parameters.join(", "),
            foundry::refused(call)
        ));
    }
    if let Some(effect) = &subject.effect {
        // A payment calls the beneficiary, whose code has to be known.
        body.push_str(&match effect.record {
            Record::Flag(_) => foundry::applies(
                effect,
                prefix,
                "address who",
                "    vm.assume(who != address(0));\n",
            ),
            Record::PaidCoin | Record::PaidToken => {
                foundry::applies(effect, prefix, "", "    address who = address(0xBE0000);\n")
            }
        });
    }
    if let Some(rule) = &subject.rule {
        let mut steps = String::new();
        if rule.uses_block() {
            steps.push_str("vm.warp(time);\n");
        }
        steps.push_str(&parts::comparison(rule));
        steps.push_str(
            "assertEq(accepted, wanted, \"checkEligibility does not follow the rule\");\n",
        );
        body.push_str(&format!(
            "/// checkEligibility accepts exactly the facts that meet the rule\n\
             function {prefix}checkEligibility_followsTheRule({}) public {{\n{}}}\n\n{}\n",
            parts::fact_parameters(
                rule,
                if rule.uses_block() {
                    "uint256 time"
                } else {
                    ""
                }
            ),
            parts::indented(&steps),
            parts::expectation(rule)
        ));
    }
    body.push_str(parts::refusal_helper(subject));
    out.push_str(&format!(
        "contract {name}{suffix} is Test {{\n{}}}\n",
        parts::indented(body.trim_end())
    ));
    Ok(out)
}
