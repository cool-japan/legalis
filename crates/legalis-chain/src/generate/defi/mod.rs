//! Contracts that hold funds: exchange, derivatives, lending, vaults,
//! staking, stablecoin and tokenised assets.
//!
//! Each `.sol` file beside this module is the text of one contract, with
//! `__NAME__` in place of the name the caller chooses. The contracts import
//! OpenZeppelin Contracts 5 (`Math.mulDiv`, `SafeERC20`, `ReentrancyGuard`).
//! What a contract trusts stands in its `@dev` comment.

#[cfg(test)]
mod tests;

use super::{contract, only_solidity};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::checked_name;
use crate::types_19::GeneratedContract;
use crate::verifiers::solidity::{Attested, Statement};

pub(super) const PRICE_FEED: &str = include_str!("price_feed.sol");
pub(super) const EXACT_TRANSFERS: &str = include_str!("exact_transfers.sol");
const BLACK_SCHOLES: &str = include_str!("black_scholes.sol");

const SAFE_TRANSFERS: [&str; 3] = [
    "token/ERC20/IERC20.sol",
    "token/ERC20/utils/SafeERC20.sol",
    "utils/ReentrancyGuard.sol",
];
const MATH: &str = "utils/math/Math.sol";
const METADATA: &str = "token/ERC20/extensions/IERC20Metadata.sol";

/// The text of a source file: licence, compiler, imports, then the parts.
fn source(name: &str, imports: &[&[&str]], parts: &[&str]) -> String {
    let mut out = String::from("// SPDX-License-Identifier: MIT\npragma solidity ^0.8.24;\n\n");
    for path in imports.iter().copied().flatten() {
        out.push_str(&format!("import \"@openzeppelin/contracts/{path}\";\n"));
    }
    out.push('\n');
    for part in parts {
        out.push_str(&part.replace("__NAME__", name));
    }
    out
}

