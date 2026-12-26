//! Fuzz and invariant tests for Foundry.

use super::parts;
use super::subject::{Call, Effect, Record, Rule, Subject};
use crate::functions::ChainResult;

/// The first lines of every test for Foundry and Halmos.
pub(super) fn head(subject: &Subject, what: &str, run: &str) -> String {
    format!(
        "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n\
         import {{Test}} from \"forge-std/Test.sol\";\n\
         {3}import {{{0}}} from \"../src/{1}.sol\";\n\n\
         // {what} for {0}, derived from its source.\n// Run with: {run}\n{2}\n\
         address constant OWNER = address(0xA11CE);\n\
         address constant STRANGER = address(0xBAD);\n\n",
        subject.name,
        subject.file,
        subject.left_out(),
        subject.creation_import()
    )
}

/// `target` and its deployment by `OWNER`.
pub(super) fn deployment(subject: &Subject) -> ChainResult<String> {
    let name = &subject.name;
    let mut out = format!("{name} internal target;\n");
    if subject.has_owner {
        out.push_str("address internal owner;\n");
    }
    if parts::pays_token(subject) {
        out.push_str("TestToken internal token;\n");
    }
    out.push_str(&format!(
        "\nfunction setUp() public {{\n    vm.startPrank(OWNER);\n    target = {};\n    \
         vm.stopPrank();\n",
        subject.creation()?
    ));
    if subject.has_owner {
        out.push_str("    owner = target.owner();\n");
    }
    if parts::pays_token(subject) {
        out.push_str(
            "    token = new TestToken(owner);\n    vm.startPrank(owner);\n    \
             target.setPaymentToken(address(token));\n    \
             token.approve(address(target), type(uint256).max);\n    vm.stopPrank();\n",
        );
    }
    Ok(out)
}

/// The body of a test that `caller` is refused.
pub(super) fn refused(call: &Call) -> String {
    let answer = match &call.refusal {
        Some(_) => "bytes memory answer",
        None => "",
    };
    let mut out = format!(
        "    vm.assume(caller != owner);\n    vm.prank(caller);\n    \
         (bool accepted, {answer}) = address(target).call(\n        {}\n    );\n    \
         assertFalse(accepted, \"only the owner may call {}\");\n",
        call.data(),
        call.signature
    );
    if let Some(text) = &call.refusal {
        out.push_str(&format!(
            "    assertTrue(_isRefusal(answer, {text}), \"refused for another reason\");\n"
        ));
    }
    out
}

fn with_parameters(first: &str, call: &Call) -> String {
    [first.to_string(), call.parameters()]
        .into_iter()
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(", ")
}

/// A test that the owner applies the effect to `who` and it is recorded.
pub(super) fn applies(effect: &Effect, prefix: &str, parameter: &str, assume: &str) -> String {
    let body = match effect.record {
        Record::Flag(record) => format!(
            "    vm.prank(owner);\n    target.applyEffect(who);\n    \
             assertTrue(target.{record}(who), \"not recorded\");\n"
        ),
        Record::PaidCoin => "    uint256 before = who.balance;\n    \
             vm.deal(owner, target.PAYMENT());\n    \
             uint256 payment = target.PAYMENT();\n    \
             vm.prank(owner);\n    target.applyEffect{value: payment}(who);\n    \
             assertEq(target.paid(who), payment, \"not recorded\");\n    \
             assertEq(who.balance, before + payment, \"not paid\");\n"
            .to_string(),
        Record::PaidToken => "    vm.prank(owner);\n    target.applyEffect(who);\n    \
             assertEq(target.paid(who), target.paymentAmount(), \"not recorded\");\n    \
             assertEq(token.balanceOf(who), target.paymentAmount(), \"not paid\");\n"
            .to_string(),
    };
    format!(
        "/// The owner applies the effect, and the contract records it\n\
         function {prefix}applyEffect_records({parameter}) public {{\n{assume}{body}}}\n\n"
    )
}

