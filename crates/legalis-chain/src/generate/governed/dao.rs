//! Votes of a DAO about a statute.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::abi;
use crate::generate::{SOLIDITY_HEAD, bounded_text, compose, insert};
use crate::ident::{checked_name, quoted};
use crate::types_19::{ChainError, DaoStatuteGovernanceConfig, GeneratedContract, TargetPlatform};

const SOLIDITY_STATE: &str = r#"
    /// @notice May make any call in the name of this contract without a vote in emergency mode;
    /// first the account that deployed it
    address public guardian = msg.sender;
    bool public emergencyMode;

"#;
const SOLIDITY_EVENTS: &str = r#"    event GuardianSet(address guardian);
    event EmergencyModeEnabled(uint256 timestamp);
    event EmergencyModeDisabled(uint256 timestamp);
    event EmergencyActionExecuted(
        address indexed target,
        address indexed executor,
        uint256 timestamp
    );
"#;
const VYPER_STATE: &str = r#"# May make any call in the name of this contract without a vote in emergency mode; first the
# account that deployed it
guardian: public(address)
emergency_mode: public(bool)

event GuardianSet:
    guardian: address

event EmergencyModeEnabled:
    timestamp: uint256

event EmergencyModeDisabled:
    timestamp: uint256

event EmergencyActionExecuted:
    target: indexed(address)
    executor: indexed(address)
    timestamp: uint256
"#;

fn dao_text(
    text: &str,
    config: &DaoStatuteGovernanceConfig,
    contract_name: &str,
    statute: &str,
) -> ChainResult<String> {
    checked_name("contract name", contract_name)?;
    let refuse = |text: String| Err(ChainError::GenerationError(text));
    if config.quorum_percentage > 100 {
        return refuse(format!("a quorum of {} percent", config.quorum_percentage));
    }
    if !(1..=100).contains(&config.approval_threshold) {
        return refuse(format!(
            "an approval threshold of {} percent, not between 1 and 100",
            config.approval_threshold
        ));
    }
    // OpenZeppelin's Governor has 32 bits for the voting period.
    if config.voting_period == 0 || config.voting_period > u64::from(u32::MAX) {
        return refuse(format!(
            "a voting period of {} blocks, not between 1 and {}",
            config.voting_period,
            u32::MAX
        ));
    }
    Ok(insert(
        text,
        &[
            ("__VOTING_PERIOD__", &config.voting_period.to_string()),
            ("__QUORUM__", &config.quorum_percentage.to_string()),
            ("__THRESHOLD__", &config.approval_threshold.to_string()),
            ("__COOLDOWN__", &config.proposal_cooldown.to_string()),
            ("__DELAY__", &config.timelock_delay.to_string()),
            ("__STATUTE__", statute),
            ("__NAME__", contract_name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates a contract in which the holders of a token decide about a
    /// statute, in Solidity (on version 5 of OpenZeppelin's Governor with its
    /// timelock) or Vyper (complete in itself).
    ///
    /// Votes are those of an ERC-5805 token that counts blocks, at the moment
    /// of the proposal (Vyper) or the start of the vote (Solidity). A
    /// proposal passes when the votes for it (in Solidity with the
    /// abstentions) reach `quorum_percentage` of all votes and
    /// `approval_threshold` percent of those for and against it. It is
    /// executed `timelock_delay` seconds after it was queued. An account
    /// waits `proposal_cooldown` blocks between two proposals. With
    /// `emergency_enabled` a guardian, first the deployer, can make any call
    /// in the name of the contract without a vote. Compile the Solidity
    /// contract with the optimizer: without it, it exceeds the limit of 24576
    /// bytes.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for percentages above 100, an approval
    /// threshold or a voting period of 0, a voting period of more than
    /// `u32::MAX` blocks and, in Vyper, a statute id longer than 64 bytes; an
    /// error that [`ChainError::is_unsupported`] recognises for other
    /// platforms.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, DaoStatuteGovernanceConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = DaoStatuteGovernanceConfig {
    ///     statute_id: "statute-001".to_string(),
    ///     voting_period: 50400, // ~7 days in blocks
    ///     quorum_percentage: 40,
    ///     approval_threshold: 66,
    ///     proposal_cooldown: 7200, // ~1 day in blocks
    ///     emergency_enabled: true,
    ///     timelock_delay: 172800, // 2 days in seconds
    ///     };
    /// let contract = generator.generate_dao_statute_governance(&config).unwrap();
    /// assert!(contract.source.contains("DaoStatuteGovernance"));
    /// ```
    pub fn generate_dao_statute_governance(
        &self,
        config: &DaoStatuteGovernanceConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("DaoStatuteGovernance{}", to_pascal_case(&config.statute_id));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_dao_governance(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_dao_governance(config, &name)?,
            other => return Err(ChainError::no_template("DAO statute governance", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_dao_statute_governance`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_dao_governance(
        &self,
        config: &DaoStatuteGovernanceConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        let only = |text: &'static str| if config.emergency_enabled { text } else { "" };
        let text = compose(
            &format!("{SOLIDITY_HEAD}{}", include_str!("dao.sol")),
            &[
                ("__EMERGENCY_STATE__\n", only(SOLIDITY_STATE)),
                ("__EMERGENCY_EVENTS__\n", only(SOLIDITY_EVENTS)),
                (
                    "__EMERGENCY__\n",
                    if config.emergency_enabled {
                        include_str!("dao_emergency.sol")
                    } else {
                        "\n"
                    },
                ),
            ],
        );
        dao_text(&text, config, contract_name, &quoted(&config.statute_id))
    }

    /// The Vyper source of [`Self::generate_dao_statute_governance`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_dao_governance(
        &self,
        config: &DaoStatuteGovernanceConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        let only = |text: &'static str| if config.emergency_enabled { text } else { "" };
        let text = compose(
            include_str!("dao.vy"),
            &[
                ("__EMERGENCY_STATE__\n", only(VYPER_STATE)),
                (
                    "__EMERGENCY_SETUP__\n",
                    only("    self.guardian = msg.sender\n"),
                ),
                ("__EMERGENCY__\n", only(include_str!("dao_emergency.vy"))),
            ],
        );
        let statute = bounded_text("the statute id", &config.statute_id, 64)?;
        dao_text(&text, config, contract_name, &statute)
    }
}
