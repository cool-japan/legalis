//! What the generated tests say. The reviewed files under
//! `tests/golden/property_tests` are the ones that Foundry, Halmos and
//! Echidna ran.

use std::collections::BTreeSet;

use super::*;
use crate::generate::tests::golden::{effects, statutes};
use crate::solidity::ast::{Expr, ExprKind, walk_expressions};
use crate::solidity::interface::interface;
use crate::solidity::scope::Sources;
use crate::{FormalVerificationConfig, TargetPlatform, TestSuiteConfig};

fn contract(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

fn generator() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

const KINDS: [PropertyTestKind; 7] = [
    PropertyTestKind::Foundry,
    PropertyTestKind::Halmos,
    PropertyTestKind::Echidna,
    PropertyTestKind::Upgrade,
    PropertyTestKind::Rollback,
    PropertyTestKind::Kontrol,
    PropertyTestKind::Chaos,
];

/// An implementation that upgrades itself, with several kinds of state.
const UUPS: &str = r#"// SPDX-License-Identifier: Apache-2.0
pragma solidity ^0.8.22;

import {OwnableUpgradeable} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";
import {UUPSUpgradeable} from "@openzeppelin/contracts/proxy/utils/UUPSUpgradeable.sol";

contract Register is OwnableUpgradeable, UUPSUpgradeable {
    string public title;
    mapping(address => uint256) public entries;
    uint256[] public list;

    constructor() {
        _disableInitializers();
    }

    function initialize(address first, string memory name) external initializer {
        __Ownable_init(first);
        title = name;
    }

    function enter(uint256 amount) external {
        entries[msg.sender] += amount;
        list.push(amount);
    }

    function rename(string calldata name) external onlyOwner {
        title = name;
    }

    function set(address who, uint256 amount) external onlyOwner {
        entries[who] = amount;
    }

    function count() external view returns (uint256) {
        return list.length;
    }

    function _authorizeUpgrade(address) internal override onlyOwner {}
}
"#;

fn uups() -> (GeneratedContract, PropertyTestOptions<'static>) {
    (
        contract("Register", UUPS),
        PropertyTestOptions::default()
            .with_initializer_arguments(vec!["OWNER".to_string(), "string(\"first\")".to_string()]),
    )
}

/// `(file, source)` of the reviewed tests: `<contract>.<kind>`.
pub(crate) fn samples() -> Vec<(String, String)> {
    let g = generator();
    let mut out = Vec::new();
    let mut add = |c: &GeneratedContract, options: &PropertyTestOptions<'_>, with: &str| {
        for kind in KINDS {
            match g.generate_property_tests(c, kind, options) {
                Ok(test) => out.push((format!("{}{with}.{kind:?}.txt", c.name), test)),
                Err(e) => assert!(e.is_unsupported(), "{} {kind:?}: {e}", c.name),
            }
        }
        let subject = Subject::read(c, options).unwrap();
        if let Ok(fork) = foundry::render_on_fork(&subject) {
            out.push((format!("{}{with}.Fork.txt", c.name), fork));
        }
        let versions = g.generate_version_comparison_tests(c, options, c, options);
        out.push((format!("{}{with}.Versions.txt", c.name), versions.unwrap()));
        let every = FormalVerificationConfig {
            certora: true,
            scribble: true,
            slither: true,
            invariants: true,
        };
        for (file, text) in g
            .generate_formal_verification_with(c, &every, options)
            .unwrap()
        {
            let kind = match file.as_str() {
                "invariants.md" => "Invariants",
                file if file.ends_with("_scribble.sol") => "Scribble",
                file if file.ends_with(".spec") && !with.is_empty() => "Certora",
                _ => continue,
            };
            out.push((format!("{}{with}.{kind}.txt", c.name), text));
        }
        if with.is_empty() {
            out.push((format!("{}.source.txt", c.name), c.source.clone()));
            let smt = g.generate_smt_checker_integration(c).unwrap();
            out.push((format!("{}.SmtChecker.txt", c.name), smt));
            match g.generate_wake_tests(c) {
                Ok(test) => out.push((format!("{}.wake.py.txt", c.name), test)),
                Err(e) => assert!(e.is_unsupported(), "{} wake: {e}", c.name),
            }
            let spec = g.generate_certora_spec_template(c).unwrap();
            out.push((format!("{}.Certora.txt", c.name), spec));
        }
    };
    for statute in statutes().iter().chain(&effects("ETH")) {
        let c = g.generate(statute).unwrap();
        add(&c, &PropertyTestOptions::default(), "");
        if !statute.preconditions.is_empty() {
            let options = PropertyTestOptions::default().with_statute(statute);
            add(&c, &options, "WithStatute");
        }
    }
    let c = g.generate_initializer_pattern("Vault").unwrap();
    add(&c, &PropertyTestOptions::default(), "");
    let (c, options) = uups();
    add(&c, &options, "");
    out
}

