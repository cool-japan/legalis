//! Budget balance of the monetary transfers that statutes prescribe.
//!
//! A mechanism is *strongly budget balanced* when the transfers it
//! prescribes sum to zero: every payment out of the public purse is matched
//! by a payment into it (Nisan, Roughgarden, Tardos and Vazirani,
//! *Algorithmic Game Theory*, Cambridge University Press 2007, §9.3.3:
//! "budget balanced" means Σᵢ pᵢ = 0; "weakly budget balanced" means
//! Σᵢ pᵢ ≥ 0).
//!
//! The amounts are read with legalis-core's convention for
//! `EffectType::MonetaryTransfer` effects (the one `digital_twin::effects`
//! applies): the parameter `amount` is a non-negative decimal and is
//! required; `direction` is `credit` (the default: the subject receives the
//! amount, which the budget pays) or `debit` (the subject pays it into the
//! budget). An optional `currency` parameter keeps amounts in different
//! currencies apart; they are never added together.
//!
//! The check is static: every transfer statute is counted **once**, as if
//! each applied exactly once. It does not know how many people a statute
//! reaches, so a balanced result means "the amounts written in the statutes
//! cancel", not "the scheme is funded in practice".

use std::collections::BTreeMap;
use std::str::FromStr;

use legalis_core::money::Decimal;
use legalis_core::{EffectType, Statute};

/// The amount parameter of a transfer.
pub(crate) const AMOUNT_PARAMETER: &str = "amount";
/// The direction parameter of a transfer (`credit` or `debit`).
pub(crate) const DIRECTION_PARAMETER: &str = "direction";
/// The optional currency parameter of a transfer.
pub(crate) const CURRENCY_PARAMETER: &str = "currency";

/// The key that amounts are summed under: jurisdiction and currency.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct LedgerKey {
    /// The statute's jurisdiction (`None` when it names none).
    pub(crate) jurisdiction: Option<String>,
    /// The transfer's currency (`None` when it names none).
    pub(crate) currency: Option<String>,
}

/// The signed total of one ledger: credits minus debits, as seen from the
/// subjects (a positive net is a deficit of the budget).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LedgerNet {
    /// Credits minus debits.
    pub(crate) net: Decimal,
    /// The statutes whose transfers were summed.
    pub(crate) statute_ids: Vec<String>,
}

/// A transfer statute whose amount cannot be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnreadableTransfer {
    /// The statute.
    pub(crate) statute_id: String,
    /// Why its amount cannot be read.
    pub(crate) reason: String,
}

/// The ledgers of a set of statutes.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct BudgetLedgers {
    /// The net per jurisdiction and currency.
    pub(crate) ledgers: BTreeMap<LedgerKey, LedgerNet>,
    /// Transfers that could not be booked.
    pub(crate) unreadable: Vec<UnreadableTransfer>,
}

impl BudgetLedgers {
    /// Whether there is no transfer at all.
    pub(crate) fn is_empty(&self) -> bool {
        self.ledgers.is_empty() && self.unreadable.is_empty()
    }
}

/// The signed amount of one transfer effect (positive for a credit).
fn signed_amount(statute: &Statute) -> Result<Decimal, String> {
    let parameters = &statute.effect.parameters;
    let raw = parameters
        .get(AMOUNT_PARAMETER)
        .ok_or_else(|| format!("the parameter {AMOUNT_PARAMETER:?} is missing"))?;
    let amount = Decimal::from_str(raw.trim())
        .map_err(|e| format!("the amount {raw:?} is not a decimal: {e}"))?;
    if amount.is_negative() {
        return Err(format!(
            "the amount {raw:?} is negative (use {DIRECTION_PARAMETER}=debit for payments in)"
        ));
    }
    match parameters.get(DIRECTION_PARAMETER).map(String::as_str) {
        None | Some("credit") => Ok(amount),
        Some("debit") => Decimal::ZERO
            .checked_sub(amount)
            .map_err(|e| format!("the amount {raw:?}: {e}")),
        Some(other) => Err(format!(
            "the direction {other:?} is neither \"credit\" nor \"debit\""
        )),
    }
}

/// Books every `MonetaryTransfer` statute into its ledger.
pub(crate) fn ledgers(statutes: &[Statute]) -> BudgetLedgers {
    let mut out = BudgetLedgers::default();
    for statute in statutes
        .iter()
        .filter(|s| matches!(s.effect.effect_type, EffectType::MonetaryTransfer))
    {
        let amount = match signed_amount(statute) {
            Ok(amount) => amount,
            Err(reason) => {
                out.unreadable.push(UnreadableTransfer {
                    statute_id: statute.id.clone(),
                    reason,
                });
                continue;
            }
        };
        let key = LedgerKey {
            jurisdiction: statute.jurisdiction.clone(),
            currency: statute
                .effect
                .parameters
                .get(CURRENCY_PARAMETER)
                .map(|c| c.trim().to_ascii_uppercase()),
        };
        let entry = out.ledgers.entry(key).or_insert_with(|| LedgerNet {
            net: Decimal::ZERO,
            statute_ids: Vec::new(),
        });
        match entry.net.checked_add(amount) {
            Ok(net) => {
                entry.net = net;
                entry.statute_ids.push(statute.id.clone());
            }
            Err(e) => out.unreadable.push(UnreadableTransfer {
                statute_id: statute.id.clone(),
                reason: format!("the running total overflows: {e}"),
            }),
        }
    }
    out
}

