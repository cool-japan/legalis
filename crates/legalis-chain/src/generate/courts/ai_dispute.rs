//! Disputes that a model decides first and a person last.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::{SOLIDITY_HEAD, abi, bounded_text, compose, insert};
use crate::ident::{checked_address, checked_name, comment, quoted};
use crate::types_19::{ChainError, DisputeResolutionConfig, GeneratedContract, TargetPlatform};
use crate::verifiers::solidity::{Attested, Statement};

/// Names of the constructor's parameters: the oracle and the human
/// arbitrator, each unless the configuration has its address.
fn parameters(platform: TargetPlatform, oracle: bool, arbitrator: bool) -> Vec<&'static str> {
    let first = if platform == TargetPlatform::Vyper {
        "oracle"
    } else {
        "firstSigner"
    };
    let mut names = Vec::new();
    if oracle {
        names.push(first);
    }
    if arbitrator {
        names.push("lastInstance");
    }
    names
}

/// `address a, address b`, as Solidity and the ABI write it.
fn solidity_list(names: &[&str]) -> String {
    let typed: Vec<String> = names.iter().map(|name| format!("address {name}")).collect();
    typed.join(", ")
}

impl ContractGenerator {
    /// Generates a contract in which a model decides disputes first and a
    /// person last, in Solidity or Vyper.
    ///
    /// The model runs off-chain. In Solidity a registered signer
    /// (`model_config.oracle_address`, or the constructor's argument) signs
    /// its decision, in Vyper the oracle itself sends it; both name the
    /// evidence it was made from, which the parties submit within seven days
    /// before it. A decision with less than
    /// `resolution_threshold` percent of confidence and, with `allow_appeal`,
    /// one that a party appeals against within seven days go to the human
    /// arbitrator (`escalation_address`, or the constructor's argument).
    /// `evidence_types` are the kinds of evidence, numbered from 0.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for an invalid address, a threshold
    /// above 100 and, in Vyper, a dispute type longer than 64 bytes; an error
    /// that [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_dispute_resolution_contract(
        &self,
        config: &DisputeResolutionConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("DisputeResolution{}", to_pascal_case(&config.dispute_type));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_dispute_resolution(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_dispute_resolution(config, &name)?,
            other => {
                return Err(ChainError::no_template(
                    "Dispute resolution contracts",
                    other,
                ));
            }
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_dispute_resolution_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_dispute_resolution(
        &self,
        config: &DisputeResolutionConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let oracle = config.model_config.oracle_address.as_deref();
        let attested = Attested::new(contract_name, oracle)?;
        let statement = Statement::new(
            "Decision",
            1,
            &[
                ("bytes32", "disputeId", "disputeId"),
                ("uint8", "confidence", "confidence"),
                ("bytes", "decision", "decision"),
                ("bytes32", "evidenceHash", "dispute.evidenceHash"),
            ],
        );
        let names = parameters(
            TargetPlatform::Solidity,
            oracle.is_none(),
            config.escalation_address.is_none(),
        );
        let text = compose(
            &format!(
                "{SOLIDITY_HEAD}{}\n{}",
                attested.base,
                include_str!("ai_dispute.sol")
            ),
            &[
                ("__PARAMETERS__", &solidity_list(&names)),
                ("__INITIALIZER__", &attested.initializer),
                ("__DECLARATION__", &statement.declaration()),
                ("__REQUIRE__", &statement.require()),
                ("__ALLOW_APPEAL__", &config.allow_appeal.to_string()),
            ],
        );
        dispute_text(
            &text,
            "///",
            config,
            contract_name,
            &quoted(&config.dispute_type),
        )
    }

    /// The Vyper source of [`Self::generate_dispute_resolution_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_dispute_resolution(
        &self,
        config: &DisputeResolutionConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let oracle = match &config.model_config.oracle_address {
            Some(address) => checked_address("oracle address", address)?,
            None => "oracle".to_string(),
        };
        let names = parameters(
            TargetPlatform::Vyper,
            config.model_config.oracle_address.is_none(),
            config.escalation_address.is_none(),
        );
        let typed: Vec<String> = names
            .iter()
            .map(|name| format!("{name}: address"))
            .collect();
        let text = compose(
            include_str!("ai_dispute.vy"),
            &[
                ("__PARAMETERS__", &typed.join(", ")),
                ("__ORACLE__", &oracle),
                (
                    "__ALLOW_APPEAL__",
                    if config.allow_appeal { "True" } else { "False" },
                ),
            ],
        );
        let dispute_type = bounded_text("the dispute type", &config.dispute_type, 64)?;
        dispute_text(&text, "#", config, contract_name, &dispute_type)
    }
}

/// What both languages have in common. `line` starts a comment line.
fn dispute_text(
    text: &str,
    line: &str,
    config: &DisputeResolutionConfig,
    contract_name: &str,
    dispute_type: &str,
) -> ChainResult<String> {
    if config.resolution_threshold > 100 {
        return Err(ChainError::GenerationError(format!(
            "a resolution threshold of {} percent",
            config.resolution_threshold
        )));
    }
    let arbitrator = match &config.escalation_address {
        Some(address) => checked_address("escalation address", address)?,
        None => "lastInstance".to_string(),
    };
    let rules = if config.allow_appeal {
        format!(
            "A decision below the threshold and one that a party appeals\n\
             {line} against go to the human arbitrator"
        )
    } else {
        "A decision below the threshold goes to the human arbitrator".to_string()
    };
    let kinds: Vec<String> = config
        .evidence_types
        .iter()
        .enumerate()
        .map(|(index, kind)| format!("{index} {}", comment(kind)))
        .collect();
    let (kinds, count) = if kinds.is_empty() {
        ("0 is any evidence".to_string(), 1)
    } else {
        (kinds.join(", "), kinds.len())
    };
    Ok(insert(
        text,
        &[
            ("__RULES__", &rules),
            ("__THRESHOLD__", &config.resolution_threshold.to_string()),
            ("__KIND_COUNT__", &count.to_string()),
            ("__ARBITRATOR__", &arbitrator),
            ("__TYPE_COMMENT__", &comment(&config.dispute_type)),
            ("__KINDS__", &kinds),
            ("__TYPE__", dispute_type),
            ("__NAME__", contract_name),
        ],
    ))
}