fn source_of<'a>(samples: &'a [(String, String)], name: &str) -> &'a str {
    let wanted = format!("{name}.source.txt");
    &samples.iter().find(|(f, _)| *f == wanted).unwrap().1
}

/// `(name, number of arguments)` of the calls to the contract under test.
fn calls(test: &str) -> BTreeSet<(String, usize)> {
    let given = contract("Tests", test);
    let sources = Sources::read([&given], "a test").expect(test);
    let mut out = BTreeSet::new();
    let mut look = |e: &Expr| {
        let ExprKind::Call(of, arguments, _) = &e.kind else {
            return;
        };
        let of = match &of.kind {
            ExprKind::Options(of, _) => of,
            _ => of,
        };
        let ExprKind::Member(on, method) = &of.kind else {
            return;
        };
        if matches!(on.name(), Some("target" | "oldVersion" | "newVersion")) {
            out.insert((method.clone(), arguments.len()));
        }
        if method == "encodeWithSignature"
            && let ExprKind::Text(parts) = &arguments[0].kind
        {
            let signature = parts[0].trim_matches('"');
            let (name, types) = signature.trim_end_matches(')').split_once('(').unwrap();
            let count = types.split(',').filter(|t| !t.is_empty()).count();
            assert_eq!(count, arguments.len() - 1, "{signature}");
            if signature != "Error(string)" {
                out.insert((signature.to_string(), count));
            }
            assert!(!name.is_empty());
        }
    };
    for id in sources.ids() {
        let name = &sources.contract(id).name;
        if matches!(name.as_str(), "TestToken" | "Stranger" | "Hevm") {
            continue;
        }
        for function in &sources.contract(id).members.functions {
            walk_expressions(function.body.as_deref().unwrap_or_default(), &mut look);
        }
    }
    out
}

#[test]
fn every_called_function_is_in_the_contract() {
    let samples = samples();
    let mut checked = 0;
    for (file, test) in &samples {
        let (name, kind) = file.trim_end_matches(".txt").split_once('.').unwrap();
        if matches!(
            kind,
            "source" | "SmtChecker" | "Certora" | "Scribble" | "Invariants" | "wake.py"
        ) {
            continue;
        }
        let name = name.trim_end_matches("WithStatute");
        let given = contract(name, source_of(&samples, name));
        let sources = Sources::read([&given], "a test").unwrap();
        let known = interface(&sources, sources.main(0).unwrap()).unwrap();
        // From the bases of OpenZeppelin, and the call of an address.
        let inherited = [
            "owner",
            "owner()",
            "upgradeToAndCall(address,bytes)",
            "call",
        ];
        for (called, arguments) in calls(test) {
            checked += 1;
            let found = known.entries.iter().any(|e| {
                (e.name == called || e.signature == called) && e.parameters.len() == arguments
            });
            assert!(
                found || inherited.contains(&called.as_str()),
                "{file} calls {called} with {arguments} arguments"
            );
        }
    }
    assert!(checked > 60, "only {checked} calls were found");
}

