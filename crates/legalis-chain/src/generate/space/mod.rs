//! Contracts for parties that are far from each other: consensus and
//! verification with long delays, jurisdictions on several bodies, clocks
//! that run at another rate, data from satellites.
//!
//! All of them are Solidity, and run on the chains that take it.

#[cfg(test)]
pub(crate) mod tests;

use super::control::keep;
use super::{SOLIDITY_HEAD, abi, branches, compose, insert, refuse};
use crate::contractgenerator_type::ContractGenerator;
use crate::functions::{ChainResult, to_pascal_case};
use crate::ident::{checked_name, comment, quoted};
use crate::tokenization::is_evm_target;
use crate::types::{
    CelestialBody, ConflictResolutionMethod, LatencyTolerantConsensusConfig,
    MultiPlanetaryJurisdictionConfig, SatelliteConstellation, SatelliteDataType,
    SatelliteOracleConfig, TimeDilatedTemporalConfig,
};
use crate::types_19::{
    ChainError, DelayTolerantMethod, DelayTolerantVerificationConfig, GeneratedContract,
    PlanetaryJurisdiction, VerificationPriority,
};

/// Most data sources of a satellite oracle.
const MAX_SOURCES: usize = 32;
/// Most jurisdictions of the configuration, and most laws of each: the
/// constructor stores them.
const MAX_JURISDICTIONS: usize = 32;
const MAX_LAWS: usize = 32;
/// 1 with the 18 decimals of a clock rate.
const RATE_ONE: f64 = 1e18;

