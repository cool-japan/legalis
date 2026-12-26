//! One intent, and the ways to keep others from using what they see of it
//! before it is in a block.

use num_bigint::BigUint;

use super::conditions::{deadline, intent_checks, word};
use super::{Template, refuse, text};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::{abi, bounded_text, compose, insert};
use crate::ident::{checked_name, comment, quoted};
use crate::types::IntentSpecification;
use crate::types_19::{
    ChainError, GeneratedContract, IntentCondition, IntentConstraintType, MevProtectionStrategy,
};
use crate::verifiers::solidity::{Attested, Statement};

/// Gas for a solver in an auction without a `MaxGasCost`.
const SOLVER_GAS: u32 = 1_000_000;

/// Slippage below an average price without a `MaxSlippage`, in basis points.
const SLIPPAGE: u32 = 100;

/// A limit and whether missing it is a failure.
type Limit = Option<(BigUint, bool)>;

/// What the constraints and preferences of an intent mean for its contract.
#[derive(Default)]
pub(super) struct Limits {
    pub(super) gas: Limit,
    pub(super) output: Limit,
    slippage: Option<BigUint>,
    /// What the contract cannot check, as lines of a comment.
    pub(super) notes: Vec<String>,
}

impl Limits {
    /// `priced` tells whether there is an average price to measure a
    /// slippage by.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for a strict
    /// constraint that no contract can check, and an error for one that is
    /// there twice or is no number.
    pub(super) fn of(intent: &IntentSpecification, priced: bool) -> ChainResult<Self> {
        let mut out = Self::default();
        for constraint in &intent.constraints {
            let kind = &constraint.constraint_type;
            let value = || word(&format!("the constraint {kind:?}"), &constraint.value);
            let twice = match kind {
                IntentConstraintType::MaxGasCost => {
                    out.gas.replace((value()?, constraint.strict)).is_some()
                }
                IntentConstraintType::MinOutput => {
                    out.output.replace((value()?, constraint.strict)).is_some()
                }
                IntentConstraintType::MaxSlippage if priced => {
                    let slippage = value()?;
                    if slippage > BigUint::from(10_000_u16) {
                        return refuse(format!("a slippage of {slippage} basis points"));
                    }
                    out.slippage.replace(slippage).is_some()
                }
                _ if constraint.strict => {
                    return Err(ChainError::unsupported(format!(
                        "the strict intent constraint {kind:?} '{}': a contract can check \
                         MaxGasCost, MinOutput and, with the strategy Twap, MaxSlippage",
                        comment(&constraint.value)
                    )));
                }
                _ => {
                    out.notes.push(format!(
                        "Not checked here: {kind:?} {}",
                        comment(&constraint.value)
                    ));
                    false
                }
            };
            if twice {
                return refuse(format!("the constraint {kind:?} is there twice"));
            }
        }
        let wishes = &intent.solver_preferences;
        let mut list = vec![format!("network {}", comment(&wishes.network))];
        for (wish, name) in [
            (wishes.mev_protection, "protection against reordering"),
            (wishes.privacy, "privacy"),
            (wishes.allow_cross_chain, "other chains allowed"),
        ] {
            if wish {
                list.push(name.to_string());
            }
        }
        out.notes.push(format!(
            "Wishes for the solver, not checked here: {}",
            list.join(", ")
        ));
        Ok(out)
    }
}

/// The most that a solver is paid.
pub(super) fn fee(intent: &IntentSpecification) -> ChainResult<u64> {
    match intent.solver_preferences.max_fee_bps {
        fee @ 0..=10_000 => Ok(fee),
        fee => refuse(format!(
            "a fee of {fee} basis points is more than everything"
        )),
    }
}

/// Lines that end a function with "no" unless each condition holds.
/// `indent` counts spaces.
pub(super) fn tests(
    conditions: &[IntentCondition],
    vyper: bool,
    indent: usize,
) -> ChainResult<String> {
    let space = " ".repeat(indent);
    intent_checks(conditions, |test, _| {
        if vyper {
            format!("{space}if not ({test}):\n{space}    return False\n")
        } else {
            format!("{space}if (!({test})) return false;\n")
        }
    })
}

