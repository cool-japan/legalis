//! Upgrades behind a proxy, and the way back, as tests for Foundry.

use super::parts;
use super::subject::{Subject, encoded};
use crate::functions::ChainResult;
use crate::types_19::ChainError;

pub(super) fn render(subject: &Subject, back: bool) -> ChainResult<String> {
    let name = &subject.name;
    let Some(upgradeable) = &subject.upgradeable else {
        return Err(ChainError::unsupported(format!(
            "upgrade tests of {name}: it has no function with the modifier initializer, so a proxy \
             cannot set it up"
        )));
    };
    let constructor = subject.constructor_arguments()?;
    let title = if back { "Rollback" } else { "Upgrade" };
    let test = format!("{name}{title}Test");
    let mut out = String::from(
        "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.22;\n\n\
         import {Test} from \"forge-std/Test.sol\";\n",
    );
    out.push_str(if upgradeable.by_itself {
        "import {ERC1967Proxy} from \"@openzeppelin/contracts/proxy/ERC1967/ERC1967Proxy.sol\";\n"
    } else {
        "import {ProxyAdmin} from \"@openzeppelin/contracts/proxy/transparent/ProxyAdmin.sol\";\n\
         import {\n    ITransparentUpgradeableProxy,\n    TransparentUpgradeableProxy\n} from \
         \"@openzeppelin/contracts/proxy/transparent/TransparentUpgradeableProxy.sol\";\n"
    });
    out.push_str(&format!(
        "import {{{name}}} from \"../src/{}.sol\";\n\n\
         // {title} tests for {name}, derived from its source.\n\
         // Run with: forge test --match-contract {test}\n{}\n\
         address constant OWNER = address(0xA11CE);\n\
         address constant STRANGER = address(0xBAD);\n\n\
         /// Stands for the next version. Replace it by yours to test that one.\n\
         contract {name}Next is {name}{} {{\n    uint256 public addedByNextVersion;\n\n    \
         function setAddedByNextVersion(uint256 value) external {{\n        \
         addedByNextVersion = value;\n    }}\n}}\n\n",
        subject.file,
        subject.left_out(),
        if constructor.is_empty() {
            String::new()
        } else {
            format!("({constructor})")
        }
    ));
    let first = encoded(&upgradeable.initializer.signature, upgradeable.arguments()?);
    let (proxy, upgrade) = if upgradeable.by_itself {
        (
            format!("new ERC1967Proxy(implementation, {first})"),
            "    vm.prank(caller);\n    (bool accepted, ) = address(target).call(\n        \
             abi.encodeWithSignature(\"upgradeToAndCall(address,bytes)\", implementation, \"\")\n    );\n    \
             return accepted;\n",
        )
    } else {
        (
            format!("new TransparentUpgradeableProxy(implementation, OWNER, {first})"),
            "    // The slot of the admin in ERC-1967\n    \
             bytes32 slot = bytes32(uint256(keccak256(\"eip1967.proxy.admin\")) - 1);\n    \
             ProxyAdmin admin = ProxyAdmin(address(uint160(uint256(vm.load(address(target), slot)))));\n    \
             vm.prank(caller);\n    try admin.upgradeAndCall(\n        \
             ITransparentUpgradeableProxy(address(target)), implementation, \"\"\n    ) {\n        \
             return true;\n    } catch {\n        return false;\n    }\n",
        )
    };
    let manager = if upgradeable.by_itself && subject.has_owner {
        "target.owner()"
    } else {
        "OWNER"
    };
    let owner = if subject.has_owner {
        "target.owner()"
    } else {
        "OWNER"
    };
    let mut body = format!(
        "{name} internal target;\naddress internal implementation;\n\n\
         function setUp() public {{\n    vm.startPrank(OWNER);\n    \
         implementation = address(new {name}({constructor}));\n    \
         target = {name}(payable(address({proxy})));\n    vm.stopPrank();\n}}\n\n\
         function _upgrade(address caller, address implementation) private returns (bool) {{\n{}}}\n\n",
        upgrade.replace("implementation", "next")
    )
    .replace(
        "_upgrade(address caller, address implementation)",
        "_upgrade(address caller, address next)",
    );
    // Calls with fixed values, once with each number.
    let act = |number: u8| -> String {
        subject
            .actions
            .iter()
            .filter(|c| !c.changes_owner && !c.signature.starts_with("upgradeTo"))
            .filter_map(|c| c.sample(number))
            .map(|data| format!("    _call({owner}, {data});\n"))
            .collect()
    };
    let views: Vec<String> = subject.views.iter().filter_map(|v| v.sample(42)).collect();
    let acts = !act(42).is_empty();
    if views.is_empty() {
        return Err(ChainError::GenerationError(format!(
            "{name} has nothing that an upgrade test can read"
        )));
    }
    if acts {
        body.push_str(&format!(
            "/// Calls every function that a test can give values to; some may refuse them\n\
             function _act() private {{\n{}}}\n\n",
            act(42)
        ));
    }
    body.push_str(&format!(
        "function _call(address caller, bytes memory data) private returns (bool accepted) {{\n    \
         vm.prank(caller);\n    (accepted, ) = address(target).call(data);\n}}\n\n\
         /// What the functions that only read return\n\
         function _state() private view returns (bytes memory state) {{\n{}}}\n\n\
         function _read(bytes memory data) private view returns (bytes memory) {{\n    \
         (bool accepted, bytes memory answer) = address(target).staticcall(data);\n    \
         return abi.encode(accepted, answer);\n}}\n\n",
        views
            .iter()
            .map(|data| format!("    state = abi.encode(state, _read({data}));\n"))
            .collect::<String>()
    ));
    let next = format!("address(new {name}Next())");
    // Without a function that changes something, the state is what the
    // initializer left.
    let act_and_note = if acts {
        "    bytes memory empty = _state();\n    _act();\n    \
         bytes memory state = _state();\n    \
         assertTrue(keccak256(state) != keccak256(empty), \"nothing to keep: add calls to _act\");\n"
    } else {
        "    bytes memory state = _state();\n"
    };
    if back {
        body.push_str(&format!(
            "/// The old version finds its state after an upgrade and the way back\n\
             function test_rollback_keepsTheState() public {{\n{act_and_note}    \
             assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    \
             {name}Next(payable(address(target))).setAddedByNextVersion(7);\n    \
             assertTrue(_upgrade({manager}, implementation), \"rollback\");\n    \
             assertEq(_state(), state, \"state after the rollback\");\n}}\n\n"
        ));
    }
    if back && acts {
        body.push_str(&format!(
            "/// What the next version wrote is there after the way back\n\
             function test_rollback_keepsLaterChanges() public {{\n    \
             bytes memory empty = _state();\n    \
             assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    _act();\n    \
             bytes memory state = _state();\n    \
             assertTrue(keccak256(state) != keccak256(empty), \"nothing to keep: add calls to _act\");\n    \
             assertTrue(_upgrade({manager}, implementation), \"rollback\");\n    \
             assertEq(_state(), state, \"state after the rollback\");\n}}\n\n\
             /// The old version still works: it takes other values\n\
             function test_rollback_leavesAWorkingContract() public {{\n{act_and_note}    \
             assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    \
             assertTrue(_upgrade({manager}, implementation), \"rollback\");\n{}    \
             assertTrue(keccak256(_state()) != keccak256(state), \"no call has an effect\");\n}}\n\n",
            act(43)
        ));
    }
    if !back {
        body.push_str(&format!(
            "/// The next version finds the state of this one, and its own variable is apart\n\
             function test_upgrade_keepsTheState() public {{\n{act_and_note}    \
             assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    \
             assertEq(_state(), state, \"state after the upgrade\");\n    \
             {name}Next upgraded = {name}Next(payable(address(target)));\n    \
             assertEq(upgraded.addedByNextVersion(), 0, \"the new variable is not empty\");\n    \
             upgraded.setAddedByNextVersion(7);\n    \
             assertEq(_state(), state, \"the new variable overwrites the state\");\n    \
             assertEq(upgraded.addedByNextVersion(), 7);\n}}\n\n"
        ));
    }
    body.push_str(&format!(
        "function test_strangersCannotUpgrade() public {{\n    \
         assertFalse(_upgrade(STRANGER, {next}), \"a stranger upgraded the contract\");\n    \
         assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    \
         assertFalse(_upgrade(STRANGER, implementation), \"a stranger went back\");\n}}\n\n\
         function test_initializerRunsOnce() public {{\n    \
         assertFalse(_call({owner}, {first}), \"initialized twice\");\n    \
         assertTrue(_upgrade({manager}, {next}), \"upgrade\");\n    \
         assertFalse(_call({owner}, {first}), \"initialized after the upgrade\");\n}}\n\n"
    ));
    if upgradeable.disabled {
        body.push_str(&format!(
            "/// Nobody can take over the contract behind the proxy\n\
             function test_implementationIsClosed() public {{\n    \
             (bool accepted, ) = implementation.call({first});\n    \
             assertFalse(accepted, \"the implementation can be initialized\");\n}}\n\n"
        ));
    }
    for call in &upgradeable.reinitializers {
        let Some(data) = call.sample(42) else {
            continue;
        };
        body.push_str(&format!(
            "/// {} runs once\nfunction test_{}_runsOnce() public {{\n{}    \
             assertTrue(_call({owner}, {data}), \"refused\");\n    \
             assertFalse(_call({owner}, {data}), \"ran twice\");\n}}\n\n",
            call.signature,
            call.label,
            if call.guarded {
                format!("    assertFalse(_call(STRANGER, {data}), \"a stranger ran it\");\n")
            } else {
                String::new()
            }
        ));
    }
    out.push_str(&format!(
        "contract {test} is Test {{\n{}}}\n",
        parts::indented(body.trim_end())
    ));
    Ok(out)
}