#[test]
fn chaos_counts_the_ether_of_a_contract_that_sends_some() {
    let chaos = |body: &str| {
        generator().generate_chaos_tests(&contract("Bank", &format!("contract Bank {{ {body} }}")))
    };
    let gains = "invariant_strangersGainNothing";
    for sends in [
        "function f() external { (bool ok, ) = msg.sender.call{value: 1}(\"\"); require(ok); }",
        "function f(address payable to) external { to.transfer(1); }",
        "function f(address payable to) external { selfdestruct(to); }",
        "function f(address to) external { assembly { pop(call(gas(), to, 1, 0, 0, 0, 0)) } }",
    ] {
        assert!(chaos(sends).unwrap().contains(gains), "{sends}");
    }
    let guarded = "address public owner; uint256 x; function f() external { require(msg.sender == owner); x++; }";
    let test = chaos(guarded).unwrap();
    assert!(
        !test.contains(gains) && test.contains("a stranger may call f()"),
        "{test}"
    );
}

#[test]
fn a_contract_without_properties_gets_no_tests() {
    let plain = contract(
        "Case",
        "contract Case { uint256 public x; function f() public { x = 1; } }",
    );
    for kind in KINDS {
        assert!(
            generator()
                .generate_property_tests(&plain, kind, &PropertyTestOptions::default())
                .is_err(),
            "{kind:?}"
        );
    }
    assert!(generator().generate_certora_spec_template(&plain).is_err());
    // No proxy can set up a contract with a constructor.
    let fixed = generator().generate(&statutes()[0]).unwrap();
    assert!(
        generator()
            .generate_upgrade_simulation_tests(&fixed)
            .is_err_and(|e| e.is_unsupported())
    );
    // One that only keeps its owner can still be upgraded.
    let bare = generator().generate_uups_proxy("Ledger").unwrap();
    for kind in [PropertyTestKind::Upgrade, PropertyTestKind::Rollback] {
        let test = generator()
            .generate_property_tests(&bare, kind, &PropertyTestOptions::default())
            .unwrap();
        assert!(test.contains("test_strangersCannotUpgrade"), "{test}");
        assert!(!test.contains("_act()"), "{test}");
    }
    let interface = contract("Case", "interface Case { function owner() external; }");
    assert!(generator().generate_halmos_tests(&interface).is_err());
}

#[test]
fn arguments_are_asked_for_and_checked() {
    let source = "contract Case { address public owner; uint256 public x; constructor(uint256 a, address b) { x = a; owner = b; }
        function set(uint256 a) public { require(owner == msg.sender); x = a; } }";
    let case = contract("Case", source);
    let with = |arguments: &[&str]| {
        generator().generate_property_tests(
            &case,
            PropertyTestKind::Foundry,
            &PropertyTestOptions::default()
                .with_constructor_arguments(arguments.iter().map(ToString::to_string).collect()),
        )
    };
    assert!(with(&[]).is_err_and(|e| e.is_not_configured()));
    assert!(with(&["1"]).is_err());
    assert!(with(&["1", "OWNER); selfdestruct(OWNER"]).is_err());
    let test = with(&["1", "OWNER"]).unwrap();
    assert!(test.contains("target = new Case(1, OWNER);"), "{test}");
    assert!(test.contains("testFuzz_onlyOwner_set(address caller, uint256 a0)"));
    // The refusal has no text to compare with.
    assert!(!test.contains("_isRefusal"));
    // No function changes the owner; one that does is noticed.
    assert!(test.contains("invariant_ownerStays"));
    let changing = contract(
        "Case",
        &source.replace(
            "x = a; } }",
            "_give(msg.sender); } function _give(address to) internal { owner = to; } }",
        ),
    );
    let test = generator()
        .generate_property_tests(
            &changing,
            PropertyTestKind::Foundry,
            &PropertyTestOptions::default()
                .with_constructor_arguments(vec!["1".into(), "OWNER".into()]),
        )
        .unwrap();
    assert!(!test.contains("invariant_ownerStays"), "{test}");
    let (register, _) = uups();
    assert!(
        generator()
            .generate_upgrade_simulation_tests(&register)
            .is_err_and(|e| e.is_not_configured())
    );
}

