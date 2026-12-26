//! Two versions of a contract side by side, as tests for Foundry: both get
//! the same calls and have to give the same answers.

use std::collections::BTreeSet;

use super::parts::{self, indented};
use super::subject::{Call, Record, Subject, Upgradeable, encoded};
use crate::functions::ChainResult;
use crate::types_19::ChainError;

/// Functions whose answer contains the address of the contract, so that no
/// two deployments give the same (EIP-712, EIP-5267).
const OF_ONE_ADDRESS: [&str; 2] = ["DOMAIN_SEPARATOR()", "eip712Domain()"];

/// The new version.
pub(super) struct NewVersion<'a> {
    pub(super) name: String,
    /// The file below `src` without its extension.
    pub(super) file: String,
    /// What its source says, when it was given.
    pub(super) subject: Option<&'a Subject>,
}

/// Comment lines on how the interfaces differ.
fn differences(old: &Subject, new: &Subject) -> String {
    let signatures = |s: &Subject| -> BTreeSet<String> {
        s.entries.iter().map(|e| e.signature.clone()).collect()
    };
    let (before, after) = (signatures(old), signatures(new));
    let mut out = String::new();
    // A base whose source is not here can still have it.
    let whole = new.bases_are_known;
    for signature in before.difference(&after).filter(|_| whole) {
        out.push_str(&format!(
            "// Missing in the new version, so that calls to it fail: {signature}\n"
        ));
    }
    for signature in after.difference(&before).filter(|_| old.bases_are_known) {
        out.push_str(&format!(
            "// Only in the new version, and not tested here: {signature}\n"
        ));
    }
    out
}

/// The functions that can change something. Initializers are among them: both
/// versions are set up already, and have to refuse a second time.
fn called(subject: &Subject) -> impl Iterator<Item = &Call> {
    let upgradeable = subject.upgradeable.iter();
    subject
        .actions
        .iter()
        .chain(upgradeable.flat_map(|u| std::iter::once(&u.initializer).chain(&u.reinitializers)))
}

fn is_comparable(call: &&Call) -> bool {
    !OF_ONE_ADDRESS.contains(&call.signature.as_str())
}

/// The arguments for a lookup from what a call was given: the first of the
/// same type, or the caller for an address.
fn arguments_for(lookup: &Call, given: &[(String, String)]) -> Option<Vec<String>> {
    let mut left: Vec<&(String, String)> = given.iter().collect();
    lookup
        .types
        .iter()
        .map(|kind| {
            if let Some(at) = left.iter().position(|(_, k)| k == kind) {
                Some(left.remove(at).0.clone())
            } else if kind == "address" {
                Some("caller".to_string())
            } else {
                None
            }
        })
        .collect()
}

/// `(name, type)` of the parameters of [`Call::parameters`].
fn given(call: &Call) -> Vec<(String, String)> {
    let names = (0..call.types.len()).map(|i| format!("a{i}"));
    names.zip(call.types.iter().cloned()).collect()
}

/// The account whose money is watched during a call.
fn watched(given: &[(String, String)]) -> &str {
    given
        .iter()
        .find(|(_, kind)| kind == "address")
        .map_or("caller", |(name, _)| name)
}

/// Statements that set `value`, for a call that takes ether.
fn value(subject: &Subject, call: &Call) -> &'static str {
    let pays = subject
        .effect
        .as_ref()
        .is_some_and(|e| e.record == Record::PaidCoin);
    if pays && call.signature == "applyEffect(address)" {
        "if (value % 2 == 0) value = oldVersion.PAYMENT();\n"
    } else {
        ""
    }
}

