//! Solidity contracts: the plain contract, its ABI, interface and library.

use legalis_core::Statute;

use super::effects::{Coin, ETHER, Outcome, Payment, outcome};
use super::solidity_effect::SolidityEffect;
use super::{Checks, abi, contract, title};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::contract_identifier;
use crate::lowering::dialect::Language;
use crate::lowering::lower;
use crate::types_19::{GeneratedContract, TargetPlatform};

pub(super) const HEADER: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.0;\n\n";

pub(super) fn requires(checks: &Checks) -> ChainResult<String> {
    checks.statements(|test, check| {
        format!("        require({test}, \"{}\");\n", checks.refusal(check))
    })
}

/// The checks of a statute for a contract with sorted parameters.
pub(super) fn sorted(statute: &Statute) -> ChainResult<Checks> {
    Ok(Checks::new(
        Language::Solidity,
        lower(statute, "Solidity")?.sorted(),
    ))
}

pub(super) fn name_of(statute: &Statute) -> String {
    contract_identifier(TargetPlatform::Solidity, &statute.id)
}

/// `type name` pairs joined for a parameter list.
pub(super) fn parameter_list(checks: &Checks, separator: &str) -> String {
    checks
        .parameters()
        .iter()
        .map(|(name, kind)| format!("{kind} {name}"))
        .collect::<Vec<_>>()
        .join(separator)
}

pub(super) fn natspec(checks: &Checks) -> String {
    checks
        .facts()
        .map(|input| format!("    /// @param {} {}\n", input.name, input.meaning))
        .collect()
}

/// The checking function under the given name.
pub(super) fn check_function(checks: &Checks, name: &str) -> ChainResult<String> {
    let parameters = parameter_list(checks, ",\n        ");
    let parameters = if parameters.is_empty() {
        parameters
    } else {
        format!("\n        {parameters}\n    ")
    };
    Ok(format!(
        "    /// @dev Reverts unless every condition of the statute holds for the stated facts\n\
         {}    function {name}({parameters}) public returns (bool) {{\n\
         {}        emit EligibilityChecked(msg.sender, true);\n        return true;\n    }}\n",
        natspec(checks),
        requires(checks)?
    ))
}

