//! Statutes whose texts try to leave the place they are written to.

use legalis_core::{ComparisonOp, Condition, Effect, EffectType, RegionType, Statute};
use proptest::prelude::*;

use super::PLATFORMS;
use crate::{ContractGenerator, TargetPlatform, ZkCircuitConfig, ZkProofSystem};

/// Something that can only appear in a source if a text escaped.
pub(super) const PAYLOADS: [&str; 9] = [
    "x\nINJECTED",
    "x\r\nINJECTED",
    "x\u{2028}INJECTED\u{85}INJECTED",
    "x */ INJECTED /*",
    "\"\"\"\nINJECTED\n\"\"\"",
    "x\"); INJECTED; //",
    "x -} INJECTED {-",
    "{ INJECTED(); } contract Y",
    "x\\\nINJECTED",
];

fn statute(text: &str) -> Statute {
    let mut statute = Statute::new(text, text, Effect::new(EffectType::StatusChange, text));
    statute.preconditions = vec![
        Condition::Age {
            operator: ComparisonOp::GreaterOrEqual,
            value: 18,
        },
        Condition::HasAttribute {
            key: text.to_string(),
        },
        Condition::Percentage {
            operator: ComparisonOp::LessThan,
            value: 5,
            context: text.to_string(),
        },
        Condition::Geographic {
            region_type: RegionType::City,
            region_id: text.to_string(),
        },
    ];
    statute
}

/// The source without its comments: what the compiler reads.
fn code(platform: TargetPlatform, source: &str) -> String {
    let markers: &[&str] = match platform {
        TargetPlatform::Vyper => &["#"],
        TargetPlatform::Ton | TargetPlatform::Clarity => &[";;"],
        _ => &["//"],
    };
    source
        .lines()
        .map(|line| {
            markers
                .iter()
                .filter_map(|marker| line.find(marker))
                .min()
                .map_or(line, |at| &line[..at])
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What is left of a hostile text outside comments is an identifier: a run
/// of letters without the punctuation that would make it code.
fn assert_inert(platform: TargetPlatform, source: &str, plain: &str) {
    let hostile = code(platform, source);
    let honest = code(platform, plain);
    assert_eq!(
        hostile.lines().count(),
        honest.lines().count(),
        "{platform:?}: a line was added\n{source}"
    );
    let shape = |text: &str| -> String {
        text.chars()
            .filter(|c| !c.is_alphanumeric() && *c != '_')
            .collect()
    };
    assert_eq!(shape(&hostile), shape(&honest), "{platform:?}\n{source}");
}

#[test]
fn hostile_titles_ids_and_keys_stay_inert_on_every_target() {
    for platform in PLATFORMS {
        let generator = ContractGenerator::new(platform);
        // Punctuation in the honest text gives it digested names too.
        let plain = generator.generate(&statute("x.y")).unwrap().source;
        for payload in PAYLOADS {
            let contract = generator.generate(&statute(payload)).unwrap();
            assert_inert(platform, &contract.source, &plain);
            crate::ident::checked_name("contract", &contract.name).unwrap();
        }
    }
}

#[test]
fn hostile_texts_stay_inert_in_the_other_statute_generators() {
    let generator = ContractGenerator::new(TargetPlatform::Solidity);
    let config = ZkCircuitConfig {
        recursive: false,
        constraint_count: None,
        proof_system: ZkProofSystem::Groth16,
        public_inputs: true,
        private_inputs: true,
    };
    let all = |text: &str| {
        let statute = statute(text);
        let modular = generator.generate_modular(&statute).unwrap();
        let mut sources = vec![
            modular.main_contract.source,
            modular.interface.unwrap().source,
            modular.libraries[0].source.clone(),
            generator
                .generate_solidity_with_inheritance(&statute, &["access/Ownable"])
                .unwrap()
                .source,
            generator
                .generate_zksnark_circuit(&statute, &config)
                .unwrap()
                .source,
        ];
        sources.extend(
            generator
                .generate_solidity_diamond(&[statute])
                .unwrap()
                .into_iter()
                .map(|c| c.source),
        );
        sources
    };
    let plain = all("x.y");
    for payload in PAYLOADS {
        for (hostile, plain) in all(payload).iter().zip(&plain) {
            assert_inert(TargetPlatform::Solidity, hostile, plain);
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 200,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    /// Values of text conditions, which are written as string literals.
    #[test]
    fn any_text_is_inert(text in "\\PC{0,20}|[\\x00-\\x7f]{1,20}") {
        let with = |value: &str| {
            let mut statute = Statute::new("a", "A", Effect::new(EffectType::Grant, ""));
            statute.preconditions = vec![Condition::AttributeEquals {
                key: "k".to_string(),
                value: value.to_string(),
            }];
            statute
        };
        for platform in PLATFORMS {
            let generator = ContractGenerator::new(platform);
            match generator.generate(&with(&text)) {
                Ok(contract) => {
                    let plain = generator.generate(&with("v")).unwrap();
                    prop_assert_eq!(
                        contract.source.lines().count(),
                        plain.source.lines().count(),
                        "{:?}", platform
                    );
                }
                // Cairo literals are ASCII, FunC and Leo have limits.
                Err(error) => prop_assert!(error.is_unsupported(), "{}", error),
            }
        }
    }
}
