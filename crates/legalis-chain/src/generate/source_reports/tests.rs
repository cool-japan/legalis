//! The reports on sources with known contents. The changed sources of
//! [`samples`] are reviewed files that solc compiled.

use super::cross_contract::check;
use super::dependencies::{cycles, dependencies, order};
use super::{Suggestion, apply, calldata, constants, dead_code, loops, storage};
use crate::solidity::scope::Sources;
use crate::*;

const REVIEW: &str = include_str!("../../../tests/fixtures/review.sol");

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

type Report = fn(&Sources<'_>) -> Vec<Suggestion>;

const REPORTS: [(&str, Report); 4] = [
    ("calldata", |sources| {
        let id = sources.find(0, "Register").unwrap();
        calldata::suggestions(sources, id).unwrap()
    }),
    ("constants", |sources| {
        let id = sources.find(0, "Register").unwrap();
        constants::suggestions(sources, id).unwrap()
    }),
    ("dead_code", |sources| {
        dead_code::suggestions(sources).unwrap()
    }),
    ("loops", |sources| {
        let id = sources.find(0, "Register").unwrap();
        loops::suggestions(sources, id).unwrap()
    }),
];

/// `(file, source)`: what the reports make of the fixture.
pub(crate) fn samples() -> Vec<(String, String)> {
    let review = contract("Register", REVIEW);
    let sources = Sources::read([&review], "a test").unwrap();
    let mut out: Vec<(String, String)> = REPORTS
        .iter()
        .map(|(name, report)| {
            let changed = apply(REVIEW, &report(&sources)).0;
            (format!("review_{name}.sol.txt"), changed)
        })
        .collect();
    out.push(("review_packing.sol.txt".to_string(), repacked(REVIEW)));
    out.push((
        "review_gaps.sol.txt".to_string(),
        solidity().generate_storage_gaps(&review, 50).unwrap(),
    ));
    out
}

/// The source with the variables of `Register` in the proposed order.
fn repacked(source: &str) -> String {
    let given = contract("Register", source);
    let sources = Sources::read([&given], "a test").unwrap();
    let id = sources.main(0).unwrap();
    let found = storage::contract_packing(&sources, id).unwrap();
    let variables = &sources.contract(id).members.variables;
    let mut order = found.order.expect("a shorter order").into_iter();
    let mut out = String::new();
    let mut at = 0;
    for variable in variables {
        out.push_str(&source[at..variable.span.start]);
        let with = if variable.storage == crate::solidity::ast::Storage::Regular {
            &variables[order.next().unwrap()]
        } else {
            variable
        };
        out.push_str(with.span.text(source));
        at = variable.span.end;
    }
    out.push_str(&source[at..]);
    out
}

/// `what` of every suggestion with and without a change.
fn split(all: &[Suggestion]) -> (Vec<String>, Vec<String>) {
    let of = |changes: bool| {
        all.iter()
            .filter(|s| s.edit.is_some() == changes)
            .map(|s| s.what.clone())
            .collect()
    };
    (of(true), of(false))
}

fn review(index: usize) -> (Vec<String>, Vec<String>) {
    let given = contract("Register", REVIEW);
    let sources = Sources::read([&given], "a test").unwrap();
    split(&REPORTS[index].1(&sources))
}

/// The first word of every line of a list.
fn first_words(all: &[String]) -> Vec<&str> {
    all.iter()
        .map(|s| s.split_whitespace().next().unwrap())
        .collect()
}

#[test]
fn parameters_that_are_only_read_can_be_calldata() {
    let (can, stay) = review(0);
    assert_eq!(
        can,
        [
            "text of digest can be `string calldata text`",
            "values of total can be `uint256[] calldata values`",
            "entry of add can be `Entry calldata entry`",
            "note of add can be `string calldata note`",
            "data of echo can be `bytes calldata data`",
        ]
    );
    let stay: Vec<&str> = stay
        .iter()
        .map(|s| s.split(" in line").next().unwrap())
        .collect();
    assert_eq!(
        stay,
        [
            "values of changed stays in memory: the function changes it, or assembly uses it",
            "values of aliased stays in memory: it is handed on as a reference",
            "values of passed stays in memory: it is handed on as a reference",
            "data of measured stays in memory: the function changes it, or assembly uses it",
            "values of nested stays in memory: it is handed on as a reference",
            "values of twice stays in memory: the function is also used from inside",
        ]
    );
}

#[test]
fn variables_that_nothing_writes_can_be_fixed() {
    let (can, notes) = review(1);
    let can: Vec<&str> = can.iter().map(|s| s.split(':').next().unwrap()).collect();
    assert_eq!(
        can,
        [
            "limit can be `constant`",
            "factor can be `constant`",
            "topic can be `constant`",
            "title can be `constant`",
            "created can be `immutable`",
            "chair can be `immutable`",
        ]
    );
    // `clerk` is assigned in a branch, `motto` and `keeper` change later.
    assert_eq!(first_words(&notes), ["never", "forgotten"]);
}

#[test]
fn every_way_to_write_keeps_a_variable() {
    for write in [
        "x = 2;",
        "x += 2;",
        "x++;",
        "--x;",
        "delete x;",
        "(x, y) = (1, 2);",
        "(, x) = f();",
        "assembly { sstore(x.slot, 1) }",
        "assembly { let s := x.slot sstore(s, 1) }",
        "address(0).delegatecall(\"\");",
        "Case.x = 3;",
        "if (y > 0) { while (true) { x = 1; } }",
        "try this.g() { x = 1; } catch { }",
    ] {
        let source = format!(
            "contract Case {{ uint x = 1; uint y; function g() public {{ y = 1; {write} }} }}"
        );
        let given = contract("Case", &source);
        let sources = Sources::read([&given], "a test").expect(&source);
        let id = sources.main(0).unwrap();
        let (can, _) = split(&constants::suggestions(&sources, id).unwrap());
        assert!(can.is_empty(), "{write}: {can:?}");
    }
    // A contract that inherits writes, and a pointer changes a string.
    for source in [
        "contract Case { uint x = 1; } contract D is Case { function g() public { x = 2; } }",
        "contract Case { string x = \"a\"; function g() public { bytes storage b = bytes(x); b[0] = 0; } }",
        "contract Case { string x = \"a\"; function g() public { bytes(x)[0] = 0; } }",
        "contract Case { string x = \"a\"; function g() public { h(x); } function h(string storage s) internal { bytes(s)[0] = 0; } }",
    ] {
        let given = contract("Case", source);
        let sources = Sources::read([&given], "a test").expect(source);
        let id = sources.main(0).unwrap();
        let (can, _) = split(&constants::suggestions(&sources, id).unwrap());
        assert!(can.is_empty(), "{source}: {can:?}");
    }
}

#[test]
fn what_nothing_uses_is_dead() {
    let (can, look) = review(2);
    assert_eq!(
        can,
        [
            "the function unusedShare of Fees is never used",
            "forgotten of Register is never used",
            "the modifier spare of Register is never used",
            "the function _dead of Register is never used",
            "the function _deadToo of Register is never used",
        ]
    );
    assert_eq!(
        look,
        [
            "the error NeverRaised of Register is never used",
            "the event NeverEmitted of Register is never used",
            "log of Register is written, but never read",
            "entries of Register is written, but never read",
        ]
    );
}

#[test]
fn code_that_something_else_may_use_is_not_called_dead() {
    let of = |source: &str| {
        let given = contract("Case", source);
        let sources = Sources::read([&given], "a test").expect(source);
        split(&dead_code::suggestions(&sources).unwrap())
    };
    // A hook of a base that is not here.
    let (can, look) = of(
        "import {ERC20} from \"@openzeppelin/contracts/token/ERC20/ERC20.sol\";\n\
         contract Case is ERC20 { function _update(address a, address b, uint256 v) internal override {} }",
    );
    assert!(can.is_empty() && look.len() == 1, "{can:?} {look:?}");
    // What only such a hook uses, and what only the documentation names.
    let (can, look) = of(
        "import {ERC20} from \"a.sol\";\nimport {IThing} from \"b.sol\";\n\
         contract Case is ERC20 { /// @inheritdoc IThing\n\
         function _update(address a) internal override { _free(a); } function _free(address a) private {} }",
    );
    assert!(can.is_empty() && look.len() == 1, "{can:?} {look:?}");
    // The private helper of an abstract contract without users.
    let (can, look) =
        of("abstract contract Case { function f() internal { _g(); } function _g() private {} }");
    assert!(can.is_empty() && look.is_empty(), "{can:?} {look:?}");
    // The hook of a base that is here runs through the base.
    let (can, look) = of(
        "abstract contract Base { function run() public { _hook(); } function _hook() internal virtual; }\n\
         contract Case is Base { function _hook() internal override {} }",
    );
    assert!(can.is_empty() && look.is_empty(), "{can:?} {look:?}");
    // Internal parts of a library or an abstract contract without users.
    for source in [
        "library Case { function f() internal {} }",
        "library Case { function f() internal { Case.g(); } function g() internal {} }",
        "abstract contract Case { uint internal x; function f() internal {} }",
    ] {
        assert_eq!(of(source), (Vec::new(), Vec::new()), "{source}");
    }
    // `using for`, `super`, and a function used as a value.
    let (can, look) = of(
        "library L { function plus(uint a) internal pure returns (uint) { return a + 1; } }\n\
         contract Base { function _go() internal virtual {} }\n\
         contract Case is Base { using L for uint; function _go() internal override { super._go(); }\n\
         function _pure() internal pure {} function run() external { function() internal pure p = _pure; p(); _go(); uint(1).plus(); } }",
    );
    assert!(can.is_empty() && look.is_empty(), "{can:?} {look:?}");
    let (can, _) = of(
        "import {A, B} from \"./A.sol\";\ncontract Case is A { function f() public override(A, B) {} }",
    );
    assert!(can.is_empty(), "{can:?}");
    let (can, _) =
        of("import {A, B} from \"./A.sol\";\nimport {C} from \"./C.sol\";\ncontract Case is A {}");
    assert_eq!(can, ["the import of C is not used"]);
}

#[test]
fn loops_are_counted_and_written_out() {
    let (can, look) = review(3);
    assert_eq!(
        can,
        [
            "a loop in fill runs 3 rounds and can be written out",
            "a loop in fill runs 4 rounds and can be written out",
            "a loop in fill runs 3 rounds and can be written out",
        ]
    );
    let expected = [
        "a loop in total: values is not a known constant",
        "a loop in fill: the number of rounds is not fixed: i is not a known constant",
        "a loop in others: the number of rounds is not fixed: n is not a known constant",
        "a loop in others runs 100 rounds, too many or too long to write out",
        "a loop in others runs 4 rounds at most; `break` or `continue` keeps it from being written out",
        "a loop in others: its body changes the counter",
    ];
    assert_eq!(look.len(), expected.len(), "{look:#?}");
    assert_eq!(look[1..], expected[1..]);
    assert!(look[0].starts_with("a loop in total: "));
}

#[test]
fn rounds_are_those_that_run() {
    // `(head, rounds)`, counted by hand.
    for (head, rounds) in [
        ("uint i = 0; i <= 3; i++", Some(4)),
        ("uint i; 3 > i; ++i", Some(3)),
        ("uint i = 10; i != 4; i = i - 2", Some(3)),
        ("int8 i = -2; i < 2; i += 1", Some(4)),
        ("uint i = 5; i < 5; i++", Some(0)),
        ("uint i = 1 << 2; i > 2 ** 1; i--", Some(2)),
        // These run into the end of the type.
        ("uint i = 3; i >= 0; i--", None),
        ("uint8 i = 250; i <= 255; i++", None),
        ("uint i = 0; i < 4; i += 0", None),
        ("uint i = 0; i != 5; i += 2", None),
    ] {
        let source =
            format!("contract Case {{ uint x; function f() public {{ for ({head}) x += 1; }} }}");
        let given = contract("Case", &source);
        let sources = Sources::read([&given], "a test").expect(&source);
        let id = sources.main(0).unwrap();
        let found = loops::suggestions(&sources, id).unwrap().remove(0);
        match rounds {
            Some(count) => assert!(
                found.what.contains(&format!("runs {count} rounds")),
                "{head}: {}",
                found.what
            ),
            None => assert!(found.edit.is_none(), "{head}: {}", found.what),
        }
    }
}

#[test]
fn packing_saves_the_slots_it_says() {
    let packing = |source: &str| {
        solidity()
            .generate_storage_packing_optimization(&contract("Case", source))
            .unwrap()
    };
    // By hand: 16 + 32 + 16 bytes are three slots, or two.
    let report = packing("contract Case { uint128 a; uint256 b; uint128 c; }");
    assert!(
        report.contains("take 3 slots now and 2 in this order, 1 fewer. No order needs fewer."),
        "{report}"
    );
    assert!(report.contains("uint256 b;\nuint128 a;") || report.contains("uint128 c;\nuint256 b;"));
    // Already as short as possible.
    let report = packing("contract Case { uint128 a; uint128 c; uint256 b; }");
    assert!(
        report.contains("take 2 slots in their present order"),
        "{report}"
    );
    // The first variable of the contract shares the slot of its base.
    let report = packing(
        "contract Base { address owner; }\n\
         contract Case is Base { uint256 a; uint96 b; }",
    );
    assert!(report.contains("take 2 slots now and 1"), "{report}");
    // 17 * 3 bytes need three slots although 51 bytes would fit into two.
    let report = packing("contract Case { bytes17 a; bytes17 b; bytes17 c; }");
    assert!(
        report.contains("No order can need fewer than 2; a shorter one than this was not found."),
        "{report}"
    );
    let report = packing("contract Case { struct S { bool a; uint256 b; bool c; } }");
    assert!(
        report.contains("The members of S take 3 slots now and 2"),
        "{report}"
    );
    let report = packing("import \"./Base.sol\"; contract Case is Base { uint8 a; }");
    assert!(report.contains("the start is not known"), "{report}");
}

#[test]
fn a_gap_fills_the_reservation() {
    let gaps =
        |source: &str, size| solidity().generate_storage_gaps(&contract("Case", source), size);
    let source = "library L { }\ncontract Case { uint128 a; uint128 b; uint256 c; } // } end";
    let out = gaps(source, 50).unwrap();
    assert!(out.contains("uint256[48] private __gap;"), "{out}");
    assert!(out.ends_with("} // } end"));
    assert_eq!(places(&out).last().map(String::as_str), Some("__gap 2"));
    // Unknown bases do not matter: the gap counts the slots of the contract.
    assert!(
        gaps("contract Case is Other { uint a; }", 50)
            .unwrap()
            .contains("uint256[49]")
    );
    assert!(gaps(&out, 50).is_err(), "a second gap");
    assert!(gaps(source, 2).is_err(), "no room");
    assert!(
        gaps("contract Case { Other a; }", 50).is_err(),
        "unknown size"
    );
    assert!(gaps("contract Case {", 50).is_err());
}

/// `name slot` of every variable.
fn places(source: &str) -> Vec<String> {
    let layout = storage_layout::StorageLayout::of(&contract("Case", source), &[]).unwrap();
    layout
        .variables
        .iter()
        .map(|v| format!("{} {}", v.name, v.slot))
        .collect()
}

#[test]
fn dependencies_are_ordered_and_cycles_named() {
    let set = [
        contract(
            "App",
            "import \"./Store.sol\";\nimport {Math2} from \"../lib/Math2.sol\";\nimport \"./Gone.sol\";\n\
             import \"@openzeppelin/contracts/access/Ownable.sol\";\n\
             contract App is Ownable { function f() public { new Store(); Math2.twice(1); } }",
        ),
        contract(
            "Store",
            "import {IApp} from \"./IApp.sol\"; contract Store { IApp app; }",
        ),
        contract(
            "Math2",
            "library Math2 { function twice(uint a) public pure returns (uint) { return 2 * a; } }",
        ),
        contract("IApp", "interface IApp { function f() external; }"),
    ];
    let sources = Sources::read(&set, "a test").unwrap();
    let found = dependencies(&sources);
    assert_eq!(
        found.missing,
        ["App imports ./Gone.sol, which was not supplied"]
    );
    assert_eq!(found.external.len(), 1);
    assert!(cycles(4, &found).is_empty());
    let place = |wanted: usize| {
        order(&sources, &found)
            .unwrap()
            .iter()
            .position(|unit| *unit == wanted)
            .unwrap()
    };
    assert!(place(3) < place(1) && place(1) < place(0) && place(2) < place(0));
    let report = solidity().generate_dependency_resolution(&set).unwrap();
    assert!(report.contains("c0 -->|creates| c1;"), "{report}");
    assert!(report.contains("c0 -->|is linked to| c2;"), "{report}");
    assert!(report.contains("App (link Math2, which must be deployed first)"));
    assert!(!report.contains("No circular dependency, and no missing"));

    let ring = [
        contract("A", "import \"./B.sol\"; contract A { B b; }"),
        contract("B", "import \"./C.sol\"; contract B { C c; }"),
        contract("C", "import \"./A.sol\"; contract C { A a; }"),
        contract("D", "import \"./A.sol\"; contract D { A a; }"),
    ];
    let report = solidity().generate_dependency_resolution(&ring).unwrap();
    assert!(
        report.contains("circular dependency among A, B, C\n"),
        "{report}"
    );
    assert!(report.contains("4. D"), "{report}");
    let twice = [ring[0].clone(), ring[0].clone()];
    assert!(solidity().generate_dependency_resolution(&twice).is_err());
}

const TOKEN: &str = "contract Token {
    mapping(address => uint256) public balanceOf;
    function transfer(address to, uint256 amount) external returns (bool) { return true; }
    function mint(address to) external {}
    function price() external returns (uint256) { return 1; }
    function buy() external {}
}";

