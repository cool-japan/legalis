//! # ContractGenerator - generate_base_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use legalis_core::Statute;

use super::functions::ChainResult;
use super::ident::{checked_name, comment};
use super::types::{DeploymentConfig, ModularContract};
use super::types_19::{ChainError, GeneratedContract, TargetPlatform};

use super::contractgenerator_type::ContractGenerator;

impl ContractGenerator {
    pub fn generate_sway_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        checked_name("contract", &contract.name)?;
        let mut script = String::new();
        script.push_str("#!/bin/bash\n");
        script.push_str("# Sway (Fuel Network) deployment script\nset -euo pipefail\n\n");
        script.push_str(&format!(
            "echo \"Deploying {} to Fuel Network...\"\n\n",
            contract.name
        ));
        script.push_str("# Nobody could apply the effect of a contract without an owner\n");
        script.push_str(
            "if grep -q 'OWNER: Address = Address::zero()' src/main.sw; then\n  echo \"Set OWNER in src/main.sw first\" >&2\n  exit 1\nfi\n",
        );
        if contract.source.contains("PAYMENT_ASSET: AssetId") {
            script.push_str(
                "if grep -q 'PAYMENT_ASSET: AssetId = AssetId::zero()' src/main.sw; then\n  echo \"Set PAYMENT_ASSET and PAYMENT_DECIMALS in src/main.sw first\" >&2\n  exit 1\nfi\n",
            );
        }
        script.push_str("\n# Build the Sway contract\n");
        script.push_str("forc build\n\n");
        script.push_str("# Deploy the contract\n");
        script.push_str("forc deploy --url \"$FUEL_RPC_URL\" --signing-key \"$SIGNING_KEY\"\n\n");
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
    pub fn generate_leo_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        checked_name("contract", &contract.name)?;
        let mut script = String::new();
        script.push_str("#!/bin/bash\n");
        script.push_str("# Leo (Aleo) deployment script\nset -euo pipefail\n\n");
        script.push_str(&format!(
            "echo \"Deploying {} to Aleo...\"\n\n",
            contract.name
        ));
        script.push_str("# Build the Leo program\n");
        script.push_str("leo build\n\n");
        script.push_str("# Deploy to Aleo network\n");
        script.push_str("leo deploy --broadcast --network \"$ALEO_NETWORK\" --endpoint \"$ALEO_ENDPOINT\" --private-key \"$PRIVATE_KEY\"\n\n");
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
    /// A script that writes the id of the program key pair into the source,
    /// builds an Anchor program and deploys it to the cluster `config.network`
    /// names.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a network that is not a cluster of
    /// Solana.
    pub fn generate_solana_deployment(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        checked_name("contract", &contract.name)?;
        let cluster = match config.network.to_lowercase().as_str() {
            "mainnet" | "mainnet-beta" => "mainnet",
            "testnet" => "testnet",
            "devnet" => "devnet",
            "localnet" | "localhost" | "local" => "localnet",
            _ => {
                return Err(ChainError::GenerationError(format!(
                    "'{}' is not a cluster of Solana (mainnet, testnet, devnet, localnet)",
                    comment(&config.network)
                )));
            }
        };
        Ok(format!(
            r#"#!/bin/bash
# Solana program deployment script
# Run it in the Anchor workspace of the program.
set -euo pipefail

echo "Deploying {name} to {cluster}..."

# Write the id of the program key pair (target/deploy/<program>-keypair.json)
# into declare_id! and Anchor.toml. A new pair is made when there is none.
anchor keys sync

# Build the program
anchor build

# Deploy it
anchor deploy --provider.cluster {cluster}

# The id of the program
anchor keys list
"#,
            name = contract.name,
        ))
    }
    pub fn generate_solidity_registry(&self) -> ChainResult<GeneratedContract> {
        let mut source = String::new();
        source.push_str("// SPDX-License-Identifier: MIT\n");
        source.push_str("pragma solidity ^0.8.0;\n\n");
        source.push_str("/// @title StatuteRegistry\n");
        source.push_str("/// @notice Central registry for all statute contracts\n");
        source.push_str("/// @dev Manages statute contract addresses and metadata\n");
        source.push_str("contract StatuteRegistry {\n");
        source.push_str("    struct StatuteInfo {\n");
        source.push_str("        address contractAddress;\n");
        source.push_str("        string name;\n");
        source.push_str("        string version;\n");
        source.push_str("        uint256 deployedAt;\n");
        source.push_str("        bool active;\n");
        source.push_str("    }\n\n");
        source.push_str("    address public owner;\n");
        source.push_str("    mapping(bytes32 => StatuteInfo) public statutes;\n");
        source.push_str("    mapping(bytes32 => address[]) public statuteVersions;\n");
        source.push_str("    bytes32[] public statuteIds;\n\n");
        source
            .push_str(
                "    event StatuteRegistered(bytes32 indexed id, address indexed contractAddress, string name);\n",
            );
        source.push_str("    event StatuteDeactivated(bytes32 indexed id);\n");
        source
            .push_str(
                "    event StatuteUpgraded(bytes32 indexed id, address oldAddress, address newAddress);\n\n",
            );
        source.push_str("    modifier onlyOwner() {\n");
        source.push_str("        require(msg.sender == owner, \"Only owner\");\n");
        source.push_str("        _;\n");
        source.push_str("    }\n\n");
        source.push_str("    constructor() {\n");
        source.push_str("        owner = msg.sender;\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Register a new statute contract\n");
        source.push_str("    /// @param id Unique identifier for the statute\n");
        source.push_str("    /// @param contractAddress Address of the statute contract\n");
        source.push_str("    /// @param name Human-readable name\n");
        source.push_str("    /// @param version Version string\n");
        source.push_str("    function registerStatute(\n");
        source.push_str("        bytes32 id,\n");
        source.push_str("        address contractAddress,\n");
        source.push_str("        string memory name,\n");
        source.push_str("        string memory version\n");
        source.push_str("    ) external onlyOwner {\n");
        source.push_str("        require(contractAddress != address(0), \"Invalid address\");\n");
        source
            .push_str(
                "        require(statutes[id].contractAddress == address(0), \"Statute already exists\");\n\n",
            );
        source.push_str("        statutes[id] = StatuteInfo({\n");
        source.push_str("            contractAddress: contractAddress,\n");
        source.push_str("            name: name,\n");
        source.push_str("            version: version,\n");
        source.push_str("            deployedAt: block.timestamp,\n");
        source.push_str("            active: true\n");
        source.push_str("        });\n");
        source.push_str("        statuteIds.push(id);\n");
        source.push_str("        statuteVersions[id].push(contractAddress);\n");
        source.push_str("        emit StatuteRegistered(id, contractAddress, name);\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Upgrade a statute to a new implementation\n");
        source.push_str("    /// @param id Statute identifier\n");
        source.push_str("    /// @param newAddress New contract address\n");
        source.push_str("    /// @param newVersion New version string\n");
        source.push_str("    function upgradeStatute(\n");
        source.push_str("        bytes32 id,\n");
        source.push_str("        address newAddress,\n");
        source.push_str("        string memory newVersion\n");
        source.push_str("    ) external onlyOwner {\n");
        source.push_str("        require(statutes[id].active, \"Statute not active\");\n");
        source.push_str("        require(newAddress != address(0), \"Invalid address\");\n");
        source.push_str("        address oldAddress = statutes[id].contractAddress;\n");
        source.push_str("        statutes[id].contractAddress = newAddress;\n");
        source.push_str("        statutes[id].version = newVersion;\n");
        source.push_str("        statuteVersions[id].push(newAddress);\n");
        source.push_str("        emit StatuteUpgraded(id, oldAddress, newAddress);\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Deactivate a statute\n");
        source.push_str("    /// @param id Statute identifier\n");
        source.push_str("    function deactivateStatute(bytes32 id) external onlyOwner {\n");
        source.push_str("        require(statutes[id].active, \"Already inactive\");\n");
        source.push_str("        statutes[id].active = false;\n");
        source.push_str("        emit StatuteDeactivated(id);\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Get statute information\n");
        source.push_str("    /// @param id Statute identifier\n");
        source.push_str(
            "    function getStatute(bytes32 id) external view returns (StatuteInfo memory) {\n",
        );
        source.push_str("        return statutes[id];\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Get all statute IDs\n");
        source.push_str(
            "    function getAllStatuteIds() external view returns (bytes32[] memory) {\n",
        );
        source.push_str("        return statuteIds;\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Get version history for a statute\n");
        source.push_str("    /// @param id Statute identifier\n");
        source
            .push_str(
                "    function getVersionHistory(bytes32 id) external view returns (address[] memory) {\n",
            );
        source.push_str("        return statuteVersions[id];\n");
        source.push_str("    }\n");
        source.push_str("}\n");
        Ok(GeneratedContract {
            name: "StatuteRegistry".to_string(),
            source,
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        })
    }
    pub fn generate_solidity_modular(&self, statute: &Statute) -> ChainResult<ModularContract> {
        let main_contract = self.generate_solidity(statute)?;
        let interface = Some(self.generate_solidity_interface(statute)?);
        let library = self.generate_solidity_library(statute)?;
        let libraries = vec![library];
        Ok(ModularContract {
            main_contract,
            interface,
            libraries,
            helpers: vec![],
        })
    }
    pub fn generate_move_deployment_docs(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut docs = String::new();
        docs.push_str(&format!("# {} Move Deployment Guide\n\n", contract.name));
        docs.push_str("## Prerequisites\n\n");
        docs.push_str(
            "- Aptos CLI. The module uses the framework of Aptos: Sui does not take it\n",
        );
        docs.push_str("- Funded wallet account\n\n");
        docs.push_str("## Deployment (Aptos)\n\n");
        docs.push_str("```bash\n");
        docs.push_str("aptos move compile --named-addresses legalis=default\n");
        docs.push_str("aptos move publish --named-addresses legalis=default\n");
        docs.push_str("```\n\n");
        Ok(docs)
    }
    pub fn generate_cairo_deployment_docs(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut docs = String::new();
        docs.push_str(&format!("# {} Cairo Deployment Guide\n\n", contract.name));
        docs.push_str("## Prerequisites\n\n");
        docs.push_str("- Scarb\n");
        docs.push_str("- Starknet Foundry (sncast) with a funded account\n\n");
        docs.push_str("## Deployment\n\n");
        docs.push_str("The constructor takes the owner");
        let mut arguments = "$OWNER".to_string();
        if contract.source.contains("payment_token: ContractAddress)") {
            docs.push_str(" and the ERC-20 token that the contract pays in");
            arguments.push_str(" $PAYMENT_TOKEN");
        }
        docs.push_str(".\n\n```bash\n");
        docs.push_str("scarb build\n");
        docs.push_str(&format!(
            "sncast --account $ACCOUNT --wait declare --network $NETWORK --contract-name {}\n",
            contract.name
        ));
        docs.push_str(&format!(
            "sncast --account $ACCOUNT --wait deploy --network $NETWORK --contract-name {} \\\n  --constructor-calldata {arguments}\n",
            contract.name
        ));
        docs.push_str("```\n\n");
        Ok(docs)
    }
}
