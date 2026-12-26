//! Contracts for texts and votes: a register of clauses, the governance of a
//! community, and a contract from a text that a model reads.
//!
//! Each `.sol` file beside this module is the text of one output or of a part
//! of it, with `__NAME__` in place of the name.

#[cfg(test)]
pub(crate) mod tests;

use super::effects::ETHER;
use super::{contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_name, comment};
use crate::natural_language::{LanguageModel, Request};
use crate::types::{LegalClauseOptimizationConfig, NaturalLanguageContractConfig};
use crate::types_19::{
    ChainError, ClauseType, GeneratedContract, TargetPlatform, VirtualGovernanceConfig,
};

const HEAD: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.20;\n\n";

/// The number of a type in the contract.
fn number(clause: &ClauseType) -> u8 {
    match clause {
        ClauseType::Liability => 0,
        ClauseType::Payment => 1,
        ClauseType::Termination => 2,
        ClauseType::DisputeResolution => 3,
        ClauseType::ForceMajeure => 4,
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

impl ContractGenerator {
    /// A Solidity contract in which the holders of a token vote on calls that
    /// the contract then makes.
    ///
    /// The constructor takes the token, which has to count past votes as
    /// ERC-5805 defines it. A vote weighs what the voter had when the proposal
    /// was made. A proposal passes when `quorum_percentage` of all votes were
    /// cast and more were for it than against it.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// platform other than Solidity, a quorum above 100, and a configuration
    /// without `dao_enabled` or `proposal_system`, of which nothing would be
    /// left; an error that [`ChainError::is_unsupported`] recognises for a
    /// `voting_power_method` other than `token-weighted`.
    pub fn generate_virtual_governance_contract(
        &self,
        contract_name: &str,
        config: &VirtualGovernanceConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", contract_name)?;
        only_solidity(self.platform, "virtual governance contracts")?;
        if !config.dao_enabled || !config.proposal_system {
            return Err(ChainError::GenerationError(
                "a governance contract needs dao_enabled and proposal_system: it consists of them"
                    .to_string(),
            ));
        }
        let method = config.voting_power_method.to_ascii_lowercase();
        if method.replace(['_', ' '], "-") != "token-weighted" {
            return Err(ChainError::unsupported(format!(
                "the voting power method '{}': known is token-weighted",
                comment(&config.voting_power_method)
            )));
        }
        if config.quorum_percentage > 100 {
            return Err(ChainError::GenerationError(format!(
                "a quorum of {} percent",
                config.quorum_percentage
            )));
        }
        let text = include_str!("governance.sol")
            .replace("__QUORUM__", &config.quorum_percentage.to_string())
            .replace("__NAME__", contract_name);
        Ok(contract(
            contract_name.to_string(),
            format!("{HEAD}{text}"),
            TargetPlatform::Solidity,
            None,
        ))
    }

    /// A Solidity contract that keeps legal clauses of the configured types.
    /// The account that deploys it is the only one that can add or change
    /// them.
    ///
    /// * `gas_optimization`: `optimizeClause` puts the digest of a text in
    ///   place of the text, and reports how many slots of the storage became
    ///   empty.
    /// * `readability_optimization`: `reviseClause` replaces a text by a
    ///   better one that a person wrote, and keeps the digests of all versions
    ///   in the events.
    /// * `clause_recommendation`: `recommendClause` returns the text that the
    ///   admin set for a type, and fails when there is none.
    ///
    /// The contract writes and judges no clause itself.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// platform other than Solidity, and a configuration without a clause
    /// type.
    pub fn generate_legal_clause_optimization_contract(
        &self,
        contract_name: &str,
        config: &LegalClauseOptimizationConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", contract_name)?;
        only_solidity(self.platform, "legal clause contracts")?;
        let types = config
            .clause_types
            .iter()
            .fold(0_u8, |all, clause| all | (1 << number(clause)));
        if types == 0 {
            return Err(ChainError::GenerationError(
                "clause_types is empty: the contract would take no clause".to_string(),
            ));
        }
        let mut text = include_str!("clauses.sol").to_string();
        for (wanted, part) in [
            (
                config.gas_optimization,
                include_str!("clauses_optimize.sol"),
            ),
            (
                config.readability_optimization,
                include_str!("clauses_revise.sol"),
            ),
            (
                config.clause_recommendation,
                include_str!("clauses_recommend.sol"),
            ),
        ] {
            if wanted {
                text.push_str(part);
            }
        }
        text.push_str("}\n");
        let text = text
            .replace("__TYPES__", &types.to_string())
            .replace("__JURISDICTION__", &comment(&config.jurisdiction))
            // Last: a name is an identifier, but could be one of the marks.
            .replace("__NAME__", contract_name);
        Ok(contract(
            contract_name.to_string(),
            format!("{HEAD}{text}"),
            TargetPlatform::Solidity,
            None,
        ))
    }

    /// The contract of [`Self::generate_natural_language_contract_with`]
    /// without a model.
    ///
    /// # Errors
    ///
    /// Always one: this crate has no model that reads a text. When the name,
    /// the platform and the text are acceptable,
    /// [`ChainError::is_not_configured`] recognises it.
    pub fn generate_natural_language_contract(
        &self,
        contract_name: &str,
        description: &str,
        config: &NaturalLanguageContractConfig,
    ) -> ChainResult<GeneratedContract> {
        self.generate_natural_language_contract_with(contract_name, description, config, None)
    }

    /// A Solidity contract for a rule that is described in words.
    ///
    /// `model` reads the text and answers with a statute; the contract is that
    /// of [`Self::generate_solidity`] for it, with the digest of the text as a
    /// constant. Whether the statute says what the text says is not checked
    /// here, and the contract states so: have a person compare them.
    /// [`LanguageModel::interpret`] gives the statute to look at.
    ///
    /// * `model`, `language`, `context_aware`: passed on to the model.
    /// * `legal_validation`: a statute that
    ///   [`Statute::validate`](legalis_core::Statute::validate) objects to is
    ///   refused.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a name that is no identifier, a
    /// platform other than Solidity, a text that is empty or longer than
    /// `max_input_length`, a statute that is not valid, and a text of which
    /// the model could not express a part; an error that
    /// [`ChainError::is_not_configured`] recognises without a model; the error
    /// of the model; and what [`Self::generate_solidity`] refuses.
    pub fn generate_natural_language_contract_with(
        &self,
        contract_name: &str,
        description: &str,
        config: &NaturalLanguageContractConfig,
        model: Option<&dyn LanguageModel>,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", contract_name)?;
        only_solidity(self.platform, "contracts from a text")?;
        if description.trim().is_empty() {
            return Err(ChainError::GenerationError(
                "the description is empty".to_string(),
            ));
        }
        if description.len() > config.max_input_length {
            return Err(ChainError::GenerationError(format!(
                "Description exceeds maximum length of {}",
                config.max_input_length
            )));
        }
        let model = model.ok_or_else(|| ChainError::not_configured("language model"))?;
        let answer = model.interpret(&Request {
            description,
            language: &config.language,
            model: &config.model,
            context_aware: config.context_aware,
        })?;
        if !answer.unexpressed.is_empty() {
            let parts: Vec<String> = answer
                .unexpressed
                .iter()
                .map(|part| comment(part))
                .collect();
            return Err(ChainError::GenerationError(format!(
                "a statute cannot express every part of the description: {}",
                parts.join("; ")
            )));
        }
        let statute = &answer.statute;
        if config.legal_validation {
            let found = statute.validate();
            if !found.is_empty() {
                let found: Vec<String> = found.iter().map(ToString::to_string).collect();
                return Err(ChainError::GenerationError(format!(
                    "the statute of the model is not valid: {}",
                    comment(&found.join("; "))
                )));
            }
        }
        let digest = crate::evm::keccak(description.as_bytes());
        let functions = format!(
            "\n    /// @notice keccak256 of the text that this contract was made from\n    \
             /// @dev Read by the model {}. Nobody has checked that the contract says what the \
             text\n    /// says; a person has to compare them\n    \
             bytes32 public constant DESCRIPTION_HASH = 0x{};\n",
            comment(model.name()),
            hex(&digest)
        );
        self.solidity_named(contract_name.to_string(), statute, Some(ETHER), &functions)
    }
}
