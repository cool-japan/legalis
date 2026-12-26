//! Answers of a model that runs off-chain.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::{SOLIDITY_HEAD, abi, bounded_text, compose, insert};
use crate::ident::{checked_address, checked_name, quoted};
use crate::types_19::{AiModelConfig, ChainError, GeneratedContract, TargetPlatform};

/// The template with the oracle and the model. `parameter` declares the
/// constructor's argument.
fn oracle_text(
    template: &str,
    parameter: &str,
    config: &AiModelConfig,
    contract_name: &str,
    model: &str,
) -> ChainResult<String> {
    checked_name("contract name", contract_name)?;
    let (parameter, oracle) = match &config.oracle_address {
        Some(address) => ("", checked_address("oracle address", address)?),
        None => (parameter, "oracle".to_string()),
    };
    let text = compose(
        template,
        &[("__PARAMETERS__", parameter), ("__ORACLE__", &oracle)],
    );
    Ok(insert(
        &text,
        &[("__MODEL__", model), ("__NAME__", contract_name)],
    ))
}

impl ContractGenerator {
    /// Generates a contract that takes questions to a model and keeps the
    /// answers, in Solidity or Vyper.
    ///
    /// The model runs off-chain. Its oracle (`oracle_address`, or the
    /// constructor's argument) answers each request once, with 1 to 1024
    /// bytes; the contract trusts it. A request has up to 32 inputs.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for an invalid oracle address and, in
    /// Vyper, a model id longer than 64 bytes; an error that
    /// [`ChainError::is_unsupported`] recognises for other platforms.
    pub fn generate_oracle_ai_contract(
        &self,
        config: &AiModelConfig,
    ) -> ChainResult<GeneratedContract> {
        let name = format!("OracleAi{}", to_pascal_case(&config.model_id));
        let source = match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_oracle_ai(config, &name)?,
            TargetPlatform::Vyper => self.generate_vyper_oracle_ai(config, &name)?,
            other => return Err(ChainError::no_template("Oracle AI contracts", other)),
        };
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_oracle_ai_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_oracle_ai(
        &self,
        config: &AiModelConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        oracle_text(
            &format!("{SOLIDITY_HEAD}{}", include_str!("oracle_ai.sol")),
            "address oracle",
            config,
            contract_name,
            &quoted(&config.model_id),
        )
    }

    /// The Vyper source of [`Self::generate_oracle_ai_contract`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_vyper_oracle_ai(
        &self,
        config: &AiModelConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        oracle_text(
            include_str!("oracle_ai.vy"),
            "oracle: address",
            config,
            contract_name,
            &bounded_text("the model id", &config.model_id, 64)?,
        )
    }
}
