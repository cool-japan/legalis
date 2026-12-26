//! Tests of statute exceptions, nesting and operators on every target. The
//! lowering itself is in [`crate::lowering`].

#[cfg(test)]
mod tests {
    use crate::{ChainError, ContractGenerator, TargetPlatform};
    use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute, StatuteException};

    const PLATFORMS: [TargetPlatform; 24] = [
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

    fn income(operator: ComparisonOp, value: u64) -> Condition {
        Condition::Income { operator, value }
    }

    fn statute() -> Statute {
        Statute::new("aid", "Aid", Effect::new(EffectType::Grant, "Aid")).with_precondition(
            Condition::Age {
                operator: ComparisonOp::GreaterOrEqual,
                value: 18,
            },
        )
    }

    fn excepting(condition: Condition) -> Statute {
        statute().with_exception(StatuteException::new("rich", "", condition))
    }

    fn source(platform: TargetPlatform, statute: &Statute) -> String {
        ContractGenerator::new(platform)
            .generate(statute)
            .unwrap_or_else(|e| panic!("{platform:?}: {e}"))
            .source
    }

    /// `EXCEPTION WHEN income > 90000` and `WHEN income <= 90000` are the same
    /// rule, so every target must generate the same contract for both.
    #[test]
    fn an_exception_compiles_to_its_negation_on_every_target() {
        for platform in PLATFORMS {
            let excepted = source(
                platform,
                &excepting(income(ComparisonOp::GreaterThan, 90_000)),
            );
            let required = statute().with_precondition(income(ComparisonOp::LessOrEqual, 90_000));
            assert_eq!(excepted, source(platform, &required), "{platform:?}");
            assert_ne!(excepted, source(platform, &statute()), "{platform:?}");
        }
    }

    /// The operators differ in the generated source: none stands in for another.
    #[test]
    fn every_comparison_operator_is_generated_as_itself() {
        let operators = [
            ComparisonOp::Equal,
            ComparisonOp::NotEqual,
            ComparisonOp::GreaterThan,
            ComparisonOp::GreaterOrEqual,
            ComparisonOp::LessThan,
            ComparisonOp::LessOrEqual,
        ];
        for platform in PLATFORMS {
            let sources: std::collections::BTreeSet<String> = operators
                .iter()
                .map(|op| source(platform, &statute().with_precondition(income(*op, 5))))
                .collect();
            assert_eq!(sources.len(), operators.len(), "{platform:?}");
        }
    }

    #[test]
    fn an_exception_no_contract_can_check_is_refused_on_every_target() {
        let unsupported = [
            Condition::Custom {
                description: "force majeure".to_string(),
            },
            Condition::Pattern {
                attribute: "id".to_string(),
                pattern: "^[A-Z]+$".to_string(),
                negated: false,
            },
        ];
        for platform in PLATFORMS {
            for condition in &unsupported {
                let result =
                    ContractGenerator::new(platform).generate(&excepting(condition.clone()));
                assert!(
                    matches!(result, Err(ChainError::UnsupportedCondition(_))),
                    "{platform:?}: {condition}"
                );
            }
        }
    }

    /// The negation of a conjunction is a disjunction, and an exception on an
    /// attribute requires its absence.
    #[test]
    fn an_exception_may_be_any_checkable_condition() {
        let both = Condition::And(
            Box::new(income(ComparisonOp::GreaterThan, 1)),
            Box::new(income(ComparisonOp::LessThan, 9)),
        );
        let either = Condition::Or(
            Box::new(income(ComparisonOp::LessOrEqual, 1)),
            Box::new(income(ComparisonOp::GreaterOrEqual, 9)),
        );
        let flag = Condition::HasAttribute {
            key: "disqualified".to_string(),
        };
        for platform in PLATFORMS {
            assert_eq!(
                source(platform, &excepting(both.clone())),
                source(platform, &statute().with_precondition(either.clone())),
                "{platform:?}"
            );
            assert_eq!(
                source(platform, &excepting(flag.clone())),
                source(
                    platform,
                    &statute().with_precondition(Condition::Not(Box::new(flag.clone())))
                ),
                "{platform:?}"
            );
        }
    }

    #[test]
    fn a_disjunction_of_exceptions_and_a_double_negation_are_conjunctions() {
        let excepted = excepting(Condition::Or(
            Box::new(income(ComparisonOp::GreaterThan, 90_000)),
            Box::new(Condition::Not(Box::new(income(ComparisonOp::NotEqual, 7)))),
        ));
        let required = statute()
            .with_precondition(income(ComparisonOp::LessOrEqual, 90_000))
            .with_precondition(income(ComparisonOp::NotEqual, 7));
        assert_eq!(
            source(TargetPlatform::Solidity, &excepted),
            source(TargetPlatform::Solidity, &required)
        );
    }

    fn nested(depth: usize) -> Condition {
        (0..depth).fold(income(ComparisonOp::LessThan, 5), |inner, _| {
            Condition::Not(Box::new(inner))
        })
    }

    /// The generators and the lowering of exceptions walk a condition
    /// recursively, so one that is too deep is refused before any walk.
    #[test]
    fn a_condition_nested_too_deeply_is_refused_on_every_target() {
        let deep = nested(legalis_core::MAX_CONDITION_DEPTH + 1);
        let as_exception = excepting(deep.clone());
        let as_precondition = statute().with_precondition(deep.clone());
        // An exception must not hide the depth of a precondition.
        let both = excepting(income(ComparisonOp::GreaterThan, 1)).with_precondition(deep);
        for statute in [&as_exception, &as_precondition, &both] {
            for platform in PLATFORMS {
                let result = ContractGenerator::new(platform).generate(statute);
                assert!(
                    matches!(result, Err(ChainError::UnsupportedCondition(_))),
                    "{platform:?}"
                );
            }
            let solidity = ContractGenerator::new(TargetPlatform::Solidity);
            assert!(solidity.generate_modular(statute).is_err());
            assert!(solidity.generate_interface(statute).is_err());
            assert!(solidity.generate_solidity_abi(statute).is_err());
        }
    }

    #[test]
    fn a_condition_at_the_nesting_limit_still_compiles() {
        let mut limit = legalis_core::MAX_CONDITION_DEPTH;
        while nested(limit).check_nesting().is_err() {
            limit -= 1;
        }
        source(TargetPlatform::Solidity, &excepting(nested(limit)));
    }
}