/// The parts that the tests and the random calls share.
fn pair(subject: &Subject, new: &NewVersion<'_>) -> ChainResult<String> {
    let token = parts::pays_token(subject);
    let mut body =
        String::from("OldVersion internal oldVersion;\nNewVersion internal newVersion;\n");
    if token {
        body.push_str("TestToken internal token;\n");
    }
    body.push_str(&format!(
        "\nfunction _deploy() internal {{\n    vm.startPrank(OWNER);\n    \
         oldVersion = {};\n    newVersion = {};\n    vm.stopPrank();\n",
        subject.creation_as("OldVersion")?,
        new.subject.unwrap_or(subject).creation_as("NewVersion")?
    ));
    if token {
        body.push_str(
            "    token = new TestToken(_owner());\n    _setUpToken(address(oldVersion));\n    \
             _setUpToken(address(newVersion));\n}\n\n\
             function _setUpToken(address version) private {\n    vm.startPrank(_owner());\n    \
             (bool accepted, ) = version.call(abi.encodeWithSignature(\"setPaymentToken(address)\", token));\n    \
             assertTrue(accepted, \"setPaymentToken\");\n    \
             token.approve(version, type(uint256).max);\n    vm.stopPrank();\n",
        );
    }
    body.push_str(&format!(
        "}}\n\nfunction _owner() internal view returns (address) {{\n    return {};\n}}\n\n",
        if subject.has_owner {
            "oldVersion.owner()"
        } else {
            "OWNER"
        }
    ));
    let (balance, note) = if token {
        (
            "who.balance + token.balanceOf(who)",
            "/// What an account has. Sums may wrap: only changes are compared.\n",
        )
    } else {
        ("who.balance", "")
    };
    let balance = if token {
        format!("    unchecked {{\n        return {balance};\n    }}\n")
    } else {
        format!("    return {balance};\n")
    };
    body.push_str(&format!(
        "/// Makes the same call to both versions and says what differs: whether they accept it,\n\
         /// the answer or the reason of the refusal, the events, and the money that `who` gets\n\
         function _call(address caller, address who, uint256 value, bytes memory data)\n    \
         internal\n    returns (string memory)\n{{\n    \
         (bool oldAccepts, bytes memory oldAnswer, uint256 oldChange, bytes32 oldEvents) =\n        \
         _callOne(address(oldVersion), caller, who, value, data);\n    \
         (bool newAccepts, bytes memory newAnswer, uint256 newChange, bytes32 newEvents) =\n        \
         _callOne(address(newVersion), caller, who, value, data);\n    \
         if (oldAccepts && !newAccepts) return \"only the old version accepts the call\";\n    \
         if (newAccepts && !oldAccepts) return \"only the new version accepts the call\";\n    \
         if (keccak256(oldAnswer) != keccak256(newAnswer)) {{\n        \
         return oldAccepts ? \"the answers differ\" : \"the reasons of the refusal differ\";\n    }}\n    \
         if (oldChange != newChange) return \"the payments differ\";\n    \
         if (oldEvents != newEvents) return \"the events differ\";\n    \
         if (keccak256(_state(address(oldVersion))) != keccak256(_state(address(newVersion)))) {{\n        \
         return \"the states differ\";\n    }}\n    return \"\";\n}}\n\n\
         function _callOne(address version, address caller, address who, uint256 value, bytes memory data)\n    \
         private\n    returns (bool accepted, bytes memory answer, uint256 change, bytes32 events)\n{{\n    \
         vm.deal(caller, value);\n    uint256 before = _money(who);\n    vm.recordLogs();\n    vm.prank(caller);\n    \
         (accepted, answer) = version.call{{value: value}}(data);\n    unchecked {{\n        \
         change = _money(who) - before;\n    }}\n    \
         Vm.Log[] memory logs = vm.getRecordedLogs();\n    \
         for (uint256 i = 0; i < logs.length; i++) {{\n        \
         // The versions have different addresses\n        \
         address from = logs[i].emitter == version ? address(0) : logs[i].emitter;\n        \
         events = keccak256(abi.encode(events, from, logs[i].topics, logs[i].data));\n    }}\n}}\n\n\
         {note}function _money(address who) private view returns (uint256) {{\n{balance}}}\n\n"
    ));
    let views: String = subject
        .views
        .iter()
        .filter(|v| v.types.is_empty())
        .filter(is_comparable)
        .map(|v| {
            format!(
                "    state = abi.encode(state, _read(version, {}));\n",
                v.data()
            )
        })
        .collect();
    let (version, change) = if views.is_empty() {
        ("address", "pure")
    } else {
        ("address version", "view")
    };
    body.push_str(&format!(
        "/// What the functions without parameters say that only read\n\
         function _state({version}) internal {change} returns (bytes memory state) {{\n{views}}}\n\n\
         function _read(address version, bytes memory data) internal view returns (bytes memory) {{\n    \
         (bool accepted, bytes memory answer) = version.staticcall(data);\n    \
         return abi.encode(accepted, answer);\n}}\n\n\
         function _saySame(bytes memory data) internal view returns (bool) {{\n    \
         return keccak256(_read(address(oldVersion), data)) == keccak256(_read(address(newVersion), data));\n}}\n"
    ));
    Ok(format!(
        "abstract contract {}Versions is Test {{\n{}}}\n\n",
        subject.name,
        indented(body.trim_end())
    ))
}

/// Checks after a call what the lookups say about its arguments.
fn lookups_after(
    subject: &Subject,
    given: &[(String, String)],
    check: impl Fn(&Call, &str) -> String,
) -> String {
    subject
        .lookups
        .iter()
        .filter_map(|lookup| {
            let arguments = arguments_for(lookup, given)?;
            Some(check(lookup, &encoded(&lookup.signature, &arguments)))
        })
        .collect()
}

