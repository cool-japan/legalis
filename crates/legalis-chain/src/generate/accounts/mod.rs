//! The contracts of ERC-4337 (<https://eips.ethereum.org/EIPS/eip-4337>): an
//! account that acts on signed operations, and a paymaster that pays the gas
//! of others.
//!
//! Both take the operations of the entry points from v0.7 on
//! (`PackedUserOperation`), and get the address of the entry point with the
//! deployment. Their storage follows the validation rules of ERC-7562: during
//! validation they read no clock, and the account reads only what is its own.

use super::control::keep;
use super::guarded::EVM;
use super::{SOLIDITY_HEAD, contract, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_address, checked_name};
use crate::types::{AccountAbstractionConfig, PaymasterConfig, PaymasterType};
use crate::types_19::{ChainError, GeneratedContract};

/// Most guardians or tokens that a constructor sets up.
const MOST: usize = 50;

/// Addresses in the form of a Solidity literal, each of them once.
fn addresses(what: &str, given: &[String]) -> ChainResult<Vec<String>> {
    if given.len() > MOST {
        return refuse(format!("more than {MOST} times {what}"));
    }
    let mut out: Vec<String> = Vec::new();
    for address in given {
        let address = checked_address(what, address)?;
        if out.contains(&address) {
            return refuse(format!("the {what} {address} is there twice"));
        }
        out.push(address);
    }
    Ok(out)
}

impl ContractGenerator {
    /// Generates an ERC-4337 account that acts for its owner.
    ///
    /// The constructor takes the entry point (v0.7 or later) and the owner, who
    /// signs the hash of an operation as an Ethereum signed message.
    ///
    /// - `session_keys`: the owner lets other keys sign for a time, up to a
    ///   limit in wei with fees, and only for functions that it names.
    /// - `social_recovery`: a majority of the guardians names a new owner, two
    ///   days before it takes over; until then the owner can cancel. The
    ///   `guardians` are there from the start, and the owner can add others.
    /// - `spending_limits`: no more ether than a daily limit leaves the account;
    ///   the constructor takes the limit. A higher limit waits a day. Tokens and
    ///   the fees of operations do not count.
    /// - `paymaster`: another contract may pay the gas; without it the account
    ///   refuses such operations. Session keys can use the paymasters that the
    ///   owner trusts.
    ///
    /// # Errors
    ///
    /// An error for guardians without `social_recovery`, for a guardian that is
    /// no address or is named twice, for more than 50 of them, and for a
    /// platform without the EVM.
    pub fn generate_erc4337_smart_account(
        &self,
        config: &AccountAbstractionConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        if !EVM.contains(&self.platform) {
            return Err(ChainError::no_template(
                "an ERC-4337 account",
                self.platform,
            ));
        }
        if !config.social_recovery && !config.guardians.is_empty() {
            return refuse("guardians have nothing to do without social_recovery");
        }
        let guardians: String = addresses("guardian", &config.guardians)?
            .iter()
            .map(|guardian| format!("        _addGuardian({guardian});\n"))
            .collect();
        let body = keep(
            include_str!("account.sol"),
            &[
                ("sessions", config.session_keys),
                ("recovery", config.social_recovery),
                ("limits", config.spending_limits),
                ("paymaster", config.paymaster),
            ],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            (
                "__LIMIT_PARAMETER__",
                if config.spending_limits {
                    ", uint256 dailySpendingLimit_"
                } else {
                    ""
                },
            ),
            ("__GUARDIANS__", &guardians),
            ("__VIEW__", if config.session_keys { "" } else { " view" }),
        ];
        let source = format!("{SOLIDITY_HEAD}{}", insert(&body, &texts));
        Ok(contract(config.name.clone(), source, self.platform, None))
    }

    /// Generates an ERC-4337 paymaster, which pays the gas of operations from
    /// its deposit at the entry point (v0.7 or later).
    ///
    /// - [`PaymasterType::Verifying`]: for operations that a signer has
    ///   approved; the constructor takes the signer.
    /// - [`PaymasterType::Token`]: for tokens. The constructor takes a price for
    ///   each of the `allowed_tokens`, in their order, as the smallest units of
    ///   the token for one ether; the owner has to keep the prices up to date.
    /// - [`PaymasterType::Deposit`]: from what was paid in for the account.
    ///
    /// With an `initial_deposit` the deployment needs at least that many wei.
    ///
    /// # Errors
    ///
    /// An error for a token paymaster without `allowed_tokens`, for tokens or
    /// `token_payment` with another type, for a token that is no address or is
    /// named twice, for more than 50 of them, and for a platform without the EVM.
    pub fn generate_erc4337_paymaster(
        &self,
        config: &PaymasterConfig,
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", &config.name)?;
        if !EVM.contains(&self.platform) {
            return Err(ChainError::no_template(
                "an ERC-4337 paymaster",
                self.platform,
            ));
        }
        let kind = config.paymaster_type;
        let takes_tokens = kind == PaymasterType::Token;
        if takes_tokens && config.allowed_tokens.is_empty() {
            return refuse("a token paymaster needs allowed_tokens");
        }
        if !takes_tokens && (config.token_payment || !config.allowed_tokens.is_empty()) {
            return refuse("only a paymaster of the type Token takes tokens");
        }
        let tokens = addresses("token", &config.allowed_tokens)?;
        let prices: Vec<String> = tokens
            .iter()
            .enumerate()
            .map(|(at, token)| format!("        _setTokenPrice({token}, tokensPerEther_[{at}]);"))
            .collect();
        let deposit = config.initial_deposit.unwrap_or(0);
        let body = keep(
            include_str!("paymaster.sol"),
            &[
                ("verifying", kind == PaymasterType::Verifying),
                ("token", takes_tokens),
                ("deposit", kind == PaymasterType::Deposit),
                ("funded", deposit > 0),
            ],
        );
        let texts = [
            ("__NAME__", config.name.as_str()),
            (
                "__PARAMETERS__",
                match kind {
                    PaymasterType::Verifying => ", address signer_",
                    PaymasterType::Token => ", uint256[] memory tokensPerEther_",
                    PaymasterType::Deposit => "",
                },
            ),
            ("__PAYABLE__", if deposit > 0 { " payable" } else { "" }),
            ("__DEPOSIT__", &deposit.to_string()),
            ("__COUNT__", &tokens.len().to_string()),
            ("__PRICES__", &prices.join("\n")),
            // A transfer of a token costs more than the notes of a deposit.
            (
                "__POST_OP_GAS__",
                if takes_tokens { "100000" } else { "45000" },
            ),
        ];
        let source = format!("{SOLIDITY_HEAD}{}", insert(&body, &texts));
        Ok(contract(config.name.clone(), source, self.platform, None))
    }
}