/// A human-readable name of a ledger.
pub(crate) fn ledger_name(key: &LedgerKey) -> String {
    let jurisdiction = key.jurisdiction.as_deref().unwrap_or("no jurisdiction");
    match &key.currency {
        Some(currency) => format!("{jurisdiction} ({currency})"),
        None => jurisdiction.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MechanismProperty, verify_mechanism_design};
    use legalis_core::Effect;

    fn transfer(id: &str, jurisdiction: &str, params: &[(&str, &str)]) -> Statute {
        let mut effect = Effect::new(EffectType::MonetaryTransfer, "transfer");
        for (k, v) in params {
            effect = effect.with_parameter(*k, *v);
        }
        Statute::new(id, id, effect).with_jurisdiction(jurisdiction)
    }

    fn balanced(statutes: &[Statute]) -> bool {
        verify_mechanism_design(statutes, &[])
            .satisfied_properties
            .contains(&MechanismProperty::BudgetBalance)
    }

    fn budget_issues(statutes: &[Statute]) -> Vec<String> {
        verify_mechanism_design(statutes, &[])
            .issues
            .into_iter()
            .filter(|i| i.property == MechanismProperty::BudgetBalance)
            .map(|i| i.description)
            .collect()
    }

    #[test]
    fn two_credits_in_one_jurisdiction_are_not_balanced() {
        // 0.1.6 counted any second transfer in the same jurisdiction as a
        // "reverse" transfer and called this balanced.
        let statutes = [
            transfer("a", "JP", &[("amount", "100")]),
            transfer("b", "JP", &[("amount", "50")]),
        ];
        assert!(!balanced(&statutes));
        let issues = budget_issues(&statutes);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("deficit of 150"), "{issues:?}");
    }

    #[test]
    fn matching_credit_and_debit_balance() {
        let statutes = [
            transfer("pay", "JP", &[("amount", "100.50")]),
            transfer("tax", "JP", &[("amount", "60"), ("direction", "debit")]),
            transfer("fee", "JP", &[("amount", "40.5"), ("direction", "debit")]),
        ];
        assert!(balanced(&statutes));
        assert!(budget_issues(&statutes).is_empty());
    }

    #[test]
    fn jurisdictions_and_currencies_are_separate_ledgers() {
        let statutes = [
            transfer("pay", "JP", &[("amount", "100")]),
            transfer("tax", "DE", &[("amount", "100"), ("direction", "debit")]),
        ];
        assert!(!balanced(&statutes));
        assert_eq!(budget_issues(&statutes).len(), 2);

        let statutes = [
            transfer("pay", "JP", &[("amount", "100"), ("currency", "JPY")]),
            transfer(
                "tax",
                "JP",
                &[
                    ("amount", "100"),
                    ("direction", "debit"),
                    ("currency", "usd"),
                ],
            ),
        ];
        assert!(!balanced(&statutes));
        let ledgers = ledgers(&statutes);
        assert_eq!(ledgers.ledgers.len(), 2);
    }

    #[test]
    fn a_surplus_is_reported_as_such() {
        let statutes = [transfer(
            "tax",
            "JP",
            &[("amount", "70"), ("direction", "debit")],
        )];
        let issues = budget_issues(&statutes);
        assert!(issues[0].contains("surplus of 70"), "{issues:?}");
    }

    #[test]
    fn unreadable_amounts_leave_the_property_unsatisfied() {
        for params in [
            vec![],
            vec![("amount", "ten")],
            vec![("amount", "-5")],
            vec![("amount", "5"), ("direction", "sideways")],
        ] {
            let statutes = [
                transfer("x", "JP", &params),
                transfer("y", "JP", &[("amount", "0")]),
            ];
            assert!(!balanced(&statutes), "{params:?}");
            let issues = budget_issues(&statutes);
            assert!(
                issues.iter().any(|d| d.contains("undecided")),
                "{params:?}: {issues:?}"
            );
        }
    }

    #[test]
    fn no_transfers_is_trivially_balanced() {
        let statute = Statute::new("g", "G", Effect::new(EffectType::Grant, "x"));
        assert!(balanced(&[statute]));
    }
}
