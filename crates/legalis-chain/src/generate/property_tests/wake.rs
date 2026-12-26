//! Tests in Python for Wake.

use super::examples::Example;
use super::subject::{Call, Record, Rule, Subject};
use super::suite::{cases, python_value, with_tests, without_cases};
use crate::functions::ChainResult;
use crate::types_19::ChainError;

/// A value for a parameter of the ABI type `kind`.
fn sample(kind: &str) -> Option<String> {
    if let Some(of) = kind.strip_suffix("[]") {
        return Some(format!("[{}]", sample(of)?));
    }
    Some(match kind {
        "address" => "chain.accounts[3].address".to_string(),
        "bool" => "True".to_string(),
        "string" => "\"sample\"".to_string(),
        "bytes" => "b\"\\x01\"".to_string(),
        _ if kind.ends_with(']') => return None,
        _ if kind.starts_with("uint") || kind.starts_with("int") => "1".to_string(),
        _ => {
            let length: usize = kind.strip_prefix("bytes")?.parse().ok()?;
            format!("b\"\\x01\" * {length}")
        }
    })
}

/// The call data, from its signature, the types and the values.
fn encoded(call: &Call, values: &str) -> String {
    let types: Vec<String> = call
        .types
        .iter()
        .map(|kind| format!("\"{kind}\""))
        .collect();
    format!(
        "Abi.encode_with_signature(\"{}\", [{}], [{values}])",
        call.signature,
        types.join(", ")
    )
}

/// The test that a stranger is refused, `None` for a function whose
/// parameters no value is known for.
fn refused(call: &Call) -> Option<String> {
    let values: Option<Vec<String>> = call.types.iter().map(|kind| sample(kind)).collect();
    // A text of Solidity in this form is one of Python too.
    let text = call.refusal.as_deref().filter(|text| text.starts_with('"'));
    let text = text.unwrap_or_default();
    Some(format!(
        "\n\n@chain.connect()\ndef test_only_the_owner_calls_{}():\n    \
         owner, stranger = chain.accounts[0], chain.accounts[1]\n    \
         contract = deploy(owner)\n    \
         data = {}\n    \
         with must_revert({text}):\n        contract.transact(data, from_=stranger)\n",
        call.label,
        encoded(call, &values?.join(", "))
    ))
}

/// The steps that ask `checkEligibility` for a case.
fn ask(rule: &Rule, case: &Example) -> String {
    let values: String = case
        .values
        .iter()
        .map(|value| format!("{}, ", python_value(value)))
        .collect();
    let time = case.time.as_ref().map(|time| {
        // A chain does not go back; a case in the past cannot run.
        format!(
            "    if chain.blocks[\"latest\"].timestamp >= {time}:\n        \
             pytest.skip(\"the case is in the past\")\n    chain.mine(lambda _: {time})\n"
        )
    });
    format!(
        "    contract = deploy(chain.accounts[0])\n{}    \
         data = {}\n",
        time.unwrap_or_default(),
        encoded(&rule.call, values.trim_end_matches(", "))
    )
}

/// # Errors
///
/// An unsupported error for a contract whose constructor or initializer takes
/// arguments, and an error when there is nothing to test.
pub(super) fn render(subject: &Subject) -> ChainResult<String> {
    if subject.upgradeable.is_some() || !matches!(subject.constructor_arguments(), Ok("")) {
        return Err(ChainError::unsupported(
            "a Wake suite for a contract with arguments for its constructor or initializer",
        ));
    }
    let rule = subject.rule.as_ref();
    subject.require_property(rule)?;
    let name = &subject.name;
    let cases = rule.and_then(|rule| Some((rule, cases(rule)?)));
    let timed = cases.as_ref().is_some_and(|(_, cases)| {
        cases.accepted.time.is_some() || cases.refused.iter().any(|(_, case)| case.time.is_some())
    });
    let mut out = format!(
        "# Tests for {name}, derived from its source.\n\
         # Needs: pip install eth-wake, and anvil from Foundry\n\
         # Expects the contract in contracts/{0}.sol and this file in tests/. Run with:\n\
         #   wake up pytypes\n#   wake test tests/test_{1}.py\n{2}{3}\
         from wake.testing import *\n\n\
         from pytypes.contracts.{4} import {name}\n\n\n\
         def deploy(owner):\n    return {name}.deploy(from_=owner)\n",
        subject.file,
        name.to_lowercase(),
        subject.left_out().replace("//", "#"),
        if timed { "import pytest\n" } else { "" },
        subject.file.replace('/', "."),
    );
    if subject.has_owner {
        out.push_str(
            "\n\n@chain.connect()\ndef test_belongs_to_who_deployed_it():\n    \
             owner = chain.accounts[0]\n    \
             data = Abi.encode_with_signature(\"owner()\", [], [])\n    \
             answer = deploy(owner).call(data)\n    \
             assert Abi.decode([\"address\"], answer)[0] == owner.address\n",
        );
    }
    let mut left = Vec::new();
    for call in subject.guarded() {
        match refused(call) {
            Some(test) => out.push_str(&test),
            None => left.push(call.signature.as_str()),
        }
    }
    if !left.is_empty() {
        out.push_str(&format!(
            "\n\n# Not tested, because of the types of their parameters: {}\n",
            left.join(", ")
        ));
    }
    match cases {
        Some((rule, cases)) => {
            out.push_str(&format!(
                "\n\n@chain.connect()\ndef test_accepts_facts_that_meet_every_condition():\n{}    \
                 assert Abi.decode([\"bool\"], contract.call(data))[0] is True\n",
                ask(rule, &cases.accepted)
            ));
            for (at, (condition, case)) in cases.refused.iter().enumerate() {
                out.push_str(&format!(
                    "\n\n@chain.connect()\ndef test_refuses_facts_that_miss_condition_{}():\n    \
                     # {condition}\n{}    \
                     with may_revert() as refusal:\n        \
                     answer = contract.call(data)\n    \
                     assert refusal.value is not None or Abi.decode([\"bool\"], answer)[0] is False\n",
                    at + 1,
                    ask(rule, case)
                ));
            }
        }
        None if subject.check.is_some() => {
            out.push_str(&format!("\n\n{}", without_cases(rule, "#")));
        }
        None => {}
    }
    if let Some(effect) = &subject.effect {
        let (payment, option, record) = match effect.record {
            Record::Flag(record) => ("", "", Some((record, "bool", "True"))),
            Record::PaidCoin => (
                "    [payment] = Abi.decode([\"uint256\"], contract.call(Abi.encode_with_signature(\"PAYMENT()\", [], [])))\n",
                ", value=payment",
                Some(("paid", "uint256", "payment")),
            ),
            Record::PaidToken => ("", "", None),
        };
        out.push_str(&match record {
            Some((record, kind, value)) => format!(
                "\n\n@chain.connect()\ndef test_records_the_effect():\n    \
                 owner, beneficiary = chain.accounts[0], chain.accounts[2]\n    \
                 contract = deploy(owner)\n{payment}    \
                 contract.transact(Abi.encode_with_signature(\"applyEffect(address)\", [\"address\"], [beneficiary.address]), from_=owner{option})\n    \
                 answer = contract.call(Abi.encode_with_signature(\"{record}(address)\", [\"address\"], [beneficiary.address]))\n    \
                 assert Abi.decode([\"{kind}\"], answer)[0] == {value}\n"
            ),
            None => "\n\n# Not tested: the payment, which needs a token contract. The suite for foundry has one.\n"
                .to_string(),
        });
    }
    with_tests(out, "\ndef test_")
}
