//! Input for provers: the SMTChecker of solc and the Certora Prover.

use super::PropertyTestOptions;
use super::subject::{Call, Record, Rule, Subject, in_memory};
use crate::functions::ChainResult;
use crate::ident::comment;
use crate::solidity::ast::{Expr, ExprKind, Mutability};
use crate::solidity::scope::Type;
use crate::types_19::GeneratedContract;

pub(super) fn smt_checker(contract: &GeneratedContract) -> ChainResult<String> {
    let subject = Subject::read(contract, &PropertyTestOptions::default())?;
    let name = &subject.name;
    let mut checks = String::new();
    // A derived contract needs the arguments of the constructor.
    if let Ok(arguments) = subject.constructor_arguments() {
        // The checker does not follow the assembly with which the upgradeable
        // contracts of OpenZeppelin find their storage, and would report a
        // stranger that there is not.
        let owned = subject
            .owner_from_inside
            .into_iter()
            .flat_map(|owner| subject.guarded().map(move |call| (owner, call)));
        for (owner, call) in owned.filter(|(_, c)| c.from_inside) {
            checks.push_str(&format!(
                "    function only_owner_{}({}) public{} {{\n        {}({});\n        \
                 assert(msg.sender == {});\n    }}\n\n",
                call.label,
                call.parameters(),
                if call.payable { " payable" } else { "" },
                call.signature.split('(').next().unwrap_or_default(),
                names(call),
                owner
            ));
        }
        if let Some(rule) = subject.rule.as_ref().filter(|r| r.call.from_inside) {
            let parameters: Vec<String> = rule
                .facts
                .iter()
                .map(|(name, kind)| format!("{} {name}", in_memory(kind)))
                .collect();
            let facts: Vec<&str> = rule.facts.iter().map(|(name, _)| name.as_str()).collect();
            checks.push_str(&format!(
                "    /// What checkEligibility accepts meets its rule\n    \
                 function eligibility({}) public {{\n        \
                 if (checkEligibility({})) assert({});\n    }}\n\n",
                parameters.join(", "),
                facts.join(", "),
                rule.condition(str::to_string)
            ));
        }
        if !checks.is_empty() {
            checks = format!(
                "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n\
                 import {{{name}}} from \"./{}.sol\";\n\n\
                 contract {name}Checks is {name}{} {{\n{}}}\n",
                subject.file,
                if arguments.is_empty() {
                    String::new()
                } else {
                    format!("({arguments})")
                },
                checks.trim_end_matches('\n').to_string() + "\n"
            );
        }
    }
    let file = &subject.file;
    let (checked_file, checked) = if checks.is_empty() {
        (file.clone(), name.clone())
    } else {
        (format!("{file}Checks"), format!("{name}Checks"))
    };
    let mut out = format!("# SMTChecker\n\nContract: {}\n\n", comment(&contract.name));
    if checks.is_empty() {
        out.push_str(
            "There are no assertions for this contract. Either its constructor needs arguments, or\n\
             the source has no rule and no owner check of its own that a derived contract could\n\
             assert; the checker does not follow those of OpenZeppelin's upgradeable contracts. The\n\
             compiler still looks for the targets below.\n\n",
        );
    } else {
        out.push_str(&format!(
            "## Assertions\n\nSave this as `src/{checked_file}.sol`:\n\n```solidity\n{checks}```\n\n"
        ));
    }
    let targets = ["assert", "divByZero", "popEmptyArray", "outOfBounds"];
    let list = |quote: char| {
        targets
            .iter()
            .map(|t| format!("{quote}{t}{quote}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str(&format!(
        "## solc\n\n```bash\nsolc --model-checker-engine chc --model-checker-targets {} \\\n     \
         --model-checker-contracts src/{checked_file}.sol:{checked} --model-checker-timeout 20000 \\\n     \
         --model-checker-show-proved-safe --model-checker-show-unproved src/{checked_file}.sol\n```\n\n\
         ## Foundry\n\n```toml\n[profile.default.model_checker]\n\
         contracts = {{ 'src/{checked_file}.sol' = ['{checked}'] }}\nengine = 'chc'\n\
         timeout = 20000\ntargets = [{}]\nshow_proved_safe = true\n```\n\n\
         ## Hardhat\n\n```javascript\nmodule.exports = {{\n  solidity: {{\n    settings: {{\n      \
         modelChecker: {{\n        contracts: {{ 'src/{checked_file}.sol': ['{checked}'] }},\n        \
         engine: 'chc',\n        timeout: 20000,\n        targets: [{}],\n        \
         showProvedSafe: true,\n      }},\n    }},\n  }},\n}};\n```\n\n\
         solc needs Z3 or another solver of Horn clauses on the machine; without one it warns and\n\
         proves nothing. What it proves it reports as `check is safe`.\n",
        targets.join(","),
        list('\''),
        list('\'')
    ));
    Ok(out)
}

fn names(call: &Call) -> String {
    (0..call.types.len())
        .map(|i| format!("a{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// A name that a specification of this file does not use itself.
fn cvl_name(name: &str) -> String {
    match name {
        "e" | "f" | "env" | "args" | "calldataarg" | "method" | "rule" | "invariant"
        | "methods" | "result" | "accepted" | "before" | "who" | "contractOwner" => {
            format!("{name}_")
        }
        name => name.to_string(),
    }
}

/// A condition of a rule in the specification language, `None` when it says
/// something that has no counterpart there. `exact` is cleared when the two can
/// differ: numbers have no bounds there, and a sum that overflows in the
/// contract, which then refuses, does not.
fn cvl(e: &Expr, rule: &Rule, exact: &mut bool) -> Option<String> {
    let inner = |e: &Expr, exact: &mut bool| {
        let text = cvl(e, rule, exact)?;
        Some(
            if matches!(
                e.bare().kind,
                ExprKind::Binary(..) | ExprKind::Conditional(..)
            ) {
                format!("({text})")
            } else {
                text
            },
        )
    };
    let e = e.bare();
    Some(match &e.kind {
        ExprKind::Name(name) if matches!(name.as_str(), "true" | "false") => name.clone(),
        ExprKind::Name(name) => {
            let (_, kind) = rule.facts.iter().find(|(fact, _)| fact == name)?;
            if kind != "bool" && kind != "address" && !kind.starts_with("uint") {
                return None;
            }
            cvl_name(name)
        }
        ExprKind::Number(digits, None) => digits.clone(),
        ExprKind::Member(of, member) if of.name() == Some("block") => format!("e.block.{member}"),
        ExprKind::Prefix(operator, of) if operator == "!" => format!("!{}", inner(of, exact)?),
        // `uint256(5)`: a number needs no type there.
        ExprKind::Call(of, arguments, _) => match (of.name(), arguments.as_slice()) {
            (Some(kind), [number]) if kind.starts_with("uint") => match &number.bare().kind {
                ExprKind::Number(digits, None) => digits.clone(),
                _ => return None,
            },
            _ => return None,
        },
        ExprKind::Conditional(test, yes, no) => format!(
            "{} ? {} : {}",
            inner(test, exact)?,
            inner(yes, exact)?,
            inner(no, exact)?
        ),
        ExprKind::Binary(first, rest) => {
            let mut out = inner(first, exact)?;
            for (operator, of) in rest {
                match operator.as_str() {
                    "<" | "<=" | ">" | ">=" | "==" | "!=" | "&&" | "||" => {}
                    "+" | "-" | "*" => *exact = false,
                    _ => return None,
                }
                out.push_str(&format!(" {operator} {}", inner(of, exact)?));
            }
            out
        }
        _ => return None,
    })
}

/// For each condition of a rule, whether [`certora`] states it.
pub(super) fn stated(rule: &Rule) -> Vec<bool> {
    rule.parts()
        .into_iter()
        .map(|e| cvl(e, rule, &mut true).is_some())
        .collect()
}

/// The rule of `checkEligibility` as far as the specification language can
/// say it.
fn eligibility(rule: &Rule) -> String {
    let parameters: Vec<String> = rule
        .facts
        .iter()
        .map(|(name, kind)| format!("{kind} {}", cvl_name(name)))
        .collect();
    let arguments: String = rule
        .facts
        .iter()
        .map(|(name, _)| format!(", {}", cvl_name(name)))
        .collect();
    let mut exact = true;
    let mut stated = Vec::new();
    let mut left_out = Vec::new();
    for (tree, text) in rule
        .parts()
        .into_iter()
        .zip(rule.conditions(str::to_string))
    {
        match cvl(tree, rule, &mut exact) {
            Some(condition) => stated.push(condition),
            None => left_out.push(text),
        }
    }
    let missing: String = left_out.iter().map(|c| format!("//   {c}\n")).collect();
    if stated.is_empty() {
        return format!(
            "// Not stated here: what checkEligibility asks for. This language has no counterpart of\n\
             {missing}// The tests for Foundry and Halmos cover it.\n\n"
        );
    }
    let (note, before, assertions) = if left_out.is_empty() && exact {
        let condition = match stated.as_slice() {
            [only] => only.clone(),
            all => all
                .iter()
                .map(|c| format!("({c})"))
                .collect::<Vec<_>>()
                .join(" && "),
        };
        (
            "// checkEligibility accepts exactly the facts that meet the rule\n".to_string(),
            "    require e.msg.value == 0;\n",
            format!("    assert accepted <=> ({condition});\n"),
        )
    } else {
        let mut note =
            "// checkEligibility accepts only facts that meet each of these conditions\n"
                .to_string();
        if !left_out.is_empty() {
            note.push_str(&format!(
                "// Not stated here, because this language has no counterpart of it:\n{missing}\
                 // The tests for Foundry and Halmos cover it.\n"
            ));
        }
        let assertions = stated
            .iter()
            .map(|c| format!("    assert accepted => ({c});\n"))
            .collect();
        (note, "", assertions)
    };
    format!(
        "{note}rule eligibilityFollowsTheRule({}) {{\n    env e;\n{before}\n    \
         bool result = checkEligibility@withrevert(e{arguments});\n    \
         bool accepted = !lastReverted && result;\n\n{assertions}}}\n\n",
        parameters.join(", ")
    )
}

/// What `applyEffect` records, and that nothing else does.
fn record(subject: &Subject, owner: &str) -> String {
    let Some(effect) = &subject.effect else {
        return String::new();
    };
    // A getter does not look at the environment; a function may.
    let read = |name: &str, argument: &str| {
        let is_function = subject.entries.iter().any(|entry| {
            entry.name == name && entry.function.is_some() && entry.mutability != Mutability::Pure
        });
        match (is_function, argument) {
            (true, "") => format!("{name}(e)"),
            (true, argument) => format!("{name}(e, {argument})"),
            (false, argument) => format!("{name}({argument})"),
        }
    };
    let (slot, kind, claim) = match effect.record {
        Record::Flag(name) => {
            let now = read(name, "who");
            (
                name,
                "bool",
                format!("    applyEffect(e, who);\n\n    assert {now};\n"),
            )
        }
        Record::PaidCoin | Record::PaidToken => {
            let payment = if effect.record == Record::PaidCoin {
                read("PAYMENT", "")
            } else {
                read("paymentAmount", "")
            };
            let paid = read("paid", "who");
            (
                "paid",
                "uint256",
                format!(
                    "    mathint before = {paid};\n    mathint payment = {payment};\n\n    \
                     applyEffect(e, who);\n\n    assert {paid} == before + payment;\n"
                ),
            )
        }
    };
    let mut out = String::new();
    if subject.rule.is_some() && !effect.asks_for_eligibility {
        out.push_str(
            "// applyEffect does not ask checkEligibility: the owner answers for whom the effect is\n\
             // applied to, and no rule here says that this account was eligible.\n\n",
        );
    }
    out.push_str(&format!(
        "// The owner applies the effect, and the contract records it\n\
         rule applyEffectRecords(address who) {{\n    env e;\n{claim}}}\n\n"
    ));
    if effect.other_writers.is_empty() {
        let now = read(slot, "who");
        out.push_str(&format!(
            "// Nobody but the owner changes a record\n\
             rule recordIsOfTheOwner(method f, address who) {{\n    env e;\n    \
             calldataarg args;\n    address contractOwner = {owner};\n    {kind} before = {now};\n\n    \
             f(e, args);\n\n    assert {now} != before => e.msg.sender == contractOwner;\n}}\n\n"
        ));
    }
    out
}

pub(super) fn certora(subject: &Subject) -> ChainResult<String> {
    subject.require_property(subject.rule.as_ref())?;
    let name = &subject.name;
    let mut methods = String::new();
    let mut owner_listed = false;
    for entry in &subject.entries {
        let list = |types: &[Type]| -> Option<String> {
            types
                .iter()
                .map(|t| t.abi().filter(|t| !t.contains('(')).map(|t| in_memory(&t)))
                .collect::<Option<Vec<_>>>()
                .map(|all| all.join(", "))
        };
        let (Some(parameters), Some(returns)) = (list(&entry.parameters), list(&entry.returns))
        else {
            continue;
        };
        owner_listed |= entry.signature == "owner()";
        // Getters and pure functions do not look at the environment.
        let free = entry.function.is_none() || entry.mutability == Mutability::Pure;
        methods.push_str(&format!(
            "    function {}({parameters}) external{}{};\n",
            entry.name,
            if returns.is_empty() {
                String::new()
            } else {
                format!(" returns ({returns})")
            },
            if free { " envfree" } else { "" }
        ));
    }
    if subject.has_owner && !owner_listed {
        methods.push_str("    function owner() external returns (address) envfree;\n");
    }
    if super::parts::pays_token(subject) {
        // Without this, two questions for the decimals of a token may have
        // different answers.
        methods.push_str("    function _.decimals() external => PER_CALLEE_CONSTANT;\n");
    }
    // An owner() that is written out may look at the environment.
    let owner_is_function = subject.entries.iter().any(|e| {
        e.signature == "owner()" && e.function.is_some() && e.mutability != Mutability::Pure
    });
    let owner = if owner_is_function {
        "owner(e)"
    } else {
        "owner()"
    };
    let mut rules = String::new();
    for call in subject.guarded() {
        let parameters = call.parameters().replace(" memory ", " ");
        let arguments = if call.types.is_empty() {
            "e".to_string()
        } else {
            format!("e, {}", names(call))
        };
        rules.push_str(&format!(
            "// Nobody but the owner can call {}\nrule onlyOwner_{}({parameters}) {{\n    env e;\n    \
             address contractOwner = {owner};\n\n    {}@withrevert({arguments});\n\n    \
             assert !lastReverted => e.msg.sender == contractOwner;\n}}\n\n",
            call.signature,
            call.label,
            call.signature.split('(').next().unwrap_or_default()
        ));
    }
    if subject.owner_is_fixed {
        rules.push_str(&format!(
            "// No call changes the owner\nrule ownerStays(method f) {{\n    env e;\n    \
             calldataarg args;\n    address before = {owner};\n\n    f(e, args);\n\n    \
             assert {owner} == before;\n}}\n\n"
        ));
        // One that is set up behind a proxy has no owner after its constructor.
        if !owner_is_function && subject.upgradeable.is_none() {
            rules.push_str(
                "// The contract has an owner from the start\n\
                 invariant ownerIsSomebody()\n    owner() != 0\n    {\n        \
                 preserved constructor() with (env e) {\n            \
                 require e.msg.sender != 0;\n        }\n    }\n\n",
            );
        }
    }
    rules.push_str(&record(subject, owner));
    if let Some(rule) = &subject.rule {
        rules.push_str(&eligibility(rule));
    }
    Ok(format!(
        "// Certora specification for {name}, derived from its source.\n\
         // Run with: certoraRun src/{}.sol:{name} --verify {name}:{name}.spec\n{}\n\
         methods {{\n{methods}}}\n\n{}",
        subject.file,
        subject.left_out(),
        rules.trim_end().to_string() + "\n"
    ))
}