fn checked(caller: &str) -> (Vec<String>, Vec<String>, Vec<String>) {
    let set = [contract("Caller", caller), contract("Token", TOKEN)];
    let sources = Sources::read(&set, "a test").expect(caller);
    let found = check(&sources).unwrap();
    (found.mismatches, found.unknown, found.checked)
}

#[test]
fn interfaces_are_compared_with_their_contracts() {
    let with = |function: &str| {
        checked(&format!(
            "interface IToken {{ {function} }} contract Caller {{ IToken t; }}"
        ))
        .0
    };
    for good in [
        "function transfer(address a, uint b) external returns (bool);",
        "function balanceOf(address) external view returns (uint256);",
        "function price() external returns (uint256);",
    ] {
        assert_eq!(with(good), Vec::<String>::new(), "{good}");
    }
    for (bad, why) in [
        (
            "function transfer(address a, uint128 b) external returns (bool);",
            "Token has transfer(address,uint256)",
        ),
        (
            "function burn(uint a) external;",
            "Token has no such function",
        ),
        (
            "function mint(address a) external returns (bool);",
            "returns (bool) in",
        ),
        (
            "function price() external view returns (uint256);",
            "is read-only in",
        ),
        ("function buy() external payable;", "takes ether in"),
    ] {
        let found = with(bad);
        assert!(
            found.len() == 1 && found[0].contains(why),
            "{bad}: {found:?}"
        );
    }
    // A base that is not here may have the function.
    let set = [
        contract(
            "ICase",
            "interface ICase { function owner() external view returns (address); }",
        ),
        contract("Case", "contract Case is Ownable { }"),
    ];
    let found = check(&Sources::read(&set, "a test").unwrap()).unwrap();
    assert!(found.mismatches.is_empty(), "{:?}", found.mismatches);
    assert!(found.unknown.iter().any(|u| u.contains("Ownable")));
}

