//! The documents about the fixtures, compared with what these contain.

use chrono::{TimeZone, Utc};
use legalis_core::clock::FixedClock;

use super::facts::{Access, Entry, Facts};
use crate::contract_graph::{ContractGraph, EdgeKind, NodeKind};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::generate::vulnerability_report::plain;
use crate::types::{IncidentResponseConfig, Severity, ThreatModelingConfig, ThreatModelingType};
use crate::types_19::{
    AuditPreparationConfig, AuditSeverity, GeneratedContract, IntelligentAuditConfig,
    TargetPlatform,
};
use crate::vulnerability_model::{ModelFinding, VulnerabilityModel};

const BANK: &str = include_str!("../../../tests/fixtures/bank.sol");
const REVIEW: &str = include_str!("../../../tests/fixtures/review.sol");

fn clock() -> FixedClock {
    FixedClock::new(Utc.with_ymd_and_hms(2026, 4, 1, 9, 0, 0).unwrap())
}

fn contract(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

/// The rules and the practices alone.
fn plain_audit() -> IntelligentAuditConfig {
    IntelligentAuditConfig {
        min_severity: AuditSeverity::Info,
        ai_powered: false,
        auto_fix: false,
        best_practices: true,
        comparative_analysis: false,
    }
}

fn audit(of: &GeneratedContract, config: &IntelligentAuditConfig) -> ChainResult<String> {
    solidity().generate_intelligent_audit_with(of, config, None, &[], &clock())
}

fn threats(of: &GeneratedContract, model_type: ThreatModelingType) -> String {
    let config = ThreatModelingConfig {
        model_type,
        include_assets: true,
        include_scenarios: true,
        include_mitigations: true,
    };
    solidity()
        .generate_threat_model_at(of, &config, &clock())
        .unwrap()
}

fn playbook(of: &GeneratedContract, contacts: &[&str]) -> String {
    let config = IncidentResponseConfig {
        include_detection: true,
        include_containment: true,
        include_recovery: true,
        include_postmortem: true,
        emergency_contacts: contacts.iter().map(ToString::to_string).collect(),
    };
    solidity()
        .generate_incident_response_playbook_at(of, &config, &clock())
        .unwrap()
}

fn guide(of: &GeneratedContract, firm: Option<&str>) -> String {
    let config = AuditPreparationConfig {
        include_docs_review: true,
        include_coverage: true,
        include_checklist: true,
        include_diagrams: true,
        audit_firm: firm.map(ToString::to_string),
    };
    solidity()
        .generate_audit_preparation_guide_at(of, &config, &clock())
        .unwrap()
}

/// The reviewed documents: `(file, text)`.
pub(crate) fn samples() -> Vec<(String, String)> {
    let bank = contract("Bank", BANK);
    let fix = IntelligentAuditConfig {
        auto_fix: true,
        ..plain_audit()
    };
    let review = contract("Register", REVIEW);
    [
        ("audit.txt", audit(&bank, &plain_audit()).unwrap()),
        ("audit_fix.txt", audit(&review, &fix).unwrap()),
        (
            "threats_stride.txt",
            threats(&bank, ThreatModelingType::Stride),
        ),
        (
            "threats_pasta.txt",
            threats(&bank, ThreatModelingType::Pasta),
        ),
        (
            "threats_trees.txt",
            threats(&bank, ThreatModelingType::AttackTrees),
        ),
        (
            "threats_flow.txt",
            threats(&bank, ThreatModelingType::DataFlow),
        ),
        ("playbook.txt", playbook(&bank, &["Chair, by telephone"])),
        ("preparation.txt", guide(&bank, Some("Auditors"))),
    ]
    .into_iter()
    .map(|(file, text)| (file.to_string(), text))
    .collect()
}

struct Opinion;

impl VulnerabilityModel for Opinion {
    fn name(&self) -> &str {
        "opinion <b>"
    }

    fn analyze(&self, _: &GeneratedContract) -> ChainResult<Vec<ModelFinding>> {
        Ok(vec![
            ModelFinding::new("Minor point", "it is small", Severity::Low, 90)?,
            ModelFinding::new("Grave point", "it is large", Severity::Critical, 40)?,
        ])
    }
}

/// The number after `Score of the rules:`.
fn score(text: &str) -> Option<u8> {
    let after = text.split("**Score of the rules:** ").nth(1)?;
    after.split(' ').next()?.parse().ok()
}

#[test]
fn a_model_and_other_contracts_have_to_be_there() {
    let bank = contract("Bank", BANK);
    for config in [
        IntelligentAuditConfig {
            ai_powered: true,
            ..plain_audit()
        },
        IntelligentAuditConfig {
            comparative_analysis: true,
            ..plain_audit()
        },
    ] {
        assert!(audit(&bank, &config).unwrap_err().is_not_configured());
    }
    let config = IntelligentAuditConfig {
        min_severity: AuditSeverity::High,
        ai_powered: true,
        comparative_analysis: true,
        ..plain_audit()
    };
    let empty = contract("Empty", "pragma solidity 0.8.30; contract Empty {}");
    let text = solidity()
        .generate_intelligent_audit_with(&bank, &config, Some(&Opinion), &[empty], &clock())
        .unwrap();
    assert!(text.contains("Grave point [confidence 40%]"), "{text}");
    assert!(!text.contains("Minor point") && text.contains("1 of 2 are below"));
    // The opinion does not change the score of the rules.
    assert_eq!(score(&text), score(&audit(&bank, &plain_audit()).unwrap()));
    assert!(
        text.contains("| Empty | 0 | 0 | 0 | 0 | 100 | 0 of 0 |"),
        "{text}"
    );
}

#[test]
fn what_was_not_read_has_no_score() {
    let mut vyper = contract("A", "x: uint256");
    vyper.platform = TargetPlatform::Vyper;
    let mut rust = contract("A", "fn main() {}");
    rust.platform = TargetPlatform::RustWasm;
    for of in [vyper, rust, contract("A", "contract A { function")] {
        let text = audit(&of, &plain_audit()).unwrap();
        assert!(text.contains("**Score of the rules:** none."), "{text}");
        assert!(text.contains("Not checked:"), "{text}");
        let fix = IntelligentAuditConfig {
            auto_fix: true,
            ..plain_audit()
        };
        assert!(audit(&of, &fix).is_err());
    }
}

#[test]
fn a_contract_without_its_base_has_no_score() {
    let vault = contract(
        "Vault",
        "pragma solidity 0.8.30; import {Ownable} from \"x/Ownable.sol\";
        contract Vault is Ownable { uint256 public x; }",
    );
    let text = audit(&vault, &plain_audit()).unwrap();
    assert_eq!(score(&text), None, "{text}");
    assert!(text.contains("only their names: Ownable."), "{text}");
    let config = IntelligentAuditConfig {
        comparative_analysis: true,
        ..plain_audit()
    };
    let bank = contract("Bank", BANK);
    let text = solidity()
        .generate_intelligent_audit_with(&bank, &config, None, &[vault], &clock())
        .unwrap();
    assert!(text.contains("| Vault | 0 | 0 | 0 | 0 | none |"), "{text}");
}

#[test]
fn a_check_in_a_missing_base_is_not_a_missing_check() {
    for check in [
        "_checkOwner();",
        "_checkRole(ROLE);",
        "require(owner() == _msgSender());",
        "inner();",
        "super.f();",
        "Base.guard();",
        "Lib.guard();",
        "if (!DOMAIN()) revert Refused();",
    ] {
        let source = format!(
            "import \"x/Base.sol\"; contract A is Base {{ uint256 x; bytes32 constant ROLE = 0;
            function f() external {{ {check} x = 1; }}
            function inner() internal {{ _checkOwner(); }}
            function open(uint256 to) external {{
                require(to > uint256(1), \"low\"); x = to; emit Set(payable(address(this)));
                IERC20(address(1)); revert Refused();
            }} }}"
        );
        let of = contract("A", &source);
        let text = threats(&of, ThreatModelingType::Stride);
        assert!(
            !text.contains("| f | 1 | **anyone**") && !text.contains("| f | 2 | **anyone**"),
            "{text}"
        );
        assert!(
            text.contains("| open | 4 | **anyone** |"),
            "{check}: {text}"
        );
        assert!(text.contains("change the state: open\n"), "{check}: {text}");
        for other in [playbook(&of, &[]), guide(&of, None)] {
            assert!(!other.contains("| f | 2 | **anyone**"), "{other}");
        }
    }
}

