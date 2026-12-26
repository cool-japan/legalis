//! One statute that uses every checkable variant, compared with a reviewed
//! file per target under `tests/golden/`. After a deliberate change, run the
//! ignored test `write_the_reviewed_sources` and review the difference.

use std::path::PathBuf;

use chrono::NaiveDate;
use legalis_core::{
    ComparisonOp, Condition, DurationUnit, Effect, EffectType, RegionType, RelationshipType,
    Statute, StatuteException, TemporalValidity,
};

use super::PLATFORMS;
use crate::{BatchOperationConfig, ContractGenerator, TargetPlatform};

fn boxed(condition: Condition) -> Box<Condition> {
    Box::new(condition)
}

/// Statutes that together use every variant with a translation, each within
/// the parameter limit.
pub(crate) fn statutes() -> Vec<Statute> {
    let grant = |description: &str| Effect::new(EffectType::Grant, description);
    let age = |operator, value| Condition::Age { operator, value };
    let income = |operator, value| Condition::Income { operator, value };
    let mut support = Statute::new("housing-support", "Housing Support Act", grant("Support"));
    support.preconditions = vec![
        age(ComparisonOp::GreaterOrEqual, 18),
        Condition::Or(
            boxed(income(ComparisonOp::LessThan, 30_000)),
            boxed(Condition::And(
                boxed(income(ComparisonOp::LessThan, 45_000)),
                boxed(Condition::Not(boxed(Condition::EntityRelationship {
                    relationship_type: RelationshipType::Employment,
                    target_entity_id: None,
                }))),
            )),
        ),
        Condition::ResidencyDuration {
            operator: ComparisonOp::GreaterOrEqual,
            months: 24,
        },
        Condition::Geographic {
            region_type: RegionType::Country,
            region_id: "JP".to_string(),
        },
        Condition::SetMembership {
            attribute: "status".to_string(),
            values: vec!["tenant".to_string(), "homeless".to_string()],
            negated: false,
        },
    ];
    support.exceptions = vec![StatuteException::new(
        "owner",
        "",
        Condition::Percentage {
            operator: ComparisonOp::GreaterThan,
            value: 50,
            context: "ownership".to_string(),
        },
    )];
    let mut period = TemporalValidity::new();
    period.effective_date = NaiveDate::from_ymd_opt(2024, 4, 1);
    period.expiry_date = NaiveDate::from_ymd_opt(2034, 3, 31);
    support.temporal_validity = period;

    let mut score = Statute::new("means-test", "Means Test", grant("Relief"));
    score.preconditions = vec![
        Condition::Composite {
            conditions: vec![
                (0.5, boxed(age(ComparisonOp::GreaterOrEqual, 65))),
                (
                    0.3,
                    boxed(Condition::HasAttribute {
                        key: "disability card".to_string(),
                    }),
                ),
                (0.2, boxed(income(ComparisonOp::LessOrEqual, 10_000))),
            ],
            threshold: 0.5,
        },
        Condition::Threshold {
            attributes: vec![("assets".to_string(), 1.0), ("debts".to_string(), -0.5)],
            operator: ComparisonOp::LessThan,
            value: 1500.0,
        },
        Condition::Calculation {
            formula: "income * 0.2 + 100".to_string(),
            operator: ComparisonOp::NotEqual,
            value: 500.0,
        },
        Condition::Probabilistic {
            condition: boxed(Condition::Duration {
                operator: ComparisonOp::Equal,
                value: 3,
                unit: DurationUnit::Years,
            }),
            probability: 0.9,
            threshold: 0.8,
        },
        Condition::Fuzzy {
            attribute: "assets".to_string(),
            membership_points: vec![(100.0, 1.0), (2000.0, 0.0)],
            min_membership: 0.25,
        },
        Condition::Temporal {
            base_value: 1000.0,
            reference_time: 1_700_000_000,
            rate: 0.05,
            operator: ComparisonOp::LessThan,
            target_value: 1500.0,
        },
        Condition::DateRange {
            start: NaiveDate::from_ymd_opt(2024, 1, 1),
            end: None,
        },
    ];
    score.exceptions = vec![StatuteException::new(
        "excluded",
        "",
        Condition::AttributeEquals {
            key: "class".to_string(),
            value: "excluded".to_string(),
        },
    )];
    vec![support, score]
}

