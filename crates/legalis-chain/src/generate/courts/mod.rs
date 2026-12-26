//! Contracts that decide disputes: by a panel of arbitrators, and by a model
//! whose decisions a person can overrule.
//!
//! Each `.sol` and `.vy` file beside this module is the text of one output or
//! of a part of it, with `__NAME__` in place of the name.

mod ai_dispute;
#[cfg(test)]
mod tests;

use super::{SOLIDITY_HEAD, compose, contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::types::{ArbitrationType, DecentralizedArbitrationConfig};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// The largest first panel: with two appeals the last one has 4 * 31 + 3
/// members, who can still be paid in one transaction.
const MAX_PANEL: u32 = 31;

const APPEALED: &str =
    "    event DisputeAppealed(uint256 indexed disputeId, address indexed by);\n";
const ARBITRABLE_CALL: [(&str, &str); 3] = [
    ("__BASES__", "is IArbitrator "),
    (
        "__EXECUTE_NOTE__",
        "    /// @dev When the arbitrable contract refuses the ruling, nothing has happened and this can be\n    \
         /// tried again; the arbitrators were paid before\n",
    ),
    (
        "__EXECUTE__",
        "        IArbitrable(dispute.creator).rule(disputeId, dispute.ruling);\n",
    ),
];
const ETHER: [(&str, &str); 5] = [
    ("__UNIT__", ", in wei"),
    ("__CONSTRUCTOR__", "uint256 fee"),
    ("__PAYABLE__", "payable "),
    ("__MONEY__", include_str!("money_ether.sol")),
    ("__NO_RULING__", "0"),
];
/// The marks that are empty where nothing was put.
const REST: [(&str, &str); 11] = [
    ("__BASES__", ""),
    ("__USING__", ""),
    ("__PARTY_FIELDS__", ""),
    ("__MONEY_STATE__", ""),
    ("__EVENTS__", ""),
    ("__SETUP__", ""),
    ("__PAYABLE__", ""),
    ("__APPEAL_POSSIBLE__", ""),
    ("__EXECUTE_NOTE__", ""),
    ("__EXECUTE__", ""),
    ("__APPEAL__", ""),
];

const CUSTOM: [(&str, &str); 3] = [
    (
        "__NOTICE__",
        "Decides disputes between two parties by a panel drawn by lot",
    ),
    (
        "__PARTY_FIELDS__",
        "        address respondent;\n        bytes32 disputeHash;\n",
    ),
    ("__CREATE__", include_str!("custom_create.sol")),
];
const CUSTOM_EVENTS: &str = "    event DisputeCreated(
        uint256 indexed disputeId,
        address indexed claimant,
        address indexed respondent,
        bytes32 disputeHash
    );
    event EvidenceSubmitted(uint256 indexed disputeId, address indexed party, bytes32 evidenceHash);
";

const KLEROS: [(&str, &str); 3] = [
    (
        "__NOTICE__",
        "Arbitrator with the interface of ERC-792, as Kleros has it, and a panel of its own",
    ),
    ("__CREATE__", include_str!("kleros_create.sol")),
    (
        "__APPEAL_POSSIBLE__",
        "        if (appealable) {\n            \
         emit AppealPossible(disputeId, IArbitrable(dispute.creator));\n        }\n",
    ),
];

const ARAGON: [(&str, &str); 9] = [
    (
        "__NOTICE__",
        "Arbitrator with the interface of Aragon Court and a panel of its own",
    ),
    ("__USING__", "    using SafeERC20 for IERC20;\n\n"),
    ("__UNIT__", ", in units of feeToken"),
    (
        "__MONEY_STATE__",
        "    /// @notice Pays fees and stakes; must not take a fee of its own\n    \
         IERC20 public immutable feeToken;\n",
    ),
    ("__CONSTRUCTOR__", "IERC20 token, uint256 fee"),
    (
        "__SETUP__",
        "        require(address(token).code.length > 0, \"Token required\");\n        \
         feeToken = token;\n",
    ),
    ("__CREATE__", include_str!("aragon_create.sol")),
    ("__MONEY__", include_str!("money_token.sol")),
    ("__NO_RULING__", "2"),
];
const ARAGON_EVENTS: &str = "    event DisputeCreated(
        uint256 indexed disputeId,
        address indexed subject,
        uint256 possibleRulings,
        bytes metadata
    );
";
const TOKEN_IMPORTS: &str = "import \"@openzeppelin/contracts/token/ERC20/IERC20.sol\";
import \"@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol\";

";

