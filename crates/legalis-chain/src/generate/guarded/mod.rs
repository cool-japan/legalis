//! Contracts that hold the funds of others behind a rule: several owners who
//! have to agree, a circuit breaker, a swap with bounds, payment channels and
//! the root chain side of a Plasma chain.
//!
//! Each is one template with optional parts, see [`keep`].

use super::control::keep;
use super::{SOLIDITY_HEAD, contract, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::ChainResult;
use crate::ident::{checked_address, checked_name};
use crate::types::{CircuitBreakerConfig, MevProtectionConfig, MultisigConfig};
use crate::types_19::{ChainError, GeneratedContract, TargetPlatform};

/// Most owners of a wallet: each confirmation is a transaction of its own.
const MAX_OWNERS: usize = 50;

/// The targets that take the Solidity text of these contracts.
pub(crate) const EVM: [TargetPlatform; 7] = [
    TargetPlatform::Solidity,
    TargetPlatform::ZkSyncEra,
    TargetPlatform::Base,
    TargetPlatform::PolygonZkEvm,
    TargetPlatform::Scroll,
    TargetPlatform::Linea,
    TargetPlatform::AvalancheSubnet,
];

fn numbered(limit: &str, value: u64) -> ChainResult<String> {
    if value == 0 {
        return refuse(format!("with {limit} of 0 nothing could be paid"));
    }
    Ok(value.to_string())
}

impl ContractGenerator {
    /// The contract from its Solidity or its Vyper template.
    fn guarded(
        &self,
        what: &str,
        name: &str,
        solidity: &str,
        vyper: Option<&str>,
        parts: &[(&str, bool)],
        texts: &[(&str, &str)],
    ) -> ChainResult<GeneratedContract> {
        checked_name("contract name", name)?;
        let (head, template) = match vyper {
            _ if EVM.contains(&self.platform) => (SOLIDITY_HEAD, solidity),
            Some(vyper) if self.platform == TargetPlatform::Vyper => ("", vyper),
            _ => return Err(ChainError::no_template(what, self.platform)),
        };
        let mut all = vec![("__NAME__", name)];
        all.extend_from_slice(texts);
        let source = format!("{head}{}", insert(&keep(template, parts), &all));
        Ok(contract(name.to_string(), source, self.platform, None))
    }

    /// Generates a wallet whose transactions need the confirmation of
    /// `required_confirmations` of its owners. With a `daily_limit` no more wei
    /// than that leave it in a day.
    ///
    /// Owners and limit are fixed. For a wallet that can change its signers, see
    /// [`Self::generate_multisig_threshold`].
    ///
    /// # Errors
    ///
    /// An error for an owner that is no address or is named twice, for more
    /// than 50 owners, for a number of confirmations that is 0 or more than the
    /// owners, for a limit of 0, and for a platform without a template.
    pub fn generate_solidity_multisig(
        &self,
        config: &MultisigConfig,
    ) -> ChainResult<GeneratedContract> {
        let mut owners: Vec<String> = Vec::new();
        for owner in &config.owners {
            let owner = checked_address("owner address", owner)?;
            if owners.contains(&owner) {
                return refuse(format!("the owner {owner} is there twice"));
            }
            owners.push(owner);
        }
        let required = config.required_confirmations;
        if required == 0 || required > owners.len() || owners.len() > MAX_OWNERS {
            return refuse(format!(
                "{required} of {} owners cannot agree (at most {MAX_OWNERS} owners)",
                owners.len()
            ));
        }
        let limit = match config.daily_limit {
            Some(limit) => numbered("a daily limit", limit)?,
            None => String::new(),
        };
        let setup: String = owners
            .iter()
            .map(|owner| {
                format!("        owners.push({owner});\n        isOwner[{owner}] = true;\n")
            })
            .collect();
        self.guarded(
            "a multisig wallet",
            &config.name,
            include_str!("wallet.sol"),
            None,
            &[("limit", config.daily_limit.is_some())],
            &[
                ("__REQUIRED__", &required.to_string()),
                ("__LIMIT__", &limit),
                ("__OWNERS__", &setup),
            ],
        )
    }

    /// Generates a contract that holds ether, which operators pay out until
    /// its circuit breaks. See [`Self::generate_circuit_breaker`].
    ///
    /// # Errors
    ///
    /// An error for a limit of 0, for `auto_trigger` without a limit and
    /// `time_based` without a cooldown, and for a platform without a template.
    pub fn generate_circuit_breaker_impl(
        &self,
        config: &CircuitBreakerConfig,
    ) -> ChainResult<GeneratedContract> {
        let volume = match config.max_volume_threshold {
            Some(volume) => numbered("a volume", volume)?,
            None => String::new(),
        };
        let count = match config.max_tx_per_block {
            Some(count) => numbered("a number of transactions", count.into())?,
            None => String::new(),
        };
        let (has_volume, has_count) = (
            config.max_volume_threshold.is_some(),
            config.max_tx_per_block.is_some(),
        );
        let limits = has_volume || has_count;
        if config.auto_trigger && !limits {
            return refuse("a circuit that breaks by itself needs a limit");
        }
        if config.time_based && config.cooldown_period == 0 {
            return refuse("a circuit that closes with the time needs a cooldown period");
        }
        // Far beyond any use, and far from an overflow of the sum with the time.
        if config.cooldown_period > u64::from(u32::MAX) {
            return refuse("a cooldown period of more than 136 years");
        }
        self.guarded(
            "a circuit breaker",
            &config.name,
            include_str!("breaker.sol"),
            Some(include_str!("breaker.vy")),
            &[
                ("volume", has_volume),
                ("count", has_count),
                ("limits", limits),
                ("auto", config.auto_trigger),
                ("timed", config.time_based),
            ],
            &[
                ("__COOLDOWN__", &config.cooldown_period.to_string()),
                ("__VOLUME__", &volume),
                ("__COUNT__", &count),
            ],
        )
    }

    /// Generates a contract that swaps tokens with bounds. See
    /// [`Self::generate_mev_protection`].
    ///
    /// # Errors
    ///
    /// An error for a slippage of 10000 basis points or more, for
    /// `commit_reveal` without a delay of at least one block, and for a
    /// platform without a template.
    pub fn generate_mev_protection_impl(
        &self,
        config: &MevProtectionConfig,
    ) -> ChainResult<GeneratedContract> {
        if config.max_slippage_bps >= 10_000 {
            return refuse(format!(
                "a slippage of {} basis points bounds nothing",
                config.max_slippage_bps
            ));
        }
        if config.commit_reveal && config.min_block_delay == 0 {
            return refuse("a commitment has to be a block older than its order at least");
        }
        let feeds = config.frontrun_protection || config.sandwich_protection;
        let age = match (feeds, self.platform) {
            (false, _) => "",
            (true, TargetPlatform::Vyper) => ", price_age: uint256",
            (true, _) => ", uint256 priceAge",
        };
        self.guarded(
            "a contract for protected swaps",
            &config.name,
            include_str!("mev.sol"),
            Some(include_str!("mev.vy")),
            &[
                ("feeds", feeds),
                ("fair", config.frontrun_protection),
                ("sandwich", config.sandwich_protection),
                (
                    "quote",
                    config.sandwich_protection || !config.frontrun_protection,
                ),
                ("commit", config.commit_reveal),
            ],
            &[
                ("__SLIPPAGE__", &config.max_slippage_bps.to_string()),
                ("__DELAY__", &config.min_block_delay.to_string()),
                ("__AGE__", age),
            ],
        )
    }

    /// Generates `<name>StateChannel`: channels in which two parties pay each
    /// other ether with signed messages, off the chain.
    ///
    /// Either party can close a channel alone with the last state that both
    /// have signed; the other one has a day to show a newer one. The contract
    /// imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier and for a platform without a
    /// template.
    pub fn generate_state_channel(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.root_chain(
            "a state channel",
            name,
            "StateChannel",
            include_str!("state_channel.sol"),
        )
    }

    /// Generates `<name>Plasma`: the root chain side of a Plasma chain, by
    /// Plasma Cash (Buterin, Floersch, Robinson 2018): each deposit is a coin
    /// that moves as a whole.
    ///
    /// The deployer submits the roots of the blocks. An owner leaves with the
    /// last two transfers of the coin and their inclusion proofs (one hash per
    /// level of a Merkle tree with a place for every coin); within 7 days
    /// anybody can cancel the exit with a later transfer, an earlier one that
    /// spends the same, or an open question about the history. The Plasma chain
    /// itself and its clients are not a part of this crate. The contract
    /// imports version 5 of the OpenZeppelin contracts.
    ///
    /// # Errors
    ///
    /// An error for a name that is no identifier and for a platform without a
    /// template.
    pub fn generate_plasma_contract(&self, name: &str) -> ChainResult<GeneratedContract> {
        self.root_chain(
            "a Plasma contract",
            name,
            "Plasma",
            include_str!("plasma.sol"),
        )
    }

    fn root_chain(
        &self,
        what: &str,
        name: &str,
        suffix: &str,
        template: &str,
    ) -> ChainResult<GeneratedContract> {
        let mut contract = self.guarded(what, name, template, None, &[], &[])?;
        contract.name.push_str(suffix);
        Ok(contract)
    }
}
