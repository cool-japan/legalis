//! The generated contracts were run in Foundry: panels drawn by lot, votes
//! with and without a majority, absent arbitrators, appeals up to a pool that
//! is too small, arbitrable contracts that refuse a ruling, payments in ether
//! and in tokens. What is checked here is that the interfaces stay those of
//! the published sources, and what is refused.

use serde_json::Value;

use crate::generate::tests::contracts::dispute;
use crate::solidity::ast::Mutability;
use crate::solidity::interface::interface;
use crate::solidity::scope::{Sources, Type};
use crate::*;

const PUBLISHED: &str = include_str!("../../../tests/fixtures/arbitrator_selectors.json");

fn court(arbitration_type: ArbitrationType) -> DecentralizedArbitrationConfig {
    DecentralizedArbitrationConfig {
        arbitration_type,
        ..DecentralizedArbitrationConfig::default()
    }
}

fn generate(config: &DecentralizedArbitrationConfig) -> ChainResult<GeneratedContract> {
    ContractGenerator::new(TargetPlatform::Solidity).generate_arbitration_contract("Court", config)
}

#[test]
fn courts_have_the_published_interfaces() {
    let published: Value = serde_json::from_str(PUBLISHED).unwrap();
    for (court_type, key) in [
        (ArbitrationType::Kleros, "kleros"),
        (ArbitrationType::AragonCourt, "aragon"),
    ] {
        let mut contract = generate(&court(court_type)).unwrap();
        // The type of the token comes from OpenZeppelin.
        contract.source.push_str("\ninterface IERC20 {}\n");
        let sources = Sources::read([&contract], "a test").unwrap();
        for name in ["IArbitrator", "IArbitrable"] {
            let found = interface(&sources, sources.find(0, name).unwrap()).unwrap();
            let expected = published[key][name].as_object().unwrap();
            assert_eq!(found.entries.len(), expected.len(), "{key} {name}");
            for entry in &found.entries {
                let of = &expected[&entry.signature];
                assert_eq!(
                    of["selector"],
                    format!("0x{:08x}", u32::from_be_bytes(entry.selector)),
                    "{}",
                    entry.signature
                );
                let returns: Vec<String> = entry
                    .returns
                    .iter()
                    .map(|r| Type::abi(r).unwrap())
                    .collect();
                assert_eq!(of["returns"], returns.join(","), "{}", entry.signature);
                let mutability = match entry.mutability {
                    Mutability::View => "view",
                    Mutability::Payable => "payable",
                    Mutability::Pure => "pure",
                    Mutability::Nonpayable => "nonpayable",
                };
                assert_eq!(of["mutability"], mutability, "{}", entry.signature);
            }
        }
    }
}

#[test]
fn courts_that_cannot_work_are_refused() {
    use ArbitrationType::{AragonCourt, Custom, Kleros, MultiSig};
    for arbitration_type in [Custom, Kleros, AragonCourt, MultiSig] {
        let base = court(arbitration_type);
        for (num_arbitrators, evidence_period) in [(0, 10), (32, 10), (3, 0)] {
            let error = generate(&DecentralizedArbitrationConfig {
                num_arbitrators,
                evidence_period,
                ..base.clone()
            })
            .unwrap_err();
            assert!(!error.is_unsupported(), "{error}");
        }
        let free = generate(&DecentralizedArbitrationConfig {
            min_arbitrator_stake: 0,
            ..base.clone()
        });
        assert_eq!(free.is_ok(), arbitration_type == MultiSig);
        let vyper = ContractGenerator::new(TargetPlatform::Vyper);
        let error = vyper.generate_arbitration_contract("Court", &base);
        assert!(error.unwrap_err().is_unsupported());
        for appeal_enabled in [true, false] {
            let contract = generate(&DecentralizedArbitrationConfig {
                appeal_enabled,
                ..base.clone()
            })
            .unwrap();
            assert!(!contract.source.contains("__"), "{}", contract.source);
            // The interface of ERC-792 always has an appeal; it is refused.
            if arbitration_type != Kleros {
                assert_eq!(contract.source.contains("function appeal("), appeal_enabled);
            }
            assert_eq!(
                contract.source.contains("MAX_APPEALS = 0;"),
                !appeal_enabled
            );
        }
    }
}

#[test]
fn a_model_has_no_last_word() {
    for platform in [TargetPlatform::Solidity, TargetPlatform::Vyper] {
        let generator = ContractGenerator::new(platform);
        let mut config = dispute("rent", None);
        config.resolution_threshold = 101;
        assert!(
            generator
                .generate_dispute_resolution_contract(&config)
                .is_err()
        );
        config.resolution_threshold = 100;
        config.escalation_address = Some("0x12".to_string());
        assert!(
            generator
                .generate_dispute_resolution_contract(&config)
                .is_err()
        );
        config.escalation_address = None;
        config.allow_appeal = false;
        config.evidence_types.clear();
        let source = generator
            .generate_dispute_resolution_contract(&config)
            .unwrap()
            .source;
        assert!(!source.replace("__init__", "").contains("__"), "{source}");
        assert!(source.contains("0 is any evidence"));
    }
    let error = ContractGenerator::new(TargetPlatform::Move)
        .generate_dispute_resolution_contract(&dispute("rent", None))
        .unwrap_err();
    assert!(error.is_unsupported());
}
