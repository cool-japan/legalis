//! Clock rates against values calculated elsewhere, and configurations that
//! no contract can keep.

use proptest::prelude::*;

use super::{clock_rate, longest_delay};
use crate::generate::tests::PLATFORMS;
use crate::tokenization::is_evm_target;
use crate::*;

fn solidity() -> ContractGenerator {
    ContractGenerator::new(TargetPlatform::Solidity)
}

fn clock(velocity_factor: f64, gravitational_factor: f64) -> TimeDilatedTemporalConfig {
    TimeDilatedTemporalConfig {
        contract_name: "ship".to_string(),
        reference_frame: "Sun".to_string(),
        relativistic_adjustment: true,
        velocity_factor,
        gravitational_factor,
        sync_interval: 1000,
        drift_tolerance: 5,
    }
}

/// The expected rates are from Python's `decimal` with 60 digits, for the
/// exact values of the floating-point numbers.
#[test]
fn clocks_have_the_rate_of_special_relativity() {
    for (v, g, expected) in [
        (0.0, 1.0, 1_000_000_000_000_000_000_u128),
        (0.6, 1.0, 800_000_000_000_000_017),
        (0.8, 0.5, 299_999_999_999_999_970),
        (0.99, 1.0, 141_067_359_796_658_907),
        (0.999_999_999, 1.0, 44_721_358_906_412),
        (0.0, 2.0, 2_000_000_000_000_000_000),
        (0.0, 1000.0, 1_000_000_000_000_000_000_000),
    ] {
        let rate = clock_rate(&clock(v, g)).unwrap();
        // A double has 53 bits; the operations lose less than 4 of the last.
        let most = (expected >> 50) + 1;
        assert!(rate.abs_diff(expected) <= most, "{v} {g}: {rate}");
    }
    let mut still = clock(0.6, 0.1);
    still.relativistic_adjustment = false;
    assert_eq!(clock_rate(&still).unwrap(), 1_000_000_000_000_000_000);
}

