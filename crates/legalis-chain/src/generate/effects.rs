//! What applying the effect of a statute does, shared by every target.
//!
//! [`outcome`] reads the effect by the rules of
//! [`legalis_core::digital_twin::effects`]; the generators write the result
//! in their language. Nothing that a contract cannot do is left as a
//! comment: it is a [`ChainError::UnsupportedEffect`].
//!
//! | effect | what the generated contract does for a beneficiary |
//! |--------|------------------------------------------------|
//! | `Grant` | records it as eligible |
//! | `Revoke` | records that the effect applies; where the contract also records eligibility, clears it |
//! | `Obligation`, `Prohibition`, `StatusChange`, `Custom` | records that the effect applies |
//! | `MonetaryTransfer` | pays the parameter `amount` and records the sum paid |
//!
//! ## Payments
//!
//! The owner of the contract pays in the call that applies the effect, so
//! the contract holds no money of its own. Every call pays the whole amount
//! once; a payment that is due every month is one call a month.
//!
//! `amount` is in units of `currency`. When that is the coin of the chain,
//! the contract pays in that coin. Any other currency (or none) is paid in a
//! token that the owner names once, scaled by the decimals of the token: the
//! contract cannot know that the token is worth what the statute says, and
//! there is no conversion. An amount that is not a whole number of the
//! smallest units is refused, never rounded.
//!
//! Money that the beneficiary owes (`direction` = `debit`, or `type` = `Tax`,
//! `Fine` or `Fee` without a direction) is refused, because a contract cannot
//! take money out of an account.

use legalis_core::money::Decimal;
use legalis_core::{EffectType, Statute};

use crate::functions::ChainResult;
use crate::ident::comment;
use crate::types_19::ChainError;

/// The coin of a chain.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Coin {
    pub(crate) symbol: &'static str,
    /// Decimal places of its smallest unit.
    pub(crate) decimals: u32,
    /// The largest amount the type of the target holds, in smallest units.
    pub(crate) limit: u128,
}

/// Ether on Ethereum and its rollups.
pub(crate) const ETHER: Coin = Coin {
    symbol: "ETH",
    decimals: 18,
    limit: u128::MAX,
};

/// A payment by the owner to the beneficiary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Payment {
    /// In the coin of the chain, in smallest units.
    Coin { amount: u128 },
    /// In a token: `units / divisor` of its whole units. `units` is below
    /// 2^127, `divisor` a power of ten.
    Token { units: u128, divisor: u128 },
}

/// What applying the effect does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The beneficiary becomes eligible.
    Granted,
    /// The effect applies to the beneficiary from now on.
    Applied {
        /// It takes away what a grant gave.
        revokes: bool,
    },
    Paid(Payment),
}

impl Outcome {
    /// The snake_case name of the record a contract keeps per beneficiary.
    pub(crate) fn record(&self) -> &'static str {
        match self {
            Self::Granted => "eligible",
            Self::Applied { .. } => "effect_applied",
            Self::Paid(_) => "paid",
        }
    }
}

fn refuse<T>(reason: impl std::fmt::Display) -> ChainResult<T> {
    Err(ChainError::UnsupportedEffect(reason.to_string()))
}

/// Reads the effect of a statute for a chain with the given coin (`None`
/// when the coin is not known or not used for payments).
///
/// # Errors
///
/// [`ChainError::UnsupportedEffect`] for a payment without a usable
/// `amount`, and for one the beneficiary has to make.
pub(crate) fn outcome(statute: &Statute, coin: Option<Coin>) -> ChainResult<Outcome> {
    match statute.effect.effect_type {
        EffectType::Grant => Ok(Outcome::Granted),
        EffectType::Revoke => Ok(Outcome::Applied { revokes: true }),
        EffectType::Obligation
        | EffectType::Prohibition
        | EffectType::StatusChange
        | EffectType::Custom => Ok(Outcome::Applied { revokes: false }),
        EffectType::MonetaryTransfer => payment(statute, coin).map(Outcome::Paid),
    }
}

fn payment(statute: &Statute, coin: Option<Coin>) -> ChainResult<Payment> {
    let parameter = |name: &str| statute.effect.get_parameter(name).map(String::as_str);
    let owed = match parameter("direction") {
        Some("credit") => false,
        Some("debit") => true,
        Some(other) => {
            return refuse(format!(
                "MonetaryTransfer with the direction '{}' (credit or debit)",
                comment(other)
            ));
        }
        None => parameter("type").is_some_and(|kind| {
            ["tax", "fine", "fee"]
                .iter()
                .any(|owed| kind.trim().eq_ignore_ascii_case(owed))
        }),
    };
    if owed {
        return refuse(
            "MonetaryTransfer from the beneficiary: a contract cannot take money out of an account",
        );
    }
    let Some(text) = parameter("amount") else {
        return refuse("MonetaryTransfer needs the parameter 'amount'");
    };
    let bad = |reason: String| {
        ChainError::UnsupportedEffect(format!(
            "MonetaryTransfer of the amount '{}': {reason}",
            comment(text)
        ))
    };
    let amount: Decimal = text
        .trim()
        .parse()
        .map_err(|e| bad(format!("not a decimal number ({e})")))?;
    if amount.is_negative() || amount.is_zero() {
        return Err(bad("not a positive amount".to_string()));
    }
    let named = parameter("currency").unwrap_or_default().trim();
    if let Some(coin) = coin.filter(|coin| coin.symbol.eq_ignore_ascii_case(named)) {
        let base = amount
            .normalized()
            .rescale(coin.decimals)
            .map_err(|e| bad(format!("not payable in {} ({e})", coin.symbol)))?;
        return match u128::try_from(base.units()) {
            Ok(amount) if amount <= coin.limit => Ok(Payment::Coin { amount }),
            _ => Err(bad(format!("more {} than a payment holds", coin.symbol))),
        };
    }
    let amount = amount.normalized();
    match (
        u128::try_from(amount.units()),
        10_u128.checked_pow(amount.scale()),
    ) {
        (Ok(units), Some(divisor)) => Ok(Payment::Token { units, divisor }),
        _ => Err(bad("out of range".to_string())),
    }
}

