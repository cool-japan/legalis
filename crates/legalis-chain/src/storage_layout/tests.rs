use super::*;
use crate::TargetPlatform;

fn contract(source: &str) -> GeneratedContract {
    GeneratedContract {
        name: "Case".to_string(),
        source: source.to_string(),
        platform: TargetPlatform::Solidity,
        abi: None,
        deployment_script: None,
    }
}

fn of(source: &str) -> StorageLayout {
    StorageLayout::of(&contract(source), &[]).expect(source)
}

/// `(kind, variable)` of every difference.
fn changes(old: &str, new: &str) -> Vec<(StorageChangeKind, String)> {
    compare_storage(&of(old), &of(new))
        .into_iter()
        .map(|c| (c.kind, c.variable))
        .collect()
}

#[test]
fn upgrades_that_keep_the_storage_pass() {
    let old = "contract Base { address owner; uint256[49] __gap; }
        enum E { A }
        contract Case is Base { uint128 a; mapping(uint => S) m; struct S { uint x; } E e; }";
    for new in [
        old.to_string(),
        // Behind the end, in the hole of the last slot.
        old.replace("E e; }", "E e; uint8 f; uint256 g; }"),
        // In the unused half of the slot of `a`.
        old.replace("uint128 a;", "uint128 a; uint128 b;"),
        // In the gap of the base, and in the hole before it.
        old.replace(
            "uint256[49] __gap;",
            "uint96 n; uint256 p; uint256[48] __gap;",
        ),
        // A struct behind a mapping grows.
        old.replace("{ uint x; }", "{ uint x; uint y; }"),
        // The same encoding.
        old.replace("address owner;", "IOwner owner;") + "interface IOwner {}",
        old.replace("enum E { A }", "enum E { A, B }"),
    ] {
        let found = compare_storage(&of(old), &of(&new));
        assert!(
            !found.iter().any(StorageChange::is_collision),
            "{new}: {found:?}"
        );
    }
}

#[test]
fn upgrades_that_misread_the_storage_are_found() {
    use StorageChangeKind::*;
    let old = "contract Case { uint256 a; uint256 b; uint128 c; S s; uint256[2] l; struct S { uint x; uint y; } }";
    for (from, to, wanted) in [
        (
            "uint256 a; uint256 b;",
            "uint256 b; uint256 a;",
            vec![(Moved, "Case.a"), (Moved, "Case.b")],
        ),
        ("uint256 a;", "int256 a;", vec![(Retyped, "Case.a")]),
        ("uint128 c;", "uint64 c;", vec![(Retyped, "Case.c")]),
        ("uint256 a;", "uint256 renamed;", vec![(Renamed, "Case.a")]),
        ("uint256 a;", "bytes32 other;", vec![(Replaced, "Case.a")]),
        (
            "uint x; uint y;",
            "uint y; uint x;",
            vec![(Retyped, "Case.s")],
        ),
        ("uint256[2] l;", "uint256[3] l;", vec![(Retyped, "Case.l")]),
        ("uint256[2] l;", "", vec![(Removed, "Case.l")]),
        (
            "uint128 c;",
            "uint128 c; uint256 d;",
            vec![(Moved, "Case.s"), (Moved, "Case.l")],
        ),
    ] {
        let new = old.replacen(from, to, 1);
        let found: Vec<_> = changes(old, &new);
        let wanted: Vec<_> = wanted
            .into_iter()
            .map(|(k, v)| (k, v.to_string()))
            .collect();
        assert_eq!(found[..wanted.len()], wanted, "{new}");
    }
    // A base that grows without a gap moves everything behind it.
    let old = "contract Base { uint256 z; } contract Case is Base { uint256 a; }";
    let found = changes(old, &old.replace("uint256 z;", "uint256 z; uint256 y;"));
    assert_eq!(found[0], (Moved, "Case.a".to_string()));
    // Another order of the bases.
    let found = changes(
        "contract A { uint256 a; } contract B { uint256 b; } contract Case is A, B {}",
        "contract A { uint256 a; } contract B { uint256 b; } contract Case is B, A {}",
    );
    assert_eq!(found.iter().filter(|(k, _)| *k == Moved).count(), 2);
}

#[test]
fn namespaces_are_followed() {
    let source = |members: &str, slot: &str| {
        format!(
            "contract Case {{
            /// @custom:storage-location erc7201:example.main
            struct Main {{ {members} }}
            bytes32 private constant MAIN = {slot};
            function _main() private pure returns (Main storage $) {{ assembly {{ $.slot := MAIN }} }} }}"
        )
    };
    // The example of the ERC-7201 specification.
    let right = "0x183a6125c38840424c4a85fa12bab2ab606c4b6d0e7cc73c0c06ba5300eab500";
    let old = of(&source("uint x; uint8 y;", right));
    assert!(old.variables.is_empty());
    assert_eq!(old.namespaces[0].slot, right);
    assert_eq!(old.namespaces[0].wrong_slot, None);
    assert_eq!(old.namespaces[0].variables[1].slot, "1");
    let grown = of(&source("uint x; uint8 y; uint8 z;", right));
    assert!(
        !compare_storage(&old, &grown)
            .iter()
            .any(StorageChange::is_collision)
    );
    let shifted = of(&source("uint8 y; uint x;", right));
    assert!(
        compare_storage(&old, &shifted)
            .iter()
            .any(StorageChange::is_collision)
    );
    let wrong = of(&source(
        "uint x; uint8 y;",
        &right.replace("eab500", "eab600"),
    ));
    assert!(wrong.namespaces[0].wrong_slot.is_some());
    assert!(
        compare_storage(&old, &wrong)
            .iter()
            .any(StorageChange::is_collision)
    );
    assert!(
        compare_storage(&old, &of("contract Case {}"))
            .iter()
            .any(StorageChange::is_collision)
    );
}

#[test]
fn an_unknown_base_is_not_guessed() {
    let child = contract("import \"./Base.sol\"; contract Case is Base { uint256 a; }");
    let error = StorageLayout::of(&child, &[]).expect_err("no layout without the base");
    assert!(error.is_not_configured(), "{error}");
    let base = GeneratedContract {
        name: "Base".to_string(),
        ..contract("contract Base { uint256 b; }")
    };
    let layout = StorageLayout::of(&child, &[base]).expect("a layout");
    assert_eq!(layout.variables[1].slot, "1");
}

#[test]
fn an_upgrade_report_says_what_collides() {
    let generator = crate::ContractGenerator::new(TargetPlatform::Solidity);
    let old = contract("contract Case { uint256 a; uint128 b; }");
    let new = contract("contract Case { uint128 b; uint256 a; }");
    let report = generator
        .generate_storage_upgrade_check(&old, &new, &[])
        .expect("a report");
    assert!(
        report.contains("Result: 2 collisions, do not upgrade"),
        "{report}"
    );
    assert!(
        report.contains(
            "- moved: Case.a: was uint256 at slot 0, byte 0, is uint256 at slot 1, byte 0"
        )
    );
    let report = generator
        .generate_storage_upgrade_check(&old, &old, &[])
        .expect("a report");
    assert!(report.contains("Result: every variable of the old version keeps its place"));
}