fn truth(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

/// The template with the committee that several of these contracts have.
fn text(template: &str, parts: &[(&str, bool)]) -> String {
    let body = compose(
        &keep(template, parts),
        &[("__COMMITTEE__", include_str!("committee.sol"))],
    );
    format!("{SOLIDITY_HEAD}{body}")
}

/// Seconds that a round of the consensus has.
fn round_seconds(config: &LatencyTolerantConsensusConfig) -> ChainResult<u64> {
    match config
        .max_latency
        .checked_mul(u64::from(config.timeout_multiplier))
    {
        Some(seconds) if seconds > 0 => Ok(seconds),
        _ => refuse(format!(
            "a round of {} times {} seconds",
            config.timeout_multiplier, config.max_latency
        )),
    }
}

/// Seconds of the moving clock per second of the reference, with 18
/// decimals: `g * sqrt(1 - v^2)` for a velocity `v` as a fraction of that of
/// light (A. Einstein, "Zur Elektrodynamik bewegter Koerper", 1905) and a
/// gravitational factor `g`.
fn clock_rate(config: &TimeDilatedTemporalConfig) -> ChainResult<u128> {
    if !config.relativistic_adjustment {
        return Ok(RATE_ONE as u128);
    }
    let (v, g) = (config.velocity_factor, config.gravitational_factor);
    if !(0.0..1.0).contains(&v) {
        return refuse(format!("a velocity of {v} times that of light"));
    }
    if !(g.is_finite() && g > 0.0) {
        return refuse(format!("a gravitational factor of {g}"));
    }
    // The product keeps its digits for velocities near that of light.
    let rate = (g * ((1.0 - v) * (1.0 + v)).sqrt() * RATE_ONE).round();
    if (1.0..=1e21).contains(&rate) {
        Ok(rate as u128)
    } else {
        refuse(format!(
            "a clock that runs {} times as fast",
            rate / RATE_ONE
        ))
    }
}

/// Longest time that a signal takes to the ground, in milliseconds: that of
/// light from the farthest point of the orbits, with a margin for relays.
/// `None` when only the user knows.
fn longest_delay(constellation: &SatelliteConstellation) -> Option<u32> {
    match constellation {
        SatelliteConstellation::Leo => Some(100),
        SatelliteConstellation::Meo => Some(250),
        SatelliteConstellation::Geo => Some(500),
        // 406700 km are 1.36 seconds.
        SatelliteConstellation::LunarOrbit => Some(3_000),
        // 401 million km are 22.3 minutes.
        SatelliteConstellation::MarsOrbit => Some(1_500_000),
        // 170 astronomical units are 23.6 hours.
        SatelliteConstellation::DeepSpace => Some(90_000_000),
        SatelliteConstellation::Custom(_) => None,
    }
}

fn data_type(kind: &SatelliteDataType) -> String {
    match kind {
        SatelliteDataType::Position => "position".to_string(),
        SatelliteDataType::Environmental => "environmental".to_string(),
        SatelliteDataType::Communication => "communication".to_string(),
        SatelliteDataType::ResourceAvailability => "resource availability".to_string(),
        SatelliteDataType::TimestampSync => "timestamp synchronization".to_string(),
        SatelliteDataType::Custom(name) => name.clone(),
    }
}

/// The lines of the constructor that add a jurisdiction.
fn setup(jurisdiction: &PlanetaryJurisdiction) -> ChainResult<String> {
    let (body, other) = match &jurisdiction.celestial_body {
        CelestialBody::Earth => ("Earth", ""),
        CelestialBody::Moon => ("Moon", ""),
        CelestialBody::Mars => ("Mars", ""),
        CelestialBody::Orbital => ("Orbital", ""),
        CelestialBody::Asteroid => ("Asteroid", ""),
        CelestialBody::Other(name) if name.is_empty() => {
            return refuse("a celestial body without a name");
        }
        CelestialBody::Other(name) => ("Other", name.as_str()),
    };
    let laws = &jurisdiction.applicable_laws;
    if laws.len() > MAX_LAWS {
        return refuse(format!("a jurisdiction with more than {MAX_LAWS} laws"));
    }
    let list: String = laws
        .iter()
        .enumerate()
        .map(|(at, law)| format!("            laws[{at}] = \"{}\";\n", quoted(law)))
        .collect();
    Ok(format!(
        "        {{\n            string[] memory laws = new string[]({});\n{list}            \
         _add(\"{}\", CelestialBody.{body}, \"{}\", \"{}\", laws);\n        }}\n",
        laws.len(),
        quoted(&jurisdiction.name),
        quoted(other),
        quoted(&jurisdiction.legal_framework),
    ))
}

impl ContractGenerator {
    fn on_evm(&self, what: &str) -> ChainResult<()> {
        if is_evm_target(self.platform) {
            Ok(())
        } else {
            Err(ChainError::no_template(what, self.platform))
        }
    }

    /// Generates a consensus about blocks for a network whose messages take
    /// long, in Solidity.
    ///
    /// The validators are named when the contract is deployed. They confirm
    /// one proposal after the other, each validator once. A block is final
    /// with more than two thirds of the validators, and at least
    /// `min_validators`. A proposal has `max_latency` times
    /// `timeout_multiplier` seconds; without a quorum by then, any validator
    /// can propose again.
    ///
    /// With `store_and_forward` anybody can hand in a confirmation that a
    /// validator signed. With `optimistic_confirmation` the contract also tells
    /// when `min_validators` have confirmed, before the block is final.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for no validators and for rounds of 0
    /// or more than 2^64 seconds; an error that
    /// [`ChainError::is_unsupported`] recognises for platforms without
    /// Solidity.
    pub fn generate_latency_tolerant_consensus(
        &self,
        config: &LatencyTolerantConsensusConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_evm("Latency-tolerant consensus")?;
        let name = format!(
            "LatencyTolerantConsensus{}",
            to_pascal_case(&config.network_name)
        );
        let source = self.generate_solidity_latency_consensus(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The source of [`Self::generate_latency_tolerant_consensus`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_latency_consensus(
        &self,
        config: &LatencyTolerantConsensusConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        if config.min_validators == 0 {
            return refuse("a consensus of 0 validators");
        }
        let parts = [
            ("forward", config.store_and_forward),
            ("optimistic", config.optimistic_confirmation),
        ];
        Ok(insert(
            &text(include_str!("consensus.sol"), &parts),
            &[
                ("__NETWORK__", &quoted(&config.network_name)),
                ("__LATENCY__", &config.max_latency.to_string()),
                ("__ROUND__", &round_seconds(config)?.to_string()),
                ("__MINIMUM__", &config.min_validators.to_string()),
                ("__NAME__", contract_name),
            ],
        ))
    }

    /// Generates a contract for the verification of data by verifiers whose
    /// answers take long, in Solidity. The verifiers, and how many equal
    /// answers decide, are named when it is deployed.
    ///
    /// * [`DelayTolerantMethod::AsyncEventual`]: a request stays open until
    ///   enough answers are there, however long they take; after `max_delay`
    ///   seconds it counts as overdue. With the other methods it expires.
    /// * [`DelayTolerantMethod::Checkpoint`]: an answer is about all requests
    ///   up to one.
    /// * [`DelayTolerantMethod::MerkleAggregation`]: the verifiers confirm the
    ///   root of a tree of requests; anybody completes each with its proof.
    /// * [`DelayTolerantMethod::BundleAndVerify`]: a request is a bundle of
    ///   data that are right together or not at all.
    /// * [`DelayTolerantMethod::OptimisticFraud`]: data count as verified after
    ///   `max_delay` seconds unless a verifier disputes them; then the
    ///   verifiers decide.
    ///
    /// With `batch_verification` one call can answer several requests, with
    /// `store_intermediate` verifiers can store the hashes of results on the
    /// way. The priority is a text for the verifiers.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a delay of 0 or more than 2^63
    /// seconds; an error that [`ChainError::is_unsupported`] recognises for
    /// platforms without Solidity.
    pub fn generate_delay_tolerant_verification(
        &self,
        config: &DelayTolerantVerificationConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_evm("Delay-tolerant verification")?;
        let name = format!(
            "DelayTolerantVerification{}",
            to_pascal_case(&config.verification_name)
        );
        let source = self.generate_solidity_delay_verification(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The source of [`Self::generate_delay_tolerant_verification`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_delay_verification(
        &self,
        config: &DelayTolerantVerificationConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        if config.max_delay == 0 || config.max_delay > u64::MAX / 2 {
            return refuse(format!("a delay of {} seconds", config.max_delay));
        }
        let is = |method| config.method == method;
        let merkle = is(DelayTolerantMethod::MerkleAggregation);
        let parts = [
            ("eventual", is(DelayTolerantMethod::AsyncEventual)),
            ("checkpoint", is(DelayTolerantMethod::Checkpoint)),
            ("merkle", merkle),
            ("bundle", is(DelayTolerantMethod::BundleAndVerify)),
            ("optimistic", is(DelayTolerantMethod::OptimisticFraud)),
            ("vote", !merkle),
            ("batch", config.batch_verification),
            ("intermediate", config.store_intermediate),
        ];
        let method = match config.method {
            DelayTolerantMethod::AsyncEventual => "answers count whenever they arrive",
            DelayTolerantMethod::Checkpoint => "an answer is about all requests up to one",
            DelayTolerantMethod::MerkleAggregation => "the root of a tree of requests is confirmed",
            DelayTolerantMethod::BundleAndVerify => "the data of a request are right together",
            DelayTolerantMethod::OptimisticFraud => {
                "data count as right unless somebody disputes them"
            }
        };
        let priority = match config.priority {
            VerificationPriority::Critical => "critical",
            VerificationPriority::High => "high",
            VerificationPriority::Normal => "normal",
            VerificationPriority::Low => "low",
            VerificationPriority::Background => "background",
        };
        Ok(insert(
            &text(include_str!("verification.sol"), &parts),
            &[
                ("__METHOD__", method),
                ("__DELAY__", &config.max_delay.to_string()),
                ("__PRIORITY__", priority),
                ("__NAME__", contract_name),
            ],
        ))
    }

    /// Generates a register of jurisdictions on several celestial bodies that
    /// says which of them decides a dispute, in Solidity.
    ///
    /// It starts with the jurisdictions of the configuration; its owner adds
    /// others and names the account that acts for each. The authority of a
    /// party files a dispute. Who decides it follows from
    /// `conflict_resolution`:
    ///
    /// * [`ConflictResolutionMethod::FirstJurisdiction`]: the party that filed.
    /// * [`ConflictResolutionMethod::MajorityVote`]: the party for which more
    ///   than half of the votes are after 30 days, one per jurisdiction;
    ///   without one, the default jurisdiction.
    /// * [`ConflictResolutionMethod::Arbitration`]: the party that an
    ///   arbitrator names, who is an argument of the constructor.
    /// * [`ConflictResolutionMethod::Hierarchical`]: a party on Earth before
    ///   one on the Moon, on Mars, in orbit, on an asteroid and elsewhere.
    ///
    /// With `cross_enforcement` the decision is to be enforced by all parties,
    /// and otherwise by the competent one only.
    ///
    /// The constructor stores the jurisdictions of the configuration, for some
    /// 22,000 gas per 32 bytes of text: a long list may need more than one
    /// transaction can have, and is better added afterwards.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for no or more than 32 jurisdictions,
    /// one that is there twice or without a name, more than 32 laws of one,
    /// and a default jurisdiction that is not among them. An error that
    /// [`ChainError::is_unsupported`] recognises for
    /// [`ConflictResolutionMethod::Custom`], which says nothing, and for
    /// platforms without Solidity.
    pub fn generate_multi_planetary_jurisdiction(
        &self,
        config: &MultiPlanetaryJurisdictionConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_evm("Multi-planetary jurisdictions")?;
        let name = format!(
            "MultiPlanetaryJurisdiction{}",
            to_pascal_case(&config.contract_id)
        );
        let source = self.generate_solidity_planetary_jurisdiction(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The source of [`Self::generate_multi_planetary_jurisdiction`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_planetary_jurisdiction(
        &self,
        config: &MultiPlanetaryJurisdictionConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let method = match config.conflict_resolution {
            ConflictResolutionMethod::FirstJurisdiction => "the party that files first decides",
            ConflictResolutionMethod::MajorityVote => "the jurisdictions vote",
            ConflictResolutionMethod::Arbitration => "an arbitrator decides",
            ConflictResolutionMethod::Hierarchical => "Earth comes before the other bodies",
            ConflictResolutionMethod::Custom => {
                return Err(ChainError::unsupported(
                    "a custom conflict resolution: the configuration does not say how it works",
                ));
            }
        };
        let list = &config.jurisdictions;
        if list.is_empty() || list.len() > MAX_JURISDICTIONS {
            return refuse(format!(
                "1 to {MAX_JURISDICTIONS} jurisdictions can take part, not {}",
                list.len()
            ));
        }
        for (at, jurisdiction) in list.iter().enumerate() {
            let name = &jurisdiction.name;
            if name.is_empty() || list[..at].iter().any(|other| other.name == *name) {
                return refuse(format!(
                    "the jurisdiction '{}' has no name or is there twice",
                    comment(name)
                ));
            }
        }
        if !list.iter().any(|j| j.name == config.default_jurisdiction) {
            return refuse(format!(
                "the default jurisdiction '{}' is not one of the jurisdictions",
                comment(&config.default_jurisdiction)
            ));
        }
        let setup = list.iter().map(setup).collect::<ChainResult<String>>()?;
        let is = |method| config.conflict_resolution == method;
        let vote = is(ConflictResolutionMethod::MajorityVote);
        let arbitration = is(ConflictResolutionMethod::Arbitration);
        let parts = [
            ("first", is(ConflictResolutionMethod::FirstJurisdiction)),
            ("hierarchy", is(ConflictResolutionMethod::Hierarchical)),
            ("vote", vote),
            ("arbitration", arbitration),
            ("later", vote || arbitration),
        ];
        Ok(insert(
            &text(include_str!("jurisdiction.sol"), &parts),
            &[
                ("__METHOD__", method),
                (
                    "__PARAMETERS__",
                    if arbitration {
                        "address firstArbitrator"
                    } else {
                        ""
                    },
                ),
                ("__DEFAULT__", &quoted(&config.default_jurisdiction)),
                ("__CROSS__", truth(config.cross_enforcement)),
                ("__SETUP__", &setup),
                ("__NAME__", contract_name),
            ],
        ))
    }

    /// Generates agreements whose validity a clock in another reference frame
    /// decides, in Solidity.
    ///
    /// With `relativistic_adjustment` that clock runs
    /// `gravitational_factor * sqrt(1 - velocity_factor^2)` seconds per second
    /// of the chain, and otherwise as fast as it. The contract calculates its
    /// time from the last comparison. An account that is named when the
    /// contract is deployed compares it with the real clock, at least every
    /// `sync_interval` seconds, or no new agreement can be made; a difference
    /// above `drift_tolerance` seconds is refused, and the owner has to
    /// correct the clock.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a velocity below 0 or not below
    /// that of light, a gravitational factor that is not positive, a clock
    /// more than 1000 times as fast or too slow for 18 decimals, and an
    /// interval of 0; an error that [`ChainError::is_unsupported`] recognises
    /// for platforms without Solidity.
    pub fn generate_time_dilated_temporal(
        &self,
        config: &TimeDilatedTemporalConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_evm("Time-dilated agreements")?;
        let name = format!(
            "TimeDilatedTemporal{}",
            to_pascal_case(&config.contract_name)
        );
        let source = self.generate_solidity_time_dilated(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The source of [`Self::generate_time_dilated_temporal`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_time_dilated(
        &self,
        config: &TimeDilatedTemporalConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        if config.sync_interval == 0 {
            return refuse("clocks that are compared every 0 seconds");
        }
        Ok(insert(
            &text(include_str!("dilation.sol"), &[]),
            &[
                ("__FRAME_NOTE__", &comment(&config.reference_frame)),
                ("__FRAME__", &quoted(&config.reference_frame)),
                ("__RATE__", &clock_rate(config)?.to_string()),
                ("__INTERVAL__", &config.sync_interval.to_string()),
                ("__DRIFT__", &config.drift_tolerance.to_string()),
                ("__NAME__", contract_name),
            ],
        ))
    }

    /// Generates an oracle for data from satellites, in Solidity.
    ///
    /// The accounts of the satellites are named when it is deployed. One sends
    /// the hash of its data; they are verified when `redundancy` satellites
    /// have sent the same. With `delay_compensation` the time of the
    /// observation is that of its arrival less the delay that the satellite
    /// states, at most what light needs from the constellation, with a margin;
    /// for a custom one the limit is an argument of the constructor. Data are
    /// current for the interval of their source plus `update_frequency`.
    ///
    /// # Errors
    ///
    /// [`ChainError::GenerationError`] for a redundancy, an interval or an
    /// update frequency of 0 and for no or more than 32 sources; an error that
    /// [`ChainError::is_unsupported`] recognises for platforms without
    /// Solidity.
    pub fn generate_satellite_oracle(
        &self,
        config: &SatelliteOracleConfig,
    ) -> ChainResult<GeneratedContract> {
        self.on_evm("Satellite oracles")?;
        let name = format!("SatelliteOracle{}", to_pascal_case(&config.oracle_id));
        let source = self.generate_solidity_satellite_oracle(config, &name)?;
        abi::described(name, source, self.platform)
    }

    /// The source of [`Self::generate_satellite_oracle`].
    ///
    /// # Errors
    ///
    /// As there, and for a name that is no identifier.
    pub fn generate_solidity_satellite_oracle(
        &self,
        config: &SatelliteOracleConfig,
        contract_name: &str,
    ) -> ChainResult<String> {
        checked_name("contract name", contract_name)?;
        let sources = &config.data_sources;
        if sources.is_empty() || sources.len() > MAX_SOURCES {
            return refuse(format!(
                "an oracle has 1 to {MAX_SOURCES} data sources, not {}",
                sources.len()
            ));
        }
        if config.redundancy == 0
            || config.update_frequency == 0
            || sources.iter().any(|source| source.interval == 0)
        {
            return refuse("a redundancy, an update frequency or an interval of 0");
        }
        let delay = longest_delay(&config.constellation);
        let constellation = match &config.constellation {
            SatelliteConstellation::Leo => "low Earth orbit".to_string(),
            SatelliteConstellation::Meo => "medium Earth orbit".to_string(),
            SatelliteConstellation::Geo => "geostationary orbit".to_string(),
            SatelliteConstellation::LunarOrbit => "lunar orbit".to_string(),
            SatelliteConstellation::MarsOrbit => "Mars orbit".to_string(),
            SatelliteConstellation::DeepSpace => "deep space network".to_string(),
            SatelliteConstellation::Custom(name) => comment(name),
        };
        let described = branches(
            "source",
            sources.iter().map(|source| {
                format!(
                    "return (\"{}\", \"{}\", {});",
                    quoted(&source.name),
                    quoted(&data_type(&source.data_type)),
                    source.interval
                )
            }),
        );
        Ok(insert(
            &text(
                include_str!("satellite.sol"),
                &[("custom", delay.is_none())],
            ),
            &[
                ("__CONSTELLATION__", &constellation),
                ("__FREQUENCY__", &config.update_frequency.to_string()),
                ("__REDUNDANCY__", &config.redundancy.to_string()),
                ("__COMPENSATION__", truth(config.delay_compensation)),
                (
                    "__DELAY__",
                    &delay.map_or_else(String::new, |delay| delay.to_string()),
                ),
                ("__COUNT__", &sources.len().to_string()),
                ("__SOURCES__", &described),
                ("__NAME__", contract_name),
            ],
        ))
    }
}
