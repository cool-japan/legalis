//! Access by reputation, which fades unless it is renewed.

use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::generate::control::keep;
use crate::generate::{SOLIDITY_HEAD, abi, branches, insert, only_solidity, refuse};
use crate::ident::{checked_name, comment, quoted};
use crate::types::{AccessTier, ReputationAccessControlConfig};
use crate::types_19::{GeneratedContract, ReputationCalculation};

const MAX_TIERS: usize = 32;
const MAX_METRICS: usize = 32;
/// The least scores without tiers in the configuration.
const DEFAULT_TIERS: [u64; 5] = [100, 250, 500, 750, 1000];

fn method(method: &ReputationCalculation) -> &'static str {
    match method {
        ReputationCalculation::VolumeBased => "transaction volume",
        ReputationCalculation::TimeBased => "tenure",
        ReputationCalculation::ActivityBased => "activity",
        ReputationCalculation::StakingBased => "stake",
        ReputationCalculation::PeerEndorsed => "endorsement by peers",
        ReputationCalculation::AiComputed => "a model",
    }
}

fn source(config: &ReputationAccessControlConfig, name: &str) -> ChainResult<String> {
    checked_name("contract name", name)?;
    if config.decay_rate > 100 {
        return refuse(format!(
            "a decay of {} percent per period",
            config.decay_rate
        ));
    }
    let decays = config.decay_rate > 0;
    if decays && config.update_frequency == 0 {
        return refuse("reputation cannot decay in periods of 0 blocks");
    }
    let defaults: Vec<AccessTier> = DEFAULT_TIERS
        .iter()
        .enumerate()
        .map(|(at, least)| AccessTier {
            tier_name: format!("tier {}", at + 1),
            min_reputation: *least,
            permissions: Vec::new(),
        })
        .collect();
    let tiers = if config.tiers.is_empty() {
        &defaults
    } else {
        &config.tiers
    };
    if tiers.len() > MAX_TIERS {
        return refuse(format!("more than {MAX_TIERS} tiers"));
    }
    for pair in tiers.windows(2) {
        if pair[0].min_reputation >= pair[1].min_reputation {
            return refuse(format!(
                "the tier '{}' needs no more than '{}' before it: sort them, lowest first",
                comment(&pair[1].tier_name),
                comment(&pair[0].tier_name)
            ));
        }
    }
    let metrics = &config.metrics;
    if metrics.len() > MAX_METRICS {
        return refuse(format!("more than {MAX_METRICS} metrics"));
    }
    let weights: u32 = metrics.iter().map(|metric| u32::from(metric.weight)).sum();
    if !metrics.is_empty() && weights != 100 {
        return refuse(format!(
            "the weights of the metrics add up to {weights}, not 100"
        ));
    }
    let tier_texts = tiers.iter().enumerate().map(|(at, tier)| {
        format!(
            "        if (tier == {}) return (\"{}\", {});\n",
            at + 1,
            quoted(&tier.tier_name),
            tier.min_reputation
        )
    });
    let thresholds = tiers.iter().enumerate().rev().map(|(at, tier)| {
        format!(
            "        if (score >= {} * POINT) return {};\n",
            tier.min_reputation,
            at + 1
        )
    });
    let permissions = tiers.iter().enumerate().flat_map(|(at, tier)| {
        tier.permissions.iter().map(move |permission| {
            format!(
                "        if (tier >= {} && key == keccak256(bytes(\"{}\"))) return true;\n",
                at + 1,
                quoted(permission)
            )
        })
    });
    let described = branches(
        "metric",
        metrics.iter().map(|metric| {
            format!(
                "return (\"{}\", {}, \"{}\");",
                quoted(&metric.metric_name),
                metric.weight,
                method(&metric.calculation_method)
            )
        }),
    );
    let template = keep(
        include_str!("reputation.sol"),
        &[
            ("metrics", !metrics.is_empty()),
            ("slashing", config.slashing_enabled),
            ("decay", decays),
            (
                "permissions",
                tiers.iter().any(|tier| !tier.permissions.is_empty()),
            ),
        ],
    );
    Ok(insert(
        &format!("{SOLIDITY_HEAD}{template}"),
        &[
            ("__SYSTEM__", &quoted(&config.system_name)),
            ("__DECAY__", &config.decay_rate.to_string()),
            ("__FREQUENCY__", &config.update_frequency.to_string()),
            ("__TIER_COUNT__", &tiers.len().to_string()),
            ("__METRIC_COUNT__", &metrics.len().to_string()),
            ("__METRICS__", &described),
            ("__PERMISSIONS__", &permissions.collect::<String>()),
            ("__TIER_TEXTS__", &tier_texts.collect::<String>()),
            ("__TIERS__", &thresholds.collect::<String>()),
            ("__NAME__", name),
        ],
    ))
}

impl ContractGenerator {
    /// Generates access control by reputation, in Solidity.
    ///
    /// A score loses `decay_rate` percent in every `update_frequency` blocks.
    /// The contract calculates the score of the current block whenever it is
    /// asked, so access ends by itself. An account has the highest tier whose
    /// least score it reaches, and the permissions of that tier and of those
    /// below; without tiers in the configuration there are five, from 100,
    /// 250, 500, 750 and 1000 points on.
    ///
    /// With metrics, a manager awards points of a metric, which count with
    /// its weight; how they are found (`calculation_method`) is a matter of
    /// the manager, and a text in the contract. Without metrics the manager
    /// sets the score itself.
    ///
    /// # Errors
    ///
    /// [`crate::ChainError::GenerationError`] for a decay above 100 percent or
    /// in periods of 0 blocks, tiers whose least scores do not rise, weights
    /// that do not add up to 100, and more than 32 tiers or metrics; an error
    /// that [`crate::ChainError::is_unsupported`] recognises for other
    /// platforms.
    pub fn generate_reputation_access_control(
        &self,
        config: &ReputationAccessControlConfig,
    ) -> ChainResult<GeneratedContract> {
        only_solidity(self.platform, "Reputation-based access control")?;
        let name = format!(
            "ReputationAccessControl{}",
            to_pascal_case(&config.system_name)
        );
        let source = self.generate_solidity_reputation(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The Solidity source of [`Self::generate_reputation_access_control`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_reputation(
        &self,
        config: &ReputationAccessControlConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        source(config, contract_name)
    }
}
