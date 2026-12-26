use super::ast::*;
use super::parser::{parse, parse_expression};
use super::scope::number;
use num_bigint::BigInt;

fn first(source: &str) -> Contract {
    parse(source).expect(source).contracts.remove(0)
}

#[test]
fn declarations_are_read() {
    let unit = parse(
        r#"// SPDX
pragma solidity ^0.8.20;
import "./A.sol";
import {B as C, D} from "../lib/B.sol";
import * as E from 'E.sol';
type Price is uint128;
uint constant TWO = 1 + 1;
abstract contract X is C, E.Base(1, 2) layout at 0x10 {
    using {f, L.g as +} for Price global;
    using SafeERC20 for IERC20;
    /// @custom:storage-location erc7201:x.main
    struct S { uint a; mapping(address who => uint[] amounts) b; }
    enum Color { Red, Green }
    event Done(address indexed who, uint);
    error Bad(uint got);
    uint8[TWO] private pair;
    function(uint) external returns (bool) public hook;
    address payable public immutable override(C, D) to;
    uint transient lock;
    uint error;
    constructor(address a) C(a) payable { to = payable(a); }
    modifier only() virtual { require(msg.sender == to, "no"); _; }
    receive() external payable {}
    fallback(bytes calldata data) external returns (bytes memory) { return data; }
    function f(uint[] calldata instance, S storage) external view virtual only returns (uint from) {}
}"#,
    )
    .expect("a unit");
    assert_eq!(unit.imports.len(), 3);
    assert_eq!(
        unit.imports[1].symbols[0],
        ("B".to_string(), "C".to_string())
    );
    let x = &unit.contracts[0];
    assert_eq!(x.kind, ContractKind::Abstract);
    assert_eq!(x.bases[1].name, "E.Base");
    assert_eq!(x.bases[1].arguments.len(), 2);
    assert_eq!(x.members.structs[0].namespace.as_deref(), Some("x.main"));
    let storage: Vec<(&str, Storage)> = x
        .members
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.storage))
        .collect();
    assert_eq!(
        storage,
        [
            ("pair", Storage::Regular),
            ("hook", Storage::Regular),
            ("to", Storage::Immutable),
            ("lock", Storage::Transient),
            ("error", Storage::Regular),
        ]
    );
    let kinds: Vec<FunctionKind> = x.members.functions.iter().map(|f| f.kind).collect();
    assert_eq!(
        kinds,
        [
            FunctionKind::Constructor,
            FunctionKind::Modifier,
            FunctionKind::Receive,
            FunctionKind::Fallback,
            FunctionKind::Function
        ]
    );
    assert_eq!(x.members.functions[4].modifiers[0].name, "only");
}

#[test]
fn statements_are_told_apart() {
    let x = first(
        r#"contract X { function f() public {
        uint a = 1; a = 2; X.S memory s; list[a] = 3; list[a].b(); (uint c, , bool d) = g();
        (a, c) = (c, a); delete a; if (a > 1) a++; else { --a; }
        for (uint i; i < 3; ++i) { continue; } while (true) break; do { a--; } while (a > 0);
        try this.f{gas: 1}() returns (uint v) { a = v; } catch Error(string memory m) { m; } catch {}
        assembly ("memory-safe") { let q := sload(a.slot) for {} lt(q, 1) {} { q := 2 } }
        emit Done(a); revert Bad({got: a}); revert("x"); return;
        unchecked { a **= 1 ; }
    } }"#
            .replace("a **= 1", "a = a ** 1")
            .as_str(),
    );
    let body = x.members.functions[0].body.as_ref().expect("a body");
    let kinds: Vec<&str> = body
        .iter()
        .map(|s| match &s.kind {
            StatementKind::Declare(..) => "declare",
            StatementKind::Expression(_) => "expression",
            StatementKind::If(..) => "if",
            StatementKind::For { .. } => "for",
            StatementKind::While(..) => "while",
            StatementKind::Try { .. } => "try",
            StatementKind::Assembly(_) => "assembly",
            StatementKind::Emit(_) => "emit",
            StatementKind::Revert(_) => "revert",
            StatementKind::Return(_) => "return",
            StatementKind::Block(_) => "block",
            _ => "other",
        })
        .collect();
    assert_eq!(
        kinds.join(" "),
        "declare expression declare expression expression declare expression expression if for \
         while while try assembly emit revert expression return block"
    );
}