#[test]
fn the_rule_comes_from_the_statute_or_the_source() {
    let statute = &statutes()[0];
    let good = generator().generate(statute).unwrap();
    // A contract that lets minors pass.
    let wrong = contract(&good.name, &good.source.replace("age >= 18", "age >= 17"));
    let of = |c: &GeneratedContract, options: PropertyTestOptions<'_>| {
        generator()
            .generate_property_tests(c, PropertyTestKind::Foundry, &options)
            .unwrap()
    };
    let from_source = of(&wrong, PropertyTestOptions::default());
    // Random facts never meet the hash of "tenant", so a test would only see
    // refusals, whatever the rule.
    assert!(from_source.contains("// Not tested: checkEligibility. The source has only hashes"));
    assert!(!from_source.contains("followsTheRule"));
    let echidna = generator().generate_echidna_tests(&wrong).unwrap();
    assert!(echidna.contains("// Not tested: checkEligibility. The source has only hashes"));
    assert!(!echidna.contains("follows_the_rule"));
    // Halmos solves for the hash.
    let halmos = generator().generate_halmos_tests(&wrong).unwrap();
    assert!(halmos.contains("/// The rule of the source of the contract"));
    assert!(halmos.contains("f.age >= 17"));
    // A text that must not be given is no obstacle.
    let second = generator().generate(&statutes()[1]).unwrap();
    let test = of(&second, PropertyTestOptions::default());
    assert!(
        test.contains("followsTheRule") && test.contains("only hashes"),
        "{test}"
    );
    let from_statute = of(&wrong, PropertyTestOptions::default().with_statute(statute));
    assert!(from_statute.contains("/// The rule of the statute"));
    assert!(from_statute.contains("f.age >= 18") && !from_statute.contains("f.age >= 17"));
    assert!(from_statute.contains("f.attr_status = \"tenant\";"));
    // Another statute has other facts.
    let other = &statutes()[1];
    assert!(
        generator()
            .generate_property_tests(
                &good,
                PropertyTestKind::Foundry,
                &PropertyTestOptions::default().with_statute(other)
            )
            .is_err()
    );
    // A rule that reads the state is not guessed.
    let stateful = contract(
        "Case",
        "contract Case { address public owner = msg.sender; uint256 limit; function set(uint256 a) public { require(msg.sender == owner, \"no\"); limit = a; }
         function checkEligibility(uint256 age) public view returns (bool) { require(age > limit); return true; } }",
    );
    let test = of(&stateful, PropertyTestOptions::default());
    assert!(test.contains("// Not tested: checkEligibility"), "{test}");
    assert!(!test.contains("expected("));
}

#[test]
fn an_open_way_into_the_record_is_named() {
    let c = generator().generate(&statutes()[0]).unwrap();
    let end = c.source.trim_end().strip_suffix('}').unwrap();
    let open = contract(
        &c.name,
        &format!(
            "{end} function claim() public {{ _set(); }} function _set() private {{ eligible[msg.sender] = true; }} }}"
        ),
    );
    let test = generator().generate_foundry_invariant_tests(&open).unwrap();
    assert!(test.contains("// Anybody may call claim()"), "{test}");
    assert!(!test.contains("invariant_recordIsOfTheOwner"));
}

#[test]
fn versions_are_compared_by_name_and_file() {
    let g = generator();
    let old = contract(
        "Box",
        "contract Box { uint256 public value; function set(uint256 v) external { value = v; }\n\
         function drop() external {} }",
    );
    let new = contract(
        "Box",
        "contract Box { uint256 public value; function set(uint256 v) external { value = v; }\n\
         function add() external {} }",
    );
    let options = PropertyTestOptions::default();
    let test = g
        .generate_version_comparison_tests(&old, &options, &new, &options)
        .unwrap();
    for part in [
        "import {Box as OldVersion} from \"../src/Box.sol\";",
        "import {Box as NewVersion} from \"../src/v2/Box.sol\";",
        "calls to it fail: drop()",
        "Only in the new version, and not tested here: add()",
        "function testFuzz_same_set(",
        "function testFuzz_same_drop(",
        "invariant_versionsStayAlike",
        "vm.getRecordedLogs()",
    ] {
        assert!(test.contains(part), "{part}\n{test}");
    }
    let short = g.generate_comparative_tests(&old).unwrap();
    assert!(short.contains("import {BoxV2 as NewVersion} from \"../src/BoxV2.sol\";"));

    let empty = contract("Box", "contract Box {}");
    assert!(g.generate_comparative_tests(&empty).is_err());
}

