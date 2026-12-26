//! The graphs of small sources, compared with what a reader finds in them.

use super::*;
use crate::{ContractGenerator, ContractVisualizationConfig, TargetPlatform};

fn contract(name: &str, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: name.to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

const BANK: &str = include_str!("../../tests/fixtures/bank.sol");

fn bank() -> ContractGraph {
    ContractGraph::of(&contract("Bank", BANK), &[]).unwrap()
}

/// `from kind to` for every edge of a node.
fn edges(graph: &ContractGraph, from: &str) -> Vec<String> {
    let mut out: Vec<String> = graph
        .edges
        .iter()
        .filter(|e| graph.title(e.from) == from)
        .map(|e| format!("{} {}", e.kind.label(), graph.title(e.to)))
        .collect();
    out.sort();
    out
}

fn node(graph: &ContractGraph, title: &str) -> usize {
    (0..graph.nodes.len())
        .find(|at| graph.title(*at) == title)
        .unwrap_or_else(|| panic!("no {title}"))
}

#[test]
fn every_use_is_an_edge() {
    let graph = bank();
    assert_eq!(
        edges(&graph, "pay"),
        [
            "calls Bank.hook",
            "calls IERC20.transferFrom",
            "calls Sums.plus",
            "reads accounts",
            "reads token",
            "writes accounts",
        ]
    );
    assert_eq!(
        edges(&graph, "Bank.hook"),
        ["calls Owned.hook", "reads total", "writes total"]
    );
    assert_eq!(
        edges(&graph, "Owned.hook"),
        ["reads Owned.spent", "writes Owned.spent"]
    );
    // A parameter hides the variable; a variable of an inner block does not
    // hide it afterwards.
    assert!(edges(&graph, "shadow").is_empty());
    assert_eq!(edges(&graph, "scoped"), ["reads total"]);
    assert_eq!(
        edges(&graph, "sweep"),
        [
            "calls Owned.onlyOwner",
            "calls address.call",
            "writes accounts"
        ]
    );
    assert_eq!(
        edges(&graph, "Bank.constructor"),
        ["calls Owned.constructor", "writes token"]
    );
    assert!(graph.missing.is_empty());
}

#[test]
fn a_function_has_its_kind_and_its_facts() {
    let graph = bank();
    let kinds: Vec<(NodeKind, Vec<String>)> = NodeKind::ALL
        .into_iter()
        .map(|kind| {
            (
                kind,
                graph.of_kind(kind).map(|at| graph.title(at)).collect(),
            )
        })
        .collect();
    let of = |kind| &kinds.iter().find(|(k, _)| *k == kind).unwrap().1;
    assert_eq!(*of(NodeKind::Entry), ["receive", "pay", "sweep"]);
    assert_eq!(*of(NodeKind::View), ["shadow", "scoped"]);
    assert_eq!(*of(NodeKind::Modifier), ["Owned.onlyOwner"]);
    assert_eq!(
        *of(NodeKind::Variable),
        ["accounts", "token", "total", "Owned.owner", "Owned.spent"]
    );
    let facts = |title: &str| graph.nodes[node(&graph, title)].function.clone().unwrap();
    assert!(facts("receive").payable && !facts("pay").payable);
    assert_eq!(facts("pay").emits, ["Paid"]);
    assert_eq!(facts("sweep").modifiers, ["onlyOwner"]);
    // The question is in the modifier, and taking money is none.
    assert!(graph.asks_caller(node(&graph, "sweep")));
    assert!(!graph.asks_caller(node(&graph, "pay")));
    assert_eq!(
        graph.nodes[node(&graph, "sweep")].declaration,
        "function sweep(address payable to) external onlyOwner"
    );
    let written = graph.effects(node(&graph, "pay"), EdgeKind::Writes);
    let written: Vec<String> = written.into_iter().map(|at| graph.title(at)).collect();
    assert_eq!(written, ["accounts", "total", "Owned.spent"]);
}

#[test]
fn what_is_missing_is_named() {
    let graph = ContractGraph::of(
        &contract(
            "Vault",
            "import {Ownable} from \"x/Ownable.sol\";
            contract Vault is Ownable {
                uint256 a;
                function f() external onlyOwner { a = Lib.g(a); this.h(); }
                function k(address to) external { new Vault(); assembly { sstore(a.slot, 1) } to; }
            }",
        ),
        &[],
    )
    .unwrap();
    assert_eq!(graph.missing, ["Ownable"]);
    assert_eq!(
        edges(&graph, "f"),
        ["calls Lib.g", "calls this.h", "reads a", "writes a"]
    );
    assert_eq!(graph.unknown_modifiers(node(&graph, "f")), ["onlyOwner"]);
    assert_eq!(
        edges(&graph, "k"),
        ["calls new Vault", "reads a", "writes a"]
    );
    // With the source, the modifier is known.
    let base = contract(
        "Ownable",
        "contract Ownable { address o; modifier onlyOwner() { _check(); _; }
          function _check() internal view { if (o != msg.sender) revert(); } }",
    );
    let vault = "contract Vault is Ownable { function f() external onlyOwner {} }";
    let graph = ContractGraph::of(&contract("Vault", vault), &[base]).unwrap();
    assert!(graph.unknown_modifiers(node(&graph, "f")).is_empty());
    assert!(graph.asks_caller(node(&graph, "f")));
}

