use proptest::prelude::*;

use super::analyze_structure;
use crate::generate::tests::contracts::samples;
use crate::{GeneratedContract, TargetPlatform};

fn contract(platform: TargetPlatform, source: &str) -> GeneratedContract {
    GeneratedContract {
        name: "Sample".to_string(),
        source: source.to_string(),
        platform,
        abi: None,
        deployment_script: None,
    }
}

/// `(rule, line)` of what is found in the members of a contract, which begin
/// in line 2.
fn found(members: &str) -> Vec<(String, usize)> {
    let source = format!("contract Sample {{\n{members}\n}}");
    analyze_structure(&contract(TargetPlatform::Solidity, &source))
        .unwrap()
        .into_iter()
        .map(|f| (f.rule_id, f.line.unwrap()))
        .collect()
}

const WITHDRAW: &str = r#"mapping(address => uint256) public balances;
function withdraw() external {
    uint256 amount = balances[msg.sender];
    (bool ok, ) = msg.sender.call{value: amount}("");
    require(ok);
    balances[msg.sender] = 0;
}"#;

#[test]
fn a_write_after_a_call_is_found() {
    let expected = [("WRITE_AFTER_CALL".to_string(), 7)];
    assert_eq!(found(WITHDRAW), expected);
    for write in [
        "balances[msg.sender] -= amount;",
        "delete balances[msg.sender];",
        "balances[msg.sender]--;",
        "--balances[msg.sender];",
    ] {
        let source = WITHDRAW.replace("balances[msg.sender] = 0;", write);
        assert_eq!(found(&source), expected, "{write}");
    }
}

#[test]
fn a_safe_order_and_a_lock_are_not_reported() {
    let locked = WITHDRAW.replace("withdraw() external", "withdraw() external nonReentrant");
    assert_eq!(found(&locked), []);
    let first = WITHDRAW
        .replace("    balances[msg.sender] = 0;\n", "")
        .replace(
            "    (bool ok",
            "    balances[msg.sender] = 0;\n    (bool ok",
        );
    assert_eq!(found(&first), []);
    let read = WITHDRAW.replace(
        "balances[msg.sender] = 0;",
        "require(balances[msg.sender] == 0);",
    );
    assert_eq!(found(&read), []);
    let comment = WITHDRAW.replace("balances[msg.sender] = 0;", "// balances[msg.sender] = 0;");
    assert_eq!(found(&comment), []);
}

#[test]
fn calls_and_writes_are_followed_through_functions() {
    let source = r#"uint256 total;
function pay() external { _send(); _book(); }
function _send() private { token.transfer(msg.sender, total); }
function _book() private { total = 0; }"#;
    assert_eq!(found(source), [("WRITE_AFTER_CALL".to_string(), 5)]);
    // A function that calls itself ends, too.
    let circle = "uint256 n;\nfunction a() public { b(); }\nfunction b() public { a(); n++; }";
    assert_eq!(found(circle), []);
}

#[test]
fn a_role_that_anyone_can_change_is_found() {
    let source = |header: &str, body: &str| {
        format!(
            "address owner;\nmodifier onlyOwner() {{ require(msg.sender == owner); _; }}\n\
             function set(address next) {header} {{ {body} }}"
        )
    };
    let expected = [("UNPROTECTED_ROLE".to_string(), 4)];
    assert_eq!(found(&source("public", "owner = next;")), expected);
    assert_eq!(
        found(&source("external returns (bool done)", "owner = next;")),
        expected
    );
    // Naming the caller is no check.
    assert_eq!(
        found(&source(
            "public",
            "owner = next; emit OwnerSet(msg.sender, next);"
        )),
        expected
    );
    for (header, body) in [
        ("public onlyOwner", "owner = next;"),
        ("public", "require(owner == msg.sender); owner = next;"),
        ("public", "require(msg.sender == owner); owner = next;"),
        ("public", "require(isAdmin[msg.sender]); owner = next;"),
        ("public", "require(owner == _msgSender()); owner = next;"),
        ("internal", "owner = next;"),
        ("public", "require(owner != next);"),
    ] {
        assert_eq!(found(&source(header, body)), [], "{header} {body}");
    }
}

#[test]
fn a_result_that_nobody_checks_is_found() {
    let call = |statement: &str| {
        found(&format!(
            "function f(address a) external {{\n{statement}\n}}"
        ))
    };
    let expected = [("IGNORED_CALL_RESULT".to_string(), 3)];
    assert_eq!(call("a.call{value: 1}(\"\");"), expected);
    assert_eq!(call("payable(a).send(1);"), expected);
    for checked in [
        "(bool ok, ) = a.call{value: 1}(\"\"); require(ok);",
        "require(payable(a).send(1));",
        "if (!payable(a).send(1)) revert();",
        "string memory s = \"; a.call()\";",
    ] {
        assert_eq!(call(checked), [], "{checked}");
    }
}

#[test]
fn other_languages_are_not_analysed() {
    assert!(analyze_structure(&contract(TargetPlatform::Move, "contract A {}")).is_none());
    assert!(analyze_structure(&contract(TargetPlatform::Solidity, "")).is_none());
    assert!(analyze_structure(&contract(TargetPlatform::Solidity, "// contract A {}")).is_none());
}

#[test]
fn the_contracts_that_hold_funds_have_no_findings() {
    let mut checked = 0;
    for (file, source) in samples() {
        if [
            "amm",
            "perp",
            "options",
            "lend",
            "yield",
            "liquid",
            "stable",
            "rwa",
            "asset_",
            "evolve_",
            "auto_",
            "template_",
            "cross_chain_token",
            "cross_chain_nft",
            "cross_chain_pool",
            "cross_chain_layerzero",
            "cross_chain_axelar",
            "compliance_kyc",
        ]
        .iter()
        .any(|part| file.contains(part))
        {
            let findings = analyze_structure(&contract(TargetPlatform::Solidity, &source)).unwrap();
            assert!(findings.is_empty(), "{file}: {findings:#?}");
            checked += 1;
        }
    }
    assert_eq!(checked, 32);
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    #[test]
    fn changed_sources_do_not_panic(
        edits in prop::collection::vec((0..WITHDRAW.len(), prop::sample::select(vec![
            "{", "}", "(", ")", "[", "]", ";", "\"", "'", "/*", "*/", "//", "\\", ".", "=", "é", "",
            "function", "contract", "delete",
        ])), 1..8),
        cut in 0..WITHDRAW.len(),
    ) {
        let mut source = format!("contract A {{ {WITHDRAW} }}");
        for (at, text) in edits {
            if source.is_char_boundary(at) && source.is_char_boundary(at + 1) {
                source.replace_range(at..=at, text);
            }
        }
        let _ = analyze_structure(&contract(TargetPlatform::Solidity, &source));
        let mut end = cut.min(source.len());
        while !source.is_char_boundary(end) {
            end -= 1;
        }
        let _ = analyze_structure(&contract(TargetPlatform::Solidity, &source[..end]));
    }
}