impl ContractGenerator {
    fn defi_contract(
        &self,
        what: &str,
        name: &str,
        suffix: &str,
        imports: &[&[&str]],
        parts: &[&str],
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, what)?;
        checked_name("contract name", name)?;
        Ok(contract(
            format!("{name}{suffix}"),
            source(name, imports, parts),
            self.platform,
            None,
        ))
    }

    /// Generates a pool with concentrated liquidity.
    ///
    /// Providers choose the price range of their liquidity and earn the fees
    /// of the trades within it; a swap moves through as many ranges as it
    /// needs. The mathematics are those of the Uniswap v3 whitepaper
    /// (sections 6.1 to 6.4); every rounding favours the pool.
    ///
    /// The constructor takes the two tokens in the order of their addresses,
    /// the fee in millionths, the tick spacing and the square root of the
    /// first price times 2^96.
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::GenerationError`] for other platforms than
    /// Solidity and a name that is no identifier.
    pub fn generate_concentrated_liquidity_amm(
        &self,
        name: &str,
    ) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Concentrated liquidity AMMs",
            name,
            "ConcentratedAMM",
            &[&SAFE_TRANSFERS, &[MATH, "utils/math/SafeCast.sol"]],
            &[EXACT_TRANSFERS, include_str!("amm.sol")],
        )
    }

    /// Generates a market for perpetual futures.
    ///
    /// Positions open and close at the price of a Chainlink feed. The other
    /// side of every position is a pool that keeps the largest possible
    /// profit in reserve, so a profit is limited to the value of the position
    /// at its start. The larger side pays funding; a position whose margin
    /// falls below 5% can be liquidated by anyone.
    ///
    /// The constructor takes the collateral token, the feed and the age in
    /// seconds from which a price is refused.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_perpetual_futures(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Perpetual futures",
            name,
            "Perpetuals",
            &[&SAFE_TRANSFERS, &[METADATA, MATH]],
            &[PRICE_FEED, EXACT_TRANSFERS, include_str!("perpetuals.sol")],
        )
    }

    /// Generates a market for European options with Black-Scholes premiums.
    ///
    /// A writer deposits the full cover and chooses the volatility; the
    /// premium follows from the spot price of a Chainlink feed when the
    /// option is bought. The holder can exercise in the day after the expiry,
    /// against delivery.
    ///
    /// The constructor takes the underlying and the quote token, the feed,
    /// the age in seconds from which a price is refused and the risk-free
    /// interest per year with 18 decimals.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_options_contract(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Options contracts",
            name,
            "Options",
            &[&SAFE_TRANSFERS, &[METADATA, MATH]],
            &[
                PRICE_FEED,
                EXACT_TRANSFERS,
                BLACK_SCHOLES,
                include_str!("options.sol"),
            ],
        )
    }

    /// Generates a lending market: an ERC-20 token is lent against ETH.
    ///
    /// Interest follows the utilization and accrues through an index. A debt
    /// above 80% of the collateral's value can be liquidated at a discount of
    /// 5%; what no collateral covers is borne by the lenders.
    ///
    /// The constructor takes the token lent, a Chainlink feed for the price
    /// of ETH in that token and the age in seconds from which a price is
    /// refused.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_lending_protocol(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Lending protocols",
            name,
            "Lending",
            &[&SAFE_TRANSFERS, &[METADATA, MATH]],
            &[PRICE_FEED, EXACT_TRANSFERS, include_str!("lending.sol")],
        )
    }

    /// Generates an ERC-4626 vault that places deposits with the registered
    /// strategies of the highest yield, each up to its limit.
    ///
    /// The owner registers the strategies, contracts with the interface
    /// `IStrategy` of the generated source. Their yield is what they state.
    ///
    /// The constructor takes the asset.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_yield_aggregator(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Yield aggregators",
            name,
            "YieldAggregator",
            &[
                &[
                    "access/Ownable2Step.sol",
                    "token/ERC20/extensions/ERC4626.sol",
                ],
                &SAFE_TRANSFERS[1..],
                &[MATH],
            ],
            &[include_str!("yield_aggregator.sol")],
        )
    }

    /// Generates a liquid staking pool for Ethereum validators.
    ///
    /// Stakers receive an ERC-20 token at the current exchange rate. An
    /// operator sends 32 ETH at a time to the deposit contract, with
    /// withdrawal credentials that the pool sets itself; a reporter states
    /// the validators' balances within limits; withdrawals are paid in order.
    ///
    /// The constructor takes the deposit contract, the operator and the
    /// reporter.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_liquid_staking(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Liquid staking",
            name,
            "LiquidStaking",
            &[
                &["access/Ownable2Step.sol", "token/ERC20/ERC20.sol"],
                &SAFE_TRANSFERS[2..],
                &[MATH],
            ],
            &[include_str!("liquid_staking.sol")],
        )
    }

    /// Generates an ERC-20 token whose supply follows its price.
    ///
    /// A keeper triggers at most one rebase a day; the price comes from a
    /// Chainlink feed. Every balance changes in proportion.
    ///
    /// The constructor takes the feed, the age in seconds from which a price
    /// is refused, the keeper and the first supply.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_algorithmic_stablecoin(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.defi_contract(
            "Algorithmic stablecoins",
            name,
            "Stablecoin",
            &[&["access/Ownable2Step.sol", MATH]],
            &[PRICE_FEED, include_str!("stablecoin.sol")],
        )
    }

    /// Generates a register of real-world assets as ERC-721 tokens.
    ///
    /// An asset is unverified until a registered signer has signed the
    /// EIP-712 statement `AssetVerification` about its number, identifier,
    /// value, owner and documents. An identifier can be verified once, and a
    /// new value needs a new verification.
    ///
    /// The constructor takes the first signer.
    ///
    /// # Errors
    ///
    /// As [`Self::generate_concentrated_liquidity_amm`].
    pub fn generate_rwa_tokenization(&self, name: &str) -> ChainResult<GeneratedContract> {
        let attested = Attested::new(name, None)?;
        let statement = Statement::new(
            "AssetVerification",
            1,
            &[
                ("uint256", "assetId", "assetId"),
                ("string", "identifier", "asset.identifier"),
                ("uint256", "value", "asset.value"),
                ("address", "owner", "owner"),
                ("bytes32", "documentHash", "documentHash"),
            ],
        );
        let body = include_str!("rwa.sol")
            .replace(
                "__DECLARATION__\n",
                &format!("{}\n", statement.declaration()),
            )
            .replace("__REQUIRE__\n", &statement.require());
        self.defi_contract(
            "RWA tokenization",
            name,
            "RWA",
            &[&["token/ERC721/ERC721.sol"]],
            &[attested.base, "\n", &body],
        )
    }
}