/// Every contract that deploys does it after the fork is chosen, and none has
/// the name of a contract of the other tests.
#[test]
fn every_test_on_a_fork_runs_on_the_fork() {
    let all = samples();
    let forks: Vec<_> = all
        .iter()
        .filter_map(|(file, test)| Some((file.strip_suffix(".Fork.txt")?, test)))
        .collect();
    let plain = all.iter().filter(|(f, _)| f.ends_with(".Foundry.txt"));
    assert_eq!(forks.len(), plain.count());
    for (name, fork) in forks {
        let source = [contract("Test", fork)];
        let sources = Sources::read(&source, "a test").unwrap();
        let mut set_up = 0;
        for id in sources.ids() {
            let of = &sources.contract(id).name;
            let ours = ["Test", "InvariantTest", "Handler"]
                .iter()
                .any(|kind| of.ends_with(&format!("Fork{kind}")));
            assert!(ours || of == "TestToken", "{name}: {of}");
        }
        for body in fork.split("function setUp() public {\n").skip(1) {
            set_up += 1;
            let first = body.lines().next().unwrap().trim();
            assert!(first.starts_with("vm.createSelectFork("), "{name}: {first}");
        }
        assert!(set_up > 0, "{name}");
        assert_eq!(set_up, fork.matches("setUp()").count(), "{name}");
        let tests = fork.matches(" is Test {").count();
        assert_eq!(
            set_up,
            tests - fork.matches("Handler is Test {").count(),
            "{name}"
        );
    }
}

#[test]
fn guides_name_what_the_contract_has() {
    let g = generator();
    let source =
        "contract Box { uint256 public value; function set(uint256 v) external { value = v; }
        function read() external view returns (uint256) { return value; } }";
    let text = g.generate_mutation_tests(&contract("Box", source)).unwrap();
    let json = text.split("```json\n").nth(1).unwrap();
    let json: serde_json::Value = serde_json::from_str(json.split("```").next().unwrap()).unwrap();
    assert_eq!(json["filename"], "src/Box.sol");
    assert_eq!(json["functions"], serde_json::json!(["set"]));
    assert!(
        g.generate_mutation_tests(&contract("Box", "contract Box {}"))
            .is_err()
    );

    let vault = g.generate_initializer_pattern("Vault").unwrap();
    let text = g.generate_coverage_guided_fuzzing(&vault).unwrap();
    assert!(text.contains(&g.generate_echidna_tests(&vault).unwrap()));
    let json = text.split("```json\n").nth(1).unwrap();
    let json: serde_json::Value = serde_json::from_str(json.split("```").next().unwrap()).unwrap();
    assert_eq!(json["fuzzing"]["targetContracts"][0], "VaultEchidna");
}

