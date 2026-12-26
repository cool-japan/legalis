//! Every ABI is compared with the one of a compiler, which
//! `tests/fixtures/compiled_abi.json` keeps with the digest of the source:
//! solc 0.8.30 with OpenZeppelin 5.6.1, and vyper 0.3.10.
//!
//! Three things are left out there because the ABI of a generated contract does
//! not have them or a caller cannot tell: the errors of the libraries that a
//! contract calls, the empty `outputs` of the constructor of Vyper, and
//! names of parameters that the source does not give (`arg0`).

use std::collections::BTreeSet;

use serde_json::Value;

use super::of;
use crate::TargetPlatform;
use crate::evm::{hex_literal, keccak};
use crate::generate::tests::contracts::with_abi;

const COMPILED: &str = include_str!("../../../tests/fixtures/compiled_abi.json");

/// A parameter: type, `indexed`, name; the members of a struct in brackets.
fn parameter(value: &Value, vyper: bool) -> String {
    let kind = value["type"].as_str().unwrap();
    let mut out = match value["components"].as_array() {
        Some(members) => {
            let members: Vec<_> = members.iter().map(|m| parameter(m, vyper)).collect();
            kind.replacen("tuple", &format!("({})", members.join(",")), 1)
        }
        None => kind.to_string(),
    };
    if value["indexed"] == true {
        out.push_str(" indexed");
    }
    let name = value["name"].as_str().unwrap();
    let given = !(vyper && name.starts_with("arg"));
    if given && !name.is_empty() {
        out.push(' ');
        out.push_str(name);
    }
    out
}

/// An entry of an ABI in one line.
fn line(entry: &Value, vyper: bool) -> String {
    let list = |what: &str| -> String {
        let all = entry[what].as_array().into_iter().flatten();
        let all: Vec<_> = all.map(|p| parameter(p, vyper)).collect();
        all.join(", ")
    };
    let kind = entry["type"].as_str().unwrap();
    let mut out = format!(
        "{kind} {}({})",
        entry["name"].as_str().unwrap_or(""),
        list("inputs")
    );
    if let Some(mutability) = entry["stateMutability"].as_str() {
        out.push(' ');
        out.push_str(mutability);
    }
    if kind == "function" {
        out.push_str(&format!(" returns ({})", list("outputs")));
    }
    if entry["anonymous"] == true {
        out.push_str(" anonymous");
    }
    out
}

fn lines(abi: &str, vyper: bool) -> BTreeSet<String> {
    let entries: Vec<Value> = serde_json::from_str(abi).unwrap();
    entries.iter().map(|entry| line(entry, vyper)).collect()
}

#[test]
fn the_abis_are_those_of_the_compilers() {
    let compiled: Value = serde_json::from_str(COMPILED).unwrap();
    let compiled = compiled.as_object().unwrap();
    let contracts = with_abi();
    assert_eq!(contracts.len(), compiled.len());
    for (file, contract) in &contracts {
        let expected = &compiled[file];
        assert_eq!(
            expected["source"].as_str().unwrap(),
            hex_literal(&keccak(contract.source.as_bytes())),
            "{file} changed: compile it again (write_the_contracts_for_the_compilers)"
        );
        let expected: BTreeSet<String> = expected["abi"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry.as_str().unwrap().to_string())
            .collect();
        let vyper = contract.platform == TargetPlatform::Vyper;
        assert_eq!(
            lines(contract.abi.as_deref().unwrap(), vyper),
            expected,
            "{file}"
        );
    }
    assert!(contracts.len() > 100);
}

/// As solc 0.8.30 names them.
#[test]
fn getters_have_the_names_of_their_mappings() {
    let source = "contract M { struct P { uint256 a; uint256[] b; }
        mapping(uint256 k => uint256[] v) public x;
        mapping(uint256 k => mapping(address => bool ok) inner) public y;
        mapping(uint256 k => mapping(address h => bool) inner) public z;
        mapping(uint256 k => P p) public q;
        mapping(uint256 k => bool v)[3] public r; }";
    let abi = of(source, "M", TargetPlatform::Solidity).unwrap();
    let found = lines(&abi, false);
    for line in [
        "function x(uint256 k, uint256) view returns (uint256 v)",
        "function y(uint256 k, address) view returns (bool ok)",
        "function z(uint256 k, address h) view returns (bool)",
        "function q(uint256 k) view returns (uint256 a)",
        "function r(uint256, uint256 k) view returns (bool v)",
    ] {
        assert!(found.contains(line), "{line}: {found:#?}");
    }
}

/// Writes them to `legalis-chain-contracts` in the directory for temporary
/// files, each with its ABI and its name.
#[test]
#[ignore = "writes files for solc and vyper"]
fn write_the_contracts_for_the_compilers() {
    let folder = std::env::temp_dir().join("legalis-chain-contracts");
    std::fs::create_dir_all(&folder).unwrap();
    for (file, contract) in with_abi() {
        let file = file.trim_end_matches(".txt").to_string();
        std::fs::write(folder.join(&file), &contract.source).unwrap();
        std::fs::write(folder.join(format!("{file}.abi")), contract.abi.unwrap()).unwrap();
        std::fs::write(folder.join(format!("{file}.name")), &contract.name).unwrap();
    }
}

#[test]
fn what_is_not_in_the_source_is_an_error() {
    for (source, platform) in [
        ("contract A is Unknown {}", TargetPlatform::Solidity),
        (
            "contract A { function f(Unknown x) external {} }",
            TargetPlatform::Solidity,
        ),
        ("contract A {", TargetPlatform::Solidity),
        (
            "@external\ndef f(x: Unknown):\n    pass\n",
            TargetPlatform::Vyper,
        ),
    ] {
        assert!(of(source, "A", platform).is_err(), "{source}");
    }
}
