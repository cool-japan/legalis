//! # ContractGenerator - generate_rollup_helper_group Methods
//!
//! This module contains method implementations for `ContractGenerator`.
//!
//! 🤖 Generated with [SplitRS](https://github.com/cool-japan/splitrs)

use super::functions::ChainResult;
use super::types_19::{ChainError, GeneratedContract, TargetPlatform};

use super::contractgenerator_type::ContractGenerator;
use legalis_core::clock::{Clock, SystemClock};

impl ContractGenerator {
    /// Generates data availability contract.
    #[allow(dead_code)]
    pub fn generate_data_availability(&self, name: &str) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", name)?;
        match self.platform {
            TargetPlatform::Solidity => {
                let mut source = String::from("// SPDX-License-Identifier: MIT\n");
                source.push_str("pragma solidity ^0.8.0;\n\n");
                source.push_str(&format!("/// @title {} Data Availability\n", name));
                source.push_str("/// @notice Ensures data availability for rollups\n");
                source.push_str(&format!("contract {}DataAvailability {{\n", name));
                source.push_str("    mapping(bytes32 => bool) public dataAvailable;\n\n");
                source.push_str("    event DataPosted(bytes32 indexed dataHash);\n\n");
                source.push_str("    /// @notice Post data for availability\n");
                source.push_str("    function postData(bytes calldata data) external {\n");
                source.push_str("        bytes32 dataHash = keccak256(data);\n");
                source.push_str("        dataAvailable[dataHash] = true;\n");
                source.push_str("        emit DataPosted(dataHash);\n");
                source.push_str("    }\n\n");
                source.push_str("    /// @notice Verify data is available\n");
                source
                    .push_str(
                        "    function verifyAvailable(bytes32 dataHash) external view returns (bool) {\n",
                    );
                source.push_str("        return dataAvailable[dataHash];\n");
                source.push_str("    }\n");
                source.push_str("}\n");
                Ok(GeneratedContract {
                    name: format!("{}DataAvailability", name),
                    source,
                    platform: self.platform,
                    abi: None,
                    deployment_script: None,
                })
            }
            _ => Err(ChainError::GenerationError(
                "Data availability not supported for this platform".to_string(),
            )),
        }
    }
    /// Generates Wormhole integration contract.
    #[allow(dead_code)]
    pub fn generate_wormhole_integration(&self, name: &str) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", name)?;
        match self.platform {
            TargetPlatform::Solidity => {
                let mut source = String::from("// SPDX-License-Identifier: MIT\n");
                source.push_str("pragma solidity ^0.8.0;\n\n");
                source.push_str("interface IWormhole {\n");
                source.push_str("    function publishMessage(\n");
                source.push_str("        uint32 nonce,\n");
                source.push_str("        bytes memory payload,\n");
                source.push_str("        uint8 consistencyLevel\n");
                source.push_str("    ) external payable returns (uint64 sequence);\n");
                source.push_str("}\n\n");
                source.push_str(&format!("/// @title {} Wormhole Integration\n", name));
                source.push_str(&format!("contract {}Wormhole {{\n", name));
                source.push_str("    IWormhole public wormhole;\n\n");
                source.push_str("    event MessagePublished(uint64 sequence, bytes payload);\n\n");
                source.push_str("    constructor(address _wormhole) {\n");
                source.push_str("        wormhole = IWormhole(_wormhole);\n");
                source.push_str("    }\n\n");
                source.push_str("    /// @notice Publish message via Wormhole\n");
                source.push_str(
                    "    function publishMessage(bytes calldata payload) external payable {\n",
                );
                source.push_str(
                    "        uint64 sequence = wormhole.publishMessage{value: msg.value}(\n",
                );
                source.push_str("            0,\n");
                source.push_str("            payload,\n");
                source.push_str("            15\n");
                source.push_str("        );\n");
                source.push_str("        emit MessagePublished(sequence, payload);\n");
                source.push_str("    }\n");
                source.push_str("}\n");
                Ok(GeneratedContract {
                    name: format!("{}Wormhole", name),
                    source,
                    platform: self.platform,
                    abi: None,
                    deployment_script: None,
                })
            }
            _ => Err(ChainError::GenerationError(
                "Wormhole not supported for this platform".to_string(),
            )),
        }
    }
    /// Generates Chainlink CCIP integration contract.
    #[allow(dead_code)]
    pub fn generate_chainlink_ccip(&self, name: &str) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", name)?;
        match self.platform {
            TargetPlatform::Solidity => {
                let mut source = String::from("// SPDX-License-Identifier: MIT\n");
                source.push_str("pragma solidity ^0.8.0;\n\n");
                source.push_str("interface IRouterClient {\n");
                source.push_str("    struct EVMTokenAmount {\n");
                source.push_str("        address token;\n");
                source.push_str("        uint256 amount;\n");
                source.push_str("    }\n\n");
                source.push_str("    struct EVM2AnyMessage {\n");
                source.push_str("        bytes receiver;\n");
                source.push_str("        bytes data;\n");
                source.push_str("        EVMTokenAmount[] tokenAmounts;\n");
                source.push_str("        address feeToken;\n");
                source.push_str("        bytes extraArgs;\n");
                source.push_str("    }\n\n");
                source
                    .push_str(
                        "    function ccipSend(uint64 destinationChainSelector, EVM2AnyMessage calldata message)\n",
                    );
                source.push_str("        external payable returns (bytes32);\n");
                source.push_str("}\n\n");
                source.push_str(&format!("/// @title {} Chainlink CCIP Integration\n", name));
                source.push_str(&format!("contract {}ChainlinkCCIP {{\n", name));
                source.push_str("    IRouterClient public router;\n\n");
                source
                    .push_str(
                        "    event MessageSent(bytes32 indexed messageId, uint64 destinationChain);\n\n",
                    );
                source.push_str("    constructor(address _router) {\n");
                source.push_str("        router = IRouterClient(_router);\n");
                source.push_str("    }\n\n");
                source.push_str("    /// @notice Send cross-chain message via CCIP\n");
                source.push_str("    function sendMessage(\n");
                source.push_str("        uint64 destinationChain,\n");
                source.push_str("        bytes calldata receiver,\n");
                source.push_str("        bytes calldata data\n");
                source.push_str("    ) external payable returns (bytes32) {\n");
                source
                    .push_str(
                        "        IRouterClient.EVM2AnyMessage memory message = IRouterClient.EVM2AnyMessage({\n",
                    );
                source.push_str("            receiver: receiver,\n");
                source.push_str("            data: data,\n");
                source
                    .push_str("            tokenAmounts: new IRouterClient.EVMTokenAmount[](0),\n");
                source.push_str("            feeToken: address(0),\n");
                source.push_str("            extraArgs: \"\"\n");
                source.push_str("        });\n\n");
                source
                    .push_str(
                        "        bytes32 messageId = router.ccipSend{value: msg.value}(destinationChain, message);\n",
                    );
                source.push_str("        emit MessageSent(messageId, destinationChain);\n");
                source.push_str("        return messageId;\n");
                source.push_str("    }\n");
                source.push_str("}\n");
                Ok(GeneratedContract {
                    name: format!("{}ChainlinkCCIP", name),
                    source,
                    platform: self.platform,
                    abi: None,
                    deployment_script: None,
                })
            }
            _ => Err(ChainError::GenerationError(
                "Chainlink CCIP not supported for this platform".to_string(),
            )),
        }
    }
    /// Generates Hyperlane integration contract.
    #[allow(dead_code)]
    pub fn generate_hyperlane_integration(&self, name: &str) -> ChainResult<GeneratedContract> {
        crate::ident::checked_name("contract name", name)?;
        match self.platform {
            TargetPlatform::Solidity => {
                let mut source = String::from("// SPDX-License-Identifier: MIT\n");
                source.push_str("pragma solidity ^0.8.0;\n\n");
                source.push_str("interface IMailbox {\n");
                source.push_str("    function dispatch(\n");
                source.push_str("        uint32 destinationDomain,\n");
                source.push_str("        bytes32 recipientAddress,\n");
                source.push_str("        bytes calldata messageBody\n");
                source.push_str("    ) external payable returns (bytes32);\n");
                source.push_str("}\n\n");
                source.push_str(&format!("/// @title {} Hyperlane Integration\n", name));
                source.push_str(&format!("contract {}Hyperlane {{\n", name));
                source.push_str("    IMailbox public mailbox;\n\n");
                source
                    .push_str(
                        "    event MessageDispatched(bytes32 indexed messageId, uint32 destination);\n\n",
                    );
                source.push_str("    constructor(address _mailbox) {\n");
                source.push_str("        mailbox = IMailbox(_mailbox);\n");
                source.push_str("    }\n\n");
                source.push_str("    /// @notice Send cross-chain message via Hyperlane; the value pays the fee\n");
                source.push_str("    function sendMessage(\n");
                source.push_str("        uint32 destinationDomain,\n");
                source.push_str("        bytes32 recipient,\n");
                source.push_str("        bytes calldata message\n");
                source.push_str("    ) external payable returns (bytes32) {\n");
                source
                    .push_str("        bytes32 messageId = mailbox.dispatch{value: msg.value}(\n");
                source.push_str("            destinationDomain, recipient, message\n");
                source.push_str("        );\n");
                source.push_str("        emit MessageDispatched(messageId, destinationDomain);\n");
                source.push_str("        return messageId;\n");
                source.push_str("    }\n");
                source.push_str("}\n");
                Ok(GeneratedContract {
                    name: format!("{}Hyperlane", name),
                    source,
                    platform: self.platform,
                    abi: None,
                    deployment_script: None,
                })
            }
            _ => Err(ChainError::GenerationError(
                "Hyperlane not supported for this platform".to_string(),
            )),
        }
    }
    /// Generates security best practices guide.
    #[allow(dead_code)]
    pub fn generate_security_guide(&self, contract: &GeneratedContract) -> ChainResult<String> {
        let mut guide = format!("# Security Best Practices: {}\n\n", contract.name);
        guide.push_str("## Overview\n\n");
        guide.push_str(
            "This guide outlines essential security practices for your smart contract.\n\n",
        );
        guide.push_str("## Pre-Deployment Security Checklist\n\n");
        guide.push_str("### Code Review\n");
        guide.push_str("- [ ] All functions have proper access controls\n");
        guide.push_str("- [ ] Reentrancy guards are in place where needed\n");
        guide.push_str("- [ ] Integer overflow/underflow protections (use Solidity 0.8+)\n");
        guide.push_str("- [ ] External calls are safe and validated\n");
        guide.push_str("- [ ] State changes follow Checks-Effects-Interactions pattern\n\n");
        guide.push_str("### Testing\n");
        guide.push_str("- [ ] Unit tests cover all functions\n");
        guide.push_str("- [ ] Edge cases are tested\n");
        guide.push_str("- [ ] Fuzz testing completed\n");
        guide.push_str("- [ ] Integration tests pass\n");
        guide.push_str("- [ ] Test coverage >95%\n\n");
        guide.push_str("### Static Analysis\n");
        guide.push_str("- [ ] Slither analysis completed with no high/critical issues\n");
        guide.push_str("- [ ] Mythril scan completed\n");
        guide.push_str("- [ ] Solhint linter run\n");
        guide.push_str("- [ ] Gas optimization reviewed\n\n");
        guide.push_str("### Formal Verification\n");
        guide.push_str("- [ ] Critical invariants identified\n");
        guide.push_str("- [ ] Certora/K framework specs written (if applicable)\n");
        guide.push_str("- [ ] Formal verification passed (for high-value contracts)\n\n");
        guide.push_str("### Audit\n");
        guide.push_str("- [ ] Internal security review completed\n");
        guide.push_str("- [ ] External audit by reputable firm (for production)\n");
        guide.push_str("- [ ] All audit findings addressed\n");
        guide.push_str("- [ ] Final audit report published\n\n");
        guide.push_str("## Common Vulnerabilities to Avoid\n\n");
        guide.push_str("### 1. Reentrancy\n");
        guide.push_str("```solidity\n");
        guide.push_str("// BAD: State change after external call\n");
        guide.push_str("function withdraw() public {\n");
        guide.push_str("    msg.sender.call{value: balance}(\"\");\n");
        guide.push_str("    balance = 0; // Too late!\n");
        guide.push_str("}\n\n");
        guide.push_str("// GOOD: State change before external call\n");
        guide.push_str("function withdraw() public nonReentrant {\n");
        guide.push_str("    uint256 amount = balance;\n");
        guide.push_str("    balance = 0;\n");
        guide.push_str("    msg.sender.call{value: amount}(\"\");\n");
        guide.push_str("}\n");
        guide.push_str("```\n\n");
        guide.push_str("### 2. Access Control\n");
        guide.push_str("```solidity\n");
        guide.push_str("// BAD: No access control\n");
        guide.push_str("function setOwner(address newOwner) public {\n");
        guide.push_str("    owner = newOwner;\n");
        guide.push_str("}\n\n");
        guide.push_str("// GOOD: Proper access control\n");
        guide.push_str("function setOwner(address newOwner) public onlyOwner {\n");
        guide.push_str("    require(newOwner != address(0), \"Invalid address\");\n");
        guide.push_str("    owner = newOwner;\n");
        guide.push_str("}\n");
        guide.push_str("```\n\n");
        guide.push_str("### 3. Front-Running Protection\n");
        guide.push_str("- Use commit-reveal schemes for sensitive operations\n");
        guide.push_str("- Implement slippage protection for DEX operations\n");
        guide.push_str("- Add transaction deadlines\n\n");
        guide.push_str("### 4. Oracle Manipulation\n");
        guide.push_str("- Use Chainlink or other decentralized oracles\n");
        guide.push_str("- Implement TWAP (Time-Weighted Average Price)\n");
        guide.push_str("- Never rely on single-block price feeds\n\n");
        guide.push_str("## Post-Deployment Security\n\n");
        guide.push_str("### Monitoring\n");
        guide.push_str("- Set up real-time monitoring for contract events\n");
        guide.push_str("- Configure alerts for unusual activity\n");
        guide.push_str("- Monitor gas usage patterns\n");
        guide.push_str("- Track total value locked (TVL)\n\n");
        guide.push_str("### Incident Response\n");
        guide.push_str("1. **Detection**: Automated alerts trigger\n");
        guide.push_str("2. **Assessment**: Evaluate severity and impact\n");
        guide.push_str("3. **Response**: Execute pause/upgrade if necessary\n");
        guide.push_str("4. **Communication**: Notify users and stakeholders\n");
        guide.push_str("5. **Recovery**: Implement fix and resume operations\n");
        guide.push_str("6. **Post-Mortem**: Document and learn from incident\n\n");
        guide.push_str("### Bug Bounty\n");
        guide.push_str("- Consider launching a bug bounty program\n");
        guide.push_str("- Platforms: Immunefi, HackerOne, Code4rena\n");
        guide.push_str("- Set appropriate reward tiers\n");
        guide.push_str("- Maintain clear disclosure policy\n\n");
        guide.push_str("## Emergency Procedures\n\n");
        guide.push_str("### Pause Mechanism\n");
        guide.push_str("```solidity\n");
        guide.push_str("function pause() external onlyOwner {\n");
        guide.push_str("    _pause();\n");
        guide.push_str("}\n\n");
        guide.push_str("function unpause() external onlyOwner {\n");
        guide.push_str("    _unpause();\n");
        guide.push_str("}\n");
        guide.push_str("```\n\n");
        guide.push_str("### Upgrade Path\n");
        guide.push_str("- Document upgrade procedures\n");
        guide.push_str("- Test upgrades on testnet first\n");
        guide.push_str("- Use timelock for governance\n");
        guide.push_str("- Maintain upgrade history\n\n");
        guide.push_str("## Resources\n\n");
        guide
            .push_str(
                "- [ConsenSys Smart Contract Best Practices](https://consensys.github.io/smart-contract-best-practices/)\n",
            );
        guide.push_str(
            "- [OpenZeppelin Security](https://docs.openzeppelin.com/contracts/security)\n",
        );
        guide.push_str("- [SWC Registry](https://swcregistry.io/)\n");
        guide.push_str("- [DASP Top 10](https://dasp.co/)\n");
        Ok(guide)
    }
    /// Generates gas optimization guide.
    #[allow(dead_code)]
    pub fn generate_gas_optimization_guide(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let mut guide = format!("# Gas Optimization Guide: {}\n\n", contract.name);
        guide.push_str("## Introduction\n\n");
        guide
            .push_str(
                "Gas optimization is crucial for reducing transaction costs and improving user experience.\n\n",
            );
        guide.push_str("## Storage Optimization\n\n");
        guide.push_str("### 1. Pack Variables\n");
        guide.push_str("```solidity\n");
        guide.push_str("// BAD: Uses 3 storage slots\n");
        guide.push_str("uint256 a;  // slot 0\n");
        guide.push_str("uint128 b;  // slot 1\n");
        guide.push_str("uint128 c;  // slot 2\n\n");
        guide.push_str("// GOOD: Uses 2 storage slots\n");
        guide.push_str("uint128 b;  // slot 0\n");
        guide.push_str("uint128 c;  // slot 0\n");
        guide.push_str("uint256 a;  // slot 1\n");
        guide.push_str("```\n\n");
        guide.push_str("### 2. Use Mappings Over Arrays\n");
        guide.push_str("```solidity\n");
        guide.push_str("// EXPENSIVE: Iterating arrays\n");
        guide.push_str("address[] public users;\n\n");
        guide.push_str("// CHEAPER: Direct lookup\n");
        guide.push_str("mapping(address => bool) public isUser;\n");
        guide.push_str("```\n\n");
        guide.push_str("### 3. Use Constants and Immutable\n");
        guide.push_str("```solidity\n");
        guide.push_str("// Saves gas by not using storage\n");
        guide.push_str("uint256 public constant MAX_SUPPLY = 10000;\n");
        guide.push_str("address public immutable deployer;\n\n");
        guide.push_str("constructor() {\n");
        guide.push_str("    deployer = msg.sender;\n");
        guide.push_str("}\n");
        guide.push_str("```\n\n");
        guide.push_str("## Function Optimization\n\n");
        guide.push_str("### 1. Use External Instead of Public\n");
        guide.push_str("```solidity\n");
        guide.push_str("// EXPENSIVE\n");
        guide.push_str("function getData() public view returns (bytes memory) {}\n\n");
        guide.push_str("// CHEAPER (if not called internally)\n");
        guide.push_str("function getData() external view returns (bytes memory) {}\n");
        guide.push_str("```\n\n");
        guide.push_str("### 2. Use Calldata for Read-Only Parameters\n");
        guide.push_str("```solidity\n");
        guide.push_str("// EXPENSIVE\n");
        guide.push_str("function process(uint256[] memory data) external {}\n\n");
        guide.push_str("// CHEAPER\n");
        guide.push_str("function process(uint256[] calldata data) external {}\n");
        guide.push_str("```\n\n");
        guide.push_str("### 3. Short-Circuit Evaluations\n");
        guide.push_str("```solidity\n");
        guide.push_str("// Put cheaper checks first\n");
        guide.push_str("require(msg.sender == owner && expensiveCheck(), \"Failed\");\n");
        guide.push_str("```\n\n");
        guide.push_str("## Loop Optimization\n\n");
        guide.push_str("### 1. Cache Array Length\n");
        guide.push_str("```solidity\n");
        guide.push_str("// BAD\n");
        guide.push_str("for (uint i = 0; i < array.length; i++) {}\n\n");
        guide.push_str("// GOOD\n");
        guide.push_str("uint256 length = array.length;\n");
        guide.push_str("for (uint256 i = 0; i < length; i++) {}\n");
        guide.push_str("```\n\n");
        guide.push_str("### 2. Unchecked Arithmetic (Solidity 0.8+)\n");
        guide.push_str("```solidity\n");
        guide.push_str("for (uint256 i = 0; i < length;) {\n");
        guide.push_str("    // ... loop body ...\n");
        guide.push_str("    unchecked { ++i; }\n");
        guide.push_str("}\n");
        guide.push_str("```\n\n");
        guide.push_str("## Event Optimization\n\n");
        guide.push_str("```solidity\n");
        guide.push_str("// Use indexed for filterable parameters (max 3)\n");
        guide.push_str(
            "event Transfer(address indexed from, address indexed to, uint256 amount);\n",
        );
        guide.push_str("```\n\n");
        guide.push_str("## Error Messages\n\n");
        guide.push_str("```solidity\n");
        guide.push_str("// EXPENSIVE: String error messages\n");
        guide.push_str("require(balance > 0, \"Insufficient balance\");\n\n");
        guide.push_str("// CHEAPER: Custom errors (Solidity 0.8.4+)\n");
        guide.push_str("error InsufficientBalance();\n");
        guide.push_str("if (balance == 0) revert InsufficientBalance();\n");
        guide.push_str("```\n\n");
        guide.push_str("## Gas Profiling Tools\n\n");
        guide.push_str("- **Hardhat Gas Reporter**: Track gas usage in tests\n");
        guide.push_str("- **Foundry Gas Snapshots**: Compare gas usage across commits\n");
        guide.push_str("- **eth-gas-reporter**: Detailed gas analysis\n\n");
        guide.push_str("## Benchmarking\n\n");
        guide.push_str("```bash\n");
        guide.push_str("# Run with gas reporter\n");
        guide.push_str("REPORT_GAS=true npx hardhat test\n\n");
        guide.push_str("# Foundry gas snapshot\n");
        guide.push_str("forge snapshot\n");
        guide.push_str("```\n\n");
        guide.push_str("## Common Gas Costs (approximate)\n\n");
        guide.push_str("| Operation | Gas Cost |\n");
        guide.push_str("|-----------|----------|\n");
        guide.push_str("| SSTORE (new value) | 20,000 |\n");
        guide.push_str("| SSTORE (existing) | 5,000 |\n");
        guide.push_str("| SLOAD | 2,100 |\n");
        guide.push_str("| CALL | 2,600 |\n");
        guide.push_str("| SHA3 | 30 + 6/word |\n");
        guide.push_str("| CREATE | 32,000 |\n\n");
        guide.push_str("## Optimization Checklist\n\n");
        guide.push_str("- [ ] Variables packed efficiently\n");
        guide.push_str("- [ ] Constants and immutables used where possible\n");
        guide.push_str("- [ ] External used instead of public for external functions\n");
        guide.push_str("- [ ] Calldata used for read-only parameters\n");
        guide.push_str("- [ ] Array lengths cached in loops\n");
        guide.push_str("- [ ] Custom errors instead of string messages\n");
        guide.push_str("- [ ] Unnecessary storage reads eliminated\n");
        guide.push_str("- [ ] Gas profiling completed\n");
        Ok(guide)
    }
    /// Generates deployment checklist.
    #[allow(dead_code)]
    pub fn generate_deployment_checklist(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        let mut checklist = format!("# Deployment Checklist: {}\n\n", contract.name);
        checklist.push_str("## Pre-Deployment\n\n");
        checklist.push_str("### Code Quality\n");
        checklist.push_str("- [ ] All tests pass (unit, integration, fuzz)\n");
        checklist.push_str("- [ ] Test coverage >95%\n");
        checklist.push_str("- [ ] No compiler warnings\n");
        checklist.push_str("- [ ] Static analysis (Slither, Mythril) passed\n");
        checklist.push_str("- [ ] Gas optimization completed\n");
        checklist.push_str("- [ ] Code comments and documentation complete\n\n");
        checklist.push_str("### Security\n");
        checklist.push_str("- [ ] Security audit completed\n");
        checklist.push_str("- [ ] All audit findings addressed\n");
        checklist.push_str("- [ ] Emergency pause mechanism tested\n");
        checklist.push_str("- [ ] Access controls verified\n");
        checklist.push_str("- [ ] Upgrade mechanism tested (if applicable)\n\n");
        checklist.push_str("### Configuration\n");
        checklist.push_str("- [ ] Constructor parameters finalized\n");
        checklist.push_str("- [ ] Network configuration correct\n");
        checklist.push_str("- [ ] Gas price strategy defined\n");
        checklist.push_str("- [ ] Deployment scripts tested on testnet\n");
        checklist.push_str("- [ ] Multi-sig setup (if required)\n\n");
        checklist.push_str("## Testnet Deployment\n\n");
        checklist.push_str("- [ ] Deploy to testnet (Goerli, Sepolia, etc.)\n");
        checklist.push_str("- [ ] Verify contract on block explorer\n");
        checklist.push_str("- [ ] Test all critical functions\n");
        checklist.push_str("- [ ] Simulate upgrade process\n");
        checklist.push_str("- [ ] Frontend integration testing\n");
        checklist.push_str("- [ ] Load testing completed\n");
        checklist.push_str("- [ ] Monitor for 48+ hours\n\n");
        checklist.push_str("## Mainnet Deployment\n\n");
        checklist.push_str("### Execution\n");
        checklist.push_str("- [ ] Double-check deployment parameters\n");
        checklist.push_str("- [ ] Sufficient ETH in deployer wallet\n");
        checklist.push_str("- [ ] Deploy contract\n");
        checklist.push_str("- [ ] Verify deployment transaction\n");
        checklist.push_str("- [ ] Save contract address\n");
        checklist.push_str("- [ ] Verify on Etherscan\n\n");
        checklist.push_str("### Post-Deployment\n");
        checklist.push_str("- [ ] Transfer ownership (if applicable)\n");
        checklist.push_str("- [ ] Set up monitoring and alerts\n");
        checklist.push_str("- [ ] Configure multi-sig\n");
        checklist.push_str("- [ ] Update documentation with addresses\n");
        checklist.push_str("- [ ] Announce deployment\n");
        checklist.push_str("- [ ] Monitor for first 24 hours\n\n");
        checklist.push_str("## Communication\n\n");
        checklist.push_str("- [ ] Update website with contract addresses\n");
        checklist.push_str("- [ ] Publish deployment announcement\n");
        checklist.push_str("- [ ] Share audit report\n");
        checklist.push_str("- [ ] Update documentation\n");
        checklist.push_str("- [ ] Notify community\n\n");
        checklist.push_str("## Monitoring Setup\n\n");
        checklist.push_str("- [ ] Event monitoring configured\n");
        checklist.push_str("- [ ] Alert thresholds set\n");
        checklist.push_str("- [ ] Gas price monitoring\n");
        checklist.push_str("- [ ] TVL tracking\n");
        checklist.push_str("- [ ] Error rate monitoring\n");
        checklist.push_str("- [ ] On-call rotation established\n\n");
        checklist.push_str("## Emergency Preparedness\n\n");
        checklist.push_str("- [ ] Incident response plan documented\n");
        checklist.push_str("- [ ] Emergency contacts list ready\n");
        checklist.push_str("- [ ] Pause mechanism accessible\n");
        checklist.push_str("- [ ] Rollback procedure documented\n");
        checklist.push_str("- [ ] Communication templates prepared\n");
        Ok(checklist)
    }
    /// The form of an architecture decision record (ADR) with the decision,
    /// the contract and today's date filled in. The rest is for its author.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_adr_at`].
    pub fn generate_adr(
        &self,
        contract: &GeneratedContract,
        decision: &str,
    ) -> ChainResult<String> {
        self.generate_adr_at(contract, decision, &SystemClock)
    }

    /// The same form with the date of `clock`, in UTC.
    ///
    /// # Errors
    ///
    /// One for an empty decision.
    pub fn generate_adr_at(
        &self,
        contract: &GeneratedContract,
        decision: &str,
        clock: &dyn Clock,
    ) -> ChainResult<String> {
        let decision = crate::ident::comment(decision);
        if decision.trim().is_empty() {
            return crate::generate::refuse("the record needs a decision");
        }
        let mut adr = String::from("# Architecture Decision Record\n\n");
        adr.push_str(&format!("## ADR: {}\n\n", decision));
        adr.push_str(&format!(
            "**Contract:** {}\n",
            crate::ident::comment(&contract.name)
        ));
        adr.push_str(&format!("**Date:** {}\n", clock.now().format("%Y-%m-%d")));
        adr.push_str("**Status:** Proposed | Accepted | Deprecated | Superseded\n\n");
        adr.push_str("## Context\n\n");
        adr.push_str("Describe the context and problem statement that led to this decision.\n\n");
        adr.push_str("## Decision\n\n");
        adr.push_str("Describe the decision and the rationale behind it.\n\n");
        adr.push_str("## Consequences\n\n");
        adr.push_str("### Positive\n");
        adr.push_str("- Benefit 1\n");
        adr.push_str("- Benefit 2\n\n");
        adr.push_str("### Negative\n");
        adr.push_str("- Trade-off 1\n");
        adr.push_str("- Trade-off 2\n\n");
        adr.push_str("### Risks\n");
        adr.push_str("- Risk 1 and mitigation\n");
        adr.push_str("- Risk 2 and mitigation\n\n");
        adr.push_str("## Alternatives Considered\n\n");
        adr.push_str("1. **Alternative 1**: Description and why it was rejected\n");
        adr.push_str("2. **Alternative 2**: Description and why it was rejected\n\n");
        adr.push_str("## Implementation Notes\n\n");
        adr.push_str("Technical details about implementing this decision.\n");
        Ok(adr)
    }
}