impl ContractGenerator {
    /// Generates a contract in which arbitrators decide disputes.
    ///
    /// * [`ArbitrationType::Custom`]: disputes between two parties.
    /// * [`ArbitrationType::Kleros`]: the interface of ERC-792, so that an
    ///   arbitrable contract written for Kleros can use it; the contract calls
    ///   `rule` of the arbitrable contract.
    /// * [`ArbitrationType::AragonCourt`]: the interface `IArbitrator` of
    ///   Aragon Court with its numbers for rulings (2 refused, 3 and up);
    ///   stakes and fees are paid in the ERC-20 token of the constructor.
    /// * [`ArbitrationType::MultiSig`]: the `num_arbitrators` named in the
    ///   constructor decide. They have no stake: `min_arbitrator_stake` does
    ///   not apply.
    ///
    /// The first three hold their own court; they do not pass disputes on to
    /// Kleros or Aragon Court. Anyone registers with the stake
    /// `min_arbitrator_stake`, in the smallest unit; a stake that is worth
    /// little lets one person take many places. The evidence phase ends
    /// after `evidence_period` blocks; then `num_arbitrators` are drawn by lot
    /// with the hash of a block that was unknown when the pool was fixed. A
    /// ruling needs more than half of the panel, otherwise there is none.
    /// With `appeal_enabled` two appeals go to panels of twice the size plus
    /// one; the named arbitrators vote again, once. Voting and the time for
    /// an appeal last as long as the evidence phase. Members of a drawn panel
    /// who do not vote lose their stake.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// panel of 0 or more than 31, an evidence period of 0 and, where anyone
    /// can register, a stake of 0; an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms than
    /// Solidity.
    pub fn generate_arbitration_contract(
        &self,
        contract_name: &str,
        config: &DecentralizedArbitrationConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Arbitration contracts")?;
        checked_name("contract name", contract_name)?;
        let refuse = |text: String| Err(ChainError::GenerationError(text));
        if !(1..=MAX_PANEL).contains(&config.num_arbitrators) {
            return refuse(format!(
                "a panel of {} arbitrators, not between 1 and {MAX_PANEL}",
                config.num_arbitrators
            ));
        }
        if config.evidence_period == 0 {
            return refuse("an evidence period of 0 blocks".to_string());
        }
        let kind = config.arbitration_type;
        if kind != ArbitrationType::MultiSig && config.min_arbitrator_stake == 0 {
            return refuse(
                "a stake of 0: one person could take every place on a panel".to_string(),
            );
        }
        let appeals = config.appeal_enabled;
        let only = |text: &'static str| if appeals { text } else { "" };
        let panel = config.num_arbitrators.to_string();
        let evidence = config.evidence_period.to_string();
        let stake = config.min_arbitrator_stake.to_string();
        let events = |own: &str| format!("{own}{}", only(APPEALED));
        let (text, events, parts) = match kind {
            ArbitrationType::MultiSig => (
                include_str!("multisig.sol").to_string(),
                only(APPEALED).to_string(),
                vec![
                    ("__APPEALS__", if appeals { "1" } else { "0" }),
                    ("__APPEAL__", only(include_str!("multisig_appeal.sol"))),
                ],
            ),
            ArbitrationType::Custom => (
                include_str!("court.sol").to_string(),
                events(CUSTOM_EVENTS),
                [
                    &CUSTOM[..],
                    &ETHER,
                    &[("__APPEAL__", only(include_str!("custom_appeal.sol")))],
                ]
                .concat(),
            ),
            ArbitrationType::Kleros => (
                [
                    include_str!("kleros_interface.sol"),
                    include_str!("court.sol"),
                ]
                .concat(),
                String::new(),
                [&KLEROS[..], &ETHER, &ARBITRABLE_CALL].concat(),
            ),
            ArbitrationType::AragonCourt => (
                [
                    TOKEN_IMPORTS,
                    include_str!("aragon_interface.sol"),
                    include_str!("court.sol"),
                ]
                .concat(),
                events(ARAGON_EVENTS),
                [
                    &ARAGON[..],
                    &ARBITRABLE_CALL,
                    &[("__APPEAL__", only(include_str!("aragon_appeal.sol")))],
                ]
                .concat(),
            ),
        };
        let common = [
            ("__EVENTS__", events.as_str()),
            ("__PANEL__", panel.as_str()),
            ("__EVIDENCE__", evidence.as_str()),
            ("__STAKE__", stake.as_str()),
            ("__APPEALS__", if appeals { "2" } else { "0" }),
            ("__APPEAL_PERIOD__", only(", and the time for an appeal,")),
        ];
        let source = compose(
            &format!("{SOLIDITY_HEAD}{text}"),
            &[&parts[..], &common, &REST, &[("__NAME__", contract_name)]].concat(),
        );
        Ok(contract(
            contract_name.to_string(),
            source,
            TargetPlatform::Solidity,
            None,
        ))
    }
}