/// Every configuration of [`FormalVerificationConfig`], and what is refused.
#[test]
fn specifications_come_from_the_contract() {
    let g = generator();
    let statute = &statutes()[0];
    let good = g.generate(statute).unwrap();
    let config = |bits: u8| FormalVerificationConfig {
        certora: bits & 1 != 0,
        scribble: bits & 2 != 0,
        slither: bits & 4 != 0,
        invariants: bits & 8 != 0,
    };
    for bits in 0..16 {
        let files = g
            .generate_formal_verification(&good, &config(bits))
            .unwrap();
        assert_eq!(files.len(), bits.count_ones() as usize);
        for (name, text) in &files {
            match name.as_str() {
                // What the list says is checked by a file is said by it.
                "invariants.md" => {
                    assert_eq!(text.contains("HousingSupport.spec"), bits & 1 != 0);
                    assert_eq!(text.contains("HousingSupport_scribble.sol"), bits & 2 != 0);
                }
                "slither.config.json" => {
                    let json: serde_json::Value = serde_json::from_str(text).unwrap();
                    assert_eq!(json["exclude_high"], false);
                }
                "HousingSupport.spec" => {
                    assert!(text.contains("assert accepted => (age >= 18);"), "{text}");
                    // The language cannot compare texts, and says so.
                    assert!(text.contains("//   (keccak256(bytes(attr_status)) == "));
                    assert!(!text.contains("accepted <=>"));
                }
                _ => {
                    assert_eq!(name, "HousingSupport_scribble.sol");
                    // Without the annotations it is the contract.
                    let rest: String = text
                        .lines()
                        .filter(|l| !l.trim_start().starts_with("/// #"))
                        .map(|l| format!("{l}\n"))
                        .collect();
                    assert_eq!(rest, good.source);
                }
            }
        }
    }
    // A contract that lets minors pass is held against the statute.
    let wrong = contract(&good.name, &good.source.replace("age >= 18", "age >= 17"));
    let options = PropertyTestOptions::default().with_statute(statute);
    let files = g
        .generate_formal_verification_with(&wrong, &config(15), &options)
        .unwrap();
    for name in ["HousingSupport.spec", "HousingSupport_scribble.sol"] {
        let (_, text) = files.iter().find(|(file, _)| file == name).unwrap();
        assert!(text.contains("=> (age >= 18);"), "{text}");
    }
    // The generator's own platform does not matter, that of the contract does.
    let other = ContractGenerator::new(TargetPlatform::Vyper);
    assert!(
        other
            .generate_formal_verification(&good, &config(4))
            .is_ok()
    );
    let vyper = other.generate(statute).unwrap();
    for bits in [4, 15] {
        assert!(
            g.generate_formal_verification(&vyper, &config(bits))
                .is_err_and(|e| e.is_unsupported())
        );
    }
    let empty = contract("Case", "contract Case {}");
    assert!(g.generate_formal_verification(&empty, &config(4)).is_ok());
    for bits in [1, 2, 8] {
        assert!(
            g.generate_formal_verification(&empty, &config(bits))
                .is_err()
        );
    }
}

#[test]
fn a_specification_does_not_say_more_than_the_contract() {
    let g = generator();
    let plain = "contract Case { address public owner = msg.sender; mapping(address => bool) public eligible;
        function applyEffect(address to) public { require(msg.sender == owner); eligible[to] = true; }
        function checkEligibility(uint256 e, bytes32 key) public pure returns (bool) {
            require(e / 2 > 3); require(key != 0); require(e < 90); return true; } }";
    let spec = g
        .generate_certora_spec_template(&contract("Case", plain))
        .unwrap();
    // `e` is the environment there.
    assert!(spec.contains("assert accepted => (e_ < 90);"), "{spec}");
    assert!(spec.contains("//   e / 2 > 3\n//   key != 0\n"), "{spec}");
    assert!(spec.contains("rule recordIsOfTheOwner"), "{spec}");
    assert!(spec.contains("applyEffect does not ask checkEligibility"));
    let open = plain.replace(
        "function applyEffect",
        "function claim() public { eligible[msg.sender] = true; } function applyEffect",
    );
    let spec = g
        .generate_certora_spec_template(&contract("Case", &open))
        .unwrap();
    assert!(!spec.contains("rule recordIsOfTheOwner"), "{spec}");
    let asking = plain.replace(
        "eligible[to] = true;",
        "checkEligibility(8, \"k\"); eligible[to] = true;",
    );
    let spec = g
        .generate_certora_spec_template(&contract("Case", &asking))
        .unwrap();
    assert!(!spec.contains("applyEffect does not ask"), "{spec}");
}

fn suite(framework: &str, fuzzing_tests: bool) -> TestSuiteConfig {
    TestSuiteConfig {
        unit_tests: true,
        integration_tests: true,
        fuzzing_tests,
        framework: framework.to_string(),
    }
}

/// `(file, source)`: suites for Foundry, Hardhat and ape, next to the
/// contracts that they test.
pub(crate) fn suites() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let effects = crate::generate::tests::golden::effects("ETH");
    for statute in statutes().iter().chain(&effects) {
        let options = PropertyTestOptions::default().with_statute(statute);
        for (generator, framework, end) in [
            (generator(), "foundry", "t.sol"),
            (generator(), "hardhat", "test.js"),
            (
                ContractGenerator::new(TargetPlatform::Vyper),
                "ape",
                "test.py",
            ),
        ] {
            let contract = generator.generate(statute).unwrap();
            let text = generator
                .generate_test_suite_with(
                    &contract,
                    &suite(framework, framework == "foundry"),
                    &options,
                )
                .unwrap_or_else(|e| panic!("{} {framework}: {e}", contract.name));
            out.push((format!("{}.suite.{end}.txt", contract.name), text));
            if framework == "ape" {
                out.push((format!("{}.suite.vy.txt", contract.name), contract.source));
            }
        }
    }
    out
}