/// A coin of the chain and the amount of it that a statute pays, for each
/// target with its own way of applying an effect.
pub(super) const COINS: [(TargetPlatform, &str); 13] = [
    (TargetPlatform::Solidity, "ETH"),
    (TargetPlatform::ZkSyncEra, "ETH"),
    (TargetPlatform::AvalancheSubnet, "AVAX"),
    (TargetPlatform::Vyper, "ETH"),
    (TargetPlatform::ArbitrumStylus, "ETH"),
    (TargetPlatform::Move, "APT"),
    (TargetPlatform::Cairo, "STRK"),
    (TargetPlatform::CosmWasm, "ATOM"),
    (TargetPlatform::Ton, "TON"),
    (TargetPlatform::Sway, "ETH"),
    (TargetPlatform::Clarity, "STX"),
    (TargetPlatform::Leo, "ALEO"),
    (TargetPlatform::Near, "NEAR"),
];

/// Statutes that revoke, pay 1.5 of the coin, and pay 1050.50 JPY.
pub(crate) fn effects(coin: &str) -> Vec<Statute> {
    let pay = |id: &str, amount: &str, currency: &str| {
        let effect = Effect::new(EffectType::MonetaryTransfer, "Housing allowance")
            .with_parameter("amount", amount)
            .with_parameter("currency", currency);
        Statute::new(id, "Housing Allowance Act", effect)
    };
    let revocation = Effect::new(EffectType::Revoke, "Licence to let");
    vec![
        Statute::new("revocation", "Revocation of Licences", revocation),
        pay("coin-payment", "1.50", coin),
        pay("token-payment", "1050.50", "JPY"),
    ]
}

/// Targets that pay in the coin of their chain only.
const COIN_ONLY: [TargetPlatform; 3] = [
    TargetPlatform::Ton,
    TargetPlatform::Leo,
    TargetPlatform::Near,
];

/// `(file, source)` of every target and statute.
fn sources() -> Vec<(PathBuf, String)> {
    let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden");
    let mut sources = Vec::new();
    for platform in PLATFORMS {
        for statute in statutes() {
            let contract = ContractGenerator::new(platform)
                .generate(&statute)
                .unwrap_or_else(|e| panic!("{platform:?} {}: {e}", statute.id));
            let file = folder.join(format!("{platform:?}.{}.txt", statute.id));
            sources.push((file, contract.source));
        }
    }
    for (platform, coin) in COINS {
        for statute in effects(coin) {
            let file = folder.join(format!("effects/{platform:?}.{}.txt", statute.id));
            match ContractGenerator::new(platform).generate(&statute) {
                Ok(contract) => sources.push((file, contract.source)),
                Err(e) => assert!(
                    e.is_unsupported()
                        && statute.id == "token-payment"
                        && COIN_ONLY.contains(&platform),
                    "{platform:?} {}: {e}",
                    statute.id
                ),
            }
        }
    }
    let config = BatchOperationConfig::default();
    for statute in effects("ETH") {
        let contract = ContractGenerator::new(TargetPlatform::Solidity)
            .generate_solidity_with_batch(&statute, &config)
            .expect("a batch contract");
        let file = format!("effects/SolidityBatch.{}.txt", statute.id);
        sources.push((folder.join(file), contract.source));
    }
    sources.extend(
        super::contracts::samples()
            .into_iter()
            .map(|(file, source)| (folder.join("contracts").join(file), source)),
    );
    sources.extend(
        crate::generate::source_reports::tests::samples()
            .into_iter()
            .map(|(file, source)| (folder.join("reports").join(file), source)),
    );
    sources.extend(
        crate::generate::review::tests::samples()
            .into_iter()
            .map(|(file, source)| (folder.join("review").join(file), source)),
    );
    sources.extend(
        crate::generate::tooling::tests::samples()
            .into_iter()
            .chain(crate::generate::scripts::tests::samples())
            .chain(crate::generate::runbooks::tests::samples())
            .map(|(file, source)| (folder.join("tooling").join(file), source)),
    );
    sources.extend(
        crate::generate::property_tests::tests::samples()
            .into_iter()
            .chain(crate::generate::property_tests::tests::suites())
            .chain(crate::generate::property_tests::hardhat::tests::samples())
            .map(|(file, source)| (folder.join("property_tests").join(file), source)),
    );
    sources
}

#[test]
fn every_target_writes_the_reviewed_source() {
    let differing: Vec<PathBuf> = sources()
        .into_iter()
        .filter(|(file, source)| {
            std::fs::read_to_string(file).ok().as_deref() != Some(source.as_str())
        })
        .map(|(file, _)| file)
        .collect();
    assert!(differing.is_empty(), "{differing:#?}");
}

#[test]
#[ignore = "writes the reviewed files"]
fn write_the_reviewed_sources() {
    for (file, source) in sources() {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
    }
}
