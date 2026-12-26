use super::*;
use proptest::prelude::*;

#[test]
fn ordinary_ids_keep_their_names() {
    assert_eq!(pascal_identifier("adult-rights"), "AdultRights");
    assert_eq!(pascal_identifier("adult_rights act"), "AdultRightsAct");
    assert_eq!(snake_identifier("Hello-World"), "hello_world");
}

#[test]
fn digits_reserved_words_and_empty_ids() {
    assert_eq!(pascal_identifier("2024-act"), "Statute2024Act");
    assert_eq!(snake_identifier("2024-act"), "statute_2024_act");
    assert_eq!(pascal_identifier("self"), "SelfStatute");
    assert_eq!(snake_identifier("contract"), "contract_statute");
    for empty in ["", "---", "民法"] {
        assert!(
            checked_name("x", &pascal_identifier(empty)).is_ok(),
            "{empty}"
        );
        assert!(
            checked_name("x", &snake_identifier(empty)).is_ok(),
            "{empty}"
        );
    }
}

#[test]
fn ids_that_lose_characters_stay_distinct() {
    let ids = ["民法709", "刑法709", "art.1", "art1", "art{1", "art§1"];
    assert!(check_distinct_identifiers(TargetPlatform::Solidity, ids).is_ok());
    assert!(check_distinct_identifiers(TargetPlatform::Move, ids).is_ok());
}

#[test]
fn a_collision_is_reported_with_both_ids() {
    let error = check_distinct_identifiers(TargetPlatform::Solidity, ["a-b", "a_b"])
        .map_err(|e| e.to_string());
    assert!(
        matches!(&error, Err(e) if e.contains("'a-b'") && e.contains("'a_b'")),
        "{error:?}"
    );
    // File systems and deployment tools that ignore case see one name.
    assert!(check_distinct_identifiers(TargetPlatform::Solidity, ["ab", "aB"]).is_err());
}

#[test]
fn comments_cannot_be_left() {
    assert_eq!(comment("x\n function steal() {}"), "x  function steal() {}");
    assert_eq!(
        comment("a */ selfdestruct /* b"),
        "a * / selfdestruct / * b"
    );
    assert_eq!(comment("\"\"\" evil"), "\" \" \" evil");
    assert_eq!(comment("@inheritdoc X"), "(at)inheritdoc X");
    assert!(!comment("a\u{202e}b\u{2028}c").contains(['\u{202e}', '\u{2028}']));
}

#[test]
fn addresses_are_checked_and_checksummed() {
    let good = "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"; // EIP-55 example
    assert_eq!(checked_address("oracle", good).ok().as_deref(), Some(good));
    assert_eq!(
        checked_address("oracle", &good.to_lowercase())
            .ok()
            .as_deref(),
        Some(good)
    );
    for bad in [
        "0x5AAeb6053F3E94C9b9A09f33669435E7Ef1BeAed",
        "0x12",
        "msg.sender",
        "",
    ] {
        assert!(checked_address("oracle", bad).is_err(), "{bad}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig { failure_persistence: None, rng_seed: proptest::test_runner::RngSeed::Fixed(17), ..ProptestConfig::default() })]

    #[test]
    fn every_id_gives_identifiers(id in ".{0,200}") {
        for name in [pascal_identifier(&id), snake_identifier(&id)] {
            prop_assert!(checked_name("name", &name).is_ok(), "{id:?} -> {name}");
        }
    }

    #[test]
    fn every_text_stays_in_its_place(text in r#"([\x00-\x7f]|\*/|"""|/\*|\PC){0,60}"#) {
        let c = comment(&text);
        prop_assert!(!c.chars().any(|c| c.is_control() || is_direction_control(c)));
        for delimiter in ["*/", "/*", "\"\"\"", "@"] {
            prop_assert!(!c.contains(delimiter), "{c:?}");
        }
        let q = quoted(&text);
        prop_assert!(q.is_ascii() && !q.contains('"') && !q.contains('\n'));
        prop_assert!(!rust_quoted(&text).contains('\n'));
    }
}
