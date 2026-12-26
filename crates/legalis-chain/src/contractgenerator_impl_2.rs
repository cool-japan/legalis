//! Advice that does not look at a contract.

use super::contractgenerator_type::ContractGenerator;
use super::functions::ChainResult;

impl ContractGenerator {
    /// General advice on what costs gas on which chain. The text is the same
    /// for every contract.
    pub fn generate_chain_optimization_profiles(&self) -> ChainResult<String> {
        let mut profiles = String::new();
        profiles.push_str("# Chain-Specific Optimization Profiles\n\n");
        profiles.push_str("## Ethereum Mainnet\n\n");
        profiles.push_str("```solidity\n");
        profiles.push_str("// High gas costs - optimize aggressively\n");
        profiles.push_str("// - Pack storage variables tightly\n");
        profiles.push_str("// - Use calldata over memory\n");
        profiles.push_str("// - Minimize storage writes\n");
        profiles.push_str("// - Use immutable/constant\n");
        profiles.push_str("```\n\n");
        profiles.push_str("## Polygon\n\n");
        profiles.push_str("```solidity\n");
        profiles.push_str("// Lower gas costs - balance optimization with readability\n");
        profiles.push_str("// - Moderate storage packing\n");
        profiles.push_str("// - Focus on logic optimization\n");
        profiles.push_str("```\n\n");
        profiles.push_str("## Arbitrum/Optimism\n\n");
        profiles.push_str("```solidity\n");
        profiles.push_str("// L2 specific - calldata is expensive\n");
        profiles.push_str("// - Minimize calldata size\n");
        profiles.push_str("// - Compress data when possible\n");
        profiles.push_str("// - Batch operations\n");
        profiles.push_str("```\n\n");
        profiles.push_str("## Base\n\n");
        profiles.push_str("```solidity\n");
        profiles.push_str("// Optimism fork - similar to Optimism\n");
        profiles.push_str("// - Calldata optimization priority\n");
        profiles.push_str("// - Storage costs lower than Ethereum\n");
        profiles.push_str("```\n\n");
        Ok(profiles)
    }
}