#[test]
fn a_source_that_cannot_be_read_has_no_graph() {
    assert!(ContractGraph::of(&contract("A", "contract A { function"), &[]).is_err());
    let mut vyper = contract("A", "x: uint256");
    vyper.platform = TargetPlatform::Vyper;
    assert!(ContractGraph::of(&vyper, &[]).unwrap_err().is_unsupported());
}

/// The model holds together: every index exists, every range is inside the
/// buffer, and nothing overlaps.
#[test]
fn the_model_is_consistent() {
    let graph = bank();
    let model = graph.gltf(2.0);
    let count = |key: &str| model[key].as_array().unwrap().len();
    let nodes = model["nodes"].as_array().unwrap();
    // The root, a cube per node, and the lines of the three kinds.
    assert_eq!(nodes.len(), 1 + graph.nodes.len() + 3);
    for (cube, of) in nodes[1..].iter().zip(&graph.nodes) {
        assert_eq!(cube["extras"]["kind"], of.kind.label());
        assert_eq!(cube["extras"]["declaration"], of.declaration.as_str());
        assert!((cube["mesh"].as_u64().unwrap() as usize) < count("meshes"));
    }
    let bytes = model["buffers"][0]["byteLength"].as_u64().unwrap();
    for view in model["bufferViews"].as_array().unwrap() {
        let end = view["byteOffset"].as_u64().unwrap() + view["byteLength"].as_u64().unwrap();
        assert!(end <= bytes);
    }
    let lines: u64 = model["meshes"].as_array().unwrap()[7..]
        .iter()
        .map(|mesh| {
            let at = mesh["primitives"][0]["attributes"]["POSITION"]
                .as_u64()
                .unwrap();
            model["accessors"][at as usize]["count"].as_u64().unwrap()
        })
        .sum();
    let drawn = graph.edges.iter().filter(|e| e.from != e.to).count();
    assert_eq!(lines as usize, 2 * drawn);
    let places = graph.places();
    let mut low = f32::INFINITY;
    let mut size = [f32::INFINITY, f32::NEG_INFINITY];
    for (index, a) in places.iter().enumerate() {
        low = low.min(a[1]);
        size = [size[0].min(a[0]), size[1].max(a[0])];
        for b in &places[index + 1..] {
            let distance: f32 = (0..3).map(|i| (a[i] - b[i]).powi(2)).sum::<f32>().sqrt();
            assert!(distance > 2.49, "{a:?} {b:?}");
        }
    }
    assert!(low.abs() < 1e-6);
    let scale = nodes[0]["scale"][0].as_f64().unwrap() as f32;
    assert!((size[1] - size[0] + 1.0) * scale <= 2.0001);
}

fn drawing(of: &GeneratedContract, options: [bool; 4]) -> String {
    let [enable_3d, ar_enabled, vr_enabled, interactive] = options;
    ContractGenerator::new(TargetPlatform::Solidity)
        .generate_contract_visualization(
            of,
            &ContractVisualizationConfig {
                enable_3d,
                ar_enabled,
                vr_enabled,
                interactive,
            },
        )
        .unwrap()
}

#[test]
fn the_document_has_what_was_asked_for() {
    let of = contract("Bank", BANK);
    let plain = drawing(&of, [false; 4]);
    let graph = bank();
    let pay = node(&graph, "pay");
    let accounts = node(&graph, "accounts");
    assert!(
        plain.contains(&format!("n{pay}([\"pay\"]):::entry")),
        "{plain}"
    );
    assert!(plain.contains(&format!("n{pay} ==> n{accounts}\n")));
    assert!(!plain.contains("\"asset\"") && !plain.contains("<details>"));
    assert!(drawing(&of, [false, false, false, true]).contains("- written by: pay, sweep"));
    for (options, metres) in [
        ([false, true, false, false], "1 m"),
        ([false, true, true, false], "1 m"),
        ([true, false, true, false], "3 m"),
    ] {
        let text = drawing(&of, options);
        assert!(text.contains(&format!("measures {metres}")), "{text}");
        let model = text.split("```json\n").nth(2).unwrap().split("```").next();
        let model: serde_json::Value = serde_json::from_str(model.unwrap()).unwrap();
        assert_eq!(model["asset"]["version"], "2.0");
    }
}