#[test]
fn the_cases_of_a_suite_come_from_the_rule() {
    for (file, text) in suites() {
        if !file.ends_with(".vy.txt") {
            assert!(
                !text.contains("Not tested: checkEligibility"),
                "{file}: {text}"
            );
        }
    }
    // Without the statute a text cannot be known from its hash: said, not hidden.
    let g = generator();
    let housing = g.generate(&statutes()[0]).unwrap();
    let text = g
        .generate_test_suite(&housing, &suite("foundry", false))
        .unwrap();
    assert!(text.contains("Not tested: checkEligibility, because the source has only hashes"));
    assert!(text.contains("testOnlyOwner_applyEffect"));

    // Each condition is missed by its own case, at the edge of the condition.
    let source = "contract Case { function checkEligibility(uint256 age, bool member) public pure returns (bool) {
        require(age >= 18); require(age < 65); require(member); return true; } }";
    let text = g
        .generate_test_suite(&contract("Case", source), &suite("foundry", false))
        .unwrap();
    for part in [
        "\"checkEligibility(uint256,bool)\", uint256(18), true)",
        "/// age >= 18\n    function testEligibilityRefused1",
        "uint256(17), true)",
        "/// age < 65\n    function testEligibilityRefused2",
        "uint256(65), true)",
        "/// member\n    function testEligibilityRefused3",
        "uint256(18), false)",
    ] {
        assert!(text.contains(part), "no {part}: {text}");
    }
    // Nobody can meet this one, and an overflow is a refusal.
    for rule in ["age < 18); require(age > 18", "age - 1 == age"] {
        let never = source.replace("age >= 18); require(age < 65", rule);
        let text = g
            .generate_test_suite(&contract("Case", &never), &suite("foundry", false))
            .unwrap();
        assert!(
            text.contains("no facts were found that the rule accepts"),
            "{text}"
        );
    }
}

#[test]
fn suites_that_cannot_be_written_are_refused() {
    let g = generator();
    let good = g.generate(&statutes()[1]).unwrap();
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    let vy = vyper.generate(&statutes()[1]).unwrap();
    for (contract, config) in [
        (&good, suite("truffle", false)),
        (&good, suite("hardhat", true)),
        (&vy, suite("ape", true)),
    ] {
        assert!(
            g.generate_test_suite(contract, &config)
                .is_err_and(|e| e.is_unsupported())
        );
    }
    let none = TestSuiteConfig {
        unit_tests: false,
        integration_tests: false,
        ..suite("foundry", false)
    };
    assert!(g.generate_test_suite(&good, &none).is_err());
    let empty = contract("Case", "contract Case {}");
    assert!(
        g.generate_test_suite(&empty, &suite("foundry", false))
            .is_err()
    );
    let with_arguments = contract(
        "Case",
        "contract Case { address public owner; constructor(address o) { owner = o; }
         function f() public { require(msg.sender == owner); } }",
    );
    for framework in ["foundry", "hardhat"] {
        assert!(
            g.generate_test_suite(&with_arguments, &suite(framework, false))
                .is_err_and(|e| e.is_not_configured())
        );
    }
    let options =
        PropertyTestOptions::default().with_constructor_arguments(vec!["OWNER".to_string()]);
    let with = |framework: &str| {
        g.generate_test_suite_with(&with_arguments, &suite(framework, false), &options)
    };
    assert!(with("foundry").unwrap().contains("new Case(OWNER)"));
    assert!(with("hardhat").is_err_and(|e| e.is_unsupported()));
}

fn vyper(source: &str) -> GeneratedContract {
    GeneratedContract {
        platform: TargetPlatform::Vyper,
        ..contract("sample", source)
    }
}

