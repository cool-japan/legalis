//! Values that the adaptive contracts took in an EVM, compared with their
//! rules calculated here, and what is refused.
//!
//! The other contracts of this module were run in Foundry too: votes,
//! quorums, delays and emergency actions of both DAOs with ERC20Votes of
//! OpenZeppelin, requests to the oracle, attestations of statuses.

use serde_json::Value;

use crate::generate::tests::contracts::{adaptive, dao};
use crate::generate::tests::evm::assert_sources;
use crate::*;

fn both() -> [ContractGenerator; 2] {
    [TargetPlatform::Solidity, TargetPlatform::Vyper].map(ContractGenerator::new)
}

fn market(reference: u128, price: u128) -> u128 {
    500 * price / reference
}

/// `value * (1 + (usage / target - 1) / 8)`, the usage at most twice the
/// target, rounded to the old value, but up by at least 1.
fn usage(target: u128, value: u128, used: u128, blocks: u128) -> u128 {
    let target = target * blocks / 10;
    let used = used.min(2 * target);
    if used > target {
        value + (value * (used - target) / target / 8).max(1)
    } else {
        value - value * (target - used) / target / 8
    }
}

/// A quarter of the way, rounded away from the old value.
fn prediction(value: u128, predicted: u128) -> u128 {
    let step = value.abs_diff(predicted).div_ceil(4);
    if predicted > value {
        value + step
    } else {
        value - step
    }
}

#[test]
fn values_follow_the_rules() {
    let results: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/adaptive_evm.json")).unwrap();
    assert_sources(&results, 8);
    let check = |name: &str, columns: usize, rule: &dyn Fn(&[u128]) -> u128| {
        let rows = results[name].as_array().unwrap();
        assert!(rows.len() > 5, "{name}");
        for row in rows {
            let numbers: Vec<u128> = row
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_str().unwrap().parse().unwrap())
                .collect();
            let (inputs, values) = numbers.split_at(columns);
            let wanted = rule(inputs).clamp(100, 900);
            assert_eq!(values, [wanted, wanted], "{name} {row}");
        }
    };
    check("market", 2, &|r| market(r[0], r[1]));
    check("usage", 4, &|r| usage(r[0], r[1], r[2], r[3]));
    check("prediction", 2, &|r| prediction(r[0], r[1]));
    check("hybrid", 6, &|r| {
        let two = market(r[0], r[3]) + usage(r[1], r[2], r[4], 10);
        match r[5] {
            0 => two / 2,
            predicted => (two + prediction(r[2], predicted)) / 3,
        }
    });
}

#[test]
fn limits_without_a_meaning_are_refused() {
    let largest = u128::MAX.to_string();
    let too_large = "340282366920938463463374607431768211456";
    for generator in both() {
        let generate = |initial: &str, minimum: Option<&str>, maximum: Option<&str>| {
            generator.generate_adaptive_contract(&AdaptiveParameterConfig {
                initial_value: initial.to_string(),
                min_value: minimum.map(ToString::to_string),
                max_value: maximum.map(ToString::to_string),
                ..adaptive("fee", AdaptationStrategy::MarketBased, None)
            })
        };
        let source = generate("7", None, None).unwrap().source;
        assert!(source.contains(&format!("= {largest}")), "{source}");
        assert!(generate(&largest, Some(&largest), Some(&largest)).is_ok());
        for (initial, minimum, maximum) in [
            ("", None, None),
            ("-1", None, None),
            ("+1", None, None),
            ("1.5", None, None),
            ("0x10", None, None),
            ("1_0", None, None),
            (too_large, None, None),
            ("5", Some("6"), None),
            ("5", None, Some("4")),
            ("5", Some("x"), None),
        ] {
            let error = generate(initial, minimum, maximum).unwrap_err();
            assert!(!error.is_unsupported(), "{error}");
        }
        let frozen = AdaptiveParameterConfig {
            update_frequency: 0,
            ..adaptive("fee", AdaptationStrategy::UsageBased, None)
        };
        assert!(generator.generate_adaptive_contract(&frozen).is_err());
        let nobody = adaptive("fee", AdaptationStrategy::AiDriven, Some("0x12"));
        assert!(generator.generate_adaptive_contract(&nobody).is_err());
    }
}

#[test]
fn votes_without_a_meaning_are_refused() {
    let refused: [fn(&mut DaoStatuteGovernanceConfig); 5] = [
        |c| c.quorum_percentage = 101,
        |c| c.approval_threshold = 101,
        |c| c.approval_threshold = 0,
        |c| c.voting_period = 0,
        |c| c.voting_period = u64::from(u32::MAX) + 1,
    ];
    for generator in both() {
        for change in refused {
            let mut config = dao("rent", false);
            change(&mut config);
            assert!(generator.generate_dao_statute_governance(&config).is_err());
        }
        for (emergency, contract) in [false, true].map(|emergency| {
            let contract = generator.generate_dao_statute_governance(&dao("rent", emergency));
            (emergency, contract.unwrap())
        }) {
            assert_eq!(contract.source.contains("guardian"), emergency);
            assert_eq!(contract.abi.unwrap().contains("EmergencyMode"), emergency);
        }
    }
}

#[test]
fn a_status_needs_the_attestations_of_the_configuration() {
    let generator = ContractGenerator::new(TargetPlatform::Solidity);
    let config = PortableLegalStatusConfig {
        require_attestations: true,
        min_attestations: 3,
        ..PortableLegalStatusConfig::default()
    };
    let generate = |generator: &ContractGenerator, config: &PortableLegalStatusConfig| {
        generator.generate_portable_legal_status_contract("Status", config)
    };
    let source = generate(&generator, &config).unwrap().source;
    assert!(source.contains("MIN_ATTESTATIONS = 3;"));
    // Attestations are counted for the exact status, not for the holder.
    assert!(source.contains("attestationCount(key) >= MIN_ATTESTATIONS"));
    assert!(!source.contains("__"), "{source}");
    let none = PortableLegalStatusConfig {
        min_attestations: 0,
        ..config.clone()
    };
    assert!(!generate(&generator, &none).unwrap_err().is_unsupported());
    let vyper = ContractGenerator::new(TargetPlatform::Vyper);
    assert!(generate(&vyper, &config).unwrap_err().is_unsupported());
}

#[test]
fn other_platforms_are_unsupported() {
    let generator = ContractGenerator::new(TargetPlatform::Move);
    let model = adaptive("fee", AdaptationStrategy::AiDriven, None)
        .model_config
        .unwrap();
    for contract in [
        generator.generate_adaptive_contract(&adaptive(
            "fee",
            AdaptationStrategy::UsageBased,
            None,
        )),
        generator.generate_oracle_ai_contract(&model),
        generator.generate_dao_statute_governance(&dao("rent", false)),
    ] {
        assert!(contract.unwrap_err().is_unsupported());
    }
}
