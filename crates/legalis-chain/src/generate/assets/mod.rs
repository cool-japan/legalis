//! Contracts that hold assets: tokens, the governance of a DAO, a bridge, a
//! treasury and vesting.
//!
//! Each template beside this module is one contract with optional parts, see
//! [`keep`]. A configuration that would give a contract nobody can use, or
//! that asks for something the contract could not have, is refused.

#[cfg(test)]
pub(crate) mod tests;

use std::collections::BTreeSet;

use super::compliance::hardhat_deployment;
use super::control::keep;
use super::defi::EXACT_TRANSFERS;
use super::{SOLIDITY_HEAD, abi, insert, only_solidity, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_address, checked_name, quoted};
use crate::types::{BridgeConfig, TokenConfig, TokenStandard, TreasuryConfig, VestingConfig};
use crate::types_19::{ChainError, DaoConfig, GeneratedContract, TargetPlatform};

/// The address of nobody: in a configuration, one that is not known yet.
const NOBODY: &str = "0x0000000000000000000000000000000000000000";

/// The parts of a template that a configuration asks for.
fn token_parts(config: &TokenConfig) -> [(&'static str, bool); 8] {
    let supply = config.initial_supply.unwrap_or(0) > 0;
    [
        ("burnable", config.burnable),
        ("pausable", config.pausable),
        ("mintable", config.mintable),
        ("snapshot", config.snapshot),
        ("supply", supply),
        ("owned", config.pausable || config.snapshot),
        ("update", config.pausable || config.snapshot),
        ("uri", config.base_uri.is_some()),
    ]
}

/// The names that are asked for, separated by commas.
fn listed(of: &[(&str, bool)]) -> String {
    of.iter()
        .filter(|(_, asked)| *asked)
        .map(|(name, _)| *name)
        .collect::<Vec<_>>()
        .join(", ")
}

/// A fungible token is there from the start or can be created later, and has
/// no metadata address.
fn check_fungible(config: &TokenConfig) -> ChainResult<()> {
    if config.base_uri.is_some() {
        return refuse("an ERC-20 token has no base URI");
    }
    if config.initial_supply.unwrap_or(0) == 0 && !config.mintable {
        return refuse("a token without an initial supply that nobody can mint");
    }
    Ok(())
}

/// Collections start empty, so somebody has to be able to create tokens.
fn check_collection(config: &TokenConfig) -> ChainResult<()> {
    if config.snapshot {
        return refuse("only an ERC-20 token has snapshots");
    }
    if !config.mintable {
        return refuse("a collection that starts empty and that nobody can mint for");
    }
    Ok(())
}

/// `address`, or none if the configuration leaves it open.
fn known_address(what: &str, address: &str) -> ChainResult<Option<String>> {
    let address = checked_address(what, address)?;
    Ok((address != NOBODY).then_some(address))
}

/// Addresses that are each somebody, and different.
fn distinct_addresses(what: &str, addresses: &[String]) -> ChainResult<Vec<String>> {
    let mut seen = BTreeSet::new();
    addresses
        .iter()
        .map(|address| match known_address(what, address)? {
            None => refuse(format!("the {what} is the zero address")),
            Some(address) if !seen.insert(address.clone()) => {
                refuse(format!("the {what} {address} is given twice"))
            }
            Some(address) => Ok(address),
        })
        .collect()
}

impl ContractGenerator {
    fn asset(
        &self,
        name: &str,
        template: &str,
        parts: &[(&str, bool)],
        texts: &[(&str, &str)],
    ) -> ChainResult<GeneratedContract> {
        let mut marks = vec![("__NAME__", name)];
        marks.extend_from_slice(texts);
        let body = insert(&keep(template, parts), &marks);
        let source = match self.platform {
            TargetPlatform::Vyper => body,
            _ => format!("{SOLIDITY_HEAD}{body}"),
        };
        let mut contract = abi::described(name.to_string(), source, self.platform)?;
        contract.deployment_script = Some(hardhat_deployment(&contract)?);
        Ok(contract)
    }

    /// Generates a token: ERC-20, ERC-721 or ERC-1155 of OpenZeppelin 5.
    ///
    /// The deployer gets the initial supply of an ERC-20 token, in whole
    /// tokens of 18 decimals; `initial_supply` means nothing for the others.
    /// Accounts with `MINTER_ROLE` create tokens, the owner pauses transfers
    /// and takes snapshots, whose balances `balanceOfAt` and `totalSupplyAt`
    /// tell. Without a base URI an ERC-1155 token has an empty one.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a name that is no identifier, for
    /// tokens that never exist (an ERC-20 token without supply and
    /// `mintable`, a collection without `mintable`), for a base URI of an
    /// ERC-20 token and for snapshots of a collection.
    pub fn generate_solidity_token(&self, config: &TokenConfig) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Token generation")?;
        checked_name("contract name", &config.name)?;
        let parts = token_parts(config);
        let [burnable, pausable, mintable, snapshot, ..] = parts.map(|(_, asked)| asked);
        let owned = pausable || snapshot;
        let base = |extensions: &[(&str, bool)]| {
            let mut all = extensions.to_vec();
            all.extend([("Ownable", owned), ("AccessControl", mintable)]);
            listed(&all)
        };
        let owner = if owned { " Ownable(msg.sender)" } else { "" };
        let named = |standard: &str| {
            format!(
                "{standard}(\"{}\", \"{}\"){owner}",
                config.name,
                quoted(&config.symbol)
            )
        };
        let uri = quoted(config.base_uri.as_deref().unwrap_or_default());
        let supply = config.initial_supply.unwrap_or(0).to_string();
        let (template, bases, arguments, overrides) = match config.standard {
            TokenStandard::Erc20 | TokenStandard::Erc20Extended => {
                check_fungible(config)?;
                (
                    include_str!("fungible.sol"),
                    base(&[
                        ("ERC20", true),
                        ("ERC20Burnable", burnable),
                        ("ERC20Pausable", pausable),
                    ]),
                    named("ERC20"),
                    if pausable {
                        "(ERC20, ERC20Pausable)".to_string()
                    } else {
                        String::new()
                    },
                )
            }
            TokenStandard::Erc721 | TokenStandard::Erc721Extended => {
                check_collection(config)?;
                (
                    include_str!("collectible.sol"),
                    base(&[
                        ("ERC721", true),
                        ("ERC721Enumerable", true),
                        ("ERC721URIStorage", true),
                        ("ERC721Burnable", burnable),
                        ("ERC721Pausable", pausable),
                    ]),
                    named("ERC721"),
                    listed(&[
                        ("ERC721", true),
                        ("ERC721Enumerable", true),
                        ("ERC721Pausable", pausable),
                    ]),
                )
            }
            TokenStandard::Erc1155 => {
                check_collection(config)?;
                (
                    include_str!("multi.sol"),
                    base(&[
                        ("ERC1155", true),
                        ("ERC1155Supply", true),
                        ("ERC1155Burnable", burnable),
                        ("ERC1155Pausable", pausable),
                    ]),
                    format!("ERC1155(\"{uri}\"){owner}"),
                    listed(&[
                        ("ERC1155", true),
                        ("ERC1155Supply", true),
                        ("ERC1155Pausable", pausable),
                    ]),
                )
            }
        };
        self.asset(
            &config.name,
            template,
            &parts,
            &[
                ("__BASES__", &bases),
                ("__ARGUMENTS__", &arguments),
                ("__OVERRIDES__", &overrides),
                ("__SUPPLY__", &supply),
                ("__URI__", &uri),
            ],
        )
    }

    /// Generates an ERC-20 token in Vyper 0.3.
    ///
    /// The deployer gets the initial supply and is the owner, who alone
    /// creates tokens and pauses transfers.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// standards than ERC-20, for snapshots and for other platforms than
    /// Vyper; [`ChainError::GenerationError`] for a name that is no
    /// identifier, a token without supply that nobody can mint, a base URI
    /// and an empty symbol.
    pub fn generate_vyper_token(&self, config: &TokenConfig) -> ChainResult<GeneratedContract> {
        if self.platform != TargetPlatform::Vyper {
            return Err(ChainError::no_template("A Vyper token", self.platform));
        }
        checked_name("contract name", &config.name)?;
        if !matches!(
            config.standard,
            TokenStandard::Erc20 | TokenStandard::Erc20Extended
        ) {
            return Err(ChainError::unsupported(
                "a token in Vyper of another standard than ERC-20",
            ));
        }
        if config.snapshot {
            return Err(ChainError::unsupported("a token in Vyper with snapshots"));
        }
        check_fungible(config)?;
        if config.symbol.is_empty() {
            return refuse("a token in Vyper needs a symbol");
        }
        let mut parts = token_parts(config);
        for (part, asked) in &mut parts {
            if *part == "owned" {
                *asked = config.pausable || config.mintable;
            }
        }
        self.asset(
            &config.name,
            include_str!("fungible.vy"),
            &parts,
            &[
                ("__NAME_LENGTH__", &config.name.len().to_string()),
                ("__SYMBOL_LENGTH__", &config.symbol.len().to_string()),
                ("__SYMBOL__", &quoted(&config.symbol)),
                (
                    "__SUPPLY__",
                    &config.initial_supply.unwrap_or(0).to_string(),
                ),
            ],
        )
    }

    /// Generates the governance of a DAO: an OpenZeppelin governor whose
    /// decisions wait in a timelock.
    ///
    /// The constructor takes the `TimelockController`, and refuses one that
    /// lets a decision wait less than `execution_delay` seconds. It takes the
    /// token too if `governance_token` is the zero address. The token needs
    /// the votes of ERC-5805 (`ERC20Votes`). The voting period is counted by
    /// the clock of the token, in blocks unless it says otherwise, and the
    /// threshold for proposals in its smallest units.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a quorum that is not 1 to 100
    /// percent and a voting period of 0 or of more than 32 bits.
    pub fn generate_solidity_dao(&self, config: &DaoConfig) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "DAO generation")?;
        checked_name("contract name", &config.name)?;
        if !(1..=100).contains(&config.quorum_percentage) {
            return refuse(format!("a quorum of {} percent", config.quorum_percentage));
        }
        let period = match u32::try_from(config.voting_period) {
            Ok(period) if period > 0 => period.to_string(),
            _ => return refuse(format!("a voting period of {}", config.voting_period)),
        };
        let (parameter, token) = match known_address("governance token", &config.governance_token)?
        {
            Some(address) => ("", format!("IVotes({address})")),
            None => ("IVotes votingToken, ", "votingToken".to_string()),
        };
        self.asset(
            &config.name,
            include_str!("dao.sol"),
            &[],
            &[
                ("__DELAY__", &config.execution_delay.to_string()),
                ("__TOKEN_PARAMETER__", parameter),
                ("__PERIOD__", &period),
                ("__THRESHOLD__", &config.proposal_threshold.to_string()),
                ("__TOKEN__", &token),
                ("__QUORUM__", &config.quorum_percentage.to_string()),
            ],
        )
    }

    /// Generates a bridge that locks tokens on one chain and releases them on
    /// the other, to be deployed on both.
    ///
    /// A release needs the EIP-712 signatures of more than half of the
    /// validators that the constructor takes; somebody has to run them.
    /// `supported_tokens` are addresses on the source chain; the constructor
    /// takes those on the destination chain, in the same order. The fee stays
    /// on the chain where tokens are locked and is all that the owner can
    /// take.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for one chain on both sides, a fee of
    /// 100 % or more, and tokens that are given twice or are no addresses.
    pub fn generate_solidity_bridge(
        &self,
        config: &BridgeConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Bridge generation")?;
        checked_name("contract name", &config.name)?;
        if config.source_chain_id == config.destination_chain_id {
            return refuse("a bridge from a chain to itself");
        }
        if config.fee_basis_points >= 10_000 {
            return refuse(format!(
                "a fee of {} basis points leaves nothing",
                config.fee_basis_points
            ));
        }
        let tokens = distinct_addresses("supported token", &config.supported_tokens)?;
        let (note, parameter) = if tokens.is_empty() {
            (String::new(), String::new())
        } else {
            (
                format!(
                    "    /// @param destinationTokens What stands on the destination chain for: {}\n",
                    tokens.join(", ")
                ),
                format!("address[{}] memory destinationTokens, ", tokens.len()),
            )
        };
        let added: String = tokens
            .iter()
            .enumerate()
            .map(|(at, token)| {
                format!(
                    "        if (block.chainid == SOURCE_CHAIN_ID) {{\n            \
                     _addToken({token}, destinationTokens[{at}]);\n        }} else {{\n            \
                     _addToken(destinationTokens[{at}], {token});\n        }}\n"
                )
            })
            .collect();
        self.asset(
            &config.name,
            include_str!("bridge.sol"),
            &[],
            &[
                ("__PARTS__", &format!("{EXACT_TRANSFERS}\n")),
                ("__SOURCE__", &config.source_chain_id.to_string()),
                ("__DESTINATION__", &config.destination_chain_id.to_string()),
                ("__FEE__", &config.fee_basis_points.to_string()),
                ("__REMOTE_NOTE__", &note),
                ("__REMOTE_PARAMETER__", &parameter),
                ("__TOKENS__", &added),
            ],
        )
    }

    /// Generates a treasury.
    ///
    /// Spenders pay ether below `multi_approval_threshold` within
    /// `daily_limit` per day (UTC), both in wei. Larger sums, tokens and calls
    /// are proposed, and need two of the approvers that the constructor takes,
    /// none of them the proposer.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for spenders that are given twice or
    /// are no addresses.
    pub fn generate_solidity_treasury(
        &self,
        config: &TreasuryConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Treasury generation")?;
        checked_name("contract name", &config.name)?;
        let spenders: String = distinct_addresses("spender", &config.authorized_spenders)?
            .iter()
            .map(|spender| format!("        _grantRole(SPENDER_ROLE, {spender});\n"))
            .collect();
        self.asset(
            &config.name,
            include_str!("treasury.sol"),
            &[],
            &[
                ("__LIMIT__", &config.daily_limit.to_string()),
                (
                    "__THRESHOLD__",
                    &config.multi_approval_threshold.to_string(),
                ),
                ("__SPENDERS__", &spenders),
            ],
        )
    }

    /// Generates a contract that releases tokens to a beneficiary over time.
    ///
    /// The constructor takes the beneficiary if that of the configuration is
    /// the zero address. A `start` of 0 is the time of the deployment. If the
    /// owner revokes, what has vested stays for the beneficiary.
    ///
    /// # Errors
    ///
    /// An error that [`ChainError::is_unsupported`] recognises for other
    /// platforms than Solidity;
    /// [`ChainError::GenerationError`] for a cliff longer than the vesting.
    pub fn generate_solidity_vesting(
        &self,
        config: &VestingConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Vesting generation")?;
        checked_name("contract name", &config.name)?;
        if config.cliff_duration > config.duration {
            return refuse("a cliff that is longer than the vesting");
        }
        let beneficiary = known_address("beneficiary address", &config.beneficiary)?;
        let dated = config.start > 0;
        let (parameter, mut body) = match &beneficiary {
            Some(_) => ("", String::new()),
            None => (
                "address holder",
                "        require(holder != address(0), \"Invalid beneficiary\");\n        \
                 beneficiary = holder;\n"
                    .to_string(),
            ),
        };
        if !dated {
            body.push_str("        start = block.timestamp;\n");
        }
        let owner = if config.revocable {
            " Ownable(msg.sender)"
        } else {
            ""
        };
        let constructor = match (owner, body.as_str()) {
            ("", "") => String::new(),
            (_, "") => format!("    constructor({parameter}){owner} {{}}\n"),
            _ => format!("    constructor({parameter}){owner} {{\n{body}    }}\n"),
        };
        self.asset(
            &config.name,
            include_str!("vesting.sol"),
            &[
                ("revocable", config.revocable),
                ("named", beneficiary.is_some()),
                ("dated", dated),
            ],
            &[
                ("__BENEFICIARY__", beneficiary.as_deref().unwrap_or(NOBODY)),
                ("__START__", &config.start.to_string()),
                ("__CLIFF__", &config.cliff_duration.to_string()),
                ("__DURATION__", &config.duration.to_string()),
                (
                    "__REVOCABLE__",
                    if config.revocable { "true" } else { "false" },
                ),
                ("__CONSTRUCTOR__", &constructor),
            ],
        )
    }
}