fn asserted(lookup: &Call, data: &str) -> String {
    format!(
        "assertTrue(_saySame({data}), \"{} differs\");\n",
        lookup.signature
    )
}

/// `vm.assume` for every address: a call that names one version treats the
/// two differently.
fn apart(given: &[(String, String)]) -> String {
    given
        .iter()
        .filter(|(_, kind)| kind == "address")
        .map(|(name, _)| format!("_assumeApart({name});\n"))
        .collect()
}

/// Who may upgrade, and whether an implementation itself can be initialized.
fn upgrade_tests(upgradeable: &Upgradeable) -> ChainResult<String> {
    let mut out = String::new();
    if upgradeable.by_itself {
        out.push_str(
            "/// Both versions let the same callers upgrade them\n\
             function testFuzz_same_upgradeToAndCall(address caller, bool asOwner) public {\n    \
             if (asOwner) caller = _owner();\n    _assumeApart(caller);\n    \
             address next = address(new NewVersion());\n    \
             bytes memory data = abi.encodeWithSignature(\"upgradeToAndCall(address,bytes)\", next, \"\");\n    \
             assertEq(_call(caller, caller, 0, data), \"\");\n}\n\n",
        );
    }
    out.push_str(&format!(
        "/// The implementations behind the proxies are alike open or closed\n\
         function test_same_implementation() public {{\n    \
         bytes memory data = {};\n    \
         (bool oldAccepts, ) = address(new OldVersion()).call(data);\n    \
         (bool newAccepts, ) = address(new NewVersion()).call(data);\n    \
         assertEq(newAccepts, oldAccepts, \"only one implementation can be initialized\");\n}}\n\n",
        encoded(&upgradeable.initializer.signature, upgradeable.arguments()?)
    ));
    Ok(out)
}

fn fuzz_tests(subject: &Subject) -> ChainResult<String> {
    let mut body = String::from("function setUp() public {\n    _deploy();\n}\n\n");
    body.push_str(
        "function _assumeApart(address who) private view {\n    \
         vm.assume(who != address(oldVersion) && who != address(newVersion));\n}\n\n\
         function test_versionsStartAlike() public view {\n    \
         assertEq(_state(address(newVersion)), _state(address(oldVersion)), \"the states differ\");\n}\n\n",
    );
    if let Some(rule) = &subject.rule {
        // The facts are chosen as for a test of the rule, so that both
        // versions see its edges.
        let mut steps = String::new();
        if parts::varies(rule) {
            let f = if rule.facts.is_empty() { "" } else { "f, " };
            steps.push_str(&format!("_aim({f}seed);\n"));
        }
        let names: Vec<String> = rule.facts.iter().map(|(n, _)| format!("f.{n}")).collect();
        steps.push_str(&format!(
            "assertEq(_call(STRANGER, STRANGER, 0, {}), \"\");\n",
            encoded(&rule.call.signature, &names)
        ));
        let parameters = parts::fact_parameters(rule, "uint256 seed");
        let (kind, runs) = if parameters.is_empty() {
            ("", "")
        } else {
            ("Fuzz", "/// forge-config: default.fuzz.runs = 2000\n")
        };
        let blind = if rule.can_be_met_by_chance() {
            String::new()
        } else {
            format!(
                "// The source has only hashes of the texts for {}, which random facts never meet: the\n\
                 // test sees the refusals up to that condition. Pass the statute to see more.\n",
                rule.unknown_texts().join(", ")
            )
        };
        body.push_str(&format!(
            "{blind}/// Both versions decide alike on the same facts\n{runs}\
             function test{kind}_same_checkEligibility({parameters}) public {{\n{}}}\n\n{}\n",
            indented(&steps),
            parts::expectation(rule)
        ));
        body.push_str(&parts::aim(rule, "vm"));
    }
    let unruled = subject.check.iter().filter(|_| subject.rule.is_none());
    for call in called(subject).chain(unruled) {
        let given = given(call);
        let mut parameters = vec!["address caller".to_string(), "bool asOwner".to_string()];
        parameters.extend(Some(call.parameters()).filter(|p| !p.is_empty()));
        if call.payable {
            parameters.push("uint96 value".to_string());
        }
        let mut steps = String::from("if (asOwner) caller = _owner();\n_assumeApart(caller);\n");
        steps.push_str(&apart(&given));
        let ether = if call.payable {
            steps.push_str(
                &value(subject, call)
                    .replace("oldVersion.PAYMENT()", "uint96(oldVersion.PAYMENT())"),
            );
            "value"
        } else {
            "0"
        };
        steps.push_str(&format!(
            "assertEq(_call(caller, {}, {ether}, {}), \"\");\n",
            watched(&given),
            call.data()
        ));
        steps.push_str(&lookups_after(subject, &given, asserted));
        body.push_str(&format!(
            "/// {}\nfunction testFuzz_same_{}({}) public {{\n{}}}\n\n",
            call.signature,
            call.label,
            parameters.join(", "),
            indented(&steps)
        ));
    }
    if let Some(upgradeable) = &subject.upgradeable {
        body.push_str(&upgrade_tests(upgradeable)?);
    }
    Ok(format!(
        "contract {0}VersionsTest is {0}Versions {{\n{1}}}\n\n",
        subject.name,
        indented(body.trim_end())
    ))
}