/// A hook that only a missing base calls restricts the contract: it stays.
#[test]
fn a_hook_of_a_missing_base_is_not_removed() {
    let source = "import {ERC20} from \"x/ERC20.sol\";
contract Locked is ERC20 {
    address chair;
    function _update(address a, address b, uint256 n) internal override { _allowed(); super._update(a, b, n); }
    function _authorizeUpgrade(address) internal view override onlyChair {}
    function _allowed() private view { require(msg.sender == chair); }
    modifier onlyChair() { _allowed(); _; }
    function _idle() private pure {}
}";
    let (changed, made) =
        crate::generate::source_reports::tidy(&contract("Locked", source)).unwrap();
    assert_eq!(made, ["the function _idle of Locked is never used"]);
    for kept in [
        "_update(",
        "_authorizeUpgrade(",
        "function _allowed()",
        "modifier onlyChair",
    ] {
        assert!(changed.contains(kept), "{changed}");
    }
}

#[test]
fn hidden_findings_are_counted_and_scored() {
    let bank = contract("Bank", BANK);
    let all = audit(&bank, &plain_audit()).unwrap();
    let critical = IntelligentAuditConfig {
        min_severity: AuditSeverity::Critical,
        ..plain_audit()
    };
    let few = audit(&bank, &critical).unwrap();
    assert!(score(&all).unwrap() < 100);
    assert_eq!(score(&all), score(&few));
    assert!(few.contains("below the minimum severity"), "{few}");
}