impl ContractGenerator {
    /// Generates a Solidity contract whose `checkEligibility` reverts unless
    /// the statute applies to the stated facts.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        self.solidity_with(statute, Some(ETHER), "")
    }

    /// The contract for a chain with the given coin, with further functions
    /// before its closing brace.
    pub(super) fn solidity_with(
        &self,
        statute: &Statute,
        coin: Option<Coin>,
        functions: &str,
    ) -> ChainResult<GeneratedContract> {
        self.solidity_named(name_of(statute), statute, coin, functions)
    }

    /// The same contract under a name that is an identifier.
    pub(super) fn solidity_named(
        &self,
        name: String,
        statute: &Statute,
        coin: Option<Coin>,
        functions: &str,
    ) -> ChainResult<GeneratedContract> {
        let source = format!(
            r#"{HEADER}/// @title {title}
/// @notice Auto-generated from Legalis-RS
/// @dev Gas-optimized smart contract with comprehensive event logging
contract {name} {{
    /// @notice Emitted when eligibility is checked
    /// @param entity The address being checked
    /// @param result Whether the entity is eligible
    event EligibilityChecked(address indexed entity, bool result);

    /// @notice Emitted when an effect is applied
    /// @param beneficiary The address receiving the effect
    /// @param effectType The type of effect applied
    event EffectApplied(address indexed beneficiary, string effectType);

    /// @dev Using immutable for gas optimization
    address public immutable owner;
    /// @dev Mapping for O(1) eligibility lookup
    mapping(address => bool) public eligible;

    /// @notice Initialize the contract
    constructor() {{
        owner = msg.sender;
    }}

    /// @notice Check if an entity meets the preconditions
{check}
    /// @notice Apply the legal effect
{apply}{functions}}}
"#,
            title = title(statute),
            check = self.generate_solidity_check_function(statute)?,
            apply = SolidityEffect::new(statute, coin)?.functions(false),
        );
        abi::described(name, source, TargetPlatform::Solidity)
    }

    /// The `checkEligibility` function of a statute.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity_check_function(&self, statute: &Statute) -> ChainResult<String> {
        check_function(&sorted(statute)?, "checkEligibility")
    }

    /// The `applyEffect` function of a statute, for a chain whose coin is
    /// ether, together with the declarations it needs. Only the owner can
    /// apply an effect.
    ///
    /// A `MonetaryTransfer` pays its parameter `amount`: in ether, sent with
    /// the call, when `currency` is `ETH`, and otherwise in an ERC-20 token
    /// that the owner names once and pays from its own balance.
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::UnsupportedEffect`] for a payment without a
    /// positive amount, or one the beneficiary has to make (a tax, a fine).
    pub fn generate_solidity_apply_function(&self, statute: &Statute) -> ChainResult<String> {
        Ok(SolidityEffect::new(statute, Some(ETHER))?.functions(false))
    }

    /// The ABI of [`Self::generate_solidity`] as JSON.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity_abi(&self, statute: &Statute) -> ChainResult<String> {
        let contract = self.generate_solidity(statute)?;
        abi::of(&contract.source, &contract.name, TargetPlatform::Solidity)
    }

    /// The interface `I<Contract>` of the generated contract.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity_interface(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = sorted(statute)?;
        let effect = SolidityEffect::new(statute, Some(ETHER))?;
        let name = format!("I{}", name_of(statute));
        let source = format!(
            r#"{HEADER}/// @title {name}
/// @notice Interface for {title} statute contract
interface {name} {{
    /// @notice Emitted when eligibility is checked
    event EligibilityChecked(address indexed entity, bool result);

    /// @notice Emitted when an effect is applied
    event EffectApplied(address indexed beneficiary, string effectType);

    /// @notice Check if an entity meets the preconditions
{natspec}    function checkEligibility({parameters}) external returns (bool);

    /// @notice Apply the legal effect
    function applyEffect(address beneficiary) external{payable};

    /// @notice Get contract owner
    function owner() external view returns (address);

    /// @notice Check eligibility status
    function eligible(address entity) external view returns (bool);
{further}}}
"#,
            title = title(statute),
            natspec = natspec(&checks),
            parameters = parameter_list(&checks, ", "),
            payable = effect.payable(),
            further = effect.interface(),
        );
        Ok(contract(name, source, TargetPlatform::Solidity, None))
    }

    /// A library with the rule of the statute as a function without side
    /// effects, and two comparison helpers.
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity_library(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        let checks = sorted(statute)?;
        let name = format!("{}Lib", name_of(statute));
        let source = format!(
            r#"{HEADER}/// @title {name}
/// @notice Library with shared logic
library {name} {{
    /// @notice Whether every condition of the statute holds for the stated facts
{natspec}    /// @return True if the statute applies
    function meetsConditions({parameters}) internal {mutability} returns (bool) {{
        return {expression};
    }}

    /// @notice Whether an age reaches a minimum
    /// @param age The age to validate
    /// @param minAge Minimum required age
    /// @return True if age meets requirement
    function validateAge(uint256 age, uint256 minAge) internal pure returns (bool) {{
        return age >= minAge;
    }}

    /// @notice Whether an income stays below a limit
    /// @param income The income to validate
    /// @param maxIncome Limit the income must stay below
    /// @return True if income meets requirement
    function validateIncome(uint256 income, uint256 maxIncome) internal pure returns (bool) {{
        return income < maxIncome;
    }}
}}
"#,
            natspec = natspec(&checks),
            parameters = parameter_list(&checks, ", "),
            mutability = if checks.rule.uses_time() {
                "view"
            } else {
                "pure"
            },
            expression = checks.expression()?,
        );
        Ok(contract(name, source, TargetPlatform::Solidity, None))
    }
}

impl ContractGenerator {
    /// Markdown documentation of the contract of
    /// [`ContractGenerator::generate_solidity`].
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_solidity_api_docs(&self, statute: &Statute) -> ChainResult<String> {
        let checks = sorted(statute)?;
        let outcome = outcome(statute, Some(ETHER))?;
        let apply = match &outcome {
            Outcome::Paid(Payment::Coin { .. }) => {
                "function applyEffect(address beneficiary) public payable"
            }
            _ => "function applyEffect(address beneficiary) public",
        };
        Ok(api_docs(
            statute,
            &checks,
            &name_of(statute),
            &Signatures {
                language: "solidity",
                check: format!(
                    "function checkEligibility({}) public returns (bool)",
                    parameter_list(&checks, ", ")
                ),
                apply,
                effect: effect_docs(
                    &outcome,
                    [
                        "eligible",
                        "effectApplied",
                        "setPaymentToken",
                        "paymentAmount",
                    ],
                ),
                event: "event EligibilityChecked(address indexed entity, bool result)",
                names: ["checkEligibility", "applyEffect"],
            },
        ))
    }

    /// Markdown documentation of the contract of
    /// [`ContractGenerator::generate_vyper`].
    ///
    /// # Errors
    ///
    /// As [`ContractGenerator::generate`].
    pub fn generate_vyper_api_docs(&self, statute: &Statute) -> ChainResult<String> {
        let checks = Checks::new(Language::Vyper, lower(statute, "Vyper")?.sorted());
        let name = contract_identifier(TargetPlatform::Vyper, &statute.id);
        let outcome = outcome(statute, Some(ETHER))?;
        let apply = match &outcome {
            Outcome::Paid(Payment::Coin { .. }) => {
                "@payable\ndef apply_effect(beneficiary: address)"
            }
            _ => "def apply_effect(beneficiary: address)",
        };
        Ok(api_docs(
            statute,
            &checks,
            &name,
            &Signatures {
                language: "python",
                check: format!(
                    "def check_eligibility({}) -> bool",
                    super::typed(&checks.parameters(), ", ")
                ),
                apply,
                effect: effect_docs(
                    &outcome,
                    [
                        "eligible",
                        "effect_applied",
                        "set_payment_token",
                        "payment_amount",
                    ],
                ),
                event: "event EligibilityChecked:\n    entity: indexed(address)\n    result: bool",
                names: ["check_eligibility", "apply_effect"],
            },
        ))
    }
}

struct Signatures {
    language: &'static str,
    check: String,
    apply: &'static str,
    /// What applying the effect does, and where to read it.
    effect: String,
    event: &'static str,
    names: [&'static str; 2],
}

/// What applying the effect does, for the readers of the documentation.
/// `names` are the functions of the target for: whether the beneficiary is
/// eligible, whether the effect applies, the token, and the sum to pay.
fn effect_docs(outcome: &Outcome, names: [&str; 4]) -> String {
    let [eligible, applied, set_token, amount] = names;
    match outcome {
        Outcome::Granted => {
            format!("The contract records the beneficiary as eligible: `{eligible}(beneficiary)`.")
        }
        Outcome::Applied { .. } => {
            format!("The contract records that the effect applies: `{applied}(beneficiary)`.")
        }
        Outcome::Paid(Payment::Coin { amount }) => format!(
            "Every call pays the beneficiary {amount} wei, which the owner sends with the call\n\
             (`PAYMENT`). `paid(beneficiary)` is the sum of the payments."
        ),
        Outcome::Paid(Payment::Token { .. }) => format!(
            "Every call pays the beneficiary `{amount}()` units of an ERC-20 token from the account\n\
             of the owner, who first names the token (`{set_token}`, once) and approves the\n\
             contract for the sum. Nothing checks that the token is worth the currency of the\n\
             statute. `paid(beneficiary)` is the sum of the payments."
        ),
    }
}

fn api_docs(statute: &Statute, checks: &Checks, name: &str, signatures: &Signatures) -> String {
    let Signatures {
        language,
        check,
        apply,
        effect,
        event,
        names: [check_name, apply_name],
    } = signatures;
    let parameters: String = checks
        .facts()
        .map(|input| format!("- `{}`: {}\n", input.name, input.meaning))
        .collect();
    format!(
        r#"# {name} API Documentation

## Overview

{title}

## Functions

### {check_name}

```{language}
{check}
```

Reverts unless the statute applies to the stated facts at the time of the block. The contract
takes the facts as they are stated; who calls it has to know them to be true.

**Parameters:**
{parameters}
**Returns:**
- `bool`: always true; the call reverts otherwise

### {apply_name}

```{language}
{apply}
```

Applies the statute effect to a beneficiary. Only the owner can call it; it does not check
eligibility.

{effect}

**Parameters:**
- `beneficiary`: The address to apply the effect to

## Events

### EligibilityChecked

```{language}
{event}
```

"#,
        title = title(statute),
    )
}