/// The payment of a chain that this crate writes no token transfer for.
///
/// # Errors
///
/// [`ChainError::UnsupportedEffect`] for a payment in a token.
pub(crate) fn coin_only(payment: &Payment, coin: Coin, target: &str) -> ChainResult<u128> {
    match payment {
        Payment::Coin { amount } => Ok(*amount),
        Payment::Token { .. } => refuse(format!(
            "MonetaryTransfer in a currency other than {} by a {target} contract",
            coin.symbol
        )),
    }
}

/// The effect in words, on one line, safe in a comment.
pub(crate) fn description(statute: &Statute) -> String {
    let effect = &statute.effect;
    let mut words = format!("{:?}: {}", effect.effect_type, comment(&effect.description));
    let mut parameters: Vec<_> = effect.parameters.iter().collect();
    parameters.sort();
    if !parameters.is_empty() {
        let list: Vec<String> = parameters
            .iter()
            .map(|(key, value)| format!("{} = {}", comment(key), comment(value)))
            .collect();
        words.push_str(&format!(" ({})", list.join(", ")));
    }
    comment(&words)
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::Effect;

    fn read(parameters: &[(&str, &str)], coin: Option<Coin>) -> ChainResult<Outcome> {
        let mut effect = Effect::new(EffectType::MonetaryTransfer, "Support");
        for (key, value) in parameters {
            effect = effect.with_parameter(*key, *value);
        }
        outcome(&Statute::new("s", "S", effect), coin)
    }

    const SMALL: Coin = Coin {
        symbol: "STX",
        decimals: 6,
        limit: 5_000_000,
    };

    #[test]
    fn the_coin_of_the_chain_is_paid_in_its_smallest_unit() {
        let pay = |amount: &str, currency: &str| {
            read(&[("amount", amount), ("currency", currency)], Some(SMALL)).unwrap()
        };
        assert_eq!(
            pay("1.50", "STX"),
            Outcome::Paid(Payment::Coin { amount: 1_500_000 })
        );
        assert_eq!(
            pay("5", " stx "),
            Outcome::Paid(Payment::Coin { amount: 5_000_000 })
        );
        let ether = read(
            &[("amount", "0.000000000000000001"), ("currency", "ETH")],
            Some(ETHER),
        );
        assert_eq!(ether.unwrap(), Outcome::Paid(Payment::Coin { amount: 1 }));
    }

    #[test]
    fn every_other_currency_is_paid_in_a_token() {
        for parameters in [
            &[("amount", "10.50"), ("currency", "JPY")][..],
            &[("amount", "10.50")],
        ] {
            assert_eq!(
                read(parameters, Some(SMALL)).unwrap(),
                Outcome::Paid(Payment::Token {
                    units: 105,
                    divisor: 10
                })
            );
        }
        // A chain whose coin is not known never pays in it.
        assert_eq!(
            read(&[("amount", "3"), ("currency", "ETH")], None).unwrap(),
            Outcome::Paid(Payment::Token {
                units: 3,
                divisor: 1
            })
        );
        assert!(
            coin_only(
                &Payment::Token {
                    units: 3,
                    divisor: 1
                },
                SMALL,
                "Test"
            )
            .is_err()
        );
    }

    #[test]
    fn an_amount_is_never_rounded_or_cut() {
        for amount in [
            "0.0000001",
            "5.000001",
            "1e3",
            "",
            "0.0",
            "-1",
            "9".repeat(60).as_str(),
        ] {
            let result = read(&[("amount", amount), ("currency", "STX")], Some(SMALL));
            assert!(
                matches!(result, Err(ChainError::UnsupportedEffect(_))),
                "{amount}: {result:?}"
            );
        }
    }

    #[test]
    fn what_the_beneficiary_owes_is_not_paid_out() {
        for kind in ["Tax", "fine", "Fee"] {
            assert!(read(&[("amount", "5"), ("type", kind)], None).is_err());
        }
        // The core's own constructor for a fine.
        let fine = legalis_core::typed_effects::MonetaryEffect::new(
            legalis_core::typed_effects::MonetaryType::Fine,
            500,
        );
        let effect = legalis_core::typed_effects::TypedEffect::from(fine);
        let statute = Statute::new("s", "S", effect.into_effect());
        assert!(outcome(&statute, None).is_err());
        // A stated direction decides.
        assert!(
            read(
                &[("amount", "5"), ("type", "Fee"), ("direction", "credit")],
                None
            )
            .is_ok()
        );
        assert!(read(&[("amount", "5"), ("type", "Subsidy")], None).is_ok());
    }
}
