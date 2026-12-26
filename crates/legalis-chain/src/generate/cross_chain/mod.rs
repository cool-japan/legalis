//! Contracts and scripts that deal with more than one chain.
//!
//! Each `.sol` and `.js` file beside this module is the text of one output,
//! with `__NAME__` in place of the name. The interfaces of the bridges are
//! those of their published sources; their selectors are recorded in
//! `tests/fixtures/bridge_selectors.json`.

#[cfg(test)]
mod tests;

use super::compliance::hardhat_deployment;
use super::defi::EXACT_TRANSFERS;
use super::{abi, contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_name, comment};
use crate::solidity::ast::Mutability;
use crate::solidity::interface::interface;
use crate::solidity::scope::{Sources, Type};
use crate::types_19::{ChainError, GeneratedContract};

const HEAD: &str = "// SPDX-License-Identifier: MIT\npragma solidity ^0.8.24;\n\n";

fn imports(paths: &[&str]) -> String {
    paths
        .iter()
        .map(|path| format!("import \"@openzeppelin/contracts/{path}\";\n"))
        .chain(["\n".to_string()])
        .collect()
}

/// The text of the adapter for a bridge.
fn adapter(bridge: &str) -> ChainResult<&'static str> {
    match bridge.to_ascii_lowercase().as_str() {
        "layerzero" => Ok(include_str!("layerzero.sol")),
        "wormhole" => Ok(include_str!("wormhole.sol")),
        "ccip" | "chainlinkccip" => Ok(include_str!("ccip.sol")),
        "hyperlane" => Ok(include_str!("hyperlane.sol")),
        // It returns what was paid too much to the contract that calls it.
        "axelar" => Err(ChainError::unsupported(
            "a bridge adapter for Axelar, whose token service does not tell the fee of a transfer",
        )),
        other => Err(ChainError::unsupported(format!(
            "a bridge adapter for '{}': known are LayerZero, Wormhole, CCIP and Hyperlane",
            comment(other)
        ))),
    }
}

/// The functions of a contract that only read and take no argument, in the
/// notation of ethers, and notes on what is left out.
fn readable(given: &GeneratedContract) -> ChainResult<(Vec<String>, Vec<String>)> {
    let sources = Sources::read([given], "a comparison of states")?;
    let found = interface(&sources, sources.main(0)?)?;
    let (mut functions, mut notes) = (Vec::new(), Vec::new());
    for entry in &found.entries {
        if !matches!(entry.mutability, Mutability::View | Mutability::Pure)
            || matches!(entry.name.as_str(), "DOMAIN_SEPARATOR" | "eip712Domain")
        {
            continue;
        }
        if !entry.parameters.is_empty() {
            notes.push(format!("needs arguments: {}", entry.signature));
            continue;
        }
        let returns: Option<Vec<String>> = entry.returns.iter().map(Type::abi).collect();
        // A struct has the form of a tuple in both notations.
        match returns.filter(|r| !r.is_empty()) {
            Some(returns) => functions.push(format!(
                "function {}() view returns ({})",
                entry.name,
                returns.join(", ")
            )),
            None => notes.push(format!("its result has no external form: {}", entry.name)),
        }
    }
    notes.extend(found.unknown.iter().cloned());
    Ok((functions, notes))
}

/// What the contracts of one asset on several chains share.
const ATTESTED: &str = include_str!("attested.sol");

/// The imports of [`ATTESTED`].
const ATTESTED_IMPORTS: &str = "\
import {Ownable} from \"@openzeppelin/contracts/access/Ownable.sol\";
import {Pausable} from \"@openzeppelin/contracts/utils/Pausable.sol\";
import {ECDSA} from \"@openzeppelin/contracts/utils/cryptography/ECDSA.sol\";
import {EIP712} from \"@openzeppelin/contracts/utils/cryptography/EIP712.sol\";
";

impl ContractGenerator {
    /// An asset on several chains: `parts`, then the contract itself.
    fn cross_chain_asset(
        &self,
        name: &str,
        suffix: &str,
        imports: &str,
        parts: &str,
        own: &str,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", name)?;
        let own = own.replace("__NAME__", name);
        let source = format!("{HEAD}{imports}{ATTESTED_IMPORTS}\n{parts}{ATTESTED}\n{own}");
        let mut contract = abi::described(format!("{name}{suffix}"), source, self.platform)?;
        contract.deployment_script = Some(hardhat_deployment(&contract)?);
        Ok(contract)
    }