/// `lines` as comment lines.
pub(super) fn noted(vyper: bool, lines: &[String]) -> String {
    let start = if vyper { "#" } else { "///" };
    lines.iter().map(|l| format!("{start} {l}\n")).collect()
}

fn strategy_text(strategy: Option<MevProtectionStrategy>) -> &'static str {
    match strategy {
        None => "Its owner names the solver",
        Some(MevProtectionStrategy::CommitReveal) => {
            "Its owner commits to the execution first and reveals it in a later block"
        }
        Some(MevProtectionStrategy::PrivateMempool) => {
            "Its owner signs orders for a relay that keeps them to itself"
        }
        Some(MevProtectionStrategy::ThresholdEncryption) => {
            "The execution is encrypted until its place in the chain is fixed"
        }
        Some(MevProtectionStrategy::BatchAuction) => {
            "Solvers bid for it; the order of the bids does not count"
        }
        Some(MevProtectionStrategy::Twap) => {
            "The solver converts ether into a token, close to the average price or better"
        }
    }
}

fn source(
    intent: &IntentSpecification,
    strategy: Option<MevProtectionStrategy>,
    name: &str,
    vyper: bool,
) -> ChainResult<String> {
    checked_name("contract name", name)?;
    let is = |wanted| strategy == Some(wanted);
    let twap = is(MevProtectionStrategy::Twap);
    let relay = is(MevProtectionStrategy::PrivateMempool);
    let auction = is(MevProtectionStrategy::BatchAuction);
    let threshold = is(MevProtectionStrategy::ThresholdEncryption);
    let commit = is(MevProtectionStrategy::CommitReveal);
    let limits = Limits::of(intent, twap)?;
    let hard = |limit: &Limit| limit.as_ref().is_some_and(|(_, strict)| *strict);
    let soft = |limit: &Limit| limit.as_ref().is_some_and(|(_, strict)| !*strict);
    let bounded = !intent.postconditions.is_empty() || hard(&limits.output);
    if auction && !bounded {
        return refuse(
            "an auction needs a postcondition or a strict MinOutput: nothing else tells whether \
             the winner has earned its fee",
        );
    }
    if auction
        && let Some((gas, _)) = &limits.gas
        && *gas > BigUint::from(20_000_000_u32)
    {
        return refuse(format!(
            "a gas limit of {gas} for the solver does not fit into a block"
        ));
    }
    let parts = [
        ("plain", strategy.is_none() || twap),
        ("twap", twap),
        ("relay", relay),
        ("auction", auction),
        ("threshold", threshold),
        ("commit", commit),
        ("committed", commit || threshold),
        ("post", !intent.postconditions.is_empty()),
        ("gas", limits.gas.is_some()),
        ("output", limits.output.is_some()),
        ("measured", limits.output.is_some()),
        ("soft_gas", soft(&limits.gas)),
        ("soft_output", soft(&limits.output)),
        ("hard_output", hard(&limits.output)),
        ("missed", soft(&limits.gas) || soft(&limits.output)),
    ];
    let template = Template {
        solidity: include_str!("spec.sol"),
        vyper: include_str!("spec.vy"),
    };
    let parameters = match (strategy, vyper) {
        (Some(MevProtectionStrategy::PrivateMempool), false) => "address relay",
        (Some(MevProtectionStrategy::PrivateMempool), true) => "relay: address",
        (Some(MevProtectionStrategy::ThresholdEncryption), false) => {
            "address[] memory keyHolders, uint256 keyThreshold"
        }
        (Some(MevProtectionStrategy::ThresholdEncryption), true) => {
            "key_holders: DynArray[address, 64], threshold: uint256"
        }
        (Some(MevProtectionStrategy::Twap), false) => {
            "IERC20Metadata outputToken, IAveragePrice averagePrice"
        }
        (Some(MevProtectionStrategy::Twap), true) => {
            "output_token: address, average_price: address"
        }
        _ => "",
    };
    let gas = limits.gas.as_ref().map(|(gas, _)| gas.to_string());
    let gas_option = match (auction, hard(&limits.gas), vyper) {
        (true, _, false) => ", gas: SOLVER_GAS",
        (true, _, true) => ", gas=SOLVER_GAS",
        (false, true, false) => ", gas: MAX_GAS",
        (false, true, true) => ", gas=MAX_GAS",
        (false, false, _) => "",
    };
    let attested = Attested::new(name, None)?;
    let order = Statement::new(
        "Execution",
        0,
        &[
            ("address", "solver", "solver"),
            ("uint256", "value", "value"),
            ("uint256", "fee", "fee"),
            ("bytes", "instructions", "instructions"),
        ],
    );
    let signed = relay && !vyper;
    let or = |wanted: bool, text: &str| {
        if wanted {
            text.to_string()
        } else {
            String::new()
        }
    };
    let body = compose(
        &text(vyper, &template, "", &parts),
        &[
            (
                "__SOLVER__",
                if vyper {
                    include_str!("solver.vy").trim_end()
                } else {
                    include_str!("solver.sol")
                },
            ),
            ("__BASE__", &or(signed, &format!("{}\n", attested.base))),
            ("__INHERITS__", &or(signed, "is AttestedStatements ")),
            (
                "__INITIALIZER__",
                &or(
                    signed,
                    &format!("AttestedStatements(\"{name}\", msg.sender) "),
                ),
            ),
            ("__DECLARATION__", &or(signed, &order.declaration())),
            ("__REQUIRE__", &or(signed, &order.require())),
            ("__GAS__", gas_option),
        ],
    );
    let limit = |what: &str, text: &str, most: usize| {
        if vyper {
            bounded_text(what, text, most)
        } else {
            Ok(quoted(text))
        }
    };
    let number = |limit: &Limit| {
        limit
            .as_ref()
            .map_or_else(String::new, |(n, _)| n.to_string())
    };
    let mut notes = limits.notes.clone();
    if vyper && commit {
        notes.push("Commitments hash the hash of the instructions".to_string());
    }
    let indent = if vyper { 4 } else { 8 };
    Ok(insert(
        &body,
        &[
            ("__STRATEGY__", strategy_text(strategy)),
            ("__PARAMETERS__", parameters),
            ("__FEE_BPS__", &fee(intent)?.to_string()),
            ("__MAX_GAS__", gas.as_deref().unwrap_or_default()),
            (
                "__SOLVER_GAS__",
                &gas.clone().unwrap_or_else(|| SOLVER_GAS.to_string()),
            ),
            ("__MIN_OUTPUT__", &number(&limits.output)),
            (
                "__SLIPPAGE__",
                &limits
                    .slippage
                    .clone()
                    .unwrap_or_else(|| BigUint::from(SLIPPAGE))
                    .to_string(),
            ),
            ("__DEADLINE__", &deadline(intent)),
            (
                "__PRECONDITIONS__",
                &tests(&intent.preconditions, vyper, indent)?,
            ),
            (
                "__POSTCONDITIONS__",
                &tests(&intent.postconditions, vyper, indent)?,
            ),
            ("__ID__", &limit("the id of the intent", &intent.id, 64)?),
            (
                "__OUTCOME_TEXT__",
                &limit("the outcome of the intent", &intent.outcome, 256)?,
            ),
            ("__OUTCOME__", &comment(&intent.outcome)),
            ("__NOTES__", noted(vyper, &notes).as_str()),
            ("__NAME__", name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates a contract for an intent: its owner names a solver and what
    /// the solver is given, the solver brings the outcome about, and is paid
    /// when the postconditions hold. In Solidity or Vyper.
    ///
    /// The pre- and postconditions are checked around the call of the solver:
    /// a `Timestamp` condition compares the time of the block, a `Balance`
    /// condition the balance in wei of the address `target`. When the
    /// postconditions hold before the call, nobody is paid. Without any, the
    /// owner alone answers for the choice of the solver.
    ///
    /// Of the constraints, `MaxGasCost` limits the gas of the solver and
    /// `MinOutput` is the least that it has to send back in wei; when they are
    /// not strict, the contract logs that they were missed. The fee is at most
    /// `max_fee_bps` of the ether that the solver is given. The other
    /// preferences are comments: a contract cannot check them.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// types of conditions, for other constraints that are strict, and for
    /// other platforms. [`ChainError::GenerationError`] for operators other
    /// than `==`, `!=`, `<`, `<=`, `>`, `>=`, values that are not decimal
    /// numbers, a fee above 10000 basis points and, in Vyper, an id longer
    /// than 64 or an outcome longer than 256 bytes.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, IntentSpecification, SolverPreferences};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let intent = IntentSpecification {
    ///     id: "legal-transfer-001".to_string(),
    ///     outcome: "Transfer property rights with compliance".to_string(),
    ///     preconditions: vec![],
    ///     postconditions: vec![],
    ///     constraints: vec![],
    ///     deadline: Some(1234567890),
    ///     solver_preferences: SolverPreferences::default(),
    /// };
    /// let contract = generator.generate_intent_spec_contract(&intent).unwrap();
    /// assert!(contract.source.contains("Intent"));
    /// ```
    pub fn generate_intent_spec_contract(
        &self,
        intent: &IntentSpecification,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("Intent{}", to_pascal_case(&intent.id));
        let source = if self.intent_language("Intent contracts")? {
            self.generate_vyper_intent_contract(intent, &name)?
        } else {
            self.generate_solidity_intent_contract(intent, &name)?
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_intent_spec_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_intent_contract(
        &self,
        intent: &IntentSpecification,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(intent, None, contract_name, false)
    }

    /// The Vyper source of [`Self::generate_intent_spec_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_intent_contract(
        &self,
        intent: &IntentSpecification,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(intent, None, contract_name, true)
    }

    /// Generates a contract as [`Self::generate_intent_spec_contract`] does,
    /// whose execution others cannot use for themselves before it is in a
    /// block.
    ///
    /// * [`MevProtectionStrategy::CommitReveal`]: the owner commits to solver,
    ///   amount, fee and instructions, and reveals them in one of the next 200
    ///   blocks. The transaction that reveals them can still be seen; what
    ///   protects it are the conditions and `MinOutput`.
    /// * [`MevProtectionStrategy::PrivateMempool`]: a relay named in the
    ///   constructor hands in orders that the owner signed. The contract
    ///   accepts them from no one else; that the relay keeps them to itself it
    ///   cannot check.
    /// * [`MevProtectionStrategy::ThresholdEncryption`]: the owner submits the
    ///   encrypted execution with a commitment to the plaintext. When enough
    ///   key holders have published their shares, whoever has decrypted it can
    ///   have it executed. Encryption, shares and decryption happen off-chain,
    ///   with a scheme of the users' choice; the contract checks the plaintext
    ///   against the commitment.
    /// * [`MevProtectionStrategy::BatchAuction`]: solvers bid with a deposit
    ///   for 50 blocks, and the lowest fee wins. A solver that fails loses its
    ///   deposit to the owner. The intent needs a postcondition or a strict
    ///   `MinOutput`.
    /// * [`MevProtectionStrategy::Twap`]: the solver converts ether into a
    ///   token, at most `MaxSlippage` basis points (100 without one) below the
    ///   price that a contract of [`Self::generate_twap_oracle`] gives for one
    ///   ether.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_intent_spec_contract`].
    pub fn generate_mev_protected_intent(
        &self,
        intent: &IntentSpecification,
        strategy: MevProtectionStrategy,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("MevProtectedIntent{}", to_pascal_case(&intent.id));
        let source = if self.intent_language("MEV-protected intents")? {
            self.generate_vyper_mev_intent(intent, strategy, &name)?
        } else {
            self.generate_solidity_mev_intent(intent, strategy, &name)?
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_mev_protected_intent`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_mev_intent(
        &self,
        intent: &IntentSpecification,
        strategy: MevProtectionStrategy,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(intent, Some(strategy), contract_name, false)
    }

    /// The Vyper source of [`Self::generate_mev_protected_intent`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_mev_intent(
        &self,
        intent: &IntentSpecification,
        strategy: MevProtectionStrategy,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(intent, Some(strategy), contract_name, true)
    }
}