#[test]
fn encoded_calls_are_checked() {
    let with = |call: &str| {
        checked(&format!(
            "interface IToken {{ function transfer(address a, uint b) external returns (bool); }}\n\
             contract Caller {{ address who; uint8 small; string text; IToken token;\n\
             function f(address t, uint256 n, int256 s) public {{ {call} }} }}"
        ))
    };
    for good in [
        "t.call(abi.encodeWithSignature(\"transfer(address,uint256)\", who, n));",
        "t.call(abi.encodeWithSignature(\"transfer(address,uint256)\", msg.sender, small));",
        "t.call(abi.encodeWithSelector(IToken.transfer.selector, who, 5));",
        "token.transfer(who, n);",
        "IToken(t).transfer(who, n);",
    ] {
        let (bad, ..) = with(good);
        assert!(bad.is_empty(), "{good}: {bad:?}");
    }
    for (bad, why) in [
        (
            "t.call(abi.encodeWithSignature(\"transfer(address,uint)\", who, n));",
            "canonical",
        ),
        (
            "t.call(abi.encodeWithSignature(\"transfer(address, uint256)\", who, n));",
            "canonical",
        ),
        (
            "t.call(abi.encodeWithSignature(\"transfer(address,uint256)\", who));",
            "takes 2 arguments, 1 are encoded",
        ),
        (
            "t.call(abi.encodeWithSignature(\"transfer(address,uint256)\", n, who));",
            "argument 1 of transfer(address,uint256) is encoded as uint256",
        ),
        (
            "t.call(abi.encodeWithSelector(IToken.transfer.selector, who, text));",
            "argument 2 of transfer(address,uint256) is encoded as string",
        ),
        (
            "t.call(abi.encodeWithSelector(IToken.transfer.selector, who, s));",
            "is encoded as int256",
        ),
        ("token.burn(n);", "IToken has no function burn"),
        ("token.transfer(who);", "does not take 1 arguments"),
    ] {
        let (found, ..) = with(bad);
        assert!(
            found.len() == 1 && found[0].contains(why),
            "{bad}: {found:?}"
        );
    }
    let (bad, open, _) = with("t.call(abi.encodeWithSignature(\"burn(uint256)\", n));");
    assert!(bad.is_empty());
    assert!(
        open.iter()
            .any(|o| o.contains("no supplied contract has burn(uint256)"))
    );
}

