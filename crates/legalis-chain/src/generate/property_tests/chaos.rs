//! Random sequences of calls by strangers for Foundry, with jumps of the time
//! and an account that calls back when it is paid.

use super::subject::{Call, Record, Subject, encoded};
use super::{foundry, parts};
use crate::functions::ChainResult;
use crate::types_19::ChainError;

/// The account that repeats its call out of a payment.
const REENTRANT: &str = r#"
/// A stranger that makes its call once more while it is paid
contract __NAME__Reentrant {
    address private immutable target;
    bytes private again;

    constructor(address contractUnderTest) {
        target = contractUnderTest;
    }

    function arm(bytes memory data) external {
        again = data;
    }

    receive() external payable {
        bytes memory data = again;
        if (data.length == 0) return;
        delete again;
        (bool accepted, ) = target.call(data);
        accepted;
    }
}
"#;

fn stranger(call: &Call) -> String {
    let arguments: Vec<String> = call
        .types
        .iter()
        .enumerate()
        .map(|(i, kind)| match kind.as_str() {
            "address" => format!("_account(uint160(a{i}))"),
            _ => format!("a{i}"),
        })
        .collect();
    let mut parameters = vec!["uint256 seed".to_string()];
    parameters.extend(Some(call.parameters()).filter(|p| !p.is_empty()));
    let mut option = "";
    let mut steps = String::from("address caller = stranger(seed);\n");
    if call.payable {
        parameters.push("uint256 value".to_string());
        steps.push_str("value = value % (caller.balance / 2 + 1);\n");
        option = "{value: value}";
    }
    steps.push_str(&format!(
        "bytes memory data = {};\n\
         if (caller == address(reentrant)) reentrant.arm(data);\n\
         vm.prank(caller);\n\
         (bool accepted, ) = address(target).call{option}(data);\n",
        encoded(&call.signature, &arguments)
    ));
    steps.push_str(&if call.guarded {
        format!(
            "if (accepted) _note(\"a stranger may call {}\");\n",
            call.signature
        )
    } else {
        "accepted;\n".to_string()
    });
    format!(
        "function stranger_{}({}) public {{\n{}}}\n\n",
        call.label,
        parameters.join(", "),
        parts::indented(&steps)
    )
}