/// The test contracts under other names, each on a fork of a live chain.
pub(super) fn render_on_fork(subject: &Subject) -> ChainResult<String> {
    let setup = "    function setUp() public {\n";
    let fork = format!(
        "{setup}        vm.createSelectFork(vm.envString(\"FORK_RPC_URL\"), vm.envUint(\"FORK_BLOCK_NUMBER\"));\n"
    );
    let name = &subject.name;
    let mut out = render(subject)?
        .replace(setup, &fork)
        .replace(
            &format!("// Run with: forge test --match-contract {name}\n"),
            &format!(
                "// They run on the state of a live chain: that of the block FORK_BLOCK_NUMBER at the node\n\
                 // FORK_RPC_URL.\n// Run with: forge test --match-contract {name}Fork\n"
            ),
        );
    for kind in ["Test", "InvariantTest", "Handler"] {
        for (before, after) in [
            ("contract ", " is Test"),
            ("", " internal handler;"),
            ("new ", "("),
        ] {
            out = out.replace(
                &format!("{before}{name}{kind}{after}"),
                &format!("{before}{name}Fork{kind}{after}"),
            );
        }
    }
    Ok(out)
}

/// The test `name` that random facts, near the numbers of the rule, are
/// accepted as the rule says; and its helpers.
pub(super) fn rule_by_chance(rule: &Rule, name: &str) -> String {
    let mut steps = String::new();
    if parts::varies(rule) {
        let f = if rule.facts.is_empty() { "" } else { "f, " };
        steps.push_str(&format!("_aim({f}seed);\n"));
    }
    if rule.only_reads {
        steps.push_str("vm.record();\n");
    }
    steps.push_str(&parts::comparison(rule));
    steps.push_str("assertEq(accepted, wanted, \"checkEligibility does not follow the rule\");\n");
    if rule.only_reads {
        steps.push_str(
            "(, bytes32[] memory writes) = vm.accesses(address(target));\n\
             assertEq(writes.length, 0, \"checkEligibility writes to the storage\");\n",
        );
    }
    let parameters = parts::fact_parameters(rule, "uint256 seed");
    let runs = if parameters.is_empty() {
        ""
    } else {
        "/// forge-config: default.fuzz.runs = 2000\n"
    };
    let mut out = format!(
        "/// checkEligibility accepts exactly the facts that meet the rule\n{runs}\
         function {name}({parameters}) public {{\n{}}}\n\n{}\n",
        parts::indented(&steps),
        parts::expectation(rule)
    );
    out.push_str(&parts::aim(rule, "vm"));
    out
}

pub(super) fn render(subject: &Subject) -> ChainResult<String> {
    subject.require_property(subject.rule_by_chance())?;
    let name = &subject.name;
    let mut out = head(
        subject,
        "Fuzz and invariant tests",
        &format!("forge test --match-contract {name}"),
    );
    let left = subject.left_to_chance();
    if !left.is_empty() {
        out.push_str(&format!("{left}\n"));
    }
    out.push_str(parts::token(subject));
    let mut body = deployment(subject)?;
    body.push_str("}\n\n");
    for call in subject.guarded() {
        body.push_str(&format!(
            "/// Nobody but the owner can call {}\n\
             function testFuzz_onlyOwner_{}({}) public {{\n{}}}\n\n",
            call.signature,
            call.label,
            with_parameters("address caller", call),
            refused(call)
        ));
    }
    if let Some(effect) = &subject.effect {
        // Precompiled contracts and those of Foundry do not take payments.
        body.push_str(&applies(
            effect,
            "testFuzz_",
            "address who",
            "    vm.assume(who.code.length == 0 && uint160(who) > 0xffff);\n    \
             vm.assume(who != owner);\n",
        ));
    }
    if let Some(rule) = subject.rule_by_chance() {
        let name = if parts::varies(rule) {
            "testFuzz_checkEligibility_followsTheRule"
        } else {
            "test_checkEligibility_followsTheRule"
        };
        body.push_str(&rule_by_chance(rule, name));
    }
    body.push_str(parts::refusal_helper(subject));
    out.push_str(&format!(
        "contract {name}Test is Test {{\n{}}}\n",
        parts::indented(body.trim_end())
    ));
    out.push_str(&invariants(subject)?);
    Ok(out)
}

