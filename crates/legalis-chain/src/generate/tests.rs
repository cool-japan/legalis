//! The generated sources: evaluated against the evaluator of legalis-core
//! for the infix languages, and compared with reviewed files for every
//! target.

pub(crate) mod contracts;
pub(crate) mod distant;
pub(crate) mod evm;
pub(crate) mod golden;
pub(crate) mod holders;
mod injection;
mod interpreter;
mod lifecycle;
mod operators;
mod reports;
mod stack;

use legalis_core::applicability::assess;
use proptest::prelude::*;

use crate::lowering::dialect::Language;
use crate::lowering::lower;
use crate::lowering::tests::{facts, statute};
use crate::{ContractGenerator, TargetPlatform};
use interpreter::Interpreter;

/// Every target.
pub(crate) const PLATFORMS: [TargetPlatform; 24] = [
    TargetPlatform::Solidity,
    TargetPlatform::RustWasm,
    TargetPlatform::Ink,
    TargetPlatform::Vyper,
    TargetPlatform::Move,
    TargetPlatform::Cairo,
    TargetPlatform::CosmWasm,
    TargetPlatform::Ton,
    TargetPlatform::Teal,
    TargetPlatform::Sway,
    TargetPlatform::Clarity,
    TargetPlatform::Noir,
    TargetPlatform::Leo,
    TargetPlatform::Circom,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::ArbitrumStylus,
    TargetPlatform::Solana,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::PolkadotAssetHub,
    TargetPlatform::AvalancheSubnet,
    TargetPlatform::Near,
];

/// The tests of a generated contract: what follows `opening` up to
/// `closing`, one per line, within the function named `function`.
fn tests_in<'s>(source: &'s str, function: &str, opening: &str, closing: &str) -> Vec<&'s str> {
    let body = &source[source.find(function).expect("the checking function")..];
    // Every generated function ends before the next `apply`.
    let body = &body[..body.find("apply").unwrap_or(body.len())];
    body.lines()
        .filter_map(|line| line.trim_start().strip_prefix(opening))
        .map(|rest| &rest[..rest.rfind(closing).expect("the end of a check")])
        .collect()
}

