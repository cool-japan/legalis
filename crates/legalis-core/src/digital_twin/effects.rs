//! How an [`Effect`] changes an [`EntityState`].
//!
//! The effect model has no schema of its own, so the translation into
//! attributes is defined here and is the same for the digital twin and for
//! event-sourced reconstruction ([`crate::time_travel`]):
//!
//! | effect type | change |
//! |---|---|
//! | `Grant` | attribute `grant.<description>` (or the attribute named by parameter `attribute`) is set to parameter `value`, default `"true"` |
//! | `Revoke` | that same attribute is removed |
//! | `Obligation` | attribute `obligation.<description>` (or `attribute`) is set to `value`, default `"true"` |
//! | `Prohibition` | attribute `prohibition.<description>` (or `attribute`) is set to `value`, default `"true"` |
//! | `StatusChange` | attribute `status` (or `attribute`) is set to parameter `value`, which is required |
//! | `MonetaryTransfer` | the decimal balance in attribute `balance` (or `attribute`; absent = 0) is increased by parameter `amount` (`direction` = `credit`, the default) or decreased by it (`direction` = `debit`); `amount` is a non-negative decimal and is required |
//! | `Custom` | attribute named by parameter `attribute` is set to parameter `value`; both are required |
//!
//! Reverting a granted effect (an `EffectRevoked` event) removes the
//! attribute it set, or books the opposite transfer. A status change cannot
//! be reverted, because the effect does not carry the previous status.
//!
//! An effect that cannot be applied changes nothing and reports why.

use crate::money::{Decimal, MoneyError};
use crate::{Effect, EffectType};
use std::str::FromStr;

use super::EntityState;

/// Why an effect could not be applied to a state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum EffectApplyError {
    /// A required effect parameter is absent.
    #[error("effect {effect:?} needs the parameter {parameter:?}")]
    MissingParameter {
        /// The effect description.
        effect: String,
        /// The missing parameter.
        parameter: &'static str,
    },
    /// A parameter has a value the effect type does not accept.
    #[error("effect {effect:?}: invalid {parameter:?}: {reason}")]
    InvalidParameter {
        /// The effect description.
        effect: String,
        /// The parameter.
        parameter: &'static str,
        /// Why it is invalid.
        reason: String,
    },
    /// The state's balance attribute is not a decimal.
    #[error("attribute {attribute:?} holds {value:?}, which is not a decimal balance")]
    InvalidBalance {
        /// The attribute.
        attribute: String,
        /// Its value.
        value: String,
    },
    /// The arithmetic on the balance failed (overflow).
    #[error("balance arithmetic failed: {0}")]
    Arithmetic(String),
    /// The effect cannot be applied or reverted in this model.
    #[error("not supported: {0}")]
    Unsupported(String),
}

fn param<'a>(effect: &'a Effect, name: &str) -> Option<&'a str> {
    effect.parameters.get(name).map(String::as_str)
}

/// The attribute an effect writes.
fn target_attribute(effect: &Effect) -> Result<String, EffectApplyError> {
    if let Some(attribute) = param(effect, "attribute") {
        if attribute.is_empty() {
            return Err(EffectApplyError::InvalidParameter {
                effect: effect.description.clone(),
                parameter: "attribute",
                reason: "empty".into(),
            });
        }
        return Ok(attribute.to_string());
    }
    let description = &effect.description;
    match effect.effect_type {
        EffectType::Grant | EffectType::Revoke => Ok(format!("grant.{description}")),
        EffectType::Obligation => Ok(format!("obligation.{description}")),
        EffectType::Prohibition => Ok(format!("prohibition.{description}")),
        EffectType::StatusChange => Ok("status".to_string()),
        EffectType::MonetaryTransfer => Ok("balance".to_string()),
        EffectType::Custom => Err(EffectApplyError::MissingParameter {
            effect: description.clone(),
            parameter: "attribute",
        }),
    }
}

fn balance_of(state: &EntityState, attribute: &str) -> Result<Decimal, EffectApplyError> {
    match state.get_attribute(attribute) {
        None => Ok(Decimal::from_int(0)),
        Some(text) => Decimal::from_str(text).map_err(|_| EffectApplyError::InvalidBalance {
            attribute: attribute.to_string(),
            value: text.clone(),
        }),
    }
}