/// A function of [`made`]: its head, the functions it calls, what its body
/// does, and its modifiers.
pub(crate) type MadeFunction = (u8, Vec<usize>, u16, u8);

/// The functions of a contract for [`made`]. A body has each of its steps
/// one time in eight, so that many functions only call others.
pub(crate) fn made_functions() -> impl proptest::strategy::Strategy<Value = Vec<MadeFunction>> {
    use proptest::strategy::Strategy;
    let calls = proptest::collection::vec(0_usize..12, 0..4);
    let does = (0_u16..512, 0_u16..512, 0_u16..512).prop_map(|(a, b, c)| a & b & c);
    proptest::collection::vec((0_u8..3, calls, does, 0_u8..6), 1..13)
}

/// The source of a contract with a missing base. Its functions call each
/// other, ask who calls, write, emit, loop and leave the sources as
/// `functions` say.
pub(crate) fn made(functions: &[MadeFunction]) -> String {
    let heads = ["external", "public", "internal"];
    let modifiers = [
        "",
        "onlyOwner",
        "nonReentrant",
        "onlyMissing",
        "payable",
        "onlyOwner nonReentrant",
    ];
    let steps = [
        "require(msg.sender == owner);",
        "if (allowed[msg.sender]) { spare = 1; }",
        "total += 1;",
        "owner = other;",
        "emit Done();",
        "for (uint i; i < 3; i++) { spare += i; }",
        "target.take();",
        "helper();",
        "allowed[other] = true;",
    ];
    let head = |of: &MadeFunction| heads[usize::from(of.0) % heads.len()];
    let mut out = String::from(
        "interface I { function take() external; }\ncontract Made is Missing {\n\
         address owner; mapping(address => bool) allowed; uint total; uint spare;\n\
         address other; I target; event Done();\n\
         modifier onlyOwner() { require(msg.sender == owner); _; }\n",
    );
    for (at, of) in functions.iter().enumerate() {
        let (_, calls, does, with) = of;
        let with = match modifiers[usize::from(*with) % modifiers.len()] {
            "payable" if head(of) == "internal" => "",
            with => with,
        };
        let mut body = String::new();
        for (bit, step) in steps.iter().enumerate() {
            if does & (1 << bit) != 0 {
                body.push_str(step);
                body.push(' ');
            }
        }
        for to in calls {
            let to = to % functions.len();
            // The name alone does not call a function that is external.
            if head(&functions[to]) != "external" {
                body.push_str(&format!("f{to}(); "));
            }
        }
        out.push_str(&format!(
            "function f{at}() {} {with} {{ {body}}}\n",
            head(of)
        ));
    }
    out.push_str("}\n");
    out
}

