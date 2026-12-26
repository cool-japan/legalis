//! # ContractGenerator - generate_storage_collision_check_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use super::functions::ChainResult;
use super::types_19::{ChainError, GeneratedContract, TargetPlatform};

use super::contractgenerator_type::ContractGenerator;

impl ContractGenerator {
    /// Generates a contract for use behind a proxy: an initializer in place of
    /// a constructor, and its state in the ERC-7201 namespace
    /// `legalis.storage.<name>`.
    ///
    /// It needs OpenZeppelin Contracts Upgradeable 5 and has no function that
    /// upgrades it, so it belongs behind a `TransparentUpgradeableProxy`. Pass
    /// the call of `initialize` to the constructor of the proxy: whoever calls
    /// it first becomes the owner. `initializeV2` is for the owner alone.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier, and on other targets than
    /// Solidity.
    pub fn generate_initializer_pattern(
        &self,
        contract_name: &str,
    ) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", contract_name)?;
        crate::generate::only_solidity(self.platform, "initializer pattern")?;
        let namespace = format!("legalis.storage.{contract_name}");
        let slot = crate::evm::hex_literal(&crate::evm::erc7201_slot(&namespace));
        let source = format!(
            r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.22;

import {{Initializable}} from "@openzeppelin/contracts-upgradeable/proxy/utils/Initializable.sol";
import {{OwnableUpgradeable}} from "@openzeppelin/contracts-upgradeable/access/OwnableUpgradeable.sol";

/// @title {contract_name}
/// @notice Upgradeable contract with initializer pattern
/// @dev Uses OpenZeppelin's upgradeable contracts
contract {contract_name} is Initializable, OwnableUpgradeable {{
    /// @custom:storage-location erc7201:{namespace}
    struct {contract_name}Storage {{
        uint256 value;
    }}

    // keccak256(abi.encode(uint256(keccak256("{namespace}")) - 1)) & ~bytes32(uint256(0xff))
    bytes32 private constant {contract_name}StorageLocation =
        {slot};

    function _get{contract_name}Storage() private pure returns ({contract_name}Storage storage $) {{
        assembly {{
            $.slot := {contract_name}StorageLocation
        }}
    }}

    /// @custom:oz-upgrades-unsafe-allow constructor
    constructor() {{
        _disableInitializers();
    }}

    /// @notice Initializes the contract
    /// @dev Call it through the constructor of the proxy: the first caller sets the owner
    /// @param initialOwner The initial owner address
    function initialize(address initialOwner) public initializer {{
        __Ownable_init(initialOwner);
    }}

    /// @notice Second step for version 2, once and by the owner
    /// @param newValue New value to set
    function initializeV2(uint256 newValue) public reinitializer(2) onlyOwner {{
        _get{contract_name}Storage().value = newValue;
    }}

    /// @notice Gets the current value
    function getValue() public view returns (uint256) {{
        return _get{contract_name}Storage().value;
    }}

    /// @notice Sets a new value (only owner)
    function setValue(uint256 newValue) public onlyOwner {{
        _get{contract_name}Storage().value = newValue;
    }}
}}
"#
        );
        Ok(crate::generate::contract(
            contract_name.to_string(),
            source,
            TargetPlatform::Solidity,
            None,
        ))
    }
    /// Generates factory contract with integrated registry.
    ///
    /// Creates a factory that deploys contracts and maintains a registry.
    pub fn generate_factory_with_registry(
        &self,
        contract_name: &str,
    ) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", contract_name)?;
        match self.platform {
            TargetPlatform::Solidity => {
                let source = format!(
                    r#"// SPDX-License-Identifier: MIT
pragma solidity ^0.8.0;

import "@openzeppelin/contracts/access/Ownable.sol";
import "@openzeppelin/contracts/proxy/Clones.sol";

/// @title {} Factory with Registry
/// @notice Deploys and manages {} instances
/// @dev Uses EIP-1167 minimal proxy pattern for gas efficiency
contract {}FactoryRegistry is Ownable {{
    using Clones for address;

    /// @notice Template contract for cloning
    address public immutable implementation;

    /// @notice Total number of deployed contracts
    uint256 public totalDeployed;

    /// @notice Mapping from index to contract address
    mapping(uint256 => address) public deployedContracts;

    /// @notice Mapping from contract address to metadata
    mapping(address => ContractMetadata) public registry;

    /// @notice Mapping from deployer to their contracts
    mapping(address => address[]) public deployerContracts;

    /// @notice Contract metadata structure
    struct ContractMetadata {{
        address deployer;
        uint256 deployedAt;
        uint256 index;
        string category;
        bool active;
    }}

    /// @notice Emitted when a new contract is deployed
    event ContractDeployed(
        address indexed contractAddress,
        address indexed deployer,
        uint256 indexed index,
        string category
    );

    /// @notice Emitted when a contract is deactivated
    event ContractDeactivated(address indexed contractAddress);

    /// @notice Contract constructor
    /// @param _implementation Address of the implementation contract
    constructor(address _implementation) Ownable(msg.sender) {{
        require(_implementation != address(0), "Invalid implementation");
        implementation = _implementation;
    }}

    /// @notice Deploys a new contract instance
    /// @param category Category for the deployed contract
    /// @param data Initialization data
    /// @return The address of the deployed contract
    function deploy(string memory category, bytes memory data) external returns (address) {{
        address clone = implementation.clone();

        uint256 index = totalDeployed;
        totalDeployed++;

        deployedContracts[index] = clone;
        deployerContracts[msg.sender].push(clone);

        registry[clone] = ContractMetadata({{
            deployer: msg.sender,
            deployedAt: block.timestamp,
            index: index,
            category: category,
            active: true
        }});

        // Initialize the clone if data is provided
        if (data.length > 0) {{
            (bool success, ) = clone.call(data);
            require(success, "Initialization failed");
        }}

        emit ContractDeployed(clone, msg.sender, index, category);

        return clone;
    }}

    /// @notice Gets contracts deployed by a specific address
    /// @param deployer The deployer address
    /// @return Array of deployed contract addresses
    function getDeployerContracts(address deployer) external view returns (address[] memory) {{
        return deployerContracts[deployer];
    }}

    /// @notice Gets contract metadata
    /// @param contractAddress The contract address
    /// @return The contract metadata
    function getMetadata(address contractAddress) external view returns (ContractMetadata memory) {{
        return registry[contractAddress];
    }}

    /// @notice Deactivates a contract in the registry
    /// @param contractAddress The contract to deactivate
    function deactivateContract(address contractAddress) external onlyOwner {{
        require(registry[contractAddress].deployer != address(0), "Contract not found");
        registry[contractAddress].active = false;
        emit ContractDeactivated(contractAddress);
    }}

    /// @notice Gets all deployed contracts in a category
    /// @param category The category to filter by
    /// @return Array of contract addresses in the category
    function getContractsByCategory(string memory category) external view returns (address[] memory) {{
        uint256 count = 0;

        // Count matching contracts
        for (uint256 i = 0; i < totalDeployed; i++) {{
            address contractAddr = deployedContracts[i];
            if (keccak256(bytes(registry[contractAddr].category)) == keccak256(bytes(category))) {{
                count++;
            }}
        }}

        // Collect matching contracts
        address[] memory result = new address[](count);
        uint256 index = 0;

        for (uint256 i = 0; i < totalDeployed; i++) {{
            address contractAddr = deployedContracts[i];
            if (keccak256(bytes(registry[contractAddr].category)) == keccak256(bytes(category))) {{
                result[index] = contractAddr;
                index++;
            }}
        }}

        return result;
    }}
}}
"#,
                    contract_name, contract_name, contract_name
                );
                Ok(GeneratedContract {
                    name: format!("{}FactoryRegistry", contract_name),
                    source,
                    platform: TargetPlatform::Solidity,
                    abi: None,
                    deployment_script: None,
                })
            }
            _ => Err(ChainError::GenerationError(format!(
                "Factory with registry not supported for {:?}",
                self.platform
            ))),
        }
    }
    /// The size of the compiled contract against the limits of Ethereum
    /// (EIP-170 and EIP-3860), and its size under other settings of the
    /// compiler.
    ///
    /// # Errors
    ///
    /// An error when the source is not Solidity for the EVM or does not
    /// compile, or when the compiler is missing.
    pub fn generate_contract_size_report(
        &self,
        contract: &GeneratedContract,
        compiler: &dyn crate::compiler::SolidityCompiler,
    ) -> ChainResult<String> {
        // zkSync Era runs the code of another compiler, with other limits.
        if contract.platform == TargetPlatform::ZkSyncEra {
            return Err(ChainError::no_template(
                "contract size report",
                contract.platform,
            ));
        }
        crate::solidity::check_language(contract, "contract size report")?;
        crate::compiler::size_report(contract, compiler)
    }
}