#[test]
fn a_vyper_suite_says_only_what_the_source_says() {
    let g = ContractGenerator::new(TargetPlatform::Vyper);
    let of = |source: &str| g.generate_test_suite(&vyper(source), &suite("ape", false));
    // Nobody owns this one.
    let rule = "@external\ndef check_eligibility(age: uint256) -> bool:\n    \
                assert age >= 18, \"Age\"\n    return True\n";
    let text = of(rule).unwrap();
    assert!(!text.contains("owner()"), "{text}");
    assert!(
        text.contains("check_eligibility.call(18, sender="),
        "{text}"
    );
    assert!(
        text.contains("check_eligibility.call(17, sender="),
        "{text}"
    );
    // An owner who is given is not the one who deploys, and has to be given.
    let given = format!(
        "owner: public(address)\n\n@external\ndef __init__(o: address):\n    self.owner = o\n\n{rule}"
    );
    assert!(of(&given).is_err_and(|e| e.is_unsupported()));
    // Anybody may apply this effect.
    let open = format!(
        "{rule}\n@external\ndef apply_effect(beneficiary: address):\n    \
         self.eligible[beneficiary] = True\n"
    );
    let text = of(&open).unwrap();
    assert!(!text.contains("test_only_the_owner"), "{text}");
    assert!(text.contains("def test_apply_effect("), "{text}");
    for nothing in ["", "not a contract", "x: public(uint256)\n"] {
        assert!(of(nothing).is_err(), "{nothing}");
    }
    let options = PropertyTestOptions::default().with_constructor_arguments(vec!["1".to_string()]);
    assert!(
        g.generate_test_suite_with(&vyper(rule), &suite("ape", false), &options)
            .is_err()
    );
}

#[test]
fn a_suite_without_a_test_is_an_error() {
    let only = |framework: &str, unit_tests: bool, fuzzing_tests: bool| TestSuiteConfig {
        unit_tests,
        integration_tests: !unit_tests && !fuzzing_tests,
        fuzzing_tests,
        framework: framework.to_string(),
    };
    let source =
        "contract Case { function checkEligibility(uint256 age) public pure returns (bool) {
        require(age >= 18); return true; } }";
    let g = generator();
    for framework in ["foundry", "hardhat"] {
        let of =
            |config: &TestSuiteConfig| g.generate_test_suite(&contract("Case", source), config);
        assert!(of(&only(framework, true, false)).is_ok());
        assert!(of(&only(framework, false, false)).is_err(), "{framework}");
    }
    let vy = "@external\ndef check_eligibility(age: uint256) -> bool:\n    assert age >= 18\n    return True\n";
    assert!(
        g.generate_test_suite(&vyper(vy), &only("ape", true, false))
            .is_ok()
    );
    assert!(
        g.generate_test_suite(&vyper(vy), &only("ape", false, false))
            .is_err()
    );
    // Only a rule with an unknown text to fuzz.
    let housing = g.generate(&statutes()[0]).unwrap();
    assert!(
        g.generate_test_suite(&housing, &only("foundry", false, true))
            .is_err()
    );
}

#[test]
fn the_suite_for_wake_calls_what_the_contract_has() {
    let g = generator();
    let text = g
        .generate_wake_tests(&contract(
            "Office",
            r#"contract Office {
                address public owner = msg.sender;
                function name(address who, bytes4 mark, uint256[] calldata n) external {
                    require(msg.sender == owner, "Only owner");
                }
            }"#,
        ))
        .unwrap();
    for part in [
        "from pytypes.contracts.Office import Office",
        "with must_revert(\"Only owner\"):",
        "\"name(address,bytes4,uint256[])\", [\"address\", \"bytes4\", \"uint256[]\"], \
         [chain.accounts[3].address, b\"\\x01\" * 4, [1]]",
        "[0] == owner.address",
    ] {
        assert!(text.contains(part), "{part}\n{text}");
    }
    assert!(!text.contains("//"), "{text}");
    // 0.1.6 wrote a test that the deployment is not `None`.
    let nothing = g.generate_wake_tests(&contract("Bare", "contract Bare { uint256 public n; }"));
    assert!(nothing.is_err());
    let (upgradeable, _) = uups();
    assert!(
        g.generate_wake_tests(&upgradeable)
            .is_err_and(|e| e.is_unsupported())
    );
}