#[test]
fn other_languages_are_refused() {
    let vyper = GeneratedContract {
        platform: TargetPlatform::Vyper,
        ..contract("Case", "owner: public(address)")
    };
    let g = solidity();
    for result in [
        g.generate_storage_collision_check(&vyper),
        g.generate_storage_gaps(&vyper, 50),
        g.generate_storage_packing_optimization(&vyper),
        g.generate_loop_unrolling_suggestions(&vyper),
        g.generate_calldata_memory_optimization(&vyper),
        g.generate_constant_propagation(&vyper),
        g.generate_dead_code_elimination(&vyper),
        g.generate_dependency_resolution(std::slice::from_ref(&vyper)),
        g.generate_cross_contract_verification(std::slice::from_ref(&vyper)),
    ] {
        assert!(result.is_err_and(|e| e.is_unsupported()));
    }
}

#[test]
fn an_order_is_given_only_when_there_is_one() {
    let generator = solidity();
    let store = contract("Store", "contract Store {}");
    let app = contract(
        "App",
        "import \"./Store.sol\"; contract App { function f() public { new Store(); } }",
    );
    let set = [app.clone(), store];
    assert_eq!(generator.deployment_order(&set).unwrap(), ["Store", "App"]);
    // The text of a comment is no dependency.
    let quiet = [
        contract("A", "// needs B\ncontract A {}"),
        contract("B", "contract B {}"),
    ];
    assert_eq!(generator.deployment_order(&quiet).unwrap(), ["A", "B"]);

    let ring = [
        contract("A", "import \"./B.sol\"; contract A { B b; }"),
        contract("B", "import \"./A.sol\"; contract B { A a; }"),
    ];
    let error = generator.deployment_order(&ring).unwrap_err().to_string();
    assert!(error.contains("A, B"), "{error}");
    let error = generator
        .deployment_order(std::slice::from_ref(&app))
        .unwrap_err()
        .to_string();
    assert!(error.contains("./Store.sol"), "{error}");
    assert!(
        generator
            .deployment_order(&[app.clone(), app.clone()])
            .is_err()
    );
}

