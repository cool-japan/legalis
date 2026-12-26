//! A treasury whose shares follow a model within fixed limits.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::control::keep;
use crate::generate::{SOLIDITY_HEAD, abi, branches, insert, only_solidity, refuse};
use crate::ident::{checked_name, comment, quoted};
use crate::types::{AllocationConstraint, PerformanceTarget};
use crate::types_19::{AiManagedTreasuryConfig, GeneratedContract};

/// Most assets: each rebalancing reads and may swap all of them.
const MAX_ASSETS: usize = 16;
const MAX_TARGETS: usize = 8;

fn check_limits(constraints: &[AllocationConstraint]) -> ChainResult<()> {
    if constraints.len() < 2 || constraints.len() > MAX_ASSETS {
        return refuse(format!(
            "a treasury divides its value between 2 to {MAX_ASSETS} assets, not {}: name them in \
             allocation_constraints",
            constraints.len()
        ));
    }
    for (at, limit) in constraints.iter().enumerate() {
        let name = comment(&limit.asset_type);
        if constraints[..at]
            .iter()
            .any(|other| other.asset_type == limit.asset_type)
        {
            return refuse(format!("the asset '{name}' is there twice"));
        }
        if limit.min_percentage > limit.max_percentage || limit.max_percentage > 100 {
            return refuse(format!(
                "a share of '{name}' between {} and {} percent",
                limit.min_percentage, limit.max_percentage
            ));
        }
    }
    let sum = |of: fn(&AllocationConstraint) -> u8| -> u32 {
        constraints.iter().map(|limit| u32::from(of(limit))).sum()
    };
    let (least, most) = (sum(|l| l.min_percentage), sum(|l| l.max_percentage));
    if least > 100 || most < 100 {
        return refuse(format!(
            "no shares add up to 100 percent: the limits allow {least} to {most}"
        ));
    }
    Ok(())
}

/// A growth in percent as basis points: `5`, `5%` or `5.25 %`.
fn growth(target: &PerformanceTarget) -> ChainResult<u32> {
    let text = target.target_value.trim();
    let number = text.strip_suffix('%').unwrap_or(text).trim_end();
    let (whole, part) = number.split_once('.').unwrap_or((number, "0"));
    let digits = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit())
    };
    let bps = (digits(whole, 6) && digits(part, 2))
        .then(|| format!("{whole}{part:0<2}").parse().ok())
        .flatten();
    match bps {
        Some(bps) => Ok(bps),
        None => refuse(format!(
            "the performance target '{}' is no growth in percent, such as 5 or 5.25%",
            comment(text)
        )),
    }
}

fn source(config: &AiManagedTreasuryConfig, name: &str) -> ChainResult<String> {
    checked_name("contract name", name)?;
    let assets = &config.allocation_constraints;
    check_limits(assets)?;
    if config.risk_tolerance == 0 || config.risk_tolerance > 100 {
        return refuse(format!(
            "a risk tolerance of {}: it is the percentage that a rebalancing may move, 1 to 100",
            config.risk_tolerance
        ));
    }
    if config.rebalancing_frequency == 0 {
        return refuse("a rebalancing frequency of 0 blocks");
    }
    let targets = &config.performance_targets;
    if targets.len() > MAX_TARGETS {
        return refuse(format!("more than {MAX_TARGETS} performance targets"));
    }
    if targets.iter().any(|target| target.timeframe == 0) {
        return refuse("a performance target for 0 blocks");
    }
    let growths = targets
        .iter()
        .map(growth)
        .collect::<ChainResult<Vec<_>>>()?;
    let names = branches(
        "asset",
        assets
            .iter()
            .map(|asset| format!("return \"{}\";", quoted(&asset.asset_type))),
    );
    let limits = branches(
        "asset",
        assets.iter().map(|asset| {
            format!(
                "return ({}, {});",
                asset.min_percentage, asset.max_percentage
            )
        }),
    );
    let goals = branches(
        "target",
        targets.iter().zip(growths).map(|(target, bps)| {
            format!(
                "return (\"{}\", {bps}, {});",
                quoted(&target.target_name),
                target.timeframe
            )
        }),
    );
    let list: Vec<String> = assets
        .iter()
        .map(|asset| comment(&asset.asset_type))
        .collect();
    let template = keep(
        include_str!("treasury.sol"),
        &[
            ("targets", !targets.is_empty()),
            ("emergency", config.emergency_withdrawal),
        ],
    );
    Ok(insert(
        &format!("{SOLIDITY_HEAD}{template}"),
        &[
            ("__TREASURY__", &quoted(&config.treasury_name)),
            ("__STRATEGY__", &format!("{:?}", config.strategy)),
            ("__COUNT__", &assets.len().to_string()),
            ("__RISK__", &config.risk_tolerance.to_string()),
            ("__FREQUENCY__", &config.rebalancing_frequency.to_string()),
            ("__TARGET_COUNT__", &targets.len().to_string()),
            ("__ASSETS__", &list.join(", ")),
            ("__NAMES__", &names),
            ("__LIMITS__", &limits),
            ("__TARGETS__", &goals),
            ("__NAME__", name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates a treasury of ERC-20 tokens, in Solidity.
    ///
    /// `allocation_constraints` names the assets and the limits of their
    /// shares; their tokens and price feeds (with the interface of Chainlink)
    /// are arguments of the constructor. A model runs off-chain, and an
    /// account with the oracle role sends the shares that it wants, at most
    /// every `rebalancing_frequency` blocks. The contract refuses shares
    /// outside the limits, calculates the swaps, has them done by an adapter
    /// to an exchange, and reverts when a swap brings more than 1 percent
    /// less than the feeds say. `risk_tolerance` is the greatest part of the
    /// value, in percent, that one rebalancing moves.
    ///
    /// The strategy is the brief for the model; the contract only quotes it.
    /// A performance target is a growth in percent within a number of blocks.
    /// Anybody can have the value compared with it when that time is over; the
    /// growth is that until the comparison, so a late one measures a longer
    /// time. With
    /// `emergency_withdrawal` a manager can take assets out when the feeds are
    /// down, which stops rebalancing.
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::GenerationError`] for fewer than 2 or more than 16
    /// assets, limits that no shares can meet, a risk tolerance of 0 or above
    /// 100, a frequency or timeframe of 0 and a target that is no percentage;
    /// an error that [`crate::ChainError::is_unsupported`] recognises for
    /// other platforms.
    pub fn generate_ai_managed_treasury(
        &self,
        config: &AiManagedTreasuryConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "AI-managed treasuries")?;
        let name = format!("AiManagedTreasury{}", to_pascal_case(&config.treasury_name));
        let source = self.generate_solidity_ai_treasury(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_ai_managed_treasury`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_ai_treasury(
        &self,
        config: &AiManagedTreasuryConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(config, contract_name)
    }
}