/// # Errors
///
/// An error for a contract that promises nothing random calls could break.
pub(super) fn render(subject: &Subject) -> ChainResult<String> {
    let rule = subject.rule_by_chance();
    let effect = foundry::exclusive(subject);
    let guarded = subject.actions.iter().any(|call| call.guarded);
    if !guarded && rule.is_none() && effect.is_none() && !subject.sends_ether {
        return Err(ChainError::GenerationError(format!(
            "{} has no function that only its owner may call, no checkEligibility with a rule \
             that random facts can meet, and sends no ether: random calls have nothing to break",
            subject.name
        )));
    }
    let name = &subject.name;
    let mut out = foundry::head(
        subject,
        "Random sequences of calls",
        &format!("forge test --match-contract {name}ChaosTest"),
    );
    let left = subject.left_to_chance();
    if !left.is_empty() {
        out.push_str(&format!("{left}\n"));
    }
    out.push_str(parts::token(subject));
    out.push_str(REENTRANT.replace("__NAME__", name).trim_start());

    let mut handler = format!(
        "{name} internal immutable target;\n\
         {name}Reentrant internal immutable reentrant;\n\
         /// The first promise that a call has broken\n\
         string public broken;\n\
         /// All the ether that the strangers had at the start\n\
         uint256 public startCapital;\n"
    );
    if effect.is_some() {
        handler.push_str(
            "/// How often the owner applied the effect to each beneficiary\n\
             mapping(address => uint256) public applied;\n",
        );
    }
    handler.push_str(&format!(
        "\nconstructor({name} contractUnderTest) {{\n    target = contractUnderTest;\n    \
         reentrant = new {name}Reentrant(address(contractUnderTest));\n    \
         for (uint256 i = 0; i < 4; i++) vm.deal(stranger(i), 1000 ether);\n    \
         startCapital = capital();\n}}\n\n\
         /// Four strangers, one of them a contract that calls back\n\
         function stranger(uint256 seed) public view returns (address) {{\n    \
         return seed % 4 == 0 ? address(reentrant) : address(uint160(0xC0000 + seed % 4));\n}}\n\n\
         function beneficiary(uint256 seed) public pure returns (address) {{\n    \
         return address(uint160(0xBE0000 + seed % 4));\n}}\n\n\
         /// All the ether that the strangers have now\n\
         function capital() public view returns (uint256 sum) {{\n    \
         for (uint256 i = 0; i < 4; i++) sum += stranger(i).balance;\n}}\n\n\
         /// An address for a parameter: a stranger more often than not\n\
         function _account(uint256 seed) private view returns (address) {{\n    \
         return seed % 3 == 0 ? beneficiary(seed / 3) : stranger(seed / 3);\n}}\n\n\
         function _note(string memory found) private {{\n    \
         if (bytes(broken).length == 0) broken = found;\n}}\n\n\
         /// Time and blocks go on, by seconds or by years\n\
         function passTime(uint256 seconds_, uint256 blocks) public {{\n    \
         vm.warp(block.timestamp + (seconds_ % 2 == 0 ? seconds_ % 1 hours : seconds_ % 1000 days));\n    \
         vm.roll(block.number + blocks % 100000);\n}}\n\n"
    ));
    for call in &subject.actions {
        handler.push_str(&stranger(call));
    }
    if let Some(effect) = effect {
        let (value, option) = if effect.record == Record::PaidCoin {
            (
                "    uint256 payment = target.PAYMENT();\n    vm.deal(owner, payment);\n",
                "{value: payment}",
            )
        } else {
            ("", "")
        };
        handler.push_str(&format!(
            "function owner_applyEffect(uint256 seed) public {{\n    \
             address who = beneficiary(seed);\n    address owner = target.owner();\n{value}    \
             vm.prank(owner);\n    target.applyEffect{option}(who);\n    applied[who]++;\n}}\n\n"
        ));
    }
    if let Some(rule) = rule {
        let mut steps = String::new();
        if parts::varies(rule) {
            let f = if rule.facts.is_empty() { "" } else { "f, " };
            steps.push_str(&format!("_aim({f}seed);\n"));
        }
        steps.push_str(&parts::comparison(rule));
        steps.push_str(
            "if (accepted != wanted) _note(\"checkEligibility does not follow the rule\");\n",
        );
        handler.push_str(&format!(
            "/// Whatever was called before, checkEligibility accepts exactly the facts that meet the rule\n\
             function rule_checkEligibility({}) public {{\n{}}}\n\n{}\n{}",
            parts::fact_parameters(rule, "uint256 seed"),
            parts::indented(&steps),
            parts::expectation(rule),
            parts::aim(rule, "vm")
        ));
    }

    let mut body = format!(
        "{name}Chaos internal chaos;\n{}",
        foundry::deployment(subject)?
    );
    body.push_str(&format!(
        "    chaos = new {name}Chaos(target);\n    vm.deal(address(target), 100 ether);\n    \
         targetContract(address(chaos));\n}}\n\n\
         /// No stranger did what only the owner may do, and the rule stayed the same\n\
         function invariant_noPromiseIsBroken() public view {{\n    \
         assertEq(chaos.broken(), \"\");\n}}\n\n"
    ));
    if subject.sends_ether {
        body.push_str(
            "/// The strangers never have more ether than they started with. This also fails for a\n\
         /// contract that pays strangers on purpose.\n\
             function invariant_strangersGainNothing() public view {\n    \
             assertLe(chaos.capital(), chaos.startCapital(), \"strangers got ether of the contract\");\n}\n\n",
        );
    }
    body.push_str(&foundry::kept(subject, "chaos"));
    out.push_str(&format!(
        "\n/// Calls that Foundry puts together at random\ncontract {name}Chaos is Test {{\n{}}}\n\n\
         contract {name}ChaosTest is Test {{\n{}}}\n",
        parts::indented(handler.trim_end()),
        parts::indented(body.trim_end())
    ));
    Ok(out)
}
