//! The conditions of an intent as tests on the chain.

use num_bigint::BigUint;

use crate::functions::ChainResult;
use crate::ident::{checked_address, comment};
use crate::{ChainError, IntentCondition, IntentConditionType, IntentSpecification};

/// The tests of `conditions`, one line `statement(test, message)` each.
/// Solidity and Vyper write them the same way.
///
/// `Timestamp` compares the time of the block, `Balance` the balance (in
/// wei) of the address `target`; the operator is one of `==`, `!=`, `<`,
/// `<=`, `>`, `>=` and the value a decimal number.
///
/// # Errors
///
/// An error that [`ChainError::is_unsupported`] recognises for the other
/// types, whose meaning only their author knows.
pub(crate) fn intent_checks(
    conditions: &[IntentCondition],
    statement: impl Fn(&str, &str) -> String,
) -> ChainResult<String> {
    conditions
        .iter()
        .map(|condition| {
            let subject = match condition.condition_type {
                IntentConditionType::Timestamp => "block.timestamp".to_string(),
                IntentConditionType::Balance => {
                    let address = checked_address("balance condition", &condition.target)?;
                    format!("{address}.balance")
                }
                IntentConditionType::State
                | IntentConditionType::Permission
                | IntentConditionType::Custom => {
                    return Err(ChainError::unsupported(format!(
                        "an intent condition of type {:?} ('{}'): only Timestamp and Balance can \
                         be checked by a contract",
                        condition.condition_type,
                        comment(&condition.target)
                    )));
                }
            };
            let operator = condition.operator.trim();
            if !["==", "!=", "<", "<=", ">", ">="].contains(&operator) {
                return Err(ChainError::GenerationError(format!(
                    "'{}' is not a comparison operator",
                    comment(operator)
                )));
            }
            let value = word("the value of an intent condition", &condition.value)?;
            Ok(statement(
                &format!("{subject} {operator} {value}"),
                &format!("{:?} condition not met", condition.condition_type),
            ))
        })
        .collect()
}

/// A decimal number of at most 256 bits.
pub(crate) fn word(what: &str, text: &str) -> ChainResult<BigUint> {
    let text = text.trim();
    let digits = (1..=78).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    BigUint::parse_bytes(text.as_bytes(), 10)
        .filter(|number| digits && number.bits() <= 256)
        .ok_or_else(|| {
            ChainError::GenerationError(format!(
                "{what} '{}' is not a decimal number below 2^256",
                comment(text)
            ))
        })
}

/// The deadline of an intent; without one, the largest time there is.
pub(crate) fn deadline(intent: &IntentSpecification) -> String {
    intent.deadline.map_or_else(
        || ((BigUint::from(1_u8) << 256_u32) - 1_u8).to_string(),
        |deadline| deadline.to_string(),
    )
}