/// Whether the check of the generated contract accepts the facts, `None`
/// when they cannot be passed.
fn accepts(
    platform: TargetPlatform,
    statute: &legalis_core::Statute,
    facts: &crate::lowering::tests::Facts,
) -> Option<bool> {
    let source = match ContractGenerator::new(platform).generate(statute) {
        // Its numbers are `U256::from(5u64)`; what they mean is the same.
        Ok(contract) if platform == TargetPlatform::ArbitrumStylus => contract
            .source
            .replace("U256::from(", "(")
            .replace("u64)", ")"),
        Ok(contract) => contract.source,
        Err(e) if e.to_string().contains("a contract takes at most") => return None,
        Err(e) => panic!("{platform:?}: {e}"),
    };
    let (language, function, opening, closing) = match platform {
        TargetPlatform::Vyper => (Language::Vyper, "def check_eligibility", "assert ", ", \""),
        TargetPlatform::RustWasm
        | TargetPlatform::Near
        | TargetPlatform::ArbitrumStylus
        | TargetPlatform::Solana => (
            Language::Rust,
            "fn check_eligibility",
            "if !(",
            ") { return",
        ),
        TargetPlatform::Leo => (Language::Leo, "check_eligibility", "assert(", ");"),
        _ => (
            Language::Solidity,
            "function checkEligibility",
            "require(",
            ", \"",
        ),
    };
    let tests = tests_in(&source, function, opening, closing);
    let mut values = facts.inputs(&lower(statute, "test").expect("lowered").inputs)?;
    if let Some(time) = values.get("current_time").cloned() {
        values.insert("block.timestamp".to_string(), time);
    }
    Some(
        tests
            .iter()
            .all(|test| Interpreter::new(language, test, &values).truth()),
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1500,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    /// The contracts accept exactly when the statute applies.
    #[test]
    fn generated_contracts_agree_with_the_evaluator(
        statute in statute(false),
        facts in facts(),
    ) {
        let applies = assess(&statute, &facts.context()).applies();
        for platform in [
            TargetPlatform::Solidity,
            TargetPlatform::Vyper,
            TargetPlatform::Scroll,
            TargetPlatform::RustWasm,
            TargetPlatform::Near,
            TargetPlatform::ArbitrumStylus,
            TargetPlatform::Solana,
            TargetPlatform::Base,
            TargetPlatform::Leo,
        ] {
            if let Some(accepted) = accepts(platform, &statute, &facts) {
                prop_assert_eq!(accepted, applies, "{:?}: {}", platform,
                    ContractGenerator::new(platform).generate(&statute).unwrap().source);
            }
        }
    }

    /// The library, the child of OpenZeppelin contracts and the facet too.
    #[test]
    fn libraries_children_and_facets_agree_with_the_evaluator(
        statute in statute(false),
        facts in facts(),
    ) {
        let applies = assess(&statute, &facts.context()).applies();
        let generator = ContractGenerator::new(TargetPlatform::Solidity);
        let Some(mut values) = facts.inputs(&lower(&statute, "test").unwrap().inputs) else {
            return Ok(());
        };
        if let Some(time) = values.get("current_time").cloned() {
            values.insert("block.timestamp".to_string(), time);
        }
        let holds = |test: &str| Interpreter::new(Language::Solidity, test, &values).truth();
        if let Ok(modular) = generator.generate_modular(&statute) {
            let library = &modular.libraries[0].source;
            let (_, rest) = library.split_once("        return ").unwrap();
            let (rule, _) = rest.split_once(";\n").unwrap();
            prop_assert_eq!(holds(rule), applies, "{}", library);
        }
        let facet = format!("function checkEligibility{}", crate::to_pascal_case(&statute.id));
        let child = generator
            .generate_with_inheritance(&statute, &["Ownable"])
            .map(|c| (c.source, "function checkEligibility"));
        let facets = generator
            .generate_diamond(std::slice::from_ref(&statute))
            .map(|mut c| {
                // The check comes first; the owner's function follows it.
                let source = c.remove(1).source;
                let (check, _) = source.split_once("function setEligible").unwrap();
                (check.to_string(), facet.as_str())
            });
        for (source, function) in [child, facets].into_iter().flatten() {
            let tests = tests_in(&source, function, "require(", ", \"");
            prop_assert_eq!(tests.iter().all(|t| holds(t)), applies, "{}", source);
        }
    }

    /// Substring tests, which only the Rust family has.
    #[test]
    fn substring_tests_agree_with_the_evaluator(statute in statute(true), facts in facts()) {
        let applies = assess(&statute, &facts.context()).applies();
        if let Some(accepted) = accepts(TargetPlatform::RustWasm, &statute, &facts) {
            prop_assert_eq!(accepted, applies);
        }
    }
}

#[test]
fn a_solana_program_can_carry_its_id() {
    let g = ContractGenerator::new(TargetPlatform::Solana);
    let statute = &golden::statutes()[0];
    // The program of Associated Token Accounts: a real id.
    let id = "ATokenGPvbdGVxr1b2hvZbsiqW5xWH25efTNsLJA8knL";
    let known = g.generate_solana_with_id(statute, id).unwrap().source;
    assert!(known.contains(&format!("declare_id!(\"{id}\");")));
    assert!(!known.contains("REPLACE_WITH_PROGRAM_ID"));
    let unknown = g.generate_solana(statute).unwrap().source;
    assert_eq!(
        known.replace(id, "REPLACE_WITH_PROGRAM_ID"),
        unknown.replace(
            "// Run `anchor keys sync` to write the id of your program key pair here.\n",
            ""
        )
    );
    // Too short, too long, not base58, and a way out of the literal.
    for bad in [
        "",
        "abc",
        &format!("{id}11"),
        &id.replace('G', "0"),
        "\");x!(\"",
    ] {
        assert!(g.generate_solana_with_id(statute, bad).is_err(), "{bad}");
    }
}

#[test]
fn a_solana_script_deploys_to_the_configured_cluster() {
    let g = ContractGenerator::new(TargetPlatform::Solana);
    let program = g.generate(&golden::statutes()[0]).unwrap();
    let script = |network: &str| {
        g.generate_solana_deployment(
            &program,
            &crate::DeploymentConfig {
                network: network.to_string(),
                gas_limit: None,
                gas_price: None,
            },
        )
    };
    for (network, cluster) in [("mainnet-beta", "mainnet"), ("Localnet", "localnet")] {
        let text = script(network).unwrap();
        assert!(
            text.contains(&format!("--provider.cluster {cluster}\n")),
            "{text}"
        );
    }
    assert!(script("devnet; true").is_err());
}

#[test]
fn bases_that_cannot_be_inherited_are_refused() {
    let g = ContractGenerator::new(TargetPlatform::Solidity);
    let statute = &golden::statutes()[0];
    for bases in [
        vec!["token/ERC20/ERC20"],
        vec!["ERC721"],
        vec!["Ownable", "access/Ownable"],
    ] {
        assert!(
            g.generate_with_inheritance(statute, &bases).is_err(),
            "{bases:?}"
        );
    }
    let two = g
        .generate_with_inheritance(statute, &["Ownable2Step"])
        .unwrap();
    assert!(two.source.contains("constructor() Ownable(msg.sender)"));
    assert!(
        ContractGenerator::new(TargetPlatform::Vyper)
            .generate_diamond_proxy()
            .is_err_and(|e| e.is_unsupported())
    );
}
