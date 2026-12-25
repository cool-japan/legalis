//! Lowering of statute exceptions for the contract generators.
//!
//! A statute applies when its preconditions hold and none of its exceptions
//! does, so each exception is one more precondition: its negation. The targets
//! have in common comparisons on `age` and `income` and their conjunction, and
//! nothing else, so the negation is pushed down to that form. An exception that
//! has no such form is refused: a contract generated without it would grant in
//! the very cases the statute excludes.

use std::borrow::Cow;

use legalis_core::{ComparisonOp, Condition, Statute, StatuteException};

use super::contractgenerator_type::ContractGenerator;
use super::functions::ChainResult;
use super::types_19::ChainError;

impl ContractGenerator {
    /// Returns the statute with its exceptions turned into preconditions.
    ///
    /// # Errors
    ///
    /// [`ChainError::UnsupportedCondition`] names the first exception that no
    /// contract can check, or a precondition or exception nested deeper than
    /// [`legalis_core::MAX_CONDITION_DEPTH`]: the lowering here and the
    /// generators walk conditions recursively.
    pub(crate) fn with_exceptions_as_conditions<'a>(
        &self,
        statute: &'a Statute,
    ) -> ChainResult<Cow<'a, Statute>> {
        check_nesting(statute)?;
        if statute.exceptions.is_empty() {
            return Ok(Cow::Borrowed(statute));
        }
        let mut lowered = statute.clone();
        for exception in std::mem::take(&mut lowered.exceptions) {
            holds(&exception, &exception.condition, false, &mut lowered)?;
        }
        Ok(Cow::Owned(lowered))
    }
}

fn check_nesting(statute: &Statute) -> ChainResult<()> {
    let exceptions = statute.exceptions.iter().map(|e| &e.condition);
    for condition in statute.preconditions.iter().chain(exceptions) {
        condition.check_nesting().map_err(|e| {
            ChainError::UnsupportedCondition(format!("statute '{}': {e}", statute.id))
        })?;
    }
    Ok(())
}

/// Adds preconditions that hold exactly when `condition` evaluates to `wanted`.
fn holds(
    exception: &StatuteException,
    condition: &Condition,
    wanted: bool,
    statute: &mut Statute,
) -> ChainResult<()> {
    let operator_for = |operator: ComparisonOp| if wanted { operator } else { negate(operator) };
    match condition {
        Condition::Age { operator, value } => statute.preconditions.push(Condition::Age {
            operator: operator_for(*operator),
            value: *value,
        }),
        Condition::Income { operator, value } => statute.preconditions.push(Condition::Income {
            operator: operator_for(*operator),
            value: *value,
        }),
        Condition::Not(inner) => holds(exception, inner, !wanted, statute)?,
        // `a AND b` is required, or `a OR b` excluded: a conjunction either way.
        Condition::And(a, b) if wanted => {
            holds(exception, a, true, statute)?;
            holds(exception, b, true, statute)?;
        }
        Condition::Or(a, b) if !wanted => {
            holds(exception, a, false, statute)?;
            holds(exception, b, false, statute)?;
        }
        other => {
            return Err(ChainError::UnsupportedCondition(format!(
                "exception '{}' of statute '{}' has no form a contract can check: {other}",
                exception.id, statute.id
            )));
        }
    }
    Ok(())
}

fn negate(operator: ComparisonOp) -> ComparisonOp {
    match operator {
        ComparisonOp::Equal => ComparisonOp::NotEqual,
        ComparisonOp::NotEqual => ComparisonOp::Equal,
        ComparisonOp::GreaterThan => ComparisonOp::LessOrEqual,
        ComparisonOp::GreaterOrEqual => ComparisonOp::LessThan,
        ComparisonOp::LessThan => ComparisonOp::GreaterOrEqual,
        ComparisonOp::LessOrEqual => ComparisonOp::GreaterThan,
    }
}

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
            Condition::HasAttribute {
                key: "disqualified".to_string(),
            },
            // Its negation is a disjunction.
            Condition::And(
                Box::new(income(ComparisonOp::GreaterThan, 1)),
                Box::new(income(ComparisonOp::LessThan, 9)),
            ),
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