fn arithmetic(error: MoneyError) -> EffectApplyError {
    EffectApplyError::Arithmetic(error.to_string())
}

/// Books a transfer: `sign_credit` true adds the amount, false subtracts it.
fn book(
    state: &mut EntityState,
    effect: &Effect,
    attribute: &str,
    credit: bool,
) -> Result<(), EffectApplyError> {
    let raw = param(effect, "amount").ok_or_else(|| EffectApplyError::MissingParameter {
        effect: effect.description.clone(),
        parameter: "amount",
    })?;
    let amount = Decimal::from_str(raw).map_err(|e| EffectApplyError::InvalidParameter {
        effect: effect.description.clone(),
        parameter: "amount",
        reason: e.to_string(),
    })?;
    if amount.is_negative() {
        return Err(EffectApplyError::InvalidParameter {
            effect: effect.description.clone(),
            parameter: "amount",
            reason: "negative; use direction=debit to subtract".into(),
        });
    }
    let balance = balance_of(state, attribute)?;
    let updated = if credit {
        balance.checked_add(amount)
    } else {
        balance.checked_sub(amount)
    }
    .map_err(arithmetic)?;
    state.set_attribute(attribute.to_string(), updated.to_string());
    Ok(())
}

fn credit_direction(effect: &Effect) -> Result<bool, EffectApplyError> {
    match param(effect, "direction") {
        None | Some("credit") => Ok(true),
        Some("debit") => Ok(false),
        Some(other) => Err(EffectApplyError::InvalidParameter {
            effect: effect.description.clone(),
            parameter: "direction",
            reason: format!("{other:?} is neither \"credit\" nor \"debit\""),
        }),
    }
}

/// Applies `effect` to `state` (see the [module documentation](self)). The
/// state is unchanged on error.
///
/// # Errors
///
/// [`EffectApplyError`].
pub fn apply_effect_to_state(
    state: &mut EntityState,
    effect: &Effect,
) -> Result<(), EffectApplyError> {
    let attribute = target_attribute(effect)?;
    let mut next = state.clone();
    match effect.effect_type {
        EffectType::Grant | EffectType::Obligation | EffectType::Prohibition => {
            let value = param(effect, "value").unwrap_or("true");
            next.set_attribute(attribute, value.to_string());
        }
        EffectType::Revoke => {
            next.remove_attribute(&attribute);
        }
        EffectType::StatusChange => {
            let value =
                param(effect, "value").ok_or_else(|| EffectApplyError::MissingParameter {
                    effect: effect.description.clone(),
                    parameter: "value",
                })?;
            next.set_attribute(attribute, value.to_string());
        }
        EffectType::MonetaryTransfer => {
            let credit = credit_direction(effect)?;
            book(&mut next, effect, &attribute, credit)?;
        }
        EffectType::Custom => {
            let value =
                param(effect, "value").ok_or_else(|| EffectApplyError::MissingParameter {
                    effect: effect.description.clone(),
                    parameter: "value",
                })?;
            next.set_attribute(attribute, value.to_string());
        }
    }
    *state = next;
    Ok(())
}

/// Reverts a previously applied `effect` (see the [module
/// documentation](self)). The state is unchanged on error.
///
/// # Errors
///
/// [`EffectApplyError::Unsupported`] for status changes and `Revoke`
/// effects, otherwise as [`apply_effect_to_state`].
pub fn revert_effect_on_state(
    state: &mut EntityState,
    effect: &Effect,
) -> Result<(), EffectApplyError> {
    let attribute = target_attribute(effect)?;
    let mut next = state.clone();
    match effect.effect_type {
        EffectType::Grant
        | EffectType::Obligation
        | EffectType::Prohibition
        | EffectType::Custom => {
            next.remove_attribute(&attribute);
        }
        EffectType::MonetaryTransfer => {
            let credit = credit_direction(effect)?;
            book(&mut next, effect, &attribute, !credit)?;
        }
        EffectType::StatusChange => {
            return Err(EffectApplyError::Unsupported(format!(
                "a status change ({:?}) cannot be reverted: the effect does not carry the previous status",
                effect.description
            )));
        }
        EffectType::Revoke => {
            return Err(EffectApplyError::Unsupported(format!(
                "a revocation ({:?}) cannot be reverted: the effect does not carry the revoked value",
                effect.description
            )));
        }
    }
    *state = next;
    Ok(())
}
