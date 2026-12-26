//! Properties for Echidna.

use super::parts;
use super::subject::{Record, Subject};
use crate::functions::ChainResult;

pub(super) fn render(subject: &Subject) -> ChainResult<String> {
    subject.require_property(subject.rule_by_chance())?;
    let name = &subject.name;
    let mut state = format!("{name} internal target;\n");
    // The contract that deploys is the owner.
    let mut setup = format!("target = {};\n", subject.creation()?);
    let mut actions = String::new();
    let mut properties = String::new();
    let mut property = |note: &str, name: &str, body: &str| {
        properties.push_str(&format!(
            "/// {note}\nfunction echidna_{name}() public view returns (bool) {{\n{}}}\n\n",
            parts::indented(body)
        ));
    };
    let guarded: Vec<_> = subject.guarded().collect();
    let strangers = !subject.actions.is_empty();
    if subject.has_owner {
        setup.push_str(
            "require(target.owner() == address(this), \"this contract has to own the target\");\n",
        );
    }
    if subject.owner_is_fixed {
        property(
            "No call changes the owner",
            "owner_stays",
            "return target.owner() == address(this);",
        );
    }
    if strangers {
        state.push_str("Stranger internal stranger = new Stranger();\n");
    }
    for call in &subject.actions {
        let arguments: Vec<String> = call
            .types
            .iter()
            .enumerate()
            .map(|(i, kind)| match kind.as_str() {
                "address" => format!("_beneficiary(uint160(a{i}))"),
                _ => format!("a{i}"),
            })
            .collect();
        let data = super::subject::encoded(&call.signature, &arguments);
        let (answer, verdict) = match (&call.refusal, call.guarded) {
            (Some(text), _) => (
                "bytes memory answer",
                format!("accepted || !_isRefusal(answer, {text})"),
            ),
            (None, true) => ("", "accepted".to_string()),
            (None, false) => ("", String::new()),
        };
        let note = if verdict.is_empty() {
            "    accepted;\n".to_string()
        } else {
            format!("    if ({verdict}) {}Open = true;\n", call.label)
        };
        actions.push_str(&format!(
            "function stranger_{}({}) public {{\n    \
             (bool accepted, {answer}) = stranger.tryCall(\n        address(target),\n        {data}\n    \
             );\n{note}}}\n\n",
            call.label,
            call.parameters()
        ));
    }
    for call in &guarded {
        state.push_str(&format!("bool internal {}Open;\n", call.label));
        property(
            &format!("Nobody but the owner can call {}", call.signature),
            &format!("only_owner_{}", call.label),
            &format!("return !{}Open;", call.label),
        );
    }
    let mut hevm = Vec::new();
    if let Some(effect) = &subject.effect {
        state.push_str(
            "mapping(address => uint256) internal applied;\nbool internal effectFailed;\n",
        );
        let (prepare, option, unpaid) = match effect.record {
            Record::Flag(_) => ("", "", ""),
            Record::PaidCoin => {
                hevm.push("function deal(address who, uint256 amount) external;");
                (
                    "    uint256 payment = target.PAYMENT();\n    HEVM.deal(address(this), payment);\n    uint256 before = who.balance;\n",
                    "{value: payment}",
                    " || who.balance != before + payment",
                )
            }
            Record::PaidToken => {
                state.push_str("TestToken internal token;\n");
                setup.push_str(
                    "token = new TestToken(address(this));\n\
                     target.setPaymentToken(address(token));\n\
                     token.approve(address(target), type(uint256).max);\n",
                );
                (
                    "    uint256 payment = target.paymentAmount();\n    \
                     uint256 before = token.balanceOf(who);\n",
                    "",
                    " || token.balanceOf(who) != before + payment",
                )
            }
        };
        let record = match effect.record {
            Record::Flag(record) => format!("target.{record}(who) == (applied[who] > 0)"),
            Record::PaidCoin => "target.paid(who) == applied[who] * target.PAYMENT()".to_string(),
            Record::PaidToken => {
                "target.paid(who) == applied[who] * target.paymentAmount()".to_string()
            }
        };
        actions.push_str(&format!(
            "function owner_applyEffect(uint256 seed) public {{\n    \
             address who = _beneficiary(seed);\n{prepare}    \
             try target.applyEffect{option}(who) {{\n        applied[who]++;\n        \
             if (!({record}){unpaid}) effectFailed = true;\n    }} catch {{\n        effectFailed = true;\n    }}\n}}\n\n"
        ));
        property(
            "The owner applies the effect, and the contract records it",
            "effect_is_recorded",
            "return !effectFailed;",
        );
        if effect.other_writers.is_empty() {
            property(
                "The record holds what the owner applied, and nothing else",
                "record_is_of_the_owner",
                &format!(
                    "for (uint256 i = 0; i < 4; i++) {{\n    address who = _beneficiary(i);\n    \
                     if (!({record})) return false;\n}}\nreturn true;"
                ),
            );
        }
    }
    let takes_address = subject
        .actions
        .iter()
        .any(|c| c.types.iter().any(|t| t == "address"));
    let mut helpers = String::new();
    if takes_address || subject.effect.is_some() {
        helpers.push_str(
            "function _beneficiary(uint256 seed) private pure returns (address) {\n    \
             return address(uint160(0xBE0000 + seed % 4));\n}\n\n",
        );
    }
    if let Some(rule) = subject.rule_by_chance() {
        state.push_str("bool internal ruleBroken;\n");
        let mut steps = String::new();
        if parts::varies(rule) {
            let f = if rule.facts.is_empty() { "" } else { "f, " };
            steps.push_str(&format!("_aim({f}seed);\n"));
        }
        if rule.uses_block() {
            hevm.push("function warp(uint256 time) external;");
        }
        steps.push_str(&parts::comparison(rule));
        steps.push_str("if (accepted != wanted) ruleBroken = true;\n");
        actions.push_str(&format!(
            "function anybody_checkEligibility({}) public {{\n{}}}\n\n",
            parts::fact_parameters(rule, "uint256 seed"),
            parts::indented(&steps)
        ));
        property(
            "checkEligibility accepts exactly the facts that meet the rule",
            "eligibility_follows_the_rule",
            "return !ruleBroken;",
        );
        helpers.push_str(&parts::expectation(rule));
        helpers.push('\n');
        helpers.push_str(&parts::aim(rule, "HEVM"));
    }
    helpers.push_str(parts::refusal_helper(subject));
    let mut out = format!(
        "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n\
         {}import {{{name}}} from \"../src/{}.sol\";\n\n\
         // Properties for {name}, derived from its source.\n\
         // Run with: echidna . --contract {name}Echidna --config echidna.yaml\n\
         // and this echidna.yaml:\n//\n//   testMode: property\n//   testLimit: 100000\n{}\n",
        subject.creation_import(),
        subject.file,
        subject.left_out() + &subject.left_to_chance()
    );
    out.push_str(parts::token(subject));
    if !hevm.is_empty() {
        out.push_str(&format!(
            "interface Hevm {{\n    {}\n}}\n\n",
            hevm.join("\n    ")
        ));
        state.insert_str(
            0,
            "Hevm internal constant HEVM = Hevm(address(uint160(uint256(keccak256(\"hevm cheat code\")))));\n",
        );
    }
    if strangers {
        out.push_str(
            "contract Stranger {\n    \
             function tryCall(address to, bytes memory data) external returns (bool, bytes memory) {\n        \
             return to.call(data);\n    }\n}\n\n",
        );
    }
    // Arguments may name OWNER.
    if setup.contains("OWNER") {
        state.push_str("address internal OWNER = address(this);\n");
    }
    out.push_str(&format!(
        "contract {name}Echidna {{\n{}\n    constructor() {{\n{}    }}\n\n{}}}\n",
        parts::indented(&state),
        parts::indented(&parts::indented(&setup)),
        parts::indented(format!("{actions}{properties}{helpers}").trim_end())
    ));
    Ok(out)
}
