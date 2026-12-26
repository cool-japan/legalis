//! # ContractGenerator - generate_vyper_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use super::functions::{ChainResult, to_pascal_case, to_snake_case};
use super::types::DeploymentConfig;
use super::types_19::{GeneratedContract, TargetPlatform};

use super::contractgenerator_type::ContractGenerator;

/// The start of a script that ends with an error as soon as one of its
/// commands does, or a variable is missing.
const STRICT: &str = "#!/bin/bash\nset -euo pipefail\n";

impl ContractGenerator {
    pub fn generate_solidity_factory(
        &self,
        statute_ids: &[&str],
    ) -> ChainResult<GeneratedContract> {
        crate::ident::check_distinct_identifiers(self.platform, statute_ids.iter().copied())?;
        let mut source = String::new();
        source.push_str("// SPDX-License-Identifier: MIT\n");
        source.push_str("pragma solidity ^0.8.0;\n\n");
        source.push_str("/// @title StatuteFactory\n");
        source.push_str("/// @notice Factory contract for deploying statute contracts\n");
        source.push_str("/// @dev Auto-generated from Legalis-RS\n");
        source.push_str("contract StatuteFactory {\n");
        source.push_str("    address public owner;\n");
        source.push_str("    address[] public deployedContracts;\n");
        source.push_str("    mapping(string => address[]) public contractsByType;\n\n");
        source.push_str(
            "    event ContractDeployed(address indexed contractAddress, string contractType);\n\n",
        );
        source.push_str("    constructor() {\n");
        source.push_str("        owner = msg.sender;\n");
        source.push_str("    }\n\n");
        source.push_str("    modifier onlyOwner() {\n");
        source.push_str("        require(msg.sender == owner, \"Only owner can call this\");\n");
        source.push_str("        _;\n");
        source.push_str("    }\n\n");
        for statute_id in statute_ids {
            let contract_name = to_pascal_case(statute_id);
            source.push_str(&format!(
                "    /// @notice Deploy a new {} contract\n",
                contract_name
            ));
            source.push_str(&format!(
                "    function deploy{}() public onlyOwner returns (address) {{\n",
                contract_name
            ));
            source.push_str(&format!(
                "        {} newContract = new {}();\n",
                contract_name, contract_name
            ));
            source.push_str("        address contractAddress = address(newContract);\n");
            source.push_str("        deployedContracts.push(contractAddress);\n");
            source.push_str(&format!(
                "        contractsByType[\"{}\"].push(contractAddress);\n",
                crate::ident::quoted(statute_id)
            ));
            source.push_str(&format!(
                "        emit ContractDeployed(contractAddress, \"{}\");\n",
                crate::ident::quoted(statute_id)
            ));
            source.push_str("        return contractAddress;\n");
            source.push_str("    }\n\n");
        }
        source.push_str("    /// @notice Get total number of deployed contracts\n");
        source
            .push_str("    function getDeployedContractsCount() public view returns (uint256) {\n");
        source.push_str("        return deployedContracts.length;\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Get contracts by type\n");
        source
            .push_str(
                "    function getContractsByType(string memory contractType) public view returns (address[] memory) {\n",
            );
        source.push_str("        return contractsByType[contractType];\n");
        source.push_str("    }\n");
        source.push_str("}\n");
        Ok(GeneratedContract {
            name: "StatuteFactory".to_string(),
            source,
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        })
    }
    /// A factory that deploys statute contracts from blueprints (ERC-5202).
    ///
    /// The owner registers the blueprint of each contract, deployed for
    /// instance from `vyper -f blueprint_bytecode`, before the first
    /// deployment. (Up to 0.1.6 the functions deployed nothing and returned
    /// the zero address.)
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::GenerationError`] when two ids give the same function
    /// name, or an id is longer than 100 bytes.
    pub fn generate_vyper_factory(&self, statute_ids: &[&str]) -> ChainResult<GeneratedContract> {
        crate::ident::check_distinct_identifiers(self.platform, statute_ids.iter().copied())?;
        let mut source = String::from(
            r#"# @version ^0.3.4
# @title StatuteFactory
# @notice Factory contract for deploying statute contracts

owner: public(address)
deployed_contracts: public(DynArray[address, 1000])
# Blueprint (ERC-5202) of each contract type
blueprints: public(HashMap[String[100], address])

event BlueprintSet:
    contract_type: String[100]
    blueprint: indexed(address)

event ContractDeployed:
    contract_address: indexed(address)
    contract_type: String[100]

@external
def __init__():
    self.owner = msg.sender

@external
def set_blueprint(contract_type: String[100], blueprint: address):
    assert msg.sender == self.owner, "Only owner"
    assert blueprint.is_contract, "Not a contract"
    self.blueprints[contract_type] = blueprint
    log BlueprintSet(contract_type, blueprint)

@internal
def _deploy(contract_type: String[100]) -> address:
    blueprint: address = self.blueprints[contract_type]
    assert blueprint != empty(address), "No blueprint"
    deployed: address = create_from_blueprint(blueprint, code_offset=3)
    self.deployed_contracts.append(deployed)
    log ContractDeployed(deployed, contract_type)
    return deployed

"#,
        );
        for statute_id in statute_ids {
            source.push_str(&format!(
                "@external\ndef deploy_{}() -> address:\n    \
                 assert msg.sender == self.owner, \"Only owner\"\n    \
                 return self._deploy(\"{}\")\n\n",
                to_snake_case(statute_id),
                crate::generate::bounded_text("the statute id", statute_id, 100)?
            ));
        }
        Ok(GeneratedContract {
            name: "statute_factory".to_string(),
            source,
            platform: TargetPlatform::Vyper,
            abi: None,
            deployment_script: None,
        })
    }
    pub fn generate_solidity_proxy(&self, contract_name: &str) -> ChainResult<GeneratedContract> {
        let mut source = String::new();
        source.push_str("// SPDX-License-Identifier: MIT\n");
        source.push_str("pragma solidity ^0.8.0;\n\n");
        source.push_str(&format!(
            "/// @title {}Proxy\n",
            to_pascal_case(contract_name)
        ));
        source.push_str("/// @notice Upgradeable proxy contract using transparent proxy pattern\n");
        source.push_str("/// @dev Auto-generated from Legalis-RS\n");
        source.push_str(&format!(
            "contract {}Proxy {{\n",
            to_pascal_case(contract_name)
        ));
        source.push_str("    /// @notice Address of the current implementation\n");
        source.push_str("    address public implementation;\n");
        source.push_str("    /// @notice Admin address that can upgrade the implementation\n");
        source.push_str("    address public admin;\n\n");
        source.push_str("    event Upgraded(address indexed implementation);\n");
        source.push_str(
            "    event AdminChanged(address indexed previousAdmin, address indexed newAdmin);\n\n",
        );
        source.push_str("    /// @notice Initialize the proxy with implementation address\n");
        source.push_str("    constructor(address _implementation) {\n");
        source.push_str(
            "        require(_implementation != address(0), \"Invalid implementation\");\n",
        );
        source.push_str("        implementation = _implementation;\n");
        source.push_str("        admin = msg.sender;\n");
        source.push_str("    }\n\n");
        source.push_str("    modifier onlyAdmin() {\n");
        source.push_str("        require(msg.sender == admin, \"Only admin\");\n");
        source.push_str("        _;\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Upgrade to a new implementation\n");
        source.push_str(
            "    /// @param newImplementation Address of the new implementation contract\n",
        );
        source.push_str("    function upgradeTo(address newImplementation) external onlyAdmin {\n");
        source.push_str(
            "        require(newImplementation != address(0), \"Invalid implementation\");\n",
        );
        source.push_str(
            "        require(newImplementation != implementation, \"Same implementation\");\n",
        );
        source.push_str("        implementation = newImplementation;\n");
        source.push_str("        emit Upgraded(newImplementation);\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Change the admin address\n");
        source.push_str("    function changeAdmin(address newAdmin) external onlyAdmin {\n");
        source.push_str("        require(newAdmin != address(0), \"Invalid admin\");\n");
        source.push_str("        emit AdminChanged(admin, newAdmin);\n");
        source.push_str("        admin = newAdmin;\n");
        source.push_str("    }\n\n");
        source.push_str("    /// @notice Fallback function to delegate calls to implementation\n");
        source.push_str("    fallback() external payable {\n");
        source.push_str("        address impl = implementation;\n");
        source.push_str("        assembly {\n");
        source.push_str("            calldatacopy(0, 0, calldatasize())\n");
        source.push_str(
            "            let result := delegatecall(gas(), impl, 0, calldatasize(), 0, 0)\n",
        );
        source.push_str("            returndatacopy(0, 0, returndatasize())\n");
        source.push_str("            switch result\n");
        source.push_str("            case 0 { revert(0, returndatasize()) }\n");
        source.push_str("            default { return(0, returndatasize()) }\n");
        source.push_str("        }\n");
        source.push_str("    }\n\n");
        source.push_str("    receive() external payable {}\n");
        source.push_str("}\n");
        Ok(GeneratedContract {
            name: format!("{}Proxy", to_pascal_case(contract_name)),
            source,
            platform: TargetPlatform::Solidity,
            abi: None,
            deployment_script: None,
        })
    }
    pub fn generate_vyper_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str("# Vyper deployment script using ape\n");
        script.push_str("from ape import accounts, project\n\n");
        script.push_str("def main():\n");
        script.push_str("    deployer = accounts.load(\"deployer\")\n");
        script.push_str(&format!(
            "    contract = deployer.deploy(project.{})\n",
            contract.name
        ));
        script.push_str("    print(f\"Contract deployed to: {contract.address}\")\n");
        script.push_str("    return contract\n");
        Ok(script)
    }
    pub fn generate_move_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str(STRICT);
        script.push_str("# Move deployment script for Aptos\n\n");
        script.push_str(&format!(
            "echo \"Deploying {} module...\"\n\n",
            contract.name
        ));
        script.push_str("# Compile the module\n");
        script.push_str("aptos move compile --named-addresses legalis=default\n\n");
        script.push_str("# Publish to the network\n");
        script.push_str("aptos move publish \\\n");
        script.push_str("  --named-addresses legalis=default \\\n");
        script.push_str("  --assume-yes\n\n");
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
    pub fn generate_cairo_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str(STRICT);
        script.push_str("# Cairo deployment script for StarkNet\n\n");
        script.push_str(&format!(
            "echo \"Deploying {} to StarkNet...\"\n\n",
            contract.name
        ));
        script.push_str("# The account of sncast, the network, and the owner of the contract\n");
        script.push_str(": \"${ACCOUNT:?}\" \"${NETWORK:?}\" \"${OWNER:?}\"\n");
        let mut arguments = "\"$OWNER\"".to_string();
        if contract.source.contains("payment_token: ContractAddress)") {
            script.push_str("# The ERC-20 token that the contract pays in\n");
            script.push_str(": \"${PAYMENT_TOKEN:?}\"\n");
            arguments.push_str(" \"$PAYMENT_TOKEN\"");
        }
        script.push_str("\n# Compile the contract\n");
        script.push_str("scarb build\n\n");
        script.push_str("# Declare the contract\n");
        script.push_str(&format!(
            "sncast --account \"$ACCOUNT\" --wait declare --network \"$NETWORK\" --contract-name {}\n\n",
            contract.name
        ));
        script.push_str("# Deploy the contract\n");
        script.push_str(&format!(
            "sncast --account \"$ACCOUNT\" --wait deploy --network \"$NETWORK\" --contract-name {} \\\n  --constructor-calldata {arguments}\n\n",
            contract.name
        ));
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
    pub fn generate_wasm_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str(STRICT);
        script.push_str("# WASM build and deployment script\n\n");
        script.push_str(&format!(
            "echo \"Building {} WASM module...\"\n\n",
            contract.name
        ));
        script.push_str("# Build the WASM module\n");
        script.push_str("wasm-pack build --target web\n\n");
        script.push_str("# The WASM module is now ready in pkg/ directory\n");
        script.push_str("echo \"Build complete! WASM module is in pkg/ directory\"\n");
        script.push_str("echo \"Include it in your web application:\"\n");
        script.push_str(&format!(
            "echo \"  import init, {{ {} }} from './pkg';\"\n",
            contract.name
        ));
        Ok(script)
    }
    pub fn generate_ink_deployment(
        &self,
        contract: &GeneratedContract,
        _config: &DeploymentConfig,
    ) -> ChainResult<String> {
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str(STRICT);
        script.push_str("# Ink! deployment script for Substrate\n\n");
        script.push_str(&format!(
            "echo \"Building and deploying {} contract...\"\n\n",
            contract.name
        ));
        script.push_str("# The secret URI of the account that pays, and the node to deploy to\n");
        script.push_str(": \"${SURI:?}\" \"${NODE_URL:?}\"\n\n");
        script.push_str("# Build the contract\n");
        script.push_str("cargo contract build --release\n\n");
        script.push_str("# Deploy using cargo-contract\n");
        script.push_str("cargo contract instantiate \\\n");
        script.push_str("  --constructor new \\\n");
        script.push_str("  --suri \"$SURI\" \\\n");
        script.push_str("  --url \"$NODE_URL\" \\\n");
        script.push_str("  --execute\n\n");
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
    pub fn generate_cosmwasm_deployment(
        &self,
        contract: &GeneratedContract,
        config: &DeploymentConfig,
    ) -> ChainResult<String> {
        // Both names become part of a shell script.
        if config.network.is_empty()
            || !config
                .network
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        {
            return Err(crate::ChainError::GenerationError(format!(
                "'{}' is not a chain id",
                crate::ident::comment(&config.network)
            )));
        }
        crate::ident::checked_name("contract name", &contract.name)?;
        let mut script = String::new();
        script.push_str(STRICT);
        script.push_str("# CosmWasm deployment script\n\n");
        script.push_str(&format!(
            "echo \"Building and deploying {} contract...\"\n\n",
            contract.name
        ));
        script.push_str("# Optimize the contract\n");
        script.push_str("docker run --rm -v \"$(pwd)\":/code \\\n");
        script
            .push_str(
                "  --mount type=volume,source=\"$(basename \"$(pwd)\")_cache\",target=/code/target \\\n",
            );
        script.push_str(
            "  --mount type=volume,source=registry_cache,target=/usr/local/cargo/registry \\\n",
        );
        script.push_str("  cosmwasm/rust-optimizer:0.12.13\n\n");
        script.push_str(&format!("# Deploy to {}\n", config.network));
        script.push_str(&format!("CHAIN_ID=\"{}\"\n", config.network));
        script.push_str("NODE=\"https://rpc.cosmos.network:443\"\n");
        script.push_str("TX_FLAGS=\"--gas auto --gas-adjustment 1.3 --gas-prices 0.025ucosm\"\n\n");
        script.push_str("# Store the contract code\n");
        script.push_str(&format!(
            "RES=$(wasmd tx wasm store artifacts/{}.wasm \\\n",
            contract.name
        ));
        script.push_str("  --from wallet \\\n");
        script.push_str("  --chain-id $CHAIN_ID \\\n");
        script.push_str("  --node $NODE \\\n");
        script.push_str("  $TX_FLAGS \\\n");
        script.push_str("  --yes \\\n");
        script.push_str("  --output json)\n\n");
        script.push_str("# Extract the code ID\n");
        script
            .push_str(
                "CODE_ID=$(echo $RES | jq -r '.logs[0].events[] | select(.type==\"store_code\") | .attributes[] | select(.key==\"code_id\") | .value')\n",
            );
        script.push_str("echo \"Code ID: $CODE_ID\"\n\n");
        script.push_str("# Instantiate the contract\n");
        script.push_str("INIT='{}'\n");
        script.push_str("wasmd tx wasm instantiate $CODE_ID \"$INIT\" \\\n");
        script.push_str("  --from wallet \\\n");
        script.push_str(&format!("  --label \"{}\" \\\n", contract.name));
        script.push_str("  --chain-id $CHAIN_ID \\\n");
        script.push_str("  --node $NODE \\\n");
        script.push_str("  $TX_FLAGS \\\n");
        script.push_str("  --yes\n\n");
        script.push_str("echo \"Deployment complete!\"\n");
        Ok(script)
    }
}