    /// A contract that speaks with its peers on other chains.
    fn messenger(&self, name: &str, bridge: &str, own: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, bridge)?;
        checked_name("contract name", name)?;
        let source = format!(
            "{HEAD}import {{Ownable}} from \"@openzeppelin/contracts/access/Ownable.sol\";\n\n{}",
            own.replace("__NAME__", name)
        );
        abi::described(format!("{name}{bridge}"), source, self.platform)
    }

    /// Generates a contract that sends messages to its peers on other chains,
    /// and accepts theirs, through the endpoint of LayerZero 2.
    ///
    /// Only the owner sends, after asking for the fee with `quoteMessage`. A
    /// received message is announced; a contract that inherits this one acts
    /// on it in `_onMessage`.
    ///
    /// # Errors
    ///
    /// An unsupported error for other platforms than Solidity, and an error
    /// for a name that is no identifier.
    pub fn generate_layerzero_integration(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.messenger(name, "LayerZero", include_str!("layerzero_messages.sol"))
    }

    /// Generates a contract that calls its peers on other chains, and accepts
    /// their calls, through the gateway of Axelar. The gas for the other
    /// chain is paid to the gas service, which refuses less than its estimate
    /// (`quoteCall`): without that payment nobody delivers a call.
    ///
    /// Only the owner calls. A received call is announced; a contract that
    /// inherits this one acts on it in `_onCall`.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_layerzero_integration`].
    pub fn generate_axelar_integration(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.messenger(name, "Axelar", include_str!("axelar_messages.sol"))
    }

    /// Generates a token (ERC-20) with one supply on several chains.
    ///
    /// The contract is deployed on each chain, and the owner names the others
    /// with `setPeer`. The supply is created on the home chain; `bridgeOut`
    /// burns on one chain, and `bridgeIn` creates as much on the other,
    /// against EIP-712 signatures of the validators that the constructor
    /// takes, more than half of them. The validators are programs that this
    /// crate does not supply, and they are trusted: as many of them as the
    /// threshold says can create tokens.
    ///
    /// # Errors
    ///
    /// An unsupported error for other platforms than Solidity, and an error
    /// for a name that is no identifier.
    pub fn generate_cross_chain_token(&self, name: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Cross-chain tokens")?;
        self.cross_chain_asset(
            name,
            "CrossChainToken",
            "import {ERC20} from \"@openzeppelin/contracts/token/ERC20/ERC20.sol\";\n",
            "",
            include_str!("token.sol"),
        )
    }

    /// Generates a collection (ERC-721) of which each token is on one of
    /// several chains at a time.
    ///
    /// As [`Self::generate_cross_chain_token`], with tokens that the owner
    /// creates on the home chain only, and that keep number and URI.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn generate_cross_chain_nft(&self, name: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Cross-chain collections")?;
        self.cross_chain_asset(
            name,
            "CrossChainNFT",
            "import {ERC721} from \"@openzeppelin/contracts/token/ERC721/ERC721.sol\";\n",
            "",
            include_str!("nft.sol"),
        )
    }

    /// Generates pools of ERC-20 tokens that are spread over several chains.
    ///
    /// Who adds tokens on one chain gets a claim there, moves it to another
    /// chain and takes tokens there, as far as there are enough. Claims, and
    /// reports of what a pool has on a chain, pass from chain to chain
    /// against the signatures of the validators, as for
    /// [`Self::generate_cross_chain_token`]. The pools earn nothing: they are
    /// for contracts that build on them.
    ///
    /// # Errors
    ///
    /// As there.
    pub fn generate_unified_liquidity(&self, name: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Unified liquidity")?;
        self.cross_chain_asset(
            name,
            "UnifiedLiquidity",
            "import {IERC20} from \"@openzeppelin/contracts/token/ERC20/IERC20.sol\";\n\
             import {IERC20Metadata} from \"@openzeppelin/contracts/token/ERC20/extensions/IERC20Metadata.sol\";\n\
             import {SafeERC20} from \"@openzeppelin/contracts/token/ERC20/utils/SafeERC20.sol\";\n\
             import {ReentrancyGuard} from \"@openzeppelin/contracts/utils/ReentrancyGuard.sol\";\n",
            &format!("{EXACT_TRANSFERS}\n"),
            include_str!("pool.sol"),
        )
    }

    /// Generates a contract that sends ERC-20 tokens to other chains through
    /// a bridge: `LayerZero` (OFT contracts of version 2), `Wormhole` (Token
    /// Bridge), `CCIP` (Chainlink) or `Hyperlane` (warp routes). Upper and
    /// lower case make no difference.
    ///
    /// `bridgeToken` takes the exact amount from the caller, asks the bridge
    /// for its fee, passes the tokens and the fee on and returns the rest of
    /// the ether. It fails when the bridge does not take the whole amount,
    /// for example because it has more decimals than the bridge moves. The
    /// owner registers the tokens and the number that the bridge gives to
    /// each chain.
    ///
    /// The constructor takes the Token Bridge for Wormhole, the router for
    /// CCIP, and nothing for the others. Tokens that arrive from other chains
    /// go to the recipient directly, not through this contract.
    ///
    /// # Errors
    ///
    /// An unsupported error for another bridge and for other platforms than
    /// Solidity.
    pub fn generate_bridge_adapter(&self, bridge_type: &str) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Bridge adapters")?;
        checked_name("bridge type", bridge_type)?;
        let own = adapter(bridge_type)?;
        let mut source = String::from(HEAD);
        source.push_str(&imports(&[
            "access/Ownable2Step.sol",
            "token/ERC20/IERC20.sol",
            "token/ERC20/utils/SafeERC20.sol",
            "utils/ReentrancyGuard.sol",
        ]));
        source.push_str(include_str!("bridge.sol"));
        source.push_str(&own.replace("__NAME__", bridge_type));
        let name = format!("{bridge_type}BridgeAdapter");
        Ok(contract(name, source, self.platform, None))
    }

    /// Generates a contract that passes messages between contracts of
    /// different chains, with one instance on each chain.
    ///
    /// `sendMessage` writes a message into an event. Relayers confirm it on
    /// the other chain, and the confirmation that completes the threshold
    /// calls `onCrossChainMessage` of the receiver, once. The relayers are
    /// programs that this crate does not supply, and they are trusted: as
    /// many of them as the threshold says can deliver a false message.
    ///
    /// The constructor takes the first relayers and the threshold.
    ///
    /// # Errors
    ///
    /// An error for other platforms than Solidity and a name that is no
    /// identifier.
    pub fn generate_cross_chain_message_passing(
        &self,
        contract_name: &str,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Cross-chain message passing")?;
        checked_name("contract name", contract_name)?;
        let mut source = String::from(HEAD);
        source.push_str(&imports(&[
            "access/Ownable2Step.sol",
            "utils/ReentrancyGuard.sol",
        ]));
        source.push_str(&include_str!("messenger.sol").replace("__NAME__", contract_name));
        let name = format!("{contract_name}CrossChainMessenger");
        Ok(contract(name, source, self.platform, None))
    }

    /// Generates a script for Hardhat that deploys a Solidity contract to
    /// every chain whose RPC address is in the environment, and verifies the
    /// source there. It checks that each node is on the expected chain,
    /// writes `deployments/multi-chain.json` with the failures, and exits
    /// with 1 when there is one.
    ///
    /// # Errors
    ///
    /// An error for a contract that is not Solidity, and for a name that is
    /// no identifier.
    pub fn generate_multi_chain_deployment_orchestration(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        crate::solidity::check_language(contract, "multi-chain deployment")?;
        Ok(include_str!("deploy.js").replace("__NAME__", &contract.name))
    }

    /// Generates a script for Node.js that compares the state of a contract
    /// on several chains: what each function returns that only reads and has
    /// no parameters. It reads the addresses from the file that the script of
    /// [`Self::generate_multi_chain_deployment_orchestration`] writes. A value
    /// that cannot be read on every chain counts as a failure, not as equal.
    ///
    /// # Errors
    ///
    /// An error for a source that is not Solidity or has no such function,
    /// and for a name that is no identifier.
    pub fn generate_cross_chain_state_verification(
        &self,
        contract: &GeneratedContract,
    ) -> ChainResult<String> {
        checked_name("contract name", &contract.name)?;
        let (functions, notes) = readable(contract)?;
        if functions.is_empty() {
            return Err(ChainError::GenerationError(format!(
                "{} has no function without parameters that only reads",
                contract.name
            )));
        }
        let functions: String = functions
            .iter()
            .map(|f| format!("    \"{f}\",\n"))
            .collect();
        let notes: String = if notes.is_empty() {
            String::new()
        } else {
            let lines: String = notes
                .iter()
                .map(|n| format!("// - {}\n", comment(n)))
                .collect();
            format!("//\n// Not compared:\n{lines}")
        };
        Ok(include_str!("state.js")
            .replace("__NAME__", &contract.name)
            .replace("__NOTE__\n", &format!("{notes}\n"))
            .replace("__FUNCTIONS__", &functions))
    }
}