/// The effect whose record only the owner can change.
pub(super) fn exclusive(subject: &Subject) -> Option<&Effect> {
    subject
        .effect
        .as_ref()
        .filter(|e| e.other_writers.is_empty())
}

fn invariants(subject: &Subject) -> ChainResult<String> {
    let effect = exclusive(subject);
    if effect.is_none() && !subject.owner_is_fixed {
        return Ok(String::new());
    }
    let name = &subject.name;
    let mut handler = format!("{name} internal immutable target;\n");
    if effect.is_some() {
        handler.push_str(
            "/// How often the owner applied the effect to each beneficiary\n\
             mapping(address => uint256) public applied;\n",
        );
    }
    handler.push_str(&format!(
        "\nconstructor({name} contractUnderTest) {{\n    target = contractUnderTest;\n}}\n\n\
         function beneficiary(uint256 seed) public pure returns (address) {{\n    \
         return address(uint160(0xBE0000 + seed % 4));\n}}\n\n"
    ));
    for call in &subject.actions {
        // Addresses of beneficiaries, so that a gap shows in their records.
        let arguments: Vec<String> = call
            .types
            .iter()
            .enumerate()
            .map(|(i, kind)| match kind.as_str() {
                "address" => format!("beneficiary(uint160(a{i}))"),
                _ => format!("a{i}"),
            })
            .collect();
        handler.push_str(&format!(
            "function stranger_{}({}) public {{\n    vm.prank(STRANGER);\n    \
             (bool accepted, ) = address(target).call(\n        {}\n    );\n    accepted;\n}}\n\n",
            call.label,
            call.parameters(),
            super::subject::encoded(&call.signature, &arguments)
        ));
    }
    if let Some(effect) = effect {
        let value = if effect.record == Record::PaidCoin {
            "    uint256 payment = target.PAYMENT();\n    vm.deal(owner, payment);\n"
        } else {
            ""
        };
        let option = if value.is_empty() {
            ""
        } else {
            "{value: payment}"
        };
        handler.push_str(&format!(
            "function owner_applyEffect(uint256 seed) public {{\n    \
             address who = beneficiary(seed);\n    address owner = target.owner();\n{value}    \
             vm.prank(owner);\n    target.applyEffect{option}(who);\n    applied[who]++;\n}}\n\n"
        ));
    }
    let mut body = deployment(subject)?;
    body.push_str(&format!(
        "    handler = new {name}Handler(target);\n    targetContract(address(handler));\n}}\n\n"
    ));
    body.insert_str(0, &format!("{name}Handler internal handler;\n"));
    body.push_str(&kept(subject, "handler"));
    Ok(format!(
        "\n/// Calls that Foundry puts together at random\ncontract {name}Handler is Test {{\n{}}}\n\n\
         contract {name}InvariantTest is Test {{\n{}}}\n",
        parts::indented(handler.trim_end()),
        parts::indented(body.trim_end())
    ))
}

/// The invariants that the owner stays and that the record is the owner's, with
/// the variable of the contract that makes the calls.
pub(super) fn kept(subject: &Subject, handler: &str) -> String {
    let mut out = String::new();
    if subject.owner_is_fixed {
        out.push_str(
            "/// No call changes the owner\nfunction invariant_ownerStays() public view {\n    \
             assertEq(target.owner(), owner);\n}\n\n",
        );
    }
    if let Some(effect) = exclusive(subject) {
        let check = match effect.record {
            Record::Flag(record) => {
                format!("assertEq(target.{record}(who), {handler}.applied(who) > 0);")
            }
            Record::PaidCoin => {
                format!("assertEq(target.paid(who), {handler}.applied(who) * target.PAYMENT());")
            }
            Record::PaidToken => {
                format!(
                    "assertEq(target.paid(who), {handler}.applied(who) * target.paymentAmount());"
                )
            }
        };
        out.push_str(&format!(
            "/// The record holds what the owner applied, and nothing else\n\
             function invariant_recordIsOfTheOwner() public view {{\n    \
             for (uint256 i = 0; i < 4; i++) {{\n        address who = {handler}.beneficiary(i);\n        \
             {check}\n    }}\n}}\n"
        ));
    }
    out
}