#[test]
fn operators_bind_as_in_the_language() {
    // Every operation in brackets.
    fn show(e: &Expr) -> String {
        match &e.kind {
            ExprKind::Name(n) => n.clone(),
            ExprKind::Number(n, unit) => {
                format!("{n}{}", unit.as_deref().unwrap_or_default())
            }
            ExprKind::Prefix(op, of) => format!("({op}{})", show(of)),
            ExprKind::Binary(first, rest) => rest.iter().fold(show(first), |left, (op, right)| {
                format!("({left}{op}{})", show(right))
            }),
            ExprKind::Assign(op, l, r) => format!("({}{op}{})", show(l), show(r)),
            ExprKind::Conditional(a, b, c) => format!("({}?{}:{})", show(a), show(b), show(c)),
            ExprKind::Member(of, m) => format!("{}.{m}", show(of)),
            ExprKind::Tuple(items) => {
                let items: Vec<String> = items.iter().flatten().map(show).collect();
                format!("[{}]", items.join(","))
            }
            other => format!("{other:?}"),
        }
    }
    for (source, wanted) in [
        ("a + b * c - d", "((a+(b*c))-d)"),
        ("a - b - c", "((a-b)-c)"),
        ("a ** b ** c", "(a**(b**c))"),
        ("a * b ** c * d", "((a*(b**c))*d)"),
        ("a || b && c == d", "(a||(b&&(c==d)))"),
        ("a & b | c ^ d << 1", "((a&b)|(c^(d<<1)))"),
        ("!a.b && -c < 1 ether", "((!a.b)&&((-c)<1ether))"),
        ("a = b ? c : d = e", "(a=(b?c:(d=e)))"),
        ("a > b ? c : d ? e : f", "((a>b)?c:(d?e:f))"),
        ("(a + b) * c", "([(a+b)]*c)"),
        ("a < b == c", "((a<b)==c)"),
    ] {
        assert_eq!(
            show(&parse_expression(source).expect(source)),
            wanted,
            "{source}"
        );
    }
}

#[test]
fn numbers_are_exact() {
    for (digits, unit, wanted) in [
        ("1_000", None, Some("1000")),
        ("0xFf", None, Some("255")),
        ("1.5", Some("ether"), Some("1500000000000000000")),
        ("2.5e3", None, Some("2500")),
        ("5e-1", None, None),
        ("50e-1", None, Some("5")),
        ("2", Some("weeks"), Some("1209600")),
        ("1e999", None, None),
    ] {
        let wanted = wanted.map(|w| w.parse::<BigInt>().expect("a number"));
        assert_eq!(number(digits, unit), wanted, "{digits}");
    }
}

#[test]
fn what_cannot_be_read_is_an_error() {
    for bad in [
        "contract",
        "contract X {",
        "contract X { uint a }",
        "contract X { function f( public {} }",
        "contract X { function f() public { a = ; } }",
        "contract X { string s = \"abc; }",
        "contract X { /* }",
        "contract X { uint \u{e4}; }",
        "contract mapping {}",
        "# @version 0.3.10\n",
        "use near_sdk::env;",
    ] {
        assert!(parse(bad).is_err(), "{bad}");
    }
    let huge = " ".repeat(super::MAX_SOURCE_BYTES + 1);
    assert!(parse(&huge).is_err());
}

#[test]
fn no_nesting_exhausts_the_stack() {
    let nest = |open: &str, middle: &str, close: &str| {
        format!(
            "contract X {{ function f() public {{ {}{middle}{} }} }}",
            open.repeat(50_000),
            close.repeat(50_000)
        )
    };
    for source in [
        nest("(", "a", ")"),
        nest("[", "a", "]"),
        nest("{", "", "}"),
        nest("if (a) ", ";", ""),
        nest("!", "a;", ""),
        nest("a ? b : ", "a;", ""),
        nest("a = ", "a;", ""),
        nest("a ** ", "a;", ""),
        nest("a[", "a", "]"),
        nest("mapping(uint => ", "uint", ")"),
        nest("", "a", ".b"),
        nest("", "a", "()"),
        nest("", "uint", "[]"),
        nest("if (a) {} else ", "a;", ""),
    ] {
        assert!(parse(&source).is_err(), "{}", &source[..60]);
    }
    // A long chain of one operator is not deep.
    let chain = nest("", "a = a", " + a;").replace("; +", " +");
    assert!(parse(&chain).is_ok());
    // The deepest tree that is read can also be walked and dropped.
    let deep = format!(
        "contract X {{ function f() public {{ {}a{}; }} }}",
        "(".repeat(90),
        ")".repeat(90)
    );
    let deep = parse(&deep).expect("90 levels");
    let mut count = 0;
    walk_expressions(
        deep.contracts[0].members.functions[0]
            .body
            .as_deref()
            .expect("a body"),
        &mut |_| count += 1,
    );
    assert_eq!(count, 91);
}