#[test]
fn clocks_that_cannot_be_are_refused() {
    for (v, g) in [
        (1.0, 1.0),
        (-0.1, 1.0),
        (f64::NAN, 1.0),
        (f64::INFINITY, 1.0),
        (0.5, 0.0),
        (0.5, -1.0),
        (0.5, f64::NAN),
        (0.5, f64::INFINITY),
        (0.0, 1001.0),
        (0.0, 1e-19),
    ] {
        assert!(clock_rate(&clock(v, g)).is_err(), "{v} {g}");
    }
    let mut never = clock(0.1, 1.0);
    never.sync_interval = 0;
    assert!(solidity().generate_time_dilated_temporal(&never).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(17),
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_faster_ship_has_a_slower_clock(a in 0.0..1.0_f64, b in 0.0..1.0_f64) {
        let (slow, fast) = if a < b { (a, b) } else { (b, a) };
        let rate = |v| clock_rate(&clock(v, 1.0)).unwrap();
        prop_assert!(rate(slow) >= rate(fast));
        prop_assert!(rate(slow) <= 1_000_000_000_000_000_000);
    }
}

#[test]
fn signals_need_the_time_of_light() {
    // Farthest distances in km: a satellite at the horizon in 2000 and 35786
    // km, the Moon at its apogee, Mars at its greatest distance, and
    // Voyager 1 in 2024 (164 astronomical units).
    for (constellation, distance) in [
        (SatelliteConstellation::Leo, 5_430.0),
        (SatelliteConstellation::Meo, 41_700.0),
        (SatelliteConstellation::Geo, 41_700.0),
        (SatelliteConstellation::LunarOrbit, 406_700.0),
        (SatelliteConstellation::MarsOrbit, 401_000_000.0),
        (SatelliteConstellation::DeepSpace, 164.0 * 149_597_870.7),
    ] {
        let light = distance / 299_792.458 * 1000.0;
        let most = f64::from(longest_delay(&constellation).unwrap());
        assert!(light < most, "{constellation:?}: {light} ms");
        assert!(light * 6.0 > most, "{constellation:?}: {light} ms");
    }
    let own = SatelliteConstellation::Custom("L2".to_string());
    assert_eq!(longest_delay(&own), None);
}

fn consensus() -> LatencyTolerantConsensusConfig {
    LatencyTolerantConsensusConfig {
        network_name: "lunar".to_string(),
        max_latency: 600,
        min_validators: 2,
        timeout_multiplier: 3,
        store_and_forward: false,
        optimistic_confirmation: false,
    }
}

fn verification() -> DelayTolerantVerificationConfig {
    DelayTolerantVerificationConfig {
        verification_name: "deep".to_string(),
        max_delay: 1000,
        method: DelayTolerantMethod::Checkpoint,
        store_intermediate: false,
        batch_verification: false,
        priority: VerificationPriority::Low,
    }
}

fn jurisdictions() -> MultiPlanetaryJurisdictionConfig {
    let place = |name: &str| PlanetaryJurisdiction {
        name: name.to_string(),
        celestial_body: CelestialBody::Moon,
        legal_framework: "Outer Space Treaty".to_string(),
        applicable_laws: Vec::new(),
    };
    MultiPlanetaryJurisdictionConfig {
        contract_id: "sol".to_string(),
        jurisdictions: vec![place("Luna"), place("Tycho")],
        conflict_resolution: ConflictResolutionMethod::Hierarchical,
        default_jurisdiction: "Luna".to_string(),
        cross_enforcement: false,
    }
}

fn oracle() -> SatelliteOracleConfig {
    SatelliteOracleConfig {
        oracle_id: "eye".to_string(),
        constellation: SatelliteConstellation::Leo,
        data_sources: vec![SatelliteDataSource {
            name: "ice".to_string(),
            data_type: SatelliteDataType::Position,
            interval: 10,
        }],
        update_frequency: 60,
        redundancy: 2,
        delay_compensation: true,
    }
}

#[test]
fn every_chain_with_solidity_and_no_other_has_them() {
    for platform in PLATFORMS {
        let generator = ContractGenerator::new(platform);
        for result in [
            generator.generate_latency_tolerant_consensus(&consensus()),
            generator.generate_delay_tolerant_verification(&verification()),
            generator.generate_multi_planetary_jurisdiction(&jurisdictions()),
            generator.generate_time_dilated_temporal(&clock(0.1, 1.0)),
            generator.generate_satellite_oracle(&oracle()),
        ] {
            match result {
                Ok(contract) => {
                    assert!(is_evm_target(platform), "{platform:?}");
                    assert_eq!(contract.platform, platform);
                }
                Err(error) => {
                    assert!(!is_evm_target(platform), "{platform:?}: {error}");
                    assert!(error.is_unsupported(), "{error}");
                }
            }
        }
    }
}

#[test]
fn rounds_and_delays_of_nothing_are_refused() {
    let refused = |edit: &dyn Fn(&mut LatencyTolerantConsensusConfig)| {
        let mut config = consensus();
        edit(&mut config);
        solidity()
            .generate_latency_tolerant_consensus(&config)
            .is_err()
    };
    assert!(!refused(&|_| ()));
    assert!(refused(&|c| c.min_validators = 0));
    assert!(refused(&|c| c.max_latency = 0));
    assert!(refused(&|c| c.timeout_multiplier = 0));
    assert!(refused(&|c| c.max_latency = u64::MAX));
    for max_delay in [0, u64::MAX] {
        let config = DelayTolerantVerificationConfig {
            max_delay,
            ..verification()
        };
        assert!(
            solidity()
                .generate_delay_tolerant_verification(&config)
                .is_err()
        );
    }
}

#[test]
fn jurisdictions_that_contradict_themselves_are_refused() {
    let result = |edit: &dyn Fn(&mut MultiPlanetaryJurisdictionConfig)| {
        let mut config = jurisdictions();
        edit(&mut config);
        solidity().generate_multi_planetary_jurisdiction(&config)
    };
    assert!(result(&|_| ()).is_ok());
    assert!(result(&|c| c.jurisdictions.clear()).is_err());
    assert!(result(&|c| c.jurisdictions[1].name = "Luna".to_string()).is_err());
    assert!(result(&|c| c.jurisdictions[1].name.clear()).is_err());
    assert!(result(&|c| c.default_jurisdiction = "Mars".to_string()).is_err());
    let nameless = CelestialBody::Other(String::new());
    assert!(result(&|c| c.jurisdictions[1].celestial_body = nameless.clone()).is_err());
    let custom = result(&|c| c.conflict_resolution = ConflictResolutionMethod::Custom);
    assert!(custom.unwrap_err().is_unsupported());
}

#[test]
fn oracles_without_sources_or_satellites_are_refused() {
    let refused = |edit: &dyn Fn(&mut SatelliteOracleConfig)| {
        let mut config = oracle();
        edit(&mut config);
        solidity().generate_satellite_oracle(&config).is_err()
    };
    assert!(!refused(&|_| ()));
    assert!(refused(&|c| c.data_sources.clear()));
    assert!(refused(&|c| c.data_sources[0].interval = 0));
    assert!(refused(&|c| c.update_frequency = 0));
    assert!(refused(&|c| c.redundancy = 0));
}
