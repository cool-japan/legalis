//! Vyper contracts.

use legalis_core::Statute;

use super::effects::{ETHER, Outcome, Payment, description, outcome};
use super::{Checks, contract, title, typed};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::contract_identifier;
use crate::lowering::dialect::Language;
use crate::lowering::lower;
use crate::types_19::{GeneratedContract, TargetPlatform};

pub(super) fn asserts(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| format!("    assert {test}, \"{}\"\n", checks.refusal(check)))
}

/// What the effect adds to the contract.
struct VyperEffect {
    version: &'static str,
    interface: &'static str,
    storage: String,
    decorator: &'static str,
    statements: String,
    functions: String,
}

fn effect(outcome: &Outcome) -> VyperEffect {
    let plain = VyperEffect {
        version: "^0.3.0",
        interface: "",
        storage: String::new(),
        decorator: "",
        statements: String::new(),
        functions: String::new(),
    };
    match outcome {
        Outcome::Granted => VyperEffect {
            statements: "    self.eligible[beneficiary] = True\n".to_string(),
            ..plain
        },
        Outcome::Applied { revokes } => VyperEffect {
            storage: "effect_applied: public(HashMap[address, bool])\n".to_string(),
            statements: format!(
                "{}    self.effect_applied[beneficiary] = True\n",
                if *revokes {
                    "    self.eligible[beneficiary] = False\n"
                } else {
                    ""
                }
            ),
            ..plain
        },
        Outcome::Paid(Payment::Coin { amount }) => VyperEffect {
            storage: format!(
                "# What one application of the effect pays, in wei; the owner sends it with the call\n\
                 PAYMENT: public(constant(uint256)) = {amount}\n\
                 # Total paid to each beneficiary, in wei\n\
                 paid: public(HashMap[address, uint256])\n"
            ),
            decorator: "@payable\n",
            statements: "    assert msg.value == PAYMENT, \"Send exactly PAYMENT\"\n    \
                 self.paid[beneficiary] += msg.value\n    \
                 raw_call(beneficiary, b\"\", value=msg.value)\n"
                .to_string(),
            ..plain
        },
        Outcome::Paid(Payment::Token { units, divisor }) => VyperEffect {
            // `default_return_value` came with 0.3.4.
            version: "^0.3.4",
            interface: r#"
interface PaymentToken:
    def decimals() -> uint8: view
    def balanceOf(account: address) -> uint256: view
    def transferFrom(sender: address, receiver: address, amount: uint256) -> bool: nonpayable
"#,
            storage: "# The ERC-20 token the owner chose for the currency of the statute\n\
                 payment_token: public(address)\n\
                 # Total paid to each beneficiary, in base units of the token\n\
                 paid: public(HashMap[address, uint256])\n"
                .to_string(),
            decorator: "",
            statements: r#"    amount: uint256 = self._payment_amount()
    balance: uint256 = PaymentToken(self.payment_token).balanceOf(beneficiary)
    self.paid[beneficiary] += amount
    # Some tokens return nothing, others False instead of reverting.
    assert PaymentToken(self.payment_token).transferFrom(self.owner, beneficiary, amount, default_return_value=True), "Payment failed"
    assert PaymentToken(self.payment_token).balanceOf(beneficiary) == balance + amount, "Payment not received in full"
"#
            .to_string(),
            functions: format!(
                r#"
@external
def set_payment_token(token: address):
    """Set the token of the payments, once. The owner answers for its value"""
    assert msg.sender == self.owner, "Only owner can set the token"
    assert self.payment_token == empty(address), "Token already set"
    assert token.is_contract, "Not a token"
    self.payment_token = token

@internal
@view
def _payment_amount() -> uint256:
    assert self.payment_token != empty(address), "Payment token not set"
    units: uint256 = {units} * 10 ** convert(PaymentToken(self.payment_token).decimals(), uint256)
    assert units % {divisor} == 0, "Token has too few decimals"
    return units / {divisor}

@external
@view
def payment_amount() -> uint256:
    """What one application pays, in base units of the token; the owner has to approve it"""
    return self._payment_amount()
"#
            ),
        },
    }
}

impl ContractGenerator {
    /// Generates a Vyper contract whose `check_eligibility` reverts unless
    /// the statute applies to the stated facts, and whose `apply_effect`
    /// lets the owner record the effect or make the payment (in ether, or in
    /// an ERC-20 token for any other currency).
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_vyper(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = Checks::new(Language::Vyper, lower(statute, "Vyper")?.sorted());
        let VyperEffect {
            version,
            interface,
            storage,
            decorator,
            statements,
            functions,
        } = effect(&outcome(statute, Some(ETHER))?);
        let source = format!(
            r#"# @version {version}
# @title {title}
# @notice Auto-generated from Legalis-RS
{interface}
owner: public(address)
eligible: public(HashMap[address, bool])
{storage}
event EligibilityChecked:
    entity: indexed(address)
    result: bool

event EffectApplied:
    beneficiary: indexed(address)
    effect_type: String[100]

@external
def __init__():
    self.owner = msg.sender

# Inputs:
{notes}@external
def check_eligibility({parameters}) -> bool:
    """Check if an entity meets the preconditions; reverts if it does not"""
{checks}    log EligibilityChecked(msg.sender, True)
    return True

@external
{decorator}def apply_effect(beneficiary: address):
    """Apply the legal effect"""
    # {effect}
    assert msg.sender == self.owner, "Only owner can apply effects"
    assert beneficiary != empty(address), "Invalid beneficiary"
{statements}    log EffectApplied(beneficiary, "{effect_type:?}")
{functions}"#,
            title = title(statute),
            notes = checks.input_notes("#   "),
            parameters = typed(&checks.parameters(), ", "),
            checks = asserts(&checks)?,
            effect = description(statute),
            effect_type = statute.effect.effect_type,
        );
        Ok(contract(
            contract_identifier(TargetPlatform::Vyper, &statute.id),
            source,
            TargetPlatform::Vyper,
            None,
        ))
    }
}