mod property {
    use super::super::parser::parse;
    use proptest::prelude::*;

    const SOURCE: &str = include_str!("../../tests/golden/contracts/lending.sol.txt");

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 400,
            failure_persistence: None,
            rng_seed: proptest::test_runner::RngSeed::Fixed(17),
            ..ProptestConfig::default()
        })]

        /// Cut, doubled and replaced parts of a valid source never panic.
        #[test]
        fn mutated_sources_are_read_or_refused(
            edits in prop::collection::vec((0..SOURCE.len(), 0..80_usize, "[ -~\n\u{e9}]{0,6}"), 1..6)
        ) {
            let mut text = SOURCE.to_string();
            for (at, length, with) in edits {
                let floor = |text: &str, mut at: usize| {
                    at = at.min(text.len());
                    while !text.is_char_boundary(at) { at -= 1; }
                    at
                };
                let start = floor(&text, at);
                let end = floor(&text, start + length);
                text.replace_range(start..end.max(start), &with);
            }
            if let Ok(unit) = parse(&text) {
                for contract in &unit.contracts {
                    prop_assert_eq!(text[contract.close..].chars().next(), Some('}'));
                }
            }
        }
    }
}

/// solc's answers for `storage.sol`, made with solc 0.8.30
/// (`outputSelection`: `storageLayout`, `evm.methodIdentifiers`).
mod against_solc {
    use std::collections::BTreeMap;

    use serde_json::Value;

    use super::super::interface::interface;
    use super::super::layout::layout;
    use super::super::scope::{Id, Sources};
    use crate::{GeneratedContract, TargetPlatform};

    pub(super) fn contract(name: &str, source: &str) -> GeneratedContract {
        GeneratedContract {
            name: name.to_string(),
            source: source.to_string(),
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        }
    }

    /// `(label, slot, offset, type)` of every variable, in our words.
    pub(super) fn places(sources: &Sources<'_>, id: Id) -> Result<Vec<String>, String> {
        let layout = layout(sources, id).map_err(|e| e.to_string())??;
        Ok(layout
            .variables
            .iter()
            .map(|v| {
                let name = &sources.contract(v.owner).members.variables[v.index].name;
                format!(
                    "{name} {} {} {}",
                    v.at.slot,
                    v.at.offset,
                    plain(&v.kind.name())
                )
            })
            .collect())
    }

    /// solc writes the signature of a function type and says `address payable`.
    pub(super) fn plain(name: &str) -> String {
        if name.starts_with("function") {
            "function".to_string()
        } else {
            name.replace("address payable", "address")
        }
    }

    pub(super) fn wanted(answer: &Value) -> Vec<String> {
        answer["layout"]
            .as_array()
            .expect("a layout")
            .iter()
            .map(|v| {
                let text = |key: &str| v[key].as_str().expect(key).to_string();
                format!(
                    "{} {} {} {}",
                    text("label"),
                    text("slot"),
                    v["offset"],
                    plain(&text("type"))
                )
            })
            .collect()
    }

    pub(super) fn selectors(
        sources: &Sources<'_>,
        id: Id,
    ) -> (BTreeMap<String, String>, Vec<String>) {
        let found = interface(sources, id).expect("an interface");
        let entries = found
            .entries
            .iter()
            .map(|e| {
                let selector = crate::evm::hex_literal(&e.selector)[2..].to_string();
                (e.signature.clone(), selector)
            })
            .collect();
        (entries, found.unknown)
    }

    #[test]
    fn places_and_selectors_are_those_of_the_compiler() {
        let answers: Vec<Value> =
            serde_json::from_str(include_str!("../../tests/fixtures/storage_solc.json"))
                .expect("the fixture");
        let source = contract("Packed", include_str!("../../tests/fixtures/storage.sol"));
        let sources = Sources::read([&source], "a test").expect("readable");
        assert_eq!(answers.len(), sources.ids().count());
        let mut variables = 0;
        for answer in &answers {
            let name = answer["contract"].as_str().expect("a name");
            let id = sources.find(0, name).expect(name);
            let wanted = wanted(answer);
            variables += wanted.len();
            assert_eq!(places(&sources, id), Ok(wanted), "{name}");
            let expected: BTreeMap<String, String> =
                serde_json::from_value(answer["selectors"].clone()).expect("selectors");
            assert_eq!(selectors(&sources, id), (expected, Vec::new()), "{name}");
        }
        assert!(variables > 40, "{variables}");
    }
}