/// The parts of [`ContractGraph::details`], with every name and every user
/// looked up on its own.
fn details_by_lookup(graph: &ContractGraph) -> String {
    let html = |text: String| {
        crate::ident::comment(&text)
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let titles = |nodes: Vec<usize>| {
        let all: Vec<String> = nodes.iter().map(|at| html(graph.title(*at))).collect();
        if all.is_empty() {
            "none".to_string()
        } else {
            all.join(", ")
        }
    };
    let mut out = String::new();
    for (at, node) in graph.nodes.iter().enumerate() {
        let place = node
            .line
            .map_or_else(String::new, |line| format!(", line {line}"));
        out.push_str(&format!(
            "<details><summary>{} ({}{place})</summary>\n\n<pre>{}</pre>\n\n",
            html(graph.title(at)),
            node.kind.label(),
            html(node.declaration.clone())
        ));
        if let Some(facts) = &node.function {
            let emits = if facts.emits.is_empty() {
                "none".to_string()
            } else {
                facts.emits.join(", ")
            };
            out.push_str(&format!(
                "- calls: {}\n- reads: {}\n- writes: {}\n- emits: {emits}\n",
                titles(graph.used_by(at, EdgeKind::Calls).collect()),
                titles(graph.used_by(at, EdgeKind::Reads).collect()),
                titles(graph.used_by(at, EdgeKind::Writes).collect()),
            ));
        }
        if node.kind == NodeKind::Variable {
            out.push_str(&format!(
                "- read by: {}\n- written by: {}\n",
                titles(graph.users_of(at, EdgeKind::Reads).collect()),
                titles(graph.users_of(at, EdgeKind::Writes).collect())
            ));
        } else {
            out.push_str(&format!(
                "- called by: {}\n",
                titles(graph.users_of(at, EdgeKind::Calls).collect())
            ));
        }
        out.push_str("\n</details>\n\n");
    }
    out
}

/// What is found for all nodes at once is what is found for each: the names,
/// the parts of the document, and what a function may do through its calls.
fn assert_all_at_once_is_each(graph: &ContractGraph) {
    let titles = graph.all_titles();
    assert_eq!(titles.len(), graph.nodes.len());
    for (at, title) in titles.iter().enumerate() {
        assert_eq!(*title, graph.title(at), "node {at}");
    }
    assert_eq!(graph.details(), details_by_lookup(graph));
    let mut closure = graph.closure();
    for at in 0..graph.nodes.len() {
        let reach = graph.reach(at);
        let reached = closure.reached(at);
        assert_eq!(reached.asks_caller, graph.asks_caller(at), "node {at}");
        assert_eq!(
            reached.emits,
            graph.any_of(&reach, |facts| !facts.emits.is_empty()),
            "node {at}"
        );
        assert_eq!(
            reached.loops,
            graph.any_of(&reach, |facts| facts.loops),
            "node {at}"
        );
        assert_eq!(
            reached.writes,
            graph.effects(at, EdgeKind::Writes),
            "node {at}"
        );
        assert_eq!(reached.unresolved, graph.unresolved(at), "node {at}");
        let outside: Vec<usize> = reach
            .iter()
            .copied()
            .filter(|to| graph.nodes[*to].kind == NodeKind::External)
            .collect();
        assert_eq!(reached.outside, outside, "node {at}");
        assert_eq!(closure.writes(at), !reached.writes.is_empty(), "node {at}");
        assert_eq!(closure.emits(at), reached.emits, "node {at}");
    }
}

#[test]
fn what_is_found_for_all_nodes_at_once_is_what_is_found_for_each() {
    assert_all_at_once_is_each(&bank());
    // A call that leaves the sources has the name of a function, two bases
    // declare a function of one name, and functions call each other.
    let source = "interface I { function pay() external; }
        contract A { uint a; function hook() internal virtual { a = 1; } }
        contract B is A {
            I other; address owner; uint b;
            event Paid();
            function hook() internal override { super.hook(); b = 2; }
            function pay() external { other.pay(); hook(); again(); }
            function again() public { if (msg.sender == owner) { emit Paid(); } pay(); }
            function alone() external { for (uint i; i < 3; i++) { b += i; } }
        }";
    let graph = ContractGraph::of(&contract("B", source), &[]).unwrap();
    let titles = graph.all_titles();
    for expected in ["I.pay", "A.hook", "B.hook", "pay", "again", "alone"] {
        assert!(titles.iter().any(|title| title == expected), "{titles:?}");
    }
    let mut closure = graph.closure();
    let (pay, again) = (node(&graph, "pay"), node(&graph, "again"));
    assert_eq!(closure.group(pay), closure.group(again));
    assert_ne!(closure.group(pay), closure.group(node(&graph, "alone")));
    assert!(closure.reached(pay).asks_caller && closure.emits(pay));
    assert_all_at_once_is_each(&graph);
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig {
        cases: 400,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..proptest::prelude::ProptestConfig::default()
    })]

    /// Tokens left out, doubled or exchanged never make the reader panic, and
    /// every edge has its nodes.
    #[test]
    fn damaged_sources_do_no_harm(
        changes in proptest::collection::vec((0_usize..400, 0_u8..3, 0_usize..400), 1..5)
    ) {
        let mut words: Vec<&str> = crate::solidity::lexer::tokens(BANK)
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
        if let Ok(graph) = ContractGraph::of(&contract("Bank", &words.join(" ")), &[]) {
            for edge in &graph.edges {
                proptest::prop_assert!(edge.from.max(edge.to) < graph.nodes.len());
            }
            let _ = (graph.mermaid(), graph.details(), graph.gltf(1.0));
            assert_all_at_once_is_each(&graph);
        }
    }

    /// Contracts whose functions call each other in every way.
    #[test]
    fn written_sources_are_the_same_for_all_nodes_at_once(functions in made_functions()) {
        let graph = ContractGraph::of(&contract("Made", &made(&functions)), &[]);
        proptest::prop_assert!(graph.is_ok(), "{graph:?}");
        let graph = graph.unwrap();
        proptest::prop_assert_eq!(graph.missing.clone(), ["Missing"]);
        let functions_in = |kinds: &[NodeKind]| {
            graph.nodes.iter().filter(|n| kinds.contains(&n.kind)).count()
        };
        proptest::prop_assert_eq!(
            functions_in(&[NodeKind::Entry, NodeKind::View, NodeKind::Internal]),
            functions.len()
        );
        assert_all_at_once_is_each(&graph);
    }
}