#[test]
fn practices_name_their_lines() {
    let of = |source: &str| audit(&contract("A", source), &plain_audit()).unwrap();
    let good = "// SPDX-License-Identifier: Apache-2.0
pragma solidity 0.8.30;
contract A {
    event Set(uint256 to);
    uint256 public x;
    /// Sets x.
    function set(uint256 to) external { require(to > 0, \"zero\"); x = to; emit Set(to); }
}";
    let text = of(good);
    assert!(
        text.contains("from outside: 1 of 1.\n\n\n## Limits"),
        "{text}"
    );
    let text = of(&good.replace("0.8.30", "^0.8.30"));
    assert!(text.contains("line 2: `^0.8.30` allows several"), "{text}");
    for several in ["0.8", ">=0.8.0 <0.9.0", "0.8.1 || 0.8.2", "0.8.x"] {
        assert!(of(&good.replace("0.8.30", several)).contains("allows several"));
    }
    let text = of(&good.replace(", \"zero\"", ""));
    assert!(text.contains("line 7: a `require` in set gives no reason"));
    let text = of(&good.replace(" emit Set(to);", ""));
    assert!(text.contains("line 7: set changes the state without an event"));
    let text = of(&good.replace("/// Sets x.", "// Sets x."));
    assert!(text.contains("line 7: set has no documentation"));
}

#[test]
fn a_changed_source_can_be_read_and_keeps_its_storage() {
    let (source, made) =
        crate::generate::source_reports::tidy(&contract("Register", REVIEW)).unwrap();
    assert!(!made.is_empty());
    let layout = |source: &str| -> Vec<String> {
        let tree = crate::solidity::parser::parse(source).unwrap();
        let contract = tree
            .contracts
            .iter()
            .find(|c| c.name == "Register")
            .unwrap();
        let variables = contract.members.variables.iter();
        variables
            .filter(|v| v.storage != crate::solidity::ast::Storage::Constant)
            .map(|v| v.name.to_string())
            .collect()
    };
    assert_eq!(layout(&source), layout(REVIEW));
    assert!(source.contains("forgotten") && !source.contains("unusedShare"));
    // Nothing is left to do.
    let (again, made) =
        crate::generate::source_reports::tidy(&contract("Register", &source)).unwrap();
    assert_eq!(again, source);
    assert!(made.is_empty(), "{made:?}");
}

#[test]
fn the_functions_that_stop_a_contract_are_its_own() {
    let bank = playbook(&contract("Bank", BANK), &[]);
    assert!(
        bank.contains("no function whose name says that it stops"),
        "{bank}"
    );
    assert!(bank.contains("`function sweep(address payable to) external onlyOwner` (line"));
    assert!(bank.contains("None was given."));
    let text = playbook(
        &contract(
            "A",
            "contract A { address o; bool p; event P();
              function pause() external { p = true; emit P(); }
              function unpause() external { require(msg.sender == o); p = false; } }",
        ),
        &[],
    );
    assert!(
        text.contains("`function pause() external` (line 2); **anyone** can call it"),
        "{text}"
    );
    assert!(text.contains("`function unpause() external` (line 3); the caller is checked"));
    assert!(!text.contains("that it stops the contract"));
}

#[test]
fn a_threat_model_names_the_open_functions() {
    let source = "contract A { address owner; address b; uint256 n;
        function take() external { owner = msg.sender; }
        function hand(address to) external { require(msg.sender == owner); owner = to; }
        function old() external { require(tx.origin == b); n = 1; }
        function run(address to) external { to.delegatecall(\"\"); } }";
    let text = threats(&contract("A", source), ThreatModelingType::Stride);
    let part = |name: &str| {
        let after = text.split(&format!("### {name}\n")).nth(1).unwrap();
        after.split("\n### ").next().unwrap().to_string()
    };
    let power = part("Elevation of Privilege");
    assert!(power.contains("change who has a role: take\n"), "{text}");
    assert!(
        power.contains("on the storage of the contract: run\n"),
        "{text}"
    );
    assert!(part("Spoofing").contains("not the caller: old\n"), "{text}");
    let none = threats(&contract("B", "contract B {}"), ThreatModelingType::Stride);
    assert_eq!(none.matches("shows no place for it").count(), 6, "{none}");
}

/// Names and texts of a caller cannot add a heading, a link or a block.
#[test]
fn names_stay_text() {
    let hostile = "A\n# Passed <script>|`x`[y](z)\u{202e}";
    let mut of = contract("Bank", BANK);
    of.name = hostile.to_string();
    for text in [
        audit(&of, &plain_audit()).unwrap(),
        threats(&of, ThreatModelingType::Stride),
        playbook(&of, &[hostile]),
        guide(&of, Some(hostile)),
    ] {
        assert!(
            !text.contains("\n# Passed") && !text.contains("<script>"),
            "{text}"
        );
        assert!(!text.contains('\u{202e}'));
    }
    // A comment of the source cannot close the block of the changed source.
    let source = format!("{}\n// ````\n", BANK.replace("^0.8.20", "0.8.30"));
    let fix = IntelligentAuditConfig {
        auto_fix: true,
        ..plain_audit()
    };
    let text = audit(&contract("Bank", &source), &fix).unwrap();
    assert!(text.contains("\n`````solidity\n"), "{text}");
}

/// The function at `at`, by a walk of the calls from it alone.
fn walked(graph: &ContractGraph, at: usize) -> Entry {
    let node = &graph.nodes[at];
    let reach = graph.reach(at);
    let guard = |name: &str| {
        let name = name.to_ascii_lowercase();
        name.contains("nonreentrant") || name == "lock" || name == "locked"
    };
    let mut others: Vec<String> = graph
        .unknown_modifiers(at)
        .into_iter()
        .filter(|name| !guard(name))
        .map(ToString::to_string)
        .collect();
    others.extend(graph.unresolved(at).into_iter().map(ToString::to_string));
    let facts = node.function.as_ref();
    Entry {
        name: graph.title(at),
        line: node.line.unwrap_or_default(),
        declaration: node.declaration.clone(),
        access: if graph.asks_caller(at) {
            Access::Checked
        } else if others.is_empty() {
            Access::Anyone
        } else {
            Access::Unknown(others)
        },
        writes: graph.effects(at, EdgeKind::Writes),
        calls_out: reach
            .iter()
            .filter(|to| graph.nodes[**to].kind == NodeKind::External)
            .map(|to| graph.nodes[*to].name.clone())
            .collect(),
        payable: facts.is_some_and(|facts| facts.payable),
        emits: graph.any_of(&reach, |facts| !facts.emits.is_empty()),
        loops: graph.any_of(&reach, |facts| facts.loops),
        locked: facts.is_some_and(|facts| facts.modifiers.iter().any(|name| guard(name))),
    }
}

/// The facts that are found for all functions at once are those that a walk
/// from each function finds, and the roles those that a look at each
/// variable finds.
fn assert_facts_are_walked(graph: &ContractGraph) {
    let facts = Facts::of(graph.clone());
    let entries: Vec<Entry> = graph
        .of_kind(NodeKind::Entry)
        .map(|at| walked(graph, at))
        .collect();
    assert_eq!(facts.entries, entries);
    let roles: Vec<usize> = graph
        .of_kind(NodeKind::Variable)
        .filter(|at| {
            let words = &graph.nodes[*at].declaration;
            let head = words.split('=').next().unwrap_or(words);
            let named = words.starts_with("address ") && !head.contains(" constant ");
            (named || words.replace(' ', "").contains("=>bool)"))
                && graph.users_of(*at, EdgeKind::Reads).any(|user| {
                    let facts = graph.nodes[user].function.as_ref();
                    facts.is_some_and(|facts| facts.asks_caller)
                })
        })
        .collect();
    assert_eq!(facts.roles, roles);
    for e in &entries {
        assert_eq!(
            facts.writes_role(e),
            e.writes.iter().any(|at| roles.contains(at)),
            "{}",
            e.name
        );
    }
    let written: Vec<usize> = graph
        .of_kind(NodeKind::Variable)
        .filter(|at| !roles.contains(at) && entries.iter().any(|e| e.writes.contains(at)))
        .collect();
    assert_eq!(facts.written(), written);
    let all: Vec<usize> = (0..graph.nodes.len()).collect();
    let titles: Vec<String> = all.iter().map(|at| plain(&graph.title(*at))).collect();
    assert_eq!(facts.titles(&all), titles.join(", "));
    assert_eq!(facts.titles(&[]), "none");
}

#[test]
fn the_facts_of_all_functions_are_those_of_a_walk_from_each() {
    for (name, source) in [("Bank", BANK), ("Register", REVIEW)] {
        let graph = ContractGraph::of(&contract(name, source), &[]).unwrap();
        assert!(graph.of_kind(NodeKind::Entry).count() > 1, "{name}");
        assert_facts_are_walked(&graph);
    }
    // Roles that are handed on in a ring, a missing base, and a call that
    // leaves the sources from a function that others reach.
    let source = "interface I { function take(address to) external; }
        contract Ring is Missing {
            address first; address second; mapping(address => bool) allowed; uint count;
            I other;
            event Handed(address to);
            function a(address to) external { require(msg.sender == first); first = to; b(to); }
            function b(address to) public { if (allowed[msg.sender]) { second = to; } c(to); }
            function c(address to) public nonReentrant { count += 1; emit Handed(to); a(to); }
            function d(address to) external onlyMissing { other.take(to); helper(); }
            function e() external { for (uint i; i < count; i++) { count -= 1; } }
            function f() external view returns (uint) { return count; }
            function g() external { h(); }
            function h() internal { k(); }
            function k() internal { count += 1; }
        }";
    let graph = ContractGraph::of(&contract("Ring", source), &[]).unwrap();
    let facts = Facts::of(graph.clone());
    let of = |name: &str| facts.entries.iter().find(|e| e.name == name).unwrap();
    assert_eq!(of("a").access, Access::Checked);
    assert_eq!(of("a").writes, of("c").writes);
    assert!(of("b").emits && of("c").locked && !of("a").locked);
    assert!(facts.writes_role(of("c")) && !facts.writes_role(of("e")));
    assert!(matches!(&of("d").access, Access::Unknown(names) if names.len() == 2));
    assert_eq!(of("d").calls_out, ["I.take"]);
    assert!(of("e").loops && !of("d").loops);
    // Through a function that itself does nothing but call.
    assert_eq!(facts.titles(&of("g").writes), "count");
    assert_eq!(of("g").access, Access::Anyone);
    assert_eq!(facts.titles(&facts.roles), "first, allowed");
    assert_eq!(facts.titles(&facts.written()), "second, count");
    assert_facts_are_walked(&graph);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 300,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(23),
        ..proptest::prelude::ProptestConfig::default()
    })]

    /// The same for sources with tokens left out, doubled or exchanged: the
    /// calls, checks and writes of their functions are no longer those of the
    /// fixtures.
    #[test]
    fn the_facts_of_damaged_sources_are_those_of_a_walk(
        review in proptest::bool::ANY,
        changes in proptest::collection::vec((0_usize..600, 0_u8..3, 0_usize..600), 1..6)
    ) {
        let (name, source) = if review { ("Register", REVIEW) } else { ("Bank", BANK) };
        let mut words: Vec<&str> = crate::solidity::lexer::tokens(source)
            .unwrap()
            .into_iter()
            .map(|t| t.text)
            .collect();
        for (at, how, other) in changes {
            let (at, other) = (at % words.len(), other % words.len());
            match how {
                0 => { words.remove(at); }
                1 => words.insert(at, words[other]),
                _ => words.swap(at, other),
            }
        }
        if let Ok(graph) = ContractGraph::of(&contract(name, &words.join(" ")), &[]) {
            assert_facts_are_walked(&graph);
        }
    }

    /// And for contracts whose functions call each other in every way.
    #[test]
    fn the_facts_of_written_sources_are_those_of_a_walk(
        functions in crate::contract_graph::tests::made_functions()
    ) {
        let source = crate::contract_graph::tests::made(&functions);
        let graph = ContractGraph::of(&contract("Made", &source), &[]);
        proptest::prop_assert!(graph.is_ok(), "{graph:?}");
        assert_facts_are_walked(&graph.unwrap());
    }
}