#[test]
fn a_graph_shows_what_the_sources_declare() {
    let set = [
        contract(
            "Fund",
            "import \"./Base.sol\"; import \"./Rates.sol\"; import \"@openzeppelin/contracts/a.sol\";\n\
             // library in name only\ncontract Fund is Base { function f() public { Rates.of(1); } }",
        ),
        contract("Base", "abstract contract Base {}"),
        contract(
            "Rates",
            "library Rates { function of(uint a) public pure returns (uint) { return a; } }",
        ),
    ];
    let graph = solidity()
        .generate_contract_graph_visualization(&set)
        .unwrap();
    for line in [
        "    c0[\"Fund\"]:::contract\n",
        "    c2[\"Rates\"]:::library\n",
        "    c0 -.->|inherits from| c1\n",
        "    c0 -->|is linked to| c2\n",
        "- **Contracts**: 1\n- **Abstract contracts**: 1\n- **Libraries**: 1\n- **Interfaces**: 0\n",
        "- from a package: `@openzeppelin/contracts/a.sol`\n",
    ] {
        assert!(graph.contains(line), "{line}\n{graph}");
    }
}

#[test]
fn an_outline_reads_declarations_not_lines() {
    let source = "import {A} from \"./dir/A.sol\"; import \"@x/B.sol\";
        interface I {}
        contract C is A,
            I {
            uint256 public
                total;
            uint256 constant FIXED = 1; address immutable set;
            string note = \"uint256 public fake; is Fake {\";
            /* bytes32 public hidden; to.call(\"\") */
            modifier m(address to) { (bool a, ) = to.staticcall(\"\"); require(a); _; }
            function pay(address payable to) external {
                (bool ok, ) = to.call{value: 1}(\"\"); require(ok);
            }
        }";
    let outline = SourceOutline::of(source).unwrap();
    assert_eq!(outline.imports, ["A", "B"]);
    assert_eq!(outline.bases, ["A", "I"]);
    assert_eq!(outline.storage_variables.len(), 2, "{outline:?}");
    assert!(outline.storage_variables[0].contains("total"));
    assert!(outline.storage_variables[1].contains("note"));
    let mut calls = outline.low_level_calls.clone();
    calls.sort();
    assert_eq!(calls, ["to.call{value: 1}(\"\")", "to.staticcall(\"\")"]);
    assert!(SourceOutline::of("@external\ndef f(): pass").is_err());
}
