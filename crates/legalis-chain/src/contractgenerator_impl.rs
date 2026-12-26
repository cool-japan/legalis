//! # ContractGenerator - new_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use legalis_core::Statute;
use rayon::prelude::*;
use std::collections::BTreeMap;

use super::contractgenerator_type::ContractGenerator;
use super::functions::ChainResult;
use super::types::{
    AccountAbstractionConfig, BatchOperationConfig, BridgeConfig, CircuitBreakerConfig,
    DeploymentConfig, MevProtectionConfig, ModularContract, MultisigConfig, PaymasterConfig,
    ProxyPattern, TokenConfig, TreasuryConfig, VestingConfig,
};
use super::types_19::{
    ChainError, DaoConfig, GeneratedContract, MultiNetworkConfig, TargetPlatform,
};

impl ContractGenerator {
    /// Creates a new generator for the specified platform.
    pub fn new(platform: TargetPlatform) -> Self {
        Self { platform }
    }
    /// Generates a factory contract that can deploy multiple statute contracts.
    pub fn generate_factory(&self, statute_ids: &[&str]) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_factory(statute_ids),
            TargetPlatform::Vyper => self.generate_vyper_factory(statute_ids),
            _ => Err(ChainError::GenerationError(format!(
                "Factory generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates an upgradeable proxy contract for a statute contract.
    pub fn generate_upgradeable_proxy(
        &self,
        contract_name: &str,
    ) -> ChainResult<GeneratedContract> {
        self.generate_proxy_with_pattern(contract_name, ProxyPattern::Transparent)
    }
    /// Generates a proxy contract with a specific pattern.
    pub fn generate_proxy_with_pattern(
        &self,
        contract_name: &str,
        pattern: ProxyPattern,
    ) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => match pattern {
                ProxyPattern::Transparent => self.generate_solidity_proxy(contract_name),
                ProxyPattern::Uups => self.generate_uups_proxy(contract_name),
                ProxyPattern::Beacon => self.generate_beacon_proxy(contract_name),
            },
            _ => Err(ChainError::GenerationError(format!(
                "Proxy generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a statute registry contract.
    pub fn generate_statute_registry(&self) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_registry(),
            _ => Err(ChainError::GenerationError(format!(
                "Registry generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a governance contract for managing statutes.
    pub fn generate_governance(&self) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_governance(),
            _ => Err(ChainError::GenerationError(format!(
                "Governance generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a token contract based on the specified standard.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, TokenConfig, TokenStandard};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = TokenConfig {
    ///     name: "MyToken".to_string(),
    ///     symbol: "MTK".to_string(),
    ///     initial_supply: Some(1000000),
    ///     standard: TokenStandard::Erc20,
    ///     pausable: true,
    ///     burnable: true,
    ///     mintable: true,
    ///     snapshot: false,
    ///     base_uri: None,
    /// };
    /// let contract = generator.generate_token(&config).unwrap();
    /// assert!(contract.source.contains("ERC20"));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_token`] and [`Self::generate_vyper_token`].
    pub fn generate_token(&self, config: &TokenConfig) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Vyper => self.generate_vyper_token(config),
            _ => self.generate_solidity_token(config),
        }
    }
    /// Generates a DAO (Decentralized Autonomous Organization) contract.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, DaoConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = DaoConfig {
    ///     name: "MyDAO".to_string(),
    ///     governance_token: "0x1234567890123456789012345678901234567890".to_string(),
    ///     quorum_percentage: 4,
    ///     voting_period: 17280,
    ///     execution_delay: 172800,
    ///     proposal_threshold: 1000,
    /// };
    /// let contract = generator.generate_dao(&config).unwrap();
    /// assert!(contract.source.contains("Governor"));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_dao`].
    pub fn generate_dao(&self, config: &DaoConfig) -> ChainResult<GeneratedContract> {
        self.generate_solidity_dao(config)
    }
    /// Generates a bridge between two chains: see
    /// [`Self::generate_solidity_bridge`].
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, BridgeConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = BridgeConfig {
    ///     name: "EthPolygonBridge".to_string(),
    ///     source_chain_id: 1,
    ///     destination_chain_id: 137,
    ///     supported_tokens: vec!["0xA0b86991c6218b36c1d19D4a2e9Eb0cE3606eB48".to_string()],
    ///     fee_basis_points: 30,
    /// };
    /// let contract = generator.generate_bridge(&config).unwrap();
    /// assert!(contract.source.contains("Bridge"));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_bridge`].
    pub fn generate_bridge(&self, config: &BridgeConfig) -> ChainResult<GeneratedContract> {
        self.generate_solidity_bridge(config)
    }
    /// Generates a treasury management contract.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, TreasuryConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = TreasuryConfig {
    ///     name: "DAOTreasury".to_string(),
    ///     authorized_spenders: vec!["0x1234567890123456789012345678901234567890".to_string()],
    ///     daily_limit: 1_000_000_000_000_000_000,
    ///     multi_approval_threshold: 10_000_000_000_000_000_000,
    /// };
    /// let contract = generator.generate_treasury(&config).unwrap();
    /// assert!(contract.source.contains("Treasury"));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_treasury`].
    pub fn generate_treasury(&self, config: &TreasuryConfig) -> ChainResult<GeneratedContract> {
        self.generate_solidity_treasury(config)
    }
    /// Generates a token vesting contract.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, VestingConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = VestingConfig {
    ///     name: "TeamVesting".to_string(),
    ///     beneficiary: "0x1234567890123456789012345678901234567890".to_string(),
    ///     start: 1640995200,
    ///     cliff_duration: 31536000,
    ///     duration: 126144000,
    ///     revocable: true,
    /// };
    /// let contract = generator.generate_vesting(&config).unwrap();
    /// assert!(contract.source.contains("Vesting"));
    /// ```
    ///
    /// # Errors
    ///
    /// As [`Self::generate_solidity_vesting`].
    pub fn generate_vesting(&self, config: &VestingConfig) -> ChainResult<GeneratedContract> {
        self.generate_solidity_vesting(config)
    }
    /// Generates a multisig wallet contract.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, MultisigConfig};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let config = MultisigConfig {
    ///     name: "TeamMultiSig".to_string(),
    ///     owners: vec![
    ///         "0x1234567890123456789012345678901234567890".to_string(),
    ///         "0x2345678901234567890123456789012345678901".to_string(),
    ///         "0x3456789012345678901234567890123456789012".to_string(),
    ///     ],
    ///     required_confirmations: 2,
    ///     daily_limit: Some(1_000_000_000_000_000_000),
    /// };
    /// let contract = generator.generate_multisig(&config).unwrap();
    /// assert!(contract.source.contains("MultiSig"));
    /// ```
    pub fn generate_multisig(&self, config: &MultisigConfig) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", &config.name)?;
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_multisig(config),
            _ => Err(ChainError::GenerationError(format!(
                "Multisig generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates an ERC-4337 smart account contract.
    ///
    /// Session keys, social recovery, spending limits and paymasters are there
    /// if asked for: see [`Self::generate_erc4337_smart_account`].
    ///
    /// # Errors
    ///
    /// As that method.
    pub fn generate_smart_account(
        &self,
        config: &AccountAbstractionConfig,
    ) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", &config.name)?;
        match self.platform {
            TargetPlatform::Solidity
            | TargetPlatform::ZkSyncEra
            | TargetPlatform::Base
            | TargetPlatform::PolygonZkEvm
            | TargetPlatform::Scroll
            | TargetPlatform::Linea
            | TargetPlatform::AvalancheSubnet => self.generate_erc4337_smart_account(config),
            _ => Err(ChainError::GenerationError(format!(
                "ERC-4337 smart account not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates an ERC-4337 paymaster contract.
    ///
    /// It pays the gas of operations that a signer approved, for tokens, or from
    /// deposits: see [`Self::generate_erc4337_paymaster`].
    ///
    /// # Errors
    ///
    /// As that method.
    pub fn generate_paymaster(&self, config: &PaymasterConfig) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", &config.name)?;
        match self.platform {
            TargetPlatform::Solidity
            | TargetPlatform::ZkSyncEra
            | TargetPlatform::Base
            | TargetPlatform::PolygonZkEvm
            | TargetPlatform::Scroll
            | TargetPlatform::Linea
            | TargetPlatform::AvalancheSubnet => self.generate_erc4337_paymaster(config),
            _ => Err(ChainError::GenerationError(format!(
                "ERC-4337 paymaster not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a circuit breaker contract for emergency shutdown.
    ///
    /// The contract holds ether that its operators pay out with `execute`, until
    /// somebody breaks the circuit or, with `auto_trigger`, a payment would pass
    /// a limit. Money that is not in this contract is not protected by it.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_circuit_breaker_impl`].
    pub fn generate_circuit_breaker(
        &self,
        config: &CircuitBreakerConfig,
    ) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", &config.name)?;
        match self.platform {
            TargetPlatform::Solidity
            | TargetPlatform::ZkSyncEra
            | TargetPlatform::Base
            | TargetPlatform::PolygonZkEvm
            | TargetPlatform::Scroll
            | TargetPlatform::Linea
            | TargetPlatform::AvalancheSubnet
            | TargetPlatform::Vyper => self.generate_circuit_breaker_impl(config),
            _ => Err(ChainError::GenerationError(format!(
                "Circuit breaker not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a contract that swaps tokens at an exchange within bounds.
    ///
    /// A limit on the slippage makes a sandwich or front-running worth less,
    /// and a commitment hides the order until it runs. Nothing here keeps others
    /// from trading right after the swap (back-running).
    ///
    /// # Errors
    ///
    /// As [`Self::generate_mev_protection_impl`].
    pub fn generate_mev_protection(
        &self,
        config: &MevProtectionConfig,
    ) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", &config.name)?;
        match self.platform {
            TargetPlatform::Solidity
            | TargetPlatform::ZkSyncEra
            | TargetPlatform::Base
            | TargetPlatform::PolygonZkEvm
            | TargetPlatform::Scroll
            | TargetPlatform::Linea
            | TargetPlatform::AvalancheSubnet
            | TargetPlatform::Vyper => self.generate_mev_protection_impl(config),
            _ => Err(ChainError::GenerationError(format!(
                "MEV protection not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a report on a contract from the rules of this crate: see
    /// [`Self::generate_comprehensive_audit_report`]. It does not replace an
    /// audit by people.
    ///
    /// # Example
    ///
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform};
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let statute = Statute::new(
    ///     "TestStatute".to_string(),
    ///     "Test Statute".to_string(),
    ///     Effect::new(EffectType::Grant, "Grant permission")
    /// );
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = generator.generate(&statute).unwrap();
    /// let report = generator.generate_audit_report(&contract).unwrap();
    /// assert!(report.contains("Audit Report"));
    /// ```
    pub fn generate_audit_report(&self, contract: &GeneratedContract) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_comprehensive_audit_report(contract)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Audit report generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates batch operation support for a statute.
    pub fn generate_with_batch_operations(
        &self,
        statute: &Statute,
        config: &BatchOperationConfig,
    ) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_with_batch(statute, config),
            _ => Err(ChainError::GenerationError(format!(
                "Batch operations not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates multi-network deployment configuration.
    pub fn generate_multi_network_config(
        &self,
        contract: &GeneratedContract,
        config: &MultiNetworkConfig,
    ) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_hardhat_multi_network(contract, config)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Multi-network config not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates interface extraction from a contract.
    pub fn generate_interface(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_interface(statute),
            _ => Err(ChainError::GenerationError(format!(
                "Interface extraction not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates modular contract with separated interfaces and libraries.
    pub fn generate_modular(&self, statute: &Statute) -> ChainResult<ModularContract> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_modular(statute),
            _ => Err(ChainError::GenerationError(format!(
                "Modular generation not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates coverage report configuration.
    pub fn generate_coverage_config(&self) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_coverage_config(),
            TargetPlatform::Vyper => self.generate_vyper_coverage_config(),
            _ => Err(ChainError::GenerationError(format!(
                "Coverage config not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates contract with inheritance pattern.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform};
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let statute = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Test"));
    /// let base_contracts = vec!["Ownable", "Pausable"];
    /// let contract = generator.generate_with_inheritance(&statute, &base_contracts).unwrap();
    /// ```
    pub fn generate_with_inheritance(
        &self,
        statute: &Statute,
        base_contracts: &[&str],
    ) -> ChainResult<GeneratedContract> {
        match self.platform {
            TargetPlatform::Solidity => {
                self.generate_solidity_with_inheritance(statute, base_contracts)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Inheritance pattern not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates contract using diamond pattern for large statutes.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform};
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let statute = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Test"));
    /// let statutes = vec![statute];
    /// let diamond = generator.generate_diamond(&statutes).unwrap();
    /// ```
    pub fn generate_diamond(&self, statutes: &[Statute]) -> ChainResult<Vec<GeneratedContract>> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_diamond(statutes),
            _ => Err(ChainError::GenerationError(format!(
                "Diamond pattern not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates deployment documentation for a contract.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "MyContract".to_string(),
    ///     source: "contract MyContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let docs = generator.generate_deployment_docs(&contract).unwrap();
    /// ```
    pub fn generate_deployment_docs(&self, contract: &GeneratedContract) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_deployment_docs(contract)
            }
            TargetPlatform::Move => self.generate_move_deployment_docs(contract),
            TargetPlatform::Cairo => self.generate_cairo_deployment_docs(contract),
            _ => Err(ChainError::GenerationError(format!(
                "Deployment docs not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates API documentation for a contract.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform};
    /// use legalis_core::{Statute, Effect, EffectType};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let statute = Statute::new("test", "Test Statute", Effect::new(EffectType::Grant, "Test"));
    /// let api_docs = generator.generate_api_docs(&statute).unwrap();
    /// ```
    pub fn generate_api_docs(&self, statute: &Statute) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_api_docs(statute),
            TargetPlatform::Vyper => self.generate_vyper_api_docs(statute),
            _ => Err(ChainError::GenerationError(format!(
                "API docs not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates upgrade deployment scripts for an upgradeable contract.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract, ProxyPattern};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "MyContract".to_string(),
    ///     source: "contract MyContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let script = generator.generate_upgrade_script(&contract, ProxyPattern::Transparent).unwrap();
    /// ```
    pub fn generate_upgrade_script(
        &self,
        contract: &GeneratedContract,
        pattern: ProxyPattern,
    ) -> ChainResult<String> {
        self.generate_solidity_upgrade_script(contract, pattern)
    }
    /// Generates cross-chain deployment configuration.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "MyContract".to_string(),
    ///     source: "contract MyContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let chains = vec!["ethereum", "polygon", "arbitrum"];
    /// let config = generator.generate_cross_chain_config(&contract, &chains).unwrap();
    /// ```
    pub fn generate_cross_chain_config(
        &self,
        contract: &GeneratedContract,
        chains: &[&str],
    ) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_cross_chain_config(contract, chains)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Cross-chain config not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates compilation test suite for a generated contract.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "TestContract".to_string(),
    ///     source: "contract TestContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let tests = generator.generate_compilation_tests(&contract).unwrap();
    /// ```
    pub fn generate_compilation_tests(&self, contract: &GeneratedContract) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_compilation_tests(contract)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Compilation tests not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates deployment simulation test suite.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "TestContract".to_string(),
    ///     source: "contract TestContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let sim_tests = generator.generate_deployment_simulation_tests(&contract).unwrap();
    /// ```
    pub fn generate_deployment_simulation_tests(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_deployment_sim_tests(contract)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Deployment simulation tests not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates gas usage benchmarks for a contract.
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform, GeneratedContract};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let contract = GeneratedContract {
    ///     name: "TestContract".to_string(),
    ///     source: "contract TestContract {}".to_string(),
    ///     platform: TargetPlatform::Solidity,
    ///     abi: None,
    ///     deployment_script: None,
    /// };
    /// let benchmarks = generator.generate_gas_benchmarks(&contract).unwrap();
    /// ```
    pub fn generate_gas_benchmarks(&self, contract: &GeneratedContract) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_gas_benchmarks(contract)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Gas benchmarks not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates a security test suite: strangers are refused, facts that miss
    /// a condition are refused, the largest numbers get the answer of the
    /// rule, and a payment is on record before the money leaves.
    ///
    /// # Errors
    ///
    /// An error for a contract that has none of these properties, and as
    /// [`Self::generate_evm_security_tests`].
    ///
    /// # Example
    /// ```
    /// use legalis_chain::{ContractGenerator, TargetPlatform};
    /// use legalis_core::{ComparisonOp, Condition, Effect, EffectType, Statute};
    ///
    /// let generator = ContractGenerator::new(TargetPlatform::Solidity);
    /// let statute = Statute::new("adult-support", "Support", Effect::new(EffectType::Grant, "Support"))
    ///     .with_precondition(Condition::Age { operator: ComparisonOp::GreaterOrEqual, value: 18 });
    /// let contract = generator.generate(&statute).unwrap();
    /// let security_tests = generator.generate_security_test_suite(&contract).unwrap();
    /// assert!(security_tests.contains("refuses facts that miss: age >= 18"));
    /// ```
    pub fn generate_security_test_suite(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity | TargetPlatform::Vyper => {
                self.generate_evm_security_tests(contract)
            }
            _ => Err(ChainError::GenerationError(format!(
                "Security test suite not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// Generates deployment script for a generated contract.
    pub fn generate_deployment_script(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity_deployment(contract, config),
            TargetPlatform::Vyper => self.generate_vyper_deployment(contract, config),
            TargetPlatform::Move => self.generate_move_deployment(contract, config),
            TargetPlatform::Cairo => self.generate_cairo_deployment(contract, config),
            TargetPlatform::RustWasm => self.generate_wasm_deployment(contract, config),
            TargetPlatform::Ink => self.generate_ink_deployment(contract, config),
            TargetPlatform::CosmWasm => self.generate_cosmwasm_deployment(contract, config),
            TargetPlatform::Ton => self.generate_ton_deployment(contract, config),
            TargetPlatform::Teal => self.generate_teal_deployment(contract, config),
            TargetPlatform::Sway => self.generate_sway_deployment(contract, config),
            TargetPlatform::Clarity => self.generate_clarity_deployment(contract, config),
            TargetPlatform::Noir => self.generate_noir_deployment(contract, config),
            TargetPlatform::Leo => self.generate_leo_deployment(contract, config),
            TargetPlatform::Circom => self.generate_circom_deployment(contract, config),
            TargetPlatform::ZkSyncEra
            | TargetPlatform::PolygonZkEvm
            | TargetPlatform::Scroll
            | TargetPlatform::Linea => self.generate_solidity_deployment(contract, config),
            TargetPlatform::Base => self.generate_solidity_deployment(contract, config),
            TargetPlatform::ArbitrumStylus => {
                self.generate_arbitrum_stylus_deployment(contract, config)
            }
            TargetPlatform::Solana => self.generate_solana_deployment(contract, config),
            TargetPlatform::PolkadotAssetHub => self.generate_ink_deployment(contract, config),
            TargetPlatform::AvalancheSubnet => self.generate_solidity_deployment(contract, config),
            TargetPlatform::Near => self.generate_near_deployment(contract, config),
        }
    }
    /// Generates a smart contract from a statute.
    pub fn generate(&self, statute: &Statute) -> ChainResult<GeneratedContract> {
        if statute.discretion_logic.is_some() {
            return Err(ChainError::DiscretionaryStatute(statute.id.clone()));
        }
        match self.platform {
            TargetPlatform::Solidity => self.generate_solidity(statute),
            TargetPlatform::RustWasm => self.generate_rust_wasm(statute),
            TargetPlatform::Ink => self.generate_ink(statute),
            TargetPlatform::Vyper => self.generate_vyper(statute),
            TargetPlatform::Move => self.generate_move(statute),
            TargetPlatform::Cairo => self.generate_cairo(statute),
            TargetPlatform::CosmWasm => self.generate_cosmwasm(statute),
            TargetPlatform::Ton => self.generate_ton(statute),
            TargetPlatform::Teal => self.generate_teal(statute),
            TargetPlatform::Sway => self.generate_sway(statute),
            TargetPlatform::Clarity => self.generate_clarity(statute),
            TargetPlatform::Noir => self.generate_noir(statute),
            TargetPlatform::Leo => self.generate_leo(statute),
            TargetPlatform::Circom => self.generate_circom(statute),
            TargetPlatform::ZkSyncEra => self.generate_zksync_era(statute),
            TargetPlatform::Base => self.generate_base(statute),
            TargetPlatform::ArbitrumStylus => self.generate_arbitrum_stylus(statute),
            TargetPlatform::Solana => self.generate_solana(statute),
            TargetPlatform::PolygonZkEvm => self.generate_polygon_zkevm(statute),
            TargetPlatform::Scroll => self.generate_scroll(statute),
            TargetPlatform::Linea => self.generate_linea(statute),
            TargetPlatform::PolkadotAssetHub => self.generate_polkadot_asset_hub(statute),
            TargetPlatform::AvalancheSubnet => self.generate_avalanche_subnet(statute),
            TargetPlatform::Near => self.generate_near(statute),
        }
    }
    /// Generates a contract for each of several statutes, in parallel.
    ///
    /// Statutes that become one contract name (see
    /// [`contract_identifier`](crate::contract_identifier)) each get an error
    /// that names the other one: written to files, or deployed by name, one
    /// contract would take the place of the other.
    pub fn generate_batch(&self, statutes: &[Statute]) -> Vec<ChainResult<GeneratedContract>> {
        let shared = shared_names(self.platform, statutes);
        statutes
            .par_iter()
            .map(|s| self.generate_unless_shared(s, &shared))
            .collect()
    }
    /// Generates contracts for multiple statutes sequentially.
    ///
    /// As [`Self::generate_batch`], without its threads.
    pub fn generate_batch_sequential(
        &self,
        statutes: &[Statute],
    ) -> Vec<ChainResult<GeneratedContract>> {
        let shared = shared_names(self.platform, statutes);
        statutes
            .iter()
            .map(|s| self.generate_unless_shared(s, &shared))
            .collect()
    }

    fn generate_unless_shared(
        &self,
        statute: &Statute,
        shared: &BTreeMap<String, Vec<&str>>,
    ) -> ChainResult<GeneratedContract> {
        let name = crate::ident::contract_identifier(self.platform, &statute.id);
        if let Some(ids) = shared.get(&name.to_ascii_lowercase()) {
            let ids: Vec<String> = ids
                .iter()
                .map(|id| format!("'{}'", crate::ident::comment(id)))
                .collect();
            return Err(ChainError::GenerationError(format!(
                "the statutes {} of one batch all become the contract name {name}",
                ids.join(", ")
            )));
        }
        self.generate(statute)
    }
}

/// The contract names, in lower case, that more than one of the statutes
/// gets, with the ids of these.
fn shared_names(platform: TargetPlatform, statutes: &[Statute]) -> BTreeMap<String, Vec<&str>> {
    let mut all: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for statute in statutes {
        let name = crate::ident::contract_identifier(platform, &statute.id);
        all.entry(name.to_ascii_lowercase())
            .or_default()
            .push(&statute.id);
    }
    all.retain(|_, ids| ids.len() > 1);
    all
}