fn random_calls(subject: &Subject) -> String {
    if called(subject).next().is_none() {
        return String::new();
    }
    let name = &subject.name;
    let mut body = String::from(
        "/// The first difference that a call has shown\nstring public difference;\n\n\
         constructor() {\n    _deploy();\n}\n\n\
         function _account(uint256 seed) private pure returns (address) {\n    \
         return address(uint160(0xBE0000 + seed % 4));\n}\n\n\
         function _note(string memory found) private {\n    \
         if (bytes(difference).length == 0) difference = found;\n}\n\n",
    );
    for call in called(subject) {
        let names: Vec<String> = call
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
        let mut steps =
            String::from("address caller = seed % 2 == 0 ? _owner() : _account(seed / 2);\n");
        let ether = if call.payable {
            parameters.push("uint256 value".to_string());
            steps.push_str("value = value % 1e24;\n");
            steps.push_str(value(subject, call));
            "value"
        } else {
            "0"
        };
        let given: Vec<(String, String)> = names
            .iter()
            .cloned()
            .zip(call.types.iter().cloned())
            .collect();
        let who = watched(&given);
        steps.push_str(&format!(
            "_note(_call(caller, {who}, {ether}, {}));\n",
            encoded(&call.signature, &names)
        ));
        steps.push_str(&lookups_after(subject, &given, |lookup, data| {
            format!(
                "if (!_saySame({data})) _note(\"{} differs\");\n",
                lookup.signature
            )
        }));
        body.push_str(&format!(
            "function same_{}({}) public {{\n{}}}\n\n",
            call.label,
            parameters.join(", "),
            indented(&steps)
        ));
    }
    format!(
        "/// Calls that Foundry puts together at random, each made to both versions\n\
         contract {name}SameCalls is {name}Versions {{\n{}}}\n\n\
         contract {name}VersionsInvariantTest is Test {{\n    {name}SameCalls internal calls;\n\n    \
         function setUp() public {{\n        calls = new {name}SameCalls();\n        \
         targetContract(address(calls));\n    }}\n\n    \
         /// No sequence of calls tells the versions apart\n    \
         function invariant_versionsStayAlike() public view {{\n        \
         assertEq(calls.difference(), \"\");\n    }}\n}}\n",
        indented(body.trim_end())
    )
}

pub(super) fn render(subject: &Subject, new: &NewVersion<'_>) -> ChainResult<String> {
    if called(subject).next().is_none()
        && subject.check.is_none()
        && !subject.views.iter().any(|v| is_comparable(&v))
    {
        return Err(ChainError::GenerationError(format!(
            "{} has no function that a test could call on two versions",
            subject.name
        )));
    }
    let contract = &subject.name;
    let mut out = format!(
        "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n\
         import {{Test, Vm}} from \"forge-std/Test.sol\";\n{}\
         import {{{} as OldVersion}} from \"../src/{}.sol\";\n\
         import {{{} as NewVersion}} from \"../src/{}.sol\";\n\n\
         // Both versions of {contract} get the same calls and have to behave alike: accept the same\n\
         // calls, give the same answers and reasons, write the same events, pay the same, and read the same\n\
         // afterwards.\n\
         // Run with: forge test --match-contract {contract}Versions\n",
        subject.creation_import(),
        subject.name,
        subject.file,
        new.name,
        new.file,
    );
    for skipped in &subject.skipped {
        out.push_str(&format!(
            "// Not called, because it takes a struct or a function: {skipped}\n"
        ));
    }
    for view in subject.views.iter().filter(|v| !is_comparable(v)) {
        out.push_str(&format!(
            "// Not compared, because it contains the address of the contract: {}\n",
            view.signature
        ));
    }
    if !subject.bases_are_known {
        out.push_str("// Functions of bases whose source was not given are not called.\n");
    }
    if let Some(new) = new.subject {
        out.push_str(&differences(subject, new));
    }
    out.push_str(
        "\naddress constant OWNER = address(0xA11CE);\naddress constant STRANGER = address(0xBAD);\n\n",
    );
    out.push_str(parts::token(subject));
    out.push_str(&pair(subject, new)?);
    out.push_str(&fuzz_tests(subject)?);
    out.push_str(&random_calls(subject));
    Ok(format!("{}\n", out.trim_end()))
}
